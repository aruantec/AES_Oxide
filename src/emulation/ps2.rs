//! AruanPS2 runs in-process on its own thread. The core is linked into AES.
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
    render: Arc<wgc::RenderShared>,
    gpu: Arc<wgc::GpuState>,
    slot: AtomicU32,
    request: Mutex<Option<psx::StateReq>>,
    notice: Mutex<Option<String>>,
    dump: AtomicBool,
    hardware: AtomicBool,
    scale: AtomicU32,
    active_scale: AtomicU32,
    input: AtomicU64,
    paused: AtomicBool,
    stop: AtomicBool,
    loaded: AtomicBool,
    error: Mutex<Option<String>>,
}

// Reduce resolution only for persistent GPU stalls. CPU-heavy fields
// alone cannot justify throwing away image detail.
#[derive(Default)]
struct AutoScale {
    level: u32,
    samples: u32,
    stalls: u32,
    spare: u32,
}

impl AutoScale {
    fn record(&mut self, elapsed: u64, wait: u64, budget: u64) {
        self.samples += 1;
        self.stalls += u32::from(elapsed > budget && wait > budget / 5);
        self.spare += u32::from(elapsed < budget * 4 / 5 && wait < budget / 20);
        if self.samples == 120 && self.stalls >= 80 {
            *self = Self { level: self.level.saturating_sub(1).max(1), ..Self::default() };
        } else if self.samples == 360 {
            let level = if self.spare >= 330 { (self.level + 1).min(4) } else { self.level };
            *self = Self { level, ..Self::default() };
        }
    }
}

pub struct Session {
    pub game: PathBuf,
    pub gamepad: psx::Gamepad,
    shared: Arc<Shared>,
    worker: std::thread::JoinHandle<()>,
}

fn root() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("aes-ps2-test-{}", std::process::id())));
    }
    crate::settings::data_root().map(|p| p.join("Emulators/PS2/AruanPS2"))
}

pub fn bios_dir() -> Option<PathBuf> {
    root().map(|p| p.join("bios"))
}

const BUILTIN: &str = "<built-in>";

fn dumps(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(files) = std::fs::read_dir(dir) {
        for entry in files.flatten() {
            if entry.metadata().is_ok_and(|m| m.is_file() && m.len() == bios::BIOS_SIZE as u64)
                && let Ok(name) = entry.file_name().into_string()
                && std::fs::read(entry.path()).is_ok_and(|data| bios::identify(&data).is_ok())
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
    let auto = files.first().map(String::as_str).unwrap_or("Built-in startup");
    let mut options = vec![(format!("Auto ({auto})"), String::new()),
                           ("Built-in startup".into(), BUILTIN.into())];
    options.extend(files.into_iter().map(|f| (f.clone(), f)));
    options
}

// Keep snapshots off read-only disc folders and distinguish duplicate filenames.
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

fn boot(game: &Path, dir: &Path, choice: &str, language: u8) -> Result<Ps2, String> {
    let prefs = system_preferences().with_language(language);
    let folder = dir.join("bios");
    let file = match choice {
        BUILTIN => None,
        "" => dumps(&folder).into_iter().next(),
        name if Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name) => Some(name.to_string()),
        _ => return Err("Choose a BIOS from the AruanPS2 BIOS folder".into()),
    };
    let mut core = if let Some(name) = file {
        let mut files = BiosFiles::load(&folder.join(&name))
            .map_err(|e| format!("Cannot load {name}: {e}. Select another PS2 BIOS or Clear."))?;
        files.saves = Some(dir.join("saves"));
        files.set_clock(clock());
        let modern = matches!(files.info.region, bios::Region::America | bios::Region::Europe);
        let mut machine = Ps2::load_with_bios(Some(game), files)?;
        if modern {
            prefs.apply(&mut machine.bus.cdvd);
        }
        machine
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
    if !choice.is_empty() || !core.needs_disc_loader() { return Ok(false); }
    flush(core, &dir.join("saves"))?;
    let next = boot(game, dir, BUILTIN, language)?;
    core.replace_machine(next);
    Ok(true)
}

// Auto states can belong to either side of the firmware transition.
// Validate the alternate machine completely before replacing the live one.
fn restore(core: &mut Ps2, choice: &str, language: u8, game: &Path, dir: &Path, data: &[u8]) -> Result<(), String> {
    match core.load_state(data) {
        Err(original) if choice.is_empty() => {
            let other = if core.real_bios() { BUILTIN } else { "" };
            let mut next = boot(game, dir, other, language)?;
            if next.real_bios() == core.real_bios() || next.load_state(data).is_err() {
                return Err(original);
            }
            core.replace_machine(next);
            Ok(())
        }
        result => result,
    }
}

fn flush(core: &mut Ps2, saves: &Path) -> Result<(), String> {
    core.save_bios_settings(saves, clock())?;
    if let Some(slot) = core.iop.as_real().and_then(|iop| iop.hw.sio2.cards[0].as_mut())
        && slot.card.take_dirty()
    {
        slot.card.save(&saves.join("slot1.ps2"))?;
    }
    Ok(())
}

fn input(bits: u16, [lx, ly]: [f32; 2], [rx, ry]: [f32; 2]) -> u64 {
    let axis = |v: f32| ((v.clamp(-1., 1.) + 1.) * 127.5).round() as u8;
    let [lo, hi] = bits.to_le_bytes();
    u64::from_le_bytes([lo, hi, axis(lx), axis(-ly), axis(rx), axis(-ry), 0, 0])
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
        std::fs::metadata(psx::state_path(&state_base(&root()?, &self.game), n))
            .and_then(|m| m.modified())
            .ok()
            .map(|t| t.elapsed().unwrap_or_default())
    }
    pub fn request_dump(&self) {
        self.shared.dump.store(true, Relaxed);
    }

    pub fn start(game: &Path, bios: Option<String>, language: u8, display: Option<(wgpu::Device,wgpu::Queue)>) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        let state = shared.clone();
        shared.input.store(input(0, [0.; 2], [0.; 2]), Relaxed);
        let path = game.to_owned();
        let worker = std::thread::Builder::new()
            .name("aes-ps2".into())
            .stack_size(16 << 20)
            .spawn(move || {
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
    pub fn frames(&self) -> &Arc<Mutex<wgc::FrameSlot>> {
        &self.shared.frames
    }
    pub fn gpu_state(&self) -> &Arc<wgc::GpuState> {
        &self.shared.gpu
    }
    pub fn render(&self) -> &Arc<wgc::RenderShared> {
        &self.shared.render
    }
    pub fn active_upscale(&self) -> u32 {
        self.shared.active_scale.load(Relaxed).max(1)
    }
    pub fn set_upscale(&self, scale: u8) {
        self.shared.scale.store(u32::from(scale.min(4)), Relaxed);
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
struct DisplayUpload {
    device: wgpu::Device,
    queue: wgpu::Queue,
    buffers: Vec<Arc<wgpu::Buffer>>,
}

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

fn run(game: &Path, s: &Shared, choice: &str, language: u8, display: Option<(wgpu::Device,wgpu::Queue)>) -> Result<(), String> {
    let mut upload=display.map(|(device,queue)|DisplayUpload { device,queue,buffers:Vec::new() });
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
    core.set_detailed_profile(false);
    core.set_lazy_present(true);
    let mut auto = AutoScale::default();
    core.set_renderer_gpu(true);
    let mut previous = std::sync::Weak::<Vec<u32>>::new();
    let mut writer = psx::StateWriter::default();
    let audio: psx::AudioQueue = Default::default();
    let _stream = psx::start_buffered_audio(audio.clone(), 48000., 3200);
    let mut scratch = Vec::new();
    let mut deadline = Instant::now();
    let mut last_flush = deadline;
    while !s.stop.load(Relaxed) {
        if let Some(req) = writer.take(&s.request, &s.notice) {
            let msg = match req {
                psx::StateReq::Save(n) => {
                    let bytes = core.save_state();
                    let (px, w, h) = core.native_preview();
                    writer.save(&states, n, move || (px, w, h, bytes)).err()
                }
                psx::StateReq::Load(n) => Some(match std::fs::read(psx::state_path(&states, n))
                    .map_err(|e| e.to_string())
                    .and_then(|b| restore(&mut core, choice, language, game, &dir, psx::unpack_state(&b).1)) {
                    Ok(()) => {
                        audio.lock().unwrap().clear();
                        core.refresh_picture();
                        present(&core, s, &mut scratch, upload.as_mut());
                        format!("State loaded from slot {n}")
                    }
                    Err(e) => format!("Load state failed: {e}"),
                }),
            };
            if msg.is_some() {
                *s.notice.lock().unwrap() = msg;
            }
            deadline = Instant::now();
        }
        if s.dump.swap(false, Relaxed) {
            *s.notice.lock().unwrap() = Some(match core.write_dump(&std::env::temp_dir().join("aes_ps2_dumps")) {
                Ok(path) => format!("PS2 dump saved to {}", path.display()),
                Err(e) => format!("Dump failed: {e}"),
            });
        }
        if s.paused.load(Relaxed) {
            audio.lock().unwrap().clear();
            std::thread::sleep(Duration::from_millis(10));
            deadline = Instant::now();
            continue;
        }
        let [lo, hi, lx, ly, rx, ry, _, _] = s.input.load(Relaxed).to_le_bytes();
        core.set_pad(0, u16::from_le_bytes([lo, hi]), lx, ly, rx, ry);
        let selected = s.scale.load(Relaxed).min(4);
        let scale = if core.firmware_logo_active() { 1 } else if selected == 0 {
            if auto.level == 0 { auto.level = 4; }
            auto.level
        } else {
            auto = AutoScale::default();
            selected
        };
        if scale != core.scale() {
            core.set_scale(scale);
        }
        core.run_frame();
        s.active_scale.store(core.active_scale(), Relaxed);
        let profile = core.take_profile();
        if selected == 0 && core.gpu_active() && !core.firmware_logo_active() {
            auto.record(profile.total, profile.gpu_wait, (1e9 / core.refresh_rate()) as u64);
        }
        let samples = core.take_audio();
        {
            let mut queue = audio.lock().unwrap();
            if queue.len() < 8192 {
                queue.extend(samples.chunks_exact(2).map(|p| (p[0], p[1])));
            }
        }
        // Avoid converting and uploading a multi-megapixel image twice
        // while the GS is still working on its next field.
        core.refresh_picture();
        if let Some((frame, _, _)) = core.framebuffer_shared() {
            let current = Arc::downgrade(&frame);
            if !previous.ptr_eq(&current) {
                present(&core, s, &mut scratch, upload.as_mut());
                previous = current;
            }
        } else {
            present(&core, s, &mut scratch, upload.as_mut());
        }
        if handoff(&mut core, choice, language, game, &dir)? {
            previous = std::sync::Weak::new();
            deadline = Instant::now();
        }
        if last_flush.elapsed() >= Duration::from_secs(2) {
            flush(&mut core, &saves)?;
            last_flush = Instant::now();
        }
        let interval = Duration::from_secs_f64(1. / core.refresh_rate());
        deadline += interval;
        let now = Instant::now();
        if deadline > now {
            std::thread::sleep(deadline - now);
        } else if now - deadline > interval {
            deadline = now;
        }
    }
    let _ = writer.finish();
    flush(&mut core, &saves)
}

fn present(core: &Ps2, s: &Shared, scratch: &mut Vec<u8>, upload: Option<&mut DisplayUpload>) {
    // During disc startup the firmware switches FFMD while DISPLAY still
    // addresses the full-height logo. Reinterpreting it as a half-height
    // field clips the lower half and stretches the rest until game boot.
    if core.needs_disc_loader() || (core.firmware_logo_active() && core.bus.gs.smode2 & 3 == 3) {
        static BLANK: [u32; 640 * 448] = [0xff000000; 640 * 448];
        psx::publish_frame(&s.frames, &s.render, &BLANK, 640, 448, scratch, 4. / 3.);
        return;
    }
    let (frame, w, h) = core.framebuffer();
    if w > 0 && h > 0 {
        if !(w*h >= 1<<20 && upload.is_some_and(|u|u.publish(s,frame,w,h))) {
            psx::publish_frame(&s.frames, &s.render, frame, w, h, scratch, 4. / 3.);
        }
        s.hardware.store(core.gpu_active(), Relaxed);
        s.loaded.store(true, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GPU"]
    fn ps2_display_upload_keeps_presented_frames_alive() {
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
        let _guard = wgc::GPU_TEST_LOCK.lock().unwrap();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = block_on(adapter.request_device(&Default::default())).unwrap();
        let mut upload = DisplayUpload { device, queue, buffers: Vec::new() };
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
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let renderer = eframe::egui_wgpu::Renderer::new(&upload.device, format, Default::default());
        let rs = eframe::egui_wgpu::RenderState {
            adapter: adapter.clone(), available_adapters: vec![adapter], instance,
            device: upload.device, queue: upload.queue, target_format: format,
            renderer: Arc::new(eframe::epaint::mutex::RwLock::new(renderer)),
        };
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
    fn ps2_auto_scale_requires_sustained_gpu_pressure_and_slow_recovery() {
        let mut a = AutoScale { level: 4, ..Default::default() };
        for _ in 0..360 { a.record(80, 0, 16); }
        assert_eq!(a.level, 4);
        for _ in 0..120 { a.record(25, 10, 16); }
        assert_eq!(a.level, 3);
        for _ in 0..359 { a.record(100, 0, 160); }
        assert_eq!(a.level, 3);
        a.record(100, 0, 160);
        assert_eq!(a.level, 4);
    }

    #[test]
    fn ps2_controller_keeps_both_sticks_and_buttons() {
        let mask = aruanpsx::buttons::CROSS | aruanpsx::buttons::UP;
        assert_eq!(mask, aruanps2::pad::BTN_CROSS | aruanps2::pad::BTN_UP);
        assert_eq!(input(mask, [-1., 1.], [1., -1.]).to_le_bytes()[2..6], [0, 0, 255, 255]);
        assert_eq!(input(0, [0.; 2], [0.; 2]).to_le_bytes()[2..6], [128; 4]);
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
        for selection in [BUILTIN, "", names[0].as_str()] {
            let mut core = boot(&game, &dir, selection, 0).unwrap();
            assert_eq!(core.real_bios(), selection != BUILTIN);
            core.set_lazy_present(selection.is_empty());
            core.set_renderer_gpu(true);
            let shared = Shared::default();
            let mut pixels = Vec::new();
            let mut peak = 0;
            let mut visible = false;
            let fields = if selection.is_empty() { 720 } else { 6 };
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
                present(&core, &shared, &mut pixels, None);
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
                if handoff(&mut core, selection, 0, &game, &dir).unwrap() {
                    assert!(switched.replace(index).is_none());
                    assert!(core.gpu_active());
                    // The next game field restores the requested scale.
                }
                if switched.is_some_and(|at| index >= at + 20) { break; }
                if index % 10 == 9 {
                    let frame = shared.frames.lock().unwrap();
                    visible |= frame.rgba.chunks_exact(4).filter(|p| p[0] > 64).take(100).count() == 100;
                }
            }
            if selection.is_empty() {
                println!("Auto BIOS boot audio peak {peak}, switched at {switched:?}");
                assert!(switched.is_some() && !core.real_bios());
                assert_eq!(core.active_scale(), 4);
                println!("Firmware logo fields {logo_fields}, lit {logo_lit}, audio peak {logo_peak}");
                if std::env::var_os("PS2_EXPECT_LOGO").is_some() {
                    assert!(logo_lit > 0 && logo_peak > 32);
                }
                assert!(visible, "Auto BIOS boot stayed black");
                assert!(peak > 32, "Auto BIOS startup was silent");
            }
            assert!(shared.loaded.load(Relaxed));
            let state = core.save_state();
            core.load_state(&state).unwrap();
            if selection.is_empty() {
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
