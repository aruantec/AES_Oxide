//! Embedded AruanGEN Dreamcast core — Dreamcast games run in-process, the
//! DC section's built-in handler. Same session surface as the other
//! embedded cores: frames land in a CPU-side `wgc::FrameSlot` (handed
//! over by a publisher thread — an upscaled picture is ~5 Mpx), audio in
//! the shared cpal queue, input arrives from the shared keyboard /
//! gamepad map and is turned into a Dreamcast controller here.
//!
//! The core reads GDI sets (the launch path is the `.gdi` sheet) and
//! DiscJuggler `.cdi` images and needs no BIOS; the console's own BIOS
//! is an optional choice (`resolve_bios`, `Session::start_with`). Anything else the section
//! lists (`.chd`, `.cue`, `.iso`) is refused before the worker starts,
//! and a disc the core can't boot ends the session with `load_error`:
//! with no pinned DC default, both relaunch the game through Flycast.
//!
//! Drawing happens on the host GPU (AruanGEN's `dc::pvr::gpu`) unless
//! `AES_DC_RENDERER=software` or no usable adapter; internal resolution
//! 1-4x or Auto, as for the 3DS.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use aruangen::dc::{self, Dreamcast, Inputs, Pad, button};
use aruanpsx::buttons as b;

use crate::emulation::n3ds::{AUTO, MAX_UPSCALE, ScaleCtl, catching_up};
use crate::emulation::psx::{self, AudioQueue, StateReq};
use crate::emulation::{wgc, xenia};

/// Auto's model of this core on the GPU (`AutoScale::with_cost`): the
/// machine's own time hardly grows with the scale — the GPU draws while
/// the worker sleeps out the frame (lazy presentation), what is left is
/// taking the finished picture (Soul Calibur's fights: 6.5-7 ms a frame
/// at 1x and at 4x) — so Auto starts at 2x and may climb while the next
/// scale's predicted load stays under 75%.
const AUTO_START: u32 = 2;
const AUTO_DRAW_SHARE: f64 = 0.05;
const AUTO_TARGET: f64 = 0.75;

/// What the pacer runs at while the video registers hold no sane rate
/// yet (the first lines after the start-up).
const NTSC_HZ: f64 = 59.94;

/// Disc images and arcade cartridge sets.
const OURS: &[&str] = &["gdi", "cdi", "zip"];

/// Refuse what the core can't open by its name alone — `.chd`, `.cue`,
/// `.iso` go to Flycast without a worker ever starting.
pub fn check_file(game: &Path) -> Result<(), String> {
    let ext = game
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !OURS.contains(&ext.as_str()) {
        return Err(if ext.is_empty() {
            "Choose a .gdi or .cdi disc or an arcade .zip".to_string()
        } else {
            format!("AruanGEN can't run .{ext} files (use .gdi, .cdi or arcade .zip)")
        });
    }
    Ok(())
}

/// Open the disc and run the built-in start-up.
#[cfg(test)]
pub fn load(game: &Path) -> Result<Dreamcast, String> {
    load_with(game, None)
}

fn cartridge(game: &Path) -> bool {
    game.extension().is_some_and(|s| s.eq_ignore_ascii_case("zip"))
}

fn open_cart(game: &Path) -> Result<dc::arcade::Cart, String> {
    use std::io::Read;
    let file = std::fs::File::open(game).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let names: Vec<_> = zip.file_names().flatten().map(|name| name.into_owned()).collect();
    dc::arcade::Cart::open(&names, |i| {
        let f = zip.by_name(&names[i]).map_err(|e| e.to_string())?;
        let size = f.size();
        if size > 16 << 20 {
            return Err(format!("Oversized cartridge chip {}", names[i]));
        }
        let mut bytes = Vec::with_capacity(size as usize);
        f.take(size + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() as u64 != size {
            return Err(format!("Incorrect size for {}", names[i]));
        }
        Ok(bytes)
    })
}

/// Open the disc and start it through the real BIOS when one is given,
/// else through the built-in start-up.
pub fn load_with(game: &Path, bios: Option<dc::bios::Bios>) -> Result<Dreamcast, String> {
    check_file(game)?;
    if cartridge(game) {
        return Dreamcast::from_cart(open_cart(game)?);
    }
    match bios {
        Some(b) => Dreamcast::load_with_bios(game, b),
        None => Dreamcast::load(game),
    }
    .map_err(|e| format!("AruanGEN can't run this disc: {e}"))
}

/// Where the optional Dreamcast BIOS goes: `<data>/Emulators/DC/AruanGEN/bios`
/// (`dc_boot.bin` 2 MiB + `dc_flash.bin` 128 KiB, names in any case). A
/// temp folder under tests: they must never read the user's dumps.
pub fn bios_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("aes-dc-test-bios-{}", std::process::id())));
    }
    Some(
        crate::settings::data_root()?
            .join("Emulators")
            .join("DC")
            .join("AruanGEN")
            .join("bios"),
    )
}

/// Both files are in `dir` with the right sizes — what offers the
/// "Real BIOS" choice.
pub fn bios_present(dir: &Path) -> bool {
    dc::bios::Bios::present(dir)
}

pub const BIOS_BUILTIN_LABEL: &str = "Built-in (no BIOS)";
pub const BIOS_REAL_LABEL: &str = "Real BIOS (from bios folder)";

/// The selector's entries: `(label, uses the real BIOS)`; the real one
/// only while both files are present.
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

/// The system-language choices (`settings::Emulation::dc_language`):
/// (setting value, label). 0 = Default.
pub fn language_choices() -> [(u8, &'static str); 7] {
    [
        (0, "Default"),
        (1, "Japanese"),
        (2, "English"),
        (3, "German"),
        (4, "French"),
        (5, "Spanish"),
        (6, "Italian"),
    ]
}

/// The language a launch hands the core (`dc::hle::LANG_*`), None = leave
/// the flash as it is: the BIOS's own setting with the real BIOS. Default
/// with the built-in start-up = English (the core's own default).
pub fn language_for(setting: u8, real_bios: bool) -> Option<u8> {
    match setting {
        1..=6 => Some(setting - 1),
        _ if real_bios => None,
        _ => Some(dc::hle::LANG_ENGLISH),
    }
}

/// Seconds since 1950-01-01 00:00 of a local date and time (the console
/// keeps local time).
fn secs_1950(t: chrono::NaiveDateTime) -> i64 {
    let epoch = chrono::NaiveDate::from_ymd_opt(1950, 1, 1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .expect("1950-01-01");
    (t - epoch).num_seconds()
}

/// The host's local time on the console's clock.
pub fn local_clock() -> i64 {
    secs_1950(chrono::Local::now().naive_local())
}

/// Where the offset between the console's clock and the host's local time
/// is kept once the program (the BIOS's date screen) set the clock:
/// beside the flash copy.
pub fn clock_offset_path() -> Option<PathBuf> {
    Some(save_root()?.join("dc_clock_offset.txt"))
}

/// The console's clock at power-on: local time plus the user's saved
/// offset, if any.
pub fn power_on_clock(offset_file: Option<&Path>) -> u32 {
    let off = offset_file
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.trim().parse::<i64>().ok())
        .unwrap_or(0);
    (local_clock() + off).clamp(0, u32::MAX as i64) as u32
}

/// Keep the offset of a clock the program just set.
fn save_clock_offset(emu: &Dreamcast, path: Option<&PathBuf>) {
    let Some(p) = path else {
        return;
    };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let off = emu.clock() as i64 - local_clock();
    let _ = psx::write_atomic(p, off.to_string().as_bytes());
}

/// The user's own copy of the flash, which the real BIOS writes (date,
/// language, sound settings): `<saves>/dc_flash.bin`. The dump in the
/// bios folder is only read, to start that copy.
pub fn flash_copy_path() -> Option<PathBuf> {
    Some(save_root()?.join("dc_flash.bin"))
}

/// The flash of the built-in start-up (no BIOS): what games store in the
/// console's settings memory carries over to the next session.
pub fn builtin_flash_path() -> Option<PathBuf> {
    Some(save_root()?.join("dc_flash_builtin.bin"))
}

/// The other discs of a multi-disc game next to `game` (a `.gdi` inside
/// its folder, or a `.cdi`): the images whose folder / file name differs
/// only in the number after "disc" — `(disc number, launch path)`, by
/// number, `game`'s own disc included. Empty when it has no siblings.
pub fn disc_set(game: &Path) -> Vec<(u32, PathBuf)> {
    // A GDI set is its folder; a .cdi is the file itself.
    let is_gdi = game.extension().is_some_and(|e| e.eq_ignore_ascii_case("gdi"));
    let item = if is_gdi { game.parent() } else { Some(game) };
    let Some(item) = item else {
        return Vec::new();
    };
    let (Some(dir), Some(name)) = (item.parent(), item.file_name()) else {
        return Vec::new();
    };
    let Some((key, _)) = disc_key(&name.to_string_lossy()) else {
        return Vec::new();
    };
    let mut set: Vec<(u32, PathBuf)> = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let Some((k, num)) = disc_key(&n) else {
            continue;
        };
        if k != key {
            continue;
        }
        let p = e.path();
        let launch = if p.is_dir() {
            std::fs::read_dir(&p)
                .into_iter()
                .flatten()
                .flatten()
                .map(|f| f.path())
                .find(|f| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("gdi")))
        } else {
            check_file(&p).is_ok().then_some(p)
        };
        if let Some(l) = launch {
            set.push((num, l));
        }
    }
    set.sort();
    set.dedup_by_key(|d| d.0);
    if set.len() < 2 { Vec::new() } else { set }
}

/// A name with its disc number taken out ("... (Disc 2)", "..._(disc_1_of_4)"):
/// `(the name with the number replaced, the number)`.
fn disc_key(name: &str) -> Option<(String, u32)> {
    let low = name.to_lowercase();
    let at = low.find("disc")?;
    let rest = &low[at + 4..];
    let skip = rest.len() - rest.trim_start_matches([' ', '_', '-']).len();
    let digits: String = rest[skip..].chars().take_while(char::is_ascii_digit).collect();
    let num: u32 = digits.parse().ok()?;
    let end = at + 4 + skip + digits.len();
    Some((format!("{}#{}", &low[..at + 4], &low[end..]), num))
}

/// The BIOS a launch uses. Chosen but missing or invalid: the built-in
/// start-up runs and the second value is a short note for the user. The
/// flash comes from the user's saved copy when there is one.
pub fn resolve_bios(
    want_real: bool,
    dir: Option<&Path>,
    flash_copy: Option<&Path>,
) -> (Option<dc::bios::Bios>, Option<String>) {
    if !want_real {
        return (None, None);
    }
    let saved = flash_copy
        .and_then(|p| std::fs::read(p).ok())
        .filter(|f| f.len() == dc::bios::FLASH_SIZE);
    match dir.map(|d| dc::bios::Bios::from_dir(d, saved)) {
        Some(Ok(b)) => (Some(b), None),
        _ => (
            None,
            Some("Dreamcast BIOS missing or invalid — using the built-in start-up".into()),
        ),
    }
}

/// Write the BIOS's flash to the user's copy when it changed.
fn flush_flash(emu: &Dreamcast, path: Option<&PathBuf>) {
    let Some(p) = path else {
        return;
    };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = psx::write_atomic(p, emu.flash());
}

/// `<data>/Emulators/DC/AruanGEN/saves` — the Visual Memory images. Tests
/// use a temp folder: they must never write into the user's saves.
pub fn save_root() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(
            std::env::temp_dir().join(format!("aes-dc-test-saves-{}", std::process::id())),
        );
    }
    Some(
        crate::settings::data_root()?
            .join("Emulators")
            .join("DC")
            .join("AruanGEN")
            .join("saves"),
    )
}

/// `<data>/Emulators/DC/AruanGEN/gpu_cache` — the driver's compiled
/// kernels, kept between runs. Tests use a temp folder.
pub fn gpu_cache_dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("aes-dc-test-gpu-cache-{}", std::process::id()));
    }
    crate::settings::data_root()
        .map(|p| {
            p.join("Emulators")
                .join("DC")
                .join("AruanGEN")
                .join("gpu_cache")
        })
        .unwrap_or_else(|| std::env::temp_dir().join("aes-dc-gpu-cache"))
}

/// A product number as a file name part (letters, digits, `-`).
fn clean_product(p: &str) -> String {
    p.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect()
}

/// The VMU file of a game: `<saves>/<product>.vmu`, keyed by the disc's
/// product number from IP.BIN — the same on every disc of a set, so a
/// multi-disc game keeps one memory card (as on the console) and a GDI
/// set's many files need no hashing. A disc without one uses
/// `<stem>-<crc32 of the launch file>.vmu`.
pub fn save_path(game: &Path, product: &str) -> Option<PathBuf> {
    let root = save_root()?;
    let id = clean_product(product);
    if !id.is_empty() {
        return Some(root.join(format!("{id}.vmu")));
    }
    let stem = game
        .file_stem()
        .map_or("game".into(), |s| s.to_string_lossy().into_owned());
    // A .cdi is one big file: hash its first MiB only.
    let mut head = Vec::new();
    {
        use std::io::Read;
        let f = std::fs::File::open(game).ok()?;
        let _ = f.take(1 << 20).read_to_end(&mut head);
    }
    Some(root.join(format!("{stem}-{:08x}.vmu", crc32fast::hash(&head))))
}

/// The shared keyboard / gamepad map → a Dreamcast controller, by
/// position: Cross / Circle / Square / Triangle = A / B / X / Y (Z / X /
/// A / S on the keyboard), L1 or L2 / R1 or R2 = the left / right trigger
/// fully pressed (Q / W), Start = Start (Enter). `keys` = the keyboard's
/// bits: its arrows steer the d-pad AND the analog stick (most games read
/// only one of them). `digital` = the gamepad's buttons (its d-pad stays
/// the d-pad), `stick` = its left stick (-1..1, up positive).
pub fn pad_from(keys: u16, digital: u16, stick: [f32; 2]) -> Pad {
    let bits = keys | digital;
    let mut buttons = 0u16;
    for (m, v) in [
        (b::UP, button::UP),
        (b::DOWN, button::DOWN),
        (b::LEFT, button::LEFT),
        (b::RIGHT, button::RIGHT),
        (b::CROSS, button::A),
        (b::CIRCLE, button::B),
        (b::SQUARE, button::X),
        (b::TRIANGLE, button::Y),
        (b::START, button::START),
    ] {
        if bits & m != 0 {
            buttons |= v;
        }
    }
    let full = |on: bool| if on { 255 } else { 0 };
    // The stick: 0 = left / up, 128 = centre, 255 = right / down.
    let axis = |v: f32| (128.0 + v.clamp(-1.0, 1.0) * 127.0).round() as u8;
    let (mut x, mut y) = (axis(stick[0]), axis(-stick[1]));
    if keys & b::LEFT != 0 {
        x = 1;
    } else if keys & b::RIGHT != 0 {
        x = 255;
    }
    if keys & b::UP != 0 {
        y = 1;
    } else if keys & b::DOWN != 0 {
        y = 255;
    }
    Pad {
        buttons,
        lt: full(bits & (b::L1 | b::L2) != 0),
        rt: full(bits & (b::R1 | b::R2) != 0),
        x,
        y,
    }
}

fn arcade_pad(bits: u16) -> Pad {
    let mut pad = pad_from(0, bits, [0.0; 2]);
    // Both cartridge boards read the coin switch on the left trigger line.
    pad.lt = if bits & b::SELECT != 0 { 255 } else { 0 };
    pad
}

/// A pad in one word for the worker: buttons, triggers, stick.
fn pack_pad(p: Pad) -> u64 {
    p.buttons as u64
        | (p.lt as u64) << 16
        | (p.rt as u64) << 24
        | (p.x as u64) << 32
        | (p.y as u64) << 40
}

fn unpack_pad(v: u64) -> Pad {
    Pad {
        buttons: v as u16,
        lt: (v >> 16) as u8,
        rt: (v >> 24) as u8,
        x: (v >> 32) as u8,
        y: (v >> 40) as u8,
    }
}

/// The savestate preview at the native size: a picture drawn at `k` x
/// the console's resolution (wider than any native mode, 720) is
/// box-averaged back down; a native one (movies, 2D screens the GPU did
/// not draw) is kept.
fn native_preview(px: &[u32], w: usize, h: usize, k: usize) -> (Vec<u32>, usize, usize) {
    let k = k.max(1);
    if k == 1 || w <= 720 || w % k != 0 || h % k != 0 {
        return (px.to_vec(), w, h);
    }
    let (ow, oh) = (w / k, h / k);
    let mut out = vec![0u32; ow * oh];
    let n = (k * k) as u32;
    for y in 0..oh {
        for x in 0..ow {
            let (mut r, mut g, mut bl) = (0u32, 0u32, 0u32);
            for dy in 0..k {
                for dx in 0..k {
                    let p = px[(y * k + dy) * w + x * k + dx];
                    r += p >> 16 & 0xFF;
                    g += p >> 8 & 0xFF;
                    bl += p & 0xFF;
                }
            }
            out[y * ow + x] = (r / n) << 16 | (g / n) << 8 | bl / n;
        }
    }
    (out, ow, oh)
}

/// The refresh rate to pace at: the video registers' rate once they hold
/// a sane one.
fn pace_rate(r: f64) -> f64 {
    if r.is_finite() && (45.0..=75.0).contains(&r) {
        r
    } else {
        NTSC_HZ
    }
}

struct Shared {
    status: xenia::Status,
    loaded: bool,
}

/// A running embedded Dreamcast.
pub struct Session {
    pub game: PathBuf,
    status: Arc<Mutex<Shared>>,
    frames: Arc<Mutex<wgc::FrameSlot>>,
    gpu: Arc<wgc::GpuState>,
    render: Arc<wgc::RenderShared>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pad: Arc<AtomicU64>,
    turbo: Arc<AtomicBool>,
    state_req: Arc<Mutex<Option<StateReq>>>,
    state_msg: Arc<Mutex<Option<String>>>,
    /// F9: write a debug dump between frames (`write_dump`).
    dump_req: Arc<AtomicBool>,
    /// Console reset (the program starts over from the disc).
    reset_req: Arc<AtomicBool>,
    /// A disc to put in the drive (multi-disc games).
    disc_req: Arc<Mutex<Option<PathBuf>>>,
    /// Internal resolution setting (`AUTO` or 1..=`MAX_UPSCALE`), and the
    /// scale the worker draws at right now.
    upscale: Arc<AtomicU32>,
    active: Arc<AtomicU32>,
    /// Renders run on the host GPU (else the software renderer).
    on_gpu: Arc<AtomicBool>,
    /// Non-silent audio samples produced (tests).
    #[cfg(test)]
    audio_heard: Arc<AtomicU64>,
    quick_slot: AtomicU8,
    pub gamepad: psx::Gamepad,
    panel: super::arcade_controls::Panel,
    worker: Option<JoinHandle<()>>,
}

/// The core draws on the host GPU unless `AES_DC_RENDERER=software`.
fn want_gpu() -> bool {
    !dc::pvr::gpu::forced_software()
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
    /// Start the worker, which opens the disc itself: the session (and
    /// the game viewport) exists at once. A file type the core never
    /// opens is refused here.
    #[cfg(test)]
    pub fn start(game: &Path) -> Result<Self, String> {
        Self::start_with(game, false)
    }

    /// `real_bios` asks for the console's BIOS from `bios_dir()`; missing
    /// or invalid files mean the built-in start-up plus a note (shown
    /// through `take_state_msg`).
    #[cfg(test)]
    pub fn start_with(game: &Path, real_bios: bool) -> Result<Self, String> {
        Self::start_lang(game, real_bios, 0)
    }

    /// `language` = `settings::Emulation::dc_language`.
    pub fn start_lang(game: &Path, real_bios: bool, language: u8) -> Result<Self, String> {
        check_file(game)?;
        let copy = flash_copy_path();
        let (bios, bios_note) = resolve_bios(real_bios && !cartridge(game), bios_dir().as_deref(), copy.as_deref());
        if let Some(n) = &bios_note {
            note(n);
        }
        let status = Arc::new(Mutex::new(Shared {
            status: xenia::Status::Resolving,
            loaded: false,
        }));
        let frames = Arc::new(Mutex::new(wgc::FrameSlot::default()));
        let gpu = Arc::new(wgc::GpuState::default());
        let render = Arc::new(wgc::RenderShared::default());
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let pad = Arc::new(AtomicU64::new(pack_pad(Pad::default())));
        let turbo = Arc::new(AtomicBool::new(false));
        let state_req: Arc<Mutex<Option<StateReq>>> = Arc::new(Mutex::new(None));
        let state_msg: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(bios_note));
        let dump_req = Arc::new(AtomicBool::new(false));
        let reset_req = Arc::new(AtomicBool::new(false));
        let disc_req: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
        let upscale = Arc::new(AtomicU32::new(AUTO));
        let active = Arc::new(AtomicU32::new(1));
        let on_gpu = Arc::new(AtomicBool::new(false));
        let audio_heard = Arc::new(AtomicU64::new(0));
        // The GPU device and kernels get ready while the disc boots, not
        // on the first render.
        if want_gpu() {
            // Before the device opens (once per process).
            dc::pvr::gpu::set_gpu_cache_dir(Some(gpu_cache_dir()));
            let _ = std::thread::Builder::new()
                .name("aes-dc-gpu".into())
                .spawn(|| {
                    if let Err(e) = dc::pvr::gpu::warm_up() {
                        note(&format!("dc: no GPU renderer: {e}"));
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
            disc_req: disc_req.clone(),
            upscale: upscale.clone(),
            active: active.clone(),
            on_gpu: on_gpu.clone(),
            audio_heard: audio_heard.clone(),
            language: language_for(language, bios.is_some()),
            flash_copy: if bios.is_some() { copy } else { builtin_flash_path() },
            builtin: bios.is_none(),
        };
        let worker = std::thread::Builder::new()
            .name("aes-dc".into())
            .spawn(move || match load_with(&w.game, bios) {
                Ok(emu) => run(emu, w),
                Err(e) => {
                    w.status.lock().unwrap_or_else(|p| p.into_inner()).status =
                        xenia::Status::Failed(e)
                }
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
            disc_req,
            upscale,
            active,
            on_gpu,
            #[cfg(test)]
            audio_heard,
            quick_slot: AtomicU8::new(1),
            gamepad: psx::Gamepad::new(),
            panel: Default::default(),
            worker: Some(worker),
        })
    }

    pub fn status(&self) -> xenia::Status {
        self.status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .status
            .clone()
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

    /// Always empty — frames are CPU-side, the view stays on the
    /// CPU-mirror path.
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

    pub(super) fn is_arcade(&self) -> bool {
        cartridge(&self.game)
    }

    pub(super) fn controls(&mut self, keys: u16, digital: u16, stick: [f32; 2], raw_start: bool) {
        if !self.is_arcade() {
            self.set_pad(pad_from(keys, digital, stick));
            return;
        }
        let bits = super::arcade_controls::directions(keys | digital, stick);
        let paused = self.is_paused();
        let (bits, toggle) = self.panel.route(bits, raw_start, paused);
        self.set_pad(arcade_pad(bits));
        if toggle {
            self.set_paused(!paused);
        }
    }

    /// The controller in port A (`pad_from`).
    pub fn set_pad(&self, pad: Pad) {
        self.pad.store(pack_pad(pad), Ordering::Relaxed);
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

    /// The scale renders use right now (1 on the software renderer).
    pub fn active_upscale(&self) -> u32 {
        self.active.load(Ordering::Relaxed)
    }

    /// Renders run on the host GPU (the stats overlay says so).
    pub fn gpu_active(&self) -> bool {
        self.on_gpu.load(Ordering::Relaxed)
    }

    /// Non-silent audio samples produced so far.
    #[cfg(test)]
    pub fn audio_heard(&self) -> u64 {
        self.audio_heard.load(Ordering::Relaxed)
    }

    pub fn request_state(&self, req: StateReq) {
        if matches!(req, StateReq::Load(_)) {
            self.panel.clear_credit();
        }
        *self.state_req.lock().unwrap_or_else(|p| p.into_inner()) = Some(req);
    }

    /// F9: ask the worker for a debug dump (its path comes back through
    /// `take_state_msg`).
    pub fn request_dump(&self) {
        self.dump_req.store(true, Ordering::Relaxed);
    }

    /// Reset: the program starts over from the disc (the VMU is kept).
    pub fn request_reset(&self) {
        self.panel.clear_credit();
        self.reset_req.store(true, Ordering::Relaxed);
    }

    /// Put another disc of the set in the drive (`disc_set`): the game
    /// sees the lid open and close on the new disc.
    pub fn request_disc(&self, disc: PathBuf) {
        *self.disc_req.lock().unwrap_or_else(|p| p.into_inner()) = Some(disc);
    }

    pub fn take_state_msg(&self) -> Option<String> {
        self.state_msg
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    /// Age of a slot's file, `None` when empty.
    pub fn state_age(&self, slot: u8) -> Option<Duration> {
        std::fs::metadata(psx::state_path(&self.game, slot))
            .and_then(|m| m.modified())
            .ok()
            .map(|t| t.elapsed().unwrap_or_default())
    }

    pub fn quick_slot(&self) -> u8 {
        self.quick_slot
            .load(Ordering::Relaxed)
            .clamp(1, psx::STATE_SLOTS)
    }

    pub fn set_quick_slot(&self, n: u8) {
        self.quick_slot
            .store(n.clamp(1, psx::STATE_SLOTS), Ordering::Relaxed);
    }

    pub fn finished(&mut self) -> bool {
        matches!(
            self.status(),
            xenia::Status::Exited | xenia::Status::Failed(_)
        ) || self.worker.as_ref().is_some_and(|w| w.is_finished())
    }

    /// A session shell with no worker, for view-state tests.
    #[cfg(test)]
    pub(crate) fn dummy(game: PathBuf) -> Self {
        Self {
            game,
            status: Arc::new(Mutex::new(Shared {
                status: xenia::Status::Capturing,
                loaded: true,
            })),
            frames: Arc::new(Mutex::new(wgc::FrameSlot::default())),
            gpu: Arc::new(wgc::GpuState::default()),
            render: Arc::new(wgc::RenderShared::default()),
            stop: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            pad: Arc::new(AtomicU64::new(0)),
            turbo: Arc::new(AtomicBool::new(false)),
            state_req: Arc::new(Mutex::new(None)),
            state_msg: Arc::new(Mutex::new(None)),
            dump_req: Arc::new(AtomicBool::new(false)),
            reset_req: Arc::new(AtomicBool::new(false)),
            disc_req: Arc::new(Mutex::new(None)),
            upscale: Arc::new(AtomicU32::new(AUTO)),
            active: Arc::new(AtomicU32::new(1)),
            on_gpu: Arc::new(AtomicBool::new(true)),
            audio_heard: Arc::new(AtomicU64::new(0)),
            quick_slot: AtomicU8::new(1),
            gamepad: psx::Gamepad::new(),
            panel: Default::default(),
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
    pad: Arc<AtomicU64>,
    turbo: Arc<AtomicBool>,
    state_req: Arc<Mutex<Option<StateReq>>>,
    state_msg: Arc<Mutex<Option<String>>>,
    dump_req: Arc<AtomicBool>,
    reset_req: Arc<AtomicBool>,
    disc_req: Arc<Mutex<Option<PathBuf>>>,
    upscale: Arc<AtomicU32>,
    active: Arc<AtomicU32>,
    on_gpu: Arc<AtomicBool>,
    audio_heard: Arc<AtomicU64>,
    /// The user's flash copy (the real BIOS's, or the built-in
    /// start-up's own).
    flash_copy: Option<PathBuf>,
    /// The built-in start-up runs (no BIOS).
    builtin: bool,
    /// The system language to patch in at power-on (None = the flash's).
    language: Option<u8>,
}

/// F9: everything needed to look at a frame offline, in
/// `%TEMP%/aes_dc_dumps/<game>_<unix>/` — `core.state` (AruanGEN's
/// `Dreamcast::load_state` replays it; AES `.stateN` files carry the same
/// blob), `frame.png` (the picture as shown), the core's debug views
/// (palette) and `report.txt` (SH-4, system ASIC, PVR, AICA, GD-ROM).
fn write_dump(emu: &mut Dreamcast, game: &Path) -> std::io::Result<PathBuf> {
    let stem = game
        .file_stem()
        .map_or("game".into(), |s| s.to_string_lossy().into_owned());
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = std::env::temp_dir()
        .join("aes_dc_dumps")
        .join(format!("{stem}_{secs}"));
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
        emu.product,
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
fn handle_state(emu: &mut Dreamcast, game: &Path, req: StateReq, saves: &mut psx::StateWriter) -> Option<String> {
    match req {
        StateReq::Save(n) => {
            let scale = emu.active_scale() as usize;
            let state = emu.capture_state();
            saves.save(game, n, move || {
                let (px, w, h) = state.framebuffer();
                let (px, w, h) = native_preview(px, w, h, scale);
                (px, w, h, state.finish())
            }).err()
        }
        StateReq::Load(n) => Some(match std::fs::read(psx::state_path(game, n)) {
            Err(_) => format!("Slot {n} is empty"),
            Ok(bytes) => match emu.load_state(psx::unpack_state(&bytes).1) {
                Ok(()) => format!("State loaded from slot {n}"),
                Err(e) => format!("Load state failed: {e}"),
            },
        }),
    }
}

/// Write the VMU image when it differs from what is on disk.
fn flush_vmu(emu: &Dreamcast, path: Option<&PathBuf>, last: &mut Option<Vec<u8>>) {
    let (Some(p), Some(bytes)) = (path, emu.nvram()) else {
        return;
    };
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

/// A picture on its way to the view: the core's own buffer of an
/// internal-resolution render (shared, not copied: 2560 x 1920 at 4x),
/// or a copy of a native one.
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

type Mailbox = Arc<(
    Mutex<(Option<(Pic, usize, usize)>, Vec<u32>)>,
    std::sync::Condvar,
)>;

/// Converts the picture and hands it to the view on its own thread: at 4x
/// a 2560 x 1920 picture costs a few ms the emulation thread no longer
/// waits for. Latest frame wins; the worker's buffer is recycled.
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
            .name("aes-dc-publish".into())
            .spawn(move || {
                let mut scratch = Vec::new();
                loop {
                    let (px, w, h) = {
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
                    if let Pic::Direct(buffer) = px {
                        frames.lock().unwrap_or_else(|p| p.into_inner()).publish_direct(buffer, w, h);
                        gpu.arrived.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    psx::publish_frame(
                        &frames,
                        &render,
                        &px.px()[..w * h],
                        w,
                        h,
                        &mut scratch,
                        4.0 / 3.0,
                    );
                    gpu.arrived.fetch_add(1, Ordering::Relaxed);
                    // A shared buffer goes back to the core by dropping
                    // it here, at once.
                    if let Pic::Own(v) = px {
                        mb.0.lock().unwrap_or_else(|p| p.into_inner()).1 = v;
                    }
                }
            })
            .ok();
        Publisher {
            mailbox,
            stop,
            thread,
        }
    }

    /// Hands the machine's picture over (replacing one still waiting).
    fn send(&self, emu: &Dreamcast) {
        if let Some((px, w, h)) = emu.display_buffer()
            .map(|(buf, w, h)| (Pic::Direct(buf), w, h))
            .or_else(|| emu.framebuffer_shared().map(|(p, w, h)| (Pic::Shared(p), w, h)))
        {
            let mut g = self.mailbox.0.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((Pic::Own(v), _, _)) = g.0.replace((px, w, h)) {
                g.1 = v;
            }
            drop(g);
            self.mailbox.1.notify_one();
            return;
        }
        let (px, w, h) = emu.framebuffer();
        let mut g = self.mailbox.0.lock().unwrap_or_else(|p| p.into_inner());
        let mut buf = match g.0.take() {
            Some((Pic::Own(v), _, _)) => v,
            _ => std::mem::take(&mut g.1),
        };
        buf.clear();
        buf.extend_from_slice(px);
        g.0 = Some((Pic::Own(buf), w, h));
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

/// Audio / pacing diagnostics (`AES_DC_AQLOG`): `1` = session.log, any
/// other value = a file to append to. Every 300 frames: the audio queue's
/// low point, underruns, silence padded, samples trimmed off an overfull
/// queue, frames skipped while catching up, the longest frame's work, the
/// emulated frame rate, the scale and renderer, and where the core's time
/// went (`Dreamcast::take_profile`: SH-4, sound, render CPU / GPU wait,
/// picture; ms per frame).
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
            to: std::env::var("AES_DC_AQLOG").ok(),
            qmin: usize::MAX,
            trimmed: 0,
            skipped: 0,
            wmax: Duration::ZERO,
            since: std::time::Instant::now(),
        }
    }

    fn line(&mut self, emu: &mut Dreamcast, scale: u32, gpu: bool, load: Option<f64>) {
        let Some(to) = &self.to else { return };
        let msg = format!(
            "dc aq f={} qmin={} underrun={} padded={} trimmed={} skipped={} wmax={:.1}ms emu={:.1}fps scale={scale} load={} {} cpu={} | {}",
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
            if emu.jit_active() { "recompiler" } else { "interpreter" },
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

/// The emulation worker — one `run_frame` (one field) per paced tick at
/// the video mode's rate, audio ~100 ms ahead of the wall clock like the
/// other cores.
fn run(mut emu: Dreamcast, mut w: Worker) {
    if cartridge(&w.game) {
        w.language = None;
        w.flash_copy = save_root().map(|root| root.join(format!("{}.sram", emu.product)));
    }
    emu.set_renderer_gpu(want_gpu());
    // The GPU draws while this thread sleeps out the frame: the picture
    // is taken after the sleep (`refresh_picture`), never waited for.
    emu.set_lazy_present(true);
    note(&format!(
        "dc: {} ({}) booted, SH-4 {}",
        emu.title(),
        emu.product,
        if emu.jit_active() { "recompiler" } else { "interpreter" }
    ));
    if w.builtin
        && let Some(f) = w.flash_copy.as_ref().and_then(|p| std::fs::read(p).ok())
    {
        emu.set_user_flash(&f);
    }
    let clock_file = clock_offset_path();
    let power_on = |emu: &mut Dreamcast| {
        if let Some(l) = w.language {
            emu.set_language(l);
        }
        // The console keeps local time: the host's, plus the offset of a
        // clock the user set on the BIOS's date screen.
        emu.set_clock(power_on_clock(clock_file.as_deref()));
    };
    power_on(&mut emu);
    let mut aq = AqLog::new();
    let save_file = if cartridge(&w.game) { None } else { save_path(&w.game, &emu.product) };
    let mut saved: Option<Vec<u8>> = None;
    if let Some(bytes) = save_file.as_ref().and_then(|p| std::fs::read(p).ok()) {
        emu.set_nvram(&bytes);
        saved = emu.nvram().filter(|v| *v == bytes);
    }
    let audio: AudioQueue = Arc::new(Mutex::new(VecDeque::with_capacity(16384)));
    // Start the device once there is audio to consume, even when
    // starting directly in a saved scene on a cold GPU.
    let mut stream = None;
    // ~150 ms of stereo pairs at the AICA's rate.
    let max_q = dc::AUDIO_HZ as usize * 15 / 100;
    {
        let mut sh = w.status.lock().unwrap_or_else(|p| p.into_inner());
        sh.loaded = true;
        sh.status = xenia::Status::Capturing;
    }
    let publisher = Publisher::new(&w);
    let mut pacer = psx::Pacer::new();
    let mut scale = ScaleCtl::with_gpu_model(AUTO_START, AUTO_DRAW_SHARE, AUTO_TARGET);
    // The scale handed to the core (0 = not yet: a reset builds a new
    // machine at 1x).
    let mut applied = 0u32;
    let mut was_gpu = false;
    let mut saves = psx::StateWriter::default();
    let state_game = &w.game;
    #[cfg(test)]
    let state_game = if std::env::var_os("AES_DC_REPLAY").is_some() {
        &save_root().unwrap().join("replay")
    } else {
        state_game
    };
    while !w.stop.load(Ordering::Relaxed) {
        let req = saves.take(&w.state_req, &w.state_msg);
        if let Some(req) = req {
            let msg = handle_state(&mut emu, state_game, req, &mut saves);
            if matches!(req, StateReq::Load(_)) {
                audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
                // Show the picture immediately. A load at launch can
                // skip the entire boot sequence that normally hides GPU
                // compilation. Avoid playing a heavy scene in software
                // at a fraction of real time during those first seconds.
                publisher.send(&emu);
                if want_gpu() && dc::pvr::gpu::warming() {
                    // A boot frame may already have started the device.
                    // Reopen it with a fresh queue after the wait.
                    stream = None;
                }
                while want_gpu() && dc::pvr::gpu::warming() {
                    if w.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                pacer.restart();
            }
            if let Some(msg) = msg {
                *w.state_msg.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg);
            }
        }
        // Works while paused too: the dump is of the frame on screen.
        if w.dump_req.swap(false, Ordering::Relaxed) {
            let msg = match write_dump(&mut emu, &w.game) {
                Ok(dir) => format!("Debug dump saved to {}", dir.display()),
                Err(e) => format!("Debug dump failed: {e}"),
            };
            *w.state_msg.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg);
        }
        let disc = w.disc_req.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(d) = disc {
            let msg = match emu.change_disc(&d) {
                Ok(()) => "Disc changed".to_string(),
                Err(e) => format!("Disc change failed: {e}"),
            };
            note(&format!("dc: {msg} ({})", d.display()));
            *w.state_msg.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg);
        }
        // The game left for the console's menu (its soft reset): with the
        // built-in start-up that is a restart from the disc.
        let left = emu.exited();
        if left {
            note("dc: the game exited to the menu: restarting it");
        }
        if w.reset_req.swap(false, Ordering::Relaxed) || left {
            flush_vmu(&emu, save_file.as_ref(), &mut saved);
            emu.reset();
            power_on(&mut emu);
            emu.set_renderer_gpu(want_gpu());
            emu.set_lazy_present(true);
            applied = 0;
            audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
            pacer.restart();
        }
        // The renderer opens on the first render; a device error later
        // falls back to software inside the core. Scale changes apply
        // between frames.
        let on_gpu = emu.gpu_active();
        if on_gpu != was_gpu {
            note(&format!(
                "dc: {} renderer{}",
                if on_gpu { "GPU" } else { "software" },
                if on_gpu || emu.gpu_note.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", emu.gpu_note)
                }
            ));
            was_gpu = on_gpu;
        }
        w.on_gpu.store(on_gpu, Ordering::Relaxed);
        // The software renderer draws at 1x whatever the setting.
        let k = if on_gpu {
            let setting = w.upscale.load(Ordering::Relaxed);
            let next = scale.pick(setting, true);
            // Defer a more expensive render target until at least two
            // thirds of the normal audio lead is available.
            if setting == AUTO && applied > 0 && next > applied
                && audio.lock().unwrap_or_else(|p| p.into_inner()).len() < dc::AUDIO_HZ as usize / 15
            {
                applied
            } else {
                next
            }
        } else {
            1
        };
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
        let mut pads = [Pad::default(); 4];
        pads[0] = unpack_pad(w.pad.load(Ordering::Relaxed));
        emu.set_inputs(Inputs { pads });
        let work_start = std::time::Instant::now();
        emu.run_frame();
        if let Some(reason) = emu.cartridge_error() {
            note(&reason);
            let mut sh = w.status.lock().unwrap_or_else(|p| p.into_inner());
            sh.loaded = false;
            sh.status = xenia::Status::Failed(reason);
            return;
        }
        let samples = emu.take_audio();
        let heard = samples.iter().filter(|&&s| s != 0).count() as u64;
        if heard > 0 {
            w.audio_heard.fetch_add(heard, Ordering::Relaxed);
        }
        let rate = pace_rate(emu.refresh_rate());
        let budget = Duration::from_secs_f64(1.0 / rate);
        let mut show = true;
        let mut lag = Duration::ZERO;
        let mut slept = Duration::ZERO;
        let turbo = w.turbo.load(Ordering::Relaxed);
        if turbo {
            audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
            pacer.restart();
        } else {
            {
                let mut q = audio.lock().unwrap_or_else(|p| p.into_inner());
                pacer.prime_audio(&mut q, dc::AUDIO_HZ);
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
            if stream.is_none() {
                stream = Some(psx::start_audio(audio.clone(), dc::AUDIO_HZ as f64));
                pacer.restart();
            }
            let pace = pacer.next(rate);
            if !pace.wait.is_zero() {
                let t = std::time::Instant::now();
                std::thread::sleep(pace.wait);
                slept = t.elapsed();
            }
            // Catching up: emulated (its audio counts) but not shown.
            show = pace.show;
            lag = pace.lag;
        }
        if show {
            emu.refresh_picture();
            publisher.send(&emu);
        }
        // Auto judges the pacing outcome; fast-forward has none.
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
        // The VMU goes to disk every ~5 s when a game wrote it, so a
        // crash or a killed process can't lose a save.
        if emu.frame_count() % 300 == 0 && emu.take_nvram_dirty() {
            flush_vmu(&emu, save_file.as_ref(), &mut saved);
        }
        // The BIOS's date screen set the clock: keep its offset.
        if emu.take_clock_set() {
            save_clock_offset(&emu, clock_file.as_ref());
        }
        // The real BIOS's flash (settings), to the user's copy.
        if emu.frame_count() % 300 == 0 && emu.take_flash_dirty() {
            flush_flash(&emu, w.flash_copy.as_ref());
        }
    }
    if emu.take_nvram_dirty() || saved.is_some() {
        flush_vmu(&emu, save_file.as_ref(), &mut saved);
    }
    if emu.take_flash_dirty() {
        flush_flash(&emu, w.flash_copy.as_ref());
    }
    w.status.lock().unwrap_or_else(|p| p.into_inner()).status = xenia::Status::Exited;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scale_hitch_keeps_the_audio_stream_contiguous() {
        let mut q = std::collections::VecDeque::from([(123, 123); 900]);
        psx::Pacer::new().prime_audio(&mut q, dc::AUDIO_HZ);
        assert_eq!(q.len(), 900);
        q.clear();
        psx::Pacer::new().prime_audio(&mut q, dc::AUDIO_HZ);
        assert_eq!(q.len(), dc::AUDIO_HZ as usize / 10);
    }

    #[test]
    fn arcade_stick_and_pause_leave_disc_start_alone() {
        let mut game = Session::dummy("game.ZIP".into());
        game.controls(0, b::L1 | b::L2, [0.0; 2], false);
        assert_eq!(unpack_pad(game.pad.load(Ordering::Relaxed)).lt, 0);
        game.controls(0, b::SELECT, [0.0; 2], false);
        assert_eq!(unpack_pad(game.pad.load(Ordering::Relaxed)).lt, 255);
        game.controls(0, 0, [0.0; 2], false);
        assert_eq!(unpack_pad(game.pad.load(Ordering::Relaxed)).lt, 0);
        game.controls(0, b::START, [0.0; 2], false);
        assert_ne!(unpack_pad(game.pad.load(Ordering::Relaxed)).buttons & button::START, 0);
        assert!(!game.is_paused());
        game.controls(0, 0, [-0.7, 0.7], false);
        let pad = unpack_pad(game.pad.load(Ordering::Relaxed));
        assert_eq!(pad.buttons, button::LEFT | button::UP);
        game.controls(0, b::START, [0.0; 2], false);
        assert!(game.is_paused());
        assert_eq!(unpack_pad(game.pad.load(Ordering::Relaxed)).buttons, 0);
        game.controls(0, b::START, [0.0; 2], false);
        assert!(game.is_paused());
        game.controls(0, 0, [0.0; 2], false);
        game.controls(b::START, 0, [0.0; 2], false);
        assert!(!game.is_paused());
        assert_eq!(unpack_pad(game.pad.load(Ordering::Relaxed)).buttons, 0);

        let mut disc = Session::dummy("game.gdi".into());
        disc.controls(0, b::START, [1.0, 0.0], false);
        let pad = unpack_pad(disc.pad.load(Ordering::Relaxed));
        assert_eq!((pad.buttons, pad.x), (button::START, 255));
        assert!(!disc.is_paused());
    }

    /// Face buttons by position, both shoulders as full triggers, the
    /// keyboard's arrows on the d-pad and the stick, the gamepad's d-pad on
    /// the d-pad only and its stick on the stick.
    #[test]
    fn pad_maps_to_dreamcast_controller_by_position() {
        let p = pad_from(
            b::CROSS | b::CIRCLE | b::SQUARE | b::TRIANGLE | b::START,
            0,
            [0.0, 0.0],
        );
        assert_eq!(
            p.buttons,
            button::A | button::B | button::X | button::Y | button::START
        );
        assert_eq!(
            (p.lt, p.rt, p.x, p.y),
            (0, 0, 128, 128),
            "centred, triggers up"
        );
        let p = pad_from(0, b::L1 | b::R2, [0.0, 0.0]);
        assert_eq!((p.lt, p.rt, p.buttons), (255, 255, 0));
        // Keyboard arrows: d-pad + stick at full deflection.
        let p = pad_from(b::UP | b::LEFT, 0, [0.0, 0.0]);
        assert_eq!(p.buttons, button::UP | button::LEFT);
        assert!(p.x < 8 && p.y < 8, "stick up-left: {} {}", p.x, p.y);
        // Gamepad d-pad: d-pad only; its stick steers (up positive -> y 0).
        let p = pad_from(0, b::DOWN, [1.0, 1.0]);
        assert_eq!(p.buttons, button::DOWN);
        assert_eq!((p.x, p.y), (255, 1));
        // Select has no Dreamcast button.
        assert_eq!(pad_from(b::SELECT, 0, [0.0, 0.0]).buttons, 0);
        // The packed form the worker reads keeps everything.
        let p = Pad {
            buttons: button::A | button::START,
            lt: 7,
            rt: 200,
            x: 3,
            y: 250,
        };
        assert_eq!(unpack_pad(pack_pad(p)), p);
    }

    /// The real-BIOS choice appears only with both files present (any
    /// case, right sizes); chosen and valid, a launch uses it with the
    /// user's flash copy when there is one; chosen but missing or of the
    /// wrong size, the built-in start-up runs with a note; not chosen,
    /// the files are never read. Synthetic files only — never a BIOS.
    /// Default = English with the built-in start-up and the BIOS's own
    /// setting (no patch) with the real BIOS; a chosen language wins in
    /// both. A settings file without the field reads as Default.
    #[test]
    fn dc_language_defaults_to_english_and_can_be_chosen() {
        assert_eq!(language_for(0, false), Some(dc::hle::LANG_ENGLISH));
        assert_eq!(language_for(0, true), None);
        assert_eq!(language_for(1, true), Some(dc::hle::LANG_JAPANESE));
        assert_eq!(language_for(3, false), Some(2), "German");
        assert_eq!(language_choices().len(), 7);
        let e: crate::settings::Emulation = serde_json::from_str("{}").unwrap();
        assert_eq!(e.dc_language, 0);
        // The language reaches the flash a game reads (built-in start-up).
        let mut f = dc::hle::build_flash(dc::hle::Region::Japan, false);
        assert!(dc::hle::set_flash_language(&mut f, language_for(5, false).unwrap(), true));
        assert_eq!(f[0x1A003], b'4', "Spanish");
    }

    /// The console's clock starts at the host's local time plus the
    /// offset kept when the BIOS's date screen set it (the BIOS asks for
    /// the date again when the clock is behind its last setting).
    #[test]
    fn clock_starts_from_local_time_plus_the_saved_offset() {
        let now = local_clock();
        let c = power_on_clock(None) as i64;
        assert!((c - now).abs() <= 2);
        // 2026 is about 76 years after 1950.
        assert!((now / 31_557_600 - 76).abs() <= 1, "{now}");
        let dir = std::env::temp_dir().join(format!("aes-dc-clock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("dc_clock_offset.txt");
        std::fs::write(&p, "3600").unwrap();
        let c = power_on_clock(Some(&p)) as i64;
        assert!((c - now - 3600).abs() <= 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dc_bios_selector_offers_and_falls_back() {
        use dc::bios::{FLASH_SIZE, ROM_SIZE};
        let root = std::env::temp_dir().join(format!("aes_dc_bios_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = bios_dir().unwrap();
        assert!(d.starts_with(std::env::temp_dir()), "{}", d.display());
        let copy = flash_copy_path().unwrap();
        assert!(copy.starts_with(std::env::temp_dir()), "{}", copy.display());
        if let Some(data) = crate::settings::data_root() {
            assert!(!d.starts_with(&data) && !copy.starts_with(&data));
        }
        assert!(!crate::settings::Emulation::default().dc_real_bios, "built-in by default");
        let none = root.join("none");
        assert!(!bios_present(&none));
        assert_eq!(bios_choices(false), vec![(BIOS_BUILTIN_LABEL, false)]);
        assert_eq!(bios_label(true, false), BIOS_BUILTIN_LABEL);
        let (b, note) = resolve_bios(true, Some(&none), None);
        assert!(b.is_none() && note.is_some(), "missing: built-in + note");
        let (b, note) = resolve_bios(false, Some(&none), None);
        assert!(b.is_none() && note.is_none());
        let good = root.join("good");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(good.join("DC_BOOT.BIN"), vec![0u8; ROM_SIZE]).unwrap();
        std::fs::write(good.join("dc_Flash.bin"), vec![0xFFu8; FLASH_SIZE]).unwrap();
        assert!(bios_present(&good));
        assert_eq!(
            bios_choices(true),
            vec![(BIOS_BUILTIN_LABEL, false), (BIOS_REAL_LABEL, true)]
        );
        assert_eq!(bios_label(true, true), BIOS_REAL_LABEL);
        assert_eq!(bios_label(false, true), BIOS_BUILTIN_LABEL);
        let (b, note) = resolve_bios(true, Some(&good), None);
        assert!(note.is_none());
        assert_eq!(b.unwrap().flash[0], 0xFF, "the folder's flash");
        // The user's copy wins over the dump once it exists.
        let saved = root.join("copy.bin");
        std::fs::write(&saved, vec![0x42u8; FLASH_SIZE]).unwrap();
        let (b, _) = resolve_bios(true, Some(&good), Some(&saved));
        assert_eq!(b.unwrap().flash[0], 0x42);
        let (b, _) = resolve_bios(false, Some(&good), Some(&saved));
        assert!(b.is_none(), "built-in stays the default");
        // Wrong size: not offered, and a launch falls back.
        let bad = root.join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("dc_boot.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(bad.join("dc_flash.bin"), vec![0xFFu8; FLASH_SIZE]).unwrap();
        assert!(!bios_present(&bad));
        let (b, note) = resolve_bios(true, Some(&bad), None);
        assert!(b.is_none() && note.is_some());
        // A launch with the BIOS chosen but absent still starts, with the
        // note waiting for the UI.
        let g = root.join("game.gdi");
        std::fs::write(&g, b"not a disc").unwrap();
        let mut s = Session::start_with(&g, true).unwrap();
        let msg = s.take_state_msg().expect("fallback note");
        assert!(msg.contains("built-in"), "{msg}");
        let t = std::time::Instant::now();
        while !s.finished() {
            assert!(t.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Local cartridge replay. The archives and user saves remain read-only.
    #[test]
    #[ignore]
    fn arcade_zip_replay() {
        let root = PathBuf::from(std::env::var_os("AES_CART_TEST").unwrap());
        for (file, title) in [("dolphin.zip", "Dolphin Blue"), ("zerogu2.zip", "ZERO GUNNER 2")] {
            let path = root.join(file);
            assert_eq!(super::super::emu_meta::dc_title(&path).as_deref(), Some(title));
            let bios = dc::bios::Bios {
                boot: vec![0; dc::bios::ROM_SIZE],
                flash: vec![0; dc::bios::FLASH_SIZE],
            };
            let mut emu = load_with(&path, Some(bios)).unwrap();
            assert_eq!(emu.title(), title);
            assert!(!emu.bios_mode());
            if file == "zerogu2.zip" {
                assert!(emu.product.starts_with("Naomi-"));
                for _ in 0..150 {
                    emu.run_frame();
                    if emu.cartridge_error().is_some() { break; }
                }
                assert_eq!(emu.cartridge_error(), None);
                let bytes = &emu.sys.ram[0x100000..0x1f8000];
                assert_eq!(bytes.iter().fold(0u16, |n, &b| n.wrapping_add(b as u16)), 0x9eb5);
                // One coin, Start, confirm helicopter, fire in Stage 1.
                let mut heard = false;
                for frame in 150..1750 {
                    let mut pads = [Pad::default(); 4];
                    if (1200..1205).contains(&frame) { pads[0] = arcade_pad(b::SELECT); }
                    if (1250..1256).contains(&frame) || (1290..1296).contains(&frame) {
                        pads[0].buttons = button::START;
                    } else if frame > 1320 && frame % 10 < 5 {
                        pads[0].buttons = button::A;
                    }
                    emu.set_inputs(Inputs { pads });
                    emu.run_frame();
                    let audio = emu.take_audio();
                    if frame == 1230 { assert_eq!(emu.sys.ram_read32(0xc368a94), 1); }
                    if frame == 1510 {
                        assert_eq!(emu.sys.ram_read32(0xc368a94), 0);
                        let state = emu.save_state();
                        emu.load_state(&state).unwrap();
                    }
                    if frame > 1600 { heard |= audio.iter().any(|&v| v != 0); }
                }
                assert!(heard && emu.cartridge_error().is_none());
                let (frame, _, _) = emu.framebuffer();
                assert!(frame.iter().any(|&px| px != frame[0]));
                continue;
            }
            assert!(emu.product.starts_with("Atomiswave-"));
            let mut heard = false;
            for i in 0..840 {
                let mut pads = [Pad::default(); 4];
                if (380..385).contains(&i) { pads[0] = arcade_pad(b::SELECT); }
                if (420..426).contains(&i) { pads[0].buttons = button::START; }
                if i > 620 && i % 10 < 5 { pads[0].buttons = button::A; }
                emu.set_inputs(Inputs { pads });
                emu.run_frame();
                let audio = emu.take_audio();
                if i > 700 { heard |= audio.iter().any(|&v| v != 0); }
                if i == 661 {
                    let state = emu.save_state();
                    emu.load_state(&state).unwrap();
                }
            }
            assert!(heard && emu.cartridge_error().is_none());
            let (frame, _, _) = emu.framebuffer();
            assert!(frame.iter().any(|&px| px != frame[0]));
        }
    }

    /// The loader opens .gdi sheets, .cdi images and cartridge ZIPs; what else the
    /// section lists (.chd / .cue / .iso) is refused by name — the refusal
    /// that routes an unpinned launch to Flycast.
    #[test]
    fn load_refuses_what_it_cant_run() {
        let dir = std::env::temp_dir().join(format!("aes_dc_load_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["game.chd", "game.cue", "game.iso", "game"] {
            let p = dir.join(name);
            std::fs::write(&p, b"whatever").unwrap();
            assert!(check_file(&p).is_err(), "{name}");
            assert!(load(&p).is_err(), "{name}");
            assert!(
                Session::start(&p).is_err(),
                "{name}: refused before a worker starts"
            );
        }
        // A .gdi / .cdi passes the name check but a broken one fails to
        // load (on the worker: `load_error`).
        for name in ["game.gdi", "GAME.CDI", "board.ZIP"] {
            let p = dir.join(name);
            std::fs::write(&p, b"not a disc").unwrap();
            assert!(check_file(&p).is_ok(), "{name}");
            assert!(load(&p).is_err(), "{name}");
        }
        let mut s = Session::start(&dir.join("game.gdi")).expect("the worker starts");
        let t = std::time::Instant::now();
        while !s.finished() {
            assert!(t.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(s.load_error().is_some() && !s.loaded());
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// VMU images and the GPU's kernel cache live in temp folders under
    /// tests; the VMU is keyed by the disc's product number (one card for
    /// every disc of a set), else by the launch file.
    #[test]
    fn saves_go_to_a_temp_folder_under_tests() {
        let tmp = std::env::temp_dir();
        let root = save_root().unwrap();
        assert!(root.starts_with(&tmp), "{}", root.display());
        assert!(gpu_cache_dir().starts_with(&tmp));
        let game = PathBuf::from("X:/games/Code Veronica (Disc 2)/cv.gdi");
        assert_eq!(
            save_path(&game, " T1201N  ").unwrap(),
            root.join("T1201N.vmu")
        );
        assert_eq!(
            save_path(&game, "T 12/01*N").unwrap(),
            root.join("T1201N.vmu"),
            "cleaned"
        );
        let dir = tmp.join(format!("aes_dc_vmu_key_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("homebrew.cdi");
        std::fs::write(&f, b"abc").unwrap();
        let p = save_path(&f, "").unwrap();
        assert_eq!(
            p,
            root.join(format!("homebrew-{:08x}.vmu", crc32fast::hash(b"abc")))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The savestate preview is the native picture: a 4x / 2x render is
    /// box-averaged down, a native one is kept.
    #[test]
    fn savestate_preview_is_native_size() {
        let (w, h) = (640usize, 480usize);
        let px: Vec<u32> = (0..w * h).map(|i| i as u32 & 0xFF_FFFF).collect();
        let (o, ow, oh) = native_preview(&px, w, h, 2);
        assert_eq!((ow, oh), (w, h), "a native picture at 2x stays as it is");
        assert_eq!(o, px);
        let big = vec![0x00_40_80_C0u32; 2560 * 1920];
        let (o, ow, oh) = native_preview(&big, 2560, 1920, 4);
        assert_eq!((ow, oh), (640, 480));
        assert!(o.iter().all(|&p| p == 0x40_80_C0));
        let (_, ow, oh) = native_preview(&vec![0; 1280 * 960], 1280, 960, 2);
        assert_eq!((ow, oh), (640, 480));
        let mut two = vec![0u32; 1280 * 960];
        two[1] = 0x00_FF_FF_FF;
        let (o, _, _) = native_preview(&two, 1280, 960, 2);
        assert_eq!(o[0], 0x3F_3F_3F, "a 2x2 box averages");
    }

    #[test]
    fn pacing_rate_needs_a_sane_video_mode() {
        assert_eq!(pace_rate(59.94), 59.94);
        assert_eq!(pace_rate(50.0), 50.0);
        assert_eq!(pace_rate(1000.0), NTSC_HZ);
        assert_eq!(pace_rate(f64::NAN), NTSC_HZ);
    }

    /// The discs of a multi-disc game are found next to the running one
    /// by their names (GDI folders and `.cdi` files, the usual "Disc N" /
    /// "disc_N_of_M" spellings); other games and single discs are left
    /// out.
    #[test]
    fn disc_set_finds_the_other_discs_by_name() {
        let root = std::env::temp_dir().join(format!("aes_dc_discs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let gdi = |folder: &str| {
            let d = root.join(folder);
            std::fs::create_dir_all(&d).unwrap();
            let p = d.join("disc.gdi");
            std::fs::write(&p, "1
").unwrap();
            p
        };
        let cv1 = gdi("[GDI] Resident Evil - Code Veronica (US)(Disc 1)");
        let cv2 = gdi("[GDI] Resident Evil - Code Veronica (US)(Disc 2)");
        let s1 = gdi("shenmue_ii_v1.001_(m4)(disc_1_of_4)");
        let s3 = gdi("shenmue_ii_v1.001_(m4)(disc_3_of_4)");
        let single = gdi("[GDI] Resident Evil 3 - Nemesis (US)");
        let other = gdi("skies_of_arcadia_v1.000_(m4)(disc_1_of_2)");
        for n in ["Game (Disc 1).cdi", "Game (Disc 2).cdi", "Game (Disc 2).txt"] {
            std::fs::write(root.join(n), b"x").unwrap();
        }
        assert_eq!(disc_set(&cv1), [(1, cv1.clone()), (2, cv2.clone())]);
        assert_eq!(disc_set(&cv2), [(1, cv1.clone()), (2, cv2)]);
        assert_eq!(disc_set(&s3), [(1, s1), (3, s3.clone())]);
        assert!(disc_set(&single).is_empty(), "no disc number");
        assert!(disc_set(&other).is_empty(), "its second disc is not there");
        assert_eq!(
            disc_set(&root.join("Game (Disc 1).cdi")),
            [(1, root.join("Game (Disc 1).cdi")), (2, root.join("Game (Disc 2).cdi"))]
        );
        assert_eq!(disc_key("Foo (Disc 2)"), Some(("foo (disc#)".into(), 2)));
        assert_eq!(disc_key("foo_(disc_1_of_4)"), Some(("foo_(disc#_of_4)".into(), 1)));
        assert_eq!(disc_key("Disco Party"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_keeps_four_when_an_intro_still_meets_every_deadline() {
        let budget = Duration::from_micros(16_683);
        let mut c = ScaleCtl::with_gpu_model(AUTO_START, AUTO_DRAW_SHARE, AUTO_TARGET);
        for _ in 0..800 {
            c.pick(AUTO, true);
            c.frame_paced(Duration::from_millis(6), budget, false, Duration::ZERO);
        }
        assert_eq!(c.pick(AUTO, true), 4);
        // A cut to a CPU-heavy scene can fill over 85% of the budget
        // without ever losing a frame. Lower resolution cannot help.
        for _ in 0..600 {
            c.frame_paced(Duration::from_micros(15_500), budget, false, Duration::ZERO);
        }
        assert_eq!(c.pick(AUTO, true), 4);
    }

    /// Auto with this core's GPU model: it starts at 2x and reaches 4x
    /// within a few seconds of frames at the load of a heavy fight (the
    /// 3DS's model, climbing from 1x under 58% only, kept the owner's
    /// Soul Calibur fights at 1x); a scale that makes the worker fall
    /// behind is still stepped down from, and the 3DS's own model is
    /// what it was.
    #[test]
    fn auto_starts_at_2x_and_climbs_through_a_heavy_fight() {
        let budget = Duration::from_micros(16_683);
        let mut c = ScaleCtl::with_gpu_model(AUTO_START, AUTO_DRAW_SHARE, AUTO_TARGET);
        assert_eq!(c.pick(AUTO, true), 2);
        // 7 ms of 16.7 ms: Soul Calibur's fights after this pass.
        let mut frames = 0;
        while c.pick(AUTO, true) < 4 {
            c.frame_paced(Duration::from_micros(7_000), budget, false, Duration::ZERO);
            frames += 1;
            assert!(frames < 600, "4x within 10 s");
        }
        for _ in 0..3600 {
            c.frame_paced(Duration::from_micros(7_000), budget, false, Duration::ZERO);
        }
        assert_eq!(c.pick(AUTO, true), 4, "and it stays");
        // Falling behind (frames over budget, the pacer skipping, the lag
        // growing) steps down.
        let mut lag = Duration::ZERO;
        for i in 0..600 {
            lag += Duration::from_micros(3_000);
            c.frame_paced(Duration::from_micros(19_000), budget, i % 3 == 0, lag);
        }
        assert!(c.pick(AUTO, true) < 4);
        // Fixed settings are taken as they are; the software renderer
        // and the 3DS start at 1x.
        assert_eq!(c.pick(3, true), 3);
        assert_eq!(c.pick(AUTO, false), 1);
        assert_eq!(ScaleCtl::default().pick(AUTO, true), 1);
    }

    /// A real disc (`AES_DC_GAME`, default RE3's GDI set) copied to a temp
    /// folder: the worker boots it, publishes 4:3 frames, makes sound, and
    /// a savestate written next to the copy loads back with its picture.
    /// On a machine with a usable GPU the renderer runs there.
    #[test]
    #[ignore]
    fn session_runs_a_real_game_and_its_states() {
        let src = std::env::var_os("AES_DC_GAME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(
                    "F:/Gaming/Games/Consoles/Sega/Dreamcast/[GDI] Resident Evil 3 - Nemesis (US)",
                )
            });
        if !src.exists() {
            eprintln!("skipped: {} not found", src.display());
            return;
        }
        // Copy the set (a folder: every file; a .gdi: its folder; a .cdi:
        // the file) so the state slots land in the temp dir.
        let dir = std::env::temp_dir().join(format!("aes_dc_real_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let from_dir = if src.is_dir() {
            Some(src.clone())
        } else if src
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gdi"))
        {
            src.parent().map(Path::to_path_buf)
        } else {
            None
        };
        let game = match from_dir {
            Some(d) => {
                let mut sheet = None;
                for e in std::fs::read_dir(&d).unwrap().flatten() {
                    let to = dir.join(e.file_name());
                    std::fs::copy(e.path(), &to).unwrap();
                    if to
                        .extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("gdi"))
                    {
                        sheet = Some(to);
                    }
                }
                sheet.expect("a .gdi in the set")
            }
            None => {
                let to = dir.join(src.file_name().unwrap());
                std::fs::copy(&src, &to).unwrap();
                to
            }
        };
        let s = Session::start(&game).unwrap();
        s.set_upscale(2);
        let t = std::time::Instant::now();
        while (s.frames().lock().unwrap().seq < 900 || s.audio_heard() == 0)
            && t.elapsed() < Duration::from_secs(120)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(s.loaded() && s.load_error().is_none());
        {
            let f = s.frames().lock().unwrap();
            assert!(f.seq >= 900, "frames are published ({})", f.seq);
            assert_eq!(f.aspect, 4.0 / 3.0);
            eprintln!(
                "picture {}x{}, renderer {}, {}x",
                f.w,
                f.h,
                if s.gpu_active() { "GPU" } else { "software" },
                s.active_upscale()
            );
            let lit = f
                .rgba
                .chunks_exact(4)
                .filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 60)
                .count();
            assert!(lit > 0, "something on screen");
        }
        assert!(s.audio_heard() > 0, "sound");
        if dc::pvr::gpu::warm_up().is_ok() && want_gpu() {
            assert!(s.gpu_active(), "the GPU renderer is in use");
            assert_eq!(s.active_upscale(), 2);
        }
        // Savestate round trip: save, run on, load — the restored picture
        // is published at once.
        s.request_state(StateReq::Save(1));
        let wait_msg = |s: &Session| {
            let t = std::time::Instant::now();
            loop {
                if let Some(m) = s.take_state_msg() {
                    break m;
                }
                assert!(t.elapsed() < Duration::from_secs(30));
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert_eq!(wait_msg(&s), "State saved to slot 1");
        assert!(psx::state_path(&game, 1).is_file());
        assert!(
            psx::state_screenshot(&game, 1).is_some_and(|i| i.width() <= 720),
            "native preview"
        );
        std::thread::sleep(Duration::from_millis(500));
        s.set_paused(true);
        let before = s.frames().lock().unwrap().seq;
        s.request_state(StateReq::Load(1));
        assert_eq!(wait_msg(&s), "State loaded from slot 1");
        let t = std::time::Instant::now();
        while s.frames().lock().unwrap().seq == before && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            s.frames().lock().unwrap().seq > before,
            "the loaded picture shows while paused"
        );
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(save_root().unwrap());
    }

    /// The real worker on a real disc, as in the app: pacing, the audio
    /// queue drained by the sound device (`AES_MUTE_AUDIO=1` for silence),
    /// the publisher, and Auto (or `AES_DC_SCALE` = 1-4). `AES_DC_GAME` (a
    /// `.gdi` / `.cdi` / GDI folder, read in place: nothing is written
    /// next to it), `AES_DC_SECS` (default 110), `AES_DC_KEYS` =
    /// `start@12,a@20-21,...` (seconds; default two Start presses: Soul
    /// Calibur then reaches its demo fight at ~85 s). AES_DC_REPLAY
    /// starts from a copy of a slot and saves to a temporary slot
    /// during play. Prints the scale and
    /// the frames shown every second and the worker's `AES_DC_AQLOG` lines
    /// (every 300 frames: emulated fps, Auto's load, skipped frames,
    /// underruns, where the time went) to stderr.
    #[test]
    #[ignore]
    fn auto_scale_and_pacing_on_a_real_game() {
        let src = std::env::var_os("AES_DC_GAME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(
                    "F:/Gaming/Games/Consoles/Sega/Dreamcast/Soul Calibur (U) [DCRES].cdi",
                )
            });
        if !src.exists() {
            eprintln!("skipped: {} not found", src.display());
            return;
        }
        let game = if src.is_dir() {
            std::fs::read_dir(&src)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("gdi")))
                .expect("a .gdi in the set")
        } else {
            src
        };
        let num = |name: &str, default: u64| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let secs = num("AES_DC_SECS", 110);
        let setting = num("AES_DC_SCALE", 0) as u32;
        let keys: Vec<(u16, f64, f64)> = std::env::var("AES_DC_KEYS")
            .unwrap_or_else(|_| "start@12,start@17".into())
            .split(',')
            .filter(|k| !k.is_empty())
            .map(|k| {
                let (name, at) = k.split_once('@').expect("key@second");
                let (a, z) = match at.split_once('-') {
                    Some((a, z)) => (a.parse().unwrap(), z.parse().unwrap()),
                    None => {
                        let a: f64 = at.parse().unwrap();
                        (a, a + 0.15)
                    }
                };
                let bit = match name {
                    "start" => button::START,
                    "a" => button::A,
                    "b" => button::B,
                    "x" => button::X,
                    "y" => button::Y,
                    "up" => button::UP,
                    "down" => button::DOWN,
                    "left" => button::LEFT,
                    "right" => button::RIGHT,
                    _ => panic!("unknown key {name}"),
                };
                (bit, a, z)
            })
            .collect();
        let log = std::env::temp_dir().join(format!("aes_dc_aq_{}.log", std::process::id()));
        let _ = std::fs::remove_file(&log);
        // SAFETY: set before the worker thread exists; this test runs
        // alone (`--ignored` with its name).
        unsafe { std::env::set_var("AES_DC_AQLOG", &log) };
        let replay = std::env::var_os("AES_DC_REPLAY");
        if let Some(path) = &replay {
            let root = save_root().unwrap();
            std::fs::create_dir_all(&root).unwrap();
            std::fs::copy(path, psx::state_path(&root.join("replay"), 1)).unwrap();
        }
        let s = Session::start(&game).unwrap();
        s.set_upscale(setting);
        if replay.is_some() {
            s.request_state(StateReq::Load(1));
        }
        let mut saves_done = 0;
        let t = std::time::Instant::now();
        let (mut next, mut seq, mut printed) = (1.0f64, 0u64, 0usize);
        let mut top = 0u32;
        while t.elapsed().as_secs() < secs {
            std::thread::sleep(Duration::from_millis(5));
            let now = t.elapsed().as_secs_f64();
            if let Some(msg) = s.take_state_msg() {
                eprintln!("{now:.3}s {msg}");
                if msg.contains("State saved") {
                    saves_done += 1;
                }
                assert!(!msg.contains("failed") && !msg.contains("empty"), "{msg}");
            }
            let held = keys
                .iter()
                .filter(|(_, a, z)| now >= *a && now < *z)
                .fold(0u16, |m, k| m | k.0);
            s.set_pad(Pad {
                buttons: held,
                lt: 0,
                rt: 0,
                x: 128,
                y: 128,
            });
            if now >= next {
                let f = s.frames().lock().unwrap().seq;
                if replay.is_some() && matches!(next as u64, 5 | 12 | 17) {
                    s.request_state(StateReq::Save(2));
                }
                top = top.max(s.active_upscale());
                eprintln!(
                    "t={next:>3.0}s scale {}x {} shown {}",
                    s.active_upscale(),
                    if s.gpu_active() { "gpu" } else { "software" },
                    f - seq
                );
                seq = f;
                next += 1.0;
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                for l in text.lines().skip(printed) {
                    eprintln!("  {l}");
                    printed += 1;
                }
            }
        }
        assert!(s.loaded() && s.load_error().is_none());
        assert!(seq > 0, "frames were shown");
        if replay.is_some() && secs >= 20 {
            assert_eq!(saves_done, 3);
            let path = psx::state_path(&save_root().unwrap().join("replay"), 2);
            let bytes = std::fs::read(path).unwrap();
            assert!(psx::unpack_state(&bytes).0.is_some());
        }
        eprintln!("highest scale {top}x");
        drop(s);
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(save_root().unwrap());
    }
}
