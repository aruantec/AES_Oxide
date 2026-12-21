//! AruanGCX runs in-process on its own thread. The core is linked into AES.
use super::{
    n3ds::{ScaleCtl, catching_up},
    psx, wgc, xenia,
};
use crate::settings::{GcnIpl, RenderOpts};
use aruangcx::{Deinterlace, GameCube, Pad, PresentOpts};
use eframe::egui;
#[cfg(windows)]
#[path = "gcn_display.rs"]
mod display;
#[cfg(all(test, windows))]
#[path = "gcn_replay.rs"]
mod replay;
#[cfg(windows)]
use display::Display;
#[cfg(not(windows))]
struct Display;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

// This path also goes straight to the platform's file manager.
fn bios_folder(root: &Path) -> PathBuf {
    root.join("Emulators").join("GCN").join("AruanGCX").join("bios")
}

const IPL_BYTES: u64 = 2 << 20;
const REGIONS: [GcnIpl; 3] = [GcnIpl::Eur, GcnIpl::Jap, GcnIpl::Usa];

impl GcnIpl {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (disc region)",
            Self::Eur => "EUR",
            Self::Jap => "JAP",
            Self::Usa => "USA",
        }
    }

    fn resolve(self, code: u8) -> Option<Self> {
        if self != Self::Auto { return Some(self); }
        match code {
            b'E' => Some(Self::Usa),
            b'J' => Some(Self::Jap),
            b'P' | b'D' | b'F' | b'I' | b'S' | b'Y' | b'U' | b'X' => Some(Self::Eur),
            _ => None,
        }
    }

    fn path(self, root: &Path) -> PathBuf {
        bios_folder(root).join(self.label()).join("IPL.bin")
    }
}

fn installed(root: &Path, region: GcnIpl) -> bool {
    region.path(root).metadata().is_ok_and(|m| m.is_file() && m.len() == IPL_BYTES)
}

pub(super) fn installed_ipls() -> impl Iterator<Item = GcnIpl> {
    let root = bios_root();
    REGIONS.into_iter().filter(move |r| root.as_ref().is_some_and(|p| installed(p, *r)))
}

fn bios_root() -> Option<PathBuf> {
    #[cfg(test)]
    return std::env::var_os("AES_GCN_TEST_ROOT").map(PathBuf::from);
    #[cfg(not(test))]
    crate::settings::data_root()
}

fn regional_startup(core: &GameCube, root: &Path, region: GcnIpl) -> Result<GameCube, String> {
    use std::io::Read;
    let file = std::fs::File::open(region.path(root))
        .map_err(|e| format!("Cannot open {}/IPL.bin ({e})", region.label()))?;
    let mut image = Vec::new();
    file.take(IPL_BYTES + 1).read_to_end(&mut image).map_err(|e| e.to_string())?;
    core.ipl_startup(image)
}

fn create_bios_folders(root: &Path) -> std::io::Result<PathBuf> {
    let dir = bios_folder(root);
    for region in REGIONS {
        std::fs::create_dir_all(dir.join(region.label()))?;
    }
    Ok(dir)
}

pub(super) fn bios_dir() -> std::io::Result<PathBuf> {
    let root = bios_root()
        .ok_or_else(|| std::io::Error::other("AES data folder is unavailable"))?;
    create_bios_folders(&root)
}

#[derive(Default)]
struct Shared {
    ipl: Option<GcnIpl>,
    #[cfg(all(test, windows))]
    replay: Mutex<Option<replay::Replay>>,
    #[cfg(all(test, windows))]
    deliveries: Arc<Mutex<Vec<(Instant, Instant, u64)>>>,
    frames: Arc<Mutex<wgc::FrameSlot>>,
    texture: Arc<Mutex<Option<Arc<wgpu::Texture>>>>,
    render: Arc<wgc::RenderShared>,
    gpu: Arc<wgc::GpuState>,
    slot: AtomicU32,
    request: Mutex<Option<psx::StateReq>>,
    notice: Mutex<Option<String>>,
    dump: AtomicBool,
    hardware: AtomicBool,
    options: Mutex<(u8, PresentOpts)>,
    active: AtomicU32,
    input: Mutex<Pad>,
    turbo: AtomicBool,
    paused: AtomicBool,
    stop: AtomicBool,
    loaded: AtomicBool,
    error: Mutex<Option<String>>,
}

pub struct Session {
    pub game: PathBuf,
    pub gamepad: psx::Gamepad,
    shared: Arc<Shared>,
    worker: std::thread::JoinHandle<()>,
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
        std::fs::metadata(psx::state_path(&self.game, n))
            .and_then(|m| m.modified())
            .ok()
            .map(|t| t.elapsed().unwrap_or_default())
    }
    pub fn request_dump(&self) {
        self.shared.dump.store(true, Relaxed);
    }

    // Called with the frame slot locked, so the sequence and texture agree.
    pub fn take_texture(&self) -> Option<Arc<wgpu::Texture>> {
        self.shared.texture.lock().unwrap().take()
    }
    pub fn start(game: &Path, ui: Option<wgpu::Device>, ipl: Option<GcnIpl>) -> Result<Self, String> {
        let shared = Arc::new(Shared { ipl, ..Shared::default() });
        let state = shared.clone();
        let path = game.to_owned();
        let worker = std::thread::Builder::new()
            .name("aes-gcn".into())
            .spawn(move || {
                if let Err(e) = run(
                    &path,
                    &state,
                    std::env::var("AES_GCN_RENDERER").as_deref() != Ok("software"),
                    ui,
                ) {
                    *state.error.lock().unwrap() = Some(format!("AruanGCX: {e}"))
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
    pub fn frames(&self) -> &Arc<Mutex<wgc::FrameSlot>> {
        &self.shared.frames
    }
    pub fn gpu_state(&self) -> &Arc<wgc::GpuState> {
        &self.shared.gpu
    }
    pub fn render(&self) -> &Arc<wgc::RenderShared> {
        &self.shared.render
    }
    pub fn configure(&self, r: &RenderOpts) {
        *self.shared.options.lock().unwrap() = (
            r.gcn_upscale.min(4),
            PresentOpts {
                smooth: r.gcn_smooth,
                anti_alias: r.gcn_aa,
                sharpness: r.gcn_sharpness.min(3),
                remove_field_blur: r.gcn_deblur,
                deinterlace: match r.gcn_deinterlace {
                    1 => Deinterlace::Weave,
                    2 => Deinterlace::Bob,
                    3 => Deinterlace::Blend,
                    4 => Deinterlace::Adaptive,
                    _ => Deinterlace::Off,
                },
            },
        );
    }
    pub fn render_menu(&self, ui: &mut egui::Ui, r: &mut RenderOpts) -> bool {
        let mut changed = false;
        let auto = format!("Auto (now {}x)", self.active_upscale());
        ui.menu_button("Internal Resolution", |ui| {
            for (v, label) in super::dc_upscale_choices(&auto) {
                if ui.selectable_value(&mut r.gcn_upscale, v, label).changed() {
                    changed = true;
                    ui.close();
                }
            }
        });
        ui.menu_button("GameCube Filters", |ui| {
            changed |= ui.checkbox(&mut r.gcn_smooth, "Smoothing").changed();
            changed |= ui.checkbox(&mut r.gcn_aa, "Anti-aliasing").changed();
            changed |= ui
                .checkbox(&mut r.gcn_deblur, "Remove Field Blur")
                .changed();
            changed |= ui
                .add(egui::Slider::new(&mut r.gcn_sharpness, 0..=3).text("Sharpness"))
                .changed();
            ui.menu_button("Deinterlacing", |ui| {
                for (i, label) in ["Off", "Weave", "Bob", "Blend", "Adaptive"]
                    .iter()
                    .enumerate()
                {
                    changed |= ui
                        .selectable_value(&mut r.gcn_deinterlace, i as u8, *label)
                        .changed();
                }
            });
        });
        if changed {
            self.configure(r);
        }
        changed
    }
    pub fn release_input(&self) {
        *self.shared.input.lock().unwrap() = Pad::default();
        self.shared.turbo.store(false, Relaxed);
    }
    pub fn input(&self, ui: &egui::Ui) {
        use egui::Key::*;
        let (main, c) = self.gamepad.sticks();
        ui.input_mut(|i| {
            if i.key_pressed(F9) {
                self.request_dump();
            }
            let pad = controller(self.gamepad.digital(), main, c, |key| {
                !i.modifiers.command && i.key_down(key)
            });
            *self.shared.input.lock().unwrap() = pad;
            self.shared.turbo.store(i.key_down(Tab), Relaxed);
            for k in [C, V, D, I, J, K, L, T] {
                i.consume_key(egui::Modifiers::NONE, k);
            }
        });
    }
    pub fn active_upscale(&self) -> u32 {
        self.shared.active.load(Relaxed).max(1)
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

fn controller(mut bits: u16, main: [f32; 2], c: [f32; 2], down: impl Fn(egui::Key) -> bool) -> Pad {
    use aruangcx::buttons as g;
    use aruanpsx::buttons as b;
    use egui::Key::*;
    let mut pad = Pad::default();
    for (key, host, native) in [
        (ArrowLeft, b::LEFT, g::LEFT),
        (ArrowRight, b::RIGHT, g::RIGHT),
        (ArrowDown, b::DOWN, g::DOWN),
        (ArrowUp, b::UP, g::UP),
        (Enter, b::START, g::START),
        (Z, b::CROSS, g::A),
        (X, b::SQUARE, g::B),
        (C, b::CIRCLE, g::X),
        (V, b::TRIANGLE, g::Y),
        (R, b::R1, g::Z),
        (Q, b::L2, g::L),
        (E, b::R2, g::R),
    ] {
        if bits & host != 0 || down(key) {
            pad.buttons |= native;
        }
    }
    // A partial press lets games such as Sunshine use R without the click.
    if down(T) {
        bits |= b::L1;
    }
    pad.triggers = [
        if pad.buttons & g::L != 0 { 255 } else { 0 },
        if pad.buttons & g::R != 0 {
            255
        } else if bits & b::L1 != 0 {
            128
        } else {
            0
        },
    ];
    let axis = |v: f32, minus, plus| match (down(minus), down(plus)) {
        (true, false) => 0,
        (false, true) => 255,
        (true, true) => 128,
        _ => ((1. + v.clamp(-1., 1.)) * 127.5).round() as u8,
    };
    pad.stick = [axis(main[0], A, D), axis(main[1], S, W)];
    pad.c_stick = [axis(c[0], J, L), axis(c[1], K, I)];
    pad
}

fn dump(core: &mut GameCube) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("aes_gcn_dumps");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let path = dir.join(format!("{}_{}", std::process::id(), time.as_nanos()));
    core.write_dump(&path)?;
    Ok(path)
}

// Delay display only. Audio, input, and emulated clocks stay on the
// worker timeline. Allow the same 40 ms of headroom on PAL and NTSC
// for alternating long draws and short repeats. Preserve past deadlines
// so that presentation measurements also include worker overruns.
fn presentation_due(now: Instant, wait: Duration, lag: Duration) -> Instant {
    let target = now + Duration::from_millis(40) + wait;
    target.checked_sub(lag).unwrap_or(now)
}

fn publish(core: &mut GameCube, s: &Shared, scratch: &mut Vec<u8>, _display: &mut Option<Display>, _due: Option<Instant>) -> bool {
    #[cfg(windows)]
    if let Some(output) = _display
        && let Some(src) = core.gpu_texture()
    {
        let frames = s.frames.clone();
        let lease = Arc::downgrade(&s.texture);
        let picture = core.gpu_picture_id();
        #[cfg(test)]
        let deliveries = s.deliveries.clone();
        let submitted = output.enqueue(src, picture, _due, move |texture| {
            let mut slot = frames.lock().unwrap();
            let Some(lease) = lease.upgrade() else { return };
            slot.w = texture.width() as usize;
            slot.h = texture.height() as usize;
            slot.aspect = 4. / 3.;
            slot.seq += 1;
            *lease.lock().unwrap() = Some(texture);
            #[cfg(test)]
            if let (Some(due), Some(id)) = (_due, picture) {
                deliveries.lock().unwrap().push((Instant::now(), due, id));
            }
        });
        // The first loaded signal must still mean a frame is available.
        if let Ok(accepted) = submitted
            && (s.loaded.load(Relaxed) || output.drain().is_ok()) {
            return accepted;
        }
        let _ = output.drain();
        *_display = None;
        *s.texture.lock().unwrap() = None;
        core.set_renderer_gpu(true);
    }
    #[cfg(windows)]
    if let Some(output) = _display {
        let _ = output.drain();
        *s.texture.lock().unwrap() = None;
    }
    let (px, w, h) = core.framebuffer();
    psx::publish_frame(&s.frames, &s.render, px, w, h, scratch, 4. / 3.);
    true
}

fn run(game: &Path, s: &Shared, gpu: bool, _ui: Option<wgpu::Device>) -> Result<(), String> {
    let mut core = GameCube::load(game)?;
    core.set_dynarec(true);
    let mut pending = None;
    let mut visible = false;
    let mut boot_label = "";
    if let Some(choice) = s.ipl
        && !game.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dol"))
        && let Some(region) = choice.resolve(core.ram()[3])
        && let Some(root) = bios_root()
    {
        boot_label = region.label();
        match regional_startup(&core, &root, region) {
            Ok(mut boot) => {
                boot.set_dynarec(true);
                pending = Some(std::mem::replace(&mut core, boot));
            }
            Err(e) => *s.notice.lock().unwrap() = Some(format!("GameCube direct boot — {e}")),
        }
    }
    #[cfg(all(test, windows))]
    let mut replay = s.replay.lock().unwrap().take();
    #[cfg(all(test, windows))]
    if let Some(tape) = &mut replay {
        tape.load(&mut core)?;
    }
    #[cfg(windows)]
    let mut display = _ui
        .filter(|_| gpu && std::env::var_os("AES_GCN_CPU_DISPLAY").is_none())
        .and_then(Display::open);
    #[cfg(not(windows))]
    let mut display: Option<Display> = None;
    #[cfg(windows)]
    if let Some(output) = &display {
        output.attach(&mut core);
    }
    if gpu && display.is_none() {
        core.set_renderer_gpu(true);
        let start = Instant::now();
        while core.gpu_active() && !core.raster_ready() && start.elapsed() < Duration::from_secs(15)
        {
            if s.stop.load(Relaxed) {
                return Ok(());
            }
            core.poll_picture();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let audio: psx::AudioQueue = Default::default();
    #[cfg(not(test))]
    // Accumulate four PAL fields of real audio. The shared stream fades
    // and re-primes on a stall without inserting silence in the PCM queue.
    let _stream = psx::start_buffered_audio(audio.clone(), 48000., 3840);
    let mut scratch = Vec::new();
    let mut writer = psx::StateWriter::default();
    let mut scale = ScaleCtl::with_gpu_model(2, 0.05, 0.75);
    let mut pacer = psx::Pacer::new();
    let mut paused = false;
    let mut redraw = false;
    while !s.stop.load(Relaxed) {
        // A state or F9 dump belongs to the game, never the temporary IPL machine.
        if pending.is_some() && (s.request.lock().unwrap().is_some() || s.dump.load(Relaxed)) {
            core.finish_ipl(pending.take().unwrap());
            audio.lock().unwrap().clear();
            pacer.restart();
        }
        if let Some(req) = writer.take(&s.request, &s.notice) {
            // Finish pre-restore scanouts before the machine's timeline changes.
            #[cfg(windows)]
            if matches!(&req, psx::StateReq::Load(_)) && let Some(output) = &mut display {
                output.drain().map_err(|_| "GameCube display timeout")?;
            }
            let msg = match req {
                psx::StateReq::Save(n) => {
                    let bytes = core.save_state();
                    let (px, w, h) = core.native_preview();
                    let px = px.to_vec();
                    writer.save(game, n, move || (px, w, h, bytes)).err()
                }
                psx::StateReq::Load(n) => Some(
                    match std::fs::read(psx::state_path(game, n))
                        .map_err(|e| e.to_string())
                        .and_then(|b| core.load_state(psx::unpack_state(&b).1))
                    {
                        Ok(()) => {
                            audio.lock().unwrap().clear();
                            redraw = true;
                            format!("State loaded from slot {n}")
                        }
                        Err(e) => format!("Load state failed: {e}"),
                    },
                ),
            };
            if let Some(msg) = msg {
                *s.notice.lock().unwrap() = Some(msg);
            }
            pacer.restart();
        }
        if s.dump.swap(false, Relaxed) {
            *s.notice.lock().unwrap() = Some(match dump(&mut core) {
                Ok(path) => format!("GameCube dump saved to {}", path.display()),
                Err(e) => format!("GameCube dump failed: {e}"),
            });
            pacer.restart();
        }
        core.poll_picture();
        let hardware = core.raster_ready() && core.gpu_active();
        s.hardware.store(hardware, Relaxed);
        let (setting, options) = *s.options.lock().unwrap();
        let k = if hardware {
            scale.pick(u32::from(setting), true)
        } else {
            1
        };
        if core.scale() != k {
            core.set_scale(k);
            redraw = true;
        }
        s.active.store(k, Relaxed);
        if core.present_opts() != options {
            core.set_present_opts(options);
            redraw = true;
        }
        if s.paused.load(Relaxed) {
            if !paused {
                audio.lock().unwrap().clear();
                paused = true;
            }
            if redraw {
                publish(&mut core, s, &mut scratch, &mut display, None);
                redraw = false;
            }
            #[cfg(windows)]
            if let Some(output) = &mut display {
                output.drain().map_err(|_| "GameCube display timeout")?;
            }
            std::thread::sleep(Duration::from_millis(8));
            continue;
        }
        if paused {
            pacer.restart();
            paused = false;
        }
        redraw = false;
        let start = Instant::now();
        core.set_pad(0, Some(*s.input.lock().unwrap()));
        #[cfg(all(test, windows))]
        if let Some(tape) = &mut replay {
            tape.begin(&mut core, &mut pacer);
        }
        let result = core.run_frame();
        if pending.is_some() {
            visible |= core.native_preview().0.iter().step_by(101).any(|p| p & 0xffffff > 0x101010);
            let timeout = core.frame_count() >= if visible { 900 } else { 180 };
            if result.is_err() || core.ipl_handoff() || timeout {
                if result.is_err() || timeout {
                    let why = match &result {
                        Err(e) if e.starts_with("Invalid instruction address ") => "the CPU reached an invalid address",
                        Err(_) => "execution stopped",
                        Ok(()) => "startup timed out",
                    };
                    *s.notice.lock().unwrap() = Some(format!(
                        "{boot_label}/IPL.bin loaded but {why}. Starting the game directly."
                    ));
                }
                core.finish_ipl(pending.take().unwrap());
                audio.lock().unwrap().clear();
                pacer.restart();
                continue;
            }
        } else {
            result?;
        }
        let pcm = core.take_audio();
        let turbo = s.turbo.load(Relaxed);
        if turbo {
            audio.lock().unwrap().clear();
            pacer.restart();
        } else {
            let mut q = audio.lock().unwrap();
            q.extend(pcm.chunks_exact(2).map(|p| (p[0], p[1])));
            let extra = q.len().saturating_sub(12000);
            q.drain(..extra);
        }
        let rate = core.refresh_rate();
        let pace = pacer.next(rate);
        let present = Instant::now();
        let budget = Duration::from_secs_f64(1. / rate);
        let timed = display.is_some() && !turbo && s.loaded.load(Relaxed);
        let mut accepted = false;
        if timed || pace.show {
            core.poll_picture();
            let due = timed.then(|| presentation_due(present, pace.wait, pace.lag));
            accepted = publish(&mut core, s, &mut scratch, &mut display, due);
            if accepted && !s.loaded.load(Relaxed) {
                s.loaded.store(true, Relaxed);
                // Initial shader creation and the first cross-device copy
                // precede playback. They are not guest time to catch up.
                pacer.restart();
            }
        }
        #[cfg(all(test, windows))]
        let times = (start.elapsed(), present.elapsed());
        if !turbo {
            scale.frame_paced(
                start.elapsed(),
                budget,
                catching_up(accepted, pace.lag.saturating_sub(if timed { budget } else { Duration::ZERO }), budget),
                pace.lag,
            );
            let remaining = pace.wait.saturating_sub(present.elapsed());
            if !remaining.is_zero() {
                std::thread::sleep(remaining);
            }
        }
        #[cfg(all(test, windows))]
        if let Some(tape) = &mut replay
            && tape.frame(&mut core, times.0, times.1, accepted)?
        {
            break;
        }
    }
    #[cfg(windows)]
    if let Some(output) = &mut display {
        output.drain().map_err(|_| "GameCube display timeout")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn gamecube_presentation_preserves_uneven_field_deadlines() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        // A 31 ms field followed by a 6 ms repeat, then a short one.
        let a = presentation_due(start + ms(31), ms(0), ms(14));
        let b = presentation_due(start + ms(37), ms(0), ms(3));
        let c = presentation_due(start + ms(43), ms(8), ms(0));
        assert_eq!(b - a, ms(17));
        assert_eq!(c - b, ms(17));
        assert_eq!(a - start, ms(57));
        assert_eq!(presentation_due(start + ms(77), ms(0), ms(60)), a);
    }

    #[test]
    fn gamecube_bios_folders_preserve_existing_files() {
        let root = std::env::temp_dir().join(format!("aes-gcn-regions-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let dir = create_bios_folders(&root).unwrap();
        assert_eq!(GcnIpl::Auto.resolve(b'E'), Some(GcnIpl::Usa));
        assert_eq!(GcnIpl::Auto.resolve(b'P'), Some(GcnIpl::Eur));
        assert_eq!(GcnIpl::Auto.resolve(b'J'), Some(GcnIpl::Jap));
        assert_eq!(GcnIpl::Auto.resolve(0), None);
        assert_eq!(GcnIpl::Jap.resolve(b'P'), Some(GcnIpl::Jap));
        assert_eq!(GcnIpl::Usa.resolve(0), Some(GcnIpl::Usa));
        let eur = root.join("Emulators/GCN/AruanGCX/bios/EUR/IPL.bin");
        std::fs::File::create(&eur).unwrap().set_len(IPL_BYTES).unwrap();
        assert!(installed(&root, GcnIpl::Eur));
        assert!(!installed(&root, GcnIpl::Jap));
        let file = dir.join("USA/IPL.bin");
        std::fs::write(&file, b"synthetic").unwrap();
        assert!(!installed(&root, GcnIpl::Usa));
        assert_eq!(create_bios_folders(&root).unwrap(), dir);
        assert_eq!(std::fs::read(file).unwrap(), b"synthetic");
        assert!(dir.join("EUR").is_dir() && dir.join("JAP").is_dir());
        std::fs::remove_dir_all(&root).unwrap();

        // Explorer receives the literal OS string. Path equality on
        // Windows would hide mixed separators in the command argument.
        let expected = root.join("Emulators").join("GCN").join("AruanGCX").join("bios");
        assert_eq!(dir.as_os_str(), expected.as_os_str());
        for region in REGIONS {
            let path = region.path(&root);
            assert_eq!(path.as_os_str(), dir.join(region.label()).join("IPL.bin").as_os_str());
        }
    }

    #[test]
    fn gamecube_steers_while_accelerating() {
        for (x, expected) in [(-0.75, 32), (0.75, 223)] {
            let pad = controller(aruanpsx::buttons::CROSS, [x, 0.], [0.; 2], |_| false);
            assert_eq!(pad.stick, [expected, 128]);
            assert_eq!(pad.buttons, aruangcx::buttons::A);
        }
    }

    #[test]
    fn gamecube_axes_and_trigger_clicks() {
        use aruangcx::buttons as g;
        use aruanpsx::buttons as b;
        let pad = controller(b::CROSS | b::L1 | b::R1, [-1., 1.], [1., 0.], |_| false);
        assert_eq!(pad.stick, [0, 255]);
        assert_eq!(pad.c_stick, [255, 128]);
        assert_eq!(pad.buttons, g::A | g::Z);
        assert_eq!(pad.triggers, [0, 128]);
        let pad = controller(b::L1 | b::R2, [0.; 2], [0.; 2], |key| {
            matches!(key, egui::Key::Q | egui::Key::K)
        });
        assert_eq!(pad.buttons, g::L | g::R);
        assert_eq!(pad.triggers, [255, 255]);
        assert_eq!(pad.c_stick, [128, 0]);
    }

    fn wait_for(mut condition: impl FnMut() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "GameCube worker timed out"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn gamecube_worker_saves_and_restores_while_paused() {
        let dir = std::env::temp_dir().join(format!("aes-gcn-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let game = dir.join("loop.dol");
        let mut dol = vec![0u8; 260];
        for (off, value) in [
            (0, 256u32),
            (0x48, 0x80003100),
            (0x90, 4),
            (0xe0, 0x80003100),
            (256, 0x48000000),
        ] {
            dol[off..off + 4].copy_from_slice(&value.to_be_bytes());
        }
        fs::write(&game, dol).unwrap();
        let shared = Arc::new(Shared::default());
        let state = shared.clone();
        let path = game.clone();
        let job = std::thread::spawn(move || run(&path, &state, false, None));
        wait_for(|| shared.loaded.load(Relaxed) || job.is_finished());
        assert!(!job.is_finished());
        shared.paused.store(true, Relaxed);
        *shared.request.lock().unwrap() = Some(psx::StateReq::Save(2));
        let result = || {
            wait_for(|| shared.notice.lock().unwrap().is_some() || job.is_finished());
            shared.notice.lock().unwrap().take().unwrap()
        };
        assert_eq!(result(), "State saved to slot 2");
        let file = psx::state_path(&game, 2);
        let bytes = fs::read(&file).unwrap();
        let (png, state) = psx::unpack_state(&bytes);
        assert!(png.unwrap().starts_with(b"\x89PNG"));
        assert!(!state.is_empty());
        let seq = shared.frames.lock().unwrap().seq;
        *shared.request.lock().unwrap() = Some(psx::StateReq::Load(2));
        assert_eq!(result(), "State loaded from slot 2");
        wait_for(|| shared.frames.lock().unwrap().seq > seq);
        shared.dump.store(true, Relaxed);
        let msg = result();
        let dump = PathBuf::from(msg.strip_prefix("GameCube dump saved to ").unwrap());
        assert_eq!(
            dump.parent(),
            Some(std::env::temp_dir().join("aes_gcn_dumps").as_path())
        );
        for file in ["frame.png", "core.state", "efb.png", "depth.png"] {
            assert!(dump.join(file).is_file());
        }
        shared.stop.store(true, Relaxed);
        job.join().unwrap().unwrap();
        fs::remove_dir_all(dump).unwrap();
        fs::remove_file(file).unwrap();
        fs::remove_file(game).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn unreadable_gamecube_disc_keeps_the_embedded_error() {
        let game = std::env::temp_dir().join(format!("aes-missing-{}.nkit.iso", std::process::id()));
        let mut emu = super::super::EmuView::new();
        emu.loaded_key = Some(super::super::GCN_SECTION.into());
        emu.launch(&crate::settings::Emulation::default(), &game);
        assert!(emu.embedded_fallback.is_none());
        let session = emu.launch_rx.take().unwrap()
            .recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        let super::super::Session::Gcn(s) = session else { panic!("wrong handler") };
        wait_for(|| s.finished());
        assert!(s.load_error().unwrap().contains("AruanGCX"));
    }

    #[test]
    #[ignore = "requires AES_GCN_GAME and a GPU"]
    fn gamecube_disc_through_default_handler() {
        let _gpu_guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
        let game = PathBuf::from(std::env::var_os("AES_GCN_GAME").unwrap());
        let mut emu = super::super::EmuView::new();
        emu.loaded_key = Some(super::super::GCN_SECTION.into());
        emu.launch(&crate::settings::Emulation::default(), &game);
        assert!(emu.embedded_fallback.is_none());
        let session = emu
            .launch_rx
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        let super::super::Session::Gcn(s) = session else {
            panic!("wrong handler")
        };
        let mut opts = RenderOpts::default();
        for scale in [1, 4] {
            opts.gcn_upscale = scale;
            s.configure(&opts);
            let start = Instant::now();
            let first = s.frames().lock().unwrap().seq;
            loop {
                assert!(!s.finished(), "{:?}", s.load_error());
                {
                    let f = s.frames().lock().unwrap();
                    if f.seq >= first + 12
                        && s.gpu_active()
                        && s.active_upscale() == u32::from(scale)
                        && f.w >= 512 * scale as usize
                        && f.rgba
                            .chunks_exact(4)
                            .step_by(101)
                            .any(|p| p[..3].iter().any(|&v| v > 48))
                    {
                        eprintln!(
                            "AruanGCX GPU {scale}x: {}x{}, {} presentations after {:?}",
                            f.w,
                            f.h,
                            f.seq,
                            start.elapsed()
                        );
                        break;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(150),
                        "no visible {scale}x GPU frame, seq={}, {}x{}, gpu={}",
                        f.seq,
                        f.w,
                        f.h,
                        s.gpu_active()
                    );
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        if let Some(message) = s.take_state_msg() {
            eprintln!("GameCube startup: {message}");
        }
        s.stop();
        wait_for(|| s.finished());
        assert!(s.shared.error.lock().unwrap().is_none());
    }
}
