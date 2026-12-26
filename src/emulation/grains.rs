//! Sound that keeps going when the emulation runs late.
//!
//! The output is a chain of short granules cut from the input, each faded into
//! the next. As long as the input arrives in time the next granule is simply
//! the continuation of the last and the samples pass through untouched. When
//! the reserve runs low, now and then a granule starts a little earlier, at
//! the place that looks most like the continuation: the sound gets longer, at
//! its own pitch and without a click. With no input left the last ones repeat
//! and fade away.
use std::collections::VecDeque;

/// Output frames per step, and the length of each cross-fade: 10 ms.
const HOP: usize = 480;
/// How far around the wanted place to look for a matching one: periods down
/// to about 60 Hz.
const REACH: usize = 400;
/// Shorter jumps are saved up.
const LEAST: f32 = 240.;
/// Input kept behind the current place.
const PAST: usize = 4800;
/// Steps that repeat at full level without input, and those of the fade.
const HELD: u32 = 4;
const FADED: u32 = 14;

pub(super) struct Grains {
    /// The reserve to keep, in frames.
    target: usize,
    input: Vec<(f32, f32)>,
    /// Where the granule after the current one starts if nothing is wrong.
    next: usize,
    /// Frames the output still has to gain (negative) or lose.
    owed: f32,
    out: Vec<(i16, i16)>,
    at: usize,
    /// Steps without input; past the fade it is silent until the reserve is back.
    dry: u32,
    level: f32,
}

impl Grains {
    pub(super) fn new(target: usize) -> Self {
        Self { target, input: vec![(0., 0.); PAST], next: PAST, owed: 0., out: vec![(0, 0); HOP], at: HOP, dry: HELD + FADED, level: 0. }
    }

    /// The next output frame.
    pub(super) fn next(&mut self, queue: &mut VecDeque<(i16, i16)>) -> (i16, i16) {
        if self.at == HOP {
            self.step(queue);
            self.at = 0;
        }
        self.at += 1;
        self.out[self.at - 1]
    }

    /// Frames ready to be heard.
    fn reserve(&self) -> usize { self.input.len() - self.next }

    fn step(&mut self, queue: &mut VecDeque<(i16, i16)>) {
        let fill = self.reserve() + queue.len();
        if self.dry >= HELD + FADED {
            // Silent: start again only with the whole reserve.
            if fill < self.target {
                self.out.fill((0, 0));
                return;
            }
            self.dry = 0;
            self.owed = 0.;
            self.level = 0.;
            self.next = self.input.len();
        }
        // A step reads its granule and the start of the one after it.
        let missing = (2 * HOP + REACH).saturating_sub(self.reserve()).min(queue.len());
        self.input.extend(queue.drain(..missing).map(|(l, r)| (l as f32, r as f32)));
        let low = self.target as f32 * 0.6;
        let high = self.target as f32 * 2.;
        let speed = match fill as f32 {
            f if f < low => (f / low).max(0.25),
            f if f > high => (1. + (f - high) / high).min(1.25),
            _ => 1.,
        };
        if speed == 1. { self.owed = 0.; } else { self.owed += HOP as f32 * (speed - 1.); }
        let room = self.input.len().checked_sub(2 * HOP).unwrap_or(0);
        let from = self.next;
        let start = if room < from {
            // Nothing new came: something that sounded like this before.
            self.dry += 1;
            self.alike(from, room.saturating_sub(2 * REACH), room)
        } else if self.dry != 0 && missing == 0 {
            // Still in what was heard before, with nothing new behind it.
            self.dry += 1;
            from
        } else {
            self.dry = 0;
            if self.owed.abs() < LEAST { from } else {
                let want = (from as f32 + self.owed).max(0.) as usize;
                let to = (want + REACH).min(room);
                let found = self.alike(from, want.saturating_sub(REACH).min(to), to);
                self.owed -= found as f32 - from as f32;
                found
            }
        };
        let goal = if self.dry <= HELD { 1. } else { 1. - (self.dry - HELD) as f32 / FADED as f32 };
        let (level, change) = (self.level, (goal.max(0.) - self.level) / HOP as f32);
        for n in 0..HOP {
            let new = self.input[start + n];
            let mut v = new;
            if start != from {
                let old = self.input.get(from + n).copied().unwrap_or(new);
                let w = 0.5 - 0.5 * (std::f32::consts::PI * (n as f32 + 0.5) / HOP as f32).cos();
                v = (old.0 + (new.0 - old.0) * w, old.1 + (new.1 - old.1) * w);
            }
            let g = level + change * n as f32;
            self.out[n] = if g >= 1. { (v.0 as i16, v.1 as i16) } else { ((v.0 * g) as i16, (v.1 * g) as i16) };
        }
        self.level = goal.max(0.);
        self.next = start + HOP;
        if self.next > 2 * PAST {
            let cut = self.next - PAST;
            self.input.drain(..cut);
            self.next = PAST;
        }
    }

    /// The place in `low..=high` whose next [`HOP`] frames are most like those
    /// at `from`, as far as they are known.
    fn alike(&self, from: usize, low: usize, high: usize) -> usize {
        let known = HOP.min(self.input.len() - from);
        // Without any continuation compare what led up to it.
        let (from, back) = if known >= HOP / 2 { (from, 0) } else { (from - HOP, HOP) };
        let count = if back == 0 { known } else { HOP };
        let score = |at: usize| {
            let Some(at) = at.checked_sub(back) else { return f32::MIN };
            let (mut same, mut size) = (0f32, 1f32);
            for n in (0..count).step_by(3) {
                let (a, b) = (self.input[from + n], self.input[at + n]);
                same += a.0 * b.0 + a.1 * b.1;
                size += b.0 * b.0 + b.1 * b.1;
            }
            same / size.sqrt()
        };
        let best = |places: &mut dyn Iterator<Item = usize>| {
            places.map(|p| (score(p), p)).fold((f32::MIN, low), |a, b| if b.0 > a.0 { b } else { a }).1
        };
        let rough = best(&mut (low..=high).step_by(4));
        best(&mut (rough.saturating_sub(3).max(low)..=(rough + 3).min(high)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Six seconds of two tones, 800 frames every `period` output frames, but
    /// for `gap` frames without any after two seconds.
    fn play(period: usize, gap: usize) -> (Vec<i16>, Vec<i16>) {
        let tone = |n: usize| {
            let t = n as f64 * std::f64::consts::TAU / 48000.;
            ((t * 440.).sin() * 9000. + (t * 187.).sin() * 6000.) as i16
        };
        let (mut grains, mut queue) = (Grains::new(3200), VecDeque::new());
        let (mut fed, mut out, mut due) = (Vec::new(), Vec::new(), 0);
        for at in 0..48000 * 6 {
            if at == 96000 { due += gap; }
            if at >= due {
                for _ in 0..800 {
                    let v = tone(fed.len());
                    fed.push(v);
                    queue.push_back((v, v));
                }
                due += period;
            }
            let (l, r) = grains.next(&mut queue);
            assert_eq!(l, r);
            out.push(l);
        }
        (fed, out)
    }

    fn turns(sound: &[i16]) -> f64 {
        let ups: Vec<bool> = sound.windows(2).filter(|w| w[0] != w[1]).map(|w| w[1] > w[0]).collect();
        ups.windows(2).filter(|w| w[0] != w[1]).count() as f64 / sound.len() as f64
    }

    fn largest_step(sound: &[i16]) -> i32 {
        sound.windows(2).map(|w| (w[1] as i32 - w[0] as i32).abs()).max().unwrap()
    }

    #[test]
    fn sound_in_time_passes_untouched() {
        let (fed, out) = play(800, 0);
        // It starts once the reserve is there, and fades in over one step.
        let start = out.iter().position(|&v| v != 0).unwrap();
        let start = (start..start + 4).find(|s| s % HOP == 0).unwrap_or(start / HOP * HOP);
        assert_eq!(out[start + HOP..], fed[HOP..HOP + out.len() - start - HOP]);
    }

    #[test]
    fn late_sound_gets_longer_at_its_own_pitch_without_gaps_or_clicks() {
        let (fed, _) = play(800, 0);
        for period in [889, 1143, 1600] {
            let (_, out) = play(period, 0);
            let out = &out[9600..];
            assert!(largest_step(out) <= largest_step(&fed) * 5 / 4, "period {period}: {}", largest_step(out));
            assert!(out.windows(64).all(|w| w.iter().any(|&v| v != 0)), "period {period}: silence");
            let pitch = turns(out) / turns(&fed);
            assert!((0.98..1.02).contains(&pitch), "period {period}: {pitch}");
        }
    }

    #[test]
    fn a_short_stall_is_bridged_and_a_long_one_fades_out() {
        let heard = |out: &[i16]| out.windows(64).all(|w| w.iter().any(|&v| v != 0));
        assert!(heard(&play(800, 6000).1[9600..]));
        let (fed, out) = play(800, 96000);
        assert!(largest_step(&out) <= largest_step(&fed) * 5 / 4);
        assert!(out[150000..190000].iter().all(|&v| v == 0));
        assert!(heard(&out[200000..]));
    }
}
