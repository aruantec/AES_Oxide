//! A single Metal queue orders the core's writes, scanout snapshots and UI reads.
//! Keep snapshots stable while the UI samples them, even during turbo playback.
use std::{sync::Arc, time::Instant};
use wgpu::{Device, Queue, Texture};

pub(super) struct Display {
    device: Device,
    queue: Queue,
    slots: Vec<Arc<Texture>>,
    last: Option<(u64, usize)>,
}

impl Display {
    pub fn open((device, queue): super::UiDevice) -> Option<Self> {
        (device.adapter_info().backend == wgpu::Backend::Metal).then_some(Self {
            device,
            queue,
            slots: Vec::new(),
            last: None,
        })
    }

    pub fn attach(&self, core: &mut aruangcx::GameCube) {
        core.set_gpu_device(&self.device, &self.queue);
    }

    pub fn enqueue(
        &mut self,
        src: &Texture,
        picture: Option<u64>,
        _: Option<Instant>,
        publish: impl FnOnce(Arc<Texture>),
    ) -> Result<bool, ()> {
        if self.slots.first().is_some_and(|t| t.size() != src.size()) {
            self.slots.clear();
            self.last = None;
        }
        if let Some((id, i)) = self.last
            && picture == Some(id)
        {
            publish(self.slots[i].clone());
            return Ok(true);
        }
        let i = match self.slots.iter().position(|t| Arc::strong_count(t) == 1) {
            Some(i) => i,
            None if self.slots.len() < 3 => {
                let t = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("GCX Metal scanout"),
                    size: src.size(),
                    format: src.format(),
                    dimension: wgpu::TextureDimension::D2,
                    mip_level_count: 1,
                    sample_count: 1,
                    usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                self.slots.push(Arc::new(t));
                self.slots.len() - 1
            }
            None => return Ok(false),
        };
        let dst = &self.slots[i];
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(src.as_image_copy(), dst.as_image_copy(), src.size());
        self.queue.submit([encoder.finish()]);
        self.last = picture.map(|id| (id, i));
        publish(dst.clone());
        Ok(true)
    }

    pub fn drain(&mut self) -> Result<(), ()> {
        // No asynchronous publisher. Invalidate reuse across state restores.
        self.last = None;
        Ok(())
    }
}

#[test]
#[ignore = "requires Metal and AES_GCN_GAME"]
fn metal_disc_scanout() {
    use std::path::PathBuf;
    use std::time::Duration;
    fn wait<T>(f: impl std::future::Future<Output = T>) -> T {
        let mut task = std::pin::pin!(f);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(result) = task.as_mut().poll(&mut cx) {
                return result;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::METAL;
    let instance = wgpu::Instance::new(desc);
    let adapter = wait(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = wait(adapter.request_device(&Default::default())).unwrap();
    let path = PathBuf::from(std::env::var_os("AES_GCN_GAME").unwrap());
    let wii = std::env::var_os("AES_TEST_WII").is_some();
    let media = if wii {
        super::wii_key_source(&crate::settings::load().emulation.wii_key)
    } else {
        Vec::new()
    };
    let ipl = (!wii && std::env::var_os("AES_TEST_BUILTIN_IPL").is_some())
        .then_some(super::GcnIpl::Builtin);
    let session = super::Session::start(
        &path,
        Some((device.clone(), queue.clone())),
        ipl,
        wii,
        media,
    )
    .unwrap();
    if let Some(slot) = std::env::var("AES_TEST_SLOT")
        .ok()
        .and_then(|n| n.parse::<u8>().ok())
    {
        if let Ok(delay) = std::env::var("AES_TEST_DELAY") {
            session.configure(&super::RenderOpts::default());
            for second in 0..delay.parse::<usize>().unwrap() {
                let t = Instant::now();
                while t.elapsed() < Duration::from_secs(1) {
                    session.take_texture();
                    session.shared.input.lock().unwrap().buttons =
                        if second >= 5 && t.elapsed().as_millis() < 100 {
                            aruangcx::buttons::A
                        } else {
                            0
                        };
                    std::thread::sleep(Duration::from_micros(16667));
                }
                eprintln!(
                    "startup {second}s {}x {:?} {:?}",
                    session.active_upscale(),
                    session.speed_percent(),
                    session.rates()
                );
            }
        }
        session.request_state(super::psx::StateReq::Load(slot));
        let wait_start = Instant::now();
        loop {
            assert!(
                wait_start.elapsed() < Duration::from_secs(15),
                "{:?}",
                session.load_error()
            );
            if let Some(msg) = session.take_state_msg() {
                assert_eq!(msg, super::psx::state_loaded(slot));
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let start = Instant::now();
        let first = session.frames().lock().unwrap().seq;
        let start_fields = session.shared.test_fields.load(super::Relaxed);
        let mut active = false;
        let mut last_id = None;
        let mut changes = 0;
        let mut second = 0;
        while start.elapsed() < Duration::from_secs(6) {
            {
                let frame = session.frames().lock().unwrap();
                if session.take_texture().is_some() && last_id != frame.picture_id {
                    changes += 1;
                    last_id = frame.picture_id;
                }
            }
            if second != start.elapsed().as_secs() {
                second += 1;
                eprintln!(
                    "slot {second}s {}x {:?} {:?} new pictures {changes}",
                    session.active_upscale(),
                    session.speed_percent(),
                    session.rates()
                );
                changes = 0;
            }
            if let Some(label) = session.compiler_label()
                && label.contains("% native")
            {
                if !active {
                    eprintln!("Slot {slot} overlay {label}");
                }
                active = true;
            }
            std::thread::sleep(Duration::from_micros(16667));
        }
        let fields = session.frames().lock().unwrap().seq - first;
        eprintln!(
            "Slot {slot} paced Metal deliveries/s {:.2} at {}x",
            fields as f64 / start.elapsed().as_secs_f64(),
            session.active_upscale()
        );
        let emulated = session.shared.test_fields.load(super::Relaxed) - start_fields;
        eprintln!(
            "Emulated {:.2} fields/s, speed {:?}%",
            emulated as f64 / start.elapsed().as_secs_f64(),
            session.speed_percent()
        );
        eprintln!("Game FPS and fields/s {:?}", session.rates());
        assert!(session.speed_percent().is_some());
        assert!(active && fields > 0);
    }
    if ipl.is_some() && std::env::var_os("AES_TEST_SLOT").is_none() {
        let start = Instant::now();
        let mut first = None;
        let mut deliveries = 0;
        while deliveries < 151 {
            assert!(!session.finished(), "{:?}", session.load_error());
            assert!(start.elapsed() < Duration::from_secs(12));
            if session.take_texture().is_some() {
                first.get_or_insert_with(Instant::now);
                deliveries += 1;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let rate = 150.0 / first.unwrap().elapsed().as_secs_f64();
        eprintln!("Built-in IPL {rate:.2} Metal deliveries/s");
        assert!(rate > 45.);
    }
    for scale in [1, 2] {
        let mut opts = super::RenderOpts::default();
        opts.gcn_upscale = scale;
        session.configure(&opts);
        let start = Instant::now();
        let mut count = 0;
        loop {
            assert!(!session.finished(), "{:?}", session.load_error());
            assert!(start.elapsed() < Duration::from_secs(30));
            if let Some(tex) = session.take_texture()
                && tex.width() >= 512 * scale as u32
            {
                count += 1;
                if count >= 12 {
                    let row = (tex.width() * 4).next_multiple_of(256);
                    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                        label: None,
                        size: u64::from(row) * u64::from(tex.height()),
                        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                        mapped_at_creation: false,
                    });
                    let mut enc = device.create_command_encoder(&Default::default());
                    enc.copy_texture_to_buffer(
                        tex.as_image_copy(),
                        wgpu::TexelCopyBufferInfo {
                            buffer: &buffer,
                            layout: wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(row),
                                rows_per_image: None,
                            },
                        },
                        tex.size(),
                    );
                    queue.submit([enc.finish()]);
                    buffer
                        .slice(..)
                        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
                    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    if buffer
                        .slice(..)
                        .get_mapped_range()
                        .unwrap()
                        .chunks_exact(4)
                        .any(|p| p[0] > 32 || p[1] > 32 || p[2] > 32)
                    {
                        eprintln!(
                            "Metal {scale}x visible {}x{} after {count} deliveries",
                            tex.width(),
                            tex.height()
                        );
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(3));
        }
    }
    session.stop();
}
/// Auto's normal hitch filter ignores fields longer than two periods.
/// On Metal a heavy draw can take that long on every other field. Count
/// both halves together, independently of catch-up and frame skipping.
pub(super) struct ScaleGuard {
    limit: u32,
    scale: u32,
    samples: u32,
    work: f64,
    spare: u32,
}
impl Default for ScaleGuard {
    fn default() -> Self {
        Self {
            limit: 2,
            scale: 0,
            samples: 0,
            work: 0.,
            spare: 0,
        }
    }
}
impl ScaleGuard {
    pub fn limit(&self) -> u32 {
        self.limit
    }

    pub fn observe(&mut self, scale: u32, work: std::time::Duration, budget: std::time::Duration) {
        if self.scale != scale {
            self.scale = scale;
            self.samples = 0;
            self.work = 0.;
            self.spare = 0;
        }
        // Limit the influence of a one-off disk or shader stall.
        self.work += (work.as_secs_f64() / budget.as_secs_f64()).min(4.);
        self.samples += 1;
        if self.samples < 8 {
            return;
        }
        let load = self.work / self.samples as f64;
        self.samples = 0;
        self.work = 0.;
        if load > 0.94 {
            self.limit = if load > 1.4 {
                (scale / 2).max(1)
            } else {
                scale.saturating_sub(1).max(1)
            };
            self.spare = 0;
        } else if load < 0.58 && scale == self.limit {
            self.spare += 8;
            if self.spare >= 240 {
                self.limit = (self.limit + 1).min(8);
                self.spare = 0;
            }
        } else {
            self.spare = 0;
            // Do not retain permission to climb earned on a lighter scene.
            if load > 0.75 {
                self.limit = self.limit.min(scale);
            }
        }
    }
}
#[test]
fn metal_auto_counts_long_draws_and_requires_sustained_headroom() {
    use std::time::Duration;
    let budget = Duration::from_micros(16683);
    let mut guard = ScaleGuard {
        limit: 5,
        ..Default::default()
    };
    for ms in [50, 2, 48, 3, 54, 2, 51, 2] {
        guard.observe(5, Duration::from_millis(ms), budget);
    }
    assert_eq!(guard.limit(), 2);
    for _ in 0..120 {
        guard.observe(2, Duration::from_millis(22), budget);
        guard.observe(2, Duration::from_millis(3), budget);
    }
    assert_eq!(guard.limit(), 2);
    for _ in 0..240 {
        guard.observe(2, Duration::from_millis(5), budget);
    }
    assert_eq!(guard.limit(), 3);
}
