//! The last steps of a game's sound before the sound card: a limiter in place
//! of cut peaks, and playing at a slightly different speed without losing
//! treble.
use std::collections::VecDeque;

/// Frames the limiter looks ahead: 5 ms.
const AHEAD: usize = 240;
/// The loudest sample it lets through, 1 dB below the limit.
const TOP: f32 = 29204.;
/// How fast the level comes back, per frame: most of it in a fifth of a second.
const RETURN: f32 = 1. / 9600.;

/// Turns the sound down for a moment where it would exceed 16 bits. Everything
/// else passes unchanged, 5 ms later.
pub(super) struct Limiter {
    frames: VecDeque<(i32, i32)>,
    /// The lowest levels ahead, rising, with the number of their frame.
    low: VecDeque<(u64, f32)>,
    at: u64,
    level: f32,
    /// The levels of the last frames; their mean leads smoothly into a peak.
    levels: VecDeque<f32>,
    sum: f64,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { frames: std::iter::repeat_n((0, 0), AHEAD - 1).collect(), low: VecDeque::new(), at: 0, level: 1.,
            levels: std::iter::repeat_n(1., AHEAD).collect(), sum: AHEAD as f64 }
    }
}

impl Limiter {
    pub(super) fn next(&mut self, frame: (i32, i32)) -> (i16, i16) {
        let peak = frame.0.unsigned_abs().max(frame.1.unsigned_abs()) as f32;
        let need = if peak > TOP { TOP / peak } else { 1. };
        while self.low.back().is_some_and(|l| l.1 >= need) { self.low.pop_back(); }
        self.low.push_back((self.at, need));
        if self.low[0].0 + AHEAD as u64 <= self.at { self.low.pop_front(); }
        self.at += 1;
        self.level = (self.level + RETURN).min(self.low[0].1);
        self.levels.push_back(self.level);
        self.sum += f64::from(self.level) - f64::from(self.levels.pop_front().unwrap());
        self.frames.push_back(frame);
        let (l, r) = self.frames.pop_front().unwrap();
        let level = (self.sum / AHEAD as f64) as f32;
        if level > 0.99999 { return (l as i16, r as i16); }
        ((l as f32 * level) as i16, (r as f32 * level) as i16)
    }
}

const TAPS: usize = 16;
const PHASES: usize = 512;

/// Values between the samples, from the eight on either side. A straight line
/// between two loses treble by where it is read, and that place moves.
pub(super) struct Between {
    last: [(f32, f32); TAPS],
    at: usize,
}

impl Between {
    pub(super) fn new() -> Self { Self { last: [(0., 0.); TAPS], at: 0 } }

    pub(super) fn push(&mut self, (l, r): (i16, i16)) {
        self.last[self.at] = (f32::from(l), f32::from(r));
        self.at = (self.at + 1) % TAPS;
    }

    /// Nothing new came: the last sample stays.
    pub(super) fn hold(&mut self) {
        let last = self.last[(self.at + TAPS - 1) % TAPS];
        self.last[self.at] = last;
        self.at = (self.at + 1) % TAPS;
    }

    /// `part` (0 to 1) of the way between the two samples in the middle.
    pub(super) fn read(&self, part: f32) -> (f32, f32) {
        static TABLE: std::sync::LazyLock<Vec<[f32; TAPS]>> = std::sync::LazyLock::new(|| (0..=PHASES).map(|p| {
            let part = p as f64 / PHASES as f64;
            let all: [f64; TAPS] = std::array::from_fn(|k| {
                let x = k as f64 - (TAPS / 2 - 1) as f64 - part;
                let wave = if x.abs() < 1e-9 { 1. } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
                wave * (std::f64::consts::PI * x / (TAPS + 1) as f64).cos().powi(2)
            });
            let sum: f64 = all.iter().sum();
            all.map(|v| (v / sum) as f32)
        }).collect());
        let place = part.clamp(0., 1.) * PHASES as f32;
        let row = (place as usize).min(PHASES - 1);
        let (a, b, w) = (&TABLE[row], &TABLE[row + 1], place - row as f32);
        let mut out = (0., 0.);
        for k in 0..TAPS {
            let (l, r) = self.last[(self.at + k) % TAPS];
            let c = a[k] + (b[k] - a[k]) * w;
            out.0 += l * c;
            out.1 += r * c;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, size: f64, n: usize) -> f64 { (n as f64 * hz * std::f64::consts::TAU / 48000.).sin() * size }

    /// Three times too loud for a tenth of a second: no sample at the limit,
    /// no jump, and untouched sound before and long after.
    #[test]
    fn peaks_are_turned_down_instead_of_cut() {
        let size = |n: usize| if (24000..28800).contains(&n) { 90000. } else { 12000. };
        let fed: Vec<i32> = (0..96000).map(|n| tone(440., size(n), n) as i32).collect();
        let mut limiter = Limiter::default();
        let out: Vec<i16> = fed.iter().map(|&v| limiter.next((v, -v)).0).collect();
        let late = AHEAD - 1;
        assert!(out.iter().all(|v| f32::from(*v).abs() <= TOP + 1.));
        assert!(out[24000 + late..28800].iter().any(|v| f32::from(*v) > TOP * 0.9));
        for n in (late..23000).chain(48000..96000) { assert_eq!(i32::from(out[n]), fed[n - late], "{n}"); }
        // A cut tone bends far more sharply than any tone of that size.
        let bend = out[24000 + 2 * late..28700].windows(3).map(|w| (i32::from(w[0]) - 2 * i32::from(w[1]) + i32::from(w[2])).abs()).max().unwrap();
        assert!(bend < 250, "{bend}");
    }

    /// A high tone keeps its size wherever it is read.
    #[test]
    fn treble_does_not_depend_on_the_place() {
        let mut between = Between::new();
        for n in 0..2000 {
            between.push((tone(10000., 12000., n) as i16, 0));
            if n < TAPS { continue; }
            let part = (n * 37 % 100) as f32 / 100.;
            let want = (((n - TAPS / 2) as f64 + f64::from(part)) * 10000. * std::f64::consts::TAU / 48000.).sin() * 12000.;
            assert!((f64::from(between.read(part).0) - want).abs() < 40., "{n}");
        }
    }
}
