//! Neon Ronin draws a city, a textured relief and a final glitch/bloom pass.
//! The private channel bindings leave the player's cover texture untouched.
use super::{OFFSCREEN_FORMAT, OffscreenRes, SPEC_BINS, Shadertoy, f16_bits, upload_texture, wgpu};
use wgpu::util::DeviceExt;
mod mesh;
use super::scenes;

pub(super) const NAME: &str = "Neon Ronin";
pub(super) const SIZE: [u32; 2] = [1672, 941];
pub(super) const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<mesh::Vertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Float32x4],
};
const VERTEX: &str = include_str!("../../shaders/ronin/portrait.wgsl");
const PORTRAIT: &str = include_str!("../../shaders/ronin/portrait.glsl");
const FINISH: &str = include_str!("../../shaders/ronin/finish.glsl");
pub(super) fn with_palette(src: &str) -> String {
    format!(
        "{}\n{src}",
        include_str!("../../shaders/ronin/palette.glsl")
    )
}
pub(super) fn vertex_shader(device: &wgpu::Device) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Neon Ronin mesh"),
        source: wgpu::ShaderSource::Wgsl(VERTEX.into()),
    })
}

// Log bins match the vertical bars. A slowly decaying per-band reference
// compensates for quieter treble without magnifying the noise floor.
const COUNT: usize = 41;
pub(super) struct Bands {
    peaks: [f32; COUNT],
    levels: [f32; COUNT],
}
impl Default for Bands {
    fn default() -> Self {
        Self {
            peaks: [0.; COUNT],
            levels: [0.; COUNT],
        }
    }
}
impl Bands {
    pub fn update(&mut self, bins: &[f32], rate: Option<u32>, dt: f32) {
        let dt = dt.clamp(0., 0.1);
        let mut target = [0.; COUNT];
        if let Some(rate) = rate.filter(|&r| r > 0 && !bins.is_empty()) {
            let bin_hz = rate as f32 / (4. * bins.len() as f32);
            let hi = 11000_f32.min(rate as f32 * 0.25).max(35.);
            let mut left = 34. / bin_hz;
            for (i, value) in target.iter_mut().enumerate() {
                let right = 34. * (hi / 34.).powf((i + 1) as f32 / COUNT as f32) / bin_hz;
                let start = (left.round() as usize).min(bins.len() - 1);
                let end = (right.round() as usize).clamp(start + 1, bins.len());
                let db = bins[start..end].iter().copied().fold(0., f32::max);
                let amp = (0.11512925 * db.min(80.)).exp() - 1.;
                let floor = 6. - 4.8 * i as f32 / COUNT as f32;
                self.peaks[i] = (self.peaks[i] * (-dt / 3.5).exp()).max(amp).max(floor);
                *value = (amp / self.peaks[i]).powf(0.65);
                left = right;
            }
        }
        for (i, level) in self.levels.iter_mut().enumerate() {
            let wanted = 0.56 * target[i]
                + 0.22 * (target[i.saturating_sub(1)] + target[(i + 1).min(COUNT - 1)]);
            let tau = if wanted > *level { 0.011 } else { 0.114 };
            *level += (wanted - *level) * (1. - (-dt / tau).exp());
        }
    }
    pub fn texture(&self, tinted: bool) -> Vec<u16> {
        let mut data = vec![0; SPEC_BINS];
        for (dst, v) in data.iter_mut().zip(self.levels) {
            *dst = f16_bits(v);
        }
        // This effect only samples the first 41 texels for the spectrum.
        data[SPEC_BINS - 1] = f16_bits(if tinted { 1. } else { 0. });
        data
    }
}

pub(super) struct Source {
    city: image::RgbaImage,
    hero: image::RgbaImage,
    mesh: mesh::Mesh,
    body: wgpu::RenderPipeline,
    finish: wgpu::RenderPipeline,
}
impl Source {
    pub fn load(
        d: &wgpu::Device,
        bgl: &wgpu::BindGroupLayout,
        vs: &wgpu::ShaderModule,
        design: Option<usize>,
    ) -> Option<Self> {
        let decode = |bytes: &[u8]| {
            image::load_from_memory(bytes)
                .ok()
                .map(|img| img.into_rgba8())
        };
        let build = |src: &str, mesh: bool| {
            Shadertoy::build_pipeline(d, bgl, vs, OFFSCREEN_FORMAT, src, mesh, !mesh && design.is_some())
        };
        if let Some(i) = design {
            let art = &scenes::DESIGNS[i];
            return Some(Self {
                body: build(&scenes::source(i, scenes::BODY), true)?,
                finish: build(&scenes::source(i, scenes::FINISH), false)?,
                city: decode(art.scene)?,
                hero: decode(art.portrait)?,
                mesh: mesh::Mesh::bust(i),
            });
        }
        Some(Self {
            body: build(&with_palette(PORTRAIT), true)?,
            finish: build(FINISH, false)?,
            city: decode(include_bytes!("../../assets/shadertoys/RoninCity.png"))?,
            hero: decode(include_bytes!("../../assets/shadertoys/NeonRonin.png"))?,
            mesh: mesh::Mesh::new(),
        })
    }
}
pub(super) struct Model {
    body: wgpu::RenderPipeline,
    finish: wgpu::RenderPipeline,
    city: wgpu::BindGroup,
    hero: wgpu::BindGroup,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    bgl: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    spectrum: wgpu::TextureView,
    sampler: wgpu::Sampler,
}
pub(super) struct Target {
    view: wgpu::TextureView,
    read: wgpu::BindGroup,
}
impl Model {
    pub fn upload(toy: &Shadertoy, src: Source) -> Self {
        let d = &toy.device;
        let spectrum = toy.shared.spec_tex.create_view(&Default::default());
        let bind = |img: &image::RgbaImage| {
            let (_, view) = upload_texture(d, &toy.queue, img.width(), img.height(), img);
            Shadertoy::bind_group(
                d,
                &toy.bgl,
                &toy.shared.uniforms,
                &spectrum,
                &toy.sampler,
                &view,
            )
        };
        let buffer = |usage, contents: &[u8]| {
            d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Neon Ronin"),
                usage,
                contents,
            })
        };
        Self {
            body: src.body,
            finish: src.finish,
            city: bind(&src.city),
            hero: bind(&src.hero),
            vertices: buffer(
                wgpu::BufferUsages::VERTEX,
                bytemuck::cast_slice(&src.mesh.vertices),
            ),
            indices: buffer(
                wgpu::BufferUsages::INDEX,
                bytemuck::cast_slice(&src.mesh.indices),
            ),
            count: src.mesh.indices.len() as u32,
            bgl: toy.bgl.clone(),
            uniforms: toy.shared.uniforms.clone(),
            spectrum,
            sampler: toy.sampler.clone(),
        }
    }
    pub fn render(
        &self,
        d: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        stage: &wgpu::RenderPipeline,
        res: &mut OffscreenRes,
        dissolve: Option<f32>,
    ) {
        let [width, height] = res.size;
        let target = res.ronin_target.get_or_insert_with(|| {
            let view = d
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Neon Ronin scene"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    dimension: wgpu::TextureDimension::D2,
                    mip_level_count: 1,
                    sample_count: 1,
                    format: OFFSCREEN_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            let read = Shadertoy::bind_group(
                d,
                &self.bgl,
                &self.uniforms,
                &self.spectrum,
                &self.sampler,
                &view,
            );
            Target { view, read }
        });
        for (view, pipe, group, body) in [
            (&target.view, stage, &self.city, true),
            (&res.view, &self.finish, &target.read, false),
        ] {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Neon Ronin"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: if !body && dissolve.is_some() {
                            wgpu::LoadOp::Load
                        } else { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipe);
            if !body {
                let k = f64::from(dissolve.unwrap_or(1.));
                pass.set_blend_constant(wgpu::Color { r:k, g:k, b:k, a:k });
            }
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
            if body {
                pass.set_pipeline(&self.body);
                pass.set_bind_group(0, &self.hero, &[]);
                pass.set_vertex_buffer(0, self.vertices.slice(..));
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.count, 0, 0..1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shadertoy::egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};
    #[test]
    fn spectrum_releases_and_tint_is_independent() {
        let mut b = Bands::default();
        let mut bins = [0.; SPEC_BINS];
        bins[43] = 35.;
        b.update(&bins, Some(48000), 1. / 60.);
        let first = b.texture(false);
        let tint = b.texture(true);
        assert!(first[..COUNT].iter().any(|&v| v > 0));
        assert_eq!(&first[..COUNT], &tint[..COUNT]);
        assert_ne!(first[SPEC_BINS - 1], tint[SPEC_BINS - 1]);
        for _ in 0..120 {
            b.update(&bins, None, 1. / 60.);
        }
        assert!(b.texture(false).iter().all(|&v| v == 0));
    }
    #[test]
    #[ignore = "requires a graphics adapter"]
    fn neon_ronin_gpu() {
        render(None);
    }

    #[test]
    #[ignore = "requires a graphics adapter"]
    fn portrait_scenes_gpu() {
        for index in 0..scenes::DESIGNS.len() { render(Some(index)); }
    }

    fn render(design: Option<usize>) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        if cfg!(windows) {
            desc.backends = wgpu::Backends::DX12;
        }
        let inst = wgpu::Instance::new(desc);
        let a = rt
            .block_on(inst.request_adapter(&Default::default()))
            .unwrap();
        let (d, q) = rt.block_on(a.request_device(&Default::default())).unwrap();
        let mut toy = Shadertoy::from_device(&d, &q, OFFSCREEN_FORMAT);
        let name = match design {
            Some(0..=2) => scenes::SAKURA,
            Some(_) => scenes::CRIMSON,
            None => NAME,
        };
        toy.select(name);
        if let Some(i) = design { toy.designs[i/3] = (i%3) as u8; }
        let key = scenes::key(name, toy.designs);
        toy.warm_idx = toy.order.len();
        let start = std::time::Instant::now();
        while toy.pipeline_for(key).is_none() {
            assert!(!toy.selection_failed() && start.elapsed().as_secs() < 30);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut resources = CallbackResources::default();
        let mut frame = |name: &str, t: f32, tint: bool, palette: [[u8; 3]; 3], live: bool| {
            let (w, h) = (1280u32, 720u32);
            if design.is_some() {
                toy.ronin_bands = Bands::default();
                toy.electric = Default::default();
                toy.candle_history = Default::default();
            }
            toy.set_palette(&palette.map(|[r, g, b]| eframe::egui::Color32::from_rgb(r, g, b)));
            let bins: Vec<_> = (0..512)
                .map(|i| (i as f32 * 0.21).cos().abs() * 20. + 6.)
                .collect();
            for _ in 0..4 {
                toy.update_spectrum(&bins, live.then_some(48000), 1. / 60.);
            }
            if name == "midpoint" {
                toy.designs[0] = 1;
                let start = std::time::Instant::now();
                while toy.pipeline_for(scenes::DESIGNS[1].key).is_none() {
                    assert!(!toy.selection_failed() && start.elapsed().as_secs() < 30);
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            let mut cb = toy.callback(0., 1., tint);
            if name == "midpoint" {
                cb.transition.as_mut().expect("expected a design transition").1 = 0.5;
                toy.designs[0] = 0;
                let queued = toy.callback(0., 1., tint);
                assert!(std::sync::Arc::ptr_eq(cb.pipeline.as_ref().unwrap(), queued.pipeline.as_ref().unwrap()));
                toy.designs[0] = 1;
                toy.shown.as_mut().unwrap().1 -= std::time::Duration::from_secs(1);
            }
            cb.uniforms.time = t;
            cb.uniforms.fade = 1.;
            let mut enc = d.create_command_encoder(&Default::default());
            cb.prepare(
                &d,
                &q,
                &ScreenDescriptor {
                    size_in_pixels: [w, h],
                    pixels_per_point: 1.,
                },
                &mut enc,
                &mut resources,
            );
            let tex = &resources.get::<OffscreenRes>().unwrap()._tex;
            let read = d.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: (w * h * 4) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                tex.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(w * 4),
                        rows_per_image: Some(h),
                    },
                },
                tex.size(),
            );
            q.submit([enc.finish()]);
            read.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
            d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let bytes = read.get_mapped_range(..).unwrap().to_vec();
            if let Some(dir) = std::env::var_os("AES_RONIN_PREVIEW") {
                image::save_buffer(
                    std::path::Path::new(&dir).join(format!("{name}.png")),
                    &bytes,
                    w,
                    h,
                    image::ColorType::Rgba8,
                )
                .unwrap();
            }
            assert!(bytes.chunks_exact(4).any(|p| p[1] > 150));
            bytes
        };
        let warm = [[255, 40, 5], [255, 135, 17], [255, 210, 35]];
        let cool = [[10, 20, 255], [62, 123, 255], [32, 245, 190]];
        if let Some(i) = design {
            let take = |tag: &str| format!("{}-{tag}", scenes::DESIGNS[i].label);
            let rest = frame(&take("rest"), 0., false, warm, false);
            let blink = frame(&take("blink"), 2.62, false, warm, false);
            assert!(rest != blink);
            let live = frame(&take("live"), 1.94, false, warm, true);
            let tint = frame(&take("tint"), 1.94, true, cool, true);
            assert!(live != rest);
            assert_eq!(live == tint, i >= 3, "tint isolation for design {i}");
            if i >= 3 {
                // Hold the spectrum still. Hot tips on the right should
                // keep flickering independently of changes in FFT level.
                let later = frame(&take("flicker"), 2.13, false, warm, true);
                let mut moving = 0;
                for y in 80..302 {
                    for x in 1080..1270 {
                        let k = 4*(1280*y+x);
                        if live[k].max(later[k]) > 195 && live[k].abs_diff(later[k]) > 65 {
                            moving += 1;
                        }
                    }
                }
                assert!(moving > 25, "missing flame movement in design {i}: {moving}");
            }
            if i == 0 {
                // Render a real transition with both portraits at the same
                // time and compare against the two independent endpoints.
                let mid = frame("midpoint", 1.94, false, warm, true);
                let end = frame("endpoint", 1.94, false, warm, true);
                assert!(live != end);
                assert!(mid.iter().zip(live.iter().zip(end)).all(|(&m, (&a, b))|
                    (2*i32::from(m) - i32::from(a) - i32::from(b)).abs() <= 4));
            }
            return;
        }
        let rest = frame("rest", 0., false, warm, false);
        let inhale = frame("inhale", 1.94, false, warm, false);
        // This strip is sky just below the left flyaways. A second,
        // incorrectly scaled hair layer spills gold strands into it.
        for pixels in [&rest, &inhale] {
            let mut stray = 0;
            for y in 250..322 {
                for x in 420..456 {
                    let i = (1280 * y + x) * 4;
                    if pixels[i] > 100 && pixels[i+1] > 65 && pixels[i+2] < pixels[i] {
                        stray += 1;
                    }
                }
            }
            assert!(stray < 16, "displaced hair in the skyline: {stray} pixels");
        }
        // The head stays rigid and rises just one pixel at 720p. Both
        // shoulders should rise about halfway to the original full breath.
        for (x0, y0, rise) in [
            (556usize, 192usize, 1..=1),
            (615, 80, 1..=1),
            (610, 305, 1..=1),
            (383, 445, 4..=6),
            (860, 440, 4..=6),
        ] {
            let diff = |dy: usize| {
                let mut error = 0usize;
                for y in y0..y0 + 38 {
                    for x in x0..x0 + 44 {
                        let i = 4 * (1280 * y + x);
                        for c in 0..3 {
                            error += rest[i + c].abs_diff(inhale[i + c - 5120 * dy]) as usize;
                        }
                    }
                }
                error
            };
            let dy = (0..=12).min_by_key(|&dy| diff(dy)).unwrap();
            assert!(rise.contains(&dy), "{x0},{y0} rose {dy}px");
        }
        // Check the eye against a quiet backdrop. Live blue bars can show
        // through gaps in the fringe near the old beam.
        for y in 229..311 {
            for x in 650..795 {
                let i = (1280 * y + x) * 4;
                let [r, g, b] = [rest[i], rest[i + 1], rest[i + 2]];
                assert!(g < 130 || b < 140 || r > 90, "cyan sight at {x},{y}");
            }
        }
        // The violet lock outside the old diagonal cut must cover the skyline.
        let mut violet = 0;
        for y in 209..217 {
            for x in 812..818 {
                let i = (1280 * y + x) * 4;
                violet += rest[i + 2].saturating_sub(rest[i + 1]) as usize;
            }
        }
        assert!(violet > 6 * 8 * 65, "clipped hair");
        frame("rainbow", 5.6, false, warm, true);
        let red = frame("warm", 5.6, true, warm, true);
        let blue = frame("cool", 5.6, true, cool, true);
        // Sample inside each material so the background can't pass for a reflection.
        for (name, x, y0, w, h, min_delta) in [
            ("left shoulder", 340, 475, 70, 75, 4),
            ("right shoulder", 870, 475, 70, 75, 4),
            ("left floor", 102, 622, 70, 75, 4),
            ("right floor", 1080, 622, 70, 75, 4),
            ("left hair", 500, 106, 40, 45, 6),
            ("right hair", 730, 125, 35, 100, 6),
            ("collar", 704, 395, 62, 52, 5),
            ("neck", 617, 416, 48, 62, 2),
        ] {
            let sum = |data: &[u8], c: usize| {
                (y0..y0 + h)
                    .flat_map(|y| (x..x + w).map(move |x| data[(y * 1280 + x) * 4 + c] as usize))
                    .sum::<usize>()
            };
            let threshold = min_delta * w * h;
            assert!(sum(&red, 0) > sum(&blue, 0) + threshold, "red {name}");
            assert!(sum(&blue, 2) > sum(&red, 2) + threshold, "blue {name}");
        }
        // A single track can put warm and cool highlights on opposite sides.
        let split = frame(
            "split",
            5.6,
            true,
            [[8, 24, 255], [120, 35, 120], [255, 24, 8]],
            true,
        );
        for (x0, y0, channel) in [(500, 106, 0), (730, 125, 2)] {
            let mut delta = 0i32;
            for y in y0..y0 + 45 {
                for x in x0..x0 + 35 {
                    let i = (1280 * y + x) * 4;
                    delta += split[i + channel] as i32 - split[i + 2 - channel] as i32;
                }
            }
            assert!(delta > 35 * 45 * 3, "wrong hair highlight at {x0}");
        }
        // Both violet irises should disappear and return, even if AES
        // has been open for an hour before the shader is selected.
        // Check the former double-blink instant explicitly: eyes stay open there.
        for (name, time, open_time) in [
            ("blink", 1.55, 1.85),
            ("single-blink", 8.27, 8.65),
            ("late-blink", 3601.55, 3601.85),
        ] {
            let closed = frame(name, time, false, warm, true);
            let open = frame(&format!("{name}-open"), open_time, false, warm, true);
            for center in [593, 692] {
                let mut delta = 0i32;
                for y in 266..=272 {
                    for x in center - 6..=center + 6 {
                        let blue = (1280 * y + x) * 4 + 2;
                        delta += open[blue] as i32 - closed[blue] as i32;
                    }
                }
                assert!(delta > 13 * 7 * 25, "missing {name} at {center}");
            }
        }
        let glitch = frame("glitch", 3.41, false, warm, true);
        let steady = frame("steady", 23.20, false, warm, true);
        let repeat = frame("repeat", 23.41, false, warm, true);
        for pixels in [&red, &blue, &glitch, &repeat] {
            // Bright jacket trim and reflections under the media strip
            // should stay below the text, even during a glitch.
            for row in pixels.chunks_exact(1280 * 4).skip(462) {
                for px in row[240 * 4..1040 * 4].chunks_exact(4) {
                    assert!(px[..3].iter().all(|&v| v < 135), "bright strip {px:?}");
                }
            }
        }
        // Compare the outer bars away from the character. The spectrum
        // is held constant, so a burst should shift both sides.
        for x0 in [52, 1052] {
            let difference = |pixels: &[u8]| {
                let mut total = 0usize;
                for y in 325..420 {
                    for x in x0..x0 + 176 {
                        let i = (1280 * y + x) * 4;
                        for c in [0, 2] {
                            total += pixels[i + c].abs_diff(steady[i + c]) as usize;
                        }
                    }
                }
                total / (176 * 95 * 2)
            };
            assert!(difference(&glitch) >= 6, "first burst at {x0}");
            assert!(difference(&repeat) >= 6, "later burst at {x0}");
        }
        toy.select("ElectricBlur");
        assert_eq!(toy.current(), "ElectricBlur");
    }
}
