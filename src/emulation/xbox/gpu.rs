//! Render front-buffer NV097 screen-space triangles into the packed Xbox frame.
//! The queue belongs to AES. No readback or host-side fence wait per frame.
use aruanbox::{Screen, Vertex};
use wgpu::util::DeviceExt;

const SOURCE: &str = r#"
struct Out {
    @builtin(position) pos: vec4f,
    @location(0) color: vec4f,
}
@vertex fn vertex(@location(0) xy: vec2f, @location(1) diffuse: u32) -> Out {
    return Out(vec4f(xy,0.,1.),unpack4x8unorm(diffuse).bgra);
}
@fragment fn fragment(incoming: Out) -> @location(0) vec4f {
    return incoming.color;
}
"#;

pub(super) struct Raster {
    pipeline: wgpu::RenderPipeline,
    target: wgpu::Texture,
    vertices: Vec<[u32; 3]>,
}
impl Raster {
    fn new(device: &wgpu::Device, screen: Screen) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("AruanBox diffuse"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let format = wgpu::TextureFormat::Bgra8Unorm;
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("AruanBox immediate"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0=>Float32x2,1=>Uint32],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("AruanBox display surface"),
            size: wgpu::Extent3d {
                width: screen.w,
                height: screen.h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Self {
            pipeline,
            target,
            vertices: Vec::new(),
        }
    }
    pub(super) fn frame(
        cache: &mut Option<Self>,
        gpu: &(wgpu::Device, wgpu::Queue),
        screen: Screen,
        data: &[u8],
        triangles: &[[Vertex; 3]],
    ) -> Option<wgpu::Buffer> {
        if screen.bpp != 4 {
            return None;
        }
        let (device, queue) = gpu;
        if triangles.is_empty() {
            return Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Xbox scanout"),
                    contents: data,
                    usage: wgpu::BufferUsages::STORAGE,
                }),
            );
        }
        if screen.pitch % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT != 0 {
            return None;
        }
        if cache
            .as_ref()
            .is_none_or(|r| r.target.width() != screen.w || r.target.height() != screen.h)
        {
            *cache = Some(Self::new(device, screen));
        }
        let renderer = cache.as_mut()?;
        let size = renderer.target.size();
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(screen.pitch),
            rows_per_image: Some(screen.h),
        };
        queue.write_texture(renderer.target.as_image_copy(), data, layout, size);
        let vertices = &mut renderer.vertices;
        vertices.clear();
        let sx = 2. / screen.w as f32;
        let sy = 2. / screen.h as f32;
        for v in triangles.iter().flatten() {
            vertices.push([
                (v.x * sx - 1.).to_bits(),
                (1. - v.y * sy).to_bits(),
                v.color,
            ]);
        }
        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Xbox vertices"),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Xbox packed output"),
            size: data.len() as u64,
            usage: wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let view = renderer.target.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Xbox display primitives"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&renderer.pipeline);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.draw(0..vertices.len() as u32, 0..1);
        }
        enc.copy_texture_to_buffer(
            renderer.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &out,
                layout,
            },
            size,
        );
        queue.submit([enc.finish()]);
        Some(out)
    }
}
