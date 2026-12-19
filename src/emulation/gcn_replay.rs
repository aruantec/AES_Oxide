//! Optional local replay through the AES worker, pacer and UI texture path.
//! Each line holds a field count, hexadecimal buttons and decimal stick X/Y.
use super::{Pad, Shared};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) struct Replay {
    state: PathBuf,
    out: PathBuf,
    input: Vec<Pad>,
    at: usize,
    wall: Vec<Duration>,
    work: Vec<Duration>,
    handoff: Vec<Duration>,
    start: Instant,
    warmup: usize,
    skipped: usize,
}
impl Replay {
    pub fn load(&mut self, core: &mut aruangcx::GameCube) -> Result<(), String> {
        let bytes = std::fs::read(&self.state).map_err(|e| e.to_string())?;
        core.load_state(super::psx::unpack_state(&bytes).1)
    }
    pub fn begin(&mut self, core: &mut aruangcx::GameCube, pacer: &mut super::psx::Pacer) {
        if self.at == self.warmup {
            core.take_profile();
            pacer.restart();
            self.start = Instant::now();
        }
        core.set_pad(0, Some(self.input[self.at]));
    }
    pub fn frame(
        &mut self,
        core: &mut aruangcx::GameCube,
        work: Duration,
        handoff: Duration,
        show: bool,
    ) -> Result<bool, String> {
        assert!(core.raster_ready() && core.scale() == 4);
        if self.at >= self.warmup {
            self.wall.push(self.start.elapsed());
            self.work.push(work);
            self.handoff.push(handoff);
            self.skipped += usize::from(!show);
        }
        self.at += 1;
        if self.at != self.input.len() {
            return Ok(false);
        }
        let n = self.work.len();
        let elapsed = self.wall[n - 1].as_secs_f64();
        let mean = |t: &[Duration]| t.iter().sum::<Duration>().as_secs_f64() * 1000. / n as f64;
        let mut worst = Duration::ZERO;
        let mut where_at = 0;
        for i in 100..=n {
            let d = self.wall[i - 1]
                - if i == 100 {
                    Duration::ZERO
                } else {
                    self.wall[i - 101]
                };
            if d > worst {
                worst = d;
                where_at = self.warmup + i - 100
            }
        }
        let max_work = self
            .work
            .windows(100)
            .map(|w| w.iter().sum::<Duration>())
            .max()
            .unwrap();
        self.work.sort_unstable();
        let ms = |p: usize| self.work[(n * p).div_ceil(100) - 1].as_secs_f64() * 1000.;
        let counters = core.take_profile();
        eprintln!(
            "AES replay from warmup {} through {} on 4x, {n} timed fields, {elapsed:.3}s, {:.3} fields/s, slowest 100 {:.3} at {where_at}, not queued {}. Work ms mean {:.3} p95 {:.3} p99 {:.3} peak {:.3}, slowest 100 without pacing {:.3} fields/s, mean handoff {:.3} ms. {counters:?}",
            self.warmup,
            self.at,
            n as f64 / elapsed,
            100. / worst.as_secs_f64(),
            self.skipped,
            mean(&self.work),
            ms(95),
            ms(99),
            ms(100),
            100. / max_work.as_secs_f64(),
            mean(&self.handoff)
        );
        core.write_dump(self.out.join("end"))?;
        Ok(true)
    }
}
#[test]
#[ignore = "requires AES_GCN_GAME, AES_GCN_STATE, AES_GCN_INPUT, AES_GCN_OUT and DX12"]
fn gamecube_paced_replay_4x() {
    use crate::emulation::{cap_shader::CaptureShader, wgc::GPU_TEST_LOCK};
    let _guard = GPU_TEST_LOCK.lock().unwrap();
    let path = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
    let game = path("AES_GCN_GAME");
    let out = path("AES_GCN_OUT");
    std::fs::create_dir(&out).unwrap();
    let mut input = vec![];
    for line in std::fs::read_to_string(path("AES_GCN_INPUT"))
        .unwrap()
        .lines()
    {
        let parts: Vec<_> = line.split_whitespace().collect();
        let [count, buttons, x, y] = parts[..] else {
            panic!("expected fields buttons x y")
        };
        let count = count.parse::<usize>().unwrap();
        assert!(count <= 100000 - input.len());
        input.extend(std::iter::repeat_n(
            Pad {
                buttons: u16::from_str_radix(buttons, 16).unwrap(),
                stick: [x.parse().unwrap(), y.parse().unwrap()],
                ..Default::default()
            },
            count,
        ));
    }
    let warmup = std::env::var("AES_GCN_WARMUP")
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(64);
    assert!(input.len() >= 100 && warmup <= input.len() - 100);
    let deadline = Duration::from_secs(60 + input.len() as u64 / 10);
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(desc);
    let adapter =
        super::display::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .unwrap();
    let (device, queue) =
        super::display::block_on(adapter.request_device(&Default::default())).unwrap();
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let renderer = eframe::egui_wgpu::Renderer::new(&device, format, Default::default());
    let rs = eframe::egui_wgpu::RenderState {
        adapter: adapter.clone(),
        available_adapters: vec![adapter],
        instance,
        device: device.clone(),
        queue: queue.clone(),
        target_format: format,
        renderer: Arc::new(eframe::epaint::mutex::RwLock::new(renderer)),
    };
    let mut shader = CaptureShader::new(&rs);
    let shared = Arc::new(Shared::default());
    shared.options.lock().unwrap().0 = 4;
    *shared.replay.lock().unwrap() = Some(Replay {
        state: path("AES_GCN_STATE"),
        out: out.clone(),
        input,
        at: 0,
        wall: vec![],
        work: vec![],
        handoff: vec![],
        start: Instant::now(),
        warmup,
        skipped: 0,
    });
    let s = shared.clone();
    let ui = device.clone();
    let job = std::thread::Builder::new()
        .name("aes-gcn".into())
        .spawn(move || super::run(&game, &s, true, Some(ui)))
        .unwrap();
    let start = Instant::now();
    let mut presented = 0;
    let mut previous = 0;
    let mut missed = Vec::new();
    let mut sizes = std::collections::BTreeMap::new();
    loop {
        let done = job.is_finished();
        let tex = {
            let slot = shared.frames.lock().unwrap();
            let t = shared.texture.lock().unwrap().take();
            if let Some(t) = &t {
                if slot.seq > previous + 1 {
                    missed.push(previous + 1..slot.seq);
                }
                previous = slot.seq;
                assert_eq!(slot.aspect, 4.0 / 3.0);
                *sizes.entry((slot.w, slot.h)).or_insert(0usize) += 1;
                assert_eq!(slot.w, t.width() as usize);
                assert_eq!(slot.h, t.height() as usize);
            }
            t
        };
        if let Some(texture) = tex {
            assert!(texture.width() > 1024);
            shader.display_texture(texture);
            presented += 1;
        }
        if done {
            break;
        }
        if start.elapsed() > deadline {
            shared
                .stop
                .store(true, std::sync::atomic::Ordering::Relaxed);
            panic!("replay timeout")
        }
        device.poll(wgpu::PollType::Poll).unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    job.join().unwrap().unwrap();
    assert!(presented > 0);
    // Measure delivery on the presentation thread, separately from
    // worker completion and from UI consumption of the latest lease.
    let delivered = shared.deliveries.lock().unwrap();
    eprintln!("AES scanout sizes {sizes:?}, UI missed sequences {missed:?}");
    let timed = &delivered[warmup.saturating_sub(1).min(delivered.len())..];
    if timed.len() > 100 {
        let march = timed.windows(101).map(|p| p[100].0 - p[0].0).max().unwrap();
        let repeated = timed.windows(2).filter(|p| p[0].2 == p[1].2).count();
        let mut gaps: Vec<_> = timed.windows(2).map(|p| p[1].0 - p[0].0).collect();
        let period = timed.windows(2).map(|p| p[1].1.saturating_duration_since(p[0].1)).sum::<Duration>() / gaps.len() as u32;
        let over = gaps.iter().filter(|&&gap| gap > period + period / 2).count();
        let worst = gaps.iter().enumerate().max_by_key(|(_,gap)| **gap).unwrap().0;
        eprintln!("AES intervals above 1.5 periods {over}, longest at {}", warmup + worst + 1);
        gaps.sort_unstable();
        let mut late: Vec<_> = timed.iter().map(|p| p.0.saturating_duration_since(p.1)).collect();
        late.sort_unstable();
        eprintln!("AES delivered {} timed fields, {} repeated textures, slowest 100 {:.3}/s, gap p99 {:?} max {:?}, lateness p99 {:?} max {:?}",
            timed.len(), repeated, 100.0 / march.as_secs_f64(), gaps[gaps.len()*99/100], gaps.last().unwrap(),
            late[late.len()*99/100], late.last().unwrap());
    }
    drop(delivered);
    let tex = shader.test_display_texture();
    let (w, h) = (tex.width(), tex.height());
    let row = (w * 4).next_multiple_of(256);
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        tex.size(),
    );
    let id = queue.submit([enc.finish()]);
    read.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(id),
            timeout: Some(Duration::from_secs(15)),
        })
        .unwrap();
    let view = read.slice(..).get_mapped_range().unwrap();
    let pixels: Vec<_> = view
        .chunks_exact(row as usize)
        .flat_map(|r| r[..w as usize * 4].iter().copied())
        .collect();
    image::save_buffer(out.join("ui.png"), &pixels, w, h, image::ColorType::Rgba8).unwrap();
    eprintln!(
        "AES received {presented} textures from {} published frames, last {w}x{h}",
        shared.frames.lock().unwrap().seq
    );
}
