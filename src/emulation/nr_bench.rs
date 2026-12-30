//! Ignored DX12 GPU benchmark + quality comparison for the AruanNR
//! enhancement shader (`"@anr"`) against the plain bilinear passthrough
//! (`""`), both driven through the real `CaptureShader` `callback_gpu`
//! path (the same `CapCallback` prepare/paint the viewport uses).
//!
//! Wired from `cap_shader.rs` as
//! `#[cfg(test)] #[path = "nr_bench.rs"] mod nr_bench;` and run with:
//!
//! ```sh
//! ANR_INPUT=<png> ANR_REFERENCE=<png> ANR_OUT=<dir> \
//!     cargo test --release anr_vs_bilinear -- --ignored --nocapture
//! ```
//!
//! - `ANR_CORE`      ps2 for GS sample alignment, otherwise center aligned.
//!                   `psx` runs the PSX profile bench instead (`psx_profiles`):
//!                   bilinear plus the three `PSX_ANR` profiles (text
//!                   protection and dedither on) -> `bilinear.png`,
//!                   `three.png`, `background.png`, `pixel.png`, then checks
//!                   that every profile at strength 0 matches bilinear.
//! - `ANR_INPUT`     source frame (PNG) uploaded as the capture texture.
//! - `ANR_PREVIOUS`  optional previous frame (PNG, same dimensions as
//!                   `ANR_INPUT`): when set the test also times
//!                   `@anr-temporal` with that frame as its history and
//!                   saves `temporal.png`.
//! - `ANR_REFERENCE` optional PNG whose dimensions are the render size
//!                   (2560x1792 when unset).
//! - `ANR_OUT`       output directory for `bilinear.png` / `anr.png` /
//!                   `temporal.png`
//!                   (`%TEMP%/anr_bench` when unset).
//! - `ANR_ITERS`     timed iterations per shader (default 120, floored
//!                   at 100).
//!
//! Timed loops contain NO readback: each iteration is one `prepare` +
//! render-pass `paint` + submit, with a device poll every fourth frame
//! to bound the queue depth (the `display_bench` drain). Each output
//! PNG (`bilinear.png`, `anr.png`, `temporal.png`) comes from one extra,
//! untimed render + readback. The target is `Rgba8Unorm` (non-sRGB — the shader's values land in the
//! PNG unconverted, no double gamma); `@anr` and `@anr-temporal` build
//! asynchronously, so the test polls `pipeline_for` and `cs.pipelines`
//! until each is ready (or failed) before timing.

use super::tests::block_on;
use super::{CaptureShader, wgpu};
use eframe::egui::{Rect, pos2};
use eframe::egui_wgpu::{self, CallbackTrait};
use eframe::epaint::PaintCallbackInfo;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Run one frame of `cb` over the whole `target_view`: clear, prepare
/// (uniform write for this viewport), paint into a `'static` pass, submit.
#[allow(clippy::too_many_arguments)]
fn render_once(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target_view: &wgpu::TextureView,
    cb: &super::CapCallback,
    w: u32,
    h: u32,
    sd: &egui_wgpu::ScreenDescriptor,
    resources: &mut egui_wgpu::CallbackResources,
) {
    let full = Rect::from_min_max(pos2(0.0, 0.0), pos2(w as f32, h as f32));
    let info = PaintCallbackInfo {
        viewport: full,
        clip_rect: full,
        pixels_per_point: 1.0,
        screen_size_px: [w, h],
    };
    let mut enc = device.create_command_encoder(&Default::default());
    let prepared = cb.prepare(device, queue, sd, &mut enc, resources);
    {
        let mut pass = enc
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("anr_bench_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            })
            .forget_lifetime();
        cb.paint(info, &mut pass, resources);
    }
    queue.submit(prepared.into_iter().chain(std::iter::once(enc.finish())));
}

/// Warmed timing of `cb`: `warm` untimed frames, then `iters` timed ones.
/// Returns `(mean, median, min, p95, max)` milliseconds per frame. The
/// mean covers the whole timed loop (drains included) so it is the
/// sustained rate; the others are per-frame submit spans.
#[allow(clippy::too_many_arguments)]
fn bench_frames(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target_view: &wgpu::TextureView,
    cb: &super::CapCallback,
    w: u32,
    h: u32,
    sd: &egui_wgpu::ScreenDescriptor,
    resources: &mut egui_wgpu::CallbackResources,
    warm: usize,
    iters: usize,
) -> (f64, f64, f64, f64, f64) {
    let drain = || {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    };
    for i in 0..warm {
        render_once(device, queue, target_view, cb, w, h, sd, resources);
        if i % 4 == 3 {
            drain();
        }
    }
    drain();
    let mut samples = Vec::with_capacity(iters);
    let loop_start = Instant::now();
    for i in 0..iters {
        let t = Instant::now();
        render_once(device, queue, target_view, cb, w, h, sd, resources);
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
        if i % 4 == 3 {
            drain();
        }
    }
    drain();
    let mean = loop_start.elapsed().as_secs_f64() * 1000.0 / iters as f64;
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = samples[samples.len() / 2];
    let p95 = samples[(samples.len() * 95) / 100];
    (mean, median, samples[0], p95, samples[samples.len() - 1])
}

/// Copy the `Rgba8Unorm` target back as opaque RGBA8 (no swizzle, no
/// gamma conversion — the PNG holds exactly what the shader wrote).
pub(crate) fn readback_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    w: u32,
    h: u32,
) -> Vec<u8> {
    let row = (w * 4).div_ceil(256) * 256;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("anr_bench_readback"),
        size: row as u64 * h as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        target.size(),
    );
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buf.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().unwrap();
    let data = buf.get_mapped_range(..).unwrap();
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let o = (y * row + x * 4) as usize;
            rgba.extend_from_slice(&[data[o], data[o + 1], data[o + 2], 255]);
        }
    }
    rgba
}

/// Ghost regression (ANR_VERIFY): a low-contrast bar moving one input
/// pixel must not leave its old position behind. Both core alignments
/// (`ANR_CORE` ps2 and centered) render through the real host rotation
/// (begin_picture / upload_frame / reconstruct). Asserts: temporal vs
/// the current spatial picture changes no pixel by more than 4 u8 levels
/// anywhere; the old bar strip's exposure stays a small fraction of its
/// own contrast; flat columns and identical inputs are byte-exact.
#[allow(clippy::too_many_arguments)]
fn ghost_regression(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    cs: &mut CaptureShader,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    sd: &egui_wgpu::ScreenDescriptor,
    resources: &mut egui_wgpu::CallbackResources,
    dest: Rect,
    uv: Rect,
    (ow, oh): (u32, u32),
) {
    const GW: usize = 96;
    const GH: usize = 64;
    const FLAT: usize = 12; // flat columns on the left: no detail at all
    const BAR: usize = 48; // bar centre in the previous frame (+1 px in the current)
    let frame = |shift: usize| -> Vec<u8> {
        let mut px = vec![0u8; GW * GH * 4];
        for y in 0..GH {
            for x in 0..GW {
                let bg = if x < FLAT { 0.5 } else { 0.5 + 0.08 * (x as f32 * std::f32::consts::FRAC_PI_4).sin() };
                let d = (x as i32 - (BAR + shift) as i32).abs();
                let lift = if d <= 1 { 0.04 * (1.0 - d as f32 * 0.5) } else { 0.0 };
                let v = ((bg + lift).clamp(0.0, 1.0) * 255.0).round() as u8;
                let o = (y * GW + x) * 4;
                px[o..o + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        px
    };
    let (prev_px, cur_px) = (frame(0), frame(1));
    let size = [GW, GH];
    let read = |cb: &super::CapCallback, resources: &mut egui_wgpu::CallbackResources| -> Vec<u8> {
        render_once(device, queue, target_view, cb, ow, oh, sd, resources);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        readback_rgba(device, queue, target, ow, oh)
    };
    for core_ps2 in [true, false] {
        let spatial = |cs: &mut CaptureShader, frame_count: f32| {
            cs.callback(super::ANR, dest, uv, 1., [GW as u32, GH as u32], frame_count, 1.)
                .expect("spatial callback")
                .with_anr(1., core_ps2)
        };
        cs.new_session();
        cs.begin_picture(1, size, 0);
        cs.upload_frame(1, &prev_px, GW as u32, GH as u32);
        let s_p = read(&spatial(cs, 1.), resources);
        cs.begin_picture(2, size, 0);
        cs.upload_frame(2, &cur_px, GW as u32, GH as u32);
        let s_c = read(&spatial(cs, 2.), resources);
        let raw = spatial(cs, 2.);
        let temporal = cs.reconstruct(raw, 1., core_ps2);
        assert!(cs.temporal_active && temporal.history.is_some(), "temporal inactive (ps2={core_ps2})");
        let t_c = read(&temporal, resources);
        // Identical inputs (history == current) must change nothing.
        cs.new_session();
        cs.begin_picture(1, size, 0);
        cs.upload_frame(1, &cur_px, GW as u32, GH as u32);
        cs.begin_picture(2, size, 0);
        cs.upload_frame(2, &cur_px, GW as u32, GH as u32);
        let raw = spatial(cs, 2.);
        let same = cs.reconstruct(raw, 1., core_ps2);
        assert!(cs.temporal_active, "identical inputs skipped temporal (ps2={core_ps2})");
        let t_same = read(&same, resources);
        assert!(t_same == s_c, "identical inputs changed the picture (ps2={core_ps2})");

        let flat_cols = FLAT as u32 * ow / GW as u32;
        let (mut worst, mut exposed, mut contrast) = (0i32, 0u64, 0u64);
        for i in 0..(ow * oh) as usize {
            let o = i * 4;
            let (s, t, old) = (s_c[o] as i32, t_c[o] as i32, s_p[o] as i32);
            worst = worst.max((t - s).abs());
            if (i as u32 % ow) < flat_cols {
                assert!(
                    t_c[o..o + 4] == s_c[o..o + 4],
                    "flat area changed (ps2={core_ps2}, x={})",
                    i as u32 % ow
                );
            } else if old - s >= 3 {
                exposed += (t - s).abs() as u64;
                contrast += (old - s) as u64;
            }
        }
        assert!(contrast > 0, "bar did not cover any output pixel");
        let exposure = exposed as f64 / contrast as f64;
        assert!(worst <= 4, "temporal shifted a pixel by {worst} u8 levels (ps2={core_ps2})");
        assert!(
            exposure <= 0.10,
            "old bar exposed at {exposure:.3} of its contrast (ps2={core_ps2})"
        );
        eprintln!("ANRBENCH ghost ps2={core_ps2} worst {worst} u8 exposure {exposure:.3}");
    }
}

/// ANR_CORE=psx: bilinear and the three PSX profiles through
/// `super::PSX_ANR` (0 = 3D -> three.png, 1 = Background -> background.png,
/// 2 = Pixel Art -> pixel.png; text protection and dedither on), timed and
/// saved like the other cases. Then every profile at strength 0 is rendered
/// once and compared with the bilinear picture.
#[allow(clippy::too_many_arguments)]
fn psx_profiles(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    cs: &mut CaptureShader,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    make: &dyn Fn(&mut CaptureShader, &str) -> super::CapCallback,
    (w, h): (u32, u32),
    iters: usize,
    out: &std::path::Path,
) {
    const PROFILES: [(u8, &str); 5] = [(0, "three"), (1, "background"), (2, "pixel"), (3, "contours"), (4, "curves")];
    let bilinear = make(cs, "");
    // The PSX pipeline builds asynchronously like `@anr`: poll for 15 s.
    let mut waited = 0u32;
    while !cs.prepare_psx_anr() {
        if matches!(cs.pipelines.get(super::PSX_ANR), Some(None)) {
            panic!("the PSX AruanNR pipeline failed to build (shader missing or naga/compile failure)");
        }
        assert!(waited < 300, "the PSX AruanNR pipeline did not build within 15 s");
        std::thread::sleep(Duration::from_millis(50));
        waited += 1;
    }
    eprintln!("ANRBENCH PSX AruanNR pipeline ready after ~{} ms", waited * 50);
    let sd = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [w, h],
        pixels_per_point: 1.0,
    };
    let mut resources = egui_wgpu::CallbackResources::new();
    std::fs::create_dir_all(out).expect("create ANR_OUT");
    let mut cases = Vec::with_capacity(4);
    for (profile, label) in PROFILES {
        let cb = make(cs, super::PSX_ANR).with_psx_anr(1., profile, true, true);
        assert!(
            !Arc::ptr_eq(&cb.pipeline, &bilinear.pipeline),
            "the PSX {label} callback still carries the passthrough stand-in"
        );
        cases.push((label, cb));
    }
    cases.insert(0, ("bilinear", bilinear));
    let mut reference = Vec::new();
    for (label, cb) in &cases {
        let (mean, median, min, p95, max) =
            bench_frames(device, queue, target_view, cb, w, h, &sd, &mut resources, 24, iters);
        // One extra, untimed frame for the saved picture.
        render_once(device, queue, target_view, cb, w, h, &sd, &mut resources);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let rgba = readback_rgba(device, queue, target, w, h);
        let path = out.join(format!("{label}.png"));
        image::save_buffer(&path, &rgba, w, h, image::ColorType::Rgba8)
            .unwrap_or_else(|e| panic!("saving {}: {e}", path.display()));
        eprintln!(
            "ANRBENCH psx {label:10} {w}x{h} mean {mean:.3} ms/frame median {median:.3} min {min:.3} p95 {p95:.3} max {max:.3} ({iters} iters) -> {}",
            path.display()
        );
        if *label == "bilinear" {
            reference = rgba;
        }
    }
    // Strength 0 must leave the bilinear picture, whatever the profile.
    for (profile, label) in PROFILES {
        let cb = make(cs, super::PSX_ANR).with_psx_anr(0., profile, true, true);
        render_once(device, queue, target_view, &cb, w, h, &sd, &mut resources);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let rgba = readback_rgba(device, queue, target, w, h);
        let (mut worst, mut changed) = (0u8, 0usize);
        for (a, b) in rgba.iter().zip(&reference) {
            let d = a.abs_diff(*b);
            worst = worst.max(d);
            changed += usize::from(d != 0);
        }
        eprintln!("ANRBENCH psx {label} strength 0 vs bilinear: max diff {worst} u8, {changed} channel values differ");
        assert!(worst <= 1, "PSX {label} at strength 0 differs from bilinear by {worst} u8 levels");
    }
}

#[test]
#[ignore = "set ANR_INPUT (optional ANR_PREVIOUS, ANR_REFERENCE, ANR_OUT, ANR_ITERS); needs a GPU"]
fn anr_vs_bilinear_gpu_bench() {
    let input =
        PathBuf::from(std::env::var_os("ANR_INPUT").expect("set ANR_INPUT to the source PNG path"));
    let reference = std::env::var_os("ANR_REFERENCE").map(PathBuf::from);
    let out = std::env::var_os("ANR_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("anr_bench"));
    let iters = std::env::var("ANR_ITERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(120)
        .max(100);

    let src = image::open(&input)
        .unwrap_or_else(|e| panic!("decoding ANR_INPUT {}: {e}", input.display()))
        .to_rgba8();
    let (sw, sh) = src.dimensions();
    let (w, h) = match &reference {
        Some(p) => image::image_dimensions(p)
            .unwrap_or_else(|e| panic!("reading ANR_REFERENCE {}: {e}", p.display())),
        None => (2560, 1792),
    };
    let _gpu_guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();

    let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = block_on(inst.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("no wgpu adapter");
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        .expect("no wgpu device");
    let ai = adapter.get_info();
    eprintln!(
        "ANRBENCH adapter '{}' {:?} input {sw}x{sh} output {w}x{h} iters {iters}",
        ai.name, ai.backend
    );

    // Non-sRGB on purpose: the sampled values pass straight through to
    // the target with no encode/decode — no double gamma.
    let format = wgpu::TextureFormat::Rgba8Unorm;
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


    // The source frame as the capture texture the callback samples.
    let src_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("anr_bench_src"),
        size: wgpu::Extent3d {
            width: sw,
            height: sh,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &src_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        src.as_raw(),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(sw * 4),
            rows_per_image: Some(sh),
        },
        wgpu::Extent3d {
            width: sw,
            height: sh,
            depth_or_array_layers: 1,
        },
    );
    let src_view = src_tex.create_view(&Default::default());
    let bg = cs.view_bind_group(&src_view);

    // Optional previous frame (ANR_PREVIOUS, same dimensions as
    // ANR_INPUT) — its capture bind group is the temporal history.
    let previous = std::env::var_os("ANR_PREVIOUS").map(|p| {
        let path = PathBuf::from(p);
        let img = image::open(&path)
            .unwrap_or_else(|e| panic!("decoding ANR_PREVIOUS {}: {e}", path.display()))
            .to_rgba8();
        assert_eq!(
            img.dimensions(),
            (sw, sh),
            "ANR_PREVIOUS {} must be {sw}x{sh} like ANR_INPUT",
            path.display()
        );
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("anr_bench_previous"),
            size: wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            img.as_raw(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(sw * 4),
                rows_per_image: Some(sh),
            },
            wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&Default::default());
        let previous_bg = cs.view_bind_group(&view);
        (img, previous_bg)
    });

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("anr_bench_target"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    if std::env::var_os("ANR_LIVE_PS2").is_some() {
        live_display(&rs, &target, &out);
        return;
    }
    let target_view = target.create_view(&Default::default());

    let dest = Rect::from_min_max(pos2(0.0, 0.0), pos2(w as f32, h as f32));
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    // Hardware replay can provide a scaled texture with a native sprite grid.
    let scale = std::env::var("ANR_PSX_SCALE").ok()
        .and_then(|n| n.parse::<u32>().ok()).unwrap_or(1).clamp(1, 8);
    let make = |cs: &mut CaptureShader, name: &str| {
        if name == super::PSX_ANR {
            return cs.callback_tex(name, dest, uv, 1.0, [sw / scale, sh / scale],
                [sw, sh], 0.0, 1.0, bg.clone(), (1.0, 1.0, [1.0; 4])).unwrap();
        }
        cs.callback_gpu(
            name,
            dest,
            uv,
            1.0,
            [sw, sh],
            0.0,
            1.0,
            bg.clone(),
            None,
            (1.0, 1.0, [1.0; 4]),
        )
        .unwrap_or_else(|| panic!("callback_gpu({name:?}) returned None"))
    };
    // Exercise the same named pipelines and installed-file precedence as
    // the UI, including the native PSX grid on a scaled source texture.
    if std::env::var_os("AES_SHADER_AUDIT").is_some() {
        let sd = egui_wgpu::ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point: 1.0 };
        let mut resources = egui_wgpu::CallbackResources::new();
        std::fs::create_dir_all(&out).unwrap();
        let base = make(&mut cs, "");
        let previous = std::env::var_os("AES_SHADER_BASELINE").map(PathBuf::from);
        let mut targets = vec![("Original", String::new())];
        for &(name, _) in super::EMBEDDED {
            let key = if let Some(dir) = &previous {
                let key = format!("baseline-{name}");
                cs.disk.insert(key.clone(), dir.join(format!("{name}.glsl")));
                key
            } else {
                name.to_owned()
            };
            targets.push((name, key));
        }
        let mut original = Vec::new();
        for (label, key) in targets {
            let start = Instant::now();
            let cb = loop {
                let cb = cs.callback_tex(&key, dest, uv, 1.0, [sw / scale, sh / scale],
                    [sw / scale, sh / scale], 60., 1., bg.clone(), (1., 1., [1.; 4])).unwrap();
                if key.is_empty() || !Arc::ptr_eq(&base.pipeline, &cb.pipeline) { break cb; }
                assert!(!matches!(cs.pipelines.get(&key), Some(None)), "{key} failed");
                assert!(start.elapsed() < Duration::from_secs(15), "{key} timed out");
                std::thread::sleep(Duration::from_millis(5));
            };
            render_once(&device, &queue, &target_view, &cb, w, h, &sd, &mut resources);
            let pixels = readback_rgba(&device, &queue, &target, w, h);
            image::save_buffer(out.join(format!("{label}.png")), &pixels, w, h, image::ColorType::Rgba8).unwrap();
            if key.is_empty() {
                original = pixels;
            } else if previous.is_none() {
                // Both halves must match the independent renders, including the seam.
                let mut split = cb;
                assert!(cs.compare(&mut split, &key, Some(0.375)), "{key} unavailable");
                render_once(&device, &queue, &target_view, &split, w, h, &sd, &mut resources);
                let actual = readback_rgba(&device, &queue, &target, w, h);
                let cut = (w as f32 * 0.375).round() as usize * 4;
                for (y, row) in actual.chunks_exact(w as usize * 4).enumerate() {
                    let i = y * row.len();
                    assert!(row[..cut] == original[i..i+cut], "{key} original row {y}");
                    assert!(row[cut..] == pixels[i+cut..i+row.len()], "{key} shader row {y}");
                }
            }
            eprintln!("Verified {label}");
        }
        return;
    }
    if std::env::var("ANR_CORE").as_deref() == Ok("psx") {
        psx_profiles(&device, &queue, &mut cs, &target, &target_view, &make, (w, h), iters, &out);
        return;
    }
    let bilinear = make(&mut cs, "");
    // `@anr` compiles asynchronously on a worker thread (like external
    // shaders): until it lands the callback carries the passthrough
    // stand-in. Poll the pipeline cache: Some(Some(_)) = built,
    // Some(None) = failed to compile, None = still building.
    let mut waited = 0u32;
    loop {
        let _ = cs.prepare_anr();
        match cs.pipelines.get("@anr") {
            Some(Some(_)) => break,
            Some(None) => panic!(
                "the \"@anr\" pipeline failed to build (shader missing or naga/compile failure)"
            ),
            None => {}
        }
        if waited >= 300 {
            panic!("the \"@anr\" pipeline did not build within 15 s");
        }
        std::thread::sleep(Duration::from_millis(50));
        waited += 1;
    }
    eprintln!("ANRBENCH '@anr' pipeline ready after ~{} ms", waited * 50);
    let ps2 = std::env::var("ANR_CORE").as_deref() == Ok("ps2");
    assert!(cs.anr_support().spatial());
    let anr = make(&mut cs, "@anr").with_anr(1., ps2);
    assert!(
        !Arc::ptr_eq(&anr.pipeline, &bilinear.pipeline),
        "the \"@anr\" callback still carries the passthrough stand-in"
    );
    // `@anr-temporal` (only with ANR_PREVIOUS): same pipeline-poll wait
    // as `@anr`, then the callback carries the previous frame as its
    // history.
    let temporal = previous.as_ref().map(|(_, previous_bg)| {
        let mut waited = 0u32;
        loop {
            let _ = cs.prepare_anr();
            match cs.pipelines.get("@anr-temporal") {
                Some(Some(_)) => break,
                Some(None) => panic!(
                    "the \"@anr-temporal\" pipeline failed to build (shader missing or naga/compile failure)"
                ),
                None => {}
            }
            if waited >= 300 {
                panic!("the \"@anr-temporal\" pipeline did not build within 15 s");
            }
            std::thread::sleep(Duration::from_millis(50));
            waited += 1;
        }
        eprintln!(
            "ANRBENCH '@anr-temporal' pipeline ready after ~{} ms",
            waited * 50
        );
        assert!(cs.anr_support().temporal());
        let cb = make(&mut cs, "@anr-temporal")
            .with_anr(1., ps2)
            .with_history(previous_bg.clone());
        assert!(
            !Arc::ptr_eq(&cb.pipeline, &bilinear.pipeline),
            "the \"@anr-temporal\" callback still carries the passthrough stand-in"
        );
        cb
    });

    let sd = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [w, h],
        pixels_per_point: 1.0,
    };
    let mut resources = egui_wgpu::CallbackResources::new();
    std::fs::create_dir_all(&out).expect("create ANR_OUT");

    let generated = previous.as_ref().filter(|_| std::env::var_os("ANR_GENERATE").is_some())
        .map(|(_, prev)| {
            for _ in 0..300 {
                cs.prepare_anr();
                if cs.generation_ready() || cs.generation_failed() { break; }
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(cs.generation_ready(), "frame generation unavailable");
            make(&mut cs, super::GENERATE).with_anr(1., ps2).with_history(prev.clone())
        });
    // bilinear + anr always; temporal too when ANR_PREVIOUS was given.
    let mut cases: Vec<(&str, &super::CapCallback)> = vec![("bilinear", &bilinear), ("anr", &anr)];
    if let Some(cb) = temporal.as_ref() {
        cases.push(("temporal", cb));
    }
    if let Some(cb) = generated.as_ref() {
        cases.push(("generated", cb));
    }
    for (label, cb) in cases {
        let (mean, median, min, p95, max) = bench_frames(
            &device,
            &queue,
            &target_view,
            cb,
            w,
            h,
            &sd,
            &mut resources,
            24,
            iters,
        );
        // One extra, untimed frame for the saved picture.
        render_once(&device, &queue, &target_view, cb, w, h, &sd, &mut resources);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let rgba = readback_rgba(&device, &queue, &target, w, h);
        if label == "temporal" && std::env::var_os("ANR_VERIFY").is_some() {
            // Validate the actual frame rotation and each upload route against the
            // independently bound shader above, including the first frame after a load.
            let (prev, _) = previous.as_ref().unwrap();
            let size = [sw as usize, sh as usize];
            for route in ["upload", "buffer", "texture"] {
                cs.new_session();
                cs.begin_picture(1, size, 0);
                cs.upload_frame(1, prev.as_raw(), sw, sh);
                assert!(cs.begin_scanout(2, size, 0, Some(77)));
                match route {
                    "buffer" => {
                        use wgpu::util::DeviceExt;
                        let mut packed = src.as_raw().clone();
                        for px in packed.chunks_exact_mut(4) {
                            px.swap(0, 2);
                        }
                        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("Simulated PS2 scanout"),
                            contents: &packed,
                            usage: wgpu::BufferUsages::STORAGE,
                        });
                        cs.display_buffer(&buffer, sw, sh);
                    }
                    "texture" => cs.display_texture(Arc::new(src_tex.clone())),
                    _ => cs.upload_frame(2, src.as_raw(), sw, sh),
                }
                let actual = cs.callback(super::ANR, dest, uv, 1., [sw, sh], 2., 1.).unwrap();
                let actual = cs.reconstruct(actual, 1., ps2);
                assert!(actual.history.is_some());
                render_once(&device, &queue, &target_view, &actual, w, h, &sd, &mut resources);
                let check = readback_rgba(&device, &queue, &target, w, h);
                assert!(check == rgba, "Live {route} path differs from temporal reference");
                assert!(!cs.begin_scanout(3, size, 0, Some(77)));
                let repeat = cs.callback(super::ANR, dest, uv, 1., [sw, sh], 3., 1.).unwrap();
                let repeat = cs.reconstruct(repeat, 1., ps2);
                render_once(&device, &queue, &target_view, &repeat, w, h, &sd, &mut resources);
                assert!(readback_rgba(&device, &queue, &target, w, h) == rgba,
                    "Repeated field changed the displayed image");
                assert!(cs.begin_scanout(4, size, 3, Some(77)));
                assert!(cs.previous.is_none(), "History survived state load");
                cs.begin_picture(6, size, 3);
                assert!(cs.previous.is_none(), "History survived skipped frame");
                cs.begin_picture(7, [size[0] + 1, size[1]], 3);
                assert!(cs.previous.is_none(), "History survived resize");
            }
            ghost_regression(
                &device,
                &queue,
                &mut cs,
                &target,
                &target_view,
                &sd,
                &mut resources,
                dest,
                uv,
                (w, h),
            );
            eprintln!("Verified CPU, PS2 buffer, GCX texture, repeated field, history resets and ghost exposure");
        }
        let path = out.join(format!("{label}.png"));
        image::save_buffer(&path, &rgba, w, h, image::ColorType::Rgba8)
            .unwrap_or_else(|e| panic!("saving {}: {e}", path.display()));
        eprintln!(
            "ANRBENCH {label:8} {w}x{h} mean {mean:.3} ms/frame median {median:.3} min {min:.3} p95 {p95:.3} max {max:.3} ({iters} iters) -> {}",
            path.display()
        );
    }
    if let Some(folder) = std::env::var_os("ANR_PREVIEW") {
        preview_panel(&rs, &cs, &PathBuf::from(folder));
    }
}


// Exercise the UI's real frame-slot, shader and egui paint path at an
// explicit refresh cadence. This measures GPU submissions, not scanout.
fn live_display(rs: &egui_wgpu::RenderState, target: &wgpu::Texture, out: &std::path::Path) {
    use crate::emulation::{EmuView, Session, draw_session, ps2, psx};
    use eframe::egui;
    let game = PathBuf::from(std::env::var_os("AES_NR_PS2_GAME").unwrap());
    let state = std::env::var_os("AES_NR_PS2_STATE").unwrap();
    // In a test build the PS2 core uses a per-process temp folder.
    let slot = ps2::slot_path(&game, 3).unwrap();
    assert!(slot.starts_with(std::env::temp_dir()));
    std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
    assert!(!slot.exists());
    std::fs::copy(state, &slot).unwrap();
    std::fs::create_dir_all(out).unwrap();
    let mut emu = EmuView::new();
    emu.cap_shader = Some(CaptureShader::new(rs));
    emu.render.anr_enabled = true;
    emu.render.anr_temporal = true;
    emu.render.anr_generation = std::env::var_os("ANR_LIVE_NO_FG").is_none();
    emu.render.stats_overlay = true;
    let game = ps2::Session::start(&game, Some("<built-in>".into()), 1, None).unwrap();
    game.set_upscale(std::env::var("ANR_LIVE_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(4));
    game.request_state(psx::StateReq::Load(3));
    emu.session = Some(Session::Ps2(game));
    let ctx = egui::Context::default();
    ctx.set_fonts(crate::app_font_definitions());
    let (dev,q) = (&rs.device,&rs.queue);
    let (w,h) = (target.width(),target.height());
    let view = target.create_view(&Default::default());
    let area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32));
    let sd = egui_wgpu::ScreenDescriptor { size_in_pixels: [w,h], pixels_per_point: 1. };
    let mut renderer = rs.renderer.write();
    let hz: f64 = std::env::var("ANR_HZ").unwrap_or("120".into()).parse().unwrap();
    let step = Duration::from_secs_f64(1./hz);
    let start = Instant::now();
    let mut playing = None;
    let mut next = start;
    let mut last = start;
    let mut paints = 0;
    let mut saw_generation = false;
    loop {
        if let Some(Session::Ps2(game)) = emu.session.as_ref() {
            if let Some(m) = game.take_state_msg() {
                assert!(m.contains("loaded"), "{m}");
                playing = Some(Instant::now());
            }
            assert!(!game.finished(), "worker failed: {:?}",game.load_error());
        }
        assert!(start.elapsed().as_secs()<60, "state load timeout");
        let mut frame = ctx.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |ui| {
            draw_session(ui, &ui.painter().clone(), area, area, &mut emu, 1., 1., false);
        });
        for (id, delta) in frame.textures_delta.set.drain() {
            for part in delta { renderer.update_texture(dev, q, id, &part); }
        }
        let jobs = ctx.tessellate(frame.shapes, frame.pixels_per_point);
        let mut enc = dev.create_command_encoder(&Default::default());
        let prepared = renderer.update_buffers(dev, q, &mut enc, &jobs, &sd);
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            renderer.render(&mut pass, &jobs, &sd);
        }
        q.submit(prepared.into_iter().chain([enc.finish()]));
        for id in frame.textures_delta.free.drain() {
            renderer.free_texture(&id);
        }

        paints += 1;
        if last.elapsed().as_secs_f32() >= 1.05 {
            let cs = emu.cap_shader.as_ref().unwrap();
            let status = cs.output_status();
            eprintln!("LIVE source {:.1}, paints {:.1}/s, {status} size {:?}", emu.fx.stats_fps, paints as f32/last.elapsed().as_secs_f32(),emu.direct_size);
            saw_generation |= cs.output.rate.is_some_and(|(_, extra)| extra > 0.);
            last = Instant::now();
            paints = 0;
        }
        if playing.is_some_and(|t| t.elapsed().as_secs() >= 8) { break; }
        next += step;
        if next < Instant::now() { next = Instant::now(); }
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    emu.stop_session();
    let bytes = readback_rgba(dev,q,target,w,h);
    image::save_buffer(out.join("live.png"), &bytes,w,h,image::ColorType::Rgba8).unwrap();
    std::fs::remove_file(slot).unwrap();
    assert_eq!(saw_generation, emu.render.anr_generation, "unexpected midpoint activity");
}

/// Optional offscreen screenshots with the actual AES font stack and renderer.
fn preview_panel(rs: &egui_wgpu::RenderState, cs: &CaptureShader, out: &std::path::Path) {
    use crate::emulation::{PanelRows, render_panel};
    use eframe::egui;
    std::fs::create_dir_all(out).unwrap();
    let (dev, q) = (&rs.device, &rs.queue);
    for (w, h, ps2) in [(1440, 810, true), (1024, 600, false), (480, 570, true)] {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::app_font_definitions());
        let area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32));
        let mut renderer = rs.renderer.write();
        let target = dev.create_texture(&wgpu::TextureDescriptor {
            label: Some("ANR overlay preview"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: rs.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let sd = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [w, h],
            pixels_per_point: 1.,
        };
        let mut opts = crate::settings::RenderOpts {
            ps2_upscale: 2,
            gcn_upscale: 2,
            anr_enabled: true,
            ..Default::default()
        };
        let rows = PanelRows {
            ps2,
            gcn: !ps2,
            hardware_scaling: true,
            active_scale: 2,
            highest_scale: 8,
            frame: Some((1024, 896)),
            output: Some(egui::vec2(2048., 1792.)),
            ..Default::default()
        };
        for round in 0..3 {
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(area),
                    ..Default::default()
                },
                |ui| {
                    if round == 1 {
                        crate::emulation::draw_launch_screen(ui.painter(), area, "Final Fantasy VII (USA) (Disc 1)", "Extracting disc…",
                            crate::emulation::LaunchBar::Bytes(318<<20, 712<<20), 1., 1.);
                        return;
                    }
                    let mut open = true;
                    render_panel(
                        ui,
                        &mut open,
                        &mut opts,
                        true,
                        Some(cs),
                        rows,
                        area,
                        1.,
                        true,
                        1.,
                    );
                },
            );
            for (id, delta) in frame.textures_delta.set.drain() {
                for part in delta { renderer.update_texture(dev, q, id, &part); }
            }
            let jobs = ctx.tessellate(frame.shapes, frame.pixels_per_point);
            let mut enc = dev.create_command_encoder(&Default::default());
            let prepared = renderer.update_buffers(dev, q, &mut enc, &jobs, &sd);
            {
                let mut pass = enc
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    })
                    .forget_lifetime();
                renderer.render(&mut pass, &jobs, &sd);
            }
            q.submit(prepared.into_iter().chain([enc.finish()]));
            for id in frame.textures_delta.free.drain() {
                renderer.free_texture(&id);
            }
            if round == 1 {
                let bytes = readback_rgba(dev,q,&target,w,h);
                image::save_buffer(out.join(format!("loading-{w}.png")), &bytes,w,h,image::ColorType::Rgba8).unwrap();
            }
        }
        let bytes = readback_rgba(dev, q, &target, w, h);
        image::save_buffer(
            out.join(format!("overlay-{w}.png")),
            &bytes,
            w,
            h,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
}
