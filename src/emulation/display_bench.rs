use super::tests::block_on;
use super::{CaptureShader, wgpu};
use crate::emulation::{psx, wgc};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[test]
#[ignore = "set AES_BENCH_GAME, AES_BENCH_CORE, optionally AES_BENCH_STATE and AES_DIRECT_GPU"]
fn display_roundtrip() {
    let path = std::path::PathBuf::from(std::env::var_os("AES_BENCH_GAME").unwrap());
    let state = std::env::var_os("AES_BENCH_STATE").map(|p| std::fs::read(p).unwrap());
    let direct = std::env::var("AES_DIRECT_GPU").as_deref() != Ok("0");
    let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = block_on(inst.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let mut desc = wgpu::DeviceDescriptor::default();
    let limits = adapter.limits();
    desc.required_limits.max_buffer_size = limits.max_buffer_size.min(1 << 30);
    desc.required_limits.max_storage_buffer_binding_size =
        limits.max_storage_buffer_binding_size.min(1 << 30);
    desc.required_limits.max_storage_buffers_per_shader_stage =
        limits.max_storage_buffers_per_shader_stage;
    let (device, queue) = block_on(adapter.request_device(&desc)).unwrap();
    eprintln!(
        "adapter {} {:?}",
        adapter.get_info().name,
        adapter.get_info().backend
    );
    if direct {
        aruangen::present::install(&adapter, &device, &queue);
        aruannex::present::install(&adapter, &device, &queue);
    }
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let renderer = eframe::egui_wgpu::Renderer::new(&device, format, Default::default());
    let rs = eframe::egui_wgpu::RenderState {
        adapter: adapter.clone(),
        available_adapters: vec![adapter],
        instance: inst,
        device: device.clone(),
        queue: queue.clone(),
        target_format: format,
        renderer: Arc::new(eframe::epaint::mutex::RwLock::new(renderer)),
    };
    let mut cs = CaptureShader::new(&rs);
    let slot = Arc::new(Mutex::new(wgc::FrameSlot::default()));
    let render = Arc::new(wgc::RenderShared::default());
    let mut scratch = Vec::new();
    let drain = || {
        queue.submit([]);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    };
    // Include conversion and texture upload. Drain every three frames to bound queue depth.
    macro_rules! run {
        ($m:ident, $stats:block) => {{
            for (warm, count) in [(true, if state.is_none() { 240 } else { 60 }), (false, 240)] {
                let mut hits = 0;
                let start = Instant::now();
                for i in 0..count {
                    $m.run_frame();
                    drop($m.take_audio());

                    if let Some((buf, w, h)) = $m.display_buffer() {
                        cs.display_buffer(&buf, w as u32, h as u32);
                        hits += 1;
                    } else {
                        let (pixels, w, h) = $m.framebuffer();
                        psx::publish_frame(&slot, &render, pixels, w, h, &mut scratch, 4. / 3.);
                        let s = slot.lock().unwrap();
                        cs.upload_frame(s.seq, &s.rgba, w as u32, h as u32);
                        queue.submit([]);
                    }
                    if i % 3 == 2 {
                        drain();
                    }
                }
                drain();
                let ms = start.elapsed().as_secs_f64() * 1000. / count as f64;
                $stats
                let (p, w, h) = $m.framebuffer();
                let hash = p.iter().fold(0u64, |a, &v| {
                    a.wrapping_mul(31).wrapping_add((v & 0xffffff) as u64)
                });
                eprintln!(
                    "BENCH warm={warm} direct={direct} {w}x{h} {ms:.4}ms hits={hits}/{count} hash={hash:x}"
                );
                if !warm && direct {
                    assert!(hits > 0);
                }
                let tex = &cs.frame.as_ref().unwrap()._tex;
                let row = (w * 4).next_multiple_of(256);
                let read = device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: (row * h) as u64,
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
                            bytes_per_row: Some(row as u32),
                            rows_per_image: None,
                        },
                    },
                    tex.size(),
                );
                queue.submit([enc.finish()]);
                read.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
                drain();
                let view = read.slice(..).get_mapped_range().unwrap();
                assert_eq!((tex.width() as usize, tex.height() as usize), (w, h));
                for (src, dst) in p.chunks_exact(w).zip(view.chunks_exact(row)) {
                    for (&rgb, c) in src.iter().zip(dst.chunks_exact(4)) {
                        assert_eq!(c, [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255]);
                    }
                }
            }
            let saved = $m.save_state();
            $m.run_frame();
            $m.load_state(&saved).unwrap();
            let (px, w, h) = $m.framebuffer();
            assert_eq!(px.len(), w * h);
        }};
    }
    macro_rules! restore {
        ($m:ident) => {
            if let Some(s) = state.as_ref() {
                $m.load_state(psx::unpack_state(s).1).unwrap();
            }
        };
    }
    match std::env::var("AES_BENCH_CORE").unwrap().as_str() {
        "psp" => {
            let mut core = aruanpsp::Session::open(&path).unwrap();
            core.set_scale(4);
            if direct {
                core.attach_display(&device, &queue).unwrap();
            }
            if let Some(s) = &state {
                core.restore(psx::unpack_state(s).1).unwrap();
            }
            let input = std::env::var("AES_BENCH_BUTTONS")
                .ok().map(|s| u32::from_str_radix(&s, 16).unwrap()).unwrap_or(0);
            let mut seq = 0;
            for (warm, count) in [(true, 120), (false, 480)] {
                let mut hits = 0;
                let mut frames = 0;
                let start = Instant::now();
                for i in 0..count {
                    let (code, w, h, _) = core.step(0x80800000 | input).unwrap();
                    assert_ne!(code, 2, "guest exited");
                    if w > 0 {
                        frames += 1;
                        seq += 1;
                        if let Some(frame) = core.take_display() {
                            assert_eq!(frame.size(), (w * h * 4) as u64);
                            assert_eq!(core.pixels_mut().len(), 480 * 272 * 4);
                            cs.display_buffer(&frame, w as u32, h as u32);
                            hits += 1;
                        } else {
                            assert_eq!(core.pixels_mut().len(), w * h * 4);
                            cs.upload_frame(seq, core.pixels_mut(), w as u32, h as u32);
                            queue.submit([]);
                        }
                    }
                    if i % 3 == 2 {
                        drain();
                    }
                }
                drain();
                let ms = start.elapsed().as_secs_f64() * 1000. / count as f64;
                eprintln!("BENCH warm={warm} direct={direct} {ms:.4}ms/step frames={frames} hits={hits}");
                if !warm {
                    assert!(frames > 0);
                    if direct { assert!(hits > 0); }
                }
            }
        }
        "sat" => {
            let mut m = aruangen::saturn::Saturn::load(&path).unwrap();
            restore!(m);
            m.set_renderer_gpu(true);
            m.set_scale(4);
            run!(m, {});
        }
        "dc" => {
            let mut m = aruangen::dc::Dreamcast::load(&path).unwrap();
            restore!(m);
            m.set_renderer_gpu(true);
            m.set_scale(4);
            run!(m, {});
        }
        "n64" => {
            let mut m = aruannex::n64::N64::load(&path).unwrap();
            restore!(m);
            m.set_renderer(aruannex::n64::Renderer::Gpu).unwrap();
            m.set_upscale(4);
            run!(m, {
                eprintln!("VI fields [shadow, native] {:?}", m.bus.vi.hi_fields);
            });
        }
        _ => panic!("expected psp, sat, dc or n64"),
    }
}
