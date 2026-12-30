//! AruanPSP runs in-process on its own thread. The core is linked into AES.
use super::{psx, wgc, xenia};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
struct Shared {
    frames: Arc<Mutex<wgc::FrameSlot>>,
    render: Arc<wgc::RenderShared>,
    gpu: Arc<wgc::GpuState>,
    slot: AtomicU32,
    request: Mutex<Option<psx::StateReq>>,
    notice: Mutex<Option<String>>,
    dump: AtomicBool,
    hardware: AtomicBool,
    scale: AtomicU32,
    smooth_2d: AtomicBool,
    active: AtomicU32,
    input: AtomicU32,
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
fn input(bits: u16, [x, y]: [f32; 2]) -> u32 {
    // A circular host stick rarely hits the PSP byte endpoints, especially
    // diagonally. Preserve fine movement, then blend toward the outer edge
    // along the same direction. Some games require exactly 0 or 255 to run.
    let radius = x.hypot(y);
    let gain = if radius > 0.6 {
        let blend = ((radius - 0.6) / 0.3).min(1.);
        1. + blend * (x.abs().max(y.abs()).recip() - 1.)
    } else {
        1.
    };
    let axis = |v: f32| ((1. + (v * gain).clamp(-1., 1.)) * 127.5).round() as u32;
    u32::from((bits & 0xf0f9) | ((bits >> 2) & 0x300)) | axis(x) << 16 | axis(-y) << 24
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

    pub fn start(game: &Path, display: Option<(wgpu::Device, wgpu::Queue)>) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        let state = shared.clone();
        shared.input.store(input(0, [0.; 2]), Relaxed);
        let path = game.to_owned();
        let worker = std::thread::Builder::new()
            .name("aes-psp".into())
            .spawn(move || {
                if let Err(e) = run(&path, &state, display) {
                    *state.error.lock().unwrap() = Some(format!("AruanPSP: {e}"))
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
    pub fn pad(&self, bits: u16, stick: [f32; 2]) {
        self.shared.input.store(input(bits, stick), Relaxed)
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
    pub fn set_upscale(&self, value: u8) {
        self.shared.scale.store(u32::from(value.min(4)), Relaxed);
    }
    pub fn set_2d_texture_smoothing(&self, enabled: bool) {
        self.shared.smooth_2d.store(enabled, Relaxed);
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

fn publish_rgba(
    s: &Shared,
    pixels: &mut Vec<u8>,
    w: usize,
    h: usize,
    rgb: &mut Vec<u32>,
    scratch: &mut Vec<u8>,
) {
    if s.render.brightness.load(Relaxed) == 1f32.to_bits()
        && s.render.saturation.load(Relaxed) == 1f32.to_bits()
        && s.render.tint.load(Relaxed) == 0xffffff
    {
        let mut slot = s.frames.lock().unwrap_or_else(|e| e.into_inner());
        slot.w = w;
        slot.h = h;
        slot.direct = None;
        slot.aspect = 480. / 272.;
        std::mem::swap(pixels, &mut slot.rgba);
        slot.seq += 1;
    } else {
        rgb.clear();
        rgb.extend(
            pixels
                .chunks_exact(4)
                .map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]])),
        );
        psx::publish_frame(&s.frames, &s.render, rgb, w, h, scratch, 480. / 272.);
    }
}

#[test]
fn psp_publishes_native_rgba_without_color_conversion() {
    let state = Shared::default();
    let mut rgb = vec![];
    let mut pixels = vec![17, 83, 192, 255];
    let buffer = pixels.as_ptr();
    publish_rgba(&state, &mut pixels, 1, 1, &mut rgb, &mut Vec::new());
    assert!(rgb.is_empty());
    let frame = state.frames.lock().unwrap();
    assert_eq!(frame.rgba, [17, 83, 192, 255]);
    assert_eq!(frame.rgba.as_ptr(), buffer);
}

fn picture(s: &Shared) -> (Vec<u32>, usize, usize) {
    let slot = s.frames.lock().unwrap();
    let pixels = slot
        .rgba
        .chunks_exact(4)
        .map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]]))
        .collect();
    if slot.direct.is_some() {
        (pixels, 480, 272)
    } else {
        (pixels, slot.w, slot.h)
    }
}

fn run(game_path: &Path, s: &Shared, display: Option<(wgpu::Device, wgpu::Queue)>) -> Result<(), String> {
    let mut core = aruanpsp::Session::open(game_path).map_err(|e| e.to_string())?;
    if let Some((device, queue)) = display {
        core.attach_display(&device, &queue).map_err(|e| e.to_string())?;
    }
    let mut requested = u32::MAX;
    let mut writer = psx::StateWriter::default();
    let audio: psx::AudioQueue = Default::default();
    let _stream = psx::start_buffered_audio(audio.clone(), 44100., 2940);
    let (mut rgb, mut scratch) = (Vec::new(), Vec::new());
    let mut pacer = aruanpsp::FramePacer::default();
    let mut idle = Duration::ZERO;
    while !s.stop.load(Relaxed) {
        if let Some(req) = writer.take(&s.request, &s.notice) {
            let notice = match req {
                psx::StateReq::Save(n) => match core.save().map_err(|e| e.to_string()) {
                    Ok(bytes) => {
                        let (px, w, h) = picture(s);
                        writer.save(game_path, n, move || (px, w, h, bytes)).err()
                    }
                    Err(e) => Some(format!("Save state failed: {e}")),
                },
                psx::StateReq::Load(n) if psx::quick_missing(game_path, n) => {
                    Some(psx::state_empty(n))
                }
                psx::StateReq::Load(n) => Some(
                    match super::state_load::read(psx::state_path(game_path, n))
                        .map_err(|e| e.to_string())
                        .and_then(|bytes| core.restore(psx::unpack_state(&bytes).1).map_err(|e| e.to_string()))
                    {
                        Ok(_) => {
                            audio.lock().unwrap().clear();
                            idle = Duration::ZERO;
                            super::psx::state_loaded(n)
                        }
                        Err(e) => format!("Load state failed: {e}"),
                    },
                ),
            };
            if let Some(msg) = notice {
                *s.notice.lock().unwrap() = Some(msg);
            }
            pacer = aruanpsp::FramePacer::default();
        }
        if s.dump.swap(false, Relaxed) {
            let result = (|| -> Result<_, String> {
                let report = core.report();
                let bytes = core.save().map_err(|e| e.to_string())?;
                let (px, w, h) = picture(s);
                let dir = std::env::temp_dir().join("aes_psp_dumps").join(format!(
                    "{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                ));
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                std::fs::write(dir.join("report.txt"), report).map_err(|e| e.to_string())?;
                std::fs::write(dir.join("core.state"), bytes).map_err(|e| e.to_string())?;
                if let Some(png) = psx::encode_png(&px, w, h) {
                    std::fs::write(dir.join("frame.png"), png).map_err(|e| e.to_string())?;
                }
                Ok(dir)
            })();
            *s.notice.lock().unwrap() = Some(match result {
                Ok(dir) => format!("PSP dump saved to {}", dir.display()),
                Err(e) => format!("Dump failed: {e}"),
            });
            pacer = aruanpsp::FramePacer::default();
        }
        if s.paused.load(Relaxed) {
            audio.lock().unwrap().clear();
            std::thread::sleep(Duration::from_millis(10));
            pacer = aruanpsp::FramePacer::default();
            continue;
        }
        let started = Instant::now();
        let next = s.scale.load(Relaxed);
        if next != requested {
            core.set_scale(next);
            requested = next;
        }
        core.set_2d_texture_smoothing(s.smooth_2d.load(Relaxed));
        let (code, w, h, count) = core.step(s.input.load(Relaxed)).map_err(|e| e.to_string())?;
        match code {
            2 if !s.loaded.load(Relaxed) => {
                return Err("Guest exited before displaying a frame".into());
            }
            2 => break,
            0 | 1 | 3 => {}
            _ => return Err("Invalid step result".into()),
        }
        if count > 0 {
            let mut q = audio.lock().unwrap();
            if q.len() < 8192 {
                q.extend(core.audio()[..count].iter().map(|&[l, r]| (l, r)))
            }
        }
        // Pace completed frames. Starting the next step immediately after
        // publication gives a heavy draw time to finish after a cheap repeat.
        if matches!(code, 1 | 3) {
            pacer.wait_tick(code == 3);
        }
        if w > 0 && h > 0 {
            if let Some(frame) = core.take_display() {
                let mut slot = s.frames.lock().unwrap_or_else(|e| e.into_inner());
                slot.publish_direct(frame, w, h);
                slot.aspect = 480. / 272.;
                // Retain the native VRAM image for state previews and dumps.
                std::mem::swap(core.pixels_mut(), &mut slot.rgba);
            } else {
                publish_rgba(s, core.pixels_mut(), w, h, &mut rgb, &mut scratch);
            }
            s.hardware.store(core.gpu_active(), Relaxed);
            s.active.store(w as u32 / 480, Relaxed);
            s.loaded.store(true, Relaxed);
            idle = Duration::ZERO;
        } else if code == 3 && s.loaded.load(Relaxed) {
            idle = Duration::ZERO;
        } else {
            idle += started.elapsed().max(if code == 1 {
                Duration::from_millis(16)
            } else {
                Duration::ZERO
            });
            if idle > Duration::from_secs(12) {
                return Err("No display output for 12 seconds".into());
            }
        }
    }
    Ok(())
}

#[test]
fn psp_stick_reaches_edges_without_losing_walk_control() {
    assert_eq!(input(0, [0., 0.5]), 0x40800000);
    assert_eq!(input(0, [0., 0.93]), 0x00800000);
    assert_eq!(input(0, [0., -0.99]), 0xff800000);
    assert_eq!(input(0, [-0.7, 0.7]), 0);
    assert_eq!(input(0, [0.46, 0.92]), 0x00bf0000);
    for step in 0..100 {
        let y = step as f32 / 100.;
        assert!(input(0, [0., y]) >= input(0, [0., y + 0.01]));
    }
}

#[test]
fn psp_input_maps_shoulders_and_analog() {
    use aruanpsx::buttons as b;
    assert_eq!(input(b::CROSS | b::L1 | b::R1, [1., 1.]), 0x00ff4300);
    assert_eq!(input(0, [0.; 2]), 0x80800000);
}
#[test]
#[ignore = "requires PSP_TEST_ELF"]
fn psp_presents_guest_frame() {
    let path = std::env::var_os("PSP_TEST_ELF").unwrap();
    let game = std::env::temp_dir().join(format!(
        "psp-{}-{}.elf",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::copy(path, &game).unwrap();
    let session = Session::start(&game, None).unwrap();
    let start = Instant::now();
    while !session.loaded() && !session.finished() && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(session.loaded(), "{:?}", session.load_error());
    session.set_paused(true);
    let notice = || {
        let start = Instant::now();
        loop {
            if let Some(msg) = session.take_state_msg() {
                break msg;
            }
            assert!(start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    session.request_state(psx::StateReq::Save(2));
    assert_eq!(notice(), "State saved to slot 2");
    assert!(session.state_age(2).is_some());
    let slot = psx::state_path(&game, 2);
    assert!(
        psx::unpack_state(&std::fs::read(&slot).unwrap())
            .1
            .starts_with(b"ARPSP001")
    );
    session.request_state(psx::StateReq::Load(2));
    assert_eq!(notice(), "State loaded from slot 2");
    session.request_dump();
    let msg = notice();
    let dir = Path::new(msg.strip_prefix("PSP dump saved to ").expect(&msg));
    for name in ["core.state", "frame.png", "report.txt"] {
        assert!(dir.join(name).is_file());
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
    session.stop();
    std::fs::remove_file(slot).unwrap();
    std::fs::remove_file(game).unwrap();
    assert!(session.load_error().is_none());
}

#[test]
#[ignore = "requires PSP_TEST_IMAGE, PSP_TEST_SLOT, GPU and an audio device"]
fn psp_realtime_playback() {
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(result) = future.as_mut().poll(&mut cx) {
                return result;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let path = PathBuf::from(std::env::var_os("PSP_TEST_IMAGE").unwrap());
    let slot = std::env::var("PSP_TEST_SLOT").unwrap().parse().unwrap();
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    #[cfg(windows)]
    { desc.backends = wgpu::Backends::DX12; }
    let instance = wgpu::Instance::new(desc);
    let adapter = block_on(instance.request_adapter(&Default::default())).unwrap();
    let display = block_on(adapter.request_device(&Default::default())).unwrap();
    let mut core = aruanpsp::Session::open(&path).unwrap();
    core.attach_display(&display.0, &display.1).unwrap();
    core.set_scale(4);
    let bytes = std::fs::read(psx::state_path(&path, slot)).unwrap();
    core.restore(psx::unpack_state(&bytes).1).unwrap();
    let audio: psx::AudioQueue = Default::default();
    let _stream = psx::start_buffered_audio(audio.clone(), 44100., 2940).unwrap();
    psx::AUDIO_UNDERRUNS.store(0, Relaxed);
    let start = Instant::now();
    let mut pacer = aruanpsp::FramePacer::default();
    let (mut ticks, mut frames, mut dropped) = (0, 0, 0);
    while ticks < 480 {
        let (code, w, _, n) = core.step(0x80800000 | if ticks % 40 < 8 { 0x8000 } else { 0 }).unwrap();
        assert_ne!(code, 2);
        if n > 0 {
            let mut q = audio.lock().unwrap();
            if q.len() < 8192 {
                q.extend(core.audio()[..n].iter().map(|&[l,r]| (l,r)));
            } else {
                dropped += n;
            }
        }
        if matches!(code, 1 | 3) {
            pacer.wait_tick(code == 3);
            ticks += 1;
        }
        if w != 0 { frames += 1; core.take_display(); }
    }
    let underruns = psx::AUDIO_UNDERRUNS.load(Relaxed);
    println!("{ticks} ticks, {frames} presentations in {:?}, {underruns} underruns, {dropped} dropped samples", start.elapsed());
    assert_eq!((underruns, dropped), (0, 0));
}
