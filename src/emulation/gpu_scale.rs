//! Internal resolution of cores that draw on the graphics chip next to the emulation.
//! Auto looks only at how long the graphics chip needs, since the work of the processor
//! is the same at every scale. A game with a busy processor keeps its sharp picture.
use std::time::Duration;

/// Fields between two decisions, a fifth of a second.
const WINDOW: u32 = 12;
/// Share of the time the graphics chip may need before the scale goes down.
const FULL: f64 = 0.85;
/// The same if the game falls behind.
const LATE: f64 = 0.5;
/// What a new scale should need at most by the number of its pixels.
const WANTED: f64 = 0.5;
/// For cores that know the whole time of the graphics chip. There is nothing hidden in it
/// then, so it may come closer to the limit. A chip with little to do lowers its clock and
/// seems to be busy, so only a game that is behind has a scale that is too much. A chip
/// that holds a game up works nearly all of the time.
const WHOLE_LATE: f64 = 0.85;
const WHOLE_WANTED: f64 = 0.8;
/// The same on the way down, where a scale that is a little too low costs more.
const WHOLE_DOWN: f64 = 0.9;
/// Work that does not grow with the pixels, as a multiple of what they need at 1x. Most
/// games have that much at least.
const BASE: f64 = 3.;
/// Some have more. If the next scale would fit then, it gets a try.
const MORE: f64 = 8.;
/// Decisions for which a scale has to fit that was too much for the last scene, five
/// seconds. A light scene between two heavy ones, like the picture of a game that loads,
/// says nothing about the next, and each change of the scale can be seen.
const SOON: u32 = 25;
/// Decisions without anything late until a try, if the clock of the chip is not known.
const CALM: u32 = 15;
/// The same for a scale that made the game slow, ten seconds. This doubles whenever that
/// happens again, up to eight times.
const HOLD: u32 = 50;
/// Decisions after such a time until all failures are forgotten, a minute.
const FORGET: u32 = 300;
/// Decisions for which the measured cost of a step to the next scale counts.
const KNOWN: u32 = 1500;
/// Work that is hidden behind that of the processor and does not show up as waiting.
const HIDDEN: f64 = 0.08;

pub(super) struct GpuScale {
    auto: bool,
    /// The times are the whole work of the graphics chip.
    whole: bool,
    /// The last scale and its load, until those of the present one are known.
    before: Option<(u32, f64)>,
    /// How much more the scale after this one needed than this one, and the decisions
    /// for which that counts.
    step: Option<(u32, f64, u32)>,
    /// Share of its highest clock that the graphics chip runs at, if that is known.
    clock: Option<f64>,
    /// Decisions since something was late.
    calm: u32,
    /// Decisions for which the next scale could fit.
    hope: u32,
    /// Decisions for which it still has to fit after it was too much.
    doubt: u32,
    scale: u32,
    load: f64,
    max: u32,
    used: Duration,
    time: Duration,
    fields: u32,
    late: u32,
    /// Windows after a change that tell nothing, since surfaces are made then.
    settle: u32,
    /// A scale that made the game slow, and the decisions that it stays out of reach.
    held: Option<(u32, u32)>,
    failed: u32,
    /// Decisions since it is in reach again.
    free: u32,
    choice: Option<u8>,
    /// Pixels across at the scales 1, 2 and so on, if those are only places in a list.
    sizes: Vec<f64>,
}
impl GpuScale {
    pub fn new(start: u32) -> Self {
        Self {
            auto: true,
            whole: false,
            before: None,
            step: None,
            clock: None,
            calm: 0,
            hope: 0,
            doubt: 0,
            scale: start,
            load: 0.,
            max: 8,
            used: Duration::ZERO,
            time: Duration::ZERO,
            fields: 0,
            late: 0,
            settle: 1,
            held: None,
            failed: 0,
            free: 0,
            choice: None,
            sizes: Vec::new(),
        }
    }
    /// For a core that knows the whole time of the graphics chip.
    pub fn whole(start: u32) -> Self {
        Self { whole: true, ..Self::new(start) }
    }
    fn size(&self, scale: u32) -> f64 {
        self.sizes.get(scale as usize - 1).copied().unwrap_or(f64::from(scale))
    }
    /// What a scale should need, if the present one needs `load` and so much of that does
    /// not grow with the pixels.
    fn needs(&self, load: f64, scale: u32, base: f64) -> f64 {
        let work = |scale: u32| if self.whole { base } else { 0. } + self.size(scale).powi(2);
        match self.step {
            Some((from, cost, _)) if from == self.scale && scale > from => load * cost * work(scale) / work(from + 1),
            _ => load * work(scale) / work(self.scale),
        }
    }
    fn wanted(&self) -> f64 {
        if self.whole { WHOLE_WANTED } else { WANTED }
    }
    /// The highest scale up to `most` that should need no more than what is wanted.
    fn best(&self, load: f64, most: u32, wanted: f64) -> u32 {
        (1..=most).rev().find(|scale| self.needs(load, *scale, BASE) <= wanted).unwrap_or(1)
    }
    /// The scale for this choice of the user, 0 for Auto, and what to tell if it is new.
    pub fn pick(&mut self, choice: u8, max: u32) -> (u32, Option<String>) {
        self.max = max.max(1);
        let known = self.choice.replace(choice);
        self.auto = choice == 0;
        if choice != 0 {
            self.scale = u32::from(choice);
            self.held = None;
            self.failed = 0;
        }
        self.scale = self.scale.clamp(1, self.max);
        let text = known.filter(|k| *k != choice).map(|_| match choice {
            0 => format!("Internal resolution: Auto (now {}x)", self.scale),
            n if u32::from(n) > self.scale => {
                format!("Internal resolution: {}x, the highest of this game", self.scale)
            }
            _ => format!("Internal resolution: {}x", self.scale),
        });
        (self.scale, text)
    }
    /// The same for a core whose scales are places in a list of sizes, from 1 on, that can
    /// change while a game runs. `fixed` is the place that belongs to the choice, none for
    /// Auto. Also tells whether the choice is new.
    pub fn pick_step(&mut self, choice: u8, fixed: Option<u32>, sizes: &[f64]) -> (u32, bool) {
        if self.sizes != sizes {
            let now = self.size(self.scale) + 1e-6;
            self.scale = sizes.iter().filter(|size| **size <= now).count().max(1) as u32;
            self.sizes = sizes.to_vec();
            (self.before, self.step, self.held, self.failed) = (None, None, None, 0);
            self.restart();
        }
        self.max = sizes.len().max(1) as u32;
        let known = self.choice.replace(choice);
        self.auto = fixed.is_none();
        if let Some(fixed) = fixed {
            (self.scale, self.held, self.failed) = (fixed, None, 0);
        }
        self.scale = self.scale.clamp(1, self.max);
        (self.scale, known.is_some_and(|known| known != choice))
    }
    /// One field: the time that the graphics chip needed for it beyond the processor,
    /// the time that there is, and whether the game is behind.
    pub fn field(&mut self, gpu: Duration, budget: Duration, late: bool) {
        if !self.auto {
            return;
        }
        self.used += gpu;
        self.time += budget;
        self.fields += 1;
        self.late += u32::from(late);
        if self.fields < WINDOW {
            return;
        }
        let load = self.used.as_secs_f64() / self.time.as_secs_f64().max(1e-6);
        let (behind, late) = (self.late * 4 >= WINDOW, self.late > 0);
        self.clear();
        if self.settle > 0 {
            self.settle -= 1;
            return;
        }
        self.calm = if late { 0 } else { self.calm + 1 };
        // At its highest clock the chip would need this.
        let real = load * self.clock.unwrap_or(1.);
        self.learn(real);
        self.load = real;
        let much = if self.whole { behind && load > WHOLE_LATE } else { load > FULL || behind && load > LATE };
        let next = if self.scale == 1 || !much {
            self.rise(real.max(HIDDEN))
        } else {
            // At once to a scale that fits. A heavy scene is over before several steps are.
            let wanted = if self.whole { WHOLE_DOWN } else { WANTED };
            return self.give_up(self.best(real.min(4.), self.scale - 1, wanted));
        };
        if next > self.scale {
            self.change(next);
        }
    }
    /// Keeps what a step up has shown. A step down comes from a heavy moment that may be
    /// over by now.
    fn learn(&mut self, now: f64) {
        self.step = self.step.and_then(|(from, cost, left)| (left > 1).then(|| (from, cost, left - 1)));
        let Some((scale, old)) = self.before.take() else { return };
        if self.whole && self.clock.is_some() && self.scale == scale + 1 && old > 0.2 {
            let pixels = (self.size(self.scale) / self.size(scale)).powi(2);
            self.step = Some((scale, (now / old).clamp(1., pixels), KNOWN));
        }
    }
    /// The present scale or a higher one that fits.
    fn rise(&mut self, load: f64) -> u32 {
        let (next, wanted) = (self.scale + 1, self.wanted());
        // Without the clock of the chip its load tells little, only a try does.
        let blind = self.whole && self.clock.is_none();
        let could = |scale: u32| if blind { self.calm > 0 } else { self.needs(load, scale, MORE) <= wanted };
        let held = match self.held {
            Some((scale, _)) if !could(scale) => Some((scale, self.hold())),
            Some((_, 0 | 1)) => None,
            held => held.map(|(scale, left)| (scale, left - 1)),
        };
        let hope = if could(next) { self.hope + 1 } else { 0 };
        let should = !self.whole || self.needs(load, next, BASE) <= wanted;
        (self.held, self.hope) = (held, hope);
        self.doubt = if should { self.doubt.saturating_sub(1) } else { SOON };
        self.free = if held.is_some() { 0 } else { self.free + 1 };
        if self.free > FORGET {
            self.failed = 0;
        }
        let top = held.map_or(self.max, |(scale, _)| self.max.min(scale - 1));
        if self.doubt == 0 {
            self.best(load, top, wanted)
        } else if hope.min(self.calm) >= if blind { CALM } else { SOON } {
            next.min(top)
        } else {
            self.scale
        }
    }
    /// How much of its time the graphics chip needed at last, at its highest clock, and
    /// which share of that clock it ran at. For the log.
    pub fn work(&self) -> (f64, Option<f64>) {
        (self.load, self.clock)
    }
    /// Share of its highest clock that the graphics chip runs at now.
    pub fn clocked(&mut self, share: Option<f64>) {
        self.clock = share.map(|now| {
            let now = now.clamp(0.1, 1.);
            self.clock.map_or(now, |old| old + (now - old) * 0.1)
        });
    }
    /// The video memory is full, whatever the graphics chip needs.
    pub fn crowded(&mut self) {
        if self.auto && self.scale > 1 && self.settle == 0 {
            self.give_up(self.scale - 1);
        }
    }
    /// Goes down and stays away from the present scale for a while. More steps in that
    /// time belong to the same heavy scene and are not another failure.
    fn give_up(&mut self, scale: u32) {
        if self.held.is_none() {
            self.failed += 1;
        }
        self.held = Some((self.scale, self.hold()));
        self.change(scale);
    }
    fn hold(&self) -> u32 {
        HOLD << self.failed.saturating_sub(1).min(3)
    }
    fn change(&mut self, scale: u32) {
        self.before = Some((self.scale, self.load));
        self.scale = scale;
        self.settle = 1;
        (self.calm, self.hope) = (0, 0);
    }
    fn clear(&mut self) {
        (self.used, self.time) = Default::default();
        (self.fields, self.late) = (0, 0);
    }
    /// A pause, a loaded state or fast forward: the fields so far tell nothing.
    pub fn restart(&mut self) {
        self.clear();
        self.settle = self.settle.max(1);
    }
}

/// The part of a counter that is new. It starts again when somebody takes a profile.
pub(super) fn newer(total: u64, seen: &mut u64) -> Duration {
    let new = total.checked_sub(*seen).unwrap_or(total);
    *seen = total;
    Duration::from_nanos(new)
}

pub(super) fn tell(notice: &std::sync::Mutex<Option<String>>, text: Option<String>) {
    if let Some(text) = text {
        *notice.lock().unwrap() = Some(text);
    }
}

/// Scales of a menu that a core has. The first entry is Auto.
pub(crate) fn choices<'a>(all: &'a [(u8, &'a str)], max: u32) -> &'a [(u8, &'a str)] {
    &all[..all.partition_point(|c| u32::from(c.0) <= max)]
}

#[cfg(test)]
mod tests {
    use super::*;
    const BUDGET: Duration = Duration::from_micros(16_667);

    /// Plays a game on a chip that keeps itself half busy at least, by a lower clock. Needs
    /// 1.8 ms and 0.5 more for each picture of 1x at the full clock.
    fn play(s: &mut GpuScale, more: f64, known: bool, fields: u32) -> Vec<u32> {
        let mut seen = vec![];
        for _ in 0..fields {
            let k = f64::from(s.pick(0, 4).0);
            let least = (1.8 + 0.5 * k * k) * more;
            let clock = (least / 1e3 / BUDGET.as_secs_f64() / 0.75).clamp(0.3, 1.);
            s.clocked(known.then_some(clock));
            let ms = least / clock;
            s.field(Duration::from_secs_f64(ms / 1e3), BUDGET, ms > 16.6);
            seen.push(k as u32);
        }
        seen
    }

    #[test]
    fn a_low_clock_does_not_look_like_a_busy_chip() {
        for known in [true, false] {
            for start in 1..=4 {
                let mut s = GpuScale::whole(start);
                let calm = play(&mut s, 1., known, 900);
                assert_eq!(calm[800..].iter().min(), Some(&4), "from {start} {known}");
                // Three times as much work is too much for 4x and 3x.
                let heavy = play(&mut s, 3., known, 600);
                // Without the clock only a try can tell.
                let above = heavy[90..].iter().filter(|k| **k > 2).count();
                assert!(above <= if known { 0 } else { 48 }, "from {start} {known}: {above}");
                assert_eq!(heavy.iter().filter(|k| **k == 1).count(), 0);
                assert_eq!(play(&mut s, 1., known, 6000)[5999], 4, "from {start} {known}");
            }
        }
    }

    /// Plays a game that needs so many milliseconds at 1x, 2x and so on, at the full clock.
    fn level(s: &mut GpuScale, ms: &[f64], fields: usize) -> Vec<u32> {
        let field = |_| {
            let scale = s.pick(0, ms.len() as u32).0;
            let ms = ms[scale as usize - 1];
            s.clocked(Some(1.));
            s.field(Duration::from_secs_f64(ms / 1e3), BUDGET, ms > 16.6);
            scale
        };
        (0..fields).map(field).collect()
    }
    #[test]
    fn several_steps_down_in_a_row_are_one_failure() {
        let mut s = GpuScale::whole(4);
        assert_eq!(play(&mut s, 3., true, 36)[35], 2);
        assert_eq!(play(&mut s, 8., true, 36)[35], 1);
        // Ten seconds, and some for the way up.
        assert_eq!(play(&mut s, 1., true, 720)[719], 4);
    }
    /// The scene gets light at the same time as the scale goes down. That looks as if
    /// all of the work were in the pixels, and 2x far too much.
    #[test]
    fn a_heavy_moment_does_not_keep_the_scale_down() {
        let mut s = GpuScale::whole(2);
        level(&mut s, &[5.8, 20.], 24);
        assert_eq!(level(&mut s, &[5.8, 11.5], 540), [1; 540]);
        assert_eq!(level(&mut s, &[5.8, 11.5], 6000)[150..], [2; 5850]);
    }
    /// 2x looks possible at 1x and is too much. One try tells.
    #[test]
    fn the_cost_of_a_step_is_remembered() {
        let (mut s, heavy, light) = (GpuScale::whole(2), [6., 18.], [2., 4.]);
        level(&mut s, &heavy, 24);
        let tries = level(&mut s, &heavy, 200 * 60).iter().filter(|scale| **scale == 2).count();
        assert_eq!(tries, 24);
        assert_eq!(level(&mut s, &light, 24 * 60)[1439], 2);
    }
    /// Most of the work does not grow with the pixels. Only a try can show that.
    #[test]
    fn a_scale_that_could_fit_gets_a_try() {
        let mut s = GpuScale::whole(1);
        // 11.5 ms at 2x would be 14.5 with the usual share.
        assert_eq!(level(&mut s, &[8.3, 11.5, 22.5, 40.], 6000)[360..], [2; 5640]);
    }
    /// Light and heavy scenes in turn, each for some seconds.
    #[test]
    fn scenes_in_turn_do_not_change_the_scale_all_the_time() {
        let mut s = GpuScale::whole(4);
        let mut seen = vec![];
        for _ in 0..20 {
            seen.extend(level(&mut s, &[1., 2., 4., 7.], 720));
            seen.extend(level(&mut s, &[6.7, 11.5, 22.5, 40.], 240));
        }
        let changes = seen.chunk_by(|a, b| a == b).count() - 1;
        assert!(changes <= 8, "{changes}");
        assert_eq!(seen.last(), Some(&2));
    }
    /// A level at 60 fps, a picture of the game while it loads, and the next level.
    #[test]
    fn a_loading_screen_does_not_bring_back_what_was_too_much() {
        let (mut s, heavy) = (GpuScale::whole(4), [6.7, 11.5, 22.5, 40.]);
        assert_eq!(level(&mut s, &heavy, 600)[24..], [2; 576]);
        assert_eq!(level(&mut s, &[0.3, 0.5, 0.8, 1.2], 280), [2; 280]);
        assert_eq!(level(&mut s, &heavy, 600), [2; 600]);
        // A light level gets it back.
        assert_eq!(level(&mut s, &[1., 2., 4., 7.], 900)[899], 4);
    }
    /// The same for a scale that was not used, since it would have been too much.
    #[test]
    fn a_short_light_scene_does_not_change_the_scale() {
        let (mut s, heavy, light) = (GpuScale::whole(2), [3., 5., 10., 17.], [1., 2., 4., 7.]);
        assert_eq!(level(&mut s, &heavy, 240)[48..], [3; 192]);
        assert_eq!(level(&mut s, &light, 240), [3; 240]);
        assert_eq!(level(&mut s, &heavy, 240), [3; 240]);
        assert_eq!(level(&mut s, &light, 420)[419], 4);
    }

    /// Stops of a game with little to draw have other reasons.
    #[test]
    fn stops_of_the_processor_do_not_lower_the_scale() {
        let mut s = GpuScale::whole(2);
        for n in 0..900 {
            let k = f64::from(s.pick(0, 4).0);
            s.clocked(Some(0.5));
            s.field(Duration::from_secs_f64((1. + 0.3 * k * k) / 1e3), BUDGET, n % 60 < 20);
        }
        assert_eq!(s.pick(0, 4).0, 4);
    }

    /// Full video memory counts, even if the graphics chip has little to do.
    #[test]
    fn full_memory_lowers_the_scale_for_a_while() {
        let mut s = GpuScale::whole(4);
        s.pick(0, 4);
        for _ in 0..24 {
            s.field(Duration::from_millis(3), BUDGET, false);
        }
        s.crowded();
        assert_eq!(s.pick(0, 4).0, 3);
        for _ in 0..240 {
            s.field(Duration::from_millis(3), BUDGET, false);
        }
        assert_eq!(s.pick(0, 4).0, 3);
    }

    /// Milliseconds for the graphics chip at 1x, a game that is behind if that is too much.
    fn run(s: &mut GpuScale, ms: f64, fields: u32) -> u32 {
        for _ in 0..fields {
            let k = f64::from(s.pick(0, 8).0);
            let gpu = Duration::from_secs_f64(ms * k * k / 1e3);
            s.field(gpu, BUDGET, gpu > BUDGET);
        }
        s.pick(0, 8).0
    }
    #[test]
    fn auto_reaches_the_highest_scale_within_two_seconds() {
        assert_eq!(run(&mut GpuScale::new(2), 0.05, 120), 8);
        // 0.4 ms at 1x are 6.4 ms at 4x and 10 ms at 5x, more than half of a field.
        assert_eq!(run(&mut GpuScale::new(2), 0.4, 120), 4);
        assert_eq!(run(&mut GpuScale::new(2), 9., 120), 1);
    }
    #[test]
    fn a_heavy_scene_takes_one_step_and_the_scale_comes_back() {
        let mut s = GpuScale::new(2);
        assert_eq!(run(&mut s, 0.1, 120), 8);
        assert_eq!(run(&mut s, 0.6, 24), 3);
        // Not at once, which would only repeat the same.
        assert!(run(&mut s, 0.1, 300) < 8);
        assert_eq!(run(&mut s, 0.1, 400), 8);
    }
    #[test]
    fn a_busy_processor_does_not_cost_sharpness() {
        let mut s = GpuScale::new(2);
        for _ in 0..200 {
            s.pick(0, 6);
            s.field(Duration::from_millis(1), BUDGET, true);
        }
        assert_eq!(s.pick(0, 6).0, 6);
    }
    #[test]
    fn every_choice_of_the_user_is_confirmed_once() {
        let mut s = GpuScale::new(2);
        assert_eq!(s.pick(0, 6), (2, None));
        assert_eq!(s.pick(4, 6), (4, Some("Internal resolution: 4x".into())));
        assert_eq!(s.pick(4, 6), (4, None));
        for _ in 0..100 {
            s.field(BUDGET * 3, BUDGET, true);
        }
        assert_eq!(s.pick(4, 6).0, 4);
        assert_eq!(s.pick(8, 6).0, 6);
        assert!(s.pick(0, 6).1.unwrap().contains("now 6x"));
        // A smaller window limits both.
        assert_eq!(s.pick(0, 3).0, 3);
        let all = [(0, "Auto"), (1, "1x"), (2, "2x"), (3, "3x")];
        assert_eq!(choices(&all, 2).len(), 3);
        assert_eq!(choices(&all, 8).len(), 4);
    }
    #[test]
    fn counters_may_start_again() {
        let mut seen = 0;
        assert_eq!(newer(500, &mut seen), Duration::from_nanos(500));
        assert_eq!(newer(700, &mut seen), Duration::from_nanos(200));
        assert_eq!(newer(30, &mut seen), Duration::from_nanos(30));
    }
    #[test]
    fn a_notice_is_only_written_when_there_is_one() {
        let notice = std::sync::Mutex::new(Some("old".to_string()));
        tell(&notice, None);
        assert_eq!(notice.lock().unwrap().as_deref(), Some("old"));
        tell(&notice, Some("new".into()));
        assert_eq!(notice.lock().unwrap().as_deref(), Some("new"));
    }

    /// Steps between whole scales: a chip that is too slow for 4K does not fall back to the
    /// size of the game, and one with time left goes on.
    #[test]
    fn auto_uses_the_sizes_in_between() {
        const SIZES: [f64; 6] = [1., 4. / 3., 5. / 3., 2., 3., 4.];
        let play = |s: &mut GpuScale, base: f64, pixels: f64, sizes: &[f64], fields: usize| -> Vec<f64> {
            let field = |_| {
                let size = sizes[s.pick_step(0, None, sizes).0 as usize - 1];
                let ms = base + pixels * size * size;
                s.clocked(Some(1.));
                s.field(Duration::from_secs_f64(ms / 1e3), BUDGET, ms > 16.6);
                size
            };
            (0..fields).map(field).collect()
        };
        let mut s = GpuScale::whole(2);
        // The first list keeps the scale from before.
        assert_eq!(play(&mut s, 2.5, 2., &SIZES, 1), [2.]);
        assert_eq!(play(&mut s, 2.5, 2., &SIZES, 900)[899], 2.);
        // Twice the work: 21 ms at 4K, 16.1 at 1800p and 12.1 at 1440p.
        let heavy = play(&mut s, 5., 4., &SIZES, 1200);
        assert!(heavy[60..].iter().all(|size| *size == SIZES[1] || *size == SIZES[2]), "{heavy:?}");
        assert_eq!(play(&mut s, 1., 0.5, &SIZES, 6000)[5999], 4.);
        // The same size in another list, and the closest one below in a third.
        assert_eq!(play(&mut s, 1., 0.5, &[1., 2., 3., 4.], 1), [4.]);
        assert_eq!(play(&mut s, 1., 0.5, &[1., 1.5, 2., 2.5, 3.], 1), [3.]);
        assert_eq!(s.pick_step(0, None, &[1., 1.5]), (2, false));
        assert_eq!(s.pick_step(1, Some(1), &[1., 1.5]), (1, true));
    }
}
