//! Native AruanBox session. A stalled or unsupported guest reports its
//! last instruction and kernel activity instead of publishing blank frames.
//! Discs that start from the firmware are drawn by the graphics card, which
//! hands its pictures to the window without a way through the memory.
mod gpu;
pub(super) mod system;
mod texture;
#[cfg(windows)]
use super::gcn::Display;
use super::{CoreRenderer, n3ds::ScaleCtl, psx, wgc, xenia};
use aruanbox::{Event, Xbox, firmware::Video};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Shared {
    frames: Arc<Mutex<wgc::FrameSlot>>,
    gpu: Arc<wgc::GpuState>,
    render: Arc<wgc::RenderShared>,
    error: Mutex<Option<String>>,
    req: Mutex<Option<psx::StateReq>>,
    msg: Mutex<Option<String>>,
    paused: AtomicBool,
    stop: AtomicBool,
    dump: AtomicBool,
    visible: AtomicBool,
    accelerated: AtomicBool,
    /// Picture that waits for the window
    texture: Arc<Mutex<Option<Arc<wgpu::Texture>>>>,
    /// The graphics card does all of the drawing.
    card: AtomicBool,
    /// Resolution setting, 0 for automatic, and the one in use
    upscale: AtomicU8,
    active: AtomicU8,
    /// Filter for artwork
    filter: AtomicU8,
    /// 60 fps in games made for 30
    sixty: AtomicBool,
    steps: AtomicU64,
    input: AtomicU64,
}
pub struct Session {
    pub game: PathBuf,
    pub gamepad: psx::Gamepad,
    shared: Arc<Shared>,
    slot: AtomicU8,
    /// The game keeps its speed with 60 fps.
    sixty: bool,
    worker: thread::JoinHandle<()>,
}
impl Session {
    pub fn start(
        game: &Path,
        startup: system::Startup,
        device: Option<(wgpu::Device, wgpu::Queue)>,
    ) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let g = game.to_owned();
        shared.input.store(0x80808080_00000000, Relaxed);
        let sixty = matches!(startup, system::Startup::Firmware(_)) && aruanbox::firmware::doubles(game);
        let worker = thread::Builder::new()
            .name("aes-xbox".into())
            .stack_size(8 << 20)
            .spawn(move || {
                let result = match startup {
                    system::Startup::Direct(disk) => run(&g, disk, &s, device),
                    system::Startup::Firmware(files) => play(&files, &g, &s, device),
                };
                if let Err(e) = result {
                    xenia::session_log(&format!("AruanBox · {e}"));
                    *s.error.lock().unwrap() = Some(format!("AruanBox · {e}"));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            game: game.to_owned(),
            gamepad: psx::Gamepad::new(),
            shared,
            slot: AtomicU8::new(1),
            sixty,
            worker,
        })
    }
    pub fn load_error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone().or_else(|| {
            (self.finished() && !self.loaded() && !self.shared.stop.load(Relaxed))
                .then(|| "AruanBox stopped before video initialization".into())
        })
    }
    pub fn loaded(&self) -> bool {
        self.shared.visible.load(Relaxed)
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
    pub fn frames(&self) -> &Arc<Mutex<wgc::FrameSlot>> {
        &self.shared.frames
    }
    pub fn gpu_state(&self) -> &Arc<wgc::GpuState> {
        &self.shared.gpu
    }
    // Called with the frame slot locked, so the sequence and texture agree.
    pub fn take_texture(&self) -> Option<Arc<wgpu::Texture>> {
        self.shared.texture.lock().unwrap().take()
    }
    pub fn set_upscale(&self, n: u8) {
        self.shared.upscale.store(n.min(8), Relaxed)
    }
    pub fn set_filter(&self, n: u8) {
        self.shared.filter.store(n.min(4), Relaxed)
    }
    pub fn set_sixty(&self, on: bool) {
        self.shared.sixty.store(on, Relaxed)
    }
    /// Whether this game offers 60 fps instead of 30.
    pub fn offers_sixty(&self) -> bool {
        self.sixty
    }
    pub fn active_upscale(&self) -> u32 {
        self.shared.active.load(Relaxed).max(1).into()
    }
    pub fn gpu_active(&self) -> bool {
        self.shared.card.load(Relaxed)
    }
    pub fn renderer(&self) -> CoreRenderer {
        if self.gpu_active() {
            return CoreRenderer::Gpu;
        }
        if self.shared.accelerated.load(Relaxed) {
            CoreRenderer::Mixed
        } else {
            CoreRenderer::Cpu
        }
    }
    pub fn render(&self) -> &Arc<wgc::RenderShared> {
        &self.shared.render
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
    pub fn quick_slot(&self) -> u8 {
        self.slot.load(Relaxed)
    }
    pub fn set_quick_slot(&self, n: u8) {
        self.slot.store(n.clamp(1, psx::STATE_SLOTS), Relaxed)
    }
    pub fn state_age(&self, n: u8) -> Option<Duration> {
        std::fs::metadata(psx::state_path(&self.game, n))
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()
    }
    pub fn request_state(&self, req: psx::StateReq) {
        *self.shared.req.lock().unwrap() = Some(req)
    }
    pub fn take_state_msg(&self) -> Option<String> {
        self.shared.msg.lock().unwrap().take()
    }
    pub fn input(
        &mut self,
        ui: &mut eframe::egui::Ui,
        playing: bool,
        note: &mut Option<(String, Instant)>,
    ) {
        if let Some(n) = self.gamepad.pump() {
            *note = Some((n, Instant::now()))
        }
        let mut pad = 0x80808080_00000000u64;
        if playing {
            let (l, r) = self.gamepad.sticks();
            pad = u64::from(sticks(l, r)) << 32
                | u64::from(super::pad_keys(ui).0 | self.gamepad.dualshock_buttons());
            super::state_keys(ui, self, note);
            if ui.input(|i| i.key_pressed(eframe::egui::Key::F9)) {
                self.shared.dump.store(true, Relaxed)
            }
            super::consume_pad_keys(ui);
        }
        self.shared.input.store(pad, Relaxed)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop()
    }
}
/// One picture of the television
const FIELD: Duration = Duration::from_micros(16_683);

/// A console that starts with its firmware.
fn play(
    files: &aruanbox::firmware::Files,
    game: &Path,
    s: &Shared,
    device: Option<(wgpu::Device, wgpu::Queue)>,
) -> Result<(), String> {
    let mut view = Presenter::new(device);
    #[cfg(windows)]
    let mut window = view.device.as_ref().and_then(|d| Display::open_xbox(d.0.clone()));
    #[cfg(windows)]
    let card = window.as_ref().map(Display::renderer);
    #[cfg(not(windows))]
    let card = None;
    let video = match card.or_else(|| aruanbox::nv::render::open().ok()) {
        Some((device, queue)) => Video::Card(device, queue),
        None => Video::Software(view.device.as_ref().map(|dev| {
            Box::new(texture::Engine::new(dev)) as Box<dyn aruanbox::Rasterizer>
        })),
    };
    s.card.store(matches!(video, Video::Card(..)), Relaxed);
    // The core plays from a thread of its own, so a slow picture does not
    // interrupt the sound.
    view.open_audio(s);
    let queue = view.audio.clone();
    let sink: aruanbox::sound::Sink = Box::new(move |samples| queue_samples(&queue, samples));
    let mut states = States::default();
    // Most of the drawing grows on the card, not in the thread of the core.
    let mut scale = ScaleCtl::with_gpu_model(2, 0.05, 0.75);
    scale.set_max(8);
    let result = aruanbox::firmware::boot_rendered(files, game, &s.stop, video, Some(sink), &mut |event| {
        let rewind = states.reply(s, game, event.control);
        if rewind {
            view.audio.lock().unwrap().clear();
        }
        let native = event.frame.as_ref().map(|f| f.native);
        let mut shot = || match native {
            Some(native) => preview((event.grab)()?, native),
            None => picture(event.picture, event.triangles),
        };
        // The core also serves a request while the game rests.
        while !states.request(s, game, event.control, &mut shot)
            && !rewind
            && s.paused.load(Relaxed)
            && !s.stop.load(Relaxed)
        {
            view.audio.lock().unwrap().clear();
            thread::sleep(Duration::from_millis(12));
        }
        if s.stop.load(Relaxed) {
            return;
        }
        let pad = s.input.load(Relaxed);
        *event.pad = report(pad);
        let Some(frame) = event.frame else {
            if let Some((screen, data)) = event.picture {
                view.display(s, screen, data, event.triangles, rewind);
            }
            return;
        };
        scale.frame(frame.work, FIELD, false, Duration::ZERO);
        *event.scale = scale.pick(s.upscale.load(Relaxed).into(), true);
        *event.filter = s.filter.load(Relaxed);
        *event.doubled = s.sixty.load(Relaxed);
        s.active.store((frame.size[0] / frame.native[0].max(1)) as u8, Relaxed);
        #[cfg(windows)]
        if let Some(out) = &mut window {
            let (frames, lease) = (s.frames.clone(), s.texture.clone());
            let (size, native) = (frame.size, frame.native);
            let sent = out.enqueue(&frame.texture, None, None, move |texture| {
                let mut slot = frames.lock().unwrap();
                announce(&mut slot, size, native, rewind);
                slot.rgba.clear();
                *lease.lock().unwrap() = Some(texture);
            });
            if sent.is_ok() {
                s.gpu.arrived.fetch_add(1, Relaxed);
                s.visible.store(true, Relaxed);
                return;
            }
            window = None;
            *s.texture.lock().unwrap() = None;
        }
        if let Some((pixels, size)) = (event.grab)() {
            let mut slot = s.frames.lock().unwrap();
            announce(&mut slot, size, frame.native, rewind);
            slot.rgba = pixels;
            s.gpu.arrived.fetch_add(1, Relaxed);
            s.visible.store(true, Relaxed);
        }
    });
    #[cfg(windows)]
    if let Some(out) = &mut window {
        let _ = out.drain();
    }
    result
}
/// The sticks as four bytes. Up is a high value, as on the controller itself.
fn sticks(left: [f32; 2], right: [f32; 2]) -> u32 {
    let axes = [left[0], left[1], right[0], right[1]];
    u32::from_le_bytes(axes.map(|x| ((x.clamp(-1., 1.) * 127.).round() as i16 + 128) as u8))
}
/// What the controller tells the console.
fn report(pad: u64) -> [u8; 20] {
    let axes = ((pad >> 32) as u32).to_le_bytes();
    aruanbox::xid_report(pad as u16, axes.map(|x| (x as i16 - 128) * 256))
}
/// Size, shape and number of the next picture in the slot of the window.
fn announce(slot: &mut wgc::FrameSlot, size: [u32; 2], native: [u32; 2], rewind: bool) {
    let changed = (slot.w, slot.h) != (size[0] as usize, size[1] as usize);
    (slot.w, slot.h) = (size[0] as usize, size[1] as usize);
    slot.aspect = if native[0] >= 1280 { 16. / 9. } else { 4. / 3. };
    slot.direct = None;
    slot.picture_id = None;
    slot.seq += 1;
    if rewind || changed {
        slot.history_break = slot.seq;
    }
}
fn run(
    game: &Path,
    disk: Option<PathBuf>,
    s: &Shared,
    device: Option<(wgpu::Device, wgpu::Queue)>,
) -> Result<(), String> {
    let mut view = Presenter::new(device);
    let mut core = Xbox::open(game)?;
    if let Some(disk) = disk {
        core.mount_disk(&disk)?
    }
    let mut writer = psx::StateWriter::default();
    let mut clock = psx::Pacer::new();
    let mut pixels = vec![];
    let msg = |text| *s.msg.lock().unwrap() = Some(text);
    let report = |core: &Xbox| xenia::session_log(&format!("AruanBox {}", core.report()));
    report(&core);
    let mut restored = false;
    while !s.stop.load(Relaxed) {
        if let Some(action) = writer.take(&s.req, &s.msg) {
            match action {
                psx::StateReq::Save(n) => {
                    if let Some((screen, bytes)) = core.scanout() {
                        aruanbox::rgba(screen, bytes, &mut pixels);
                        aruanbox::composite(screen, &mut pixels, core.triangles());
                        let rgb = pixels
                            .chunks_exact(4)
                            .map(|p| u32::from_be_bytes([255, p[0], p[1], p[2]]))
                            .collect::<Vec<_>>();
                        if let Err(e) = core.save_state().and_then(|state| {
                            writer.save(game, n, move || {
                                (rgb, screen.w as usize, screen.h as usize, state)
                            })
                        }) {
                            msg(e)
                        }
                    }
                }
                psx::StateReq::Load(n) => match super::state_load::read(psx::state_path(game, n))
                    .map_err(|e| e.to_string())
                    .and_then(|v| core.load_state(psx::unpack_state(&v).1))
                {
                    Ok(()) => {
                        restored = true;
                        view.audio.lock().unwrap().clear();
                        clock.restart();
                        msg(psx::state_loaded(n))
                    }
                    Err(e) => msg(format!("Load state failed · {e}")),
                },
            }
        }
        if s.dump.swap(false, Relaxed) {
            let dir = std::env::temp_dir().join(format!(
                "AruanBox-{}-{}",
                std::process::id(),
                core.steps()
            ));
            let result = (|| -> Result<(), String> {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                std::fs::write(dir.join("report.txt"), core.report()).map_err(|e| e.to_string())?;
                std::fs::write(dir.join("core.state"), core.save_state()?)
                    .map_err(|e| e.to_string())
            })();
            msg(result.map_or_else(|e| e, |_| format!("Debug dump · {}", dir.display())));
        }
        if !restored {
            if s.paused.load(Relaxed) {
                view.audio.lock().unwrap().clear();
                clock.restart();
                thread::sleep(Duration::from_millis(12));
                continue;
            }
            let pad = s.input.load(Relaxed);
            core.set_input(
                pad as u16,
                ((pad >> 32) as u32)
                    .to_le_bytes()
                    .map(|x| ((x as i16) - 128) * 256),
            );
            let event = core.run(65536);
            s.steps.store(core.steps(), Relaxed);
            if !s.visible.load(Relaxed) && core.steps() > 450_000_000 {
                report(&core);
                return Err(
                    "No video after 450M guest steps. This disc is not yet supported.".into(),
                );
            }
            match event {
                Err(e) => {
                    report(&core);
                    return Err(e);
                }
                Ok(Event::Exit(0)) if s.visible.load(Relaxed) => return Ok(()),
                Ok(Event::Exit(code)) => {
                    report(&core);
                    return Err(format!("Guest exit {code}"));
                }
                Ok(Event::Budget) => continue,
                Ok(Event::VBlank) => {}
            }
            view.samples(s, core.audio());
            let pace = clock.next(60.);
            thread::sleep(pace.wait);
            if !pace.show {
                continue;
            }
        }
        let rewind = std::mem::take(&mut restored);
        let Some((screen, data)) = core.scanout() else {
            continue;
        };
        view.display(s, screen, data, core.triangles(), rewind);
    }
    Ok(())
}

type Picture = (Vec<u32>, usize, usize);
fn picture(
    shown: Option<(aruanbox::Screen, &[u8])>,
    triangles: &[[aruanbox::Vertex; 3]],
) -> Option<Picture> {
    let (screen, bytes) = shown?;
    let mut pixels = vec![];
    aruanbox::rgba(screen, bytes, &mut pixels);
    aruanbox::composite(screen, &mut pixels, triangles);
    let rgb = pixels
        .chunks_exact(4)
        .map(|p| u32::from_be_bytes([255, p[0], p[1], p[2]]))
        .collect();
    Some((rgb, screen.w as usize, screen.h as usize))
}

/// A picture of the graphics card in the size of the console.
fn preview((rgba, [w, h]): (Vec<u8>, [u32; 2]), native: [u32; 2]) -> Option<Picture> {
    let k = (w / native[0].max(1)).max(1) as usize;
    let (w, h) = (w as usize, h as usize);
    let small = [w / k, h / k];
    let mut out = Vec::with_capacity(small[0] * small[1]);
    for y in 0..small[1] {
        for x in 0..small[0] {
            let mut sum = [0u32; 3];
            for row in 0..k {
                let at = ((y * k + row) * w + x * k) * 4;
                for p in rgba.get(at..at + k * 4)?.chunks_exact(4) {
                    for (s, v) in sum.iter_mut().zip(p) {
                        *s += u32::from(*v);
                    }
                }
            }
            let [r, g, b] = sum.map(|s| (s / (k * k) as u32) as u8);
            out.push(u32::from_be_bytes([255, r, g, b]));
        }
    }
    Some((out, small[0], small[1]))
}

/// Savestates and debug dumps of a console that starts with its firmware.
/// The core prepares them between two instructions of the game.
#[derive(Default)]
struct States {
    writer: psx::StateWriter,
    work: Option<Work>,
}
enum Work {
    Save(u8, Picture),
    Load(u8),
    Dump(Option<Picture>),
}
impl States {
    /// Hands the next request to the core. True while the core works on one.
    fn request(
        &mut self,
        s: &Shared,
        game: &Path,
        control: &mut aruanbox::firmware::Control,
        shot: &mut dyn FnMut() -> Option<Picture>,
    ) -> bool {
        if self.work.is_some() {
            return true;
        }
        let msg = |text| *s.msg.lock().unwrap() = Some(text);
        match self.writer.take(&s.req, &s.msg) {
            Some(psx::StateReq::Save(n)) => {
                control.save = true;
                self.work = Some(Work::Save(n, shot().unwrap_or_default()));
            }
            Some(psx::StateReq::Load(n)) => match super::state_load::read(psx::state_path(game, n)) {
                Ok(file) => {
                    control.load = Some(psx::unpack_state(&file).1.to_vec());
                    self.work = Some(Work::Load(n));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => msg(psx::state_empty(n)),
                Err(e) => msg(format!("Load state failed · {e}")),
            },
            None if s.dump.swap(false, Relaxed) => {
                msg("Saving debug dump…".into());
                control.dump = true;
                self.work = Some(Work::Dump(shot()));
            }
            None => {}
        }
        self.work.is_some()
    }
    /// Takes the result of the core. True after the game went to a state.
    fn reply(
        &mut self,
        s: &Shared,
        game: &Path,
        control: &mut aruanbox::firmware::Control,
    ) -> bool {
        use aruanbox::firmware::Reply;
        let Some(reply) = control.reply.take() else {
            return false;
        };
        let msg = |text| *s.msg.lock().unwrap() = Some(text);
        match (reply, self.work.take()) {
            (Reply::Saved(Ok(state)), Some(Work::Save(n, (rgb, w, h)))) => {
                if let Err(e) = self.writer.save(game, n, move || (rgb, w, h, state)) {
                    msg(e)
                }
            }
            (Reply::Saved(Err(e)), _) => msg(format!("Save state failed · {e}")),
            (Reply::Loaded(Ok(())), Some(Work::Load(n))) => {
                msg(psx::state_loaded(n));
                return true;
            }
            (Reply::Loaded(Err(e)), _) => msg(format!("Load state failed · {e}")),
            (Reply::Dumped(result), work) => {
                let shown = match work {
                    Some(Work::Dump(p)) => p,
                    _ => None,
                };
                let result = result.and_then(|d| write_dump(game, d, shown).map_err(|e| e.to_string()));
                msg(match result {
                    Ok(dir) => format!("Debug dump · {}", dir.display()),
                    Err(e) => format!("Debug dump failed · {e}"),
                })
            }
            _ => {}
        }
        false
    }
}
/// F9 writes `%TEMP%/aes_xbox_dumps/<game>_<unix time>/`: the picture, the
/// states around about one picture, its graphics commands and a report.
fn write_dump(
    game: &Path,
    dump: aruanbox::firmware::Dump,
    shown: Option<Picture>,
) -> std::io::Result<PathBuf> {
    let stem = game
        .file_stem()
        .map_or("game".into(), |s| s.to_string_lossy().into_owned());
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = std::env::temp_dir()
        .join("aes_xbox_dumps")
        .join(format!("{stem}_{secs}"));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("core.state"), dump.before)?;
    std::fs::write(dir.join("after.state"), dump.after)?;
    std::fs::write(dir.join("commands.bin"), dump.commands)?;
    std::fs::write(dir.join("report.txt"), format!("game: {}\n{}", game.display(), dump.report))?;
    if let Some(png) = shown.and_then(|(rgb, w, h)| psx::encode_png(&rgb, w, h)) {
        std::fs::write(dir.join("frame.png"), png)?;
    }
    Ok(dir)
}

fn queue_samples(queue: &psx::AudioQueue, samples: &[i16]) {
    let mut q = queue.lock().unwrap();
    q.extend(samples.chunks_exact(2).map(|p| (p[0], p[1])));
    let cut = q.len().saturating_sub(7200);
    q.drain(..cut);
}

// Firmware and direct startup publish through the same GPU and sound queues.
struct Presenter {
    device: Option<(wgpu::Device, wgpu::Queue)>,
    raster: Option<gpu::Raster>,
    audio: psx::AudioQueue,
    stream: Option<cpal::Stream>,
    tried: bool,
    pixels: Vec<u8>,
}
impl Presenter {
    fn new(device: Option<(wgpu::Device, wgpu::Queue)>) -> Self {
        Self {
            device,
            raster: None,
            audio: Default::default(),
            stream: None,
            tried: false,
            pixels: vec![],
        }
    }
    fn samples(&mut self, s: &Shared, samples: &[i16]) {
        if !samples.is_empty() {
            self.open_audio(s);
            if self.stream.is_some() {
                queue_samples(&self.audio, samples);
            }
        }
    }
    fn open_audio(&mut self, s: &Shared) {
        if !std::mem::replace(&mut self.tried, true) {
            self.stream = psx::start_buffered_audio(self.audio.clone(), 48000., 2400);
            if self.stream.is_none() {
                *s.msg.lock().unwrap() = Some("No audio output device".into())
            }
        }
    }
    fn display(
        &mut self,
        s: &Shared,
        screen: aruanbox::Screen,
        data: &[u8],
        triangles: &[[aruanbox::Vertex; 3]],
        rewind: bool,
    ) {
        if !s.visible.load(Relaxed) && triangles.is_empty() {
            // A mode set or a full-screen clear does not mean a game loaded.
            let stride = screen.bpp as usize;
            let n = stride.min(3);
            if data.chunks_exact(stride).all(|p| p[..n] == data[..n]) {
                return;
            }
        }
        let direct = self.device.as_ref().and_then(|gpu| {
            gpu::Raster::frame(&mut self.raster, gpu, screen, data, triangles).map(Arc::new)
        });
        if direct.is_none() {
            aruanbox::rgba(screen, data, &mut self.pixels);
            aruanbox::composite(screen, &mut self.pixels, triangles);
        }
        let mut slot = s.frames.lock().unwrap();
        slot.w = screen.w as usize;
        slot.h = screen.h as usize;
        slot.aspect = if screen.w >= 1280 { 16. / 9. } else { 4. / 3. };
        s.accelerated.store(direct.is_some(), Relaxed);
        if direct.is_none() {
            std::mem::swap(&mut self.pixels, &mut slot.rgba)
        } else {
            slot.rgba.clear()
        }
        slot.direct = direct;
        slot.seq += 1;
        if rewind {
            slot.history_break = slot.seq
        }
        s.gpu.arrived.fetch_add(1, Relaxed);
        s.visible.store(true, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn up_on_a_stick_is_up_on_the_controller() {
        let pad = report(u64::from(sticks([0.5, 1.], [-0.5, -1.])) << 32);
        let axis = |n: usize| i16::from_le_bytes([pad[12 + 2 * n], pad[13 + 2 * n]]);
        assert_eq!([0, 1, 2, 3].map(axis), [16384, 32512, -16384, -32512]);
    }
    #[test]
    fn previews_have_the_size_of_the_console() {
        // Two by one pixels, drawn at twice the size
        let row = [[8u8, 0, 0, 255], [16, 0, 0, 255], [0, 40, 0, 255], [0, 40, 80, 255]].concat();
        let (pixels, w, h) = preview((row.repeat(2), [4, 2]), [2, 1]).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(pixels, [0xff0c_0000, 0xff00_2828]);
    }
    #[test]
    fn a_new_size_or_a_state_ends_the_history_of_the_picture() {
        let mut slot = wgc::FrameSlot::default();
        announce(&mut slot, [640, 480], [640, 480], false);
        assert_eq!((slot.seq, slot.history_break), (1, 1));
        announce(&mut slot, [640, 480], [640, 480], false);
        assert_eq!((slot.seq, slot.history_break), (2, 1));
        announce(&mut slot, [640, 480], [640, 480], true);
        assert_eq!((slot.seq, slot.history_break), (3, 3));
    }
}
