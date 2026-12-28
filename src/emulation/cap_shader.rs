//! Capture post-processing shaders — Lacrima's `Shaders/glsl`
//! collection (the Rendering tab's "Shader file" ComboBox) applied to
//! the WGC capture entirely on the GPU.
//!
//! Each `.glsl` is a single-pass fragment shader with a fixed uniform
//! interface (`Texture`, `TextureSize`, `InputSize`, `OutputSize`,
//! `FrameCount`, `FrameDirection`, `uBrightness`, `uSaturation`,
//! `uColorTint`). The VERTEX half is dropped (the host draws a
//! fullscreen triangle + scissor); the FRAGMENT half is wrapped in a
//! prelude providing those uniforms, translated to WGSL with naga and
//! cached per name. The captured RGBA frame is uploaded straight to a
//! wgpu texture — when a shader is active the egui texture upload +
//! `painter.image` path is bypassed and a `PaintCallback` draws the
//! dest rect through the selected pipeline instead.
//!
//! Brightness/saturation/tint stay applied by the WGC swizzle, so the
//! shader is fed identity values for them — applying them twice would
//! square the effect.

use eframe::egui::Rect;
use eframe::egui_wgpu::{self, wgpu};
use eframe::epaint::PaintCallbackInfo;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
#[cfg(windows)]
use windows::Win32::Foundation::HANDLE;
#[cfg(windows)]
use windows::Win32::Graphics::Direct3D12::{ID3D12Fence, ID3D12Resource};

// The cross-API wait fence is a real COM object only on Windows — the
// zero-copy ring never exists elsewhere, so the field types just need
// somewhere to typecheck against.
#[cfg(not(windows))]
#[allow(non_camel_case_types)]
type ID3D12Fence = ();

/// The shipped collection — `(name, source)`; the name is the file
/// stem shown in the panel ComboBox ("None" is implicit, not a file).
const EMBEDDED: &[(&str, &str)] = &[
    ("Anime_HD", include_str!("../../shaders/capture/Anime_HD.glsl")),
    ("Anime_Soft", include_str!("../../shaders/capture/Anime_Soft.glsl")),
    ("Arcade_Clarity", include_str!("../../shaders/capture/Arcade_Clarity.glsl")),
    ("CRT_Phosphor", include_str!("../../shaders/capture/CRT_Phosphor.glsl")),
    ("CRT_TV", include_str!("../../shaders/capture/CRT_TV.glsl")),
    ("Cartoon", include_str!("../../shaders/capture/Cartoon.glsl")),
    ("Cell_Shade", include_str!("../../shaders/capture/Cell_Shade.glsl")),
    ("Demon_Vision", include_str!("../../shaders/capture/Demon_Vision.glsl")),
    ("Drunk_Vision", include_str!("../../shaders/capture/Drunk_Vision.glsl")),
    ("Eagle_2x", include_str!("../../shaders/capture/Eagle_2x.glsl")),
    ("GBA_Screen", include_str!("../../shaders/capture/GBA_Screen.glsl")),
    ("HDR_Pop", include_str!("../../shaders/capture/HDR_Pop.glsl")),
    ("HQ2x_Pixel", include_str!("../../shaders/capture/HQ2x_Pixel.glsl")),
    ("Lacrima_Glitch", include_str!("../../shaders/capture/Lacrima_Glitch.glsl")),
    ("LCD_Handheld", include_str!("../../shaders/capture/LCD_Handheld.glsl")),
    ("Neon_Cabinet", include_str!("../../shaders/capture/Neon_Cabinet.glsl")),
    ("NTSC_Composite", include_str!("../../shaders/capture/NTSC_Composite.glsl")),
    ("Night_Vision", include_str!("../../shaders/capture/Night_Vision.glsl")),
    ("PVM_Monitor", include_str!("../../shaders/capture/PVM_Monitor.glsl")),
    ("Phosphor", include_str!("../../shaders/capture/Phosphor.glsl")),
    ("Pixel_Retro", include_str!("../../shaders/capture/Pixel_Retro.glsl")),
    ("Psychedelic_Vision", include_str!("../../shaders/capture/Psychedelic_Vision.glsl")),
    ("Retro_Enhance", include_str!("../../shaders/capture/Retro_Enhance.glsl")),
    ("Retro_RPG_Menu", include_str!("../../shaders/capture/Retro_RPG_Menu.glsl")),
    ("Retro_Warm", include_str!("../../shaders/capture/Retro_Warm.glsl")),
    ("Scale2x_Enhance", include_str!("../../shaders/capture/Scale2x_Enhance.glsl")),
    ("Scanline_Arcade", include_str!("../../shaders/capture/Scanline_Arcade.glsl")),
    ("Sharp_Clean", include_str!("../../shaders/capture/Sharp_Clean.glsl")),
    ("VHS_Tape", include_str!("../../shaders/capture/VHS_Tape.glsl")),
];

/// std140 mirror of the `Globals` block — the shader uniforms plus the
/// host fields the vertex stage needs (`uDest` rect + `uViewport` in
/// physical px, `uUvOff`/`uUvScale` crop region, `uFade` layer alpha).
/// NB std140 alignment: vec4 members must sit at 16-byte offsets, so
/// `anr_origin` pushes `tint` from 40 to 48 — without it every field from
/// tint on reads 8 bytes early in the shader (uFade=0 -> black).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    texture_size: [f32; 2],
    input_size: [f32; 2],
    output_size: [f32; 2],
    frame_count: f32,
    frame_direction: f32,
    brightness: f32,
    saturation: f32,
    anr_origin: [f32; 2],
    tint: [f32; 4],
    dest: [f32; 4],
    viewport: [f32; 2],
    uv_off: [f32; 2],
    uv_scale: [f32; 2],
    fade: f32,
    anr_strength: f32,
}

/// GLSL wrapper the FRAGMENT body is injected into. Same naga
/// constraint as the shadertoys: no `sampler2D` global type, so
/// `Texture` in the body is rewritten to `sampler2D(_tex, _sam)`.
const GLSL_PRELUDE: &str = r#"
#version 450
layout(std140, set = 0, binding = 0) uniform Globals {
    vec2 TextureSize;
    vec2 InputSize;
    vec2 OutputSize;
    float FrameCount;
    float FrameDirection;
    float uBrightness;
    float uSaturation;
    vec4 uColorTint;
    vec4 uDest;
    vec2 uViewport;
    vec2 uUvOff;
    vec2 uUvScale;
    float uFade;
    float _pad;
};
layout(set = 0, binding = 1) uniform texture2D _cap_tex;
layout(set = 0, binding = 2) uniform sampler _cap_sam;

"#;

/// Host `main()`: runs the shader's body, applies brightness/
/// saturation/tint, then folds the layer fade into the output alpha
/// (the pipeline alpha-blends the result). On the CPU capture path
/// the adjust values are identity (the swizzle already applied
/// them), so this is a no-op there — on the zero-copy GPU path it is
/// where the live adjustments actually happen.
const GLSL_MAIN: &str = r#"
void main() {
    shaderMain();
    float _l = dot(fragColor.rgb, vec3(0.299, 0.587, 0.114));
    fragColor.rgb = clamp(mix(vec3(_l), fragColor.rgb, uSaturation) * uBrightness * uColorTint.rgb, 0.0, 1.0);
    fragColor.a *= uFade;
}
"#;

/// Passthrough fragment — the no-shader draw for the zero-copy GPU
/// path: sample + the same brightness/saturation/tint/fade math the
/// GLSL host main applies, so every pipeline honors the adjustments.
macro_rules! display_fragment {
    ($sample:literal) => {
        concat!(r#"
struct Globals {
    texture_size: vec2f,
    input_size: vec2f,
    output_size: vec2f,
    frame_count: f32,
    frame_direction: f32,
    brightness: f32,
    saturation: f32,
    anr_origin: vec2f,
    tint: vec4f,
    dest: vec4f,
    viewport: vec2f,
    uv_off: vec2f,
    uv_scale: vec2f,
    fade: f32,
    anr_strength: f32,
};
@group(0) @binding(0) var<uniform> G: Globals;
@group(0) @binding(1) var _cap_tex: texture_2d<f32>;
@group(0) @binding(2) var _cap_sam: sampler;
struct VOut {
    @builtin(position) pos: vec4f,
    @location(0) vTex: vec2f,
};
@fragment
fn main(in: VOut) -> @location(0) vec4f {
"#, $sample, r#"
    let luma = dot(c.rgb, vec3f(0.299, 0.587, 0.114));
    let rgb = clamp(
        (vec3f(luma) + (c.rgb - vec3f(luma)) * G.saturation) * G.brightness * G.tint.rgb,
        vec3f(0.0), vec3f(1.0));
    return vec4f(rgb, c.a * G.fade);
}
"#)
    };
}
const PASSTHROUGH_FS: &str = display_fragment!("let c = textureSample(_cap_tex, _cap_sam, in.vTex);");

// A second draw over just the menu. The main capture callback already owns
// the fence, frame binding and uniform upload. Derive local coordinates from
// this smaller viewport and sample the underlying frame in screen space.
const MENU_GLASS: &str = "@quick-menu-glass";
const MENU_GLASS_FS: &str = display_fragment!(r#"
    let panel_uv = (in.vTex - G.uv_off) / G.uv_scale;
    let size = 1.0 / max(fwidth(panel_uv), vec2f(0.000001));
    let radius = size.x * 0.047;
    let q = abs(panel_uv - vec2f(0.5)) * size - size * 0.5 + vec2f(radius);
    let pixel = (in.pos.xy - G.dest.xy) / G.dest.zw;
    if (length(max(q, vec2f(0.0))) > radius || any(pixel < vec2f(0.0)) || any(pixel > vec2f(1.0))) {
        discard;
    }
    let center = G.uv_off + pixel * G.uv_scale;
    let spread = size.x * 0.075 * G.uv_scale / G.dest.zw;
    var dir = vec2f(1.0, 0.0);
    var sum = vec3f(0.0);
    var weight = 0.0;
    for (var i = 0; i < 32; i++) {
        let t = (f32(i) + 0.5) / 32.0;
        let w = 1.0 - t;
        sum += w * textureSampleLevel(_cap_tex, _cap_sam, center + spread * dir * sqrt(t), 0.0).rgb;
        weight += w;
        dir = vec2f(-0.73737 * dir.x - 0.67549 * dir.y, 0.67549 * dir.x - 0.73737 * dir.y);
    }
    let c = vec4f(sum / weight, 1.0);
"#);

/// The network shares the capture sampler, crop transform and color controls.
pub(super) const ANR: &str = "@anr";
pub(super) const PSX_ANR: &str = "@anr-psx";
pub(super) const CONTOURS: &str = "Contours (xBRZ-style)";
pub(super) const CURVES: &str = "Curves (ScaleFX-style)";
macro_rules! art_fragment {
    ($mode:literal) => {
        concat!(include_str!("anr_pixel.wgsl"), display_fragment!($mode))
    };
}
const CONTOUR_FS: &str = art_fragment!(r#"
    let radius = min(G.uv_scale * 0.5, 0.5 / G.input_size);
    let c = vec4f(art_contour(_cap_tex,_cap_sam,in.vTex,G.uv_off+radius,
        G.uv_off+G.uv_scale-radius,G.input_size,G.input_size*G.uv_scale/G.output_size,false),1.);
"#);
const CURVE_FS: &str = art_fragment!(r#"
    let radius = min(G.uv_scale * 0.5, 0.5 / G.input_size);
    let c = vec4f(art_contour(_cap_tex,_cap_sam,in.vTex,G.uv_off+radius,
        G.uv_off+G.uv_scale-radius,G.input_size,G.input_size*G.uv_scale/G.output_size,true),1.);
"#);
const PSX_ANR_FS: &str = concat!(include_str!("anr.wgsl"), include_str!("anr_pixel.wgsl"), include_str!("anr_psx.wgsl"),
    display_fragment!(r#"
    let dims = vec2f(textureDimensions(_cap_tex));
    let radius = min(G.uv_scale * 0.5, 0.5 / dims);
    let c = anr_psx(_cap_tex, _cap_sam, in.vTex, dims * G.uv_scale / G.output_size,
        G.uv_off + radius, G.uv_off + G.uv_scale - radius, G.input_size,
        G.anr_strength, u32(G.anr_origin.x), u32(G.anr_origin.y));
"#));
const GENERATE: &str = "@anr-generate";
const GENERATE_FS: &str = concat!(include_str!("anr.wgsl"), include_str!("anr_temporal.wgsl"),
    include_str!("anr_generate.wgsl"),
    "@group(1) @binding(1) var history_tex: texture_2d<f32>;\n",
    display_fragment!(r#"
    let dims = vec2f(textureDimensions(_cap_tex));
    let radius = min(G.uv_scale * 0.5, 0.5 / dims);
    let c = anr_generate(_cap_tex, history_tex, _cap_sam, in.vTex, dims * G.uv_scale / G.output_size,
        G.uv_off + radius, G.uv_off + G.uv_scale - radius, G.anr_strength, G.anr_origin.x);
"#));
const TEMPORAL: &str = "@anr-temporal";
const TEMPORAL_FS: &str = concat!(include_str!("anr.wgsl"), include_str!("anr_temporal.wgsl"),
    "@group(1) @binding(1) var history_tex: texture_2d<f32>;\n",
    display_fragment!(r#"
    let dims = vec2f(textureDimensions(_cap_tex));
    let radius = min(G.uv_scale * 0.5, 0.5 / dims);
    let c = anr_temporal(_cap_tex, history_tex, _cap_sam, in.vTex, dims * G.uv_scale / G.output_size,
        G.uv_off + radius, G.uv_off + G.uv_scale - radius, G.anr_strength, G.anr_origin.x);
"#));
const ANR_FS: &str = concat!(include_str!("anr.wgsl"), display_fragment!(r#"
    let dims = vec2f(textureDimensions(_cap_tex));
    let radius = min(G.uv_scale * 0.5, 0.5 / dims);
    let c = anr_rgb(_cap_tex, _cap_sam, in.vTex, dims * G.uv_scale / G.output_size,
        G.uv_off + radius, G.uv_off + G.uv_scale - radius, G.anr_strength, G.anr_origin.x);
"#));

/// Fullscreen-triangle vertex stage (WGSL — written directly since it
/// only needs `uDest`/`uViewport`/`uUvOff`/`uUvScale`). `vTex` maps
/// pixel position -> 0..1 over the dest rect -> the crop region, so
/// the fragment shader sees its usual 0..1 coordinate space and the
/// scissor rect does the actual clipping.
const VS_WGSL: &str = r#"
struct Globals {
    texture_size: vec2f,
    input_size: vec2f,
    output_size: vec2f,
    frame_count: f32,
    frame_direction: f32,
    brightness: f32,
    saturation: f32,
    tint: vec4f,
    dest: vec4f,
    viewport: vec2f,
    uv_off: vec2f,
    uv_scale: vec2f,
    fade: f32,
    anr_strength: f32,
};
@group(0) @binding(0) var<uniform> G: Globals;

struct VOut {
    @builtin(position) pos: vec4f,
    @location(0) vTex: vec2f,
};

// egui-wgpu sets the render-pass viewport to the callback's rect
// before paint(), so NDC -1..1 lands exactly on the capture rect —
// vTex is just the triangle's own coverage, remapped through the
// stretch/pillar crop region.
@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VOut {
    var positions = array<vec2f, 3>(
        vec2f(-1.0, -1.0),
        vec2f(3.0, -1.0),
        vec2f(-1.0, 3.0)
    );
    let ndc = positions[idx];
    var out: VOut;
    out.pos = vec4f(ndc, 0.0, 1.0);
    out.vTex = G.uv_off
        + vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * G.uv_scale;
    return out;
}
"#;

/// `uniform` declarations the wrapper provides — stripped from the
/// body (Lacrima's ProcessShaderCode-style forbidden list).
const STRIPPED_UNIFORMS: &[&str] = &[
    "Texture",
    "TextureSize",
    "InputSize",
    "OutputSize",
    "FrameCount",
    "FrameDirection",
    "uBrightness",
    "uSaturation",
    "uColorTint",
    "MVPMatrix",
];

// Private pipeline key, independent of user shaders on disk.
pub(super) const SAT_SMOOTH: &str = "saturn/smooth";
const SAT_SMOOTH_FS: &str = include_str!("../../shaders/capture/Saturn_Smooth.glsl");
pub(super) const DC_SMOOTH: &str = "dc/smooth";
const DC_SMOOTH_FS: &str = include_str!("../../shaders/capture/DC_Smooth.glsl");

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum AnrSupport {
    #[default]
    Unavailable,
    Checking,
    CheckingTemporal,
    SpatialOnly,
    Temporal,
}

impl AnrSupport {
    fn from_probes(spatial: Option<bool>, temporal: Option<bool>) -> Self {
        match (spatial, temporal) {
            (None, _) => Self::Checking,
            (Some(false), _) => Self::Unavailable,
            (Some(true), None) => Self::CheckingTemporal,
            (Some(true), Some(false)) => Self::SpatialOnly,
            (Some(true), Some(true)) => Self::Temporal,
        }
    }

    pub(super) fn spatial(self) -> bool {
        matches!(self, Self::CheckingTemporal | Self::SpatialOnly | Self::Temporal)
    }

    pub(super) fn temporal(self) -> bool {
        self == Self::Temporal
    }
}

fn anr_layout_fits(limits: &wgpu::Limits, groups: u32) -> bool {
    // Each capture layout includes one fragment texture, sampler and uniform.
    limits.max_bind_groups >= groups
        && limits.max_sampled_textures_per_shader_stage >= groups
        && limits.max_samplers_per_shader_stage >= groups
        && limits.max_uniform_buffers_per_shader_stage >= groups
        && limits.max_bindings_per_bind_group >= 3
        && limits.max_uniform_buffer_binding_size as usize >= std::mem::size_of::<Uniforms>()
}

/// Present the midpoint on arrival, then the actual picture on the
/// intervening refresh. Never alternate synthetic and real *arrivals*
/// when the display has no spare refresh. Use distinct pictures for the
/// clock so a repeated GameCube field can carry the real frame.
#[derive(Default)]
struct GenerationClock {
    last_picture: Option<std::time::Instant>,
    spare_refresh: bool,
    midpoint_until: Option<std::time::Instant>,
}

impl GenerationClock {
    fn midpoint(&mut self, now: std::time::Instant, fresh: bool) -> bool {
        if fresh {
            let period = self.last_picture.replace(now).map(|t| now.saturating_duration_since(t));
            let spare = std::mem::take(&mut self.spare_refresh);
            let finished = self.midpoint_until.take().is_none();
            if let Some(dt) = period && spare && finished
                && (0.008..=0.100).contains(&dt.as_secs_f64())
            {
                // Bias slightly early so a 120 Hz display still shows
                // the real frame despite jitter around the 8.3 ms mark.
                // Slow scenes can be steady below 20 fps. Keep them eligible,
                // but cap additional input delay and reject long gaps.
                self.midpoint_until = Some(now + dt.mul_f32(0.43).min(std::time::Duration::from_millis(32)));
            }
        } else {
            self.spare_refresh = true;
        }
        if self.midpoint_until.is_some_and(|end| now >= end) {
            self.midpoint_until = None;
        }
        self.midpoint_until.is_some()
    }
}

// Count distinct draws at the render pass, not UI polls, repeated
// repaints or producer ticks. The compositor may still drop a submission.
#[derive(Default)]
struct DrawCounts {
    last: std::sync::atomic::AtomicU64,
    real: std::sync::atomic::AtomicU32,
    generated: std::sync::atomic::AtomicU32,
}

impl DrawCounts {
    fn record(&self, id: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.last.swap(id, Relaxed) != id {
            let count = if id & 1 == 1 { &self.generated } else { &self.real };
            count.fetch_add(1, Relaxed);
        }
    }
}

#[derive(Default)]
struct OutputMeter {
    counts: Arc<DrawCounts>,
    picture: u64,
    since: Option<std::time::Instant>,
    rate: Option<(f32, f32)>,
}

impl OutputMeter {
    fn sample(&mut self, now: std::time::Instant, fresh: bool) {
        use std::sync::atomic::Ordering::Relaxed;
        if fresh { self.picture = self.picture.wrapping_add(1); }
        let dt = now.duration_since(*self.since.get_or_insert(now)).as_secs_f32();
        if dt >= 1.0 {
            self.since = Some(now);
            let real = self.counts.real.swap(0, Relaxed);
            let extra = self.counts.generated.swap(0, Relaxed);
            self.rate = (dt < 2.).then_some(((real + extra) as f32 / dt, extra as f32 / dt));
        }
    }
}

/// GPU resources + pipeline cache for the capture shaders.
pub struct CaptureShader {
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    vs: wgpu::ShaderModule,
    uniforms: wgpu::Buffer,
    /// The capture frame on the GPU + its bind group (rebuilt whenever
    /// the texture is recreated on a frame-size change).
    unpack: Option<wgpu::ComputePipeline>,
    remote: Option<aes_companion::Scanout>,
    frame: Option<FrameTex>,
    // Rotate two raw display textures. Never feed reconstructed pixels back.
    previous: Option<FrameTex>,
    temporal_seq: Option<u64>,
    picture_id: Option<u64>,
    temporal_active: bool,
    generation: GenerationClock,
    output: OutputMeter,
    fresh_picture: bool,
    reconstruction_gain: f32,
    /// seq of the last uploaded frame — write_texture only on change.
    frame_seq: u64,
    /// name -> built pipeline (None = translation failed; cached so a
    /// bad shader doesn't recompile every frame).
    pipelines: BTreeMap<String, Option<Arc<wgpu::RenderPipeline>>>,
    /// Builds run on worker threads — a DX12/FXC compile can take ~1s
    /// and would otherwise freeze the frame the shader is picked on.
    building: HashSet<String>,
    build_tx: mpsc::Sender<(String, Option<Arc<wgpu::RenderPipeline>>)>,
    build_rx: mpsc::Receiver<(String, Option<Arc<wgpu::RenderPipeline>>)>,
    /// The no-shader GPU-path pipeline — lazily built, same BGL. Also
    /// the stand-in while a named shader compiles on a worker.
    passthrough: Option<Arc<wgpu::RenderPipeline>>,
    /// Extra .glsl files on disk — these can add to or override the
    /// embedded collection, like Lacrima's GetLocalShaders scan.
    disk: BTreeMap<String, PathBuf>,
    order: Vec<String>,
}

struct FrameTex {
    _tex: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    size: [u32; 2],
}

/// The imported zero-copy ring — `bgs[seq % 3]` samples the shared
/// slot; `fence` is the cross-API `ID3D12Fence` opened from the
/// published NT handle. The shared allocation stays alive as long as
/// these wgpu textures do, so a fade-out keeps working even after
/// the D3D11 capture side is torn down.
pub struct ImportedRing {
    pub _texs: Vec<wgpu::Texture>,
    pub bgs: Vec<wgpu::BindGroup>,
    pub fence: ID3D12Fence,
    pub size: [u32; 2],
    pub generation: u64,
}

/// Per-frame paint work — the uniform values are captured at callback
/// creation (egui points -> physical px happens in `prepare`, where
/// the real surface size is known).
pub struct CapCallback {
    // Same frame, bind group, crop and color adjustments on both sides.
    original: Option<(Arc<wgpu::RenderPipeline>, f32)>,
    draw_count: Option<(Arc<DrawCounts>, u64)>,
    history: Option<wgpu::BindGroup>,
    pipeline: Arc<wgpu::RenderPipeline>,
    bind_group: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    values: Uniforms,
    /// Zero-copy path only: the D3D12 queue waits on this fence value
    /// before the submit that samples the imported ring — the D3D11
    /// side's CopyResource is then guaranteed complete.
    #[allow(dead_code)] // read only in the cfg(windows) prepare path
    wait: Option<(ID3D12Fence, u64)>,
}

// Match the smooth roll-off in both WGSL entry points. Use physical
// destination pixels and the displayed crop, including non-square pixels.
fn reconstruction_gain(size: [f32; 2], crop: [f32; 2], output: [f32; 2]) -> f32 {
    let footprint = (size[0] * crop[0] / output[0].max(1.0))
        .max(size[1] * crop[1] / output[1].max(1.0));
    let t = ((footprint - 1.25) / 0.75).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

impl CapCallback {
    fn with_history(mut self, previous: wgpu::BindGroup) -> Self {
        self.history = Some(previous);
        self
    }

    pub(super) fn with_psx_anr(mut self, amount: f32, profile: u8, text: bool, dedither: bool) -> Self {
        // PSX has its own pipeline and no temporal origin adjustment.
        self.values.anr_origin = [profile.min(4) as f32, (text as u8 | ((dedither as u8) << 1)) as f32];
        self.values.anr_strength = amount.clamp(0.0, 1.0);
        self
    }

    pub(super) fn with_anr(mut self, amount: f32, integer_origin: bool) -> Self {
        self.values.anr_origin[0] = if integer_origin { 1.0 } else { 0.0 };
        self.values.anr_strength = amount.clamp(0.0, 1.0);
        self
    }
}

impl CaptureShader {
    pub fn new(render_state: &egui_wgpu::RenderState) -> Self {
        let device = &render_state.device;
        let queue = &render_state.queue;

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("capshader_uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("capshader_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("capshader_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let vs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("capshader_vs"),
            source: wgpu::ShaderSource::Wgsl(VS_WGSL.into()),
        });

        // Shader list: embedded set plus any .glsl files dropped into
        // %LOCALAPPDATA%/AES_Oxide/Shaders/glsl (disk wins on a
        // name clash). Missing embedded shaders are seeded there so
        // the set is editable in place, same as the shadertoys.
        let mut order: Vec<String> = EMBEDDED.iter().map(|(n, _)| n.to_string()).collect();
        let mut disk = BTreeMap::new();
        if let Some(dir) = shaders_dir() {
            seed_shader_dir(&dir);
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().and_then(|x| x.to_str()) != Some("glsl") {
                        continue;
                    }
                    let name = p.file_stem().unwrap().to_string_lossy().into_owned();
                    disk.insert(name.clone(), p);
                    if !order.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                        order.push(name);
                    }
                }
            }
        }
        order.sort_by_key(|a| a.to_lowercase());
        let (build_tx, build_rx) = mpsc::channel();

        Self {
            device: device.clone(),
            queue: queue.clone(),
            format: render_state.target_format,
            bgl,
            sampler,
            vs,
            uniforms,
            unpack: None,
            remote: None,
            frame: None,
            previous: None,
            temporal_seq: None,
            picture_id: None,
            temporal_active: false,
            generation: GenerationClock::default(),
            output: OutputMeter::default(),
            fresh_picture: false,
            reconstruction_gain: 1.0,
            frame_seq: u64::MAX,
            pipelines: BTreeMap::new(),
            building: HashSet::new(),
            build_tx,
            build_rx,
            passthrough: None,
            disk,
            order,
        }
    }

    /// All selectable shader names (sorted) for the panel ComboBox.
    pub fn names(&self) -> &[String] {
        &self.order
    }

    /// The shared GPU handles a sibling renderer (the embedded PSX
    /// host-GPU backend) builds pipelines on — the same device, queue
    /// and surface format so its callbacks composite into the same
    /// render pass.
    pub fn wgpu_parts(&self) -> (&wgpu::Device, &wgpu::Queue, wgpu::TextureFormat) {
        (&self.device, &self.queue, self.format)
    }

    /// Open a `wgc::GpuShare`'s NT handles on this device — the
    /// textures become ordinary `wgpu::Texture`s (Bgra8) the
    /// pipelines sample in place. `Err(reason)` when the backend
    /// isn't DX12 or an import step fails — the caller then stays on
    /// the CPU mirror path and can show the reason in the overlay.
    #[cfg(not(windows))]
    pub fn import_share(
        &mut self,
        _share: &crate::emulation::wgc::GpuShare,
    ) -> Result<ImportedRing, String> {
        Err("zero-copy capture import requires the DX12 backend (Windows)".into())
    }

    #[cfg(windows)]
    pub fn import_share(
        &mut self,
        share: &crate::emulation::wgc::GpuShare,
    ) -> Result<ImportedRing, String> {
        unsafe {
            let hal = self
                .device
                .as_hal::<wgpu::hal::api::Dx12>()
                .ok_or_else(|| "backend is not DX12".to_string())?;
            let raw = hal.raw_device();
            let mut texs = Vec::with_capacity(3);
            let mut bgs = Vec::with_capacity(3);
            let size = wgpu::Extent3d {
                width: share.w,
                height: share.h,
                depth_or_array_layers: 1,
            };
            for &h in &share.tex {
                let mut res: Option<ID3D12Resource> = None;
                raw.OpenSharedHandle(HANDLE(h as *mut core::ffi::c_void), &mut res)
                    .map_err(|e| format!("OpenSharedHandle(tex): {e}"))?;
                let res = res.ok_or_else(|| "OpenSharedHandle(tex) empty".to_string())?;
                let hal_tex = wgpu::hal::dx12::Device::texture_from_raw(
                    res,
                    wgpu::TextureFormat::Bgra8Unorm,
                    wgpu::TextureDimension::D2,
                    size,
                    1,
                    1,
                );
                let tex = self
                    .device
                    .create_texture_from_hal::<wgpu::hal::api::Dx12>(
                        hal_tex,
                        &wgpu::TextureDescriptor {
                            label: Some("wgc-shared"),
                            size,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Bgra8Unorm,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        },
                        // The resource sits in D3D12 COMMON state —
                        // shader-resource reads need no transition.
                        wgpu::TextureUses::RESOURCE,
                    );
                let view = tex.create_view(&Default::default());
                bgs.push(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("wgc-shared-bg"),
                    layout: &self.bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.uniforms.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                }));
                texs.push(tex);
            }
            let mut fence: Option<ID3D12Fence> = None;
            raw.OpenSharedHandle(HANDLE(share.fence as *mut core::ffi::c_void), &mut fence)
                .map_err(|e| format!("OpenSharedHandle(fence): {e}"))?;
            let fence = fence.ok_or_else(|| "OpenSharedHandle(fence) empty".to_string())?;
            Ok(ImportedRing {
                _texs: texs,
                bgs,
                fence,
                size: [share.w, share.h],
                generation: share.generation,
            })
        }
    }

    pub(super) fn reset_history(&mut self) {
        self.generation = GenerationClock::default();
        self.fresh_picture = false;
        self.previous = None;
        self.temporal_seq = None;
        self.picture_id = None;
        self.temporal_active = false;
    }

    pub(super) fn new_session(&mut self) {
        self.reset_history();
        self.output = OutputMeter::default();
        self.frame_seq = u64::MAX;
        self.frame = None;
    }

    /// Repeated GameCube fields keep the same input pair. Advance only the
    /// arrival counter, so the next distinct image still has valid history.
    pub(super) fn begin_scanout(&mut self, seq: u64, size: [usize; 2], after_load: u64, picture: Option<u64>) -> bool {
        if picture.is_some() && self.picture_id == picture
            && self.temporal_seq.is_some_and(|last| last > after_load && last.checked_add(1) == Some(seq))
            && self.frame.as_ref().is_some_and(|f| f.size == size.map(|n| n as u32))
        {
            self.temporal_seq = Some(seq);
            return false;
        }
        self.begin_picture(seq, size, after_load);
        self.picture_id = picture;
        true
    }

    /// Called only when taking a new emulated picture, before its upload.
    /// The second texture is allocated lazily and reused without a GPU copy.
    pub(super) fn begin_picture(&mut self, seq: u64, size: [usize; 2], after_load: u64) {
        let consecutive = self.temporal_seq.is_some_and(|last|
            last > after_load && last.checked_add(1) == Some(seq));
        if consecutive && self.frame.as_ref().is_some_and(|f| f.size == size.map(|n| n as u32)) {
            std::mem::swap(&mut self.previous, &mut self.frame);
        } else {
            self.reset_history();
        }
        self.temporal_seq = Some(seq);
        self.fresh_picture = true;
        self.picture_id = None;
    }

    pub(super) fn reconstruct(&mut self, mut cb: CapCallback, strength: f32, ps2: bool) -> CapCallback {
        self.temporal_active = false;
        self.reconstruction_gain = reconstruction_gain(
            cb.values.texture_size, cb.values.uv_scale, cb.values.output_size,
        );
        if self.reconstruction_gain > 0.0 && self.temporal_seq.is_some() {
            // Warm up asynchronously. Never bind a history group to the fallback pipeline.
            if let Some(p) = self.pipeline_for(TEMPORAL)
                && self.pipelines.get(TEMPORAL).and_then(Option::as_ref).is_some_and(|t| Arc::ptr_eq(t, &p))
                && let Some(prev) = &self.previous
                && prev.size.map(|v| v as f32) == cb.values.texture_size
            {
                cb.pipeline = p;
                cb = cb.with_history(prev.bind_group.clone());
                self.temporal_active = true;
            }
        }
        cb.with_anr(strength, ps2)
    }

    pub(super) fn generation_ready(&self) -> bool {
        self.anr_support().temporal() && matches!(self.pipelines.get(GENERATE), Some(Some(_)))
    }

    pub(super) fn generation_failed(&self) -> bool {
        matches!(self.pipelines.get(GENERATE), Some(None))
    }

    pub(super) fn present_anr(&mut self, cb: CapCallback, strength: f32, ps2: bool,
                              generate: bool, ctx: &eframe::egui::Context) -> CapCallback {
        let fresh = std::mem::take(&mut self.fresh_picture);
        let mut cb = self.reconstruct(cb, strength, ps2);
        if !generate || !self.generation_ready() {
            if self.output.since.is_some() { self.output = OutputMeter::default(); }
            self.generation = GenerationClock::default();
            return cb;
        }
        // Request display-rate paints even when the producer runs at 30 Hz.
        // Generated pictures never replace either raw input or advance stats.
        ctx.request_repaint();
        let now = std::time::Instant::now();
        self.output.sample(now, fresh);
        let mut id = self.output.picture << 1;
        if self.generation.midpoint(now, fresh)
            && let Some(Some(p)) = self.pipelines.get(GENERATE)
            && let Some(prev) = &self.previous
            && prev.size.map(|v| v as f32) == cb.values.texture_size
        {
            cb.pipeline = p.clone();
            cb.history = Some(prev.bind_group.clone());
            id |= 1;
        }
        cb.draw_count = Some((self.output.counts.clone(), id));
        cb
    }

    pub(super) fn output_status(&self) -> String {
        if self.generation_failed() { return "Frame generation unavailable".into(); }
        match self.output.rate {
            Some((fps, extra)) if extra >= 0.5 => format!("Output: {fps:.0} FPS (+{extra:.0} generated)"),
            Some((fps, _)) => format!("Output: {fps:.0} FPS (0 generated)"),
            None => "Frame generation · Measuring…".into(),
        }
    }

    pub(super) fn gain(&self) -> f32 {
        self.reconstruction_gain
    }

    pub(super) fn reconstruction_status(&self, temporal: bool) -> &'static str {
        if self.reconstruction_gain == 0.0 {
            "Downsampling only"
        } else if temporal && self.temporal_active {
            "Temporal active"
        } else if self.anr_support() == AnrSupport::Unavailable {
            "Unavailable"
        } else if !matches!(self.pipelines.get(ANR), Some(Some(_))) {
            "Preparing shader"
        } else if temporal && matches!(self.pipelines.get(TEMPORAL), Some(None)) {
            "Temporal unavailable · Spatial active"
        } else if temporal {
            "Spatial active · Waiting for consecutive frames"
        } else {
            "Spatial active"
        }
    }

    /// Upload the latest capture frame — dedup'd by seq so the caller
    /// can invoke it unconditionally after the frame-slot swap.
    pub fn upload_frame(&mut self, seq: u64, pixels: &[u8], w: u32, h: u32) {
        if w == 0 || h == 0 || pixels.len() != (4 * w * h) as usize || seq == self.frame_seq {
            return;
        }
        self.frame_seq = seq;
        self.ensure_frame(w, h);
        let frame = self.frame.as_ref().unwrap();
        // Rows are top-down — v=0 in `vTex` maps to the top row, which
        // is also where `painter.image` puts uv.y=0, so no flip.
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &frame._tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * w),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }

    // CPU-published RGBA already includes display colour adjustments.
    // Imported buffers and textures set frame_seq to zero.
    pub(super) fn scanout_adjust(&self, seq: u64, adjust: (f32, f32, [f32;4])) -> (f32, f32, [f32;4]) {
        if seq != 0 && seq == self.frame_seq { (1., 1., [1.;4]) } else { adjust }
    }

    fn ensure_frame(&mut self, w: u32, h: u32) {
        let size = [w, h];
        if self.frame.as_ref().map(|f| f.size) != Some(size) {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("capshader_frame"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("capshader_bg"),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniforms.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.frame = Some(FrameTex {
                _tex: tex,
                bind_group,
                size,
            });
        }
    }

    pub(super) fn remote(&mut self, seq: u64, aspect: f32) {
        if !aes_companion::control::send_video() {
            self.remote = None;
            return;
        }
        let Some(frame) = &self.frame else { return };
        let tex = &frame._tex;
        let scan = self.remote.get_or_insert_with(|| aes_companion::Scanout::new(&self.device));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let view = tex.create_view(&Default::default());
        scan.record(&self.device, &mut encoder, &view, [tex.width(), tex.height()], aspect, seq);
        self.queue.submit([encoder.finish()]);
    }

    pub fn frame_binding(&self) -> Option<wgpu::BindGroup> {
        Some(self.frame.as_ref()?.bind_group.clone())
    }

    pub fn display_texture(&mut self, texture: Arc<wgpu::Texture>) {
        self.ensure_frame(texture.width(), texture.height());
        self.frame_seq = 0;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let target = &self.frame.as_ref().unwrap()._tex;
        encoder.copy_texture_to_texture(texture.as_image_copy(), target.as_image_copy(), texture.size());
        self.queue.submit([encoder.finish()]);
        // Retain the reader until the GPU has finished the copy. A
        // subsequent draw samples the UI's private presentation texture.
        self.queue.on_submitted_work_done(move || drop(texture));
    }

    pub fn display_buffer(&mut self, buffer: &wgpu::Buffer, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.ensure_frame(w, h);
        self.frame_seq = 0;
        let pipeline = self.unpack.get_or_insert_with(|| {
            let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("display unpack"),
                source: wgpu::ShaderSource::Wgsl(r#"
                    @group(0) @binding(0) var<storage, read> pixels: array<u32>;
                    @group(0) @binding(1) var image: texture_storage_2d<rgba8unorm, write>;
                    @compute @workgroup_size(8, 8)
                    fn main(@builtin(global_invocation_id) id: vec3u) {
                        let size = textureDimensions(image);
                        if any(id.xy >= size) { return; }
                        let p = pixels[id.y * size.x + id.x];
                        textureStore(image, id.xy, unpack4x8unorm(p | 0xff000000u).bgra);
                    }
                "#.into()),
            });
            self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("display unpack"), layout: None, module: &module,
                entry_point: Some("main"), compilation_options: Default::default(), cache: None,
            })
        });
        let view = self.frame.as_ref().unwrap()._tex.create_view(&Default::default());
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("display unpack"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            ],
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        self.queue.submit([enc.finish()]);
    }

    #[cfg(test)]
    pub(super) fn test_display_texture(&self) -> &wgpu::Texture {
        &self.frame.as_ref().unwrap()._tex
    }

    /// A paint callback drawing `dest` through the named shader, or
    /// `None` (caller falls back to `painter.image`) when the shader
    /// name is empty/unknown or its pipeline failed to build.
    pub fn callback(
        &mut self,
        name: &str,
        dest: Rect,
        uv: Rect,
        fade: f32,
        src_size: [u32; 2],
        frame_count: f32,
        pixels_per_point: f32,
    ) -> Option<CapCallback> {
        if name.is_empty() {
            return None;
        }
        let pipeline = self.pipeline_for(name)?;
        let bind_group = self.frame.as_ref()?.bind_group.clone();
        // Identity adjust — the CPU mirror's swizzle already applied
        // brightness/saturation/tint to the uploaded pixels.
        Some(self.mk_callback(
            pipeline,
            bind_group,
            dest,
            uv,
            fade,
            src_size,
            frame_count,
            pixels_per_point,
            None,
            (1.0, 1.0, [1.0; 4]),
        ))
    }

    /// The zero-copy GPU-path variant: samples an `ImportedRing` slot
    /// (`bind_group`), queues a DX12 fence wait for the D3D11 copy
    /// (`wait`), and passes the live render adjustments through since
    /// no CPU swizzle ran (`adjust` = brightness, saturation, tint
    /// rgba). An empty `name` selects the passthrough pipeline.
    pub fn callback_gpu(
        &mut self,
        name: &str,
        dest: Rect,
        uv: Rect,
        fade: f32,
        src_size: [u32; 2],
        frame_count: f32,
        pixels_per_point: f32,
        bind_group: wgpu::BindGroup,
        wait: Option<(ID3D12Fence, u64)>,
        adjust: (f32, f32, [f32; 4]),
    ) -> Option<CapCallback> {
        let pipeline = self.pipeline_for(name)?;
        Some(self.mk_callback(
            pipeline,
            bind_group,
            dest,
            uv,
            fade,
            src_size,
            frame_count,
            pixels_per_point,
            wait,
            adjust,
        ))
    }

    /// A capture-shader bind group over an arbitrary texture view —
    /// lets a sibling renderer's surface (the embedded PSX hw
    /// backend's scaled target) feed the named-shader pipelines the
    /// same way an imported capture frame does.
    pub fn view_bind_group(&self, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("capshader_ext_bg"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    /// `callback_gpu` variant for a texture whose shown region is a
    /// sub-rect (PSX: the display crop inside the scaled target).
    /// `in_size` is the shown region for the shader's input-size
    /// semantics, `tex_size` the real texture dims for tap math.
    pub fn callback_tex(
        &mut self,
        name: &str,
        dest: Rect,
        uv: Rect,
        fade: f32,
        in_size: [u32; 2],
        tex_size: [u32; 2],
        frame_count: f32,
        pixels_per_point: f32,
        bind_group: wgpu::BindGroup,
        adjust: (f32, f32, [f32; 4]),
    ) -> Option<CapCallback> {
        let pipeline = self.pipeline_for(name)?;
        let mut cb = self.mk_callback(
            pipeline,
            bind_group,
            dest,
            uv,
            fade,
            in_size,
            frame_count,
            pixels_per_point,
            None,
            adjust,
        );
        cb.values.texture_size = [tex_size[0] as f32, tex_size[1] as f32];
        Some(cb)
    }

    fn mk_callback(
        &self,
        pipeline: Arc<wgpu::RenderPipeline>,
        bind_group: wgpu::BindGroup,
        dest: Rect,
        uv: Rect,
        fade: f32,
        src_size: [u32; 2],
        frame_count: f32,
        pixels_per_point: f32,
        wait: Option<(ID3D12Fence, u64)>,
        adjust: (f32, f32, [f32; 4]),
    ) -> CapCallback {
        let dest_px = [
            (dest.min.x * pixels_per_point).max(0.0) as u32,
            (dest.min.y * pixels_per_point).max(0.0) as u32,
            (dest.width() * pixels_per_point).max(1.0) as u32,
            (dest.height() * pixels_per_point).max(1.0) as u32,
        ];
        CapCallback {
            original: None,
            draw_count: None,
            history: None,
            pipeline,
            bind_group,
            uniforms: self.uniforms.clone(),
            wait,
            values: Uniforms {
                texture_size: [src_size[0] as f32, src_size[1] as f32],
                input_size: [src_size[0] as f32, src_size[1] as f32],
                output_size: [dest_px[2] as f32, dest_px[3] as f32],
                frame_count,
                frame_direction: 1.0,
                brightness: adjust.0,
                saturation: adjust.1,
                anr_origin: [0.0; 2],
                tint: adjust.2,
                dest: [
                    dest_px[0] as f32,
                    dest_px[1] as f32,
                    dest_px[2] as f32,
                    dest_px[3] as f32,
                ],
                // Filled in prepare() with the real surface size.
                viewport: [0.0; 2],
                uv_off: [uv.min.x, uv.min.y],
                uv_scale: [uv.width(), uv.height()],
                fade,
                anr_strength: 1.0,
            },
        }
    }

    pub(super) fn prepare_psx_anr(&mut self) -> bool {
        self.collect_pipelines();
        if !self.pipelines.contains_key(PSX_ANR) && !self.building.contains(PSX_ANR) {
            if anr_layout_fits(&self.device.limits(), 1) {
                self.spawn_build(PSX_ANR);
            } else {
                self.pipelines.insert(PSX_ANR.to_owned(), None);
            }
        }
        self.psx_anr_ready()
    }

    pub(super) fn psx_anr_ready(&self) -> bool {
        matches!(self.pipelines.get(PSX_ANR), Some(Some(_)))
    }

    pub(super) fn psx_anr_failed(&self) -> bool {
        matches!(self.pipelines.get(PSX_ANR), Some(None))
    }

    pub(super) fn anr_support(&self) -> AnrSupport {
        let ready = |key: &str| self.pipelines.get(key).map(Option::is_some);
        AnrSupport::from_probes(ready(ANR), ready(TEMPORAL))
    }

    /// Probe the actual display device and output format, even when the
    /// saved preference is off. Never mistake the passthrough for success.
    pub(super) fn prepare_anr(&mut self) -> AnrSupport {
        self.collect_pipelines();
        for (name, groups) in [(ANR, 1), (TEMPORAL, 2), (GENERATE, 2)] {
            if !self.pipelines.contains_key(name) && !self.building.contains(name) {
                if anr_layout_fits(&self.device.limits(), groups) {
                    self.spawn_build(name);
                } else {
                    self.pipelines.insert(name.to_owned(), None);
                }
            }
            if matches!(self.pipelines.get(name), Some(None)) {
                break;
            }
        }
        self.anr_support()
    }

    pub(super) fn prepare_art(&mut self) {
        self.collect_pipelines();
        for key in [CONTOURS, CURVES] {
            if !self.pipelines.contains_key(key) && !self.building.contains(key) {
                if anr_layout_fits(&self.device.limits(),1) {
                    self.spawn_build(key);
                } else {
                    self.pipelines.insert(key.to_owned(), None);
                }
            }
        }
    }

    pub(super) fn menu_glass(&mut self, frame: &CapCallback) -> Option<MenuGlass> {
        self.collect_pipelines();
        if !self.pipelines.contains_key(MENU_GLASS) && !self.building.contains(MENU_GLASS) {
            self.spawn_build(MENU_GLASS);
        }
        Some(MenuGlass {
            pipeline: self.pipelines.get(MENU_GLASS)?.clone()?,
            group: frame.bind_group.clone(),
        })
    }

    fn collect_pipelines(&mut self) {
        while let Ok((n, p)) = self.build_rx.try_recv() {
            self.building.remove(&n);
            if matches!(n.as_str(), CONTOURS | CURVES) && p.is_some() && !self.order.contains(&n) {
                self.order.push(n.clone());
                self.order.sort_by_key(|s| s.to_lowercase());
            }
            self.pipelines.insert(n, p);
        }
    }

    /// Lazily translate+build the pipeline for `name` on a worker
    /// thread (cached — a failed shader is never retried per-frame).
    /// While it compiles, and if it fails, the passthrough pipeline
    /// stands in so the frame keeps drawing instead of going black.
    /// An empty name selects the passthrough directly.
    fn pipeline_for(&mut self, name: &str) -> Option<Arc<wgpu::RenderPipeline>> {
        self.collect_pipelines();
        if !name.is_empty() {
            if !self.pipelines.contains_key(name) && !self.building.contains(name) {
                self.spawn_build(name);
            }
            if let Some(Some(p)) = self.pipelines.get(name) {
                return Some(Arc::clone(p));
            }
        }
        if self.passthrough.is_none() {
            self.passthrough =
                Self::build_wgsl(&self.device, &self.bgl, &self.vs, self.format, PASSTHROUGH_FS, false);
        }
        self.passthrough.clone()
    }

    /// A menu choice may be compiling, failed, or superseded by reconstruction
    /// or a core filter. Only compare the actual selected display pipeline.
    pub(super) fn compare(&mut self, cb: &mut CapCallback, name: &str, cut: Option<f32>) -> bool {
        if name.is_empty() || !self.pipelines.get(name).and_then(Option::as_ref)
            .is_some_and(|p| Arc::ptr_eq(p, &cb.pipeline)) || !self.order.iter().any(|n| n == name)
        {
            return false;
        }
        if let Some(cut) = cut {
            let Some(original) = self.pipeline_for("") else { return false };
            cb.original = Some((original, cut));
        }
        true
    }

    /// Kick a worker-thread build for `name` — `create_render_pipeline`
    /// is thread-safe (all wgpu handles are Send+Sync) and the caller
    /// already filtered in-flight/cached names.
    fn spawn_build(&mut self, name: &str) {
        let Some(src) = self.source(name) else {
            self.pipelines.insert(name.to_owned(), None);
            return;
        };
        self.building.insert(name.to_owned());
        let (device, bgl, vs, format, tx) = (
            self.device.clone(),
            self.bgl.clone(),
            self.vs.clone(),
            self.format,
            self.build_tx.clone(),
        );
        let name = name.to_owned();
        std::thread::spawn(move || {
            crate::boot_mark(&format!("capshader '{name}' build start"));
            let p = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if !matches!(name.as_str(), ANR | TEMPORAL | PSX_ANR | GENERATE | CONTOURS | CURVES | MENU_GLASS) {
                    return Self::build_wgsl(&device, &bgl, &vs, format, &translate(&src)?, false);
                }
                // Native wgpu resolves pipeline errors synchronously on this worker.
                // Treat a pending check or a driver error as unavailable.
                use std::task::{Context, Poll, Waker};
                let scopes = [wgpu::ErrorFilter::OutOfMemory, wgpu::ErrorFilter::Internal,
                    wgpu::ErrorFilter::Validation].map(|filter| device.push_error_scope(filter));
                let pipeline = Self::build_wgsl(&device, &bgl, &vs, format, &src, name == TEMPORAL || name == GENERATE);
                let mut ok = true;
                for scope in scopes.into_iter().rev() {
                    let result = std::pin::pin!(scope.pop());
                    let mut cx = Context::from_waker(Waker::noop());
                    ok &= matches!(std::future::Future::poll(result, &mut cx), Poll::Ready(None));
                }
                if ok { pipeline } else { None }
            }))
            .ok()
            .flatten();
            crate::boot_mark(&format!("capshader '{name}' build end"));
            let _ = tx.send((name, p));
        });
    }

    fn source(&self, name: &str) -> Option<String> {
        if name == MENU_GLASS { return Some(MENU_GLASS_FS.to_owned()); }
        if name == CONTOURS { return Some(CONTOUR_FS.to_owned()); }
        if name == CURVES { return Some(CURVE_FS.to_owned()); }
        if name == GENERATE { return Some(GENERATE_FS.to_owned()); }
        if name == PSX_ANR { return Some(PSX_ANR_FS.to_owned()); }
        if name == ANR { return Some(ANR_FS.to_owned()); }
        if name == TEMPORAL { return Some(TEMPORAL_FS.to_owned()); }
        if name == SAT_SMOOTH {
            return Some(SAT_SMOOTH_FS.to_owned());
        }
        if name == DC_SMOOTH {
            return Some(DC_SMOOTH_FS.to_owned());
        }
        if let Some(p) = self.disk.get(name) {
            if let Ok(s) = std::fs::read_to_string(p) {
                if !old_stock_shader(name, &s) {
                    return Some(s);
                }
            }
        }
        EMBEDDED
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, s)| s.to_string())
    }

    /// Pipeline from WGSL — shared by the translated shaders and the
    /// built-in passthrough (same vertex stage + bind group layout).
    /// Callable from a worker thread.
    fn build_wgsl(
        device: &wgpu::Device,
        bgl: &wgpu::BindGroupLayout,
        vs: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        wgsl: &str,
        temporal: bool,
    ) -> Option<Arc<wgpu::RenderPipeline>> {
        let fs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("capshader_fs"),
            source: wgpu::ShaderSource::Wgsl(wgsl.to_string().into()),
        });
        let groups = [Some(bgl), Some(bgl)];
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("capshader_pl"),
            bind_group_layouts: &groups[..if temporal { 2 } else { 1 }],
            immediate_size: 0,
        });
        Some(Arc::new(device.create_render_pipeline(
            &wgpu::RenderPipelineDescriptor {
                label: Some("capshader_pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: vs,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &fs,
                    entry_point: Some("main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            },
        )))
    }
}

pub(super) struct MenuGlass {
    pipeline: Arc<wgpu::RenderPipeline>,
    group: wgpu::BindGroup,
}

impl egui_wgpu::CallbackTrait for MenuGlass {
    fn paint(&self, _: PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>,
             _: &egui_wgpu::CallbackResources) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
}

impl egui_wgpu::CallbackTrait for CapCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        _callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        // Zero-copy path: stage the cross-API wait so the submit that
        // samples the imported ring slot runs after the D3D11
        // CopyResource signaled this fence value.
        #[cfg(windows)]
        if let Some((fence, v)) = &self.wait {
            unsafe {
                if let Some(q) = queue.as_hal::<wgpu::hal::api::Dx12>() {
                    q.add_wait_fence(fence.clone(), *v);
                }
            }
        }
        let mut values = self.values;
        values.viewport = [
            screen_descriptor.size_in_pixels[0] as f32,
            screen_descriptor.size_in_pixels[1] as f32,
        ];
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&values));
        Vec::new()
    }

    fn paint(
        &self,
        info: PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        _callback_resources: &egui_wgpu::CallbackResources,
    ) {
        // Scissor to the callback rect ∩ egui clip — the fullscreen
        // triangle is only ever shaded inside the capture rect.
        // `viewport_in_pixels` is the same rect egui set as the
        // render-pass viewport.
        let vp = info.viewport_in_pixels();
        let clip = info.clip_rect_in_pixels();
        let [sw, sh] = info.screen_size_px;
        let x0 = vp.left_px.max(clip.left_px).clamp(0, sw as i32);
        let y0 = vp.top_px.max(clip.top_px).clamp(0, sh as i32);
        let x1 = vp
            .left_px
            .saturating_add(vp.width_px)
            .min(clip.left_px.saturating_add(clip.width_px))
            .clamp(0, sw as i32);
        let y1 = vp
            .top_px
            .saturating_add(vp.height_px)
            .min(clip.top_px.saturating_add(clip.height_px))
            .clamp(0, sh as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.draw_region(render_pass, [vp.left_px, vp.width_px],
            [x0 as u32, y0 as u32, x1 as u32, y1 as u32]);
        if let Some((counter, id)) = &self.draw_count { counter.record(*id); }
    }
}

impl CapCallback {
    fn draw_region(&self, pass: &mut wgpu::RenderPass<'_>, [left, width]: [i32; 2],
                   [x0, y0, x1, y1]: [u32; 4]) {
        // Split in viewport coordinates before clipping. Keeping the full
        // viewport on both draws preserves texel positions and scanline phase.
        let mut start = x0;
        if let Some((original, fraction)) = &self.original {
            start = ((left as f32 + width as f32 * fraction).round() as u32).clamp(x0, x1);
            if start > x0 {
                pass.set_scissor_rect(x0, y0, start - x0, y1 - y0);
                pass.set_pipeline(original);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        if start < x1 {
            pass.set_scissor_rect(start, y0, x1 - start, y1 - y0);
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            if let Some(group) = &self.history {
                pass.set_bind_group(1, group, &[]);
            }
            pass.draw(0..3, 0..1);
        }
    }
}

/// FRAGMENT body -> wrapped GLSL -> naga -> WGSL. Pure function —
/// factored out of `build` so the whole bundled collection can be
/// compile-tested without a GPU.
fn translate(src: &str) -> Option<String> {
    let body = process_shader(src.trim_start_matches('\u{feff}'));
    let mut body = body.replace("texture2D(", "texture(");
    // The standard preset interface describes the visible picture, not
    // the whole captured desktop. Keep custom/unwrapped GLSL on its
    // original contract. Only the host applies live picture adjustments.
    let standard = src.contains("#define tint uColorTint")
        && src.contains("#define brightness uBrightness")
        && src.contains("#define saturation uSaturation")
        && body.contains("in vec2 vTex;");
    if standard {
        body = body.replace("in vec2 vTex;", "in vec2 _aesUv;\nvec2 vTex;")
            .replace("texture(Texture,", "_aesRead(");
        for (name, value) in [
            ("uBrightness", "1.0"), ("uSaturation", "1.0"), ("uColorTint", "vec4(1.0)"),
            ("TextureSize", "(TextureSize * uUvScale)"),
        ] {
            body = crate::shadertoy::replace_ident(&body, name, value);
        }
    }
    let body = crate::shadertoy::replace_ident(&body, "Texture", "sampler2D(_cap_tex, _cap_sam)");
    // `smooth` is a GLSL reserved word naga won't parse as a local
    // variable name (Anime_Soft uses it).
    let body = crate::shadertoy::replace_ident(&body, "smooth", "smoothed");
    let body = body.replace("void main(", "void shaderMain(");
    let body = body.replace("void main (", "void shaderMain(");
    let glsl = if standard {
        let read = r#"
vec4 _aesRead(vec2 uv) {
    vec2 inset = 0.5 / max(TextureSize * uUvScale, vec2(1.0));
    vec2 coord = uUvOff + clamp(uv, inset, 1.0 - inset) * uUvScale;
    return texture(sampler2D(_cap_tex, _cap_sam), coord);
}
"#;
        let main = GLSL_MAIN.replace("shaderMain();",
            "vTex = (_aesUv - uUvOff) / max(uUvScale, vec2(0.000001));\n    shaderMain();");
        format!("{GLSL_PRELUDE}{read}{body}\n{main}")
    } else {
        format!("{GLSL_PRELUDE}{body}\n{GLSL_MAIN}")
    };

    let mut fe = naga::front::glsl::Frontend::default();
    let module = fe
        .parse(&naga::front::glsl::Options::from(naga::ShaderStage::Fragment), &glsl)
        .ok()?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .ok()?;
    naga::back::wgsl::write_string(&module, &info, naga::back::wgsl::WriterFlags::EXPLICIT_TYPES).ok()
}

/// `%LOCALAPPDATA%\AES_Oxide\Shaders\glsl` — the disk-scanned
/// shader dir, matching Lacrima's `ApplicationPaths.ShadersDirectory`
/// layout (`Shaders/glsl` is the runtime-usable set on Windows too —
/// the HLSL twins only matter for the D3D compositor we don't have).
fn shaders_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("AES_Oxide").join("Shaders").join("glsl"))
}

// Early releases seeded editable copies without a version marker. Only
// bypass a known stock revision under its original name. Never modify
// a user's file, even when it matches one of these LF-normalized copies.
fn old_stock_shader(name: &str, source: &str) -> bool {
    const STOCK: &[(&str, usize, u32)] = &[
        ("Anime_HD", 4741, 0x56f82692),
        ("Anime_Soft", 3264, 0x1238ace6),
        ("Arcade_Clarity", 2374, 0x3700a314),
        ("Cartoon", 2589, 0xf08bbeaa),
        ("Cell_Shade", 2635, 0x900fecb7),
        ("CRT_Phosphor", 2608, 0x5c65044a),
        ("CRT_TV", 3389, 0xfc4711a3),
        ("CRT_TV", 2243, 0x0cd2e361),
        ("Demon_Vision", 3542, 0xdf47c485),
        ("GBA_Screen", 1585, 0xb8c22b7f),
        ("HDR_Pop", 3261, 0x28a6219f),
        ("Lacrima_Glitch", 4872, 0xd78766a3),
        ("LCD_Handheld", 1450, 0x80f4dbcf),
        ("Neon_Cabinet", 2304, 0xc487ab99),
        ("Night_Vision", 2610, 0xa3eb92f8),
        ("NTSC_Composite", 2076, 0x1e9dc605),
        ("Phosphor", 2376, 0xb1c4c6c3),
        ("Pixel_Retro", 1644, 0x5055621f),
        ("PVM_Monitor", 1726, 0x471fb94a),
        ("Retro_Enhance", 2904, 0xafb938d0),
        ("Retro_RPG_Menu", 3785, 0xf5c2b7c9),
        ("Retro_Warm", 2047, 0x7d068ee2),
        ("Scanline_Arcade", 1775, 0xc58334d1),
        ("VHS_Tape", 12616, 0x1b57de56),
    ];
    let text = source.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    STOCK.iter().any(|&(key, len, hash)| name == key && text.len() == len && crc32fast::hash(text.as_bytes()) == hash)
}

/// Seed the disk dir with the embedded collection where missing
/// (never overwriting user edits) so the set is editable in place.
fn seed_shader_dir(dir: &std::path::Path) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    for (name, src) in EMBEDDED {
        let dst = dir.join(format!("{name}.glsl"));
        if !dst.exists() {
            let _ = std::fs::write(&dst, src);
        }
    }
}

/// Extract the `#ifdef FRAGMENT` body and prepare it for the prelude:
/// drop `uniform` decls the wrapper provides, collect + expand the
/// object-like `#define`s (all the collection uses), drop the
/// preprocessor lines themselves. The shader's `void main` is renamed
/// afterwards in `build`.
fn process_shader(content: &str) -> String {
    // FRAGMENT block only — the VERTEX half is unused.
    let text = content.replace("\r\n", "\n");
    let frag = text
        .split("#ifdef FRAGMENT")
        .nth(1)
        .and_then(|s| s.split("#endif").next())
        .unwrap_or(&text);

    // First pass: collect #define NAME VALUE pairs (object-like only).
    let mut defines: Vec<(String, String)> = Vec::new();
    for raw in frag.split('\n') {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("#define") {
            let mut it = rest.trim().splitn(2, char::is_whitespace);
            if let (Some(name), Some(val)) = (it.next(), it.next()) {
                if !name.contains('(') {
                    defines.push((name.to_string(), val.trim().to_string()));
                }
            }
        }
    }

    let mut body = String::new();
    'lines: for raw in frag.split('\n') {
        let line = raw.trim();
        if line.starts_with('#')
            || line.is_empty()
            || line.starts_with("precision")
        {
            continue;
        }
        if line.starts_with("uniform ") {
            for name in STRIPPED_UNIFORMS {
                if line.contains(name) {
                    continue 'lines;
                }
            }
        }
        body.push_str(raw);
        body.push('\n');
    }
    // Expand the collected defines — `replace_ident` keeps word
    // boundaries so `brightness` can't hit `uBrightness`.
    for (name, val) in defines {
        body = crate::shadertoy::replace_ident(&body, &name, &val);
    }
    body
}

#[cfg(test)]
mod tests {
    use eframe::egui_wgpu::wgpu;

    /// Every bundled shader must survive the GLSL->WGSL translation —
    /// a failure here would silently fall back to the plain image at
    /// runtime, so catch it at build time instead.
    #[test]
    fn saturn_smoothing_translates() {
        assert!(super::translate(super::SAT_SMOOTH_FS).is_some());
    }

    #[test]
    fn dreamcast_smoothing_translates() {
        assert!(super::translate(super::DC_SMOOTH_FS).is_some());
    }

    #[test]
    fn all_embedded_shaders_translate() {
        let mut failed = Vec::new();
        for (name, src) in super::EMBEDDED {
            if super::translate(src).is_none() {
                failed.push(*name);
            }
        }
        assert!(failed.is_empty(), "shaders failing naga: {failed:?}");
    }

    #[test]
    fn reconstruction_matches_the_visible_crop() {
        let size = [1280., 896.];
        assert_eq!(super::reconstruction_gain(size, [1.; 2], [1440., 1080.]), 1.);
        assert!(super::reconstruction_gain(size, [1.; 2], [960., 720.]) > 0.95);
        assert_eq!(super::reconstruction_gain(size, [1.; 2], [640., 448.]), 0.);
        assert_eq!(super::reconstruction_gain(size, [0.5; 2], [640., 448.]), 1.);
    }

    #[test]
    fn reconstruction_requires_device_limits_and_successful_pipelines() {
        use super::{AnrSupport as S, anr_layout_fits};
        let mut limits = wgpu::Limits::default();
        assert!(anr_layout_fits(&limits, 2));
        limits.max_bind_groups = 1;
        assert!(anr_layout_fits(&limits, 1));
        assert!(!anr_layout_fits(&limits, 2));
        limits.max_sampled_textures_per_shader_stage = 0;
        assert!(!anr_layout_fits(&limits, 1));
        for (main, history, spatial, temporal) in [
            (None, None, false, false),
            (None, Some(true), false, false),
            (Some(false), Some(true), false, false),
            (Some(true), None, true, false),
            (Some(true), Some(false), true, false),
            (Some(true), Some(true), true, true),
        ] {
            let support = S::from_probes(main, history);
            assert_eq!(support.spatial(), spatial);
            assert_eq!(support.temporal(), temporal);
        }
    }

    #[test]
    fn generation_counts_only_distinct_painted_frames() {
        let start = std::time::Instant::now();
        let mut meter = super::OutputMeter::default();
        meter.sample(start, true);
        for n in 1..=60 {
            meter.counts.record(n * 2 + 1);
            meter.counts.record(n * 2 + 1);
            meter.counts.record(n * 2);
            meter.counts.record(n * 2);
        }
        meter.sample(start + std::time::Duration::from_secs(1), true);
        assert_eq!(meter.rate, Some((120., 60.)));
    }

    #[test]
    fn generation_requires_spare_refresh_and_finishes_each_pair() {
        let start = std::time::Instant::now();
        let mut clock = super::GenerationClock::default();
        let mut show = |ms, fresh| clock.midpoint(start + std::time::Duration::from_millis(ms), fresh);
        assert!(!show(0, true));
        assert!(!show(16, true));
        assert!(!show(32, true));
        assert!(!show(40, false));
        assert!(show(48, true));
        assert!(!show(56, false));
        assert!(show(64, true));
        assert!(!show(80, true)); // A late paint drops interpolation.
        assert!(!show(88, false));
        assert!(!show(200, true)); // No interpolation across stalls.
        assert!(!show(216, false));
        assert!(show(232, true));
        assert!(!show(248, false));
        assert!(show(299, true)); // A steady 15 fps source still has spare refreshes.
        assert!(!show(332, false));
        assert!(!show(430, true)); // A long gap is never interpolated.
    }

    #[test]
    fn anr_reconstruction_validates() {
        use eframe::egui_wgpu::wgpu::naga;
        for src in [super::ANR_FS, super::TEMPORAL_FS, super::PSX_ANR_FS, super::GENERATE_FS, super::CONTOUR_FS, super::CURVE_FS] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty()).validate(&module).unwrap();
        }
    }

    /// The passthrough fragment (the no-shader GPU path) must parse
    /// and validate — it never goes through `translate` so a broken
    /// WGSL here would draw nothing with no fallback.
    #[test]
    fn passthrough_wgsl_validates() {
        use eframe::egui_wgpu::wgpu::naga;
        let module = naga::front::wgsl::parse_str(super::PASSTHROUGH_FS)
            .expect("passthrough WGSL parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("passthrough WGSL validate");
    }

    /// Minimal spin block_on — wgpu's request_adapter/request_device
    /// resolve on re-poll; a noop waker + busy poll is enough here.
    pub(super) fn block_on<F: std::future::Future>(mut fut: F) -> F::Output {
        use std::task::*;
        fn clone(_: *const ()) -> RawWaker {
            RawWaker::new(std::ptr::null(), &VTABLE)
        }
        fn noop(_: *const ()) {}
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
        let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
        let mut cx = Context::from_waker(&waker);
        let mut fut = unsafe { std::pin::Pin::new_unchecked(&mut fut) };
        loop {
            if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// End-to-end on the real GPU: run every bundled shader over a
    /// known-bright source frame and read the pixels back — a shader
    /// whose pipeline fails, draws nothing, or outputs black is the
    /// exact "capture goes black" failure mode this guards.
    #[test]
    fn pipelines_draw_on_gpu() {
        let _gpu_guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
        let inst =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = block_on(inst.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("no wgpu adapter");
        let (device, queue) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("no wgpu device");

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let vs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(super::VS_WGSL.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;

        // 8x8 mid-tone source (a pure black or saturated frame could
        // legitimately zero out under edge/glow filters).
        let src_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut src_px = [0u8; 8 * 8 * 4];
        for (i, px) in src_px.chunks_exact_mut(4).enumerate() {
            // Varied bright-ish colors so masks/filters keep energy.
            px[0] = (90 + (i * 37) % 150) as u8;
            px[1] = (70 + (i * 53) % 160) as u8;
            px[2] = (60 + (i * 29) % 170) as u8;
            px[3] = 255;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &src_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &src_px,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(32),
                rows_per_image: Some(8),
            },
            src_tex.size(),
        );
        let src_view = src_tex.create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: std::mem::size_of::<super::Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &uniforms,
            0,
            bytemuck::bytes_of(&super::Uniforms {
                texture_size: [8.0, 8.0],
                input_size: [8.0, 8.0],
                output_size: [8.0, 8.0],
                frame_count: 60.0,
                frame_direction: 1.0,
                brightness: 1.0,
                saturation: 1.0,
                anr_origin: [0.0; 2],
                tint: [1.0; 4],
                dest: [0.0, 0.0, 8.0, 8.0],
                viewport: [8.0, 8.0],
                uv_off: [0.0, 0.0],
                uv_scale: [1.0, 1.0],
                fade: 1.0,
                anr_strength: 0.0,
            }),
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let mut failed = Vec::new();
        let dc = (super::DC_SMOOTH, super::DC_SMOOTH_FS);
        let sat = (super::SAT_SMOOTH, super::SAT_SMOOTH_FS);
        for (name, src) in super::EMBEDDED.iter().chain([&dc, &sat]) {
            let Some(wgsl) = super::translate(src) else {
                failed.push(format!("{name}: translate"));
                continue;
            };
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let fs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(wgsl.into()),
            });
            let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &vs,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &fs,
                    entry_point: Some("main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
            // A draw into a throwaway target — shader-compile errors
            // surface here, not at create_render_pipeline.
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 8,
                    height: 8,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = target.create_view(&Default::default());
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations::default(),
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&pipe);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            // Read the target back — a live pipeline still fails the
            // test if every output channel comes out zero.
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: (256 * 8) as u64,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &target,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(8),
                    },
                },
                target.size(),
            );
            queue.submit([enc.finish()]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            if let Some(err) = block_on(scope.pop()) {
                failed.push(format!("{name}: {err}"));
                continue;
            }
            let (tx, rx) = std::sync::mpsc::channel();
            readback.map_async(wgpu::MapMode::Read, .., move |r| {
                let _ = tx.send(r);
            });
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let dark = rx
                .recv()
                .ok()
                .and_then(|r| r.ok())
                .map(|_| {
                    let view = match readback.get_mapped_range(..) {
                        Ok(v) => v,
                        Err(_) => return true,
                    };
                    let data: &[u8] = &view;
                    // BGRA8 target, 256-byte rows — sample the first
                    // 32 bytes of each of the 8 rows for energy.
                    let max = data
                        .chunks_exact(256)
                        .take(8)
                        .flat_map(|row| row[..32].iter())
                        .copied()
                        .max()
                        .unwrap_or(0);
                    max <= 10
                })
                .unwrap_or(true);
            readback.unmap();
            if dark {
                failed.push(format!("{name}: all-black output"));
            }
        }
        assert!(failed.is_empty(), "GPU pipeline failures: {failed:?}");
    }

    /// Renders a standard preset over a uniform source with an optional crop
    /// into a `w`x`h` target and returns the BGRA pixels, row by row.
    fn render_embedded(name: &str, w: u32, h: u32, value: u8, crop: f32, brightness: f32) -> Vec<[u8; 4]> {
        render_split(name, w, h, value, crop, brightness, None)
    }

    fn render_split(name: &str, w: u32, h: u32, value: u8, crop: f32, brightness: f32, cut: Option<f32>) -> Vec<[u8; 4]> {
        let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = block_on(inst.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("no wgpu adapter");
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("no wgpu device");
        let entry = |binding, ty, visibility| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    wgpu::ShaderStages::VERTEX_FRAGMENT,
                ),
                entry(
                    1,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    wgpu::ShaderStages::FRAGMENT,
                ),
                entry(
                    2,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    wgpu::ShaderStages::FRAGMENT,
                ),
            ],
        });
        let src = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: 8, height: 8, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &src,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            // Match opaque capture uploads. The comparison pass uses real alpha blending.
            &[value, value, value, 255].repeat(8 * 8),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(32), rows_per_image: Some(8) },
            src.size(),
        );
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: std::mem::size_of::<super::Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (fw, fh) = (w as f32, h as f32);
        queue.write_buffer(
            &uniforms,
            0,
            bytemuck::bytes_of(&super::Uniforms {
                texture_size: [8.0, 8.0],
                input_size: [8.0, 8.0],
                output_size: [fw, fh],
                frame_count: 60.0,
                frame_direction: 1.0,
                brightness,
                saturation: 1.0,
                anr_origin: [0.0; 2],
                tint: [1.0; 4],
                dest: [0.0, 0.0, fw, fh],
                viewport: [fw, fh],
                uv_off: [crop; 2],
                uv_scale: [1.0 - 2.0 * crop; 2],
                fade: 1.0,
                anr_strength: 0.0,
            }),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let src_view = src.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&src_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let glsl = super::EMBEDDED.iter().find(|(n, _)| *n == name).expect("embedded shader").1;
        let fs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(super::translate(glsl).expect("translates").into()),
        });
        let vs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(super::VS_WGSL.into()),
        });
        let format = wgpu::TextureFormat::Bgra8Unorm;
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &vs,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &fs,
                entry_point: Some("main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let row = (w * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations::default(),
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let original = cut.map(|f| (super::CaptureShader::build_wgsl(
                &device, &bgl, &vs, format, super::PASSTHROUGH_FS, false).unwrap(), f));
            let cb = super::CapCallback {
                pipeline: std::sync::Arc::new(pipe), original, bind_group, uniforms,
                values: bytemuck::Zeroable::zeroed(), wait: None, history: None, draw_count: None,
            };
            cb.draw_region(&mut pass, [0, w as i32], [0, 0, w, h]);
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
            },
            target.size(),
        );
        queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let data = readback.get_mapped_range(..).unwrap();
        let mut px = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let o = (y * row + x * 4) as usize;
                px.push([data[o], data[o + 1], data[o + 2], data[o + 3]]);
            }
        }
        px
    }

    /// CRT_TV's dark border is equally wide on all four sides of a wide
    /// picture. It used to be shaped in stretched 0..1 coordinates, so
    /// on a 16:9-ish screen the top and bottom fell off over half the
    /// pixels the left and right did and looked cut off.
    #[test]
    fn crt_tv_border_is_even_on_every_side() {
        let _gpu_guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
        check_tube(480, 240, 0.0);
        check_tube(960, 720, 0.125);
        check_tube(1280, 720, 0.2);
    }

    fn check_tube(w: u32, h: u32, crop: f32) {
        let px = render_embedded("CRT_TV", w, h, 160, crop, 1.0);
        let luma = |x: u32, y: u32| {
            let p = px[(y * w + x) as usize];
            p[0] as f32 + p[1] as f32 + p[2] as f32
        };
        let centre = luma(w / 2, h / 2);
        assert!(centre > 60.0, "the picture shows: {centre}");
        // A grey field should have visible bright beams and dark gaps,
        // even at fractional pitches and with a cropped source.
        let rows = (h / 2..h / 2 + 16).map(|y| luma(w / 2, y) / 3.);
        let peak = rows.clone().fold(0.0, f32::max);
        let trough = rows.fold(255.0, f32::min);
        assert!(peak - trough > 30.0 && trough > 90.0, "beam range {trough}..{peak}");
        // Pixels from each edge (along the middle lines) until the
        // picture reaches a tenth of the centre's brightness.
        let lit = |v: f32| v > centre * 0.1;
        let left = (0..w).find(|&x| lit(luma(x, h / 2))).unwrap();
        let right = (0..w).find(|&x| lit(luma(w - 1 - x, h / 2))).unwrap();
        let top = (0..h).find(|&y| lit(luma(w / 2, y))).unwrap();
        let bottom = (0..h).find(|&y| lit(luma(w / 2, h - 1 - y))).unwrap();
        let sides = [left, right, top, bottom];
        let (lo, hi) = (*sides.iter().min().unwrap(), *sides.iter().max().unwrap());
        assert!(hi - lo <= 2, "border widths left/right/top/bottom = {sides:?}");
        assert!(lo >= 3, "there is a border: {sides:?}");
        let d = hi + (h.min(w) as f32 * 0.009) as u32;
        assert!(luma(d, d) < 1., "rounded corner");
        for rim in [luma(d, h/2), luma(w-1-d, h/2), luma(w/2, d), luma(w/2, h-1-d)] {
            assert!(rim > centre * 0.22 && rim < centre * 0.88, "translucent rim {rim}/{centre}");
        }
    }

    #[test]
    fn hdr_preserves_black_and_arcade_alternates_neutral_rows() {
        let _gpu_guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
        let black = render_embedded("HDR_Pop", 80, 60, 0, 0., 1.);
        assert!(black.iter().all(|p| p[..3] == [0, 0, 0]));
        let tube = render_embedded("CRT_TV", 960, 720, 0, 0.125, 1.);
        assert!(tube.iter().all(|p| p[..3] == [0, 0, 0]), "glass must never add light");
        let bars = render_embedded("Scanline_Arcade", 320, 240, 160, 0.125, 0.5);
        assert!(bars.iter().all(|p| p[0] == p[1] && p[1] == p[2]));
        let bright = bars[120 * 320 + 160][0];
        let dim = bars[121 * 320 + 160][0];
        assert!((85..=90).contains(&bright), "apply brightness once, got {bright}");
        assert!(bright.abs_diff(dim) >= 15, "alternating scanlines {bright} / {dim}");
    }

    #[test]
    fn comparison_matches_both_full_frame_outputs_pixel_for_pixel() {
        let _gpu_guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
        let draw = |cut| render_split("CRT_TV", 321, 240, 160, 0.125, 0.5, cut);
        let full = draw(None);
        let original = draw(Some(1.));
        assert_ne!(original, full);
        assert!(original.iter().all(|p| p[0].abs_diff(80) <= 1));
        assert_eq!(draw(Some(0.)), full);
        let split = draw(Some(0.37));
        for (i, pixel) in split.iter().enumerate() {
            let expected = if i % 321 < 119 { original[i] } else { full[i] };
            assert_eq!(*pixel, expected, "pixel {i}");
        }
    }

    /// The PSX host-GPU path feeds the named-shader pipelines through
    /// `callback_tex` + `view_bind_group` — regression for "the
    /// overlay-shader combobox does nothing on PSX" (its scanout used
    /// to bypass cap_shader entirely). The callback must carry the
    /// real texture dims for tap math while `input_size` stays the
    /// shown crop, and the uv window maps the crop inside it.
    #[test]
    fn callback_tex_maps_crop_into_texture() {
        let _gpu_guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
        let inst =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = block_on(inst.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("no wgpu adapter");
        let (device, queue) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("no wgpu device");
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let renderer =
            eframe::egui_wgpu::Renderer::new(&device, format, Default::default());
        let rs = eframe::egui_wgpu::RenderState {
            adapter: adapter.clone(),
            available_adapters: vec![adapter],
            instance: inst,
            device: device.clone(),
            queue: queue.clone(),
            target_format: format,
            renderer: std::sync::Arc::new(eframe::epaint::mutex::RwLock::new(renderer)),
        };
        let mut cs = super::CaptureShader::new(&rs);
        // An arbitrary texture standing in for the PSX scaled target.
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 256,
                height: 128,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let bg = cs.view_bind_group(&view);
        let dest = super::Rect::from_min_max(
            eframe::egui::pos2(10.0, 20.0),
            eframe::egui::pos2(110.0, 120.0),
        );
        let uv = super::Rect::from_min_max(
            eframe::egui::pos2(0.25, 0.5),
            eframe::egui::pos2(0.75, 1.0),
        );
        let cb = cs
            .callback_tex(
                "",
                dest,
                uv,
                1.0,
                [64, 64],
                [256, 128],
                42.0,
                1.0,
                bg,
                (1.0, 1.0, [1.0; 4]),
            )
            .expect("callback_tex must produce a callback");
        assert_eq!(cb.values.texture_size, [256.0, 128.0]);
        assert_eq!(cb.values.input_size, [64.0, 64.0]);
        assert_eq!(cb.values.uv_off, [0.25, 0.5]);
        assert_eq!(cb.values.uv_scale, [0.5, 0.5]);
        let mut cb = cb;
        assert!(!cs.compare(&mut cb, "", Some(0.5)));
        assert!(!cs.compare(&mut cb, "CRT_TV", Some(0.5)), "passthrough is not the selected shader");
        assert!(cb.original.is_none());
    }
}

#[cfg(test)]
#[path = "display_bench.rs"]
mod display_bench;

#[cfg(test)]
#[path = "nr_bench.rs"]
pub(super) mod nr_bench;
