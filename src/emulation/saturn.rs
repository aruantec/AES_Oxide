//! Embedded AruanGEN Saturn core — Saturn games run in-process, the SATURN
//! section's built-in handler. Same session surface as the other embedded
//! cores: frames land in a CPU-side `wgc::FrameSlot` (handed over by a
//! publisher thread — an upscaled picture is up to ~5 Mpx), audio in the
//! shared cpal queue, input arrives from the shared keyboard / gamepad map
//! and is turned into a Saturn pad here.
//!
//! The core reads `.cue` (BIN / ISO data tracks, BIN / WAV / MP3 / FLAC
//! audio), `.ccd` / `.img`, `.mds` / `.mdf`, plain `.iso` / `.bin` and
//! `.7z` / `.zip` archives holding them, and needs no BIOS; the console's
//! boot ROM is an optional choice (`resolve_bios`, `Session::start_with`).
//! What it can't open (`.chd`, `.rar`) is refused before the worker
//! starts, and a disc the core can't boot ends the session with
//! `load_error`: with no pinned SATURN default, both relaunch the game
//! through RetroArch.
//!
//! VDP1 and VDP2 draw on the host GPU (AruanGEN's `saturn::gpu`) unless
//! `AES_SAT_RENDERER=software` or no usable adapter; internal resolution
//! 1-4x or Auto, as for the Dreamcast.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use aruangen::saturn::cart::Cartridge;
use aruangen::saturn::smpc::pad as button;
use aruangen::saturn::{self, Bios, Inputs, Saturn};
use aruanpsx::buttons as b;

use crate::emulation::n3ds::{AUTO, DEFAULT_MAX_UPSCALE as MAX_UPSCALE, ScaleCtl, catching_up};
use crate::emulation::psx::{self, AudioQueue, StateReq};
use crate::emulation::{emu_meta, wgc, xenia};

/// The per-game cartridge choice (`.meta` `saturn_cartridge`; `None` =
/// Auto, by the disc's product number and peripherals).
pub const CART_NONE: u8 = 0;
pub const CART_RAM1M: u8 = 1;
pub const CART_RAM4M: u8 = 2;
pub const CART_BACKUP: u8 = 3;

/// The capture menu's "Cartridge" entries: (choice, label).
pub fn cartridge_choices() -> [(Option<u8>, &'static str); 5] {
    [
        (None, "Auto"),
        (Some(CART_NONE), "None"),
        (Some(CART_RAM1M), "1M RAM"),
        (Some(CART_RAM4M), "4M RAM"),
        (Some(CART_BACKUP), "Backup RAM"),
    ]
}

/// What goes in the slot: the game's own choice, else the core's pick by
/// product number / peripherals.
pub fn cartridge_for(choice: Option<u8>, product: &str, peripherals: &str) -> Cartridge {
    match choice {
        Some(CART_NONE) => Cartridge::None,
        Some(CART_RAM1M) => Cartridge::Ram1M,
        Some(CART_RAM4M) => Cartridge::Ram4M,
        Some(CART_BACKUP) => Cartridge::Backup,
        _ => aruangen::saturn::cart::auto_cartridge_for(product, peripherals),
    }
}

/// The backup RAM cartridge's contents: one file shared by every game,
/// like the cartridge itself (`<saves>/backup_cartridge.bkr`).
pub fn cart_save_path() -> Option<PathBuf> {
    Some(save_root()?.join("backup_cartridge.bkr"))
}

/// Auto's model of this core on the GPU (`AutoScale::with_cost`): the
/// emulation thread's work does not grow with the scale (the GPU draws
/// while the worker sleeps out the frame), so leave 10% for variation when
/// stepping up and judge sustained overload against the paced deadline.
const AUTO_START: u32 = 3;
const AUTO_DRAW_SHARE: f64 = 0.05;
const AUTO_TARGET: f64 = 0.90;

/// Refuse what the core can't open by its name alone (`.chd`, `.rar`,
/// unknown types) — those go to RetroArch without a worker ever starting.
pub fn check_file(game: &Path) -> Result<(), String> {
    saturn::disc::check_file(game).map_err(|e| format!("AruanGEN can't run this disc: {e}"))
}

/// Open the disc and start it through the real boot ROM when one is
/// given, else through the built-in start-up.
pub fn load_with(game: &Path, bios: Option<Bios>) -> Result<Saturn, String> {
    check_file(game)?;
    match bios {
        Some(b) => Saturn::load_with_bios(game, b),
        None => Saturn::load(game),
    }
    .map_err(|e| format!("AruanGEN can't run this disc: {e}"))
}

/// `<data>/Emulators/SATURN/AruanGEN/<sub>` — a temp folder under tests:
/// they must never read or write the user's files.
fn data_dir(sub: &str) -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("aes-sat-test-{sub}-{}", std::process::id())));
    }
    Some(crate::settings::data_root()?.join("Emulators").join("SATURN").join("AruanGEN").join(sub))
}

/// Where the optional boot ROM goes: `<data>/Emulators/SATURN/AruanGEN/bios`.
pub fn bios_dir() -> Option<PathBuf> {
    data_dir("bios")
}

/// The boot ROM file names the folder may hold (any case), in the order
/// they are tried.
pub const BIOS_NAMES: [&str; 4] = ["saturn_bios.bin", "sega_101.bin", "mpr-17933.bin", "sega_100.bin"];

/// The first 512 KiB file of `BIOS_NAMES` in `dir`.
pub fn bios_file(dir: &Path) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    for want in BIOS_NAMES {
        for p in &entries {
            let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if name == want && std::fs::metadata(p).is_ok_and(|m| m.len() == 0x80000) {
                return Some(p.clone());
            }
        }
    }
    None
}

/// A usable boot ROM is in `dir` — what offers the "Real BIOS" choice.
pub fn bios_present(dir: &Path) -> bool {
    bios_file(dir).is_some()
}

pub const BIOS_BUILTIN_LABEL: &str = "Built-in (no BIOS)";
pub const BIOS_REAL_LABEL: &str = "Real BIOS (from bios folder)";

/// The selector's entries: `(label, uses the real BIOS)`; the real one
/// only while a boot ROM is present.
pub fn bios_choices(present: bool) -> Vec<(&'static str, bool)> {
    let mut v = vec![(BIOS_BUILTIN_LABEL, false)];
    if present {
        v.push((BIOS_REAL_LABEL, true));
    }
    v
}

/// What the selector shows: the real BIOS only when chosen AND there.
pub fn bios_label(want_real: bool, present: bool) -> &'static str {
    if want_real && present { BIOS_REAL_LABEL } else { BIOS_BUILTIN_LABEL }
}

/// The boot ROM a launch uses. Chosen but missing or invalid: the
/// built-in start-up runs and the second value is a short note.
pub fn resolve_bios(want_real: bool, dir: Option<&Path>) -> (Option<Bios>, Option<String>) {
    if !want_real {
        return (None, None);
    }
    match dir.and_then(bios_file).map(|p| Bios::from_file(&p)) {
        Some(Ok(b)) => (Some(b), None),
        _ => (None, Some("Saturn BIOS missing or invalid — using the built-in start-up".into())),
    }
}

/// `<data>/Emulators/SATURN/AruanGEN/saves` — the backup RAM images.
pub fn save_root() -> Option<PathBuf> {
    data_dir("saves")
}

/// `<data>/Emulators/SATURN/AruanGEN/gpu_cache` — the driver's compiled
/// kernels, kept between runs.
pub fn gpu_cache_dir() -> PathBuf {
    data_dir("gpu_cache").unwrap_or_else(|| std::env::temp_dir().join("aes-sat-gpu-cache"))
}

// GS-9108 stops refilling SCSP slots 30/31 on pause but leaves their
// 8192-sample loops keyed on. Follow the sound driver's pause word in
// high work RAM, including on state load. Ramp the host mix only.
fn filter_harrier_pause(id: &str, ram: &[u8], samples: &mut [i16], muted: &mut bool) {
    if id != "GS-9108" {
        return;
    }
    let paused = ram[0x633c..0x6340] == [0xff; 4];
    if paused == *muted {
        if paused {
            samples.fill(0);
        }
        return;
    }
    let span = (samples.len() / 2).min(220).saturating_sub(1).max(1) as i32;
    for (i, pair) in samples.chunks_exact_mut(2).enumerate() {
        let t = (i as i32).min(span);
        let gain = if paused { span - t } else { t };
        for s in pair {
            *s = (*s as i32 * gain / span) as i16;
        }
    }
    *muted = paused;
}

fn clean_product(p: &str) -> String {
    p.trim().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

/// The backup RAM of a game: `<saves>/<product>.bkr`, keyed by the disc's
/// product number (the same on every disc of a set). One file per game
/// instead of the console's single shared 32 KiB, so games never run out
/// of room because of each other. A disc without a product number uses
/// its file stem.
pub fn save_path(game: &Path, product: &str) -> Option<PathBuf> {
    let root = save_root()?;
    let id = clean_product(product);
    if !id.is_empty() {
        return Some(root.join(format!("{id}.bkr")));
    }
    let stem = game.file_stem().map_or("game".into(), |s| s.to_string_lossy().into_owned());
    Some(root.join(format!("{stem}.bkr")))
}

/// The shared keyboard / gamepad map → a Saturn pad, by position like the
/// Mega Drive's six buttons: Square / Cross / Circle = A / B / C (A / Z / X
/// on the keyboard), L1 / Triangle / R1 = X / Y / Z (Q / S / W), L2 / R2 =
/// the L / R shoulders (E / R), Start = Start (Enter).
pub fn pad_from(bits: u16) -> u16 {
    let mut keys = 0u16;
    for (m, v) in [
        (b::UP, button::UP),
        (b::DOWN, button::DOWN),
        (b::LEFT, button::LEFT),
        (b::RIGHT, button::RIGHT),
        (b::SQUARE, button::A),
        (b::CROSS, button::B),
        (b::CIRCLE, button::C),
        (b::L1, button::X),
        (b::TRIANGLE, button::Y),
        (b::R1, button::Z),
        (b::L2, button::L),
        (b::R2, button::R),
        (b::START, button::START),
    ] {
        if bits & m != 0 {
            keys |= v;
        }
    }
    keys
}

/// Seconds since 1980-01-01 of the host's local time (the RTC a session
/// starts with; the core never reads the host's clock itself).
pub fn local_clock() -> u64 {
    let t = chrono::Local::now().naive_local();
    let base = chrono::NaiveDate::from_ymd_opt(1980, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap();
    (t - base).num_seconds().max(0) as u64
}

// Only the initial silent black frames of an expansion RAM check
// may run unpaced. Once ended this never resumes during gameplay.
fn silent_boot_frame(pixels: &[u32], heard: u64, keys: u16) -> bool {
    heard == 0 && keys == 0 && pixels.iter().all(|px| px & 0x00ff_ffff == 0)
}

/// The refresh rate to pace at.
fn pace_rate(r: f64) -> f64 {
    if r.is_finite() && (45.0..=75.0).contains(&r) { r } else { 59.94 }
}

struct Shared {
    status: xenia::Status,
    loaded: bool,
}

/// A running embedded Saturn.
pub struct Session {
    pub game: PathBuf,
    status: Arc<Mutex<Shared>>,
    frames: Arc<Mutex<wgc::FrameSlot>>,
    gpu: Arc<wgc::GpuState>,
    render: Arc<wgc::RenderShared>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pad: Arc<AtomicU32>,
    turbo: Arc<AtomicBool>,
    state_req: Arc<Mutex<Option<StateReq>>>,
    state_msg: Arc<Mutex<Option<String>>>,
    dump_req: Arc<AtomicBool>,
    reset_req: Arc<AtomicBool>,
    /// A cartridge choice to apply (the console restarts with it).
    cart_req: Arc<Mutex<Option<Option<u8>>>>,
    upscale: Arc<AtomicU32>,
    smooth_rgb: Arc<AtomicBool>,
    active: Arc<AtomicU32>,
    on_gpu: Arc<AtomicBool>,
    #[cfg(test)]
    audio_heard: Arc<AtomicU64>,
    quick_slot: AtomicU8,
    pub gamepad: psx::Gamepad,
    worker: Option<JoinHandle<()>>,
}

/// The core draws on the host GPU unless `AES_SAT_RENDERER=software`.
fn want_gpu() -> bool {
    !saturn::gpu::forced_software()
}

/// A line for session.log — on stderr in tests, which must never write
/// into the user's data folder.
fn note(msg: &str) {
    if cfg!(test) {
        eprintln!("{msg}");
    } else {
        xenia::session_log(msg);
    }
}

impl Session {
    #[cfg(test)]
    pub fn start(game: &Path) -> Result<Self, String> {
        Self::start_with(game, false)
    }

    /// `real_bios` asks for the console's boot ROM from `bios_dir()`; a
    /// missing or invalid file means the built-in start-up plus a note
    /// (shown through `take_state_msg`).
    pub fn start_with(game: &Path, real_bios: bool) -> Result<Self, String> {
        check_file(game)?;
        let (bios, bios_note) = resolve_bios(real_bios, bios_dir().as_deref());
        if let Some(n) = &bios_note {
            note(n);
        }
        let status = Arc::new(Mutex::new(Shared { status: xenia::Status::Resolving, loaded: false }));
        let frames = Arc::new(Mutex::new(wgc::FrameSlot::default()));
        let gpu = Arc::new(wgc::GpuState::default());
        let render = Arc::new(wgc::RenderShared::default());
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let pad = Arc::new(AtomicU32::new(0));
        let turbo = Arc::new(AtomicBool::new(false));
        let state_req: Arc<Mutex<Option<StateReq>>> = Arc::new(Mutex::new(None));
        let state_msg: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(bios_note));
        let dump_req = Arc::new(AtomicBool::new(false));
        let reset_req = Arc::new(AtomicBool::new(false));
        let cart_req: Arc<Mutex<Option<Option<u8>>>> = Arc::new(Mutex::new(None));
        let upscale = Arc::new(AtomicU32::new(AUTO));
        let smooth_rgb = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicU32::new(1));
        let on_gpu = Arc::new(AtomicBool::new(false));
        let audio_heard = Arc::new(AtomicU64::new(0));
        // The GPU device and its pipelines get ready while the disc boots.
        if want_gpu() {
            saturn::gpu::set_gpu_cache_dir(Some(gpu_cache_dir()));
            let _ = std::thread::Builder::new().name("aes-sat-gpu".into()).spawn(|| {
                if let Err(e) = saturn::gpu::warm_up() {
                    note(&format!("saturn: no GPU renderer: {e}"));
                }
            });
        }
        let w = Worker {
            game: game.to_path_buf(),
            status: status.clone(),
            frames: frames.clone(),
            gpu: gpu.clone(),
            render: render.clone(),
            stop: stop.clone(),
            paused: paused.clone(),
            pad: pad.clone(),
            turbo: turbo.clone(),
            state_req: state_req.clone(),
            state_msg: state_msg.clone(),
            dump_req: dump_req.clone(),
            reset_req: reset_req.clone(),
            cart_req: cart_req.clone(),
            cart_choice: emu_meta::saturn_cartridge(game),
            upscale: upscale.clone(),
            smooth_rgb: smooth_rgb.clone(),
            active: active.clone(),
            on_gpu: on_gpu.clone(),
            audio_heard: audio_heard.clone(),
        };
        let worker = std::thread::Builder::new()
            .name("aes-sat".into())
            .spawn(move || match load_with(&w.game, bios) {
                Ok(emu) => run(emu, w),
                Err(e) => w.status.lock().unwrap_or_else(|p| p.into_inner()).status = xenia::Status::Failed(e),
            })
            .map_err(|e| format!("AruanGEN worker spawn failed: {e}"))?;
        Ok(Self {
            game: game.to_path_buf(),
            status,
            frames,
            gpu,
            render,
            stop,
            paused,
            pad,
            turbo,
            state_req,
            state_msg,
            dump_req,
            reset_req,
            cart_req,
            upscale,
            smooth_rgb,
            active,
            on_gpu,
            #[cfg(test)]
            audio_heard,
            quick_slot: AtomicU8::new(1),
            gamepad: psx::Gamepad::new(),
            worker: Some(worker),
        })
    }

    pub fn status(&self) -> xenia::Status {
        self.status.lock().unwrap_or_else(|p| p.into_inner()).status.clone()
    }

    /// The loader's refusal, once the worker gave up on the disc.
    pub fn load_error(&self) -> Option<String> {
        let sh = self.status.lock().unwrap_or_else(|p| p.into_inner());
        match &sh.status {
            xenia::Status::Failed(e) if !sh.loaded => Some(e.clone()),
            _ => None,
        }
    }

    pub fn loaded(&self) -> bool {
        self.status.lock().unwrap_or_else(|p| p.into_inner()).loaded
    }

    pub fn frames(&self) -> &Arc<Mutex<wgc::FrameSlot>> {
        &self.frames
    }

    /// Always empty — frames are CPU-side.
    pub fn gpu_state(&self) -> &Arc<wgc::GpuState> {
        &self.gpu
    }

    pub fn render(&self) -> &Arc<wgc::RenderShared> {
        &self.render
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);
    }

    pub fn set_paused(&self, on: bool) -> bool {
        self.paused.store(on, Ordering::Relaxed);
        true
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Pad 1 (`pad_from` bits).
    pub fn set_pad(&self, keys: u16) {
        self.pad.store(keys as u32, Ordering::Relaxed);
    }

    pub fn set_turbo(&self, on: bool) {
        self.turbo.store(on, Ordering::Relaxed);
    }

    /// Internal resolution of the GPU renderer, clamped to `MAX_UPSCALE`
    /// (1 = native), or `AUTO` to let the worker follow its load.
    pub fn set_upscale(&self, n: u32) {
        let n = if n == AUTO { AUTO } else { n.min(MAX_UPSCALE) };
        self.upscale.store(n, Ordering::Relaxed);
    }

    pub fn set_texture_smoothing(&self, on: bool) {
        self.smooth_rgb.store(on, Ordering::Relaxed);
    }

    pub fn active_upscale(&self) -> u32 {
        self.active.load(Ordering::Relaxed)
    }

    /// VDP1 / VDP2 draw on the host GPU (the stats overlay says so).
    pub fn gpu_active(&self) -> bool {
        self.on_gpu.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn audio_heard(&self) -> u64 {
        self.audio_heard.load(Ordering::Relaxed)
    }

    pub fn request_state(&self, req: StateReq) {
        *self.state_req.lock().unwrap_or_else(|p| p.into_inner()) = Some(req);
    }

    /// F9: a debug dump (its path comes back through `take_state_msg`).
    pub fn request_dump(&self) {
        self.dump_req.store(true, Ordering::Relaxed);
    }

    /// Ctrl+R: power cycle with the same disc (the backup RAM is kept).
    pub fn request_reset(&self) {
        self.reset_req.store(true, Ordering::Relaxed);
    }

    /// The capture menu's "Cartridge": saved in the game's `.meta`, the
    /// console restarts with it in the slot.
    pub fn request_cartridge(&self, choice: Option<u8>) {
        emu_meta::save_saturn_cartridge(&self.game, choice);
        *self.cart_req.lock().unwrap_or_else(|p| p.into_inner()) = Some(choice);
    }

    pub fn take_state_msg(&self) -> Option<String> {
        self.state_msg.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    pub fn state_age(&self, slot: u8) -> Option<Duration> {
        std::fs::metadata(psx::state_path(&self.game, slot))
            .and_then(|m| m.modified())
            .ok()
            .map(|t| t.elapsed().unwrap_or_default())
    }

    pub fn quick_slot(&self) -> u8 {
        self.quick_slot.load(Ordering::Relaxed).clamp(1, psx::STATE_SLOTS)
    }

    pub fn set_quick_slot(&self, n: u8) {
        self.quick_slot.store(n.clamp(1, psx::STATE_SLOTS), Ordering::Relaxed);
    }

    pub fn finished(&mut self) -> bool {
        matches!(self.status(), xenia::Status::Exited | xenia::Status::Failed(_))
            || self.worker.as_ref().is_some_and(|w| w.is_finished())
    }

    /// A session shell with no worker, for view-state tests.
    #[cfg(test)]
    pub(crate) fn dummy(game: PathBuf) -> Self {
        Self {
            game,
            status: Arc::new(Mutex::new(Shared { status: xenia::Status::Capturing, loaded: true })),
            frames: Arc::new(Mutex::new(wgc::FrameSlot::default())),
            gpu: Arc::new(wgc::GpuState::default()),
            render: Arc::new(wgc::RenderShared::default()),
            stop: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            pad: Arc::new(AtomicU32::new(0)),
            turbo: Arc::new(AtomicBool::new(false)),
            state_req: Arc::new(Mutex::new(None)),
            state_msg: Arc::new(Mutex::new(None)),
            dump_req: Arc::new(AtomicBool::new(false)),
            reset_req: Arc::new(AtomicBool::new(false)),
            cart_req: Arc::new(Mutex::new(None)),
            upscale: Arc::new(AtomicU32::new(AUTO)),
            smooth_rgb: Arc::new(AtomicBool::new(false)),
            active: Arc::new(AtomicU32::new(1)),
            on_gpu: Arc::new(AtomicBool::new(true)),
            audio_heard: Arc::new(AtomicU64::new(0)),
            quick_slot: AtomicU8::new(1),
            gamepad: psx::Gamepad::new(),
            worker: None,
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

struct Worker {
    game: PathBuf,
    status: Arc<Mutex<Shared>>,
    frames: Arc<Mutex<wgc::FrameSlot>>,
    gpu: Arc<wgc::GpuState>,
    render: Arc<wgc::RenderShared>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pad: Arc<AtomicU32>,
    turbo: Arc<AtomicBool>,
    state_req: Arc<Mutex<Option<StateReq>>>,
    state_msg: Arc<Mutex<Option<String>>>,
    dump_req: Arc<AtomicBool>,
    reset_req: Arc<AtomicBool>,
    cart_req: Arc<Mutex<Option<Option<u8>>>>,
    /// The game's cartridge choice at launch (`None` = Auto).
    cart_choice: Option<u8>,
    upscale: Arc<AtomicU32>,
    smooth_rgb: Arc<AtomicBool>,
    active: Arc<AtomicU32>,
    on_gpu: Arc<AtomicBool>,
    audio_heard: Arc<AtomicU64>,
}

/// F9: everything needed to look at a frame offline, in
/// `%TEMP%/aes_sat_dumps/<game>_<unix>/` — `core.state` (AruanGEN's
/// `Saturn::load_state` replays it; AES `.stateN` files carry the same
/// blob), `frame.png` (the picture as shown), the core's debug views (VDP1
/// frame buffers, VDP2 layers) and `report.txt` (SH-2s, SCU, SMPC, CD
/// block, VDP1, VDP2, SCSP, SCU DSP).
fn write_dump(emu: &mut Saturn, game: &Path) -> std::io::Result<PathBuf> {
    let stem = game.file_stem().map_or("game".into(), |s| s.to_string_lossy().into_owned());
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let dir = std::env::temp_dir().join("aes_sat_dumps").join(format!("{stem}_{secs}"));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("core.state"), emu.save_state())?;
    let png = |name: &str, px: &[u32], w: usize, h: usize| -> std::io::Result<()> {
        let bytes = psx::encode_png(px, w, h).ok_or_else(|| std::io::Error::other("png encode"))?;
        std::fs::write(dir.join(name), bytes)
    };
    let (px, w, h) = emu.framebuffer();
    png("frame.png", px, w, h)?;
    for (name, w, h, px) in emu.debug_views() {
        png(&format!("{name}.png"), &px, w, h)?;
    }
    let report = format!(
        "game: {}\ntitle: {}\nproduct: {}\nrenderer: {}, internal resolution {}x\n\n{}",
        game.display(),
        emu.title(),
        emu.product(),
        if emu.gpu_active() { "GPU" } else { "software" },
        emu.active_scale(),
        emu.debug_report()
    );
    std::fs::write(dir.join("report.txt"), report)?;
    Ok(dir)
}

/// Savestates use the shared container (`AESSTATE` + PNG preview + the
/// core's state) next to the game as `<game>.state<N>`. The core's state
/// carries the picture on screen, so a load shows it at once.
fn handle_state(emu: &mut Saturn, game: &Path, req: StateReq, saves: &mut psx::StateWriter) -> Option<String> {
    match req {
        StateReq::Save(n) => {
            let (px, w, h) = emu.framebuffer();
            let px = px.to_vec();
            let state = emu.save_state();
            let scale = emu.active_scale() as usize;
            saves.save(game, n, move || {
                let (px, w, h) = saturn::native_picture(&px, w, h, scale);
                (px, w, h, state)
            }).err()
        }
        StateReq::Load(n) => Some(match std::fs::read(psx::state_path(game, n)) {
            Err(_) => super::psx::state_empty(n),
            Ok(bytes) => {
                let backup = emu.save_state();
                match emu.load_state(psx::unpack_state(&bytes).1) {
                    Ok(()) => super::psx::state_loaded(n),
                    Err(e) => {
                        let _ = emu.load_state(&backup);
                        format!("Load state failed: {e}")
                    }
                }
            }
        }),
    }
}

/// Write the backup RAM when it differs from what is on disk.
fn flush_backup(emu: &Saturn, path: Option<&PathBuf>, last: &mut Option<Vec<u8>>) {
    let Some(p) = path else { return };
    let bytes = emu.nvram();
    if last.as_ref() == Some(&bytes) {
        return;
    }
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if psx::write_atomic(p, &bytes).is_ok() {
        *last = Some(bytes);
    }
}

/// Write the backup cartridge when a game changed it.
fn flush_cart(emu: &mut Saturn, path: Option<&PathBuf>) {
    let Some(p) = path else { return };
    if !emu.take_cart_nvram_dirty() {
        return;
    }
    if let Some(bytes) = emu.cart_nvram() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = psx::write_atomic(p, &bytes);
    }
}

/// A picture on its way to the view: the GPU's buffer (shared, not
/// copied: 1408 x 960 at 4x) or a copy of the software one.
enum Pic {
    Direct(Arc<eframe::wgpu::Buffer>),
    Shared(Arc<Vec<u32>>),
    Own(Vec<u32>),
}

impl Pic {
    fn px(&self) -> &[u32] {
        match self {
            Pic::Direct(_) => unreachable!(),
            Pic::Shared(v) => v,
            Pic::Own(v) => v,
        }
    }
}

type PendingPicture = (Pic, usize, usize, Option<std::time::Instant>);
type Mailbox = Arc<(Mutex<(Option<PendingPicture>, Vec<u32>)>, std::sync::Condvar)>;

/// Move the tail of a manual page's wait to the publisher. This lets a
/// costly draw borrow slack from the preceding field without showing that
/// field early. Both threads use the same deadline, with no extra queue.
fn worker_wait(wait: Duration, buffered: bool) -> Duration {
    if buffered { wait.saturating_sub(Duration::from_millis(14)) } else { wait }
}

/// Converts the picture and hands it to the view on its own thread. Latest
/// frame wins; the worker's buffer is recycled.
struct Publisher {
    mailbox: Mailbox,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Publisher {
    fn new(w: &Worker) -> Publisher {
        let mailbox: Mailbox = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (mb, st) = (mailbox.clone(), stop.clone());
        let (frames, render, gpu) = (w.frames.clone(), w.render.clone(), w.gpu.clone());
        let thread = std::thread::Builder::new()
            .name("aes-sat-publish".into())
            .spawn(move || {
                let mut scratch = Vec::new();
                loop {
                    let (px, w, h, deadline) = {
                        let mut g = mb.0.lock().unwrap_or_else(|p| p.into_inner());
                        loop {
                            if let Some(f) = g.0.take() {
                                break f;
                            }
                            if st.load(Ordering::Relaxed) {
                                return;
                            }
                            g = mb.1.wait(g).unwrap_or_else(|p| p.into_inner());
                        }
                    };
                    if let Some(at) = deadline {
                        let remaining = at.saturating_duration_since(std::time::Instant::now());
                        if !remaining.is_zero() {
                            std::thread::sleep(remaining);
                        }
                    }
                    if let Pic::Direct(buffer) = px {
                        frames.lock().unwrap_or_else(|p| p.into_inner()).publish_direct(buffer, w, h);
                        gpu.arrived.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    psx::publish_frame(&frames, &render, &px.px()[..w * h], w, h, &mut scratch, 4.0 / 3.0);
                    gpu.arrived.fetch_add(1, Ordering::Relaxed);
                    if let Pic::Own(v) = px {
                        mb.0.lock().unwrap_or_else(|p| p.into_inner()).1 = v;
                    }
                }
            })
            .ok();
        Publisher { mailbox, stop, thread }
    }

    fn send(&self, emu: &Saturn, deadline: Option<std::time::Instant>) {
        if let Some((px, w, h)) = emu.display_buffer()
            .map(|(buf, w, h)| (Pic::Direct(buf), w, h))
            .or_else(|| emu.framebuffer_shared().map(|(p, w, h)| (Pic::Shared(p), w, h)))
        {
            let mut g = self.mailbox.0.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((Pic::Own(v), _, _, _)) = g.0.replace((px, w, h, deadline)) {
                g.1 = v;
            }
            drop(g);
            self.mailbox.1.notify_one();
            return;
        }
        let (px, w, h) = emu.framebuffer();
        let mut g = self.mailbox.0.lock().unwrap_or_else(|p| p.into_inner());
        let mut buf = match g.0.take() {
            Some((Pic::Own(v), _, _, _)) => v,
            _ => std::mem::take(&mut g.1),
        };
        buf.clear();
        buf.extend_from_slice(px);
        g.0 = Some((Pic::Own(buf), w, h, deadline));
        drop(g);
        self.mailbox.1.notify_one();
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        {
            let _g = self.mailbox.0.lock().unwrap_or_else(|p| p.into_inner());
            self.mailbox.1.notify_one();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Audio / pacing diagnostics (`AES_SAT_AQLOG`): `1` = session.log, any
/// other value = a file to append to. Every 300 frames: the audio queue's
/// low point, underruns, silence padded, samples trimmed, frames skipped,
/// the longest frame's work, the emulated frame rate, scale, renderer and
/// where the core's time went (`Saturn::take_profile`).
struct AqLog {
    to: Option<String>,
    qmin: usize,
    trimmed: usize,
    skipped: u32,
    wmax: Duration,
    since: std::time::Instant,
}

impl AqLog {
    fn new() -> Self {
        AqLog {
            to: std::env::var("AES_SAT_AQLOG").ok(),
            qmin: usize::MAX,
            trimmed: 0,
            skipped: 0,
            wmax: Duration::ZERO,
            since: std::time::Instant::now(),
        }
    }

    fn line(&mut self, emu: &mut Saturn, scale: u32, gpu: bool, load: Option<f64>) {
        let Some(to) = &self.to else { return };
        let msg = format!(
            "sat aq f={} qmin={} underrun={} padded={} trimmed={} skipped={} wmax={:.1}ms emu={:.1}fps scale={scale} load={} {} | {}",
            emu.frame_count(),
            self.qmin,
            psx::AUDIO_UNDERRUNS.swap(0, Ordering::Relaxed),
            psx::AUDIO_PADDED.swap(0, Ordering::Relaxed),
            self.trimmed,
            self.skipped,
            self.wmax.as_secs_f64() * 1000.0,
            300.0 / self.since.elapsed().as_secs_f64(),
            load.map_or("-".into(), |l| format!("{l:.2}")),
            if gpu { "gpu" } else { "software" },
            emu.take_profile().line()
        );
        if to == "1" {
            note(&msg);
        } else if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(to) {
            use std::io::Write;
            let _ = writeln!(f, "{msg}");
        }
        (self.qmin, self.trimmed, self.skipped, self.wmax) = (usize::MAX, 0, 0, Duration::ZERO);
        self.since = std::time::Instant::now();
    }
}

/// The emulation worker — one `run_frame` per paced tick at the video
/// mode's rate (NTSC / PAL), audio ~100 ms ahead of the wall clock like
/// the other cores.
fn run(mut emu: Saturn, w: Worker) {
    let gpu_on = |emu: &mut Saturn| {
        emu.set_renderer_gpu(want_gpu());
        // The GPU draws while this thread sleeps out the frame: the
        // picture is taken after the sleep (`refresh_picture`).
        emu.set_lazy_present(true);
    };
    gpu_on(&mut emu);
    // The cartridge slot: the game's choice or the core's pick; the
    // backup cartridge's contents come from its shared file.
    let mut cart_choice = w.cart_choice;
    let cart_file = cart_save_path();
    let insert_cart = |emu: &mut Saturn, choice: Option<u8>| {
        let c = cartridge_for(choice, emu.product(), emu.peripherals());
        emu.set_cartridge(c);
        if c == Cartridge::Backup
            && let Some(bytes) = cart_file.as_ref().and_then(|p| std::fs::read(p).ok())
        {
            emu.set_cart_nvram(&bytes);
        }
    };
    insert_cart(&mut emu, cart_choice);
    // The console's RTC keeps local time: taken from the host once.
    emu.set_clock_secs(local_clock());
    note(&format!("saturn: {} ({}) booted{}", emu.title(), emu.product(), if emu.pal() { ", PAL" } else { "" }));
    let mut aq = AqLog::new();
    if aq.to.is_some() {
        emu.set_profile(true);
    }
    let mut stream_muted = false;
    let save_file = save_path(&w.game, emu.product());
    let mut saved: Option<Vec<u8>> = None;
    if let Some(bytes) = save_file.as_ref().and_then(|p| std::fs::read(p).ok()) {
        emu.set_nvram(&bytes);
        saved = Some(emu.nvram()).filter(|v| *v == bytes);
    }
    let audio: AudioQueue = Arc::new(Mutex::new(VecDeque::with_capacity(16384)));
    let _stream = psx::start_audio(audio.clone(), saturn::AUDIO_HZ as f64);
    // ~150 ms of stereo pairs.
    let max_q = saturn::AUDIO_HZ as usize * 15 / 100;
    {
        let mut sh = w.status.lock().unwrap_or_else(|p| p.into_inner());
        sh.loaded = true;
        sh.status = xenia::Status::Capturing;
    }
    let publisher = Publisher::new(&w);
    let mut pacer = psx::Pacer::new();
    let mut scale = ScaleCtl::with_gpu_model(AUTO_START, AUTO_DRAW_SHARE, AUTO_TARGET);
    let mut applied = 0u32;
    let mut was_gpu = false;
    #[cfg(test)]
    let started = std::time::Instant::now();
    let mut booting = emu.cartridge() == Cartridge::Ram4M;
    let mut saves = psx::StateWriter::default();
    while !w.stop.load(Ordering::Relaxed) {
        let req = saves.take(&w.state_req, &w.state_msg);
        if let Some(req) = req {
            let msg = handle_state(&mut emu, &w.game, req, &mut saves);
            if matches!(req, StateReq::Load(_)) {
                booting = false;
                audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
                pacer.restart();
                publisher.send(&emu, None);
            }
            if let Some(msg) = msg {
                *w.state_msg.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg);
            }
        }
        if w.dump_req.swap(false, Ordering::Relaxed) {
            let msg = match write_dump(&mut emu, &w.game) {
                Ok(dir) => format!("Debug dump saved to {}", dir.display()),
                Err(e) => format!("Debug dump failed: {e}"),
            };
            *w.state_msg.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg);
        }
        let new_cart = w.cart_req.lock().unwrap_or_else(|p| p.into_inner()).take();
        if w.reset_req.swap(false, Ordering::Relaxed) || emu.bus.reset_request || new_cart.is_some() {
            flush_backup(&emu, save_file.as_ref(), &mut saved);
            flush_cart(&mut emu, cart_file.as_ref());
            if let Some(c) = new_cart {
                cart_choice = c;
            }
            if let Err(e) = emu.reset() {
                note(&format!("saturn: reset failed: {e}"));
            }
            insert_cart(&mut emu, cart_choice);
            gpu_on(&mut emu);
            emu.set_clock_secs(local_clock());
            applied = 0;
            booting = emu.cartridge() == Cartridge::Ram4M;
            audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
            pacer.restart();
        }
        emu.set_texture_smoothing(w.smooth_rgb.load(Ordering::Relaxed));
        let on_gpu = emu.gpu_active();
        if on_gpu != was_gpu {
            note(&format!(
                "saturn: {} renderer{}",
                if on_gpu { "GPU" } else { "software" },
                if on_gpu || emu.gpu_note.is_empty() { String::new() } else { format!(" ({})", emu.gpu_note) }
            ));
            was_gpu = on_gpu;
        }
        w.on_gpu.store(on_gpu, Ordering::Relaxed);
        let k = if on_gpu { scale.pick(w.upscale.load(Ordering::Relaxed), true) } else { 1 };
        if k != applied {
            emu.set_scale(k);
            applied = k;
        }
        w.active.store(emu.active_scale(), Ordering::Relaxed);
        if w.paused.load(Ordering::Relaxed) {
            pacer.restart();
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let keys = w.pad.load(Ordering::Relaxed) as u16;
        emu.set_inputs(Inputs { pads: [keys, 0] });
        let work_start = std::time::Instant::now();
        emu.run_frame();
        let mut samples = emu.take_audio();
        filter_harrier_pause(emu.product(), &emu.bus.wram_h, &mut samples, &mut stream_muted);
        let heard = samples.iter().filter(|&&s| s != 0).count() as u64;
        if heard > 0 {
            w.audio_heard.fetch_add(heard, Ordering::Relaxed);
        }
        let rate = pace_rate(emu.refresh_rate());
        let budget = Duration::from_secs_f64(1.0 / rate);
        let mut show = true;
        let mut lag = Duration::ZERO;
        let mut slept = Duration::ZERO;
        let mut deadline = None;
        if booting {
            emu.refresh_picture();
            booting = emu.frame_count() < 600 && heard == 0 && keys == 0
                && silent_boot_frame(emu.framebuffer().0, heard, keys);
            #[cfg(test)]
            if !booting {
                eprintln!("Saturn boot pacing resumed at frame {} after {:?}", emu.frame_count(), started.elapsed());
            }
        }
        let turbo = booting || w.turbo.load(Ordering::Relaxed);
        if turbo {
            audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
            pacer.restart();
        } else {
            {
                let mut q = audio.lock().unwrap_or_else(|p| p.into_inner());
                pacer.prime_audio(&mut q, saturn::AUDIO_HZ);
                if aq.to.is_some() {
                    aq.qmin = aq.qmin.min(q.len());
                }
                for s in samples.chunks_exact(2) {
                    q.push_back((s[0], s[1]));
                }
                while q.len() > max_q {
                    q.pop_front();
                    aq.trimmed += 1;
                }
            }
            let pace = pacer.next(rate);
            let buffered = emu.buffered_presentation();
            if buffered {
                deadline = Some(std::time::Instant::now() + pace.wait);
            }
            let wait = worker_wait(pace.wait, buffered);
            if !wait.is_zero() {
                let t = std::time::Instant::now();
                std::thread::sleep(wait);
                slept = t.elapsed();
            }
            // A late field can leave a short wait before a perfectly on-time
            // page change. The publisher still has time to show that page.
            show = pace.show || (buffered && !pace.wait.is_zero());
            lag = pace.lag;
        }
        if show {
            emu.refresh_picture();
            publisher.send(&emu, deadline);
        }
        let work = work_start.elapsed().saturating_sub(slept);
        if !turbo && on_gpu {
            scale.frame_paced(work, budget, catching_up(show, lag, budget), lag);
        }
        if aq.to.is_some() {
            aq.wmax = aq.wmax.max(work);
            aq.skipped += !show as u32;
            if emu.frame_count() % 300 == 0 {
                aq.line(&mut emu, applied, on_gpu, scale.load());
            }
        }
        // The backup RAM goes to disk every ~5 s when a game wrote it.
        if emu.frame_count() % 300 == 0 && emu.take_nvram_dirty() {
            flush_backup(&emu, save_file.as_ref(), &mut saved);
        }
        if emu.frame_count() % 300 == 0 {
            flush_cart(&mut emu, cart_file.as_ref());
        }
    }
    if emu.take_nvram_dirty() || saved.is_some() {
        flush_backup(&emu, save_file.as_ref(), &mut saved);
    }
    flush_cart(&mut emu, cart_file.as_ref());
    w.status.lock().unwrap_or_else(|p| p.into_inner()).status = xenia::Status::Exited;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_page_headroom_is_bounded_and_never_delays_late_frames() {
        let ms = Duration::from_millis;
        assert_eq!(worker_wait(ms(18), true), ms(4));
        assert_eq!(worker_wait(ms(3), true), Duration::ZERO);
        assert_eq!(worker_wait(Duration::ZERO, true), Duration::ZERO);
        assert_eq!(worker_wait(ms(12), false), ms(12));
    }

    #[test]
    fn harrier_pause_fades_stale_stereo_and_resumes() {
        let mut ram = vec![0; 0x6400];
        let mut muted = false;
        let mut pcm = [1000; 1470];
        ram[0x633c..0x6340].fill(0xff);
        filter_harrier_pause("other", &ram, &mut pcm, &mut muted);
        assert_eq!(pcm, [1000; 1470]);
        filter_harrier_pause("GS-9108", &ram, &mut pcm, &mut muted);
        assert_eq!(pcm[0], pcm[1]);
        assert!(pcm[0] > pcm[200] && pcm[200] > 0);
        assert_eq!(pcm[1469], 0);
        pcm.fill(-1000);
        filter_harrier_pause("GS-9108", &ram, &mut pcm, &mut muted);
        assert_eq!(pcm, [0; 1470]);
        ram[0x633c..0x6340].fill(0);
        pcm.fill(-1000);
        filter_harrier_pause("GS-9108", &ram, &mut pcm, &mut muted);
        assert_eq!((pcm[0], pcm[1469]), (0, -1000));
    }

    /// Face buttons by position like the Mega Drive's six: Square / Cross
    /// / Circle = A / B / C, L1 / Triangle / R1 = X / Y / Z, L2 / R2 = the
    /// shoulders; Select has no Saturn button.
    #[test]
    fn pad_maps_to_saturn_buttons_by_position() {
        assert_eq!(pad_from(b::SQUARE | b::CROSS | b::CIRCLE), button::A | button::B | button::C);
        assert_eq!(pad_from(b::L1 | b::TRIANGLE | b::R1), button::X | button::Y | button::Z);
        assert_eq!(pad_from(b::L2 | b::R2 | b::START), button::L | button::R | button::START);
        assert_eq!(pad_from(b::UP | b::LEFT), button::UP | button::LEFT);
        assert_eq!(pad_from(b::SELECT), 0);
    }

    /// What the core can't open is refused by name before a worker starts
    /// (RetroArch takes it then).
    #[test]
    fn check_file_refuses_what_the_core_cant_open() {
        let dir = std::env::temp_dir().join(format!("aes-sat-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["game.rar", "game.chd", "game.xyz"] {
            let p = dir.join(name);
            std::fs::write(&p, b"x").unwrap();
            assert!(check_file(&p).is_err(), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Saves, the boot ROM folder and the GPU cache are temp folders under
    /// tests: they never touch the user's data.
    #[test]
    fn saves_go_to_a_temp_folder_under_tests() {
        for p in [save_root().unwrap(), bios_dir().unwrap(), gpu_cache_dir()] {
            assert!(p.starts_with(std::env::temp_dir()), "{}", p.display());
            if let Some(data) = crate::settings::data_root() {
                assert!(!p.starts_with(&data), "{}", p.display());
            }
        }
        let p = save_path(Path::new("F:/x/Sega Rally.cue"), "MK-81207").unwrap();
        assert_eq!(p.file_name().unwrap(), "MK-81207.bkr");
        let p = save_path(Path::new("F:/x/Homebrew.iso"), "  ").unwrap();
        assert_eq!(p.file_name().unwrap(), "Homebrew.bkr");
    }

    /// The real-BIOS choice appears only with a 512 KiB boot ROM present
    /// (known names, any case); chosen and valid, a launch uses it; chosen
    /// but missing or of the wrong size, the built-in start-up runs with a
    /// note; not chosen, nothing is read. Synthetic files only.
    #[test]
    fn saturn_bios_selector_offers_and_falls_back() {
        let root = std::env::temp_dir().join(format!("aes_sat_bios_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(bios_dir().unwrap().starts_with(std::env::temp_dir()));
        assert!(!crate::settings::Emulation::default().saturn_real_bios, "built-in by default");
        let none = root.join("none");
        assert!(!bios_present(&none));
        assert_eq!(bios_choices(false), vec![(BIOS_BUILTIN_LABEL, false)]);
        assert_eq!(bios_label(true, false), BIOS_BUILTIN_LABEL);
        let (b, n) = resolve_bios(true, Some(&none));
        assert!(b.is_none() && n.is_some());
        let (b, n) = resolve_bios(false, Some(&none));
        assert!(b.is_none() && n.is_none());
        // Wrong size: not offered.
        let bad = root.join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("SEGA_101.BIN"), vec![0u8; 1000]).unwrap();
        assert!(!bios_present(&bad));
        // A synthetic 512 KiB file under a known name, upper case.
        let good = root.join("good");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(good.join("SATURN_BIOS.BIN"), vec![0x5Au8; 0x80000]).unwrap();
        assert!(bios_present(&good));
        assert_eq!(bios_choices(true), vec![(BIOS_BUILTIN_LABEL, false), (BIOS_REAL_LABEL, true)]);
        assert_eq!(bios_label(true, true), BIOS_REAL_LABEL);
        assert_eq!(bios_label(false, true), BIOS_BUILTIN_LABEL);
        let (b, n) = resolve_bios(true, Some(&good));
        assert!(n.is_none());
        assert_eq!(b.unwrap().rom.len(), 0x80000);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The cartridge choice: Auto follows the core's pick (4M RAM for the
    /// games that need it), a game's own choice wins; the backup
    /// cartridge file is in the temp saves folder under tests.
    #[test]
    fn cartridge_choice_follows_the_game_then_the_core() {
        assert_eq!(cartridge_for(None, "T-1226G", ""), Cartridge::Ram4M, "X-Men vs. Street Fighter");
        assert_eq!(cartridge_for(None, "T-1238G", ""), Cartridge::Ram4M, "Marvel Super Heroes vs. SF");
        assert_eq!(cartridge_for(Some(CART_NONE), "T-1226G", ""), Cartridge::None);
        assert_eq!(cartridge_for(Some(CART_RAM1M), "MK-81207", ""), Cartridge::Ram1M);
        assert_eq!(cartridge_for(Some(CART_BACKUP), "MK-81207", ""), Cartridge::Backup);
        assert_eq!(cartridge_choices().len(), 5);
        assert!(cart_save_path().unwrap().starts_with(std::env::temp_dir()));
    }

    #[test]
    fn local_clock_is_seconds_since_1980() {
        // 2026 is about 46 years after 1980.
        let years = local_clock() / 31_557_600;
        assert!((45..=60).contains(&years), "{years}");
    }

    #[test]
    fn silent_cartridge_boot_ends_at_first_picture_sound_or_input() {
        let black = [0xff00_0000, 0];
        assert!(silent_boot_frame(&black, 0, 0));
        assert!(!silent_boot_frame(&[0, 0xff00_0100], 0, 0));
        assert!(!silent_boot_frame(&black, 1, 0));
        assert!(!silent_boot_frame(&black, 0, 1));
    }

    #[test]
    fn gpu_auto_climbs_with_cpu_work_and_backs_off_on_lag() {
        let mut ctl = ScaleCtl::with_gpu_model(AUTO_START, AUTO_DRAW_SHARE, AUTO_TARGET);
        let budget = Duration::from_micros(16667);
        for i in 0..900 {
            ctl.pick(AUTO, true);
            let work = Duration::from_micros(if i % 45 == 0 { 16100 } else { 13200 });
            ctl.frame_paced(work, budget, false, Duration::ZERO);
        }
        assert_eq!(ctl.pick(AUTO, true), 4);
        for i in 1..100 {
            ctl.frame_paced(Duration::from_millis(22), budget, true, budget * i);
        }
        assert!(ctl.pick(AUTO, true) < 4);
    }

    fn real_game() -> Option<PathBuf> {
        let src = std::env::var_os("AES_SAT_GAME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("F:/Gaming/Games/Consoles/Sega/Saturn/Sega Rally/Sega Rally.cue"));
        if !src.exists() {
            eprintln!("skipped: {} not found", src.display());
            return None;
        }
        // Copy the image's folder so the state slots land in a temp dir
        // (the games' folder is read-only).
        let dir = std::env::temp_dir().join(format!("aes_sat_real_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let from = src.parent().unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            if e.path().is_file() {
                std::fs::copy(e.path(), dir.join(e.file_name())).unwrap();
            }
        }
        Some(dir.join(src.file_name().unwrap()))
    }

    /// A real disc through the whole session: frames published at 4:3,
    /// sound heard, a savestate round trip through the shared container.
    /// `AES_SAT_GAME` = a cue / iso / ccd (copied with its folder to a temp
    /// dir), default Sega Rally.
    #[test]
    #[ignore]
    fn session_runs_a_real_game_and_its_states() {
        let Some(game) = real_game() else { return };
        let s = Session::start(&game).unwrap();
        s.set_upscale(2);
        let t = std::time::Instant::now();
        while (s.frames().lock().unwrap().seq < 900 || s.audio_heard() == 0) && t.elapsed() < Duration::from_secs(120) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(s.loaded() && s.load_error().is_none());
        {
            let f = s.frames().lock().unwrap();
            assert!(f.seq >= 900, "frames are published ({})", f.seq);
            assert_eq!(f.aspect, 4.0 / 3.0);
        }
        assert!(s.audio_heard() > 0, "sound");
        eprintln!("renderer: {} at {}x", if s.gpu_active() { "GPU" } else { "software" }, s.active_upscale());
        // The published frame is the upscaled picture, not the native one
        // stretched: at 2x it is twice the console's size (320 / 352 wide,
        // 224 / 240 / 256 high) in both directions.
        if s.gpu_active() && s.active_upscale() == 2 {
            std::thread::sleep(Duration::from_millis(300));
            let f = s.frames().lock().unwrap();
            eprintln!("published {}x{}", f.w, f.h);
            assert!(f.w >= 640 && f.h >= 448, "published {}x{} at 2x", f.w, f.h);
        }
        s.request_state(StateReq::Save(1));
        let t = std::time::Instant::now();
        let mut msg = None;
        while msg.is_none() && t.elapsed() < Duration::from_secs(20) {
            msg = s.take_state_msg();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(msg.as_deref(), Some("State saved to slot 1"));
        s.request_state(StateReq::Load(1));
        let t = std::time::Instant::now();
        let mut msg = None;
        while msg.is_none() && t.elapsed() < Duration::from_secs(20) {
            msg = s.take_state_msg();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(msg.as_deref(), Some("State loaded from slot 1"));
        drop(s);
        let _ = std::fs::remove_dir_all(game.parent().unwrap());
    }

    /// The real worker paced like the app (`AES_SAT_SECS`, default 30):
    /// per second the scale, renderer and frames shown, plus the
    /// `AES_SAT_AQLOG` lines; asserts the game runs at full speed.
    /// AES_SAT_REPLAY loads the copied first slot at launch.
    #[test]
    #[ignore]
    fn auto_scale_and_pacing_on_a_real_game() {
        let Some(game) = real_game() else { return };
        let secs: u64 = std::env::var("AES_SAT_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(30);
        let s = Session::start(&game).unwrap();
        s.set_upscale(AUTO);
        s.set_texture_smoothing(std::env::var_os("AES_SAT_SMOOTH").is_some());
        // Optionally replay a slot on the temporary copy of the game.
        let replay = std::env::var_os("AES_SAT_REPLAY").is_some();
        if replay {
            let slot = std::env::var("AES_SAT_SLOT").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
            assert!(psx::state_path(&game, slot).exists());
            s.request_state(StateReq::Load(slot));
        }
        let mut last = 0;
        let mut shown = Vec::new();
        // Exercise movement or sustained fire on a copied replay.
        if let Ok(key) = std::env::var("AES_SAT_HOLD") {
            s.set_pad(match key.as_str() {
                "LEFT" => button::LEFT,
                "A" => button::A,
                "B" => button::B,
                "C" => button::C,
                _ => panic!("expected LEFT, A, B or C"),
            });
        }
        for i in 0..secs {
            std::thread::sleep(Duration::from_secs(1));
            let seq = s.frames().lock().unwrap().seq;
            if replay && let Some(msg) = s.take_state_msg() {
                eprintln!("{msg}");
                assert!(msg.contains("loaded"), "{msg}");
            }
            eprintln!(
                "{:3} s: {} frames shown, {} at {}x",
                i + 1,
                seq - last,
                if s.gpu_active() { "GPU" } else { "software" },
                s.active_upscale()
            );
            shown.push(seq - last);
            last = seq;
        }
        let tail: u64 = shown.iter().skip(5).sum();
        let n = shown.len().saturating_sub(5).max(1) as u64;
        assert!(tail / n >= 45, "frames shown per second: {}", tail / n);
        drop(s);
        let _ = std::fs::remove_dir_all(game.parent().unwrap());
    }
}
