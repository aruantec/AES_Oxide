//! Embedded AruanCPSX core — CPS-1, CPS-2 and CPS-3 arcade sets run
//! in-process, the FBN section's built-in handler. Same session surface as the
//! embedded PSX core (`psx::Session`): frames land in a CPU-side
//! `wgc::FrameSlot`, audio in the shared cpal queue, input arrives
//! as the PSX pad bitmask (keyboard + gilrs merge) and is remapped
//! to the arcade panel here.
//!
//! The core needs no BIOS and no per-game table — the ROM loader
//! derives the board layout from the romset's contents — so a set
//! that does not assemble as a CPS-1 board is simply "not ours":
//! with no pinned FBN default the launch falls back to RetroArch.

mod modelx;
pub(super) const MODEL3_FAULT: u32 = u32::MAX - 1;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use aruancpsx::cps1::{self, Cps1};
use aruancpsx::cps2::{Cps2, Inputs};
use aruancpsx::cps3::Cps3;
use aruancpsx::machine::Machine;
use aruancpsx::{kabuki, lowcipher};
use aruancpsx::rom::Cps1Roms;
pub use aruanarcade::CpsRoms as Roms;
use aruanpsx::buttons as b;

use crate::emulation::emu_meta::{self, ROTATION_AUTO, ROTATION_H, ROTATION_V};
use crate::emulation::psx::{self, AudioQueue, StateReq};
use crate::emulation::{wgc, xenia};

/// Load and validate a romset without starting anything — the
/// launch worker's first step. QSound boards also need their sound
/// CPU's Kabuki key: taken from the cache here; a first launch has
/// none and the session worker recovers it (`prepare_kabuki`) while
/// the viewport shows its progress.
pub fn load(game: &Path) -> Result<Roms, String> {
    aruanarcade::load_cps(game).map_err(|e| format!("AruanCPSX can't run this set: {e}"))
}

/// Text of the first-launch preparation card (QSound key recovery).
pub const PREPARING_SOUND: &str = "Decrypting the QSound sound program — first launch only";
/// Text of the first-launch preparation card (program cipher, Pang! 3).
pub const PREPARING_PROGRAM: &str = "Decrypting the game program — first launch only";
/// Text of the start-up card while a CPS-3 BIOS runs its board checks.
pub const PREPARING_BOARD: &str = "Starting the CPS-3 board";

/// Encrypted program blocks (Pang! 3): decrypt with the cached keys,
/// or — first launch — recover them here in the worker (seconds, with
/// progress for the viewport card, cancellable) and cache them under
/// `<data>/…/AruanCPSX/cipher/<crc32 of the loaded program>.key`.
fn prepare_cipher(roms: &mut Cps1Roms, w: &Worker) -> bool {
    if !roms.cipher_pending() {
        return true;
    }
    let path = core_file("cipher", &roms.program, "key");
    let cached: Option<Vec<[u8; 256]>> = path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| s.lines().filter(|l| !l.trim().is_empty()).map(lowcipher::parse_key).collect());
    if let Some(keys) = cached {
        if roms.set_cipher_keys(&keys) {
            return true;
        }
    }
    w.set_preparing(Some(0.0), PREPARING_PROGRAM);
    let ok = roms.recover_cipher(&|p| {
        w.set_preparing(Some(p), PREPARING_PROGRAM);
        !w.stop.load(Ordering::Relaxed)
    });
    w.set_preparing(None, PREPARING_PROGRAM);
    if !ok {
        if !w.stop.load(Ordering::Relaxed) {
            w.status.lock().unwrap_or_else(|e| e.into_inner()).status =
                xenia::Status::Failed("AruanCPSX: the game program's key was not found".into());
        }
        return false;
    }
    if let Some(p) = path {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text: Vec<String> = roms.cipher_keys().iter().map(lowcipher::encode_key).collect();
        let _ = std::fs::write(p, text.join("
"));
    }
    true
}

/// First launch of a QSound set: recover its Kabuki key (seconds),
/// publishing progress for the viewport card, and cache it. `false`
/// if stopped or no key was found.
fn prepare_kabuki(roms: &mut Cps1Roms, w: &Worker) -> bool {
    if !roms.is_qsound() || roms.kabuki.is_some() {
        return true;
    }
    let set = |p: Option<f32>| w.set_preparing(p, PREPARING_SOUND);
    set(Some(0.0));
    let key = kabuki::recover_with_progress(&roms.z80, &|p| {
        set(Some(p));
        !w.stop.load(Ordering::Relaxed)
    });
    set(None);
    let Some(key) = key else {
        if !w.stop.load(Ordering::Relaxed) {
            w.status.lock().unwrap_or_else(|e| e.into_inner()).status =
                xenia::Status::Failed("AruanCPSX: the QSound sound program's key was not found".into());
        }
        return false;
    };
    if let Some(p) = core_file("kabuki", &roms.z80, "key") {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, key.encode());
    }
    roms.kabuki = Some(key);
    true
}

/// F9 debug dump (the CPS counterpart of AruanPSX's frame dumps) into
/// `%TEMP%/aes_cps_dumps/<game>_<unix time>/`:
/// - `core.state` — the raw machine state; AruanCPSX's `loadstate`
///   example replays it headlessly (exact frame, any layer mix),
/// - `frame.png` and `sprites.png` / `scroll1.png` … `scroll3.png` —
///   the picture and each layer alone,
/// - `report.txt` — game path, CPU PCs, CPS-A/CPS-B registers, the
///   learned board map, layer order/enables, priority masks, tile-bank
///   routing, and the sprite list.
fn write_dump(emu: &Machine, game: &Path) -> std::io::Result<PathBuf> {
    let stem = game.file_stem().map_or("game".into(), |s| s.to_string_lossy().into_owned());
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let dir = std::env::temp_dir().join("aes_cps_dumps").join(format!("{stem}_{secs}"));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("core.state"), emu.save_state())?;
    let (w, h) = (cps1::video::WIDTH, cps1::video::HEIGHT);
    let png = |name: &str, px: &[u32]| -> std::io::Result<()> {
        let bytes = psx::encode_png(px, w, h).ok_or_else(|| std::io::Error::other("png encode"))?;
        std::fs::write(dir.join(name), bytes)
    };
    png("frame.png", emu.framebuffer())?;
    for (name, show) in [("sprites.png", 1u8), ("scroll1.png", 2), ("scroll2.png", 4), ("scroll3.png", 8)] {
        png(name, &emu.render_layers(show))?;
    }
    let report = format!("game: {}
{}", game.display(), emu.debug_report());
    std::fs::write(dir.join("report.txt"), report)?;
    Ok(dir)
}

/// `<data>/Emulators/FBN/AruanCPSX/<kind>/<crc32 of data>.<ext>` —
/// per-ROM files (Kabuki key cache, EEPROM contents).
fn core_file(kind: &str, data: &[u8], ext: &str) -> Option<PathBuf> {
    if cfg!(test) && kind == "nvram" {
        return None;
    }
    let dir = crate::settings::data_root()?.join("Emulators").join("FBN").join("AruanCPSX").join(kind);
    Some(dir.join(format!("{:08x}.{ext}", crc32fast::hash(data))))
}

/// PSX-pad bits (keyboard + gamepad, `aruanpsx::buttons`) → the
/// arcade panel: Cross/Circle/Square are buttons 1-3 (all a CPS-1
/// board has), Triangle/L1/R1 buttons 4-6 (CPS-2 six-button games),
/// Start is 1P start, Select drops a coin.
pub fn panel_inputs(bits: u16) -> Inputs {
    let mut p1 = 0u16;
    for (m, v) in [
        (b::RIGHT, 0x01),
        (b::LEFT, 0x02),
        (b::DOWN, 0x04),
        (b::UP, 0x08),
        (b::CROSS, 0x10),
        (b::CIRCLE, 0x20),
        (b::SQUARE, 0x40),
        (b::TRIANGLE, 0x80),
        (b::L1, 0x100),
        (b::R1, 0x200),
    ] {
        if bits & m != 0 {
            p1 |= v;
        }
    }
    let mut system = 0u8;
    if bits & b::SELECT != 0 {
        system |= 0x01;
    }
    if bits & b::START != 0 {
        system |= 0x10;
    }
    Inputs { p1, p2: 0, system }
}

struct Shared {
    status: xenia::Status,
    /// First-launch preparation progress (0..=1) while the worker
    /// recovers a QSound set's key; `None` otherwise.
    preparing: Option<f32>,
    /// What the preparation is doing (card subtitle).
    prepare_label: &'static str,
}

/// A running embedded CPS-1 board.
pub struct Session {
    pub(super) native_arcade: bool,
    pub(super) modelx: Option<(aruanmodelx::Board, Arc<AtomicU32>)>,
    pub(super) motorcycle: bool,
    pub(super) modelx_filter: Option<Arc<AtomicU8>>,
    pub(super) model3_scale: Option<Arc<modelx::Resolution>>,
    pub game: PathBuf,
    status: Arc<Mutex<Shared>>,
    frames: Arc<Mutex<wgc::FrameSlot>>,
    gpu: Arc<wgc::GpuState>,
    render: Arc<wgc::RenderShared>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pad: Arc<AtomicU32>,
    turbo: Arc<AtomicBool>,
    /// Pending save/load request for the worker (between frames).
    state_req: Arc<Mutex<Option<StateReq>>>,
    /// Result message of the last state operation, for the UI note.
    state_msg: Arc<Mutex<Option<String>>>,
    /// F9: write a debug dump between frames (see `write_dump`).
    dump_req: Arc<AtomicBool>,
    /// Slot used by the quick save/load keys (1..=9).
    quick_slot: AtomicU8,
    /// Per-game screen rotation choice (`emu_meta::ROTATION_*`) and
    /// the core's detected orientation.
    rotation: Arc<AtomicU8>,
    detected: Arc<AtomicU8>,
    pub gamepad: psx::Gamepad,
    panel: super::arcade_controls::Panel,
    worker: Option<JoinHandle<()>>,
}

impl Session {
    /// Load the set and start the emulation worker.
    pub fn start(game: &Path) -> Result<Self, String> {
        Self::start_roms(game, load(game)?)
    }

    pub(super) fn start_roms(game: &Path, mut roms: Roms) -> Result<Self, String> {
        if let Roms::Cps1(roms) = &mut roms
            && roms.is_qsound()
        {
            roms.kabuki = core_file("kabuki", &roms.z80, "key")
                .and_then(|path| std::fs::read_to_string(path).ok())
                .and_then(|text| kabuki::Key::parse(&text));
        }
        Self::start_worker(game, false, move |w| run(roms, w))
    }

    pub(super) fn start_ssv(game: &Path, roms: aruanarcade::ssv::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::ssv::Machine::new(&roms), w))
    }

    pub(super) fn start_cave(game: &Path, roms: aruanarcade::cave::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::cave::Machine::new(&roms), w))
    }

    pub(super) fn start_seta(game: &Path, roms: aruanarcade::seta::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::seta::Machine::new(&roms), w))
    }
    pub(super) fn start_k963(game: &Path, roms: aruanarcade::k963::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::k963::Machine::new(&roms), w))
    }
    pub(super) fn start_m84(game: &Path, roms: aruanarcade::irem::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::m84::Machine::new(&roms), w))
    }
    pub(super) fn start_irem(game: &Path, roms: aruanarcade::irem::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::irem::Machine::new(&roms), w))
    }
    pub(super) fn start_technos(game: &Path, roms: aruanarcade::technos::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::technos::Machine::new(&roms), w))
    }
    pub(super) fn start_system32(game: &Path, roms: aruanarcade::system32::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::system32::Machine::new(&roms), w))
    }
    pub(super) fn start_k224(game: &Path, roms: aruanarcade::k224::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::k224::Machine::new(&roms), w))
    }
    pub(super) fn start_k775(game: &Path, roms: aruanarcade::k775::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::k775::Machine::new(&roms), w))
    }
    pub(super) fn start_ti<const R: bool>(game: &Path, roms: aruanarcade::ti_board::Roms<R>) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| {
            let mut board = aruanarcade::ti_board::Machine::new(&roms);
            if let Err(e) = board.prepare_video(|| w.stop.load(Ordering::Relaxed)) {
                w.status.lock().unwrap_or_else(|e| e.into_inner()).status =
                    xenia::Status::Failed(format!("Arcade: {e}"));
                return;
            }
            run_native(board, w)
        })
    }

    pub(super) fn start_rohga(game: &Path, roms: aruanarcade::rohga::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::rohga::Machine::new(&roms), w))
    }
    pub(super) fn start_barrier(game: &Path, roms: aruanarcade::barrier::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::barrier::Machine::new(&roms), w))
    }
    pub(super) fn start_pgm(game: &Path, roms: aruanarcade::pgm::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::pgm::Machine::new(&roms), w))
    }
    pub(super) fn start_f3(game: &Path, roms: aruanarcade::f3::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::f3::Machine::new(&roms), w))
    }
    pub(super) fn start_f2(game: &Path, roms: aruanarcade::f2::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::f2::Machine::new(&roms), w))
    }
    pub(super) fn start_segasys(game: &Path, roms: aruanarcade::segasys::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::segasys::Machine::new(&roms), w))
    }

    pub(super) fn start_boxing(game: &Path, roms: aruanarcade::boxing::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::boxing::Machine::new(&roms), w))
    }

    pub(super) fn start_tnzs(game: &Path, roms: aruanarcade::tnzs::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::tnzs::Machine::new(&roms), w))
    }

    pub(super) fn start_konami(game: &Path, roms: aruanarcade::konami::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::konami::Machine::new(&roms), w))
    }

    pub(super) fn start_mvs(game: &Path, roms: aruanarcade::mvs::Roms) -> Result<Self, String> {
        Self::start_worker(game, true, move |w| run_native(aruanarcade::mvs::Machine::new(&roms), w))
    }

    fn start_worker(game: &Path, native_arcade: bool, runner: impl FnOnce(Worker) + Send + 'static) -> Result<Self, String> {
        let status = Arc::new(Mutex::new(Shared {
            status: xenia::Status::Resolving,
            preparing: None,
            prepare_label: PREPARING_SOUND,
        }));
        let frames = Arc::new(Mutex::new(wgc::FrameSlot::default()));
        let gpu = Arc::new(wgc::GpuState::default());
        let render = Arc::new(wgc::RenderShared::default());
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let pad = Arc::new(AtomicU32::new(0));
        let turbo = Arc::new(AtomicBool::new(false));
        let state_req: Arc<Mutex<Option<StateReq>>> = Arc::new(Mutex::new(None));
        let state_msg: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let dump_req = Arc::new(AtomicBool::new(false));
        let (choice, detected) = emu_meta::rotation(game);
        let rotation = Arc::new(AtomicU8::new(choice));
        let detected = Arc::new(AtomicU8::new(detected));
        let worker = {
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
                rotation: rotation.clone(),
                detected: detected.clone(),
            };
            std::thread::Builder::new()
                .name(if native_arcade { "aes-arcade" } else { "aes-cps" }.into())
                .spawn(move || runner(w))
                .map_err(|e| format!("Arcade worker spawn failed: {e}"))?
        };
        Ok(Self {
            native_arcade,
            modelx: None,
            motorcycle: false,
            modelx_filter: None,
            model3_scale: None,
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
            quick_slot: AtomicU8::new(1),
            rotation,
            detected,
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

    /// First-launch preparation progress (see `prepare_kabuki`).
    pub fn preparing(&self) -> Option<f32> {
        self.status.lock().unwrap_or_else(|p| p.into_inner()).preparing
    }

    /// What the preparation is doing (card subtitle).
    pub fn preparing_label(&self) -> &'static str {
        self.status.lock().unwrap_or_else(|p| p.into_inner()).prepare_label
    }

    #[cfg(test)]
    pub(crate) fn set_preparing(&self, p: Option<f32>) {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).preparing = p;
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

    pub(super) fn controls(&mut self, bits: u16, stick: [f32; 2], raw_start: bool) {
        // Keep the motorcycle ADC continuous. Other cabinets take eight-way switches.
        let bits = if self.motorcycle { bits } else if self.modelx.is_some() {
            // Derive vertical switches here. Preserve independent horizontal
            // travel for the ADC and let the board convert it to switches.
            super::arcade_controls::directions(bits, [0.0, stick[1]])
        } else { super::arcade_controls::directions(bits, stick) };
        let paused = self.is_paused();
        let (bits, toggle) = self.panel.route(bits, raw_start, paused);
        if self.modelx.is_some() && !paused && !toggle {
            self.pad.store(modelx::packet(bits, stick), Ordering::Relaxed);
        } else {
            self.set_pad_bits(bits);
        }
        if toggle {
            self.set_paused(!paused);
        }
    }

    /// PSX-pad bitmask (active-high) — remapped by `panel_inputs`.
    pub fn set_pad_bits(&self, bits: u16) {
        self.pad.store(bits as u32, Ordering::Relaxed);
    }

    pub fn set_turbo(&self, on: bool) {
        self.turbo.store(on, Ordering::Relaxed);
    }

    pub fn request_state(&self, req: StateReq) {
        *self.state_req.lock().unwrap_or_else(|p| p.into_inner()) = Some(req);
    }

    /// F9: ask the worker for a debug dump of the current frame (its
    /// path comes back through `take_state_msg`).
    pub fn request_dump(&self) {
        self.dump_req.store(true, Ordering::Relaxed);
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

    /// The per-game rotation choice (`emu_meta::ROTATION_*`).
    pub fn rotation(&self) -> u8 {
        self.rotation.load(Ordering::Relaxed)
    }

    /// What Auto resolves to: the core's verdict, `ROTATION_AUTO` while
    /// it is still undecided.
    pub fn detected_rotation(&self) -> u8 {
        self.detected.load(Ordering::Relaxed)
    }

    /// Change the rotation choice — live, and persisted per game.
    pub fn set_rotation(&self, choice: u8) {
        self.rotation.store(choice, Ordering::Relaxed);
        emu_meta::save_rotation(&self.game, choice);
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
            native_arcade: false,
            modelx: None,
            motorcycle: false,
            modelx_filter: None,
            model3_scale: None,
            game,
            status: Arc::new(Mutex::new(Shared {
                status: xenia::Status::Capturing,
                preparing: None,
            prepare_label: PREPARING_SOUND,
            })),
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
            quick_slot: AtomicU8::new(1),
            rotation: Arc::new(AtomicU8::new(ROTATION_AUTO)),
            detected: Arc::new(AtomicU8::new(ROTATION_AUTO)),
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

/// The worker's shared handles.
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
    rotation: Arc<AtomicU8>,
    detected: Arc<AtomicU8>,
}

/// Scratch for the rotated picture.
#[derive(Default)]
struct Rotated {
    px: Vec<u32>,
    width: usize,
}

/// Whether to present the picture turned for a vertical monitor: the
/// user's per-game choice wins; on Auto, the core's detected verdict
/// (horizontal until it has one).
pub fn effective_vertical(choice: u8, detected: u8) -> bool {
    match choice {
        ROTATION_V => true,
        ROTATION_H => false,
        _ => detected == ROTATION_V,
    }
}

/// Turn a `w`×`h` picture 90° counter-clockwise into an `h`×`w` one —
/// how a CPS-1 vertical cabinet's monitor is mounted.
pub fn rotate_ccw(src: &[u32], w: usize, h: usize, dst: &mut Vec<u32>) {
    dst.clear();
    dst.resize(w * h, 0);
    for y in 0..h {
        for x in 0..w {
            dst[(w - 1 - x) * h + y] = src[y * w + x];
        }
    }
}

impl Worker {
    fn set_preparing(&self, p: Option<f32>, label: &'static str) {
        let mut st = self.status.lock().unwrap_or_else(|e| e.into_inner());
        st.preparing = p;
        st.prepare_label = label;
    }

    fn vertical(&self) -> bool {
        effective_vertical(
            self.rotation.load(Ordering::Relaxed),
            self.detected.load(Ordering::Relaxed),
        )
    }

    /// Present the current frame — rotated (3:4) for vertical games.
    fn publish(&self, emu: &Machine, scratch: &mut Vec<u8>, rot: &mut Rotated) {
        self.publish_pixels(emu.framebuffer(), cps1::video::WIDTH, cps1::video::HEIGHT, scratch, rot);
    }

    fn publish_pixels(&self, pixels: &[u32], w: usize, h: usize, scratch: &mut Vec<u8>, rot: &mut Rotated) {
        if self.vertical() {
            rotate_ccw(pixels, w, h, &mut rot.px);
            rot.width = h;
            psx::publish_frame(
                &self.frames,
                &self.render,
                &rot.px,
                h,
                w,
                scratch,
                if (w,h) == (aruanarcade::boxing::WIDTH, aruanarcade::boxing::HEIGHT) { 3.0 / 2.0 } else if h > w { 4.0 / 3.0 } else { 3.0 / 4.0 },
            );
        } else {
            rot.width = w;
            psx::publish_frame(
                &self.frames,
                &self.render,
                pixels,
                w,
                h,
                scratch,
                if (w,h) == (aruanarcade::boxing::WIDTH, aruanarcade::boxing::HEIGHT) { 2.0 / 3.0 } else if h > w { 3.0 / 4.0 } else { 4.0 / 3.0 },
            );
        }
    }
}

/// Run a save/load request against the machine. States use the PSX
/// container (`AESSTATE` + PNG screenshot + core blob) and live next
/// to the romset as `<set>.zip.state<N>`.
fn handle_state(emu: &mut Machine, game: &Path, req: StateReq, saves: &mut psx::StateWriter) -> Option<String> {
    match req {
        StateReq::Save(n) => {
            let px = emu.framebuffer().to_vec();
            let state = emu.save_state();
            saves.save(game, n, move || (px, cps1::video::WIDTH, cps1::video::HEIGHT, state)).err()
        }
        StateReq::Load(n) => Some(match std::fs::read(psx::state_path(game, n)) {
            Err(_) => super::psx::state_empty(n),
            Ok(bytes) => {
                // A failed load can leave the machine half-written —
                // keep the running state to roll back to.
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

/// Run a board's start-up (`Machine::booting`) unthrottled, publishing
/// its progress for the viewport card. `false` if stopped meanwhile.
fn fast_forward_boot(emu: &mut Machine, w: &Worker) -> bool {
    let mut shown = false;
    while let Some(p) = emu.booting() {
        if w.stop.load(Ordering::Relaxed) {
            w.set_preparing(None, PREPARING_BOARD);
            return false;
        }
        w.set_preparing(Some(p), PREPARING_BOARD);
        shown = true;
        emu.run_frame();
        emu.take_audio();
    }
    if shown {
        w.set_preparing(None, PREPARING_BOARD);
    }
    true
}

/// The emulation worker — one `run_frame` per paced tick (59.64 Hz),
/// audio ~100ms ahead of wallclock like the PSX worker.
fn run(roms: Roms, w: Worker) {
    // Boards with an EEPROM (QSound sets, Pang! 3, every CPS-2 set)
    // keep their settings and high scores in it.
    let (nvram_path, mut emu) = match roms {
        Roms::Cps1(mut roms) => {
            if !prepare_cipher(&mut roms, &w) || !prepare_kabuki(&mut roms, &w) {
                // Stopped mid-preparation: plain exit (a missing key
                // already set Failed).
                let mut st = w.status.lock().unwrap_or_else(|p| p.into_inner());
                if !matches!(st.status, xenia::Status::Failed(_)) {
                    st.status = xenia::Status::Exited;
                }
                return;
            }
            (core_file("nvram", &roms.program, "bin"), Machine::Cps1(Box::new(Cps1::new(*roms))))
        }
        Roms::Cps2(roms) => (core_file("nvram", &roms.program, "bin"), Machine::Cps2(Box::new(Cps2::new(roms)))),
        Roms::Cps3(roms) => (core_file("nvram", &roms.program, "bin"), Machine::Cps3(Box::new(Cps3::new(*roms)))),
    };
    let nvram_file = nvram_path.filter(|_| emu.nvram().is_some());
    if let Some(bytes) = nvram_file.as_ref().and_then(|p| std::fs::read(p).ok()) {
        emu.set_nvram(&bytes);
    }
    emu.enable_sound();
    // A CPS-3 BIOS checks the board for ~14 s before the game starts:
    // run it flat out behind the progress card instead of in real time.
    if !fast_forward_boot(&mut emu, &w) {
        w.status.lock().unwrap_or_else(|p| p.into_inner()).status = xenia::Status::Exited;
        return;
    }
    let audio: AudioQueue = Arc::new(Mutex::new(VecDeque::with_capacity(16384)));
    let _stream = psx::start_audio(audio.clone(), cps1::AUDIO_HZ as f64);
    w.status.lock().unwrap_or_else(|p| p.into_inner()).status = xenia::Status::Capturing;
    let rate = emu.refresh_rate();
    // ~150ms of stereo pairs at the core's output rate.
    let max_q = cps1::AUDIO_HZ as usize * 15 / 100;
    let mut scratch = Vec::new();
    let mut rot = Rotated::default();
    let mut pacer = psx::Pacer::new();
    let mut saves = psx::StateWriter::default();
    while !w.stop.load(Ordering::Relaxed) {
        let req = saves.take(&w.state_req, &w.state_msg);
        if let Some(req) = req {
            let msg = handle_state(&mut emu, &w.game, req, &mut saves);
            if matches!(req, StateReq::Load(_)) {
                audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
                pacer.restart();
                // Show the restored picture even while paused.
                w.publish(&emu, &mut scratch, &mut rot);
            }
            if let Some(msg) = msg {
                *w.state_msg.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg);
            }
        }
        if w.dump_req.swap(false, Ordering::Relaxed) {
            let msg = match write_dump(&emu, &w.game) {
                Ok(dir) => format!("Debug dump saved to {}", dir.display()),
                Err(e) => format!("Debug dump failed: {e}"),
            };
            *w.state_msg.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg);
        }
        if w.paused.load(Ordering::Relaxed) {
            // A rotation change while paused still re-presents.
            if w.vertical() != (rot.width == cps1::video::HEIGHT) && emu.frame_count() > 0 {
                w.publish(&emu, &mut scratch, &mut rot);
            }
            pacer.restart();
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        emu.set_inputs(panel_inputs(w.pad.load(Ordering::Relaxed) as u16));
        emu.run_frame();
        let samples = emu.take_audio();
        let mut show = true;
        if w.turbo.load(Ordering::Relaxed) {
            audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
            pacer.restart();
        } else {
            {
                let mut q = audio.lock().unwrap_or_else(|p| p.into_inner());
                pacer.prime_audio(&mut q, cps1::AUDIO_HZ);
                for s in samples.chunks_exact(2) {
                    q.push_back((s[0], s[1]));
                }
                while q.len() > max_q {
                    q.pop_front();
                }
            }
            let pace = pacer.next(rate);
            if !pace.wait.is_zero() {
                std::thread::sleep(pace.wait);
            }
            // Catching up: emulated (its audio counts) but not shown.
            show = pace.show;
        }
        // Orientation verdict from the core — cached in the ROM's
        // .meta so the next launch starts the right way round.
        if w.detected.load(Ordering::Relaxed) == ROTATION_AUTO {
            if let Some(v) = emu.vertical() {
                let d = if v { ROTATION_V } else { ROTATION_H };
                w.detected.store(d, Ordering::Relaxed);
                emu_meta::save_detected_rotation(&w.game, d);
            }
        }
        if show {
            w.publish(&emu, &mut scratch, &mut rot);
            w.gpu.arrived.fetch_add(1, Ordering::Relaxed);
        }
    }
    if let (Some(p), Some(bytes)) = (&nvram_file, emu.nvram()) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = psx::write_atomic(p, &bytes);
    }
    w.status.lock().unwrap_or_else(|p| p.into_inner()).status = xenia::Status::Exited;
}

fn run_native<B: aruanarcade::NativeBoard>(machine: B, w: Worker) {
    run_native_panel(machine, w, |packet| {
        let inputs = panel_inputs(packet as u16);
        (inputs.p1, inputs.system)
    }, |_| B::SIZE);
}

fn run_native_panel<B: aruanarcade::NativeBoard>(
    mut machine: B,
    w: Worker,
    panel: impl Fn(u32) -> (u16, u8),
    dimensions: fn(&B) -> (usize, usize),
) {
    let audio: AudioQueue = Arc::new(Mutex::new(VecDeque::with_capacity(8192)));
    let _stream = psx::start_audio(audio.clone(), B::AUDIO_HZ as f64);
    let mut pacer = psx::Pacer::new();
    let mut saves = psx::StateWriter::default();
    let mut scratch = Vec::new();
    let mut rotation = Rotated::default();
    let mut present = |game: &B| {
        let (width, height) = dimensions(game);
        w.publish_pixels(game.framebuffer(), width, height, &mut scratch, &mut rotation);
        w.gpu.arrived.fetch_add(1, Ordering::Relaxed);
    };
    let message = |text| *w.state_msg.lock().unwrap_or_else(|p| p.into_inner()) = Some(text);
    let status = |s| w.status.lock().unwrap_or_else(|p| p.into_inner()).status = s;
    status(xenia::Status::Capturing);
    let mut vertical = w.vertical();
    while !w.stop.load(Ordering::Relaxed) {
        let (width, height) = dimensions(&machine);
        match saves.take(&w.state_req, &w.state_msg) {
            Some(StateReq::Save(slot)) => {
                let pixels = machine.framebuffer().to_vec();
                let data = machine.save_state();
                if let Err(e) = saves.save(&w.game, slot, move || (pixels, width, height, data)) {
                    message(e);
                }
            }
            Some(StateReq::Load(slot)) if psx::quick_missing(&w.game, slot) => {
                message(psx::state_empty(slot))
            }
            Some(StateReq::Load(slot)) => {
                match std::fs::read(psx::state_path(&w.game, slot))
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| machine.load_state(psx::unpack_state(&bytes).1))
                {
                    Ok(()) => {
                        audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
                        pacer.restart();
                        present(&machine);
                        message(super::psx::state_loaded(slot));
                    }
                    Err(e) => message(format!("Load state failed: {e}")),
                }
            }
            None => {}
        }
        if w.dump_req.swap(false, Ordering::Relaxed) {
            let dump = || -> std::io::Result<PathBuf> {
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
                let dir = std::env::temp_dir().join("aes_arcade_dumps").join(format!("{}_{stamp}", w.game.file_stem().unwrap_or_default().to_string_lossy()));
                std::fs::create_dir_all(&dir)?;
                std::fs::write(dir.join("core.state"), machine.save_state())?;
                std::fs::write(dir.join("report.txt"), machine.debug_report())?;
                let png = psx::encode_png(machine.framebuffer(), width, height)
                    .ok_or_else(|| std::io::Error::other("png encode"))?;
                std::fs::write(dir.join("frame.png"), png)?;
                Ok(dir)
            };
            message(match dump() {
                Ok(dir) => format!("Debug dump saved to {}", dir.display()),
                Err(e) => format!("Debug dump failed: {e}"),
            });
        }
        if w.paused.load(Ordering::Relaxed) {
            if vertical != w.vertical() {
                vertical = w.vertical();
                present(&machine);
            }
            pacer.restart();
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let (p1, system) = panel(w.pad.load(Ordering::Relaxed));
        let samples = match machine.run_frame(p1, system) {
            Ok(data) => data,
            Err(e) => {
                status(xenia::Status::Failed(format!("Arcade: {e}")));
                return;
            }
        };
        if w.turbo.load(Ordering::Relaxed) {
            audio.lock().unwrap_or_else(|p| p.into_inner()).clear();
            pacer.restart();
        } else {
            {
                let mut queue = audio.lock().unwrap_or_else(|p| p.into_inner());
                pacer.prime_audio(&mut queue, B::AUDIO_HZ);
                queue.extend(samples.iter().copied());
                let excess = queue.len().saturating_sub(B::AUDIO_HZ as usize * 15 / 100);
                queue.drain(..excess);
            }
            let pace = pacer.next(B::REFRESH_HZ);
            std::thread::sleep(pace.wait);
            if !pace.show { continue; }
        }
        vertical = w.vertical();
        present(&machine);
    }
    status(xenia::Status::Exited);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires DYNAGEAR_ROM"]
    fn arcade_ssv_session() {
        let rom = PathBuf::from(std::env::var_os("DYNAGEAR_ROM").unwrap());
        verify_native_session(&rom, 336, 240);
    }

    #[test]
    #[ignore = "requires MVS_ROM pointing to mutnat.zip"]
    fn arcade_mvs_session() {
        let rom = PathBuf::from(std::env::var_os("MVS_ROM").unwrap());
        verify_native_session(&rom, 320, 224);
    }

    #[test]
    #[ignore = "requires CAVE_ROM pointing to ddonpach.zip"]
    fn arcade_cave_session() {
        let rom = PathBuf::from(std::env::var_os("CAVE_ROM").unwrap());
        verify_native_session(&rom, 240, 320);
    }

    #[test]
    #[ignore = "requires KONAMI_ROM pointing to a supported Konami set"]
    fn arcade_konami_session() {
        let rom = PathBuf::from(std::env::var_os("KONAMI_ROM").unwrap());
        verify_native_session(&rom, aruanarcade::konami::WIDTH, aruanarcade::konami::HEIGHT);
    }

    #[test]
    #[ignore = "requires TNZS_ROM pointing to tnzs.zip"]
    fn arcade_tnzs_session() {
        let rom = PathBuf::from(std::env::var_os("TNZS_ROM").unwrap());
        verify_native_session(&rom, aruanarcade::tnzs::WIDTH, aruanarcade::tnzs::HEIGHT);
    }

    #[test]
    #[ignore = "requires SETA_ROM pointing to Guardians"]
    fn arcade_seta_session() {
        let rom = PathBuf::from(std::env::var_os("SETA_ROM").unwrap());
        verify_native_session(&rom, aruanarcade::seta::WIDTH, aruanarcade::seta::HEIGHT);
    }

    #[test]
    #[ignore = "requires F2_ROM pointing to Metal Black"]
    fn arcade_f2_session() {
        let rom = PathBuf::from(std::env::var_os("F2_ROM").unwrap());
        verify_native_session(&rom, aruanarcade::f2::WIDTH, aruanarcade::f2::HEIGHT);
    }

    #[test]
    #[ignore = "requires K963_ROM pointing to TMNT (963)"]
    fn arcade_k963_session() {
        let rom = PathBuf::from(std::env::var_os("K963_ROM").unwrap());
        verify_native_session(&rom, aruanarcade::k963::WIDTH, aruanarcade::k963::HEIGHT);
    }

    #[test]
    #[ignore = "requires SEGASYS_ROM pointing to a supported Sega board"]
    fn arcade_segasys_session() {
        let rom = PathBuf::from(std::env::var_os("SEGASYS_ROM").unwrap());
        verify_native_session(&rom, aruanarcade::segasys::WIDTH, aruanarcade::segasys::HEIGHT);
    }

    #[test]
    #[ignore = "requires BOXING_ROM pointing to either Super Punch-Out!! set"]
    fn arcade_boxing_session() {
        let rom = PathBuf::from(std::env::var_os("BOXING_ROM").unwrap());
        verify_native_session(&rom, aruanarcade::boxing::WIDTH, aruanarcade::boxing::HEIGHT);
    }

    #[test]
    #[ignore = "requires ARCADE_ROMS with scontra.zip and rohgau.zip"]
    fn arcade_k775_and_rohga_sessions() {
        let dir = PathBuf::from(std::env::var_os("ARCADE_ROMS").unwrap());
        verify_native_session(&dir.join("scontra.zip"), aruanarcade::k775::WIDTH, aruanarcade::k775::HEIGHT);
        verify_native_session(&dir.join("rohgau.zip"), aruanarcade::rohga::WIDTH, aruanarcade::rohga::HEIGHT);
    }

    #[test]
    #[ignore = "requires ARCADE_ROMS with btoads.zip and mktturbo.zip"]
    fn arcade_ti_sessions() {
        let dir = std::path::PathBuf::from(std::env::var_os("ARCADE_ROMS").unwrap());
        verify_native_session(&dir.join("btoads.zip"), 512, 224);
        verify_native_session(&dir.join("mktturbo.zip"), 400, 254);
    }

    fn verify_native_session(rom: &Path, width: usize, height: usize) {
        let dir = std::env::temp_dir().join(format!("aes-arcade-{width}-test-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.zip");
        let game = match aruanarcade::load(rom).unwrap() {
            aruanarcade::ArcadeSet::Seta(roms) => Session::start_seta(&path, roms),
            aruanarcade::ArcadeSet::SegaSys(roms) => Session::start_segasys(&path, roms),
            aruanarcade::ArcadeSet::Ssv(roms) => Session::start_ssv(&path, roms),
            aruanarcade::ArcadeSet::Cave(roms) => Session::start_cave(&path, roms),
            aruanarcade::ArcadeSet::Boxing(roms) => Session::start_boxing(&path, roms),
            aruanarcade::ArcadeSet::K963(roms) => Session::start_k963(&path, roms),
            aruanarcade::ArcadeSet::M84(roms) => Session::start_m84(&path, roms),
            aruanarcade::ArcadeSet::Irem(roms) => Session::start_irem(&path, roms),
            aruanarcade::ArcadeSet::Technos(roms) => Session::start_technos(&path, roms),
            aruanarcade::ArcadeSet::System32(roms) => Session::start_system32(&path, roms),
            aruanarcade::ArcadeSet::K224(roms) => Session::start_k224(&path, roms),
            aruanarcade::ArcadeSet::K775(roms) => Session::start_k775(&path, roms),
            aruanarcade::ArcadeSet::Rohga(roms) => Session::start_rohga(&path, roms),
            aruanarcade::ArcadeSet::Rare(roms) => Session::start_ti(&path, roms),
            aruanarcade::ArcadeSet::Midway(roms) => Session::start_ti(&path, roms),
            aruanarcade::ArcadeSet::Barrier(roms) => Session::start_barrier(&path, roms),
            aruanarcade::ArcadeSet::Pgm(roms) => Session::start_pgm(&path, roms),
            aruanarcade::ArcadeSet::F3(roms) => Session::start_f3(&path, roms),
            aruanarcade::ArcadeSet::F2(roms) => Session::start_f2(&path, roms),
            aruanarcade::ArcadeSet::Tnzs(roms) => Session::start_tnzs(&path, roms),
            aruanarcade::ArcadeSet::Konami(roms) => Session::start_konami(&path, roms),
            aruanarcade::ArcadeSet::Mvs(roms) => Session::start_mvs(&path, roms),
            _ => panic!("expected native arcade ROM"),
        }.unwrap();
        game.set_turbo(true);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let wait = |n| {
            while game.frames().lock().unwrap().seq < n {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let controls = if (width, height) == (aruanarcade::boxing::WIDTH, aruanarcade::boxing::HEIGHT) {
            [(300,b::SELECT),(308,0),(360,b::START),(368,0),(520,b::CROSS),(526,0),(650,b::CROSS),(656,0),(2150,b::RIGHT | b::CROSS),(2220,0)]
        } else if matches!(rom.file_stem().and_then(|s| s.to_str()), Some("tmnt" | "metalb" | "grdians" | "abcop" | "aburner" | "aburner2")) {
            [(300,b::SELECT),(308,0),(360,b::START),(368,0),(540,b::SELECT),(548,0),(600,b::START),(608,0),(1100,b::RIGHT | b::CROSS),(1500,0)]
        } else if rom.file_stem().and_then(|s| s.to_str()) == Some("mktturbo") {
            // The first 252 self-test frames precede the AES frame counter.
            // Acknowledge diagnostics and pulse the coin and start inputs before selection.
            for (frame, pad) in [(1000,b::SELECT),(1007,0),(1040,b::SELECT),(1047,0),
                (1150,b::START),(1156,0),(1160,b::SELECT),(1167,0),(1250,b::START),(1257,0),
                (1500,b::START),(1507,0)] {
                wait(frame - 252);
                game.set_pad_bits(pad);
            }
            [(1580,b::RIGHT),(1600,b::RIGHT | b::CROSS),(1680,b::SELECT),(1688,0),
             (1770,b::SELECT),(1778,0),(1850,b::START),(1858,0),(1950,b::RIGHT | b::CROSS),(2200,0)]
                .map(|(frame, pad)| (frame - 252, pad))
        } else if rom.file_stem().and_then(|s| s.to_str()) == Some("btoads") {
            [(1680,b::SELECT),(1688,0),(1770,b::SELECT),(1778,0),(1850,b::START),(1858,0),(1920,b::CROSS),(1928,0),(2130,b::RIGHT | b::CROSS),(2200,0)]
        } else if matches!(rom.file_stem().and_then(|s| s.to_str()), Some("scontra" | "rohgau")) {
            [(420,b::SELECT),(426,0),(480,b::START),(486,0),(720,b::CROSS),(728,0),(800,b::CROSS),(808,0),(950,b::RIGHT | b::CROSS),(1650,0)]
        } else if height > width {
            [(520,b::SELECT),(528,0),(2020,b::START),(2028,0),(2080,b::CROSS),(2100,0),(2570,b::CROSS),(2700,b::RIGHT | b::CROSS),(2730,b::CROSS),(3000,0)]
        } else {
            [(340,b::SELECT),(355,0),(390,b::START),(405,0),(590,b::CIRCLE),(620,0),(680,b::SQUARE),(700,0),(3970,b::RIGHT | b::CROSS),(4200,0)]
        };
        for (frame, pad) in controls {
            wait(frame);
            game.set_pad_bits(pad);
        }
        game.set_paused(true);
        std::thread::sleep(Duration::from_millis(40));
        let picture = || game.frames().lock().unwrap().rgba.clone();
        let before = picture();
        assert_eq!(before.len(), width * height * 4);
        assert!(before.chunks_exact(4).any(|p| p[1] > 128));
        let message = || loop {
            if let Some(msg) = game.take_state_msg() { break msg; }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        };
        game.request_state(StateReq::Save(1));
        println!("{}", message());
        assert!(psx::state_path(&path, 1).exists());
        game.set_paused(false);
        wait(controls.last().unwrap().0 + 180);
        game.set_paused(true);
        assert!(picture() != before);
        game.request_state(StateReq::Load(1));
        let result = message();
        assert!(result.contains("loaded"), "{result}");
        assert!(picture() == before);
        game.request_dump();
        let msg = message();
        println!("{msg}");
        let dump = PathBuf::from(msg.strip_prefix("Debug dump saved to ").unwrap());
        for file in ["frame.png","core.state","report.txt"] { assert!(dump.join(file).exists()); }
        game.stop();
        std::fs::remove_file(psx::state_path(&path, 1)).unwrap();
    }

    /// A vertical cabinet's monitor is turned 90° counter-clockwise:
    /// the frame's top-right corner lands top-left.
    /// Frames are published (and dumped) at the CPS-1 picture size for
    /// every board: CPS-3's screen must match it.
    #[test]
    fn cps3_picture_matches_the_published_size() {
        assert_eq!((aruancpsx::cps3::WIDTH, aruancpsx::cps3::HEIGHT), (cps1::video::WIDTH, cps1::video::HEIGHT));
    }

    #[test]
    fn rotate_ccw_turns_the_picture() {
        // 3×2: a b c / d e f  →  2×3: c f / b e / a d
        let src = [1, 2, 3, 4, 5, 6];
        let mut dst = Vec::new();
        rotate_ccw(&src, 3, 2, &mut dst);
        assert_eq!(dst, vec![3, 6, 2, 5, 1, 4]);
    }

    #[test]
    fn rotation_choice_overrides_detection() {
        assert!(!effective_vertical(ROTATION_AUTO, ROTATION_AUTO));
        assert!(effective_vertical(ROTATION_AUTO, ROTATION_V));
        assert!(!effective_vertical(ROTATION_AUTO, ROTATION_H));
        assert!(!effective_vertical(ROTATION_H, ROTATION_V));
        assert!(effective_vertical(ROTATION_V, ROTATION_H));
    }

    #[test]
    fn arcade_cps_credit_and_pause() {
        let mut game = Session::dummy("game.zip".into());
        game.controls(b::SELECT, [0.0; 2], false);
        game.controls(b::START, [0.0; 2], false);
        assert_eq!(panel_inputs(game.pad.load(Ordering::Relaxed) as u16).system, 0x10);
        game.controls(0, [0.0; 2], false);
        game.controls(crate::emulation::arcade_controls::PAUSE, [0.0; 2], false);
        assert!(game.is_paused());
        assert_eq!(game.pad.load(Ordering::Relaxed), 0);
        game.controls(0, [0.0; 2], false);
        game.controls(crate::emulation::arcade_controls::PAUSE, [0.0; 2], false);
        assert!(!game.is_paused());
        game.controls(0, [0.8, -0.8], false);
        assert_eq!(panel_inputs(game.pad.load(Ordering::Relaxed) as u16).p1, 0x05);
    }

    #[test]
    fn panel_maps_pad_to_cps_inputs() {
        let i = panel_inputs(b::UP | b::CROSS | b::SQUARE | b::START | b::SELECT);
        assert_eq!(i.p1, 0x08 | 0x10 | 0x40);
        assert_eq!(i.system, 0x11);
        assert_eq!(panel_inputs(0).p1, 0);
        assert_eq!(panel_inputs(b::RIGHT | b::CIRCLE).p1, 0x21);
        // CPS-2 six-button games: Triangle / L1 / R1 are buttons 4-6.
        assert_eq!(panel_inputs(b::TRIANGLE | b::L1 | b::R1).p1, 0x380);
    }

    /// Non-CPS files are refused by the loader — that refusal is what
    /// routes an unpinned FBN launch to RetroArch.
    #[test]
    fn load_refuses_non_cps_files() {
        let dir = std::env::temp_dir().join("aes_cps_load_test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("notaset.zip");
        std::fs::write(&p, b"not a zip").unwrap();
        assert!(load(&p).is_err());
        let _ = std::fs::remove_file(&p);
    }
}
