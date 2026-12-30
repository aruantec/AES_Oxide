//! Keeps the pictures of a core in step with the display.
//!
//! A console has 59.94 pictures per second, and most displays have 60, 120 or
//! 240 refreshes. So one picture stays for a refresh longer every few seconds,
//! and around that moment chance decides about each of them. A core that keeps
//! step runs a thousandth faster, which nobody sees or hears, and each picture
//! comes to the window in the middle between two refreshes.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

/// A larger difference would be another speed.
const MOST: f64 = 0.003;
/// Part of the speed that brings pictures back to the middle, for one that is
/// off by a whole refresh.
const PULL: f64 = 0.002;

/// One refresh of the display, and the seconds between two.
#[derive(Clone, Copy, Debug)]
struct Refresh {
    at: Instant,
    period: f64,
}

/// Seconds between two times, less than none if the second one is before.
fn between(a: Instant, b: Instant) -> f64 {
    b.saturating_duration_since(a).as_secs_f64() - a.saturating_duration_since(b).as_secs_f64()
}

#[derive(Default)]
struct State {
    /// How much too early pictures come, as a part of a refresh.
    early: f64,
    /// When the last picture was due, and its moment.
    last: Option<(Instant, Instant)>,
}

pub(super) struct Beat {
    /// Seconds between two refreshes of the console.
    own: f64,
    display: Arc<Mutex<Option<Refresh>>>,
    watch: Once,
    state: Mutex<State>,
}

impl Default for Beat {
    /// For a console with 59.94 pictures per second, like most of them.
    fn default() -> Self {
        Self { own: 1.001 / 60., display: Default::default(), watch: Once::new(), state: Default::default() }
    }
}

impl Beat {
    /// The display and how much faster the console has to be for it.
    fn display(&self) -> Option<(Refresh, f64)> {
        let display = (*self.display.lock().unwrap_or_else(|p| p.into_inner()))?;
        let refreshes = self.own / display.period;
        let ratio = refreshes / refreshes.round().max(1.);
        ((ratio - 1.).abs() < MOST).then_some((display, ratio))
    }

    /// The speed of the core until the next picture.
    pub fn speed(&self) -> f64 {
        let early = self.state.lock().unwrap_or_else(|p| p.into_inner()).early;
        self.display().map_or(1., |(_, ratio)| ratio - PULL * early)
    }

    /// The moment for a picture that is due at some time of the console, and can
    /// be shown from `ready` on.
    pub fn place(&self, due: Instant, ready: Instant) -> Instant {
        self.watch.call_once(|| watch(&self.display));
        let display = self.display();
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some((Refresh { at, period }, _)) = display else {
            *state = State::default();
            return ready;
        };
        let mut rest = 1. - (between(at, ready) / period + 0.5).rem_euclid(1.);
        // Pictures close to a border would change sides again and again. One that
        // could be a refresh earlier than its distance to the last one stays there.
        if let Some((before, shown)) = state.last {
            let wanted = between(ready, shown) / period + (between(before, due) / period).round();
            if rest < 0.3 && (wanted - rest - 1.).abs() < 0.5 {
                rest += 1.;
            }
        }
        state.early = rest - 0.5;
        let moment = ready + Duration::from_secs_f64(rest * period);
        state.last = Some((due, moment));
        moment
    }
}

/// Finds the refreshes of a display in the times at which somebody woke up for
/// them, which is a little late, and sometimes a lot.
#[derive(Default)]
struct Grid {
    /// The number of a refresh, and when somebody woke up for it.
    woken: VecDeque<(i64, Instant)>,
    period: f64,
}

impl Grid {
    /// So many have to follow each other at first, and so many count later.
    const FIRST: usize = 33;
    const KEPT: usize = 64;

    fn add(&mut self, now: Instant) -> Option<Refresh> {
        let number = match self.woken.back() {
            Some((n, last)) if self.period > 0. => n + (between(*last, now) / self.period).round().max(1.) as i64,
            Some((n, _)) => n + 1,
            None => 0,
        };
        self.woken.push_back((number, now));
        let count = self.woken.len();
        if count < Self::FIRST {
            return None;
        }
        if self.period == 0. {
            let two = self.woken.iter().zip(self.woken.iter().skip(1));
            let mut lengths: Vec<f64> = two.map(|(a, b)| between(a.1, b.1)).collect();
            lengths.sort_by(f64::total_cmp);
            self.period = lengths[lengths.len() / 2].max(1e-3);
        }
        // Nobody wakes up too early, so the earliest one of each half is best.
        let (first, begin) = self.woken[0];
        let late = |one: &(i64, Instant)| between(begin, one.1) - (one.0 - first) as f64 * self.period;
        let best = |part: std::ops::Range<usize>| self.woken.range(part).min_by(|a, b| late(a).total_cmp(&late(b)));
        let (a, b) = (*best(0..count / 2)?, *best(count / 2..count)?);
        let period = between(a.1, b.1) / (b.0 - a.0) as f64;
        let wrong = |one: &&(i64, Instant)| (between(b.1, one.1) - (one.0 - b.0) as f64 * period).abs() > period / 4.;
        if self.woken.iter().filter(wrong).count() > count / 4 {
            // It has another speed now, or none.
            *self = Self::default();
            return None;
        }
        self.period = period;
        if count > Self::KEPT {
            self.woken.pop_front();
        }
        Some(Refresh { at: b.1, period })
    }
}

/// Follows the display with our window, or the main one, until nobody asks for it
/// any more.
#[cfg(windows)]
fn watch(display: &Arc<Mutex<Option<Refresh>>>) {
    let display = Arc::downgrade(display);
    let work = move || {
        let (mut grid, mut screen, mut last) = (Grid::default(), None, Instant::now());
        for round in 0u32.. {
            if round % 128 == 0 {
                let now = Screen::find(screen.as_ref());
                if now.as_ref().map(|one| one.monitor) != screen.as_ref().map(|one: &Screen| one.monitor) {
                    grid = Grid::default();
                }
                screen = now;
            }
            let woken = screen.as_ref().is_some_and(Screen::wait);
            let now = Instant::now();
            // Without a picture on the display some drivers do not wait at all.
            let known = if woken && between(last, now) > 1e-3 { grid.add(now) } else { None };
            last = now;
            let Some(display) = display.upgrade() else { return };
            *display.lock().unwrap_or_else(|p| p.into_inner()) = known;
            drop(display);
            if !woken {
                std::thread::sleep(Duration::from_millis(500));
            } else if known.is_some() {
                std::thread::sleep(Duration::from_millis(90));
            }
        }
    };
    let _ = std::thread::Builder::new().name("aes-display".into()).spawn(work);
}

#[cfg(not(windows))]
fn watch(_: &Arc<Mutex<Option<Refresh>>>) {}

#[cfg(windows)]
struct Screen {
    output: windows::Win32::Graphics::Dxgi::IDXGIOutput,
    monitor: windows::Win32::Graphics::Gdi::HMONITOR,
}

#[cfg(windows)]
impl Screen {
    /// The one with our window, if that is in front, otherwise the last one.
    fn find(last: Option<&Self>) -> Option<Self> {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow};
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
        // SAFETY: plain questions to the system, and the objects count their users.
        unsafe {
            let window = GetForegroundWindow();
            let mut owner = 0;
            GetWindowThreadProcessId(window, Some(&mut owner));
            let monitor = match last {
                _ if owner == std::process::id() => MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY),
                Some(last) => last.monitor,
                None => MonitorFromWindow(Default::default(), MONITOR_DEFAULTTOPRIMARY),
            };
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let adapters = (0..).map_while(|n| factory.EnumAdapters1(n).ok());
            let mut outputs = adapters.flat_map(|adapter| (0..).map_while(move |n| adapter.EnumOutputs(n).ok()));
            let output = outputs.find(|output| output.GetDesc().is_ok_and(|desc| desc.Monitor == monitor))?;
            Some(Self { output, monitor })
        }
    }

    /// Waits for the next refresh.
    fn wait(&self) -> bool {
        // SAFETY: the object lives as long as the call.
        unsafe { self.output.WaitForVBlank() }.is_ok()
    }
}

/// All refreshes of the display, to see for how many of them pictures stay.
#[cfg(all(test, windows))]
pub(super) struct Refreshes {
    seen: Arc<Mutex<Vec<Instant>>>,
}

#[cfg(all(test, windows))]
impl Refreshes {
    pub fn watch() -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let list = Arc::downgrade(&seen);
        std::thread::spawn(move || {
            let Some(screen) = Screen::find(None) else { return };
            while screen.wait()
                && let Some(list) = list.upgrade()
            {
                list.lock().unwrap().push(Instant::now());
            }
        });
        Self { seen }
    }

    /// How often pictures of these times stayed for so many refreshes, and where
    /// between two of them the pictures came.
    pub fn stays(&self, pictures: &[Instant]) -> String {
        let seen = self.seen.lock().unwrap();
        let mut stays = std::collections::BTreeMap::<usize, usize>::new();
        let number = |time: &Instant| seen.partition_point(|refresh| refresh <= time);
        for two in pictures.windows(2) {
            *stays.entry(number(&two[1]) - number(&two[0])).or_default() += 1;
        }
        let place = |time: &Instant| Some(between(*seen.get(number(time).checked_sub(1)?)?, *time) * 1e3);
        let mut places: Vec<f64> = pictures.iter().filter_map(place).collect();
        places.sort_by(f64::total_cmp);
        let part = |n: usize| places.get(places.len() * n / 100).copied().unwrap_or(0.);
        format!("{stays:?}, {:.1} to {:.1} ms after one, mostly {:.1}", part(2), part(98), part(50))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(rate: f64) -> (Beat, Instant) {
        let (beat, start) = (Beat::default(), Instant::now());
        beat.watch.call_once(|| ());
        *beat.display.lock().unwrap() = Some(Refresh { at: start + Duration::from_micros(3_100), period: 1. / rate });
        (beat, start)
    }

    fn uneven(shown: &[Instant]) -> usize {
        shown.windows(2).filter(|two| (between(two[0], two[1]) * 1e3 - 1000. / 60.).abs() > 0.01).count()
    }

    #[test]
    fn pictures_stay_for_the_same_number_of_refreshes() {
        for rate in [60., 120., 240.] {
            let (beat, mut due) = with(rate);
            let (mut shown, mut speeds) = (Vec::new(), 0.);
            for n in 0..12_000u64 {
                // Some come a little later than others.
                let ready = due + Duration::from_micros(n * 7_919 % 2_500);
                shown.push(beat.place(due, ready));
                assert!(*shown.last().unwrap() >= ready);
                let speed = beat.speed();
                assert!((speed - 1.).abs() < 0.003, "{speed}");
                speeds += speed;
                due += Duration::from_secs_f64(beat.own / speed);
            }
            assert!((speeds / 12_000. - 1.001).abs() < 0.0002, "{speeds}");
            // At the start they can be at a border.
            assert!(uneven(&shown[..2_000]) <= 2 && uneven(&shown[2_000..]) == 0, "{rate}");
        }
    }

    #[test]
    fn pictures_at_a_border_do_not_change_sides() {
        let (beat, start) = with(120.);
        // Borders are half a refresh after each of them.
        let border = start + Duration::from_micros(3_100) + Duration::from_nanos(8_333_333 / 2);
        let place = |n: u64| {
            let due = border + Duration::from_nanos(16_666_667 * n);
            beat.place(due, due + Duration::from_micros(n % 2 * 400) - Duration::from_micros(200))
        };
        let shown: Vec<_> = (0..50).map(place).collect();
        assert!(uneven(&shown) <= 1, "{}", uneven(&shown));
    }

    #[test]
    fn other_displays_change_nothing() {
        for beat in [with(144.).0, with(75.).0] {
            let now = Instant::now();
            assert_eq!((beat.place(now, now), beat.speed()), (now, 1.));
        }
    }

    #[test]
    fn refreshes_are_found_by_those_who_wake_up_late() {
        let start = Instant::now();
        let mut grid = Grid::default();
        let mut add = |number: u64, rate: f64| {
            let late = match number * 7_919 % 11 {
                0 => number * 104_729 % 3_000,
                _ => 20 + number * 104_729 % 60,
            };
            let at = start + Duration::from_secs_f64(number as f64 / rate) + Duration::from_micros(late);
            grid.add(at)
        };
        assert!((0..32).all(|n| add(n, 119.88).is_none()));
        let found = add(32, 119.88).unwrap();
        assert!((found.period * 119.88 - 1.).abs() < 5e-4, "{found:?}");
        let found = (0..80).map(|n| add(40 + n * 12, 119.88)).last().unwrap().unwrap();
        assert!((found.period * 119.88 - 1.).abs() < 2e-5, "{found:?}");
        let away = (between(start, found.at) * 119.88).rem_euclid(1.);
        assert!(away < 0.02, "{away}");
        // A display with another speed is found too.
        let last = (0..200).map(|n| add(2_000 + n, 144.)).last().unwrap().unwrap();
        assert!((last.period * 144. - 1.).abs() < 1e-3, "{last:?}");
    }

    #[test]
    #[cfg(windows)]
    fn the_display_tells_its_refreshes() {
        // There is none in some sessions.
        let Some(screen) = Screen::find(None) else { return };
        let mut grid = Grid::default();
        let found = (0..200).find_map(|_| screen.wait().then(|| grid.add(Instant::now()))?);
        println!("{:?}", found.map(|one| 1. / one.period));
        assert!(found.is_none_or(|one| one.period < 0.1));
    }
}
