//! What a savestate that is being loaded is waiting for, for the screen over the game.
//!
//! The user interface notes the request and the result, and the core reads the file with
//! [`read`]. So every core has the screen without doing anything for it. Only one game
//! runs at a time, so there is one place for all of them.
use super::psx::StateReq;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A load that is over sooner needs no screen.
const SHOWN_AFTER: Duration = Duration::from_millis(250);
/// The first picture may never come, if the game is paused for example.
const PICTURE_LIMIT: Duration = Duration::from_secs(8);
const CHUNK: u64 = 2 << 20;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// The core has not got to the request yet.
    Asked,
    Reading { done: u64, size: u64 },
    Restoring,
    /// The state is in place. The number is the picture that was there before.
    Picture(Option<u64>),
}

#[derive(Clone, Copy, Debug)]
struct Load {
    slot: u8,
    stage: Stage,
    begun: Instant,
    /// When the stage began.
    since: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct View {
    pub title: String,
    pub stage: &'static str,
    /// Bytes that are read and the size of the file.
    pub bytes: Option<(u64, u64)>,
    /// Why this takes a while.
    pub why: String,
    /// Fades in, 0 to 1.
    pub alpha: f32,
}

struct Loading(Mutex<Option<Load>>);
static LOADING: Loading = Loading(Mutex::new(None));

impl Loading {
    fn with<T>(&self, f: impl FnOnce(&mut Option<Load>) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|p| p.into_inner()))
    }
    fn stage(&self, stage: Stage, now: Instant) {
        self.with(|load| {
            if let Some(load) = load {
                if std::mem::discriminant(&load.stage) != std::mem::discriminant(&stage) {
                    load.since = now
                }
                load.stage = stage
            }
        })
    }
    fn asked(&self, req: &StateReq, now: Instant) {
        if let StateReq::Load(slot) = *req {
            self.with(|load| *load = Some(Load { slot, stage: Stage::Asked, begun: now, since: now }))
        }
    }
    /// A message of the core. Only the ones about loading matter.
    fn told(&self, message: &str, now: Instant) {
        let over = ["failed", "is empty", "No quick save"];
        if over.iter().any(|s| message.contains(s)) {
            self.with(|load| *load = None)
        } else if message.contains("loaded") {
            self.stage(Stage::Picture(None), now)
        }
    }
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        let mut bytes = Vec::with_capacity(size as usize);
        loop {
            self.stage(Stage::Reading { done: bytes.len() as u64, size }, Instant::now());
            if file.by_ref().take(CHUNK).read_to_end(&mut bytes)? == 0 {
                break;
            }
        }
        self.stage(Stage::Restoring, Instant::now());
        Ok(bytes)
    }
    /// What to show while picture number `seq` is on the screen. A paused game shows
    /// no more than one picture.
    fn view(&self, seq: u64, paused: bool, now: Instant) -> Option<View> {
        let load = self.with(|load| {
            let l = load.as_mut()?;
            if let Stage::Picture(before) = &mut l.stage {
                let before = *before.get_or_insert(seq);
                if paused || seq != before || now.saturating_duration_since(l.since) > PICTURE_LIMIT {
                    *load = None
                }
            }
            *load
        })?;
        let shown = now.saturating_duration_since(load.begun).checked_sub(SHOWN_AFTER)?;
        let time = now.saturating_duration_since(load.since);
        let slow = time > Duration::from_millis(700);
        let (stage, bytes, why) = match load.stage {
            Stage::Asked => ("Waiting for the game…", None, String::new()),
            Stage::Reading { done: 0, size } => {
                let why = if slow { "The drive has to start up first. That can take a few seconds." } else { "" };
                ("Waiting for the drive…", Some((0, size)), why.into())
            }
            Stage::Reading { done, size } => {
                let rate = done as f64 / 1048576. / time.as_secs_f64().max(0.001);
                let why = if slow {
                    format!("The savestate has {} MiB and this drive reads {rate:.0} MiB per second.", size >> 20)
                } else {
                    String::new()
                };
                ("Reading the savestate", Some((done, size)), why)
            }
            Stage::Restoring => ("Restoring the game…", None, String::new()),
            Stage::Picture(_) => {
                let why = if slow { "The shaders and textures of this scene are being prepared." } else { "" };
                ("Preparing graphics…", None, why.into())
            }
        };
        let title = match load.slot {
            super::psx::QUICK_STATE => "Loading quick save".into(),
            n => format!("Loading savestate {n}"),
        };
        Some(View { title, stage, bytes, why, alpha: (shown.as_secs_f32() / 0.15).min(1.) })
    }
}

pub(super) fn asked(req: &StateReq) {
    LOADING.asked(req, Instant::now())
}
pub(super) fn told(message: &str) {
    LOADING.told(message, Instant::now())
}
/// The game is over.
pub(super) fn end() {
    LOADING.with(|load| *load = None)
}
/// Like `std::fs::read`, with the progress on the screen.
pub(super) fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    LOADING.read(path.as_ref())
}
/// A load is under way, so the window has to be drawn again soon.
pub(super) fn active() -> bool {
    LOADING.with(|load| load.is_some())
}
pub(super) fn view(seq: u64, paused: bool) -> Option<View> {
    LOADING.view(seq, paused, Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_tells_every_step_of_a_load() {
        let l = Loading(Mutex::new(None));
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let stage = |seq, at| l.view(seq, false, ms(at)).map(|v| (v.stage, v.bytes, v.why.is_empty()));
        l.asked(&StateReq::Save(2), t);
        assert_eq!(stage(5, 900), None);
        l.asked(&StateReq::Load(2), t);
        // A quick one never shows anything.
        assert_eq!(stage(5, 200), None);
        assert_eq!(stage(5, 300), Some(("Waiting for the game…", None, true)));
        // The end of an earlier save is not the end of this.
        l.told("State saved to slot 1", ms(300));
        l.stage(Stage::Reading { done: 0, size: 200 << 20 }, ms(300));
        assert_eq!(stage(5, 400), Some(("Waiting for the drive…", Some((0, 200 << 20)), true)));
        assert_eq!(stage(5, 1500), Some(("Waiting for the drive…", Some((0, 200 << 20)), false)));
        l.stage(Stage::Reading { done: 100 << 20, size: 200 << 20 }, ms(1800));
        let view = l.view(5, false, ms(1300)).unwrap();
        assert_eq!(view.title, "Loading savestate 2");
        assert_eq!(view.why, "The savestate has 200 MiB and this drive reads 100 MiB per second.");
        l.stage(Stage::Restoring, ms(2400));
        assert_eq!(stage(6, 2400), Some(("Restoring the game…", None, true)));
        l.told("State loaded from slot 2", ms(2500));
        assert_eq!(stage(6, 2500), Some(("Preparing graphics…", None, true)));
        assert_eq!(stage(6, 3500), Some(("Preparing graphics…", None, false)));
        assert_eq!(stage(7, 3600), None);
        assert_eq!(stage(7, 3700), None);
        // A failure ends it at once and a game without new pictures does later.
        l.asked(&StateReq::Load(3), t);
        l.told("Slot 3 is empty", ms(10));
        assert_eq!(stage(7, 900), None);
        l.asked(&StateReq::Load(0), t);
        l.told("Quick state loaded", ms(10));
        assert_eq!(l.view(7, false, ms(900)).unwrap().title, "Loading quick save");
        assert_eq!(stage(7, 9000), None);
        l.asked(&StateReq::Load(1), t);
        l.told("State loaded from slot 1", ms(10));
        assert_eq!(l.view(7, true, ms(900)), None);
    }

    #[test]
    fn reading_gives_the_whole_file_and_the_next_step() {
        let path = std::env::temp_dir().join(format!("aes-state-load-{}", std::process::id()));
        let data: Vec<u8> = (0..CHUNK * 2 + 77).map(|i| (i * 7 >> 3) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let l = Loading(Mutex::new(None));
        l.asked(&StateReq::Load(1), Instant::now());
        assert!(l.read(&path).unwrap() == data);
        assert_eq!(l.0.lock().unwrap().unwrap().stage, Stage::Restoring);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(l.read(&path).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
