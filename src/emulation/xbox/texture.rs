//! Host rasterizer for linear and tiled NV2A targets. Guest RAM is shared with the
//! virtual CPU. Protected batches finish before guest access or a fence.
use aruanbox::{Rasterizer, Screen, Triangle};
use std::collections::HashMap;
use wgpu::{BlendFactor as Factor, util::DeviceExt};

pub(super) struct Engine {
    device: wgpu::Device,
    queue: wgpu::Queue,
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    pipelines: HashMap<usize, wgpu::RenderPipeline>,
    shadow: wgpu::RenderPipeline,
    shadow_buffers: Option<(wgpu::Texture, wgpu::Buffer)>,
    restore: wgpu::RenderPipeline,
    pack: wgpu::ComputePipeline,
    load_tiles: wgpu::RenderPipeline,
    store_tiles: wgpu::ComputePipeline,
    targets: HashMap<(u32, u32), (wgpu::Texture, wgpu::Texture, wgpu::Buffer, wgpu::Buffer)>,
    ranges: HashMap<(usize, usize), u32>,
    bytes: Vec<u8>,
    verts: Vec<[u32; 13]>,
    indices: Vec<u32>,
    groups: Vec<(usize, u32)>,
    batches: u64,
    draws: u64,
}
impl Engine {
    pub(super) fn new((device, queue): &(wgpu::Device, wgpu::Queue)) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Xbox texture"),
            source: wgpu::ShaderSource::Wgsl(include_str!("texture.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let depth = |compare, write| wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Xbox Z16 shadow"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("shadow_position"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0=>Float32x3],
                })],
            },
            fragment: None,
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth16Unorm,
                ..depth(wgpu::CompareFunction::LessEqual, true)
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let restore = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Xbox load depth"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("plane"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("restore"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            primitive: Default::default(),
            depth_stencil: Some(depth(wgpu::CompareFunction::Always, true)),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let pack = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Xbox pack guest D24S8"),
            layout: None,
            module: &module,
            entry_point: Some("pack_depth"),
            compilation_options: Default::default(),
            cache: None,
        });
        let load_tiles = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Xbox import tiled surface"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("plane"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("restore_tiles"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::TextureFormat::Bgra8Unorm.into())],
            }),
            primitive: Default::default(),
            depth_stencil: Some(depth(wgpu::CompareFunction::Always, true)),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let store_tiles = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Xbox export tiled surface"),
            layout: None,
            module: &module,
            entry_point: Some("store_tiles"),
            compilation_options: Default::default(),
            cache: None,
        });
        let mut engine = Self {
            device: device.clone(),
            queue: queue.clone(),
            shader: module,
            layout: pl,
            pipelines: HashMap::new(),
            shadow,
            shadow_buffers: None,
            restore,
            pack,
            load_tiles,
            store_tiles,
            targets: HashMap::new(),
            ranges: HashMap::new(),
            bytes: vec![],
            verts: vec![],
            indices: vec![],
            groups: vec![],
            batches: 0,
            draws: 0,
        };
        // Finish common pipeline compilation before the guest audio clock
        // starts. Other masks and blend/depth combinations are lazy.
        for key in [
            0, 1, 2, 4, 5, 6, 9, 10, 16, 17, 18, 24, 25, 26, 28, 29, 30, 32, 33, 34, 36, 37, 60,
            61, 62, 64, 65, 66,
        ] {
            engine.pipelines.insert(key, engine.pipeline(key));
        }
        engine
    }

    // Compile variants on demand. Depth-only and RGB-only draws are common,
    // but creating every combination of depth, blend and mask delays startup.
    fn pipeline(&self, id: usize) -> wgpu::RenderPipeline {
        use wgpu::CompareFunction::{Always, Equal, Less, LessEqual};
        let write_mask = match id / 36 {
            0 => wgpu::ColorWrites::ALL,
            1 => wgpu::ColorWrites::COLOR,
            2 => wgpu::ColorWrites::ALPHA,
            _ => wgpu::ColorWrites::empty(),
        };
        let depth = |compare, write| wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let z = [
            None,
            Some((LessEqual, true)),
            Some((LessEqual, false)),
            Some((Always, true)),
            Some((Equal, false)),
            Some((Equal, true)),
            Some((Less, true)),
            Some((Less, false)),
            Some((Always, false)),
        ][id % 36 / 4];
        let (src_factor, dst_factor) = [
            (Factor::One, Factor::Zero),
            (Factor::SrcAlpha, Factor::OneMinusSrcAlpha),
            (Factor::SrcAlpha, Factor::One),
            (Factor::One, Factor::One),
        ][id % 4];
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor,
                dst_factor,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::REPLACE,
        };
        let target = wgpu::ColorTargetState {
            format: wgpu::TextureFormat::Bgra8Unorm,
            write_mask,
            blend: Some(blend),
        };
        let vertex_buffer = wgpu::VertexBufferLayout {
            array_stride: 52,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Unorm8x4,3=>Uint32x4,4=>Uint32x2],
        };
        self.device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("NV2A single-stage"),
                layout: Some(&self.layout),
                vertex: wgpu::VertexState {
                    module: &self.shader,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[Some(vertex_buffer)],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &self.shader,
                    entry_point: Some("fragment"),
                    compilation_options: Default::default(),
                    targets: &[Some(target)],
                }),
                primitive: Default::default(),
                depth_stencil: z.map(|(cmp, write)| depth(cmp, write)),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
    }
    // Within a batch the virtual CPU is stopped. Accept only independent
    // inputs. A read of the active target needs the ordered CPU compositor.
    fn stage(
        &mut self,
        ram: &[u8],
        dest: &std::ops::Range<usize>,
        base: usize,
        len: usize,
    ) -> Option<u32> {
        if let Some(&v) = self.ranges.get(&(base, len)) {
            return Some(v);
        }
        let end = base.checked_add(len)?;
        if len == 0 || (base < dest.end && dest.start < end) || self.bytes.len() + len > 16 << 20 {
            return None;
        }
        let offset = self.bytes.len() / 4;
        self.bytes.extend_from_slice(ram.get(base..end)?);
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
        self.ranges.insert((base, len), offset as u32);
        Some(offset as u32)
    }
    fn batch(&mut self, s: Screen, tri: &[Triangle], ram: &mut [u8]) -> Option<()> {
        let size = wgpu::Extent3d {
            width: s.w,
            height: s.h,
            depth_or_array_layers: 1,
        };
        let count = (s.pitch * s.h) as usize;
        let dest = s.start as usize..s.start as usize + count;
        if count > 16 << 20 || dest.end > ram.len() || s.w * 4 != s.pitch || s.pitch % 256 != 0 {
            return None;
        }
        self.bytes.clear();
        let depth = tri.first()?.depth_address().map(|base| base..base + count);
        let tiled = tri.first()?.tiled_target();
        if tiled
            && (depth.is_none()
                || count > 4 << 20
                || !s.w.is_power_of_two()
                || !s.h.is_power_of_two())
        {
            return None;
        }
        // Preserve the full alias checks, but transfer only modified rows.
        // Tiled targets have no contiguous scanline representation.
        let mut top = 0;
        let mut bottom = s.h;
        if !tiled {
            top = (tri.iter().map(|t| t.rows().start).min()? as u32).saturating_sub(1);
            bottom = (tri.iter().map(|t| t.rows().end).max()? as u32 + 1).min(s.h);
        }
        if top >= bottom {
            return None;
        }
        // Align the last depth workgroup or let the full texture boundary
        // reject its excess threads before they can read past the Z payload.
        bottom = (top + (bottom - top).next_multiple_of(8)).min(s.h);
        let rows = (top * s.pitch) as usize..(bottom * s.pitch) as usize;
        let region = wgpu::Extent3d {
            height: bottom - top,
            ..size
        };
        if let Some(z) = &depth {
            if z.start < dest.end && dest.start < z.end {
                return None;
            }
            let dims = if tiled {
                s.w | (s.h << 16)
            } else {
                s.w | (top << 16)
            };
            self.bytes.extend_from_slice(&dims.to_le_bytes());
            self.bytes
                .extend_from_slice(ram.get(z.clone())?.get(rows.clone())?);
            if tiled {
                self.bytes.extend_from_slice(ram.get(dest.clone())?);
            }
        }
        self.ranges.clear();
        self.verts.clear();
        // Lighting programs carry four extra vectors per vertex. Adjacent
        // strips and indexed lists can reuse both those vectors and the
        // transformed vertex. A collision only costs a duplicate upload.
        let indexed = tri.len() >= 256 && tri.iter().all(|t| t.lighting.is_some());
        self.indices.clear();
        let mut recent = [None; 512];
        self.groups.clear();
        let sx = 2. / s.w as f32;
        let sy = 2. / s.h as f32;
        let mut previous = None;
        for t in tri {
            // Pipeline family and blend are independent, so depth write
            // changes do not break a render pass or force a guest readback.
            let family = match t.depth_mode() {
                None => 0,
                Some((3, true)) => 1,
                Some((3, false)) => 2,
                Some((7, true)) => 3,
                Some((2, false)) => 4,
                Some((2, true)) => 5,
                Some((1, true)) => 6,
                Some((1, false)) => 7,
                Some((7, false)) => 8,
                _ => return None,
            };
            let mut mode = 0;
            let mut tex = [0; 4];
            if let Some(light) = &t.lighting {
                mode = 1 << 17;
                let id = std::sync::Arc::as_ptr(light);
                if let Some((_, base)) = previous.filter(|(key, _)| *key == id) {
                    if self.bytes.len() + 192 > 16 << 20 {
                        return None;
                    }
                    tex[0] = base;
                } else {
                    // Capture all constants and immutable texture ranges before
                    // drawing. Cubemaps consist of six individually aligned faces.
                    let mut desc = [0u32; 32];
                    desc[0] = light.stages;
                    desc[30] = u32::from(light.compare) | (u32::from(light.filtered_shadow) << 8);
                    desc[1] = u32::from_le_bytes(light.ambient);
                    desc[2..10].copy_from_slice(&light.k);
                    desc[10..18].copy_from_slice(&light.l);
                    for (j, src) in light.textures.iter().enumerate() {
                        let cube = match light.stages {
                            4 => continue,
                            0x63 if j >= 2 => continue,
                            0x63 => true,
                            0x10c60 if j == 0 => continue,
                            0x10c60 | 0x10c61 => j == 1 || j == 2,
                            0x8421 => false,
                            _ => return None,
                        };
                        let src = (*src)?;
                        let unit = match src.fmt {
                            6 | 7 => 4,
                            0x13 | 0x19 if !cube => 1,
                            0x30 if !cube => 2,
                            _ => return None,
                        };
                        let pitch = if src.pitch == 0 {
                            src.width * unit
                        } else {
                            src.pitch
                        };
                        if pitch < src.width * unit
                            || pitch > 65535
                            || (cube && (src.pitch != 0 || src.width != src.height))
                        {
                            return None;
                        }
                        let len = if cube {
                            (pitch * src.height).next_multiple_of(128) * 6
                        } else {
                            pitch * src.height
                        };
                        if depth
                            .as_ref()
                            .is_some_and(|z| src.base < z.end && z.start < src.base + len)
                        {
                            return None;
                        }
                        let base = self.stage(ram, &dest, src.base, len)?;
                        let i = 18 + j * 3;
                        desc[i] = base;
                        desc[i + 1] = (src.width | (src.height << 16)) as u32;
                        desc[i + 2] = src.fmt
                            | (u32::from(src.filtered) << 10)
                            | (src.pitch as u32) << 16
                            | (u32::from(cube || src.clamp[0] || src.border[0]) << 8)
                            | (u32::from(cube || src.clamp[1] || src.border[1]) << 9)
                            | (u32::from(src.border[0]) << 11)
                            | (u32::from(src.border[1]) << 12);
                    }
                    if self.bytes.len() + 320 > 16 << 20 {
                        return None;
                    }
                    tex[0] = (self.bytes.len() / 4) as u32;
                    previous = Some((id, tex[0]));
                    self.bytes.extend_from_slice(bytemuck::cast_slice(&desc));
                }
            } else if !matches!(t.rgb, 0x04200000 | 0xc4200000) {
                let src = t.texture?;
                let bytes = match src.fmt {
                    11 => 1,
                    2..=5 | 0x24 | 0x25 => 2,
                    _ => 4,
                };
                let row = if src.pitch == 0 {
                    src.width * bytes
                } else {
                    src.pitch
                };
                if row < src.width * bytes
                    || src.pitch % 4 != 0
                    || (matches!(src.fmt, 0x24 | 0x25) && src.pitch == 0)
                {
                    return None;
                }
                if depth.as_ref().is_some_and(|z| {
                    (src.base < z.end && z.start < src.base + src.byte_len())
                        || (src.fmt == 11 && src.palette < z.end && z.start < src.palette + 1024)
                }) {
                    return None;
                }
                tex[0] = self.stage(ram, &dest, src.base, src.byte_len())?;
                if src.fmt == 11 {
                    tex[1] = self.stage(ram, &dest, src.palette, 1024)?;
                }
                tex[2] = (src.width | (src.height << 16)) as u32;
                tex[3] = (src.pitch / 4) as u32;
                mode = src.fmt
                    | (u32::from(src.clamp[0]) << 8)
                    | (u32::from(src.clamp[1]) << 9)
                    | (u32::from(t.rgb == 0x08040000) << 10);
            }
            if let Some(src) = t.texture {
                if src.filtered {
                    mode |= 1 << 18;
                }
                if src.border[0] {
                    mode |= 2048 | 256;
                }
                if src.border[1] {
                    mode |= 4096 | 512;
                }
            }
            let blend = match t.blend {
                [1, 0] => 0,
                [0x302, 0x303] => 1,
                [0x302, 1] => 2,
                [1, 1] => 3,
                _ => return None,
            };
            let mask = match t.color_mask() {
                0x1010101 => 0,
                0x10101 => 1,
                0x1000000 => 2,
                0 => 3,
                _ => return None,
            };
            let blend = mask * 36 + family * 4 + blend;
            if !self.pipelines.contains_key(&blend) {
                self.pipelines.insert(blend, self.pipeline(blend));
            }
            if t.rgb == 0x01200000 {
                mode |= 1 << 13;
            }
            if matches!(t.rgb, 0x01080000 | 0x08010000) {
                mode |= 1 << 14;
            }
            if t.alpha == 0x11200000 || (t.alpha == 0x14200000 && t.rgb != 0x04200000) {
                mode |= 1 << 15;
            }
            if matches!(t.alpha, 0x11180000 | 0x18110000) {
                mode |= 1 << 16;
            }
            if self.groups.last().is_none_or(|g| g.0 != blend) {
                self.groups.push((blend, 0));
            }
            let test = t.test as u32 | ((t.reference as u32) << 8);
            for p in &t.points {
                if indexed {
                    let key = p.xy[0].to_bits() ^ p.xy[1].to_bits().rotate_left(13);
                    let slot = (key.wrapping_mul(0x9e3779b9) >> 23) as usize;
                    // tex[0] identifies the immutable lighting descriptor.
                    // Even coincident positions may differ at seams.
                    if let Some((point, base, flags, alpha, idx)) = recent[slot]
                        && base == tex[0]
                        && flags == mode
                        && alpha == test
                        && point == p
                    {
                        self.indices.push(idx);
                        continue;
                    }
                    let idx = self.verts.len() as u32;
                    recent[slot] = Some((p, tex[0], mode, test, idx));
                    self.indices.push(idx);
                }
                if t.lighting.is_some() {
                    tex[1] = (self.bytes.len() / 4) as u32;
                    self.bytes.extend_from_slice(bytemuck::cast_slice(&p.uv));
                }
                let c = if mode & 0x1e000 != 0 && t.alpha != 0x14200000 {
                    let [b, g, r, a] = t.constant.to_le_bytes();
                    u32::from_le_bytes([r, g, b, a])
                } else {
                    u32::from_le_bytes(p.color.map(|f| (f * 255.).round() as u8))
                };
                let [x, y] = p.xy;
                let [u, v, ..] = p.uv[0];
                self.verts.push([
                    (x * sx - 1.).to_bits(),
                    (1. - y * sy).to_bits(),
                    if depth.is_some() {
                        (p.z / 16777215.).clamp(0., 1.).to_bits()
                    } else {
                        0
                    },
                    (u * p.rhw).to_bits(),
                    (v * p.rhw).to_bits(),
                    p.rhw.to_bits(),
                    c,
                    tex[0],
                    tex[1],
                    tex[2],
                    tex[3],
                    mode,
                    test,
                ]);
            }
            self.groups.last_mut()?.1 = if indexed {
                self.indices.len()
            } else {
                self.verts.len()
            } as u32;
        }
        if self.bytes.is_empty() {
            self.bytes.resize(4, 0);
        }
        let d = &self.device;
        let q = &self.queue;
        let key = (s.w, s.h);
        if !self.targets.contains_key(&key) {
            // Alternating offscreen and display sizes are normal. Bound the
            // combined color, depth, packed and readback allocations.
            let used: u64 = self
                .targets
                .keys()
                .map(|&(w, h)| u64::from(w) * u64::from(h) * 24)
                .sum();
            if self.targets.len() >= 6 || used + count as u64 * 6 > 128 << 20 {
                self.targets.clear();
            }
            let t = d.create_texture(&wgpu::TextureDescriptor {
                label: Some("Xbox color"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let b = d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Xbox RAM coherence"),
                size: 2 * count as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let z = d.create_texture(&wgpu::TextureDescriptor {
                label: Some("Xbox depth"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let packed = d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Xbox packed depth"),
                size: 2 * count as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            self.targets.insert(key, (t, z, b, packed));
        }
        let (target, z, read, packed) = self.targets.get(&key)?;
        let write_depth = tri.iter().any(|t| t.depth_mode().is_some_and(|(_, w)| w));
        let count = rows.len();
        let data = &mut ram[dest][rows.clone()];
        let mut color_region = target.as_image_copy();
        color_region.origin.y = top;
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(s.pitch),
            rows_per_image: Some(s.h),
        };
        if !tiled {
            q.write_texture(color_region.clone(), data, layout, region);
        }
        let texture = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Xbox texels"),
            contents: &self.bytes,
            usage: wgpu::BufferUsages::STORAGE,
        });
        let vertices = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Xbox triangles"),
            contents: bytemuck::cast_slice(&self.verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = indexed.then(|| {
            d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Xbox lit indices"),
                contents: bytemuck::cast_slice(&self.indices),
                usage: wgpu::BufferUsages::INDEX,
            })
        });
        let bind = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipelines[&self.groups.first()?.0].get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: texture.as_entire_binding(),
            }],
        });
        let view = target.create_view(&Default::default());
        let mut enc = d.create_command_encoder(&Default::default());
        let depth_view = z.create_view(&Default::default());
        let attachment = |load| wgpu::RenderPassDepthStencilAttachment {
            view: &depth_view,
            depth_ops: Some(wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        };
        if depth.is_some() {
            let tiles = [Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Xbox restore D24"),
                color_attachments: if tiled { &tiles } else { &[] },
                depth_stencil_attachment: Some(attachment(wgpu::LoadOp::Clear(1.))),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(if tiled {
                &self.load_tiles
            } else {
                &self.restore
            });
            pass.set_scissor_rect(0, top, s.w, region.height);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("NV2A render"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: depth.as_ref().map(|_| attachment(wgpu::LoadOp::Load)),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_scissor_rect(0, top, s.w, region.height);
            pass.set_bind_group(0, &bind, &[]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            if let Some(i) = &indices {
                pass.set_index_buffer(i.slice(..), wgpu::IndexFormat::Uint32);
            }
            let mut start = 0;
            for &(id, end) in &self.groups {
                pass.set_pipeline(&self.pipelines[&id]);
                if indexed {
                    pass.draw_indexed(start..end, 0, 0..1);
                } else {
                    pass.draw(start..end, 0..1);
                }
                start = end;
            }
        }
        if tiled {
            let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Xbox tiled color and depth"),
                layout: &self.store_tiles.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: texture.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&depth_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: packed.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.store_tiles);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(s.w.div_ceil(16), region.height.div_ceil(8), 1);
            drop(pass);
            enc.copy_buffer_to_buffer(packed, 0, read, 0, 2 * count as u64);
        } else {
            enc.copy_texture_to_buffer(
                color_region,
                wgpu::TexelCopyBufferInfo {
                    buffer: read,
                    layout,
                },
                region,
            );
            if write_depth {
                // Keep the guest-visible bytes coherent at each DMA boundary.
                // Convert on the device and preserve the original stencil byte.
                let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Xbox depth export"),
                    layout: &self.pack.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: texture.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&depth_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: packed.as_entire_binding(),
                        },
                    ],
                });
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pack);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(s.w.div_ceil(16), region.height.div_ceil(8), 1);
                drop(pass);
                enc.copy_buffer_to_buffer(packed, 0, read, count as u64, count as u64);
            }
        }
        let submit = q.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        d.poll(wgpu::PollType::Wait {
            submission_index: Some(submit),
            timeout: Some(std::time::Duration::from_secs(2)),
        })
        .ok()?;
        rx.recv_timeout(std::time::Duration::from_secs(1))
            .ok()?
            .ok()?;
        let bytes = read.slice(..).get_mapped_range().ok()?;
        data.copy_from_slice(&bytes[..count]);
        if let Some(range) = depth.filter(|_| write_depth) {
            ram[range][rows].copy_from_slice(&bytes[count..2 * count]);
        }
        drop(bytes);
        read.unmap();
        self.batches += 1;
        self.draws += tri.len() as u64;
        Some(())
    }
}
impl Rasterizer for Engine {
    fn depth16(&mut self, s: Screen, tri: &[[[f32; 3]; 3]], ram: &mut [u8]) -> bool {
        let d = &self.device;
        let size = wgpu::Extent3d {
            width: s.w,
            height: s.h,
            depth_or_array_layers: 1,
        };
        let count = (s.pitch * s.h) as usize;
        let Some(data) = ram.get_mut(s.start as usize..s.start as usize + count) else {
            return false;
        };
        if self
            .shadow_buffers
            .as_ref()
            .is_none_or(|(t, _)| t.size() != size)
        {
            let t = d.create_texture(&wgpu::TextureDescriptor {
                label: Some("Xbox Z16"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth16Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let b = d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Xbox shadow readback"),
                size: count as u64,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.shadow_buffers = Some((t, b));
        }
        let (target, read) = self.shadow_buffers.as_ref().unwrap();
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(s.pitch),
            rows_per_image: Some(s.h),
        };
        let mut copy = target.as_image_copy();
        copy.aspect = wgpu::TextureAspect::DepthOnly;
        let sx = 2. / s.w as f32;
        let sy = 2. / s.h as f32;
        self.bytes.clear();
        for &[x, y, z] in tri.iter().flatten() {
            self.bytes.extend_from_slice(bytemuck::bytes_of(&[
                x * sx - 1.,
                1. - y * sy,
                z / 65535.,
            ]));
        }
        let vertices = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Xbox shadow positions"),
            contents: &self.bytes,
            usage: wgpu::BufferUsages::VERTEX,
        });
        let mut enc = d.create_command_encoder(&Default::default());
        let load = if data.iter().all(|&b| b == 255) {
            wgpu::LoadOp::Clear(1.)
        } else {
            self.queue.write_texture(copy.clone(), data, layout, size);
            wgpu::LoadOp::Load
        };
        let view = target.create_view(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Xbox depth-only"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &view,
                    depth_ops: Some(wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.shadow);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.draw(0..(tri.len() * 3) as u32, 0..1);
        }
        enc.copy_texture_to_buffer(
            copy,
            wgpu::TexelCopyBufferInfo {
                buffer: read,
                layout,
            },
            size,
        );
        let token = self.queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        if d.poll(wgpu::PollType::Wait {
            submission_index: Some(token),
            timeout: Some(std::time::Duration::from_secs(2)),
        })
        .is_err()
            || !matches!(rx.try_recv(), Ok(Ok(())))
        {
            self.shadow_buffers = None;
            return false;
        }
        let Ok(bytes) = read.slice(..).get_mapped_range() else {
            read.unmap();
            return false;
        };
        data.copy_from_slice(&bytes);
        drop(bytes);
        read.unmap();
        true
    }
    fn render(&mut self, target: Screen, triangles: &[Triangle], ram: &mut [u8]) -> bool {
        self.batch(target, triangles, ram).is_some()
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        eprintln!(
            "AruanBox GPU batches {} triangles {}",
            self.batches, self.draws
        );
    }
}
