//! AruanPS2 runs in-process on its own thread. The core is linked into AES.
use aruanbx::ps2 as startup_rom;
use aruanps2::{Ps2, bios::{self, BiosFiles, LocalTime}, memcard::{Card, Timestamp}};
use chrono::{Datelike, Timelike};

use super::{psx, wgc, xenia};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
struct Shared {
    frames: Arc<Mutex<wgc::FrameSlot>>,
    texture: Arc<Mutex<Option<Arc<wgpu::Texture>>>>,
    no_sharing: AtomicBool,
    render: Arc<wgc::RenderShared>,
    gpu: Arc<wgc::GpuState>,
    slot: AtomicU32,
    request: Mutex<Option<psx::StateReq>>,
    notice: Mutex<Option<String>>,
    dump: AtomicBool,
    hardware: AtomicBool,
    scale: AtomicU32,
    active_scale: AtomicU32,
    speed_percent: AtomicU32,
    smooth_textures: AtomicBool,
    aa: AtomicBool,
    patches: super::ps2_patches::Live,
    input: AtomicU64,
    paused: AtomicBool,
    stop: AtomicBool,
    loaded: AtomicBool,
    error: Mutex<Option<String>>,
    /// When each picture reached the window, and what it shows.
    #[cfg(test)]
    deliveries: Arc<Mutex<Vec<(Instant, u64)>>>,
}

const MAX_SCALE: u32 = 8;

// Give alternating expensive and light fields time to catch up. A
// long interruption starts a new clock so input never races to catch up.
fn field_deadline(previous: Instant, interval: Duration, now: Instant) -> Instant {
    let next = previous + interval;
    if now.saturating_duration_since(next) > interval * 4 { now } else { next }
}

/// The resolution Auto runs at. It falls only while the emulation keeps waiting
/// for the GPU: CPU-heavy fields cannot justify throwing away image detail. A
/// step up is a trial. One the GPU could not follow is not tried again for a
/// while, longer each time: each trial is a short slowdown.
struct AutoScale {
    level: u32,
    /// What the adapter can do, and what the last failed trial left.
    limit: u32,
    ceiling: u32,
    /// Fields until the ceiling is lifted, and for how long it is set next.
    hold: u32,
    backoff: u32,
    /// Separate retries below the normal starting scale. A demanding
    /// scene above 4x must not lock a later scene at native resolution.
    recovery_backoff: u32,
    /// Fields to ignore after a change: they rebuild the picture memory.
    settle: u32,
    /// Fields, their time and their waits in this window, in field periods.
    fields: u32,
    time: f64,
    wait: f64,
    /// Consecutive fields with time to spare, but for a few.
    calm: u32,
    busy: u32,
}

impl Default for AutoScale {
    fn default() -> Self {
        Self { level: Self::BASE, limit: MAX_SCALE, ceiling: MAX_SCALE, hold: 0, backoff: Self::HOLD, settle: 0,
            recovery_backoff: Self::RETRY,
            fields: 0, time: 0., wait: 0., calm: 0, busy: 0 }
    }
}

impl AutoScale {
    /// Fields per decision: half a second.
    const WINDOW: u32 = 30;
    /// A minute without another trial, at first.
    const HOLD: u32 = 3600;
    const BASE: u32 = 4;
    const RETRY: u32 = 4 * Self::WINDOW;

    fn observe_scale(&mut self, actual: u32) {
        // The adapter may not be able to bind all requested sample planes.
        // Remember that ceiling so we do not repeatedly reallocate them.
        if actual < self.level {
            self.limit = actual.max(1);
            self.level = self.limit;
        }
    }

    fn change(&mut self, level: u32) {
        self.level = level;
        self.settle = 8;
        (self.fields, self.time, self.wait, self.calm, self.busy) = (0, 0., 0., 0, 0);
    }

    /// One field: the time it took, the part of it spent waiting for the GPU,
    /// and the time there is.
    fn record(&mut self, elapsed: u64, wait: u64, budget: u64) {
        if self.hold > 0 {
            self.hold -= 1;
            if self.hold == 0 { self.ceiling = MAX_SCALE; }
        }
        if self.settle > 0 {
            self.settle -= 1;
            return;
        }
        let budget = budget.max(1) as f64;
        let (elapsed, wait) = (elapsed as f64 / budget, wait as f64 / budget);
        // One long interruption is no trend.
        self.time += elapsed.min(3.);
        self.wait += wait.min(3.);
        self.fields += 1;
        self.calm += 1;
        // Near a full CPU field there may still be plenty of GPU headroom.
        // Recover towards the startup scale if the GPU is keeping up.
        let recovering = self.level < Self::BASE;
        self.busy += u32::from(wait > 0.05 || (!recovering && elapsed > 0.8));
        if self.fields == Self::WINDOW {
            let (time, wait) = (self.time / f64::from(self.fields), self.wait / f64::from(self.fields));
            (self.fields, self.time, self.wait) = (0, 0., 0.);
            if time > 1. && wait > 0.1 && self.level > 1 {
                // The GPU's work grows with the square of the scale.
                let fits = (f64::from(self.level) * (0.9 / time).sqrt()) as u32;
                let level = fits.clamp(1, self.level - 1);
                if self.level <= Self::BASE {
                    // A chain of drops during one transition is one failure.
                    if self.hold == 0 || self.ceiling >= Self::BASE {
                        self.hold = self.recovery_backoff;
                        self.recovery_backoff = (2 * self.recovery_backoff).min(Self::HOLD / 3);
                    }
                } else {
                    self.hold = self.backoff;
                    self.backoff = (2 * self.backoff).min(10 * Self::HOLD);
                }
                self.ceiling = self.level - 1;
                self.change(level);
                return;
            }
        }
        let interval = if recovering { 3 } else { 12 } * Self::WINDOW;
        if self.calm == interval {
            let spare = self.busy <= interval / 12;
            if !recovering && self.hold == 0 && self.busy <= Self::WINDOW {
                self.recovery_backoff = Self::RETRY;
            }
            (self.calm, self.busy) = (0, 0);
            if spare && self.level < self.limit.min(self.ceiling) { self.change(self.level + 1); }
        }
    }
}

/// How much faster than a real one the console computes, for patches that ask
/// for it. It goes up while the game leaves out pictures and the PC has time.
/// Where the PC cannot keep up it goes down: the game then leaves out pictures,
/// as on a real console, instead of running slowly. Hiccups change nothing.
struct ConsoleLimit {
    most: u32,
    /// Fields to ignore after a change.
    settle: u32,
    /// The next second is the first one after a step down.
    first: bool,
    /// This second: its fields, their waits, the time of each group of them,
    /// all in field periods, and the number of the last picture before it.
    fields: u32,
    wait: f64,
    groups: [f64; 5],
    seen: u64,
    /// Seconds in a row that were too slow, and that were good.
    slow: u32,
    good: u32,
    /// The speed that was too much and what a field took there, what one may
    /// take now for another trial, the fields until there is one anyway, and
    /// how many it will be after the next failure.
    failed: u32,
    cost: f64,
    room: f64,
    hold: u32,
    backoff: u32,
}

impl Default for ConsoleLimit {
    /// Ignores two seconds: a game that just started is still being translated.
    fn default() -> Self {
        Self { most: 4, settle: 120, first: false, fields: 0, wait: 0., groups: [0.; 5], seen: 0,
            slow: 0, good: 0, failed: Self::NONE, cost: 1., room: 0., hold: 0, backoff: Self::HOLD }
    }
}

impl ConsoleLimit {
    const WINDOW: u32 = 60;
    const NONE: u32 = 99;
    /// Three seconds without another trial, at first; twenty at most.
    const HOLD: u32 = 180;
    const LONGEST: u32 = 1200;

    fn change(&mut self, most: u32) {
        self.most = most;
        self.settle = 8;
    }

    /// One field: the time it took, the part of it that a lower resolution
    /// would still take away, the time there is, the number of the last
    /// picture, and the speed asked for.
    fn record(&mut self, elapsed: u64, wait: u64, budget: u64, picture: u64, wanted: u32) {
        self.hold = self.hold.saturating_sub(1);
        if self.settle > 0 {
            self.settle -= 1;
            self.seen = picture;
            return;
        }
        let budget = budget.max(1) as f64;
        // A group evens out games that draw every second, third or fourth field.
        let each = Self::WINDOW / self.groups.len() as u32;
        self.groups[(self.fields / each) as usize] += elapsed as f64 / budget / f64::from(each);
        self.wait += (wait as f64 / budget).min(3.);
        self.fields += 1;
        if self.fields < Self::WINDOW { return; }
        self.fields = 0;
        let wait = std::mem::take(&mut self.wait) / f64::from(Self::WINDOW);
        let pictures = picture.saturating_sub(std::mem::replace(&mut self.seen, picture));
        let mut groups = std::mem::take(&mut self.groups);
        groups.sort_by(f64::total_cmp);
        let time = groups[groups.len() / 2];
        let now = self.most.min(wanted);
        // The first second at a lower speed tells what the higher one costs.
        if std::mem::take(&mut self.first) { self.room = 0.95 * time / self.cost; }
        self.slow = if time > 1.03 { self.slow + 1 } else { 0 };
        // Nearly the whole second, or most of two in a row. Long fields while
        // something loads or new code is translated are no trend.
        if groups[1] > 1.03 || self.slow > 1 {
            // The resolution goes first.
            if wait > 0.1 || now == 1 { return; }
            (self.failed, self.cost, self.hold, self.good) = (now, time, self.backoff, 0);
            self.backoff = (2 * self.backoff).min(Self::LONGEST);
            self.first = true;
            self.change(((f64::from(now) * 0.9 / time) as u32).clamp((now / 2).max(1), now - 1));
            return;
        }
        if self.slow > 0 { return; }
        if now >= self.failed { self.failed = Self::NONE; }
        self.good += 1;
        if self.good == 10 && self.failed == Self::NONE { self.backoff = Self::HOLD; }
        // A picture that stands still says nothing.
        let missing = (5..u64::from(Self::WINDOW) - 3).contains(&pictures);
        let top = if self.hold == 0 || time < self.room { wanted } else { wanted.min(self.failed - 1) };
        if missing && now < top && time < 0.93 {
            self.change(((f64::from(now) * 0.93 / time) as u32).clamp(now + 1, top));
        }
    }
}

/// What the session log says about the speed: a line for every ten seconds,
/// and one whenever the resolution or the console's speed changes.
struct SpeedLog {
    since: Instant,
    fields: u32,
    late: u32,
    total: u64,
    beside: u64,
    vector: u64,
    gpu: u64,
    longest: u64,
    seen: u64,
    set: (u32, u32),
}

impl SpeedLog {
    fn new(picture: u64) -> Self {
        Self { since: Instant::now(), fields: 0, late: 0, total: 0, beside: 0, vector: 0, gpu: 0, longest: 0, seen: picture, set: (0, 0) }
    }

    /// `set` is the resolution and the console's speed.
    fn field(&mut self, p: &aruanps2::Profile, beside: u64, budget: u64, picture: u64, set: (u32, u32), wanted: u32) {
        if self.set.0 == 0 { self.set = set; }
        self.fields += 1;
        let total = p.total + beside;
        self.late += u32::from(total > budget);
        self.total += total;
        self.beside += beside;
        self.vector += p.vu1;
        self.gpu += p.gpu_wait;
        self.longest = self.longest.max(total);
        if self.fields < 600 && set == self.set { return; }
        let seconds = self.since.elapsed().as_secs_f64().max(0.001);
        let fields = f64::from(self.fields);
        let each = |ns: u64| ns as f64 / fields / 1e6;
        let mut line = format!(
            "PS2 {seconds:.1} s: {:.1} new fps, speed {:.0} %, field {:.1} ms (vector units {:.1}, GPU {:.1}, beside {:.1}, longest {:.0}), {} of {} late, {}x, console x{} of {wanted}",
            picture.saturating_sub(self.seen) as f64 / seconds, fields * budget as f64 / seconds / 1e7,
            each(self.total), each(self.vector), each(self.gpu), each(self.beside), self.longest as f64 / 1e6,
            self.late, self.fields, self.set.0, self.set.1);
        if set != self.set { line += &format!(" -> {}x, console x{}", set.0, set.1); }
        // The disk does not hold up the game.
        std::thread::spawn(move || super::xenia::session_log(&line));
        *self = Self { set, ..Self::new(picture) };
    }
}

pub struct Session {
    pub game: PathBuf,
    pub gamepad: psx::Gamepad,
    shared: Arc<Shared>,
    worker: std::thread::JoinHandle<()>,
}

pub(super) fn root() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("aes-ps2-test-{}", std::process::id())));
    }
    crate::settings::data_root().map(|p| p.join("Emulators/PS2/AruanPS2"))
}

pub fn bios_dir() -> Option<PathBuf> {
    root().map(|p| p.join("bios"))
}

// An unset selection is the embedded ROM. Keep the existing direct boot
// identifier so explicit selections continue to take the fast path.
const BUILTIN: &str = "<built-in>";
const AUTO: &str = "<auto>";

fn custom_boot(choice: &str) -> bool {
    choice.is_empty() || choice.eq_ignore_ascii_case(startup_rom::FILE)
}

fn startup_machine() -> Result<Ps2, String> {
    Ps2::boot_bios(BiosFiles {
        path: startup_rom::FILE.into(),
        rom: startup_rom::IMAGE.to_vec(),
        info: bios::identify(startup_rom::IMAGE)?,
        rom1: None, rom2: None, erom: None, nvm: None, mec: None, saves: None, rtc_seconds: 0,
    })
}

fn dumps(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(files) = std::fs::read_dir(dir) {
        for entry in files.flatten() {
            if entry.metadata().is_ok_and(|m| m.is_file() && m.len() == bios::BIOS_SIZE as u64)
                && let Ok(name) = entry.file_name().into_string()
                && !custom_boot(&name)
                && std::fs::read(entry.path()).is_ok_and(|data| {
                    !startup_rom::is_startup(&data) && bios::identify(&data).is_ok()
                })
            {
                names.push(name);
            }
        }
    }
    names.sort();
    names
}

pub fn bios_choices() -> Vec<(String, String)> {
    let files = bios_dir().map(|d| dumps(&d)).unwrap_or_default();
    let auto = files.first().map(String::as_str).unwrap_or("Direct boot");
    let mut options = vec![
        (startup_rom::NAME.into(), String::new()),
        ("Direct boot".into(), BUILTIN.into()),
        (format!("Auto ({auto})"), AUTO.into()),
    ];
    options.extend(files.into_iter().map(|f| (f.clone(), f)));
    options
}

// Keep snapshots off read-only disc folders and distinguish duplicate filenames.
pub(super) fn slot_path(game: &Path, n: u8) -> Option<PathBuf> {
    Some(psx::state_path(&state_base(&root()?, game), n))
}

fn state_base(dir: &Path, game: &Path) -> PathBuf {
    let key = crc32fast::hash(game.as_os_str().as_encoded_bytes());
    dir.join("states").join(format!("{key:08x}"))
}

pub fn browse_bios() -> Result<Option<String>, String> {
    let dir = bios_dir().ok_or("Cannot locate the AES data folder")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let Some(path) = rfd::FileDialog::new()
        .set_directory(&dir)
        .set_title("Choose a BIOS in the AruanPS2 BIOS folder")
        .add_filter("PS2 BIOS", &["bin", "rom0", "rom", "img"])
        .add_filter("All files", &["*"])
        .pick_file() else { return Ok(None) };
    if path.parent().and_then(|d| d.canonicalize().ok()) != Some(dir.canonicalize().map_err(|e| e.to_string())?) {
        return Err(format!("Place the BIOS and its companion files in {} first.", dir.display()));
    }
    let name = path.file_name().and_then(|n| n.to_str()).ok_or("Invalid BIOS name")?;
    if path.metadata().is_ok_and(|m| m.is_file() && m.len() == startup_rom::SIZE as u64)
        && std::fs::read(&path).is_ok_and(|data| startup_rom::is_startup(&data))
    {
        return Ok(Some(String::new()));
    }
    if !dumps(&dir).iter().any(|f| f == name) {
        return Err("Choose a valid 4 MiB PS2 BIOS image (.BIN or .ROM0).".into());
    }
    Ok(Some(name.into()))
}

fn clock() -> LocalTime {
    let t = chrono::Local::now();
    LocalTime { year: t.year() as u32, month: t.month(), day: t.day(),
                hour: t.hour(), minute: t.minute(), second: t.second() }
}

pub const LANGUAGES: [&str; 8] = [
    "System", "English", "Français", "Español", "Deutsch", "Italiano", "Nederlands", "Português",
];

pub fn system_preferences() -> bios::Preferences {
    let locale = sys_locale::get_locale().unwrap_or_default();
    let offset = chrono::Local::now().offset().local_minus_utc() / 60;
    bios::Preferences::from_locale(&locale, offset)
}

// The disc stage and explicit BIOS selections use the same ROM, clock,
// preferences, companion files and CD/DVD drive. Only the main session
// mounts a memory card or writes settings back to disk.
fn firmware_machine(game: &Path, folder: &Path, name: &str, saves: &Path, prefs: bios::Preferences) -> Result<Ps2, String> {
    let mut files = BiosFiles::load(&folder.join(name))
        .map_err(|e| format!("Cannot load {name}: {e}. Select another PS2 BIOS or Clear."))?;
    if startup_rom::is_startup(&files.rom) { return startup_machine(); }
    files.saves = Some(saves.to_owned());
    files.set_clock(clock());
    let modern = matches!(files.info.region, bios::Region::America | bios::Region::Europe);
    let mut machine = Ps2::load_with_bios(Some(game), files)?;
    if modern {
        prefs.apply(&mut machine.bus.cdvd);
    }
    Ok(machine)
}

fn boot(game: &Path, dir: &Path, choice: &str, language: u8) -> Result<Ps2, String> {
    // No disc, memory card or NVRAM is needed until the EE signals completion.
    if custom_boot(choice) { return startup_machine(); }
    let prefs = system_preferences().with_language(language);
    let folder = dir.join("bios");
    let file = match choice {
        BUILTIN => None,
        AUTO => dumps(&folder).into_iter().next(),
        name if Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name) => Some(name.to_string()),
        _ => return Err("Choose a BIOS from the AruanPS2 BIOS folder".into()),
    };
    let mut core = if let Some(name) = file {
        firmware_machine(game, &folder, &name, &dir.join("saves"), prefs)?
    } else {
        Ps2::load_configured(game, Some(prefs))?
    };
    let path = dir.join("saves/slot1.ps2");
    let card = if path.try_exists().map_err(|e| e.to_string())? {
        Card::load(&path)?
    } else {
        let t = clock();
        Card::formatted(Timestamp { year: t.year as u16, month: t.month as u8, day: t.day as u8,
            hour: t.hour as u8, min: t.minute as u8, sec: t.second as u8 })
    };
    core.insert_card(0, card);
    Ok(core)
}

fn handoff(core: &mut Ps2, choice: &str, language: u8, game: &Path, dir: &Path) -> Result<bool, String> {
    if !core.real_bios() { return Ok(false); }
    if startup_rom::is_startup(&core.bus.rom) {
        if !startup_rom::complete(&core.bus.ram) { return Ok(false); }
    } else if choice != AUTO || !core.needs_disc_loader() {
        return Ok(false);
    }
    flush(core, &dir.join("saves"))?;
    let next = boot(game, dir, BUILTIN, language)?;
    core.replace_machine(next);
    Ok(true)
}

// Startup and Auto states can belong to either side of the firmware transition.
// Validate the alternate machine completely before replacing the live one.
fn restore(core: &mut Ps2, choice: &str, language: u8, game: &Path, dir: &Path, data: &[u8]) -> Result<(), String> {
    match core.load_state(data) {
        Err(original) if custom_boot(choice) || choice == AUTO => {
            let other = if core.real_bios() { BUILTIN } else { choice };
            let mut next = boot(game, dir, other, language)?;
            if next.real_bios() == core.real_bios() || next.load_state(data).is_err() {
                return Err(original);
            }
            flush(core, &dir.join("saves"))?;
            if let Some(card) = core.iop.as_real().and_then(|i| i.hw.sio2.cards[0].take())
                && let Some(s) = next.iop.as_real().and_then(|i| i.hw.sio2.cards[0].as_mut())
            {
                s.card = card.card;
            }
            core.replace_machine(next);
            Ok(())
        }
        result => result,
    }
}

fn flush(core: &mut Ps2, saves: &Path) -> Result<(), String> {
    if core.real_bios() && startup_rom::is_startup(&core.bus.rom) { return Ok(()); }
    core.save_bios_settings(saves, clock())?;
    if let Some(slot) = core.iop.as_real().and_then(|iop| iop.hw.sio2.cards[0].as_mut())
        && slot.card.is_dirty()
    {
        slot.card.save(&saves.join("slot1.ps2"))?;
    }
    Ok(())
}

fn input(bits: u16, [lx, ly]: [f32; 2], [rx, ry]: [f32; 2]) -> u64 {
    let axis = |v: f32| ((v.clamp(-1., 1.) + 1.) * 127.5).round() as u8;
    // A circular gate reaches only 71% per axis on a diagonal. Expand
    // the outer half of travel towards the square DualShock range.
    // Use one gain for both axes to preserve direction through turns.
    let radius = lx.hypot(ly).min(1.0);
    let extent = lx.abs().max(ly.abs());
    let gain = if radius > 0.5 && radius > extent {
        1.0 + (radius / extent - 1.0) * (2.0 * radius - 1.0)
    } else {
        1.0
    };
    let [lo, hi] = bits.to_le_bytes();
    u64::from_le_bytes([lo, hi, axis(lx * gain), axis(-ly * gain), axis(rx), axis(-ry), 0, 0])
}

impl Session {
    pub fn quick_slot(&self) -> u8 {
        (self.shared.slot.load(Relaxed) as u8).clamp(1, psx::STATE_SLOTS)
    }
    pub fn set_quick_slot(&self, n: u8) {
        self.shared
            .slot
            .store(n.clamp(1, psx::STATE_SLOTS) as u32, Relaxed);
    }
    pub fn request_state(&self, req: psx::StateReq) {
        *self.shared.request.lock().unwrap() = Some(req);
    }
    pub fn take_state_msg(&self) -> Option<String> {
        self.shared.notice.lock().unwrap().take()
    }
    pub fn state_age(&self, n: u8) -> Option<Duration> {
        std::fs::metadata(slot_path(&self.game, n)?)
            .and_then(|m| m.modified())
            .ok()
            .map(|t| t.elapsed().unwrap_or_default())
    }
    pub fn request_dump(&self) {
        self.shared.dump.store(true, Relaxed);
    }

    pub fn start(game: &Path, bios: Option<String>, language: u8, display: Option<wgpu::Device>) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        let state = shared.clone();
        shared.input.store(input(0, [0.; 2], [0.; 2]), Relaxed);
        let path = game.to_owned();
        let worker = std::thread::Builder::new()
            .name("aes-ps2".into())
            .stack_size(16 << 20)
            .spawn(move || {
                // On a core of its own beside the threads of AruanPS2.
                aruanps2::cores::busy_thread();
                if let Err(e) = run(&path, &state, bios.as_deref().unwrap_or_default(), language, display) {
                    *state.error.lock().unwrap() = Some(format!("AruanPS2: {e}"))
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            game: game.to_owned(),
            gamepad: psx::Gamepad::new(),
            worker,
            shared,
        })
    }
    pub fn pad(&self, bits: u16, left: [f32; 2], right: [f32; 2]) {
        self.shared.input.store(input(bits, left, right), Relaxed)
    }
    pub fn take_texture(&self) -> Option<Arc<wgpu::Texture>> {
        self.shared.texture.lock().unwrap().take()
    }
    pub fn frames(&self) -> &Arc<Mutex<wgc::FrameSlot>> {
        &self.shared.frames
    }
    pub fn gpu_state(&self) -> &Arc<wgc::GpuState> {
        &self.shared.gpu
    }
    pub fn render(&self) -> &Arc<wgc::RenderShared> {
        &self.shared.render
    }
    /// Emulated time divided by wall time, independent of presentation.
    pub fn speed_percent(&self) -> Option<u32> {
        let n = self.shared.speed_percent.load(Relaxed);
        (n > 0 && !self.is_paused()).then_some(n)
    }
    pub fn active_upscale(&self) -> u32 {
        self.shared.active_scale.load(Relaxed).max(1)
    }
    pub fn set_upscale(&self, scale: u8) {
        self.shared.scale.store(u32::from(scale).min(MAX_SCALE), Relaxed);
    }
    pub fn set_filters(&self, textures: bool, aa: bool) {
        self.shared.smooth_textures.store(textures, Relaxed);
        self.shared.aa.store(aa, Relaxed);
    }
    /// The patches of the running game.
    pub fn patches(&self) -> &super::ps2_patches::Live {
        &self.shared.patches
    }
    pub fn gpu_active(&self) -> bool {
        self.shared.hardware.load(Relaxed)
    }
    pub fn stop(&self) {
        self.shared.stop.store(true, Relaxed)
    }
    pub fn set_paused(&self, on: bool) -> bool {
        self.shared.paused.store(on, Relaxed);
        true
    }
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Relaxed)
    }
    pub fn loaded(&self) -> bool {
        self.shared.loaded.load(Relaxed)
    }
    pub fn load_error(&self) -> Option<String> {
        if self.shared.stop.load(Relaxed) {
            return None;
        }
        self.shared.error.lock().unwrap().clone()
    }
    pub fn finished(&self) -> bool {
        self.worker.is_finished()
    }
    pub fn status(&self) -> xenia::Status {
        if let Some(e) = self.load_error() {
            xenia::Status::Failed(e)
        } else if self.finished() {
            xenia::Status::Exited
        } else if self.loaded() {
            xenia::Status::Capturing
        } else {
            xenia::Status::Resolving
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop()
    }
}

// The GS and UI can use different backends. Upload packed GS pixels
// to the UI device and let CaptureShader unpack them. Keep two buffers
// and never overwrite one the UI still holds.
#[cfg(test)]
struct DisplayUpload {
    device: wgpu::Device,
    queue: wgpu::Queue,
    buffers: Vec<Arc<wgpu::Buffer>>,
}

#[cfg(test)]
impl DisplayUpload {
    fn publish(&mut self, s:&Shared, fb:&[u32], w:usize, h:usize) -> bool {
        if fb.is_empty() || w.checked_mul(h) != Some(fb.len()) { return false; }
        let size=std::mem::size_of_val(fb) as u64;
        if size>self.device.limits().max_storage_buffer_binding_size as u64
            || size>self.device.limits().max_buffer_size
            || s.render.brightness.load(Relaxed)!=1f32.to_bits()
            || s.render.saturation.load(Relaxed)!=1f32.to_bits()
            || s.render.tint.load(Relaxed)!=0xffffff { return false; }
        self.buffers.retain(|b| b.size()==size);
        let buffer=if let Some(b)=self.buffers.iter().find(|b|Arc::strong_count(b)==1) {
            b.clone()
        } else {
            if self.buffers.len()>=3 { return false; }
            let b=Arc::new(self.device.create_buffer(&wgpu::BufferDescriptor {
                label:Some("PS2 display"), size, mapped_at_creation:false,
                usage:wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            }));
            self.buffers.push(b.clone());
            b
        };
        self.queue.write_buffer(&buffer,0,bytemuck::cast_slice(fb));
        // Flush staging even if the UI is minimized and submits no frames.
        self.queue.submit([]);
        let mut slot=s.frames.lock().unwrap_or_else(|e|e.into_inner());
        slot.rgba.clear();
        slot.publish_direct(buffer,w,h);
        true
    }
}

// Compile once while the library is usable. The game thread can wait
// for completion without blocking UI input, cancellation or shutdown.
pub(super) fn prepare_renderer() -> Option<&'static std::thread::JoinHandle<Result<String, String>>> {
    static INIT: std::sync::OnceLock<std::thread::JoinHandle<Result<String, String>>> =
        std::sync::OnceLock::new();
    if aruanps2::gs::gpu::forced_software() { return None; }
    Some(INIT.get_or_init(|| {
        aruanps2::gs::gpu::set_gpu_cache_dir(root().map(|dir| dir.join("gpu-cache")));
        Ps2::warm_up_gpu()
    }))
}

/// The reserve the player keeps, in frames. When fields come late it makes the
/// sound longer at its own pitch (see [`super::grains`]).
const AUDIO_RESERVE: usize = 3200;

type Scanout = (Arc<Vec<u32>>, usize, usize);

/// How long after its field a picture is shown. The renderer finishes the
/// pictures of a game with long and short fields at uneven times. The wait
/// follows the latest of them, so all are shown at the rate of their fields.
#[cfg(windows)]
#[derive(Default)]
struct Rhythm {
    wait: Duration,
}

#[cfg(windows)]
impl Rhythm {
    /// Beyond this a late picture counts as a missed one.
    const MOST: Duration = Duration::from_millis(50);
    const MARGIN: Duration = Duration::from_millis(1);

    /// When to show the picture of the field that began at `field` and is
    /// `ready` now.
    fn due(&mut self, field: Instant, ready: Instant) -> Instant {
        let need = (ready.saturating_duration_since(field) + Self::MARGIN).min(Self::MOST);
        // Back by 6 ms per second: too slow to be seen.
        self.wait = need.max(self.wait.saturating_sub(Duration::from_micros(100)));
        (field + self.wait).max(ready)
    }
}

/// Tells a new picture from a repeat. A game at 30 pictures per second shows
/// each of them for two fields.
#[derive(Default)]
struct Repeats {
    last: Option<Arc<Vec<u32>>>,
    id: u64,
}

impl Repeats {
    fn number(&mut self, preview: &Arc<Vec<u32>>) -> u64 {
        // A full picture at 8x is 70 MB. Its number is only counted, so every
        // so many pixels will do.
        let look = match preview.len() {
            0..0x10_0000 => preview.clone(),
            n => Arc::new(preview.iter().step_by(n / 0x1_0000 | 1).copied().collect()),
        };
        if self.last.as_ref() != Some(&look) { self.id += 1; }
        self.last = Some(look);
        self.id
    }
    /// The next picture is a new one, whatever it shows.
    fn cut(&mut self) {
        self.last = None;
    }
}

/// A picture on the graphics card, on its way to the window.
#[cfg(windows)]
struct Shown {
    texture: Arc<wgpu::Texture>,
    preview: Scanout,
    /// The same number for the repeats of one picture.
    id: u64,
    field: Instant,
}
const BOOT_FIELDS: usize = 6;
enum DisplayJob {
    Boot(Option<Scanout>, Vec<i16>, Duration),
    /// With its number (`Repeats`), if somebody has counted it.
    Live(Option<Scanout>, Option<u64>),
    #[cfg(windows)]
    Texture(Shown),
}

struct DisplayTx {
    jobs: std::sync::mpsc::SyncSender<DisplayJob>,
    ready: std::sync::mpsc::Receiver<()>,
}

impl DisplayTx {
    // Live fields rendezvous with the worker before returning. An empty
    // live job is also a barrier for load, pause and firmware handoff.
    fn send(&self, frame: Option<Scanout>, id: Option<u64>) -> Result<(), ()> {
        self.jobs.send(DisplayJob::Live(frame, id)).map_err(|_| ())?;
        self.ready.recv().map_err(|_| ())
    }
}

fn boot_target(next: Option<Instant>, now: Instant, period: Duration) -> Instant {
    next.unwrap_or(now + period * BOOT_FIELDS as u32).max(now)
}

/// Returns the frames queued.
fn feed_audio(audio: &psx::AudioQueue, samples: &[i16]) -> usize {
    let mut queue = audio.lock().unwrap();
    if queue.len() >= 8192 { return 0; }
    queue.extend(samples.chunks_exact(2).map(|p| (p[0], p[1])));
    samples.len() / 2
}

// Let the user's firmware boot the mounted disc while AES plays its
// intro. Only the disc-logo phase reaches the display. Keep the two
// machines independent and never persist the auxiliary BIOS session.
struct LogoField {
    picture: Scanout,
    samples: Vec<i16>,
    period: Duration,
}

struct DiscLogo {
    fields: std::sync::mpsc::Receiver<LogoField>,
    cancel: Arc<AtomicBool>,
}

impl Drop for DiscLogo {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

impl DiscLogo {
    fn prepare<'scope>(scope: &'scope std::thread::Scope<'scope, '_>, game: &Path, folder: &Path, saves: &Path, language: u8) -> Option<Self> {
        // Match Auto's sorted selection. With only the embedded image
        // installed there is no worker, timeout or extra boot screen.
        let name = dumps(folder).into_iter().next()?;
        let (game, folder, saves) = (game.to_owned(), folder.to_owned(), saves.to_owned());
        let cancel = Arc::new(AtomicBool::new(false));
        let stopped = cancel.clone();
        let (tx, fields) = std::sync::mpsc::sync_channel(BOOT_FIELDS);
        std::thread::Builder::new().name("PS2 disc startup".into()).stack_size(16 << 20)
            .spawn_scoped(scope, move || {
                let prefs = system_preferences().with_language(language);
                let Ok(mut bios) = firmware_machine(&game, &folder, &name, &saves, prefs) else { return; };
                bios.set_renderer_gpu(true);
                bios.set_lazy_present(true);
                bios.set_scale(1);
                let mut started = false;
                let mut lead = std::collections::VecDeque::new();
                // Bound menu loops, unreadable discs and unsupported firmware.
                for _ in 0..900 {
                    if stopped.load(Relaxed) { break; }
                    bios.run_frame();
                    let samples = bios.take_audio();
                    bios.refresh_picture();
                    if !bios.gpu_active() || bios.needs_disc_loader() { break; }
                    if !bios.firmware_logo_active() { continue; }
                    // As in present(), don't stretch a full-height logo when
                    // the BIOS changes field mode on the way out.
                    if bios.bus.gs.smode2 & 3 == 3 {
                        if started { break; }
                        continue;
                    }
                    let picture = bios.framebuffer_shared().unwrap_or_else(|| {
                        let (p, w, h) = bios.framebuffer();
                        (Arc::new(p.to_vec()), w, h)
                    });
                    let (_, w, h) = &picture;
                    if *w == 0 || *h == 0 { continue; }
                    let field = LogoField { picture, samples, period: Duration::from_secs_f64(1. / bios.refresh_rate()) };
                    // Skip disc seeks on a black screen. Keep a little
                    // pre-roll so the beginning of the chime is intact.
                    if !started {
                        let (p, w, h) = &field.picture;
                        let lit = p[..w*h].iter().filter(|&&c| c & 0x00e0e0e0 != 0).take(32).count() == 32;
                        if !lit {
                            if lead.len() == 12 { lead.pop_front(); }
                            lead.push_back(field);
                            continue;
                        }
                        started = true;
                        for previous in lead.drain(..) {
                            if tx.send(previous).is_err() { return; }
                        }
                    }
                    if tx.send(field).is_err() { break; }
                }
            }).ok()?;
        Some(Self { fields, cancel })
    }

    fn play(self, s: &Shared, audio: &psx::AudioQueue, display: Option<&DisplayTx>) {
        let mut deadline = Instant::now();
        let mut scratch = Vec::new();
        let mut waiting = deadline;
        while !s.stop.load(Relaxed) && s.request.lock().unwrap().is_none() {
            if s.paused.load(Relaxed) {
                audio.lock().unwrap().clear();
                std::thread::sleep(Duration::from_millis(10));
                deadline = Instant::now();
                waiting = deadline;
                continue;
            }
            let field = match self.fields.recv_timeout(Duration::from_millis(10)) {
                Ok(f) => f,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if waiting.elapsed() < Duration::from_secs(3) => continue,
                Err(_) => break,
            };
            waiting = Instant::now();
            let (pixels, w, h) = field.picture;
            s.active_scale.store(1, Relaxed);
            feed_audio(audio, &field.samples);
            if let Some(tx) = display {
                if tx.send(Some((pixels, w, h)), None).is_err() { break; }
            } else {
                psx::publish_frame(&s.frames, &s.render, &pixels, w, h, &mut scratch, 4. / 3.);
            }
            deadline = field_deadline(deadline, field.period, Instant::now());
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    }
}

fn run(game: &Path, s: &Shared, choice: &str, language: u8, display: Option<wgpu::Device>) -> Result<(), String> {
    // The UI can use a different backend, requiring a full copy per
    // field. Overlap it with the next CPU slice. A rendezvous gives
    // backpressure without a queue of increasingly stale pictures.
    std::thread::scope(|scope| {
        let (jobs, rx) = std::sync::mpsc::sync_channel(BOOT_FIELDS);
        s.no_sharing.store(!cfg!(windows) || display.is_none()
            || std::env::var_os("ARUANPS2_HOST_SCANOUT").is_some(),Relaxed);
        let (ack, ready) = std::sync::mpsc::sync_channel(0);
        let audio: psx::AudioQueue = Default::default();
        let startup_audio = audio.clone();
        let worker = std::thread::Builder::new().name("PS2 display".into())
            .spawn_scoped(scope, move || {
                #[cfg(windows)]
                let mut bridge:Option<super::gcn::Display>=None;
                #[cfg(windows)]
                let rhythm = Arc::new(Mutex::new(Rhythm::default()));
                let mut scratch = Vec::new();
                let mut next = None;
                while let Ok(job) = rx.recv() {
                    let (picture, id) = match job {
                        DisplayJob::Boot(frame, samples, period) => {
                            if s.stop.load(Relaxed) { break; }
                            let at = boot_target(next, Instant::now(), period);
                            std::thread::sleep(at.saturating_duration_since(Instant::now()));
                            next = Some(at + period);
                            feed_audio(&startup_audio, &samples);
                            (frame, None)
                        }
                        #[cfg(windows)]
                        DisplayJob::Texture(Shown { texture: source, preview, id, field }) => {
                            next=None;
                            if ack.send(()).is_err() { break; }
                            if bridge.is_none() && !s.no_sharing.load(Relaxed)
                                && let Some(ui)=display.as_ref()
                                && let Some((device,queue))=aruanps2::gs::gpu::output_device() {
                                bridge=super::gcn::Display::from_renderer(ui.clone(),device,queue);
                            }
                            let frames = s.frames.clone();
                            let lease = Arc::downgrade(&s.texture);
                            let rhythm = rhythm.clone();
                            #[cfg(test)]
                            let (deliveries, shows) = (s.deliveries.clone(), tests::digest(&preview.0));
                            let sent = bridge.as_mut().ok_or(()).and_then(|b| b.enqueue(&source, Some(id), Some(field), move |texture| {
                                let due = rhythm.lock().unwrap().due(field, Instant::now());
                                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                                let Some(lease) = lease.upgrade() else { return };
                                let mut frame = frames.lock().unwrap_or_else(|e| e.into_inner());
                                frame.direct = None;
                                frame.rgba.clear();
                                frame.picture_id = Some(id);
                                frame.w = texture.width() as usize;
                                frame.h = texture.height() as usize;
                                frame.aspect = 4. / 3.;
                                *lease.lock().unwrap() = Some(texture);
                                frame.seq += 1;
                                #[cfg(test)]
                                deliveries.lock().unwrap().push((Instant::now(), shows));
                            }));
                            // The first loaded signal means that a picture is there.
                            match sent {
                                Ok(_) if s.loaded.load(Relaxed) || bridge.as_mut().is_some_and(|b| b.drain().is_ok()) => {
                                    s.hardware.store(true, Relaxed);
                                    s.loaded.store(true, Relaxed);
                                    continue;
                                }
                                _ => {
                                    bridge = None;
                                    s.no_sharing.store(true, Relaxed);
                                    (Some(preview), Some(id))
                                }
                            }
                        }
                        DisplayJob::Live(frame, id) => {
                            next = None;
                            // Pictures on their way come first.
                            #[cfg(windows)]
                            if bridge.as_mut().is_some_and(|b| b.drain().is_err()) { bridge = None; }
                            if ack.send(()).is_err() { break; }
                            (frame, id)
                        }
                    };
                    *s.texture.lock().unwrap()=None;
                    let Some((frame, w, h)) = picture else { continue; };
                    s.frames.lock().unwrap_or_else(|e| e.into_inner()).picture_id = id;
                    psx::publish_frame(&s.frames, &s.render, &frame, w, h, &mut scratch, 4. / 3.);
                    s.hardware.store(true, Relaxed);
                    s.loaded.store(true, Relaxed);
                }
            });
        run_session(scope, game, s, choice, language, worker.ok().map(|_| DisplayTx { jobs, ready }), audio)
    })
}

fn run_session<'scope>(scope: &'scope std::thread::Scope<'scope, '_>, game: &Path, s: &Shared, choice: &str, language: u8, display: Option<DisplayTx>, audio: psx::AudioQueue) -> Result<(), String> {
    let dir = root().ok_or("Cannot locate the AES data folder")?;
    let saves = dir.join("saves");
    std::fs::create_dir_all(&saves).map_err(|e| e.to_string())?;
    let states = state_base(&dir, game);
    std::fs::create_dir_all(dir.join("states")).map_err(|e| e.to_string())?;
    let warming = prepare_renderer();
    let mut core = boot(game, &dir, choice, language)?;
    // Starting the BIOS on the reference rasterizer can take hundreds
    // of milliseconds per field. Start the audio and video clocks together
    // once the GPU is ready, or after it reports an unavailable device.
    while warming.is_some_and(|job| !job.is_finished()) {
        if s.stop.load(Relaxed) { return Ok(()); }
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut disc_logo = if warming.is_some() && custom_boot(choice) {
        DiscLogo::prepare(scope, game, &dir.join("bios"), &saves, language)
    } else { None };
    core.set_detailed_profile(false);
    core.set_lazy_present(true);
    // VU1 programs run on their own thread with the single-thread results;
    // a game that races the VIF sends VU1 back to this thread by itself.
    core.set_vu1_thread(true);
    // While the GPU shows the picture, VU1 and all drawing go on beside the
    // machine instead, which needs lazy presentation.
    core.set_vu1_pipe(true);
    let mut auto = AutoScale { settle: 120, ..Default::default() };
    let mut console = ConsoleLimit::default();
    let mut log = SpeedLog::new(0);
    // What a field takes outside the console: its picture and its sound.
    let mut beside = 0;
    core.set_renderer_gpu(true);
    let mut previous = std::sync::Weak::<Vec<u32>>::new();
    let mut writer = psx::StateWriter::default();
    let mut patches = super::ps2_patches::Follower::default();
    let _stream = psx::start_grain_audio(audio.clone(), 48000., AUDIO_RESERVE);
    // Loud games go far past 16 bits. A real console cuts that off.
    let mut limiter = super::clean_sound::Limiter::default();
    let mut scratch = Vec::new();
    let mut deadline = Instant::now();
    let epoch = deadline;
    let mut repeats = Repeats::default();
    let mut last_flush = deadline;
    // Buffer only the noninteractive start of Auto. Never queue game
    // inputs or the firmware's disc logo behind the animation.
    let mut speed_start = Instant::now();
    let mut emulated = Duration::ZERO;
    #[cfg(test)]
    let mut audio_counts = (0usize, 0usize, 0usize);
    let mut startup_fields = 0;
    let mut startup = choice == AUTO && core.real_bios() && display.is_some();
    while !s.stop.load(Relaxed) {
        if let Some(req) = writer.take(&s.request, &s.notice) {
            if startup {
                let _ = display.as_ref().unwrap().send(None, None);
                startup = false;
            }
            let msg = match req {
                psx::StateReq::Save(n) => {
                    let bytes = core.save_state();
                    let (px, w, h) = core.native_preview();
                    writer.save(&states, n, move || (px, w, h, bytes)).err()
                }
                psx::StateReq::Load(n) if psx::quick_missing(&states, n) => {
                    Some(psx::state_empty(n))
                }
                psx::StateReq::Load(n) => Some(match super::state_load::read(psx::state_path(&states, n))
                    .map_err(|e| e.to_string())
                    .and_then(|b| restore(&mut core, choice, language, game, &dir, psx::unpack_state(&b).1)) {
                    Ok(()) => {
                        // The code of the scene is translated anew.
                        (auto.settle, console.settle) = (120, 120);
                        if !core.real_bios() { disc_logo = None; }
                        // The live worker acknowledges receipt before publishing.
                        // Drain the pending picture before marking the history cut.
                        if let Some(tx) = &display { let _ = tx.send(None, None); }
                        {
                            let mut slot = s.frames.lock().unwrap();
                            slot.history_break = slot.seq;
                        }
                        audio.lock().unwrap().clear();
                        core.refresh_picture();
                        repeats.cut();
                        present(&core, s, &mut scratch, display.as_ref(), &mut repeats, epoch);
                        super::psx::state_loaded(n)
                    }
                    Err(e) => format!("Load state failed: {e}"),
                }),
            };
            if msg.is_some() {
                *s.notice.lock().unwrap() = msg;
            }
            log = SpeedLog::new(repeats.id);
            deadline = Instant::now();
            speed_start = deadline;
            emulated = Duration::ZERO;
            s.speed_percent.store(0, Relaxed);
        }
        if s.dump.swap(false, Relaxed) {
            *s.notice.lock().unwrap() = Some(match core.write_dump(&std::env::temp_dir().join("aes_ps2_dumps")) {
                Ok(path) => format!("PS2 dump saved to {}", path.display()),
                Err(e) => format!("Dump failed: {e}"),
            });
        }
        if s.paused.load(Relaxed) {
            if startup {
                let _ = display.as_ref().unwrap().send(None, None);
                startup = false;
            }
            audio.lock().unwrap().clear();
            log = SpeedLog::new(repeats.id);
            std::thread::sleep(Duration::from_millis(10));
            deadline = Instant::now();
            speed_start = deadline;
            emulated = Duration::ZERO;
            s.speed_percent.store(0, Relaxed);
            continue;
        }
        let begun = Instant::now();
        let [lo, hi, lx, ly, rx, ry, _, _] = s.input.load(Relaxed).to_le_bytes();
        core.set_pad(0, u16::from_le_bytes([lo, hi]), lx, ly, rx, ry);
        use aruanps2::machine::Post;
        let mut options = core.present_opts();
        options.post = if s.aa.load(Relaxed) { Post::Aa } else { Post::None };
        options.gpu_output = !startup && display.is_some() && !s.no_sharing.load(Relaxed)
            && s.render.brightness.load(Relaxed)==1f32.to_bits()
            && s.render.saturation.load(Relaxed)==1f32.to_bits()
            && s.render.tint.load(Relaxed)==0xffffff
            && !core.needs_disc_loader() && !core.firmware_logo_active();
        // The picture brings the start of its field along.
        options.tag = deadline.saturating_duration_since(epoch).as_nanos() as u64;
        core.set_present_opts(options);
        core.set_smooth_textures(s.smooth_textures.load(Relaxed));
        if let Some(wrong) = patches.follow(&mut core, &s.patches) {
            *s.notice.lock().unwrap() = Some(wrong);
        }
        let selected = s.scale.load(Relaxed).min(MAX_SCALE);
        // Keep the startup pass at a stable GPU resolution. The game
        // resumes the user's scale and starts with a fresh timing window.
        let intro = core.real_bios() && startup_rom::is_startup(&core.bus.rom);
        let scale = if intro { 2 } else if core.firmware_logo_active() { 1 } else if selected == 0 {
            auto.level
        } else {
            auto = AutoScale::default();
            selected
        };
        if scale != core.scale() {
            core.set_scale(scale);
        }
        core.run_frame();
        let actual = core.active_scale();
        s.active_scale.store(actual, Relaxed);
        let profile = core.take_profile();
        if !intro && selected == 0 && scale == auto.level && core.gpu_active() && !core.firmware_logo_active() {
            auto.observe_scale(actual);
            auto.record(profile.total, profile.gpu_wait, (1e9 / core.refresh_rate()) as u64);
        }
        if !intro && !core.firmware_logo_active() {
            let budget = (1e9 / core.refresh_rate()) as u64;
            let wanted = core.wanted_console_speed();
            if wanted > 1 {
                let wait = if selected == 0 && auto.level > 1 { profile.gpu_wait } else { 0 };
                console.record(profile.total + beside, wait, budget, repeats.id, wanted);
                core.limit_console_speed(console.most);
            }
            log.field(&profile, beside, budget, repeats.id, (actual, console.most.min(wanted)), wanted);
        }
        let samples: Vec<i16> = core.take_open_audio().chunks_exact(2)
            .flat_map(|p| <[i16; 2]>::from(limiter.next((p[0], p[1])))).collect();
        if startup {
            core.refresh_picture();
            let tx = display.as_ref().unwrap();
            if core.gpu_active() && !core.firmware_logo_active() && !core.needs_disc_loader()
                && startup_fields < 360
            {
                startup_fields += 1;
                let period = Duration::from_secs_f64(1. / core.refresh_rate());
                let picture = core.framebuffer_shared().filter(|(frame, _, _)| {
                    let current = Arc::downgrade(frame);
                    if previous.ptr_eq(&current) { return false; }
                    previous = current;
                    true
                });
                tx.jobs.send(DisplayJob::Boot(picture, samples, period))
                    .map_err(|_| "PS2 display stopped during startup".to_owned())?;
                continue;
            }
            tx.send(None, None).map_err(|_| "PS2 display stopped during handoff".to_owned())?;
            startup = false;
            deadline = Instant::now();
        }
        let _queued = feed_audio(&audio, &samples);
        #[cfg(test)]
        {
            audio_counts.0 += 1;
            audio_counts.1 += samples.len()/2;
            audio_counts.2 += _queued;
        }
        // Avoid converting and uploading a multi-megapixel image twice
        // while the GS is still working on its next field.
        show_new(&mut core, s, &mut scratch, display.as_ref(), &mut previous, &mut repeats, epoch);
        if core.framebuffer_shared().is_none() {
            present(&core, s, &mut scratch, display.as_ref(), &mut repeats, epoch);
        }
        if handoff(&mut core, choice, language, game, &dir)? {
            if let Some(logo) = disc_logo.take() {
                logo.play(s, &audio, display.as_ref());
                speed_start = Instant::now();
                emulated = Duration::ZERO;
            }
            previous = std::sync::Weak::new();
            deadline = Instant::now();
        }
        if last_flush.elapsed() >= Duration::from_secs(2) {
            flush(&mut core, &saves)?;
            last_flush = Instant::now();
        }
        let interval = Duration::from_secs_f64(1. / core.refresh_rate());
        let now = Instant::now();
        beside = (now.duration_since(begun).as_nanos() as u64).saturating_sub(profile.total);
        emulated += interval;
        let elapsed = now.duration_since(speed_start);
        if elapsed >= Duration::from_secs(1) {
            let percent = (100. * emulated.as_secs_f64() / elapsed.as_secs_f64()).round() as u32;
            s.speed_percent.store(percent, Relaxed);
            #[cfg(test)]
            {
                eprintln!("PS2 speed={percent}% fields={} elapsed={elapsed:?} rate={:.2} audio={} source={} stretched={} underruns={}",
                    audio_counts.0,core.refresh_rate(),_stream.is_some(),audio_counts.1,audio_counts.2,
                    psx::AUDIO_UNDERRUNS.load(Relaxed));
                audio_counts = (0,0,0);
            }
            speed_start = now;
            emulated = Duration::ZERO;
        }
        deadline = field_deadline(deadline, interval, now);
        // The graphics card finishes pictures in its own time. Pass each on as
        // soon as it is done, or its copy queues up behind the next field.
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { break; }
            std::thread::sleep(left.min(Duration::from_millis(2)));
            if display.is_some() && core.display_texture().is_some() {
                show_new(&mut core, s, &mut scratch, display.as_ref(), &mut previous, &mut repeats, epoch);
            }
        }
    }
    let _ = writer.finish();
    flush(&mut core, &saves)
}

/// Presents all pictures that have come in, in the order of their fields.
fn show_new(core: &mut Ps2, s: &Shared, scratch: &mut Vec<u8>, display: Option<&DisplayTx>,
            previous: &mut std::sync::Weak<Vec<u32>>, repeats: &mut Repeats, epoch: Instant) {
    loop {
        let more = core.next_picture();
        if let Some((frame, _, _)) = core.framebuffer_shared() {
            let current = Arc::downgrade(&frame);
            if !previous.ptr_eq(&current) {
                present(core, s, scratch, display, repeats, epoch);
                *previous = current;
            }
        }
        if !more { break; }
    }
}

/// `epoch` is what the tags of the pictures count from.
fn present(core: &Ps2, s: &Shared, scratch: &mut Vec<u8>, display: Option<&DisplayTx>, repeats: &mut Repeats, epoch: Instant) {
    // During disc startup the firmware switches FFMD while DISPLAY still
    // addresses the full-height logo. Reinterpreting it as a half-height
    // field clips the lower half and stretches the rest until game boot.
    if core.needs_disc_loader() || (core.firmware_logo_active() && core.bus.gs.smode2 & 3 == 3) {
        if let Some(tx) = display { let _ = tx.send(None, None); }
        static BLANK: [u32; 640 * 448] = [0xff000000; 640 * 448];
        psx::publish_frame(&s.frames, &s.render, &BLANK, 640, 448, scratch, 4. / 3.);
        return;
    }
    if let Some(tx) = display {
        if let Some(picture) = core.framebuffer_shared().filter(|_| core.gpu_active()) {
            let id = repeats.number(&picture.0);
            #[cfg(windows)]
            if let Some(texture)=core.display_texture() {
                let field = epoch + Duration::from_nanos(core.picture_tag().unwrap_or(0));
                let job = DisplayJob::Texture(Shown { texture, preview: picture, id, field });
                if tx.jobs.send(job).is_ok() && tx.ready.recv().is_ok() {return;}
            } else if tx.send(Some(picture), Some(id)).is_ok() {return;}
            #[cfg(not(windows))]
            if tx.send(Some(picture), Some(id)).is_ok() {return;}
        } else {
            // Complete the last shared scanout before switching to local pixels.
            let _ = tx.send(None, None);
        }
    }
    let (frame, w, h) = core.framebuffer();
    if w > 0 && h > 0 {
        let id = repeats.number(&Arc::new(frame[..w * h].to_vec()));
        s.frames.lock().unwrap_or_else(|e| e.into_inner()).picture_id = Some(id);
        psx::publish_frame(&s.frames, &s.render, frame, w, h, scratch, 4. / 3.);
        s.hardware.store(core.gpu_active(), Relaxed);
        s.loaded.store(true, Relaxed);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::emulation) fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(result) = future.as_mut().poll(&mut cx) {
                return result;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn ps2_card_flush_retries_failed_writes_and_preserves_media_on_state_load() {
        let saves = std::env::temp_dir().join(format!("ps2-slot-{}-{}",
            std::process::id(), std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut core = Ps2::new();
        core.insert_card(0, Card::formatted(Timestamp::default()));
        let state = core.save_state();
        let card = &mut core.iop.as_real().unwrap().hw.sio2.cards[0].as_mut().unwrap().card;
        card.write_page(256, &[0x31;512]).unwrap();
        core.load_state(&state).unwrap();
        assert!(flush(&mut core, &saves).is_err());
        std::fs::create_dir(&saves).unwrap();
        flush(&mut core, &saves).unwrap();
        let path = saves.join("slot1.ps2");
        let card = Card::load(&path).unwrap();
        let mut page = [0;528];
        card.read_page(256, &mut page).unwrap();
        assert_eq!(&page[..512], &[0x31;512]);
        assert!(card.ecc_ok(256));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(saves).unwrap();
    }

    /// Pictures of long and short fields in turn, ready 30 and 12 ms after
    /// the start of their field, are shown 16.7 ms apart.
    #[cfg(windows)]
    #[test]
    fn ps2_pictures_keep_the_rhythm_of_their_fields() {
        let start = Instant::now();
        let ms = |n: f64| Duration::from_secs_f64(n / 1e3);
        let mut rhythm = Rhythm::default();
        let mut last = None;
        for n in 0..600 {
            let field = start + ms(1001. / 60. * n as f64);
            let ready = field + ms(if n % 2 == 0 { 30. } else { 12. });
            let due = rhythm.due(field, ready);
            assert!(due >= ready && due <= field + ms(31.1));
            if let Some(last) = last.replace(due) {
                let gap = (due - last).as_secs_f64() * 1e3;
                assert!((gap - 16.68).abs() < 0.2, "field {n}: {gap}");
            }
        }
        // One late picture does not hold back the following ones for ever.
        let late = start + ms(20_000.);
        assert_eq!(rhythm.due(late, late + ms(200.)), late + ms(200.));
        let wait = |rhythm: &mut Rhythm| rhythm.due(late, late + ms(12.)) - late;
        assert!(wait(&mut rhythm) < ms(50.1));
        for _ in 0..600 { wait(&mut rhythm); }
        assert_eq!(wait(&mut rhythm), ms(13.));
    }

    #[test]
    fn ps2_repeated_pictures_keep_their_number() {
        let mut repeats = Repeats::default();
        let picture = |v: u32| Arc::new(vec![v; 8]);
        let ids: Vec<u64> = [1, 1, 2, 2, 2, 1].map(|v| repeats.number(&picture(v))).to_vec();
        assert_eq!(ids, [1, 1, 2, 2, 2, 3]);
        repeats.cut();
        assert_eq!(repeats.number(&picture(1)), 4);
        // Large ones by a part of their pixels.
        let mut large = vec![7; 0x20_0000];
        assert_eq!(repeats.number(&Arc::new(large.clone())), 5);
        assert_eq!(repeats.number(&Arc::new(large.clone())), 5);
        large.fill(8);
        assert_eq!(repeats.number(&Arc::new(large)), 6);
    }

    #[test]
    fn ps2_startup_handles_short_bursts_without_catchup_frames() {
        let start = Instant::now();
        let period = Duration::from_secs_f64(1. / 59.94);
        let at = boot_target(None, start, period);
        assert_eq!(at - start, period * BOOT_FIELDS as u32);
        assert_eq!(boot_target(Some(at), start + Duration::from_millis(79), period), at);
        let late = at + period * 2;
        assert_eq!(boot_target(Some(at), late, period), late);
    }

    fn test_display() -> eframe::egui_wgpu::RenderState {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = block_on(adapter.request_device(&Default::default())).unwrap();
        let target_format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let renderer = eframe::egui_wgpu::Renderer::new(&device, target_format, Default::default());
        eframe::egui_wgpu::RenderState {
            adapter: adapter.clone(), available_adapters: vec![adapter], instance,
            device, queue, target_format,
            renderer: Arc::new(eframe::epaint::mutex::RwLock::new(renderer)),
        }
    }

    #[cfg(windows)]
    #[test]
    fn minimized_host_follows_texture_buffer_and_rgba_frames() {
        use crate::emulation::{self, cap_shader, host, EmuView};
        let _guard = wgc::GPU_TEST_LOCK.lock().unwrap();
        let rs = test_display();
        let s = Arc::new(Shared::default());
        let mut view = EmuView::with_sections(Vec::new(), None);
        view.cap_shader = Some(cap_shader::CaptureShader::new(&rs));
        view.session = Some(emulation::Session::Ps2(Session {
            game: PathBuf::from("display.iso"), gamepad: psx::Gamepad::new(),
            shared: s.clone(), worker: std::thread::spawn(|| {}),
        }));
        let mut sent = Instant::now();
        let mut check = |seq, pixel: [u8; 4]| {
            host::deliver(&mut view, &mut sent);
            assert_eq!(view.slot_seq, seq);
            assert_eq!(view.direct_size, Some((1, 1)));
            let frame = view.cap_shader.as_ref().unwrap().test_display_texture();
            assert_eq!(cap_shader::nr_bench::readback_rgba(&rs.device, &rs.queue, frame, 1, 1), pixel);
        };
        // Two successive PS2 scanouts have no CPU mirror or packed buffer.
        for seq in 1..=2 {
            let pixel = [seq as u8, 24, 48, 255];
            let texture = rs.device.create_texture(&wgpu::TextureDescriptor {
                label: None, size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm, view_formats: &[],
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            });
            rs.queue.write_texture(texture.as_image_copy(), &pixel, Default::default(), texture.size());
            let mut slot = s.frames.lock().unwrap();
            (slot.w, slot.h, slot.seq) = (1, 1, seq);
            *s.texture.lock().unwrap() = Some(Arc::new(texture));
            drop(slot);
            check(seq, pixel);
        }
        let mut upload = DisplayUpload { device: rs.device.clone(), queue: rs.queue.clone(), buffers: Vec::new() };
        assert!(upload.publish(&s, &[0x00112233], 1, 1));
        check(3, [0x11, 0x22, 0x33, 255]);
        psx::publish_rgba(&s.frames, 1, 1, &mut vec![4, 5, 6, 255], 1.);
        check(4, [4, 5, 6, 255]);
    }

    #[test]
    #[ignore = "requires a GPU"]
    fn ps2_display_upload_keeps_presented_frames_alive() {
        let _guard = wgc::GPU_TEST_LOCK.lock().unwrap();
        let rs = test_display();
        let mut upload = DisplayUpload { device: rs.device.clone(), queue: rs.queue.clone(), buffers: Vec::new() };
        let s = Shared::default();
        let pixels = [0x00112233, 0xffabcdef];
        let current = || s.frames.lock().unwrap().direct.clone().unwrap();
        assert!(upload.publish(&s, &pixels, 2, 1));
        let first = current();
        assert!(upload.publish(&s, &pixels, 2, 1));
        let second = current();
        assert!(!Arc::ptr_eq(&first, &second));
        assert!(upload.publish(&s, &pixels, 2, 1));
        assert!(!upload.publish(&s, &pixels, 2, 1));
        drop(second);
        assert!(upload.publish(&s, &pixels, 2, 1));
        assert!(!Arc::ptr_eq(&first, &current()));
        s.render.tint.store(0xff0000, Relaxed);
        assert!(!upload.publish(&s, &pixels, 2, 1));
        s.render.tint.store(0xffffff, Relaxed);
        assert!(upload.publish(&s, &pixels[..1], 1, 1));
        assert_eq!(current().size(), 4);
        assert_eq!(s.frames.lock().unwrap().seq, 5);

        // Submit the retained buffer after a resize. Check channel order
        // and opaque alpha against the CPU presentation path.
        let mut cs = crate::emulation::cap_shader::CaptureShader::new(&rs);
        cs.display_buffer(&first, 2, 1);
        let texture = cs.test_display_texture();
        let readback = rs.device.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: 256, mapped_at_creation: false,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        });
        let mut enc = rs.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(texture.as_image_copy(), wgpu::TexelCopyBufferInfo {
            buffer: &readback, layout: Default::default(),
        }, texture.size());
        rs.queue.submit([enc.finish()]);
        readback.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        rs.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        psx::publish_frame(&s.frames, &s.render, &pixels, 2, 1, &mut Vec::new(), 4. / 3.);
        let slot = s.frames.lock().unwrap();
        assert!(slot.direct.is_none());
        assert_eq!(&readback.get_mapped_range(..).unwrap()[..8], slot.rgba.as_slice());
    }

    #[test]
    fn ps2_pacing_recovers_from_short_spikes_but_resets_after_a_pause() {
        let t = Instant::now();
        let dt = Duration::from_millis(16);
        let late = field_deadline(t, dt, t + dt * 3);
        assert_eq!(late, t + dt);
        assert_eq!(field_deadline(late, dt, t + dt * 3), t + dt * 2);
        let resumed = t + Duration::from_secs(2);
        assert_eq!(field_deadline(late, dt, resumed), resumed);
    }

    /// The console goes faster while the game leaves out pictures and there is
    /// time for it, and slower when the PC cannot keep up.
    #[test]
    fn the_console_is_as_fast_as_the_game_needs_and_the_pc_can_follow() {
        let mut pictures = 0.;
        let mut run = |c: &mut ConsoleLimit, seconds: u32, time: u64, wait: u64, fps: f64| {
            for _ in 0..60 * seconds {
                pictures += fps / 60.;
                c.record(time, wait, 100, pictures as u64, 6);
            }
            c.most.min(6)
        };
        let mut c = ConsoleLimit::default();
        assert_eq!(run(&mut c, 2, 300, 0, 10.), 4, "the start does not count");
        assert_eq!(run(&mut c, 20, 80, 0, 60.), 4, "nothing is missing");
        assert_eq!(run(&mut c, 20, 50, 0, 0.), 4, "a picture that stands still");
        assert_eq!(run(&mut c, 20, 95, 0, 40.), 4, "no time for more");
        assert_eq!(run(&mut c, 3, 80, 0, 50.), 6, "time for more");
        assert_eq!(run(&mut c, 3, 130, 30, 50.), 6, "a lower resolution helps first");
        // Hiccups: ten long fields in a row, every second.
        for _ in 0..20 {
            for i in 0..60 { c.record(if i < 10 { 300 } else { 70 }, 0, 100, 0, 6); }
        }
        assert_eq!(c.most, 6);
        // Too slow for good: what fits, and a short trial ever more rarely.
        let (mut slow, mut low) = (0, 6);
        for i in 0..3600 {
            let time = 40 + 17 * u64::from(c.most);
            slow += u32::from(time > 100);
            c.record(time, 0, 100, i * 2 / 3, 6);
            low = low.min(c.most);
        }
        assert!(low == 3 && slow < 450, "{slow} slow fields, down to {low}");
        // Something else kept the PC busy. A few seconds later all is well.
        assert_eq!(run(&mut c, 10, 400, 0, 20.), 1);
        assert_eq!(run(&mut c, 10, 60, 0, 30.), 6);
    }

    #[test]
    fn ps2_auto_scale_falls_only_while_the_gpu_is_late() {
        let mut a = AutoScale::default();
        for _ in 0..3600 { a.record(80, 0, 16); }
        assert_eq!(a.level, 4, "a slow CPU");
        for _ in 0..3600 { a.record(12, 6, 16); }
        assert_eq!(a.level, 4, "in time all the same");
        for i in 0..3600 { a.record(if i % 60 == 0 { 900 } else { 15 }, if i % 60 == 0 { 800 } else { 0 }, 16); }
        assert_eq!(a.level, 4, "single long interruptions");
        // Heavy and light fields take turns: what counts is their average.
        for i in 0..30 { a.record(if i & 1 == 0 { 32 } else { 6 }, if i & 1 == 0 { 20 } else { 0 }, 16); }
        assert_eq!(a.level, 3);
    }

    #[test]
    fn ps2_auto_scale_climbs_one_step_at_a_time_and_stops_at_eight() {
        let mut a = AutoScale::default();
        for expected in [5, 6, 7, 8, 8] {
            let start = a.level;
            for _ in 0..359 { a.record(100, 0, 160); }
            assert_eq!(a.level, start);
            for _ in 0..9 { a.record(100, 0, 160); }
            assert_eq!(a.level, expected);
        }
    }

    /// A GPU with time to spare at 4x that is just late at 5x: ten minutes
    /// cost a handful of slow half seconds, not one in every ten seconds.
    #[test]
    fn ps2_auto_scale_does_not_repeat_a_failed_trial_at_once() {
        let mut a = AutoScale { level: 8, ..Default::default() };
        let mut slow = 0;
        let mut levels = Vec::new();
        for _ in 0..36_000 {
            let gpu = 81 * u64::from(a.level * a.level) / 2;
            let elapsed = gpu.max(600);
            slow += u32::from(elapsed > 1000);
            a.record(elapsed, elapsed - 600, 1000);
            if levels.last() != Some(&a.level) { levels.push(a.level); }
        }
        assert_eq!(a.level, 4);
        assert_eq!(levels[..4], [8, 4, 5, 4], "straight to what fits, and a trial");
        assert!(slow <= 5 * 38, "{slow} slow fields: {levels:?}");
    }

    #[test]
    fn ps2_auto_recovers_after_a_heavy_transition_in_a_cpu_bound_scene() {
        let mut a = AutoScale::default();
        for _ in 0..110 { a.record(280, 190, 100); }
        assert_eq!(a.level, 1);
        // The CPU still takes nearly a field. The GPU is no longer behind.
        for _ in 0..600 { a.record(98, 0, 100); }
        assert_eq!(a.level, 4);
        for _ in 0..720 { a.record(110, 0, 100); }
        assert_eq!(a.level, 4);
    }

    #[test]
    fn ps2_auto_stays_low_under_continuous_gpu_pressure() {
        let mut a = AutoScale::default();
        for _ in 0..1800 { a.record(280, 190, 100); }
        assert_eq!(a.level, 1);
        a.observe_scale(1);
        for _ in 0..720 { a.record(100, 8, 100); }
        assert_eq!(a.level, 1);
    }

    #[test]
    fn ps2_auto_scale_respects_a_lower_adapter_limit() {
        let mut a = AutoScale { level: 6, ..Default::default() };
        a.observe_scale(5);
        for _ in 0..720 { a.record(100, 0, 160); }
        assert_eq!(a.level, 5);
        for _ in 0..30 { a.record(200, 80, 160); }
        assert_eq!(a.level, 4);
        for _ in 0..8000 { a.record(100, 0, 160); }
        assert_eq!(a.level, 5);
    }

    #[test]
    fn ps2_left_stick_reaches_corners_without_dpad_or_center_gain() {
        let diag = std::f32::consts::FRAC_1_SQRT_2;
        for (x, y, expected) in [(diag,diag,[255,0]), (-diag,diag,[0,0]),
                                  (-diag,-diag,[0,255]), (diag,-diag,[255,255])] {
            let bytes = input(0, [x, y], [0.; 2]).to_le_bytes();
            assert_eq!(bytes[..2], [0; 2]);
            assert_eq!(bytes[2..4], expected);
        }
        let bytes = input(0, [0.3, -0.4], [0.3, -0.4]).to_le_bytes();
        assert_eq!(bytes[2..4], bytes[4..6]);
        assert_eq!(input(0, [0.8, 0.6], [0.; 2]).to_le_bytes()[2..4], [255,32]);
        assert_eq!(input(0, [1., 0.4], [0.; 2]).to_le_bytes()[2..4], [255,77]);
    }

    #[test]
    fn ps2_controller_keeps_both_sticks_and_buttons() {
        let mask = aruanpsx::buttons::CROSS | aruanpsx::buttons::UP;
        assert_eq!(mask, aruanps2::pad::BTN_CROSS | aruanps2::pad::BTN_UP);
        assert_eq!(input(mask, [-1., 1.], [1., -1.]).to_le_bytes()[2..6], [0, 0, 255, 255]);
        assert_eq!(input(0, [0.; 2], [0.; 2]).to_le_bytes()[2..6], [128; 4]);
    }

    #[test]
    fn ps2_custom_is_default_and_not_a_second_auto_bios() {
        let dir = root().unwrap().join("startup-test");
        let folder = dir.join("bios");
        std::fs::create_dir_all(&folder).unwrap();
        let copy = folder.join("copy.bin");
        std::fs::write(&copy, startup_rom::IMAGE).unwrap();
        assert!(dumps(&folder).is_empty());
        std::thread::scope(|scope| {
            assert!(DiscLogo::prepare(scope, Path::new("absent.iso"), &folder, &dir.join("saves"), 0).is_none());
        });
        let choices = bios_choices();
        assert_eq!(choices[0], (startup_rom::NAME.into(), String::new()));
        assert!(choices.iter().any(|(_, id)| id == AUTO));
        assert!(choices.iter().any(|(_, id)| id == BUILTIN));
        let game = Path::new("not-mounted.iso");
        let mut core = boot(game, &dir, "", 0).unwrap();
        assert!(core.real_bios() && startup_rom::is_startup(&core.bus.rom));
        assert!(!handoff(&mut core, "", 0, game, &dir).unwrap());
        flush(&mut core, &dir.join("saves")).unwrap();
        assert!(!dir.join("saves").exists());
        std::fs::remove_file(copy).unwrap();
        std::fs::remove_dir(folder).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    #[ignore = "requires PS2_GAME, scratch PS2_TEST_DIR and a hardware GPU"]
    fn ps2_custom_boot_gpu() {
        let game = PathBuf::from(std::env::var_os("PS2_GAME").unwrap());
        let dir = PathBuf::from(std::env::var_os("PS2_TEST_DIR").unwrap());
        std::fs::create_dir_all(dir.join("saves")).unwrap();
        let init = prepare_renderer().unwrap();
        let mut core = boot(&game, &dir, "", 0).unwrap();
        while !init.is_finished() { std::thread::sleep(Duration::from_millis(5)); }
        core.set_lazy_present(true);
        core.set_vu1_thread(true);
        core.set_vu1_pipe(true);
        core.set_renderer_gpu(true);
        core.set_scale(2);
        std::thread::scope(|scope| {
            let folder = std::env::var_os("PS2_TEST_BIOS_DIR").map(PathBuf::from);
            let logo = folder.as_ref().map(|dir_path| {
                DiscLogo::prepare(scope, &game, dir_path, &dir.join("saves"), 0).expect("no installed BIOS")
            });
            let mut stereo = false;
            let mut visible = false;
            let mut fields = 0;
            let start = Instant::now();
            while core.real_bios() {
                fields += 1;
                assert!(fields <= 302, "startup did not finish");
                core.run_frame();
                assert!(core.gpu_active(), "{}", core.gpu_note());
                let audio = core.take_audio();
                stereo |= audio.chunks_exact(2).any(|p| p[0] != p[1] && p[0].unsigned_abs().min(p[1].unsigned_abs()) > 500);
                core.refresh_picture();
                if fields == 245 {
                    let (pixels, width, height) = core.framebuffer();
                    assert_eq!((width, height), (1280, 896));
                    visible = pixels.iter().filter(|&&p| p & 255 > 160).count() > 10000;
                }
                handoff(&mut core, "", 0, &game, &dir).unwrap();
                if logo.is_some() {
                    let target = Duration::from_secs_f64(fields as f64 / 60.);
                    std::thread::sleep(target.saturating_sub(start.elapsed()));
                }
            }
            println!("GPU intro {fields} fields in {:?}, stereo {stereo}, title {visible}", start.elapsed());
            assert!((299..=302).contains(&fields) && visible && stereo && core.gpu_active());
            if let Some(logo) = logo {
                let shared = Shared::default();
                let audio = psx::AudioQueue::default();
                let observer = AtomicBool::new(false);
                let stop = AtomicBool::new(false);
                std::thread::scope(|observers| {
                    observers.spawn(|| {
                        let mut peak = 0;
                        let mut visible = false;
                        while !stop.load(Relaxed) {
                            {
                                let frame = shared.frames.lock().unwrap();
                                if frame.w == 640 && frame.h >= 400 {
                                    visible |= frame.rgba.chunks_exact(4).filter(|p| p[0] > 128).take(1000).count() == 1000;
                                }
                            }
                            for (l, r) in audio.lock().unwrap().drain(..) {
                                peak = peak.max(l.unsigned_abs()).max(r.unsigned_abs());
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        println!("Firmware logo visible={visible} sound peak={peak}");
                        observer.store(visible && peak > 100, Relaxed);
                    });
                    let start = Instant::now();
                    logo.play(&shared, &audio, None);
                    println!("Firmware stage {:?}", start.elapsed());
                    stop.store(true, Relaxed);
                });
                assert!(observer.load(Relaxed));
            }
        });
        assert!(core.iop.as_real().unwrap().hw.sio2.cards[0].is_some());
        let mut first = None;
        for i in 1..=900 {
            core.run_frame();
            core.refresh_picture();
            let _ = core.take_audio();
            if i % 10 != 0 { continue; }
            assert!(core.gpu_active() && !core.real_bios());
            let (frame, w, h) = core.framebuffer();
            if frame.iter().filter(|&&p| p & 255 > 64).take(1000).count() < 1000 { continue; }
            if *first.get_or_insert_with(|| frame.to_vec()) != frame {
                println!("Game rendering changed after {i} fields, {w}x{h}");
                let state = core.save_state();
                let mut fresh = boot(&game, &dir, "", 0).unwrap();
                restore(&mut fresh, "", 0, &game, &dir, &state).unwrap();
                assert!(!fresh.real_bios());
                return;
            }
        }
        panic!("no changing game picture after handoff: {}", core.debug_report());
    }

    pub(super) fn digest(pixels: &[u32]) -> u64 {
        pixels.iter().fold(0xcbf2_9ce4_8422_2325, |h, &p| (h ^ p as u64).wrapping_mul(0x100_0000_01b3))
    }

    /// Runs a savestate in a whole session with a window at 120 Hz and looks
    /// at when new pictures reach it. A game with a steady rate has to arrive
    /// at that rate, however long the fields in between take.
    #[test]
    #[ignore = "requires PS2_GAME, PS2_STATE and a GPU with DX12 and Vulkan"]
    fn ps2_pictures_arrive_evenly() {
        let number = |k: &str, d: u32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let _guard = wgc::GPU_TEST_LOCK.lock().unwrap();
        let game = PathBuf::from(std::env::var_os("PS2_GAME").unwrap());
        let slot = slot_path(&game, 1).unwrap();
        std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
        std::fs::copy(std::env::var_os("PS2_STATE").unwrap(), &slot).unwrap();
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::DX12;
        let instance = wgpu::Instance::new(desc);
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default()
        })).unwrap();
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(), ..Default::default()
        })).unwrap();
        let session = Session::start(&game, Some(BUILTIN.into()), 0, Some(device.clone())).unwrap();
        let s = session.shared.clone();
        s.scale.store(number("PS2_SCALE", 0), Relaxed);
        s.smooth_textures.store(true, Relaxed);
        s.aa.store(true, Relaxed);
        s.input.store(input(0, [0., number("PS2_RUN", 0) as f32], [0.; 2]), Relaxed);
        let mut screen: Option<wgpu::Texture> = None;
        let mut window = |time: Duration| {
            let start = Instant::now();
            let mut ticks = 0;
            while start.elapsed() < time {
                assert!(s.error.lock().unwrap().is_none(), "{:?}", s.error.lock().unwrap());
                if let Some(picture) = session.take_texture() {
                    if screen.as_ref().is_none_or(|t| t.size() != picture.size()) {
                        screen = Some(device.create_texture(&wgpu::TextureDescriptor {
                            label: None, size: picture.size(), mip_level_count: 1, sample_count: 1,
                            dimension: wgpu::TextureDimension::D2, format: picture.format(),
                            usage: wgpu::TextureUsages::COPY_DST, view_formats: &[],
                        }));
                    }
                    let mut enc = device.create_command_encoder(&Default::default());
                    enc.copy_texture_to_texture(picture.as_image_copy(),
                        screen.as_ref().unwrap().as_image_copy(), picture.size());
                    queue.submit([enc.finish()]);
                    queue.on_submitted_work_done(move || drop(picture));
                }
                let _ = device.poll(wgpu::PollType::Poll);
                ticks += 1;
                std::thread::sleep((Duration::from_secs_f64(1. / 120.) * ticks).saturating_sub(start.elapsed()));
            }
        };
        let start = Instant::now();
        while !s.loaded.load(Relaxed) {
            assert!(start.elapsed() < Duration::from_secs(120));
            window(Duration::from_millis(50));
        }
        use super::super::patch_ui::Switches as _;
        if let Some(on) = std::env::var_os("PS2_60") {
            session.patches().enable(super::super::ps2_patches::SIXTY, on == "1");
        }
        session.request_state(psx::StateReq::Load(1));
        window(Duration::from_secs(number("PS2_WARM", 4) as u64));
        println!("60 FPS: {:?}", session.patches().get(super::super::ps2_patches::SIXTY));
        println!("{:?}", session.take_state_msg());
        s.deliveries.lock().unwrap().clear();
        window(Duration::from_secs(number("PS2_SECONDS", 8) as u64));
        let seen = std::mem::take(&mut *s.deliveries.lock().unwrap());
        s.stop.store(true, Relaxed);
        let mut new = seen.clone();
        new.dedup_by_key(|d| d.1);
        let gaps: Vec<f64> = new.windows(2).map(|w| (w[1].0 - w[0].0).as_secs_f64() * 1e3).collect();
        let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
        let off = gaps.iter().map(|g| (g - mean).abs()).collect::<Vec<_>>();
        println!("{}x: {} pictures, {} of them new, {mean:.2} ms apart, off by {:.2} ms on average and {:.2} at most",
            s.active_scale.load(Relaxed), seen.len(), new.len(), off.iter().sum::<f64>() / off.len() as f64,
            off.iter().fold(0f64, |a, &b| a.max(b)));
        println!("{}", gaps.iter().map(|g| format!("{g:.0}")).collect::<Vec<_>>().join(" "));
        while !session.finished() { std::thread::sleep(Duration::from_millis(5)); }
        std::fs::remove_dir_all(root().unwrap()).unwrap();
        // Half a refresh of a 120 Hz display: more is seen as a stutter.
        let even = off.iter().filter(|o| **o < 4.2).count();
        assert!(even * 100 >= off.len() * 98, "{even} of {} pictures in time", off.len());
        // Every field brings a picture, new or not.
        let fields = number("PS2_SECONDS", 8) as f64 * 59.94;
        assert!((seen.len() as f64 - fields).abs() < fields * 0.02, "{} pictures in {fields:.0} fields", seen.len());
    }

    #[test]
    fn ps2_explicit_bios_stays_in_its_own_folder() {
        for name in ["../other.bin", "/tmp/bios.bin", "missing.bin"] {
            let error = boot(Path::new("game.iso"), Path::new("absent"), name, 0).err().unwrap();
            assert!(error.contains("BIOS"), "{error}");
        }
    }

    #[test]
    #[ignore = "requires PS2_GAME and a scratch PS2_TEST_DIR with bios/"]
    fn ps2_disc_boot_modes() {
        let game = PathBuf::from(std::env::var_os("PS2_GAME").unwrap());
        let dir = PathBuf::from(std::env::var_os("PS2_TEST_DIR").unwrap());
        let names = dumps(&dir.join("bios"));
        assert!(!names.is_empty());
        let preparing = Instant::now();
        let init = prepare_renderer().expect("requires hardware rendering");
        assert!(std::ptr::eq(init, prepare_renderer().unwrap()));
        while !init.is_finished() {
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("AES PS2 graphics preparation {:?}", preparing.elapsed());
        for selection in [BUILTIN, AUTO, names[0].as_str()] {
            let mut core = boot(&game, &dir, selection, 0).unwrap();
            assert_eq!(core.real_bios(), selection != BUILTIN);
            core.set_lazy_present(selection == AUTO);
            core.set_renderer_gpu(true);
            let shared = Shared::default();
            let mut pixels = Vec::new();
            let mut peak = 0;
            let mut visible = false;
            // The firmware logo alone must never pass the game boot check.
            let fields = if selection == AUTO { 720 + 720 } else { 6 };
            let mut first_game_frame = None;
            let mut game_advanced = false;
            let mut switched = None;
            let mut logo_peak = 0;
            let mut logo_fields = 0;
            let mut logo_lit = 0;
            for index in 0..fields {
                if index >= 3 {
                    let k = if core.firmware_logo_active() { 1 } else { 4 };
                    if core.scale() != k { core.set_scale(k); }
                }
                core.run_frame();
                if index == 0 {
                    assert!(core.gpu_active(), "first field used software: {}",core.gpu_note());
                }
                core.refresh_picture();
                present(&core, &shared, &mut pixels, None, &mut Repeats::default(), Instant::now());
                let audio = core.take_audio();
                assert_eq!(audio.len() % 2, 0);
                peak = peak.max(audio.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0));
                if core.firmware_logo_active() {
                    logo_fields += 1;
                    logo_peak = logo_peak.max(audio.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0));
                    let frame = shared.frames.lock().unwrap();
                    if frame.w == 640 && frame.rgba.chunks_exact(4).any(|p| p[0] > 128) {
                        logo_lit += 1;
                    }
                }
                if core.needs_disc_loader() || (core.firmware_logo_active() && core.bus.gs.smode2 & 3 == 3) {
                    let frame = shared.frames.lock().unwrap();
                    assert!(frame.rgba.chunks_exact(4).all(|p| p[..3] == [0, 0, 0]));
                }
                let start = Instant::now();
                if handoff(&mut core, selection, 0, &game, &dir).unwrap() {
                    println!("AES PS2 disc handoff {:?}", start.elapsed());
                    assert!(switched.replace(index).is_none());
                    assert!(core.gpu_active());
                    // The next game field restores the requested scale.
                }
                if index % 10 == 9 {
                    let frame = shared.frames.lock().unwrap();
                    let lit = frame.rgba.chunks_exact(4)
                        .filter(|p| p[..3].iter().any(|&v| v > 64)).take(100).count() == 100;
                    if let Some(at) = switched {
                        if index >= at + 20 && lit {
                            let first = first_game_frame.get_or_insert_with(|| frame.rgba.to_vec());
                            game_advanced |= first.as_slice() != &frame.rgba[..];
                        }
                        if game_advanced && index >= at + 300 { break; }
                    } else {
                        visible |= lit;
                    }
                }
            }
            if selection == AUTO {
                println!("Auto BIOS boot audio peak {peak}, switched at {switched:?}");
                assert!(switched.is_some() && !core.real_bios());
                assert_eq!(core.active_scale(), 4);
                println!("Firmware logo fields {logo_fields}, lit {logo_lit}, audio peak {logo_peak}");
                if std::env::var_os("PS2_EXPECT_LOGO").is_some() {
                    assert!(logo_lit > 0 && logo_peak > 32);
                }
                assert!(visible, "Auto BIOS boot stayed black");
                assert!(game_advanced, "No changing game picture after Auto handoff: {}", core.debug_report());
                assert!(!core.debug_report().contains("kernel: HALTED"), "{}", core.debug_report());
                assert!(peak > 32, "Auto BIOS startup was silent");
            }
            assert!(shared.loaded.load(Relaxed));
            let state = core.save_state();
            core.load_state(&state).unwrap();
            if selection == AUTO {
                let mut fresh = boot(&game, &dir, selection, 0).unwrap();
                restore(&mut fresh, selection, 0, &game, &dir, &state).unwrap();
                assert!(!fresh.real_bios());
            }
            let slot = shared.frames.lock().unwrap();
            assert_eq!(slot.rgba.len(), slot.w * slot.h * 4);
            println!("{selection:?}: {}x{}, GPU {}", slot.w, slot.h, core.gpu_active());
        }
    }
}
