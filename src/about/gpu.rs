//! Starbound's live render graph. Intermediate targets use bottom-up UVs
//! (the original GLSL convention). Only the final pass faces egui.
use wgpu::{util::DeviceExt, *};

const HDR: TextureFormat = TextureFormat::Rgba16Float;
const COLOR: TextureFormat = TextureFormat::Rgba8Unorm;
const DEPTH: TextureFormat = TextureFormat::Depth24Plus;
const PANELS: &[u8] = asset!("panels.bin");
const FLIGHT: &[u8; 4080 * 64] = asset!("flight.bin");

fn shader(device: &Device, name: &str, source: &str, stage: naga::ShaderStage) -> ShaderModule {
    let source = include_str!("common.glsl").to_owned()
        + &source.replace("#include_lights", include_str!("lights.glsl"));
    let ir = naga::front::glsl::Frontend::default()
        .parse(&naga::front::glsl::Options::from(stage), &source)
        .unwrap_or_else(|e| panic!("{name} {}", e.emit_to_string(&source)));
    device.create_shader_module(ShaderModuleDescriptor {
        label: Some(name),
        source: ShaderSource::Naga(std::borrow::Cow::Owned(ir)),
    })
}

fn pipeline(
    d: &Device,
    name: &str,
    vert: &str,
    frag: &str,
    mesh: bool,
    depth: bool,
    format: TextureFormat,
) -> RenderPipeline {
    let vs = shader(d, name, vert, naga::ShaderStage::Vertex);
    let fs = shader(d, name, frag, naga::ShaderStage::Fragment);
    let attributes = vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Float32x3,3=>Float32x3];
    let panels = [Some(VertexBufferLayout {
        array_stride: 48,
        step_mode: VertexStepMode::Instance,
        attributes: &attributes,
    })];
    d.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(name),
        layout: None,
        vertex: VertexState {
            module: &vs,
            entry_point: Some("main"),
            buffers: if mesh { &panels } else { &[] },
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: &fs,
            entry_point: Some("main"),
            targets: &[Some(format.into())],
            compilation_options: Default::default(),
        }),
        primitive: Default::default(),
        depth_stencil: depth.then_some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Less),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn surface(
    d: &Device,
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsages,
    mips: u32,
) -> Texture {
    d.create_texture(&TextureDescriptor {
        label: Some("About"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: usage | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn upload(q: &Queue, texture: &Texture, level: u32, bytes: &[u8]) {
    let extent = texture.size().mip_level_size(level, TextureDimension::D2);
    q.write_texture(
        TexelCopyTextureInfo {
            mip_level: level,
            ..texture.as_image_copy()
        },
        bytes,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * extent.width),
            rows_per_image: None,
        },
        extent,
    );
}

fn atlas(d: &Device, q: &Queue, png: &[u8]) -> TextureView {
    let mut image = image::load_from_memory(png)
        .expect("embedded About atlas")
        .into_rgba8();
    let mips = 4;
    let tex = surface(
        d,
        image.width(),
        image.height(),
        COLOR,
        TextureUsages::COPY_DST,
        mips,
    );
    for level in 0..mips {
        if level > 0 {
            image = image::imageops::resize(
                &image,
                image.width() / 2,
                image.height() / 2,
                image::imageops::FilterType::Triangle,
            );
        }
        upload(q, &tex, level, &image);
    }
    tex.create_view(&Default::default())
}

struct Pass {
    pipeline: RenderPipeline,
    group: BindGroup,
    uniforms: Buffer,
    color: TextureView,
    depth: Option<TextureView>,
    load: bool,
    vertices: u32,
    instances: u32,
}

impl Pass {
    fn draw(
        &self,
        encoder: &mut CommandEncoder,
        q: &Queue,
        frame: &[f32; 16],
        mesh: Option<(&Buffer, std::ops::Range<u32>)>,
    ) {
        q.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(frame));
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Starbound"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &self.color,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: if self.load {
                        LoadOp::Load
                    } else {
                        LoadOp::Clear(Color::BLACK)
                    },
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: self.depth.as_ref().map(|view| {
                RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.),
                        store: StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        let instances = if self.load {
            let (buffer, range) = mesh.expect("city geometry");
            pass.set_vertex_buffer(0, buffer.slice(..));
            range
        } else {
            0..self.instances
        };
        pass.draw(0..self.vertices, instances);
    }
}

struct Resources {
    sky: RenderPipeline,
    buildings: RenderPipeline,
    blur: RenderPipeline,
    rise: RenderPipeline,
    post: RenderPipeline,
    film: TextureView,
    signs: TextureView,
    banners: TextureView,
    author: TextureView,
    avatar: TextureView,
    group: TextureView,
    back: TextureView,
    brand: TextureView,
    features: TextureView,
    gametext: TextureView,
    stitle: TextureView,
}

pub struct Scene {
    pub output: TextureView,
    panels: Buffer,
    level: usize,
    capture: Texture,
    resources: Resources,
    city: Vec<Pass>,
    pixels: Vec<Pass>,
    composite: Pass,
}

pub const WIDTHS: [u32; 4] = [576, 960, 1344, 1920];

impl Scene {
    pub fn new(d: &Device, q: &Queue, level: usize, display: u32) -> Self {
        let panels = d.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("City panels"),
            contents: PANELS,
            usage: BufferUsages::VERTEX,
        });
        let quad = include_str!("quad.vert");
        let sky = pipeline(d, "Sky", quad, include_str!("dusk.frag"), false, false, HDR);
        let buildings = pipeline(
            d,
            "City",
            include_str!("street.vert"),
            include_str!("street.frag"),
            true,
            true,
            HDR,
        );
        let blur = pipeline(
            d,
            "Bloom",
            quad,
            include_str!("blur.frag"),
            false,
            false,
            HDR,
        );
        let rise = pipeline(
            d,
            "Pixels",
            include_str!("rise.vert"),
            include_str!("rise.frag"),
            false,
            true,
            HDR,
        );
        let post = pipeline(
            d,
            "Credits",
            include_str!("present.vert"),
            include_str!("acronym.frag"),
            false,
            false,
            COLOR,
        );
        let capture = surface(d, 864, 616, COLOR, TextureUsages::COPY_DST, 1);
        let film = capture.create_view(&Default::default());
        let signs = atlas(d, q, asset!("signs.png"));
        let banners = atlas(d, q, asset!("banners.png"));
        let author = atlas(d, q, asset!("author.png"));
        let avatar = atlas(d, q, asset!("aruan.png"));
        let group = atlas(d, q, asset!("group.png"));
        let back = atlas(d, q, asset!("back.png"));
        let brand = atlas(d, q, asset!("brand.png"));
        let features = atlas(d, q, asset!("features.png"));
        let gametext = atlas(d, q, asset!("gametext.png"));
        let stitle = atlas(d, q, asset!("stitle.png"));

        let resources = Resources {
            sky,
            buildings,
            blur,
            rise,
            post,
            film,
            signs,
            banners,
            author,
            avatar,
            group,
            back,
            brand,
            features,
            gametext,
            stitle,
        };
        let (output, city, pixels, composite) = Self::passes(d, &resources, level, display);
        Self {
            output,
            panels,
            level,
            capture,
            resources,
            city,
            pixels,
            composite,
        }
    }

    pub fn resize(&mut self, d: &Device, level: usize, display: u32) {
        self.level = level;
        (self.output, self.city, self.pixels, self.composite) =
            Self::passes(d, &self.resources, level, display);
    }

    fn passes(
        d: &Device,
        assets: &Resources,
        level: usize,
        display: u32,
    ) -> (TextureView, Vec<Pass>, Vec<Pass>, Pass) {
        let Resources {
            sky,
            buildings,
            blur,
            rise,
            post,
            film,
            signs,
            banners,
            author,
            avatar,
            group,
            back,
            brand,
            features,
            gametext,
            stitle,
        } = assets;
        let width = display.min(WIDTHS[level]);
        let div = if level >= 2 { 2 } else { 4 };
        // Keep lettering and gameplay a tier sharper than the city.
        let final_width = display.min(WIDTHS[(level + 1).min(3)]);
        let height = width * 2 / 3;
        let target = |w, h, fmt| {
            surface(d, w, h, fmt, TextureUsages::RENDER_ATTACHMENT, 1)
                .create_view(&Default::default())
        };
        let frame = target(width, height, HDR);
        let mirror = target(width / div, height / div, HDR);
        let shards = target(width, height, HDR);
        let scratch = target(width / 4, height / 4, HDR);
        let bloom = target(width / 4, height / 4, HDR);
        let glow = target(width / 4, height / 4, HDR);
        let output = surface(
            d,
            final_width,
            final_width * 2 / 3,
            COLOR,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            1,
        )
        .create_view(&Default::default());
        let sampler = d.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            ..Default::default()
        });
        let make = |pipe: &RenderPipeline,
                    color: &TextureView,
                    depth: Option<TextureView>,
                    textures: &[&TextureView],
                    params: [f32; 4],
                    vertices,
                    instances| {
            let mut data = [0f32; 20];
            data[16..].copy_from_slice(&params);
            let uniforms = d.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("Flight"),
                contents: bytemuck::bytes_of(&data),
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            });
            let mut entries = vec![
                BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
                },
            ];
            for (i, tex) in textures.iter().enumerate() {
                entries.push(BindGroupEntry {
                    binding: 2 + i as u32,
                    resource: BindingResource::TextureView(tex),
                });
            }
            let group = d.create_bind_group(&BindGroupDescriptor {
                label: Some("About pass"),
                layout: &pipe.get_bind_group_layout(0),
                entries: &entries,
            });
            Pass {
                pipeline: pipe.clone(),
                group,
                uniforms,
                color: color.clone(),
                depth,
                load: vertices == 6,
                vertices,
                instances,
            }
        };
        let mut city = Vec::new();
        for (out, reflection, sign, w, h) in [
            (&mirror, signs, -1., width / div, height / div),
            (&frame, &mirror, 1., width, height),
        ] {
            if level == 0 && sign < 0. {
                continue;
            }
            let params = [sign, 0., 0., level as f32];
            city.push(make(sky, out, None, &[reflection], params, 3, 1));
            city.push(make(
                buildings,
                out,
                Some(target(w, h, DEPTH)),
                &[signs, banners],
                params,
                6,
                (PANELS.len() / 48) as u32,
            ));
        }
        let mut pixels = vec![make(
            rise,
            &shards,
            Some(target(width, height, DEPTH)),
            &[&frame],
            [0.; 4],
            36,
            162 * 108,
        )];
        for (passes, src, dst, k) in [
            (&mut city, &frame, &bloom, 4.),
            (&mut pixels, &shards, &glow, 5.),
        ] {
            passes.push(make(
                blur,
                &scratch,
                None,
                &[src],
                [0., k / 1620., 0., 1.],
                3,
                1,
            ));
            passes.push(make(
                blur,
                dst,
                None,
                &[&scratch],
                [0., 0., k / 1080., 0.],
                3,
                1,
            ));
        }
        let composite = make(
            post,
            &output,
            None,
            &[
                &frame, author, group, back, &bloom, brand, features, gametext, film, &shards,
                stitle, &glow, avatar,
            ],
            [0., 0., 0., level as f32],
            3,
            1,
        );

        (output, city, pixels, composite)
    }
    pub fn render(&self, d: &Device, q: &Queue, seconds: f32, video: Option<&[u8]>) {
        if let Some(rgba) = video {
            upload(q, &self.capture, 0, rgba);
        }
        let mut encoder = d.create_command_encoder(&Default::default());
        let tick = seconds * 60.;
        let key = |i: usize| -> [f32; 16] {
            let p = i.min(4079) * 64;
            bytemuck::pod_read_unaligned(&FLIGHT[p..p + 64])
        };
        let mut flight = key(tick as usize);
        let next = key(tick as usize + 1);
        for (v, to) in flight.iter_mut().zip(next) {
            *v += (to - *v) * tick.fract();
        }
        if seconds < 63.1 {
            // The mesh is sorted by the origin's Z coordinate. Cull whole
            // streets before vertex processing (also for the reflection).
            let panels = PANELS.as_chunks::<48>().0;
            let index = |z: f32| {
                panels.partition_point(|p| f32::from_le_bytes(p[8..12].try_into().unwrap()) < z)
                    as u32
            };
            let visible =
                index(flight[11] - 55.)..index(flight[11] + 235. + 120. * self.level as f32);
            for pass in &self.city {
                pass.draw(
                    &mut encoder,
                    q,
                    &flight,
                    Some((&self.panels, visible.clone())),
                );
            }
        }
        if (58.95..63.1).contains(&seconds) {
            for pass in &self.pixels {
                pass.draw(&mut encoder, q, &flight, None);
            }
        }
        self.composite.draw(&mut encoder, q, &flight, None);
        q.submit([encoder.finish()]);
    }
}

#[test]
#[ignore = "requires a graphics adapter"]
fn live_flight() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut desc = InstanceDescriptor::new_without_display_handle_from_env();
    if cfg!(windows) {
        desc.backends = Backends::DX12;
    }
    let instance = Instance::new(desc);
    let adapter = rt
        .block_on(instance.request_adapter(&RequestAdapterOptions::default()))
        .unwrap();
    eprintln!("About GPU: {}", adapter.get_info().name);
    let (d, q) = rt
        .block_on(adapter.request_device(&DeviceDescriptor::default()))
        .unwrap();
    let mut scene = Scene::new(&d, &q, 3, 1536);
    let mut movie = super::media::Movies::new();
    let mut clip = None;
    for _ in 0..200 {
        clip = movie.frame(30.951);
        if clip.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(clip.is_some());
    for (level, t) in [
        (3, 0.),
        (3, 6.),
        (3, 13.),
        (3, 19.),
        (3, 25.),
        (3, 32.5),
        (3, 60.3),
        (3, 61.85),
        (3, 63.88),
        (3, 65.7),
        (2, 13.),
        (1, 13.),
        (0, 13.),
    ] {
        if level != 3 {
            scene.resize(&d, level, 1536);
        }
        scene.render(&d, &q, t, clip.take().as_deref());
        let target = scene.output.texture();
        let stride = target.width() * 4;
        let size = (stride * target.height()) as u64;
        let buffer = d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = d.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        q.submit([enc.finish()]);
        buffer.map_async(MapMode::Read, .., |r| r.unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        let data = buffer.get_mapped_range(..).unwrap();
        assert!(
            data.chunks_exact(4).any(|p| p[0] > 80 && p[1] > 80),
            "dark frame at {t}"
        );
        if let Some(dir) = std::env::var_os("AES_ABOUT_FRAMES") {
            image::save_buffer(
                std::path::PathBuf::from(dir).join(format!("tier{level}-{t}.png")),
                &data,
                target.width(),
                target.height(),
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
    }

    // Drive the real view to its final fade with an in-memory audio
    // callback. No device, wall-clock delay or live library required.
    let format = TextureFormat::Bgra8UnormSrgb;
    let renderer = eframe::egui_wgpu::Renderer::new(&d, format, Default::default());
    let rs = eframe::egui_wgpu::RenderState {
        adapter: adapter.clone(),
        available_adapters: vec![adapter],
        instance,
        device: d,
        queue: q,
        target_format: format,
        renderer: std::sync::Arc::new(eframe::epaint::mutex::RwLock::new(renderer)),
    };
    let sound = super::Sound::default();
    let (sender, loading) = std::sync::mpsc::channel();
    let mut show = super::Show {
        rs,
        loading,
        loading_since: std::time::Instant::now(),
        ready: None,
        sound: Some((sound.clone(), 48000)),
        movies: None,
        quality: super::Quality {
            level: 0,
            frames: 0,
            elapsed: 0.,
            fast: 0,
        },
        width: 1536,
        previous: 0.,
        stalled: 0.,
        fallback: false,
        closing: false,
    };
    let ctx = eframe::egui::Context::default();
    let draw = |show: &mut super::Show| {
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let opacity = show.begin_frame(ui);
            show.draw(ui, ui.max_rect(), opacity);
        });
        output.textures_delta.clear();
        output.shapes
    };
    // A cold launch should fade the view without a temporary title.
    let pending = draw(&mut show);
    assert!(
        !pending
            .iter()
            .any(|s| matches!(s.shape, eframe::egui::Shape::Text(_)))
    );
    assert!(show.ready.is_none());
    sender.send(scene).unwrap();
    draw(&mut show);
    let mut pcm = vec![0.; 48000 * 2];
    for _ in 0..67 {
        assert!(sound.fill(&mut pcm, 2, 48000, 1.));
    }
    draw(&mut show);
    assert!(!show.closing);
    assert!(sound.fill(&mut pcm, 2, 48000, 1.));
    draw(&mut show);
    assert!(show.closing);
    drop(show);
    assert!(!sound.fill(&mut pcm, 2, 48000, 1.));
}
