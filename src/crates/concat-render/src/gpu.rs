// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The wgpu compositor.
//!
//! The one implementation of [`Compositor`](crate::Compositor). Layers are
//! uploaded as textures, drawn as transformed quads into an offscreen
//! target, and read back as a [`Frame`] or handed on as a texture.
//!
//! - Everything is drawn in half floats (`WORK`, `Rgba16Float`), in light:
//!   extended linear Rec. 709, 1.0 the white of an SDR picture (203 nits).
//!   A frame is converted into it on the GPU as it is uploaded, and the
//!   finished frame out of it once, at the end (`resolve`): as it is for an
//!   SDR timeline, rolled off by BT.2390 for an HDR one on an SDR screen.
//!   An HDR clip is conformed to SDR as it uploads for an SDR timeline, and
//!   keeps its light above white for an HDR one (`FramePlan::output`).
//!   An OpenGL ES device that cannot draw into half floats draws in eight
//!   bits with the sRGB curve instead (`WORK_FALLBACK`).
//! - Layer quads are sampled bilinearly with clamp-to-edge, as the tests'
//!   CPU oracle (`crate::reference`) does.
//!
//! Construction is fallible: [`WgpuCompositor::new`] takes the machine's GPU,
//! or its software adapter where it has none (WARP on Windows, lavapipe on
//! Linux), and a machine with neither gets `None`, which the caller reports.
//! Never panic over a missing GPU.
//!
//! Two outputs. [`Compositor::composite`] reads the frame back for the
//! encoder. [`WgpuCompositor::composite_texture`] leaves it on the GPU as a
//! texture the window can show directly - when the compositor was built on
//! the window's own device with [`WgpuCompositor::with_device`], that is the
//! monitor with no copy anywhere.

use std::collections::HashMap;

use concat_core::frame::Frame;
use concat_core::mask::{MaskStack, MaskUniform, StackUniform};

/// What the mask pass's pipeline is cached under.
const MASK_STACK_KEY: &str = "concat.mask-stack/1";
use concat_core::shader::{Lut, RevealMap, ShaderPass, TransitionPass};
use concat_core::timeline::Blend;

use crate::compositor::Compositor;
use crate::plan::{FramePlan, Geometry, PlannedLayer, PlannedTreatment, Shading};

/// Bytes per row must be a multiple of this for a texture-to-buffer copy.
const ROW_ALIGN: usize = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;

/// One vertex of a layer quad: clip-space position, the texel it samples,
/// and everything that weighs the pixel riding along - the opacity, the
/// fades folded into a scale and an offset of the colour, the wipes as
/// two edges, and where on the picture the pixel is - so no uniforms are
/// needed and one draw call is one layer.
#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    position: [f32; 2],
    uv: [f32; 2],
    opacity: f32,
    scale: f32,
    offset: [f32; 3],
    edges: [f32; 2],
    /// `0..1` across the picture as it is seen: what the mask is sampled
    /// at and what the wipes measure.
    pic: [f32; 2],
    /// The layer's shape mask, packed; see `MaskUniform` and `MASK_WGSL`.
    shape_a: [f32; 4],
    shape_b: [f32; 4],
    shape_c: [f32; 4],
}

/// Vertex data as raw bytes. `Vertex` is `repr(C)` and all `f32`, so its byte
/// representation is well-defined; this avoids pulling in bytemuck.
fn as_bytes(vertices: &[Vertex]) -> &[u8] {
    // SAFETY: Vertex is repr(C) with only f32 fields - no padding, no
    // invalid bit patterns, alignment of u8 is 1.
    unsafe {
        std::slice::from_raw_parts(
            vertices.as_ptr().cast::<u8>(),
            std::mem::size_of_val(vertices),
        )
    }
}

/// A layer's shape mask, per fragment: `concat_core::mask::coverage` line
/// for line, which the CPU reference calls and the tests hold this to.
/// `a` is the shape's code, the invert, the feather band and the corner
/// radius; `b` the centre and the half box; `c` the turn's cosine and sine
/// and the picture's sides over its shorter one.
const MASK_WGSL: &str = r#"
fn mask_sign(value: f32) -> f32 {
    return select(select(0.0, -1.0, value < 0.0), 1.0, value > 0.0);
}

fn mask_ellipse(p: vec2<f32>, r: vec2<f32>) -> f32 {
    let k0 = length(p / r);
    let k1 = length(p / (r * r));
    if (k1 <= 1e-9) {
        return -min(r.x, r.y);
    }
    return k0 * (k0 - 1.0) / k1;
}

fn mask_box(p: vec2<f32>, half: vec2<f32>, radius: f32) -> f32 {
    let q = abs(p) - half + vec2<f32>(radius, radius);
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

fn mask_heart(p: vec2<f32>) -> f32 {
    let x = abs(p.x);
    let y = p.y;
    if (y + x > 1.0) {
        return length(vec2<f32>(x - 0.25, y - 0.75)) - sqrt(2.0) / 4.0;
    }
    let m = max(x + y, 0.0) * 0.5;
    let a = vec2<f32>(x, y - 1.0);
    let b = vec2<f32>(x - m, y - m);
    return sqrt(min(dot(a, a), dot(b, b))) * mask_sign(x - y);
}

fn mask_star(x: f32, y: f32) -> f32 {
    let k1 = vec2<f32>(0.809017, -0.58778524);
    let k2 = vec2<f32>(-0.809017, -0.58778524);
    let inner = 0.45;
    var p = vec2<f32>(abs(x), y);
    p = p - max(dot(k1, p), 0.0) * 2.0 * k1;
    p = p - max(dot(k2, p), 0.0) * 2.0 * k2;
    p.x = abs(p.x);
    p.y = p.y - 1.0;
    let ba = vec2<f32>(inner * -k1.y, inner * k1.x - 1.0);
    let h = clamp(dot(p, ba) / dot(ba, ba), 0.0, 1.0);
    return length(p - ba * h) * mask_sign(p.y * ba.x - p.x * ba.y);
}

fn mask_distance(code: f32, p: vec2<f32>, half: vec2<f32>, radius: f32) -> f32 {
    let shape = i32(round(code));
    if (shape == 1) {
        return p.y;
    }
    if (shape == 2) {
        return abs(p.y) - half.y;
    }
    if (shape == 3) {
        return mask_ellipse(p, half);
    }
    if (shape == 4) {
        return mask_box(p, half, radius);
    }
    if (shape == 5) {
        let side = 0.6035534;
        let mid = 0.5517767;
        let q = vec2<f32>(p.x / half.x * side, mid - p.y / half.y * mid);
        return mask_heart(q) * min(half.x / side, half.y / mid);
    }
    if (shape == 6) {
        return mask_star(p.x / half.x, -p.y / half.y) * min(half.x, half.y);
    }
    return -1.0;
}

fn mask_coverage(a: vec4<f32>, b: vec4<f32>, c: vec4<f32>, pic: vec2<f32>) -> f32 {
    return mask_coverage_grown(a, b, c, pic, 0.0);
}

fn mask_coverage_grown(a: vec4<f32>, b: vec4<f32>, c: vec4<f32>, pic: vec2<f32>, grow: f32) -> f32 {
    if (a.x < 0.5) {
        return 1.0;
    }
    let dx = (pic.x - 0.5 - b.x) * c.z;
    let dy = (pic.y - 0.5 - b.y) * c.w;
    let p = vec2<f32>(dx * c.x + dy * c.y, -dx * c.y + dy * c.x);
    let d = mask_distance(a.x, p, b.zw, a.w) - grow;
    let kept = 1.0 - smoothstep(-a.z * 0.5, a.z * 0.5, d);
    return select(kept, 1.0 - kept, a.y > 0.5);
}
"#;

/// A clip's masks drawn into its matte: `concat_core::mask::stack_coverage`
/// line for line, multiplied with the matte it is given (a cutout's, or
/// the one white pixel), its coverage in alpha. The layer's draw samples
/// it as it samples any matte. Bound like an effect pass - the layer at
/// group 0, the frame block and `Params` at group 1 - so it compiles and
/// draws through the same pipeline cache.
const MASK_STACK_WGSL: &str = r#"
struct Frame {
    @align(16) size: vec2<f32>,
    time: f32,
    intensity: f32,
    clip_time: f32,
}

struct Params {
    header: vec4<f32>,
    masks: array<vec4<f32>, 32>,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(1) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(1) var<uniform> params: Params;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
    let x = f32(i32(index & 1u) * 4 - 1);
    let y = f32(i32(index >> 1u) * 4 - 1);
    var out: VsOut;
    out.position = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, 1.0 - (y + 1.0) * 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let matte = textureSampleLevel(source, source_sampler, in.uv, 0.0).a;
    let count = i32(round(params.header.x));
    var kept = 1.0;
    if (count > 0 && i32(round(params.masks[3].x)) == 1) {
        kept = 0.0;
    }
    for (var i = 0; i < 8; i = i + 1) {
        if (i >= count) {
            break;
        }
        let a = params.masks[i * 4];
        let b = params.masks[i * 4 + 1];
        let c = params.masks[i * 4 + 2];
        let d = params.masks[i * 4 + 3];
        let k = mask_coverage_grown(a, b, c, in.uv, d.z);
        let covered = k * d.y;
        let mode = i32(round(d.x));
        if (mode == 1) {
            kept = kept + covered - kept * covered;
        } else if (mode == 2) {
            kept = kept * (1.0 - covered);
        } else if (mode == 3) {
            kept = kept * (1.0 - d.y + k * d.y);
        }
    }
    return vec4<f32>(1.0, 1.0, 1.0, matte * kept);
}
"#;

const SHADER: &str = r#"
struct VsIn {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) opacity: f32,
    @location(3) scale: f32,
    @location(4) offset: vec3<f32>,
    @location(5) edges: vec2<f32>,
    @location(6) pic: vec2<f32>,
    @location(7) shape_a: vec4<f32>,
    @location(8) shape_b: vec4<f32>,
    @location(9) shape_c: vec4<f32>,
}

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) opacity: f32,
    @location(2) scale: f32,
    @location(3) offset: vec3<f32>,
    @location(4) edges: vec2<f32>,
    @location(5) pic: vec2<f32>,
    @location(6) @interpolate(flat) shape_a: vec4<f32>,
    @location(7) @interpolate(flat) shape_b: vec4<f32>,
    @location(8) @interpolate(flat) shape_c: vec4<f32>,
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.position = vec4<f32>(in.position, 0.0, 1.0);
    out.uv = in.uv;
    out.opacity = in.opacity;
    out.scale = in.scale;
    out.offset = in.offset;
    out.edges = in.edges;
    out.pic = in.pic;
    out.shape_a = in.shape_a;
    out.shape_b = in.shape_b;
    out.shape_c = in.shape_c;
    return out;
}

@group(0) @binding(0) var layer_texture: texture_2d<f32>;
@group(0) @binding(1) var layer_sampler: sampler;
@group(1) @binding(0) var mask_texture: texture_2d<f32>;
@group(1) @binding(1) var mask_sampler: sampler;
// The ground as it stood before this layer, for the two blends that need
// to see it; bound only for their pipelines.
@group(2) @binding(0) var ground_texture: texture_2d<f32>;
@group(2) @binding(1) var ground_sampler: sampler;

// The layer's straight colour and its alpha at this fragment, before any
// blend: the same lines the CPU reference computes.
fn shade(in: VsOut) -> vec4<f32> {
    let colour = textureSample(layer_texture, layer_sampler, in.uv);
    let mask = textureSample(mask_texture, mask_sampler, in.pic);
    // The wipes: a pixel past the moving edge is not drawn at all.
    let kept = select(0.0, 1.0, in.pic.x < in.edges.x && in.pic.x >= in.edges.y);
    // The shape mask, multiplied in with the matte, the wipes and the rest.
    let shaped = mask_coverage(in.shape_a, in.shape_b, in.shape_c, in.pic);
    let alpha = colour.a * in.opacity * mask.a * kept * shaped;
    // The fades: the colour scaled and offset.
    let shaded = colour.rgb * in.scale + in.offset;
    return vec4<f32>(shaded, alpha);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let s = shade(in);
    // Premultiplied output; the pipeline blends ONE / ONE_MINUS_SRC_ALPHA,
    // which together is the same source-over the CPU path computes.
    return vec4<f32>(s.rgb * s.a, s.a);
}

fn ground_at(position: vec4<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(ground_texture));
    return textureSample(ground_texture, ground_sampler, position.xy / size).rgb;
}

// Lighten and Darken weigh the lighter (darker) of the layer and the
// ground in by the layer's alpha - a white layer at 30 % over mid grey
// lightens it 30 % of the way to white - which no fixed-function blend
// expresses. The ground is a copy taken just before this draw; the
// result is premultiplied and blended source-over, so what lands is
// max(colour, ground) * alpha + ground * (1 - alpha), the CPU's own line.
@fragment
fn fs_lighten(in: VsOut) -> @location(0) vec4<f32> {
    let s = shade(in);
    return vec4<f32>(max(s.rgb, ground_at(in.position)) * s.a, s.a);
}

@fragment
fn fs_darken(in: VsOut) -> @location(0) vec4<f32> {
    let s = shade(in);
    return vec4<f32>(min(s.rgb, ground_at(in.position)) * s.a, s.a);
}
"#;

/// The format everything is drawn in: half floats a channel, so a stack
/// of layers and effects keeps its precision, and later its light above
/// one, between the upload and the one conversion to eight bits at the
/// end (see `resolve`). Uploaded frames are converted into it on the GPU
/// as they arrive (see `upload`).
const WORK: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// What a texture in the pool costs a pixel, in [`WORK`].
const WORK_BYTES: u64 = 8;

/// The working format on a device that cannot draw and blend into
/// [`WORK`]: an OpenGL ES phone without half-float colour buffers. Eight
/// bits stored with the sRGB curve and read back into linear light, so a
/// blend is still done in light and the shadows do not band as linear
/// eight bits would. What it loses is what half floats add: light above
/// one and colours outside Rec. 709 are clipped where they are drawn.
const WORK_FALLBACK: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Whether the person, the setting or a start after a failure asked for
/// software: CONCAT_GPU=software. On a desktop that is no GPU device for
/// anything - the window, the compositor, the cards, the exports, the
/// speech and vision models - which each ask here or read the variable
/// the same way.
pub fn software_asked() -> bool {
    std::env::var("CONCAT_GPU").is_ok_and(|value| value.trim().eq_ignore_ascii_case("software"))
}

/// The longest the compositor waits on its device for one frame, or for
/// anything else it waits on, before it takes the device for hung. A frame
/// that has not finished in this long is not going to: an 8 GB card that
/// has run out of memory under the window, the decoder and the encoder
/// sat in an unbounded wait and the export never moved again (#297). The
/// compositor is dead from then on, and the export goes on with a fresh
/// device or ends with an error. Thirty seconds is far past the slowest
/// frame a software adapter draws at 8K.
pub const DEVICE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The longest one look at the device lasts while a wait goes on. A wait
/// holds the device's lock for as long as it blocks, and presenting the
/// window's frame takes that lock outright: one wait of thirty seconds on
/// a frame that never finished - an effect card, an export's frame on the
/// window's device - held the window's next frame, and its whole thread,
/// for all thirty (#994). Waited in looks this short, the window's present
/// gets in between them, and a hung device costs the window a few
/// milliseconds a frame rather than its thread.
const WAIT_SLICE: std::time::Duration = std::time::Duration::from_millis(4);

/// How long a frame may be waited for before the [`HangWatch`] is told it
/// is overdue. Far past any frame a working device draws, and well short
/// of how long a person whose machine has frozen waits before holding the
/// power button.
pub const OVERDUE: std::time::Duration = std::time::Duration::from_secs(5);

/// Told of frames a device is slow to finish, so that one it never
/// finished is known on the next start - even when this process does not
/// live to say so, which is how a device that hangs the whole machine
/// ends a run (#994). See [`watch_hangs`].
pub trait HangWatch: Send + Sync {
    /// A frame on `adapter` has been waited for past [`OVERDUE`] (`begun`),
    /// or that wait has ended, whichever way (`!begun`). Each begun is
    /// followed by one end on the same thread, if the process lives.
    fn overdue(&self, adapter: &str, begun: bool);
    /// A frame on `adapter` never finished, and the device is given up:
    /// not within [`DEVICE_WAIT`], or the system `reset` the card under
    /// it - which another program's work may have caused, and the machine
    /// lived through. Never for a software adapter.
    fn hung(&self, adapter: &str, reset: bool);
}

static HANG_WATCH: std::sync::OnceLock<Box<dyn HangWatch>> = std::sync::OnceLock::new();

/// Makes `watch` the one every compositor in this process tells of frames
/// it waits too long for. The first call wins; none in the tests, the
/// command line and the API's own processes, which then keep no record.
pub fn watch_hangs(watch: Box<dyn HangWatch>) {
    let _ = HANG_WATCH.set(watch);
}

/// Adapters a frame never finished on in this process, by name and API;
/// see [`WgpuCompositor::hung_up`].
static HUNG: std::sync::Mutex<Vec<(String, wgpu::Backend)>> = std::sync::Mutex::new(Vec::new());

/// Whether a frame never finished on `adapter` in this process.
fn hung_in_this_run(adapter: &wgpu::AdapterInfo) -> bool {
    HUNG.lock().is_ok_and(|hung| {
        hung.iter()
            .any(|(name, backend)| *name == adapter.name && *backend == adapter.backend)
    })
}

/// What [`HangWatch::overdue`] was told began, told it ended when dropped.
struct Overdue<'a>(&'a str);

impl Drop for Overdue<'_> {
    fn drop(&mut self) {
        if let Some(watch) = HANG_WATCH.get() {
            watch.overdue(self.0, false);
        }
    }
}

/// The instance flags every device Concat opens is made with: wgpu's
/// defaults less indirect-call validation, which builds a compute pipeline
/// as each device opens to check indirect draws Concat never makes. On an
/// Intel Iris Pro Mac that pipeline met an internal compiler error, and on
/// a GCN Radeon under OpenCore Legacy Patcher a `-std=metal3.2` the
/// compiler refused; either way the device was lost as it opened and no
/// window ever came up (#600, #423). `WGPU_VALIDATION_INDIRECT_CALL=1`
/// turns it back on.
pub fn instance_flags() -> wgpu::InstanceFlags {
    (wgpu::InstanceFlags::default() - wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL).with_env()
}

/// The flags a rung's instance is made with: [`instance_flags`], and on
/// Windows' software renderer (WARP) shaders compiled without the
/// compiler's optimisations. Optimised, one of the compositor's shaders
/// made WARP remove the device on the first frame it drew, every time,
/// in every build that ships - the tests, built for debugging, compile
/// unoptimised and never saw it. CI's runner, which has no GPU, showed it:
/// with calls into the device one thread at a time, the debug layer,
/// hardware coding and logging each tried on and off, the export drew on
/// WARP only when the shaders were left unoptimised (#824). WARP compiles
/// every shader again for the CPU with its own optimiser, so little is
/// lost. `CONCAT_WARP_SHADERS=optimised`
/// compiles them as on a GPU, for CI's runs that look for the shader.
fn rung_flags(software: bool) -> wgpu::InstanceFlags {
    let flags = instance_flags();
    if cfg!(windows) && software && !warp_shaders_optimised() {
        flags | wgpu::InstanceFlags::DEBUG
    } else {
        flags
    }
}

/// The wgpu instance a device on `rung` is asked of: its APIs, its flags
/// ([`rung_flags`]), the memory budget, and FXC for DX12's shaders.
pub(crate) fn instance_for(rung: Rung) -> wgpu::Instance {
    let mut descriptor = wgpu::InstanceDescriptor {
        backends: rung.backends,
        flags: rung_flags(rung.software),
        memory_budget_thresholds: memory_budget(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    };
    // FXC, never wgpu's default `Auto`: Concat ships no dxcompiler.dll,
    // so `Auto` loads whichever one Windows finds on PATH - Obsidian's or
    // another Electron app's - and a build that does not match wgpu, or
    // needs instructions the CPU lacks, kills the process at the first
    // shader (0xc000001d). FXC is in System32 and is what every machine
    // without a stray DXC already compiles with (#418). WGPU_DX12_COMPILER
    // still picks another, for trying DXC on a real GPU (#297).
    descriptor.backend_options.dx12.shader_compiler =
        wgpu::Dx12Compiler::from_env().unwrap_or(wgpu::Dx12Compiler::Fxc);
    wgpu::Instance::new(descriptor)
}

/// Whether `CONCAT_WARP_SHADERS=optimised` asks for WARP's shaders to be
/// compiled as a GPU's are; see [`rung_flags`].
fn warp_shaders_optimised() -> bool {
    std::env::var("CONCAT_WARP_SHADERS").is_ok_and(|value| {
        let value = value.trim();
        value.eq_ignore_ascii_case("optimised") || value.eq_ignore_ascii_case("optimized")
    })
}

/// How near its memory budget a device lets Concat go, as Firefox ships it
/// to every Windows user of WebGPU: past 95% a texture or buffer is refused
/// with an out-of-memory error, which a composite catches and an export
/// answers on the next device; past 99% the device is lost, which the
/// export answers the same way. Without them an 8 GB card shared by the
/// window, the decoders and an export at 4K lost its device in the driver
/// (#223) or hung with no loss reported at all (#297). Only Direct3D 12
/// and Vulkan read them, and on Vulkan as Concat's copy of wgpu-hal reads
/// them: a buffer the CPU writes is gated on the heap it will land in, not
/// the BAR it would prefer, and the BAR is left out of the loss gate (see
/// `crate::memory` and src/patches/README.md). Every device says the
/// figures they read as it opens and at its first refusal.
pub const MEMORY_BUDGET: wgpu::MemoryBudgetThresholds = wgpu::MemoryBudgetThresholds {
    for_resource_creation: Some(95),
    for_device_loss: Some(99),
};

/// The budget every device is opened with: [`MEMORY_BUDGET`], unless
/// `CONCAT_GPU_BUDGET` says otherwise. The published gates refused a
/// buffer of a few hundred bytes on a nearly idle NVIDIA card on Linux,
/// over the spent budget of its BAR, which the allocator would have gone
/// past into system memory; the device was lost, the next would not open
/// and an export sat at 0% (#746). Patched, that no longer happens, and
/// this stays the way round any gate that still does harm. `off` (or `none`, `0`)
/// lifts both and leaves out-of-memory to the driver, which the device-loss
/// recovery answers as before; a number from 1 to 99 moves the creation
/// gate there, the loss gate four points above it. Read once, and said in
/// the log when it changes anything.
pub fn memory_budget() -> wgpu::MemoryBudgetThresholds {
    static BUDGET: std::sync::OnceLock<wgpu::MemoryBudgetThresholds> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        let Ok(raw) = std::env::var("CONCAT_GPU_BUDGET") else {
            return MEMORY_BUDGET;
        };
        let budget = parse_budget(&raw);
        match budget {
            Some(budget) => log::warn!(
                "CONCAT_GPU_BUDGET={raw}: creation gate {:?}, loss gate {:?}",
                budget.for_resource_creation,
                budget.for_device_loss
            ),
            None => log::warn!("CONCAT_GPU_BUDGET={raw} is neither off nor 1-99; ignored"),
        }
        budget.unwrap_or(MEMORY_BUDGET)
    })
}

/// `CONCAT_GPU_BUDGET`'s value as gates, or `None` for one that is not.
fn parse_budget(raw: &str) -> Option<wgpu::MemoryBudgetThresholds> {
    let raw = raw.trim();
    if ["off", "none", "0"]
        .iter()
        .any(|off| raw.eq_ignore_ascii_case(off))
    {
        return Some(wgpu::MemoryBudgetThresholds {
            for_resource_creation: None,
            for_device_loss: None,
        });
    }
    let percent: u8 = raw.trim_end_matches('%').parse().ok()?;
    (1..=99)
        .contains(&percent)
        .then(|| wgpu::MemoryBudgetThresholds {
            for_resource_creation: Some(percent),
            for_device_loss: Some(percent.saturating_add(4).min(99)),
        })
}

/// A picture copied texel for texel into a target of the same size, through
/// the colour conversion at each end of the working space: an uploaded
/// frame into it (`fs_upload`), and a finished frame out of it into the
/// eight bits a screen and an encoder take (`fs_resolve`). A triangle that
/// covers the target, and a load at each fragment's own texel, so nothing
/// is filtered on the way.
///
/// The working space is linear light on Rec. 709 primaries, extended: a
/// value may be negative (a colour outside Rec. 709, as a Rec. 2020 source
/// has) or above one (a highlight), with 1.0 the white of an SDR picture
/// (203 nits, ITU-R BT.2408) - the layout Windows calls scRGB and Apple's
/// EDR extended linear sRGB. Blending and every fade then behave as light
/// does. Rec. 709 primaries rather than Rec. 2020's because the store is
/// half floats: in a basis the picture is not in, a primary leaks a few
/// ten-thousandths into its neighbours, and the output's 1/2.4 power makes
/// that a visible tint in the shadows. An eight-bit frame is gamma-encoded
/// Rec. 709, taken as BT.1886's 2.4 gamma; the resolve undoes exactly what
/// the upload did, so a picture with nothing on it comes out as it went in.
const COPY_SHADER: &str = r#"
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var picture_sampler: sampler;

@vertex
fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_upload(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = textureLoad(picture, vec2<i32>(at.xy), 0);
    return vec4<f32>(pow(max(colour.rgb, vec3<f32>(0.0)), vec3<f32>(2.4)), colour.a);
}

@fragment
fn fs_resolve(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = textureLoad(picture, vec2<i32>(at.xy), 0);
    let clipped = clamp(colour.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(pow(clipped, vec3<f32>(1.0 / 2.4)), colour.a);
}

// An HDR file: the light on Rec. 2020's primaries, encoded HLG or PQ, and
// handed back as sixteen-bit integers for the encoder, opaque.
fn to_2020(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(vec3<f32>(0.627403896, 0.329283039, 0.043313065), rgb),
        dot(vec3<f32>(0.069097289, 0.919540395, 0.011362316), rgb),
        dot(vec3<f32>(0.016391439, 0.088013308, 0.895595253), rgb),
    );
}

fn deep_out(signal: vec3<f32>) -> vec4<u32> {
    let clipped = clamp(signal, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<u32>(vec3<u32>(round(clipped * 65535.0)), 65535u);
}

// BT.2100's HLG for a 1000-nit display, the inverse of the upload's: the
// display's light back to the scene's through the inverse OOTF (a system
// gamma of 1.2), then ARIB STD-B67's OETF - which puts SDR white, 203 nits,
// at 75 % of the signal.
@fragment
fn fs_resolve_hlg(@builtin(position) at: vec4<f32>) -> @location(0) vec4<u32> {
    let colour = textureLoad(picture, vec2<i32>(at.xy), 0);
    let nits = max(to_2020(colour.rgb), vec3<f32>(0.0)) * 203.0;
    let yd = max(dot(nits, vec3<f32>(0.2627, 0.6780, 0.0593)), 1e-6);
    let scene = clamp(nits / 1000.0 * pow(yd / 1000.0, -0.2 / 1.2), vec3<f32>(0.0), vec3<f32>(1.0));
    let a = 0.17883277;
    let b = 0.28466892;
    let c = 0.55991073;
    let low = sqrt(3.0 * scene);
    let high = a * log(max(12.0 * scene - b, vec3<f32>(1e-6))) + c;
    return deep_out(select(high, low, scene <= vec3<f32>(1.0 / 12.0)));
}

// SMPTE ST 2084, the light in nits as the signal.
@fragment
fn fs_resolve_pq(@builtin(position) at: vec4<f32>) -> @location(0) vec4<u32> {
    let colour = textureLoad(picture, vec2<i32>(at.xy), 0);
    let nits = max(to_2020(colour.rgb), vec3<f32>(0.0)) * 203.0;
    return deep_out(vec3<f32>(pq_signal(nits.r), pq_signal(nits.g), pq_signal(nits.b)));
}

// An HDR timeline for an SDR screen: its light rolled off by BT.2390 as an
// HDR clip's is on an SDR timeline - the same maths, so a lone clip looks
// the same on either - then encoded as SDR is.
@fragment
fn fs_resolve_tone_mapped(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = textureLoad(picture, vec2<i32>(at.xy), 0);
    let light = to_sdr(colour.rgb * 203.0) / 203.0;
    let clipped = clamp(light, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(pow(clipped, vec3<f32>(1.0 / 2.4)), colour.a);
}

// A ten-bit SDR file: the eight-bit resolve's gamma, handed back as
// sixteen-bit integers, so the file's two lower bits are filled from the
// working space rather than left empty. The second rolls an HDR timeline
// off first, as `fs_resolve_tone_mapped` does. Opaque, as the files that
// take them are.
@fragment
fn fs_resolve_deep_sdr(@builtin(position) at: vec4<f32>) -> @location(0) vec4<u32> {
    let colour = textureLoad(picture, vec2<i32>(at.xy), 0);
    let clipped = clamp(colour.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    return deep_out(pow(clipped, vec3<f32>(1.0 / 2.4)));
}

@fragment
fn fs_resolve_deep_sdr_tone_mapped(@builtin(position) at: vec4<f32>) -> @location(0) vec4<u32> {
    let colour = textureLoad(picture, vec2<i32>(at.xy), 0);
    let light = to_sdr(colour.rgb * 203.0) / 203.0;
    let clipped = clamp(light, vec3<f32>(0.0), vec3<f32>(1.0));
    return deep_out(pow(clipped, vec3<f32>(1.0 / 2.4)));
}

// A frame on a canvas that lets something show through (#456): the working
// space holds it premultiplied, and a file that keeps alpha takes it
// straight, so the light is divided out of its coverage before the gamma.
// Nothing covers a texel of alpha zero, which comes out clear black.
fn unpremultiplied(colour: vec4<f32>) -> vec4<f32> {
    if (colour.a <= 0.0) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(colour.rgb / colour.a, min(colour.a, 1.0));
}

@fragment
fn fs_resolve_straight(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = unpremultiplied(textureLoad(picture, vec2<i32>(at.xy), 0));
    let clipped = clamp(colour.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(pow(clipped, vec3<f32>(1.0 / 2.4)), colour.a);
}

@fragment
fn fs_resolve_tone_mapped_straight(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = unpremultiplied(textureLoad(picture, vec2<i32>(at.xy), 0));
    let light = to_sdr(colour.rgb * 203.0) / 203.0;
    let clipped = clamp(light, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(pow(clipped, vec3<f32>(1.0 / 2.4)), colour.a);
}
"#;

/// SMPTE ST 2084 and BT.2390's roll-off, which the deep upload and the
/// resolve both reach for: appended to each of their modules.
const TONE_MAP: &str = r#"
// SMPTE ST 2084: a signal to nits, and back.
const PQ_M1: f32 = 0.1593017578125;
const PQ_M2: f32 = 78.84375;
const PQ_C1: f32 = 0.8359375;
const PQ_C2: f32 = 18.8515625;
const PQ_C3: f32 = 18.6875;

fn pq_nits(signal: vec3<f32>) -> vec3<f32> {
    let e = pow(clamp(signal, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / PQ_M2));
    let y = pow(max(e - PQ_C1, vec3<f32>(0.0)) / (PQ_C2 - PQ_C3 * e), vec3<f32>(1.0 / PQ_M1));
    return y * 10000.0;
}

fn pq_signal(nits: f32) -> f32 {
    let y = pow(clamp(nits / 10000.0, 0.0, 1.0), PQ_M1);
    return pow((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y), PQ_M2);
}

// BT.2390's EETF from a 1000-nit master to SDR white (203 nits), on the
// brightest channel, the colour scaled with it.
fn to_sdr(nits: vec3<f32>) -> vec3<f32> {
    let peak = max(nits.r, max(nits.g, nits.b));
    if (peak <= 0.0) {
        return nits;
    }
    let master = pq_signal(1000.0);
    let e1 = pq_signal(peak) / master;
    let top = pq_signal(203.0) / master;
    let knee = 1.5 * top - 0.5;
    var e2 = e1;
    if (e1 > knee) {
        let t = (min(e1, 1.0) - knee) / (1.0 - knee);
        let t2 = t * t;
        let t3 = t2 * t;
        e2 = (2.0 * t3 - 3.0 * t2 + 1.0) * knee
            + (t3 - 2.0 * t2 + t) * (1.0 - knee)
            + (-2.0 * t3 + 3.0 * t2) * top;
    }
    let mapped = pq_nits(vec3<f32>(e2 * master)).r;
    return nits * (mapped / peak);
}
"#;

/// A finished frame out of the working space into the encoder's own YUV:
/// the resolve's light (`fs_resolve`, or `fs_resolve_tone_mapped` for an
/// HDR timeline into an SDR file) put through BT.709's coefficients into
/// eight-bit levels in the stream's range, a plane at a time. The chroma
/// is of each two by two block's colour. Follows `COPY_SHADER` and
/// `TONE_MAP`; `yuv_shader` sets the two constants.
const YUV_SHADER: &str = r#"
fn encoded_at(texel: vec2<i32>) -> vec3<f32> {
    var light = textureLoad(picture, texel, 0).rgb;
    if (TONE_MAPPED) {
        light = to_sdr(light * 203.0) / 203.0;
    }
    return pow(clamp(light, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.4));
}

fn luma_of(rgb: vec3<f32>) -> f32 {
    return dot(vec3<f32>(0.2126, 0.7152, 0.0722), rgb);
}

// Cb and Cr of the block whose top left texel is twice `at`, as levels.
fn chroma_at(at: vec2<f32>) -> vec2<f32> {
    let base = vec2<i32>(at) * 2;
    let rgb = (encoded_at(base) + encoded_at(base + vec2<i32>(1, 0))
        + encoded_at(base + vec2<i32>(0, 1)) + encoded_at(base + vec2<i32>(1, 1))) * 0.25;
    let y = luma_of(rgb);
    let c = vec2<f32>((rgb.b - y) / 1.8556, (rgb.r - y) / 1.5748);
    if (FULL_RANGE) {
        return c + vec2<f32>(128.0 / 255.0);
    }
    return (c * 224.0 + vec2<f32>(128.0)) / 255.0;
}

@fragment
fn fs_luma(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let y = luma_of(encoded_at(vec2<i32>(at.xy)));
    if (FULL_RANGE) {
        return vec4<f32>(y, 0.0, 0.0, 1.0);
    }
    return vec4<f32>((y * 219.0 + 16.0) / 255.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_chroma(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(chroma_at(at.xy), 0.0, 1.0);
}

@fragment
fn fs_cb(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(chroma_at(at.xy).x, 0.0, 0.0, 1.0);
}

@fragment
fn fs_cr(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(chroma_at(at.xy).y, 0.0, 0.0, 1.0);
}
"#;

/// The YUV module for an HDR timeline into SDR or not, and for full range
/// or limited.
fn yuv_shader(tone_mapped: bool, full_range: bool) -> String {
    format!(
        "{COPY_SHADER}{TONE_MAP}\nconst TONE_MAPPED: bool = {tone_mapped};\n\
         const FULL_RANGE: bool = {full_range};\n{YUV_SHADER}"
    )
}

/// A deep frame (sixteen bits a channel, Rec. 2020, its source's own signal)
/// copied into the working space: the upload of an HDR or wide-gamut clip.
/// One entry a signal (`concat_core::frame::Signal`): the transfer undone
/// into light, 1.0 the white of an SDR picture (203 nits, ITU-R BT.2408),
/// and the primaries brought to Rec. 709's, where a colour outside them is
/// negative rather than clipped.
///
/// On an SDR timeline an HDR clip is conformed to SDR as it arrives, as
/// Final Cut does a clip at a time: BT.2390's roll-off (ITU-R BT.2390, the
/// EETF) takes its highlights from a 1000-nit master down to SDR white, on
/// the brightest channel so a hue keeps its place. On an HDR timeline it
/// keeps them (the `_hdr` entries), and the resolve rolls the whole frame
/// off instead where the screen is SDR.
const DEEP_SHADER: &str = r#"
@group(0) @binding(0) var deep: texture_2d<u32>;

@vertex
fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

fn deep_at(at: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(textureLoad(deep, vec2<i32>(at.xy), 0)) / 65535.0;
}

// Rec. 2020 primaries to Rec. 709's, linear light (ITU-R BT.2087's matrix
// inverted, to full precision).
fn from_2020(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(vec3<f32>(1.660491002, -0.587641139, -0.072849863), rgb),
        dot(vec3<f32>(-0.124550475, 1.132899897, -0.008349423), rgb),
        dot(vec3<f32>(-0.018150763, -0.100578898, 1.118729661), rgb),
    );
}

@fragment
fn fs_upload_sdr_wide(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = deep_at(at);
    let lin = pow(max(colour.rgb, vec3<f32>(0.0)), vec3<f32>(2.4));
    return vec4<f32>(from_2020(lin), colour.a);
}

// A sixteen-bit SDR frame, on Rec. 709 already: one a ten-bit SDR export
// drew and hands back to be drawn again (a transition's two sides, a lane
// laid over another). The eight-bit upload's gamma, nothing more.
@fragment
fn fs_upload_sdr_deep(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = deep_at(at);
    return vec4<f32>(pow(max(colour.rgb, vec3<f32>(0.0)), vec3<f32>(2.4)), colour.a);
}

// ARIB STD-B67's inverse OETF to scene light, then BT.2100's OOTF for a
// 1000-nit display (a system gamma of 1.2), which puts HLG's reference
// white - 75 % of the signal - at 203 nits.
fn hlg_nits(signal: vec3<f32>) -> vec3<f32> {
    let a = 0.17883277;
    let b = 0.28466892;
    let c = 0.55991073;
    let e = clamp(signal, vec3<f32>(0.0), vec3<f32>(1.0));
    let low = e * e / 3.0;
    let high = (exp((e - c) / a) + b) / 12.0;
    let scene = select(high, low, e <= vec3<f32>(0.5));
    let ys = dot(scene, vec3<f32>(0.2627, 0.6780, 0.0593));
    return 1000.0 * pow(max(ys, 1e-6), 0.2) * scene;
}

// On an SDR timeline, conformed to SDR as they arrive.
@fragment
fn fs_upload_pq(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = deep_at(at);
    return vec4<f32>(from_2020(to_sdr(pq_nits(colour.rgb)) / 203.0), colour.a);
}

@fragment
fn fs_upload_hlg(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = deep_at(at);
    return vec4<f32>(from_2020(to_sdr(hlg_nits(colour.rgb)) / 203.0), colour.a);
}

// On an HDR timeline, kept: the highlights stay above white, 1000 nits of
// the master at 4.93.
@fragment
fn fs_upload_pq_hdr(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = deep_at(at);
    return vec4<f32>(from_2020(pq_nits(colour.rgb) / 203.0), colour.a);
}

@fragment
fn fs_upload_hlg_hdr(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let colour = deep_at(at);
    return vec4<f32>(from_2020(hlg_nits(colour.rgb) / 203.0), colour.a);
}
"#;

/// One package's shader, compiled once and kept: its pipeline, and the two
/// uniform buffers every pass through it rewrites.
struct CompiledShader {
    pipeline: wgpu::RenderPipeline,
    frame: wgpu::Buffer,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// For a package drawn in several passes, the pipeline of each stage
    /// before the last, in the pass's order; `pipeline` draws the last.
    stages: Vec<wgpu::RenderPipeline>,
}

/// Everything a package's pipeline is compiled against, taken from a
/// compositor by [`WgpuCompositor::forge`]: compiling with it needs no
/// compositor, and any thread may - wgpu's error scopes are the calling
/// thread's own, and nothing here touches a queue.
pub struct ShaderForge {
    device: wgpu::Device,
    work: wgpu::TextureFormat,
    bind_layout: wgpu::BindGroupLayout,
    uniform_layout: wgpu::BindGroupLayout,
    lut_layout: wgpu::BindGroupLayout,
    reveal_layout: wgpu::BindGroupLayout,
    pictures: HashMap<usize, wgpu::BindGroupLayout>,
}

/// One pass compiled by a [`ShaderForge`], for [`WgpuCompositor::adopt`]:
/// its pipeline, or `None` where the driver refused it.
pub struct ForgedShader {
    key: String,
    compiled: Option<CompiledShader>,
}

impl ShaderForge {
    /// Compiles `pass`. The catalogue validated the module at load, so a
    /// failure here is a driver disagreement: caught in an error scope,
    /// logged, and kept as refused - the layer draws untreated from then
    /// on - rather than reaching wgpu's uncaptured-error handler, which
    /// ends the process (audit 2026-09-23, #7).
    pub fn compile(&self, pass: &ShaderPass) -> ForgedShader {
        let refused = || ForgedShader {
            key: pass.key.clone(),
            compiled: None,
        };
        // A package drawn in one pass binds its layer as the pool made it;
        // one drawn in several binds its passes' pictures beside it.
        let inputs = if pass.stages.is_empty() {
            &self.bind_layout
        } else {
            match self.pictures.get(&pass.stages.len()) {
                Some(layout) => layout,
                None => {
                    log::error!("pass {}: no layout for its stages", pass.key);
                    return refused();
                }
            }
        };
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(&pass.key),
                source: wgpu::ShaderSource::Wgsl(pass.source.as_ref().into()),
            });
        let layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(&pass.key),
                bind_group_layouts: &[
                    Some(inputs),
                    Some(&self.uniform_layout),
                    Some(&self.lut_layout),
                    Some(&self.reveal_layout),
                ],
                immediate_size: 0,
            });
        let pipeline_of = |entry: &str| {
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(&pass.key),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs_main"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: self.work,
                            // A pass replaces: mixing by intensity is the
                            // shader's own last line.
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
        };
        let pipeline = pipeline_of("fs_main");
        let stages = pass
            .stages
            .iter()
            .map(|stage| pipeline_of(&stage.entry))
            .collect();
        if let Some(error) = pollster::block_on(scope.pop()) {
            log::error!(
                "pass {}: the driver refused its pipeline: {error}",
                pass.key
            );
            return refused();
        }
        let frame = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("concat pass frame"),
            // size(vec2), time, intensity, clip_time, padded to Frame's own
            // 16-byte alignment (OpenGL ES's, see concat-effects' Frame):
            // 20 bytes rounds to 32.
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("concat pass params"),
            size: pass.params.len().max(ShaderPass::MIN_PARAMS) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("concat pass uniforms"),
            layout: &self.uniform_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        ForgedShader {
            key: pass.key.clone(),
            compiled: Some(CompiledShader {
                pipeline,
                frame,
                params,
                bind_group,
                stages,
            }),
        }
    }
}

/// A 2D float texture a pass samples, at `binding` of its group.
fn picture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// A filtering sampler, at `binding` of its group.
fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// One draw of a composite: the pooled texture drawn, how it meets the
/// ground, and the pooled texture masking it - the one white pixel for a
/// layer without a mask.
struct Draw {
    size: (u32, u32),
    texture: usize,
    blend: Blend,
    mask: (u32, u32, usize),
    /// For a Lighten or Darken layer: the pooled texture, at the output
    /// size, that the ground is copied into just before the draw, for its
    /// fragment stage to sample. See `fs_lighten` in [`SHADER`].
    ground: Option<usize>,
}

/// A cached layer texture and its bind group, reusable for any layer of the
/// same size.
struct PooledTexture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    /// The identity of the frame uploaded into it, or zero for a texture
    /// a pass drew: what lets a frame the device already holds - a still,
    /// a title, a paused clip, a frame scrubbed back over - skip its upload.
    holds: u64,
    /// The composite it was last drawn in, counted by `prepare`: what the
    /// least recently used frame is picked by when the pool is full.
    drawn: u64,
}

/// What the layer pool may hold, in bytes, before it overwrites a frame it
/// still has rather than growing: the source-texture cache's budget. The
/// pool is also the cache - a frame uploaded stays in its texture until
/// the texture is wanted for something else - so a scrub back over ground
/// the monitor has shown finds its frames on the device.
///
/// Chosen by what the textures cost the machine. On a card of its own they
/// live in the card's memory: 512 MB, 64 frames at 1080p, but never more
/// than a fifth of what the driver gives this process of the card
/// (`card_budget`), since the window, the effects and the video decoders
/// live there too - a flat 512 MB was a third of a 2 GB card, which ran
/// out (#873). On integrated graphics - Intel, AMD's APUs, Apple's chips -
/// and on a virtual GPU they come out of system memory beside the frame
/// cache, so half that, and again no more than a fifth of the budget: an
/// Intel chip in a 4 GB machine is given some 600 MB, and a flat 256 MB
/// was near half of it (#1104). On the software adapter they are system
/// memory outright, so a quarter.
pub fn pool_budget_for(device: wgpu::DeviceType, card_budget: Option<u64>) -> u64 {
    const MB: u64 = 1024 * 1024;
    match device {
        wgpu::DeviceType::DiscreteGpu => {
            card_budget.map_or(512 * MB, |budget| (budget / 5).clamp(POOL_FLOOR, 512 * MB))
        }
        wgpu::DeviceType::Cpu => 128 * MB,
        wgpu::DeviceType::IntegratedGpu
        | wgpu::DeviceType::VirtualGpu
        | wgpu::DeviceType::Other => {
            card_budget.map_or(256 * MB, |budget| (budget / 5).clamp(POOL_FLOOR, 256 * MB))
        }
    }
}

/// The least the layer pool is let shrink to, by the card's size or by the
/// card running out (see `pressure_seen`): two 1080p frames at half float
/// and change, enough for a composite of a few layers to draw.
const POOL_FLOOR: u64 = 48 * 1024 * 1024;

/// The LUTs and the reveal maps kept on the device, at most: a look is a
/// megabyte at 65 a side, and each one a person tries stayed on the device
/// for the life of the compositor. The least recently used go first, never
/// one the composite in hand uses.
const LUT_CACHE: usize = 32;
const REVEAL_CACHE: usize = 64;

/// And at most this many textures, whatever their size: many small
/// distinct frames - a title's layers, masks - would otherwise pile up
/// under the byte budget for as long as none of them is a megabyte.
const POOL_TEXTURES: usize = 1024;

/// The reusable output target and its readback buffer, for one output size.
struct Target {
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    staging: wgpu::Buffer,
    padded_row: usize,
}

/// Presentable output textures, in a ring: the window may still be
/// sampling the last one while the next is drawn.
struct Presentable {
    width: u32,
    height: u32,
    ring: Vec<wgpu::Texture>,
    next: usize,
}

/// How many presentable textures are kept: the one on screen, the one being
/// drawn, and one so a late frame never waits on either.
const PRESENT_RING: usize = 3;

/// The limits the compositor asks its device for, given the adapter's:
/// WebGPU's defaults wherever the adapter meets them, the adapter's own
/// wherever it does not, and the adapter's texture sizes whatever they
/// are. `Limits::default()` asked every adapter for WebGPU's defaults,
/// which an OpenGL ES phone's GPU does not meet, so no device opened there
/// and the preview said there was nothing to draw with (#312). What the
/// adapter reports it can always open; a frame bigger than its textures
/// is held back by [`WgpuCompositor::max_side`].
fn limits_for(adapter: &wgpu::Limits) -> wgpu::Limits {
    wgpu::Limits::default()
        .or_worse_values_from(adapter)
        .using_resolution(adapter.clone())
}

/// The working format on `adapter`: [`WORK`] where it can be drawn into,
/// blended and filtered, as on every desktop GPU and most phones;
/// [`WORK_FALLBACK`] on an OpenGL ES device without half-float colour
/// buffers.
fn work_format(adapter: &wgpu::Adapter) -> wgpu::TextureFormat {
    let features = adapter.get_texture_format_features(WORK);
    let needed =
        wgpu::TextureFormatFeatureFlags::BLENDABLE | wgpu::TextureFormatFeatureFlags::FILTERABLE;
    if features
        .allowed_usages
        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING)
        && features.flags.contains(needed)
    {
        WORK
    } else {
        WORK_FALLBACK
    }
}

/// One rung of the adapters a compositor is opened on: a set of APIs, and
/// whether it is the software adapter among them or the hardware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rung {
    /// The APIs asked.
    pub backends: wgpu::Backends,
    /// The software adapter (WARP, lavapipe) rather than a GPU.
    pub software: bool,
}

/// A compositor that draws on the GPU. See the module docs.
pub struct WgpuCompositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// One pipeline per blend mode, indexed as `Blend::ALL` is.
    pipelines: Vec<wgpu::RenderPipeline>,
    /// Lighten, then Darken: the two blends that sample the ground, drawn
    /// with a third bind group and plain source-over.
    ground_pipelines: [wgpu::RenderPipeline; 2],
    /// An uploaded frame into the working format.
    upload_pipeline: wgpu::RenderPipeline,
    /// A finished frame out of the working format into eight bits: as it
    /// is for an SDR timeline, and rolled off for an HDR one on an SDR
    /// screen.
    resolve_pipeline: wgpu::RenderPipeline,
    tone_mapped_pipeline: wgpu::RenderPipeline,
    /// The same two for a see-through canvas: the frame handed back with
    /// straight alpha rather than opaque.
    straight_pipelines: [wgpu::RenderPipeline; 2],
    /// Whether the plan being drawn has a canvas that lets something show
    /// through (`FramePlan::canvas`), so its frame keeps its alpha: taken
    /// up by `prepare`, as `output` is.
    see_through: bool,
    /// What the plan being drawn is output in (`FramePlan::output`): taken
    /// up by `prepare`, and read by the uploads and the resolve after it.
    output: concat_core::frame::Signal,
    /// An HDR file out of the working space: HLG, then PQ, into sixteen-bit
    /// integers the encoder takes as they are.
    hdr_pipelines: [wgpu::RenderPipeline; 2],
    /// Frames of an HDR plan come back for an HDR file, not rolled off for
    /// an SDR one (`Compositor::deliver_hdr`).
    deliver_hdr: bool,
    /// A ten-bit SDR file out of the working space, into sixteen-bit
    /// integers: as it is, then an HDR timeline rolled off.
    deep_sdr_pipelines: [wgpu::RenderPipeline; 2],
    /// Frames that are not for an HDR file come back sixteen bits a
    /// channel, for a ten-bit SDR one (`Compositor::deliver_deep_sdr`).
    deliver_deep_sdr: bool,
    /// The readback target an HDR frame is resolved into: sixteen-bit
    /// integers, eight bytes a pixel.
    deep_target: Option<Target>,
    /// The eight-bit textures frames are written into on their way to the
    /// pool, one a size, each with its bind group.
    staging: HashMap<(u32, u32), (wgpu::Texture, wgpu::BindGroup)>,
    /// A deep frame into the working space, by signal: Rec. 2020 gamma,
    /// HLG and PQ conformed to SDR, then HLG and PQ kept HDR, then Rec.
    /// 709 gamma (see `DEEP_SHADER`).
    deep_pipelines: [wgpu::RenderPipeline; 6],
    /// The layout a deep staging texture is bound with: sixteen-bit
    /// integers, read texel by texel.
    deep_layout: wgpu::BindGroupLayout,
    /// The sixteen-bit staging textures, one a size.
    deep_staging: HashMap<(u32, u32), (wgpu::Texture, wgpu::BindGroup)>,
    bind_layout: wgpu::BindGroupLayout,
    /// Group 1 of a shader pass: the frame block and the package's params.
    uniform_layout: wgpu::BindGroupLayout,
    /// Group 2 of a shader pass: the package's look-up table, a 3D texture.
    lut_layout: wgpu::BindGroupLayout,
    /// Group 3 of a shader pass: a title's per-word reveal map, a 2D
    /// texture; see `concat_core::RevealMap`.
    reveal_layout: wgpu::BindGroupLayout,
    /// Group 0 of a transition: the outgoing and incoming pictures, each a
    /// texture and its sampler.
    transition_layout: wgpu::BindGroupLayout,
    /// Group 0 of a package drawn in several passes, by how many pictures
    /// its passes draw: the layer and its sampler, then each picture; see
    /// [`WgpuCompositor::pictures_layout`].
    pictures_layouts: HashMap<usize, wgpu::BindGroupLayout>,
    /// What a pass binds in place of a picture not drawn yet - its own
    /// among them: one transparent pixel.
    blank: wgpu::TextureView,
    /// Uploaded tables by their id, the identity among them; see `lut_group`.
    luts: HashMap<u64, wgpu::BindGroup>,
    /// The composite each cached LUT was last used in; see [`LUT_CACHE`].
    luts_drawn: HashMap<u64, u64>,
    /// Uploaded reveal maps by their id, the identity among them; see
    /// `reveal_group`.
    reveals: HashMap<u64, wgpu::BindGroup>,
    /// The composite each cached reveal map was last used in.
    reveals_drawn: HashMap<u64, u64>,
    /// Compiled passes by their key; see `ShaderPass::key`.
    shaders: HashMap<String, CompiledShader>,
    /// Compiled transitions by their key; see `TransitionPass::key`.
    transitions: HashMap<String, CompiledShader>,
    /// Passes and transitions the driver refused a pipeline for, by key:
    /// tried once, skipped from then on, never asked for again.
    refused: std::collections::HashSet<String>,
    sampler: wgpu::Sampler,
    vertices: wgpu::Buffer,
    vertex_capacity: usize,
    /// Layer textures pooled by size; `used` counts how many of a size this
    /// frame has claimed, and resets every composite. `idle` counts the
    /// composites a size has gone unclaimed: a timeline moves past a clip
    /// size forever, and its textures should not outlive that by much.
    pool: HashMap<(u32, u32), Vec<PooledTexture>>,
    /// What the pool's textures hold, in bytes; see [`pool_budget_for`].
    pool_bytes: u64,
    /// What `pool_bytes` may reach; see [`pool_budget_for`]. Halved each
    /// time a device of the process runs out of memory, down to
    /// [`POOL_FLOOR`].
    pool_budget: u64,
    /// [`crate::memory::pressure`] as last read: a change since says a
    /// device has run out of memory and the pool must hold less.
    pressure_seen: u64,
    /// How many textures the pool holds; see [`POOL_TEXTURES`].
    pool_textures: usize,
    /// Composites drawn so far; see [`PooledTexture::drawn`].
    composites: u64,
    motion: HashMap<(MotionSource, usize), MotionHistory>,
    /// Frames uploaded so far: what a cache hit does not add to.
    uploads: u64,
    used: HashMap<(u32, u32), usize>,
    idle: HashMap<(u32, u32), u32>,
    target: Option<Target>,
    presentable: Option<Presentable>,
    /// The two pictures a packaged transition combines, drawn and kept on
    /// the GPU for [`WgpuCompositor::render_transition_texture`]: their own
    /// targets, since `prepare` hands the layer pool out afresh per plan and
    /// the second picture's plan would draw over the first. By size.
    stages: Option<(u32, u32, [wgpu::Texture; 2])>,
    /// A one-pixel opaque white picture: the mask of a layer without one.
    white: std::sync::Arc<Frame>,
    /// The mask pass's module: the shared mask arithmetic and the pass.
    mask_stack_source: std::sync::Arc<str>,
    /// Set once the device is given up: when it says it is gone - its lost
    /// callback, Direct3D 12's removed reason - or after [`STRIKES`] frames
    /// in a row failed on it. The compositor then answers every composite
    /// black and `lost` says so, and the caller draws on the next device.
    dead: bool,
    /// Frames in a row that failed on a device that said it was still
    /// there; see [`WgpuCompositor::failed_frame`].
    strikes: u32,
    /// Set by the device's lost callback, from whatever thread wgpu calls
    /// it on, and read as `dead` is: a device Direct3D removed outright
    /// (#673) was otherwise only noticed by a readback, and a picture drawn
    /// into a texture for the window never reads back - the preview went
    /// on drawing on a device that was gone, black frame after black frame.
    /// Shared with siblings, which are on the same device.
    gone: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Set, with `gone`, when a frame was waited for [`DEVICE_WAIT`] and
    /// never finished: a device that hangs, not one that refused a frame.
    /// Shared with siblings as `gone` is.
    hung: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// What wgpu said when it called the lost callback, shared as `gone` is.
    lost_reason: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    /// The line [`WgpuCompositor::say_why`] wrote, once this compositor
    /// found its device gone: said once, never per frame.
    post_mortem: Option<String>,
    /// The format everything is drawn in: [`WORK`], or [`WORK_FALLBACK`] on
    /// a device that cannot draw into it.
    work: wgpu::TextureFormat,
    /// How many errors the device has reported that no scope caught, as its
    /// handler counts them; see [`Compositor::render`].
    uncaught: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Set once the device's memory has been said at its first refusal
    /// (see [`crate::memory::ran_out`]); shared with siblings, which are on
    /// the same device.
    memory_said: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Frames [`Compositor::submit`] started, oldest first, on their way
    /// back; see [`Compositor::collect`].
    in_flight: std::collections::VecDeque<Readback>,
    /// Staging buffers collected frames came back in, kept for the next.
    spare: Vec<wgpu::Buffer>,
    /// What frames `submit` starts come back as where they can be; see
    /// [`Compositor::planar`].
    planar: Option<concat_core::frame::YuvLayout>,
    /// The YUV passes, compiled the first time an export asks for them,
    /// by entry point, tone mapping and range.
    yuv_pipelines: HashMap<(&'static str, bool, bool), wgpu::RenderPipeline>,
    /// The planes a YUV frame is drawn into before it is copied out, for
    /// one size and layout: luma, then the chroma.
    planes: Option<(u32, u32, concat_core::frame::Chroma, Vec<wgpu::Texture>)>,
}

impl WgpuCompositor {
    /// Builds a compositor on a device of its own, or `None` when the
    /// machine has nothing usable.
    ///
    /// The platform's own API is asked first: Metal, Direct3D 12 or
    /// Vulkan. Every API wgpu was built with is asked only when that one
    /// gives nothing. It is the API the window draws on, so whatever driver
    /// has been drawing the monitor is the one an export or a card draws on
    /// too. Asked for every API at once, wgpu ranks them in a fixed order
    /// with Vulkan ahead of Direct3D, so on a Windows laptop it went past
    /// the Direct3D device the window was drawing on to NVIDIA's Vulkan
    /// driver, and opened a WGL context on a thread of its own besides;
    /// the export died in the driver at its first frame, with nothing in
    /// the log (issue #202). The GPU where there is one; the software
    /// adapter where there is not, which draws the same pictures, slower -
    /// the one road left since the CPU compositor went.
    ///
    /// It blocks on the adapter and device requests. A caller that already
    /// holds a device hands it to [`WgpuCompositor::with_device`] instead.
    pub fn new() -> Option<Self> {
        Self::own_api_first(false)
    }

    /// A compositor on the machine's software adapter alone - WARP on
    /// Windows, lavapipe on Linux - or `None` where it has none, as a Mac
    /// has not. For going on with an export whose GPU has died under it
    /// (#223): slower, and nothing left to lose.
    pub fn software() -> Option<Self> {
        Self::own_api_first(true)
    }

    /// [`WgpuCompositor::new`]'s order of asking: the platform's own API,
    /// then, except on Windows, every API wgpu was built with. `software_only` leaves the
    /// hardware adapters out.
    fn own_api_first(software_only: bool) -> Option<Self> {
        Self::rungs_for(software_only)
            .into_iter()
            .find_map(Self::on_rung)
    }

    /// The adapters [`WgpuCompositor::new`] asks for, in its order: each a
    /// set of APIs and whether it is the software adapter among them. The
    /// preview's ladder ([`crate::Ladder`]) steps down them one by one.
    pub fn rungs() -> Vec<Rung> {
        Self::rungs_for(false)
    }

    /// [`WgpuCompositor::rungs`], the software adapters alone where
    /// `software_only` says so.
    fn rungs_for(software_only: bool) -> Vec<Rung> {
        // CONCAT_GPU=software - set by hand, by the setting, or by a start
        // after a launch the GPU's driver killed or a frame it never
        // finished - keeps the compositor off the GPU too, so an export, a
        // card or the preview does not meet that driver either. Not on
        // Android, where a safe start means OpenGL ES rather than Vulkan
        // (#507): a phone has no software adapter, and reading it as
        // "software alone" left the monitor and every export with nothing
        // to draw on for the rest of the build. There it asks for GL first.
        let safe = software_asked();
        let android = cfg!(target_os = "android");
        let apple = cfg!(target_vendor = "apple");
        // A Mac has no software adapter: there software is no device at
        // all, and the CPU draws (see `crate::Ladder`). The compositor
        // used to stay on Metal, and a Radeon that never finished a frame
        // froze the whole machine on every start, however the person
        // asked for software (#994).
        if safe && apple {
            return Vec::new();
        }
        let software_only = software_only || (safe && !android);
        let own = if android && safe {
            wgpu::Backends::GL
        } else if cfg!(target_vendor = "apple") {
            wgpu::Backends::METAL
        } else if cfg!(windows) {
            wgpu::Backends::DX12
        } else {
            wgpu::Backends::VULKAN
        };
        let choices: &[bool] = if software_only {
            &[true]
        } else {
            &[false, true]
        };
        // Then every API wgpu was built with - but not on Windows, where
        // that adds OpenGL alone, and OpenGL there is a driver's least-run
        // path: an MCP preview whose DX12 adapters both failed stepped onto
        // NVIDIA's GL driver and died in it with the whole process (#875).
        // Below DX12's two the CPU draws instead, slower, and says so.
        let apis: &[wgpu::Backends] = if cfg!(windows) {
            &[own]
        } else {
            &[own, wgpu::Backends::all()]
        };
        apis.iter()
            .copied()
            .flat_map(|backends| {
                choices
                    .iter()
                    .map(move |&software| Rung { backends, software })
            })
            .collect()
    }

    /// A compositor on the best adapter `rung` names, or `None` when it
    /// opens no device there.
    pub fn on_rung(rung: Rung) -> Option<Self> {
        let Rung { backends, software } = rung;
        let instance = instance_for(rung);
        {
            let adapter =
                match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    force_fallback_adapter: software,
                    ..Default::default()
                })) {
                    Ok(adapter) => adapter,
                    Err(error) => {
                        log::info!(
                            "compositor: no {} adapter on {backends:?}: {error}",
                            if software { "software" } else { "hardware" }
                        );
                        return None;
                    }
                };
            let info = adapter.get_info();
            // A GPU's rung that finds only Windows' software renderer - a
            // machine with no driver Concat can use - leaves it to the
            // software rung, which compiles its shaders the way that
            // renderer survives (see `rung_flags`).
            if cfg!(windows) && !software && info.device_type == wgpu::DeviceType::Cpu {
                log::info!(
                    "compositor: {} is a software renderer; the software rung opens it",
                    info.name
                );
                return None;
            }
            // One that never finished a frame in this run is not opened
            // again by anything in it - the cards, an export - however each
            // asks: it hangs the same way, the machine with it (#994).
            if hung_in_this_run(&info) {
                log::warn!(
                    "compositor: {} ({:?}) did not finish a frame earlier in this run; not opened again",
                    info.name,
                    info.backend
                );
                return None;
            }
            let (device, queue) =
                match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    label: Some("concat compositor"),
                    required_limits: limits_for(&adapter.limits()),
                    memory_hints: crate::memory::hints(),
                    ..Default::default()
                })) {
                    Ok(opened) => opened,
                    // Said, since the person sees only that nothing could draw:
                    // which adapter refused, on which API, and why (#312).
                    Err(error) => {
                        log::warn!(
                            "compositor: {} ({:?}, {:?}) would not open a device: {error}",
                            info.name,
                            info.device_type,
                            info.backend
                        );
                        // Refused for memory - the device's own first
                        // buffers, as on #746's card - the figures are
                        // said, since they are all a report of it has.
                        if crate::memory::says_out_of_memory(&error.to_string()) {
                            crate::memory::ran_out(
                                &std::sync::atomic::AtomicBool::new(false),
                                "the compositor's device",
                                || crate::memory::Memory::of_adapter(&adapter),
                            );
                        }
                        return None;
                    }
                };
            // What the card's memory is as the device opens, a line a heap:
            // what a later report of "out of memory" needs to tell a full
            // card from a gate that refused with room to spare (#802).
            crate::memory::Memory::of_adapter(&adapter)
                .say(log::Level::Info, "as the compositor's device opened");
            // Direct3D 12 hands back the device it already has for an
            // adapter, and one it removed is still that device while
            // anything in the process holds it: such a device dies at its
            // first frame. Asked here, it is never drawn on (#824).
            if let Some(reason) = removed(&device) {
                log::error!(
                    "compositor: {} ({:?}, {:?}) handed back a device Direct3D 12 had already \
                     removed ({reason}): something in this process still holds the dead one, \
                     and no new device opens on that adapter until it lets go; this one is not \
                     drawn on",
                    info.name,
                    info.device_type,
                    info.backend
                );
                return None;
            }
            let work = work_format(&adapter);
            if work != WORK {
                log::warn!(
                    "compositor: {} cannot draw into {WORK:?}; drawing in {work:?}, which clips \
                     light above white and colours outside Rec. 709",
                    info.name
                );
            }
            // The reason, when it dies, in the log: see the window's device.
            // What wgpu says is kept for `say_why`, which adds what the
            // device's own API says and what was being drawn.
            let name = info.name;
            let lost = name.clone();
            let gone = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let marked = std::sync::Arc::clone(&gone);
            let lost_reason = std::sync::Arc::new(std::sync::Mutex::new(None));
            let kept = std::sync::Arc::clone(&lost_reason);
            // The device's first refusal for memory says the figures behind
            // it (see `memory::ran_out`), from whichever of the handlers
            // below or a frame's own scopes sees it first. The adapter the
            // handlers read them through goes with the device, which holds
            // it anyway, so nothing is kept alive past it.
            let memory_said = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let said = std::sync::Arc::clone(&memory_said);
            let on = adapter.clone();
            device.set_device_lost_callback(move |reason, message| {
                marked.store(true, std::sync::atomic::Ordering::Relaxed);
                log::error!(
                    "gpu: the compositor's device on {lost} was lost · {reason:?}: {message}"
                );
                if let Ok(mut kept) = kept.lock() {
                    *kept = Some(format!("{reason:?}: {message}"));
                }
                // The device-loss gate's own way of ending a device.
                if crate::memory::says_out_of_memory(&message) {
                    crate::memory::ran_out(&said, "the compositor's device", || {
                        crate::memory::Memory::of_adapter(&on)
                    });
                }
            });
            // An error no scope caught - a texture past the device's limit,
            // a buffer the driver refused - is wgpu's to handle, and its
            // default handler panics the thread it is on: the export's, or
            // the preview's. Logged instead, the thread goes on; the
            // pipelines' own error scopes (`run_stages`) still catch what
            // they catch. Counted as well, so a composite drawn under one is
            // known to be wrong and is not handed to an encoder as a good
            // frame (see `Compositor::render`).
            let uncaught = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            let counted = std::sync::Arc::clone(&uncaught);
            let said = std::sync::Arc::clone(&memory_said);
            device.on_uncaptured_error(std::sync::Arc::new(move |error: wgpu::Error| {
                counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                log::error!("the compositor's GPU device on {name} reported an error: {error}");
                if matches!(error, wgpu::Error::OutOfMemory { .. }) {
                    crate::memory::ran_out(&said, "the compositor's device", || {
                        crate::memory::Memory::of_adapter(&adapter)
                    });
                }
            }));
            let mut compositor = Self::drawing_in(device, queue, work);
            compositor.uncaught = uncaught;
            compositor.gone = gone;
            compositor.lost_reason = lost_reason;
            compositor.memory_said = memory_said;
            Some(compositor)
        }
    }

    /// The adapter this compositor's device was opened on - its name, its
    /// kind and its API - for the log line that says what an export drew
    /// on.
    pub fn adapter_info(&self) -> wgpu::AdapterInfo {
        self.device.adapter_info()
    }

    /// Whether this compositor draws on a software adapter (WARP, lavapipe)
    /// rather than a GPU. The pictures are the same; the time is not, by
    /// one or two orders, which is what a test that draws hundreds of them
    /// asks before it starts.
    pub fn on_software_adapter(&self) -> bool {
        self.device.adapter_info().device_type == wgpu::DeviceType::Cpu
    }

    /// Whether this compositor's device is unusable: a readback failed, or
    /// the device said it was lost.
    fn dead(&self) -> bool {
        self.dead || self.gone.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A frame failed on this device: whether that costs the device is
    /// asked of the device. Only the device can say it is gone - its lost
    /// callback (`gone`), or Direct3D 12's removed reason - and a timeout,
    /// a map nobody answered, a refused call or memory run short is a
    /// frame that failed, drawn again on the same device. Guessing a loss
    /// from those gave up a working RTX 3060 mid-export for Windows'
    /// software renderer, five times slower, though Direct3D 12 said both
    /// times the device was not removed (#868). A device that fails
    /// [`STRIKES`] frames in a row is given up all the same: alive or
    /// not, it is not drawing. One that never finished a frame at all -
    /// [`DEVICE_WAIT`] gone by - is given up at the first: it has hung,
    /// and each frame drawn again on it was another thirty seconds of a
    /// frozen machine (#994).
    fn failed_frame(&mut self) {
        self.strikes += 1;
        let removed = removed_code(&self.device).flatten();
        // Windows' own word for a frame the device never finished: it
        // reset the card mid-frame, which stalls the whole screen, and a
        // card that does it once does it again on the next start.
        if removed == Some(DEVICE_HUNG) {
            self.hung_up(true);
        }
        let gone = self.gone.load(std::sync::atomic::Ordering::Relaxed) || removed.is_some();
        if gone || self.strikes >= STRIKES {
            self.dead = true;
            return;
        }
        log::warn!(
            "gpu: a frame failed on {}, which says it is still there; drawing it again on \
             the same device ({} of {STRIKES})",
            self.device.adapter_info().name,
            self.strikes
        );
    }

    /// A frame came back whole: the device's strikes start again.
    fn drew_frame(&mut self) {
        self.strikes = 0;
    }

    /// The oldest frame in flight failed. On a device that is given up it
    /// comes back black, and `lost` says so; on one that is not, nothing
    /// comes back and every frame still in flight is let go, so the caller
    /// draws them all again, in order, on this device.
    fn failed_in_flight(&mut self, black: crate::Drawn) -> Option<crate::Drawn> {
        self.failed_frame();
        if self.dead() {
            return Some(black);
        }
        self.in_flight.clear();
        None
    }

    /// Says once, in the log, that this compositor has given up its device
    /// and why: the adapter and its driver, what the device's own API says
    /// happened where it can say (Direct3D 12's removed reason), what wgpu
    /// said, and `drawing`, the frame in hand. "Unknown" was all a lost
    /// device ever said (#709); every report now names its own cause.
    fn say_why(&mut self, drawing: impl FnOnce() -> String) {
        if self.post_mortem.is_some() {
            return;
        }
        let info = self.device.adapter_info();
        let driver = [info.driver.trim(), info.driver_info.trim()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let driver = if driver.is_empty() {
            "driver unknown".to_owned()
        } else {
            format!("driver {driver}")
        };
        // A software adapter's device that Direct3D 12 removed is gone for
        // every compositor on it, not only this one: said where they all
        // look (`gone`), so the previews let go of it at once rather than
        // hand the export a sibling of the dead device, and none of them
        // holds it while the next is asked for (#824).
        if self.on_software_adapter() && removed(&self.device).is_some() {
            self.gone.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let api = removal_of(&self.device)
            .unwrap_or_else(|| format!("{:?} gives no reason of its own", info.backend));
        let wgpu = self
            .lost_reason
            .lock()
            .ok()
            .and_then(|reason| reason.clone())
            .unwrap_or_else(|| "a frame failed on it".to_owned());
        let line = format!(
            "{} ({:?}, {:?}) · {driver} · {api} · wgpu: {wgpu} · it was drawing {}",
            info.name,
            info.device_type,
            info.backend,
            drawing()
        );
        log::error!("gpu: the compositor gave up its device: {line}");
        self.post_mortem = Some(line);
    }

    /// The line [`WgpuCompositor::say_why`] wrote, once this compositor has
    /// given up its device; `None` while it draws.
    pub fn post_mortem(&self) -> Option<&str> {
        self.post_mortem.as_deref()
    }

    /// Loses this compositor's device as a driver would, for the tests that
    /// hold recovery to account without a real loss: wgpu destroys the
    /// device, and it is marked lost as its lost callback marks it.
    #[doc(hidden)]
    pub fn lose_device(&self) {
        self.device.destroy();
        if let Ok(mut reason) = self.lost_reason.lock() {
            *reason = Some("destroyed by a test".to_owned());
        }
        self.gone.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Has this compositor treat its device as lost once `gone` is set: for
    /// a device someone else opened, whose lost callback is theirs - the
    /// window's, which sets it.
    pub fn watching(mut self, gone: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.gone = gone;
        self
    }

    /// This compositor on a device whose uncaptured-error handler, the
    /// caller's, adds one to `uncaught` for every error no scope caught:
    /// a composite drawn under one is then known to be wrong (see
    /// [`Compositor::render`]), as on a device this opened itself, whose
    /// handler counts into it. A device the window opened handed its
    /// compositor a count nothing ever added to.
    pub fn counting(mut self, uncaught: std::sync::Arc<std::sync::atomic::AtomicU64>) -> Self {
        self.uncaught = uncaught;
        self
    }

    /// A second compositor on this one's device, with pipelines, pools and
    /// caches of its own: work on another thread - the effect cards -
    /// shares the GPU's time with this one and nothing else, so it never
    /// waits on this one's lock or evicts what this one keeps.
    pub fn sibling(&self) -> Self {
        let mut sibling = Self::drawing_in(self.device.clone(), self.queue.clone(), self.work);
        sibling.uncaught = std::sync::Arc::clone(&self.uncaught);
        sibling.gone = std::sync::Arc::clone(&self.gone);
        sibling.hung = std::sync::Arc::clone(&self.hung);
        sibling.lost_reason = std::sync::Arc::clone(&self.lost_reason);
        sibling.memory_said = std::sync::Arc::clone(&self.memory_said);
        sibling
    }

    /// Says this device's memory the first time it runs out; see
    /// [`crate::memory::ran_out`].
    fn ran_out_of_memory(&self) {
        crate::memory::ran_out(&self.memory_said, "the compositor's device", || {
            crate::memory::Memory::of_device(&self.device)
        });
    }

    /// The widest or tallest frame this compositor can draw: the document's
    /// ceiling, or the device's own texture limit where that is lower - an
    /// OpenGL ES phone's can be 4096. A frame past it is refused before any
    /// texture is made, rather than met with a validation error mid-export.
    pub fn max_side(&self) -> u32 {
        concat_core::frame::MAX_SIDE.min(self.device.limits().max_texture_dimension_2d)
    }

    /// Builds a compositor on a device the caller owns - the window's, so a
    /// texture this draws is one the window can show.
    pub fn with_device(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        Self::drawing_in(device, queue, WORK)
    }

    /// [`WgpuCompositor::with_device`], drawing in `work`: [`WORK`], or
    /// [`WORK_FALLBACK`] where the device cannot draw into that.
    fn drawing_in(device: wgpu::Device, queue: wgpu::Queue, work: wgpu::TextureFormat) -> Self {
        // Read before the device moves into the compositor below.
        let card = crate::memory::Memory::of_device(&device)
            .card()
            .and_then(|heap| heap.budget);
        let budget = pool_budget_for(device.adapter_info().device_type, card);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("concat compositor"),
            source: wgpu::ShaderSource::Wgsl(format!("{MASK_WGSL}{SHADER}").into()),
        });

        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("concat layer"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // What a shader pass binds at group 1: the host's frame block and
        // the package's own `Params`, both uniforms.
        let uniform_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("concat pass uniforms"),
            entries: &[uniform_entry(0), uniform_entry(1)],
        });
        // Group 2: a look-up table. Every pass binds one - the identity when
        // the package has none - so one pipeline layout serves them all.
        let lut_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("concat pass lut"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        // Group 3: a title's reveal map. Every pass binds one - a map that
        // reveals everything when the package has none, or the pass is not
        // over a title at all - so the same pipeline layout serves every
        // shader pass whether or not it reads `reveal_order()`.
        let reveal_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("concat pass reveal map"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        // Group 0 of a transition: two pictures, each a texture and a
        // sampler - the outgoing at 0/1, the incoming at 2/3.
        let transition_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("concat transition inputs"),
            entries: &[
                picture_entry(0),
                sampler_entry(1),
                picture_entry(2),
                sampler_entry(3),
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("concat compositor"),
            // Group 0 is the layer, group 1 its mask: the same shape, a
            // texture and a sampler.
            bind_group_layouts: &[Some(&bind_layout), Some(&bind_layout)],
            immediate_size: 0,
        });

        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x2, 1 => Float32x2, 2 => Float32, 3 => Float32,
                4 => Float32x3, 5 => Float32x2, 6 => Float32x2,
                7 => Float32x4, 8 => Float32x4, 9 => Float32x4
            ],
        };

        // ONE / ONE_MINUS_SRC_ALPHA over premultiplied shader output is
        // source-over. The other modes are the fixed-function blends the
        // CPU reference spells the same way (see `Blend`), one pipeline
        // each, since a blend state is baked into a pipeline. Alpha always
        // accumulates as source-over; the readback forces the final frame
        // opaque regardless.
        let alpha = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let pipelines: Vec<wgpu::RenderPipeline> = Blend::ALL
            .into_iter()
            .map(|mode| {
                use wgpu::{BlendFactor, BlendOperation};
                let color = match mode {
                    Blend::Normal => wgpu::BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::OneMinusSrcAlpha,
                        operation: BlendOperation::Add,
                    },
                    Blend::Multiply => wgpu::BlendComponent {
                        src_factor: BlendFactor::Dst,
                        dst_factor: BlendFactor::OneMinusSrcAlpha,
                        operation: BlendOperation::Add,
                    },
                    Blend::Screen => wgpu::BlendComponent {
                        src_factor: BlendFactor::OneMinusDst,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                    Blend::Add => wgpu::BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                    Blend::Lighten => wgpu::BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Max,
                    },
                    Blend::Darken => wgpu::BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Min,
                    },
                };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("concat compositor"),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_main"),
                        compilation_options: Default::default(),
                        buffers: &[Some(vertex_layout.clone())],
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_main"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: work,
                            blend: Some(wgpu::BlendState { color, alpha }),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .collect();

        // Lighten and Darken: source-over of a fragment that has already
        // taken the max or min against a copy of the ground, bound as a
        // third group of the same shape as the layer and its mask.
        let ground_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("concat compositor ground"),
            bind_group_layouts: &[Some(&bind_layout), Some(&bind_layout), Some(&bind_layout)],
            immediate_size: 0,
        });
        let ground_pipelines = ["fs_lighten", "fs_darken"].map(|entry| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&ground_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(vertex_layout.clone())],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: work,
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::One,
                                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                                operation: wgpu::BlendOperation::Add,
                            },
                            alpha,
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });

        // The two copies in and out of the working format; see COPY_SHADER.
        let copy_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("concat copy"),
            source: wgpu::ShaderSource::Wgsl(format!("{COPY_SHADER}{TONE_MAP}").into()),
        });
        let copy_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("concat copy"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let copy_into = |format: wgpu::TextureFormat, entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&copy_layout),
                vertex: wgpu::VertexState {
                    module: &copy_shader,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &copy_shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let upload_pipeline = copy_into(work, "fs_upload");
        let resolve_pipeline = copy_into(wgpu::TextureFormat::Rgba8Unorm, "fs_resolve");
        let tone_mapped_pipeline =
            copy_into(wgpu::TextureFormat::Rgba8Unorm, "fs_resolve_tone_mapped");
        let straight_pipelines = ["fs_resolve_straight", "fs_resolve_tone_mapped_straight"]
            .map(|entry| copy_into(wgpu::TextureFormat::Rgba8Unorm, entry));
        let hdr_pipelines = ["fs_resolve_hlg", "fs_resolve_pq"]
            .map(|entry| copy_into(wgpu::TextureFormat::Rgba16Uint, entry));
        let deep_sdr_pipelines = ["fs_resolve_deep_sdr", "fs_resolve_deep_sdr_tone_mapped"]
            .map(|entry| copy_into(wgpu::TextureFormat::Rgba16Uint, entry));

        let deep_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("concat deep"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let deep_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("concat deep"),
            source: wgpu::ShaderSource::Wgsl(format!("{DEEP_SHADER}{TONE_MAP}").into()),
        });
        let deep_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("concat deep"),
            bind_group_layouts: &[Some(&deep_layout)],
            immediate_size: 0,
        });
        let deep_pipelines = [
            "fs_upload_sdr_wide",
            "fs_upload_hlg",
            "fs_upload_pq",
            "fs_upload_hlg_hdr",
            "fs_upload_pq_hdr",
            "fs_upload_sdr_deep",
        ]
        .map(|entry| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&deep_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &deep_shader,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &deep_shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: work,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("concat layer"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("concat quads"),
            size: (std::mem::size_of::<Vertex>() * 6 * 8) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Never written: wgpu clears a texture before its first use, so it
        // reads as nothing at all.
        let blank = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("concat blank picture"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: work,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());

        Self {
            device,
            queue,
            pipelines,
            ground_pipelines,
            upload_pipeline,
            resolve_pipeline,
            tone_mapped_pipeline,
            straight_pipelines,
            see_through: false,
            output: concat_core::frame::Signal::Sdr,
            hdr_pipelines,
            deliver_hdr: false,
            deep_sdr_pipelines,
            deliver_deep_sdr: false,
            deep_target: None,
            staging: HashMap::new(),
            deep_pipelines,
            deep_layout,
            deep_staging: HashMap::new(),
            bind_layout,
            uniform_layout,
            lut_layout,
            reveal_layout,
            transition_layout,
            pictures_layouts: HashMap::new(),
            blank,
            luts: HashMap::new(),
            luts_drawn: HashMap::new(),
            reveals: HashMap::new(),
            reveals_drawn: HashMap::new(),
            shaders: HashMap::new(),
            transitions: HashMap::new(),
            refused: std::collections::HashSet::new(),
            sampler,
            vertices,
            vertex_capacity: 6 * 8,
            pool: HashMap::new(),
            pool_bytes: 0,
            pool_budget: budget,
            pressure_seen: crate::memory::pressure(),
            pool_textures: 0,
            composites: 0,
            motion: HashMap::new(),
            uploads: 0,
            used: HashMap::new(),
            target: None,
            presentable: None,
            stages: None,
            idle: HashMap::new(),
            // Shared, never cloned: a cloned Frame is a new picture with a
            // new identity, and every composite would upload it again.
            white: {
                let mut white = Frame::transparent(1, 1);
                white.fill([255, 255, 255, 255]);
                std::sync::Arc::new(white)
            },
            mask_stack_source: format!("{MASK_WGSL}{MASK_STACK_WGSL}").into(),
            dead: false,
            strikes: 0,
            gone: std::sync::Arc::default(),
            hung: std::sync::Arc::default(),
            lost_reason: std::sync::Arc::default(),
            post_mortem: None,
            work,
            uncaught: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            memory_said: std::sync::Arc::default(),
            in_flight: std::collections::VecDeque::new(),
            spare: Vec::new(),
            planar: None,
            yuv_pipelines: HashMap::new(),
            planes: None,
        }
    }

    /// Whether the device has been lost. A dead compositor answers
    /// [`Compositor::composite`] from the CPU and refuses textures.
    pub fn is_dead(&self) -> bool {
        self.dead()
    }

    /// Waits until the device has done everything asked of it so far: how
    /// a timing knows that a texture [`WgpuCompositor::render_texture`]
    /// handed back is drawn, without reading it back. False when the
    /// device did not answer, or not within [`DEVICE_WAIT`].
    pub fn finish(&self) -> bool {
        self.wait().is_ok()
    }

    /// Waits for everything submitted so far, for at most [`DEVICE_WAIT`]:
    /// every wait the compositor makes, so none of them can hang an export.
    fn wait(&self) -> Result<(), wgpu::PollError> {
        self.wait_for(None, DEVICE_WAIT, true)
    }

    /// Waits for `submission` - everything so far when `None` - for at
    /// most `limit`, in looks of [`WAIT_SLICE`] so the device's lock is
    /// never held long (see there). A frame's wait (`frame`) tells the
    /// [`HangWatch`] when it goes past [`OVERDUE`], and when it runs to
    /// `limit` the device is taken for hung: every compositor on it gives
    /// it up, and the watch is told. A trial's is not: a shader that runs
    /// too long is the package's fault, and its trial says so itself.
    fn wait_for(
        &self,
        submission: Option<wgpu::SubmissionIndex>,
        limit: std::time::Duration,
        frame: bool,
    ) -> Result<(), wgpu::PollError> {
        // Counted a look at a time, each at most a second: a laptop shut
        // mid-wait, on a clock that runs on through sleep, would otherwise
        // wake to a wait of hours and a device taken for hung.
        const LOOK_MOST: std::time::Duration = std::time::Duration::from_secs(1);
        let mut waited = std::time::Duration::ZERO;
        let adapter = std::cell::OnceCell::new();
        let name = || {
            adapter
                .get_or_init(|| self.device.adapter_info().name)
                .as_str()
        };
        let mut overdue = None;
        loop {
            let look = std::time::Instant::now();
            match self.device.poll(wgpu::PollType::Wait {
                submission_index: submission.clone(),
                timeout: Some(WAIT_SLICE.min(limit)),
            }) {
                Ok(_) => return Ok(()),
                Err(wgpu::PollError::Timeout) => {}
                Err(error) => return Err(error),
            }
            // A backend that cannot wait - OpenGL's, when its fence will
            // not be waited on - answers at once: not spun on.
            let took = look.elapsed();
            if took < WAIT_SLICE / 4 {
                std::thread::sleep(WAIT_SLICE / 4);
            }
            waited += look.elapsed().min(LOOK_MOST);
            if frame
                && overdue.is_none()
                && waited >= OVERDUE
                && !self.on_software_adapter()
                && let Some(watch) = HANG_WATCH.get()
            {
                watch.overdue(name(), true);
                overdue = Some(Overdue(name()));
            }
            if waited >= limit {
                if frame {
                    if let Ok(mut reason) = self.lost_reason.lock() {
                        reason.get_or_insert_with(|| {
                            format!(
                                "it did not finish a frame within {}",
                                concat_log::span(DEVICE_WAIT)
                            )
                        });
                    }
                    self.hung_up(false);
                }
                drop(overdue);
                return Err(wgpu::PollError::Timeout);
            }
        }
    }

    /// A frame on this device never finished - waited for [`DEVICE_WAIT`],
    /// or the system reset the card under it: the device is taken for hung
    /// by every compositor on it, its adapter is opened by nothing else in
    /// this run, and the [`HangWatch`] told, once.
    fn hung_up(&self, reset: bool) {
        if !self.mark_hung() {
            return;
        }
        let info = self.device.adapter_info();
        if let Ok(mut hung) = HUNG.lock() {
            hung.push((info.name.clone(), info.backend));
        }
        // A software adapter that runs past the wait is slow, not a card
        // that freezes the machine: nothing for the next start to keep off.
        if let Some(watch) = HANG_WATCH.get()
            && info.device_type != wgpu::DeviceType::Cpu
        {
            watch.hung(&info.name, reset);
        }
    }

    /// Marks the device hung for every compositor on it; whether this was
    /// the first to. On its own, the tests' way to hang a device without
    /// keeping the rest of their process off its adapter.
    pub(crate) fn mark_hung(&self) -> bool {
        self.gone.store(true, std::sync::atomic::Ordering::Relaxed);
        !self.hung.swap(true, std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether a frame on this device never finished: the device hangs,
    /// and opening another on its adapter would hang the same way.
    pub fn hung(&self) -> bool {
        self.hung.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A buffer map's answer, waited for; None when none will come.
    ///
    /// The answer is handed over by whichever thread's poll of the device
    /// serves it, and that need not be this one's: a second compositor on
    /// the device - an export beside the monitor, the effect cards - can
    /// take the answer up in its own poll and hand it over a moment after
    /// this thread's poll has come back with nothing left to do. Looking
    /// once and finding nothing there was read as a dead device, and the
    /// monitor drew on the processor, without effects, until Concat was
    /// started again. So the answer is waited for, the device polled
    /// between looks in case it is this thread that has to serve it, for
    /// as long as any wait on the device is given.
    fn answered(
        &self,
        mapped: &std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    ) -> Option<Result<(), wgpu::BufferAsyncError>> {
        use std::sync::mpsc::RecvTimeoutError;
        let began = std::time::Instant::now();
        loop {
            match mapped.recv_timeout(std::time::Duration::from_millis(1)) {
                Ok(answer) => return Some(answer),
                // The map was let go unanswered: its device is gone.
                Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) => {
                    if self.gone.load(std::sync::atomic::Ordering::Relaxed)
                        || began.elapsed() >= DEVICE_WAIT
                    {
                        return None;
                    }
                    let _ = self.device.poll(wgpu::PollType::Poll);
                }
            }
        }
    }

    /// What a pooled texture costs a pixel, in the working format.
    fn work_bytes(&self) -> u64 {
        u64::from(self.work.block_copy_size(None).unwrap_or(8))
    }

    /// The next presentable texture for this output size.
    fn presentable(&mut self, width: u32, height: u32) -> wgpu::Texture {
        let stale = self
            .presentable
            .as_ref()
            .is_none_or(|p| p.width != width || p.height != height);
        if stale {
            let ring = (0..PRESENT_RING)
                .map(|_| {
                    self.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("concat monitor"),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_SRC,
                        view_formats: &[],
                    })
                })
                .collect();
            self.presentable = Some(Presentable {
                width,
                height,
                ring,
                next: 0,
            });
        }
        let presentable = self.presentable.as_mut().expect("just ensured");
        let texture = presentable.ring[presentable.next].clone();
        presentable.next = (presentable.next + 1) % PRESENT_RING;
        texture
    }

    /// Every layer of `plan` uploaded, treated and placed, with every
    /// treatment applied over the stack beneath its track without a pixel
    /// leaving the GPU: the stack below a treatment is drawn into a pooled
    /// texture, the passes run over that, and the result, blended back
    /// over the untreated stack by the strength, becomes the ground the
    /// rest is drawn on. What comes back are the draws and quads for the
    /// final render, into whichever target the caller wants.
    fn prepare(&mut self, plan: &FramePlan) -> (Vec<Draw>, Vec<Vertex>) {
        self.output = plan.output;
        self.see_through = plan.see_through();
        self.used.values_mut().for_each(|used| *used = 0);
        self.composites += 1;
        self.motion.retain(|_, h| h.used + 1 == self.composites);
        let (width, height) = (plan.width, plan.height);
        let seconds = plan.seconds();
        let mut treatments: Vec<&PlannedTreatment> = plan.treatments.iter().collect();
        treatments.sort_by_key(|treatment| treatment.track);
        let mut ground: Option<usize> = None;
        let mut next = 0;
        for treatment in treatments {
            let mut draws = Vec::new();
            let mut vertices = Vec::new();
            if let Some(index) = ground {
                self.push_pooled(&mut draws, &mut vertices, width, height, index, 1.0);
            }
            while next < plan.layers.len() && plan.layers[next].track < treatment.track {
                self.push_layer(&mut draws, &mut vertices, plan, &plan.layers[next]);
                next += 1;
            }
            let below = self.render_pooled(width, height, &draws, &vertices, clear_of(plan.canvas));
            let strength = treatment.strength.clamp(0.0, 1.0);
            if strength <= 0.0 || treatment.effects.is_empty() {
                ground = Some(below);
                continue;
            }
            // A treatment runs over whatever stack sits beneath it, but it
            // is a clip of its own: `clip_time` counts from its start.
            let treated = self.run_passes(
                width,
                height,
                below,
                &treatment.effects,
                (seconds, treatment.start as f32),
                Some(MotionSource::Treatment(
                    treatment.track,
                    treatment.start.to_bits(),
                )),
            );
            ground = Some(if strength >= 1.0 {
                treated
            } else {
                let mut draws = Vec::new();
                let mut vertices = Vec::new();
                self.push_pooled(&mut draws, &mut vertices, width, height, below, 1.0);
                self.push_pooled(&mut draws, &mut vertices, width, height, treated, strength);
                self.render_pooled(width, height, &draws, &vertices, clear_of(plan.canvas))
            });
        }
        let mut draws = Vec::new();
        let mut vertices = Vec::new();
        if let Some(index) = ground {
            self.push_pooled(&mut draws, &mut vertices, width, height, index, 1.0);
        }
        for layer in &plan.layers[next..] {
            self.push_layer(&mut draws, &mut vertices, plan, layer);
        }
        (draws, vertices)
    }

    /// One layer's draw: its picture uploaded, made and treated, its quad
    /// placed. The picture the quad samples is the source itself, with the
    /// crop and the flips folded into the texel coordinates, unless the
    /// effects have to see it cropped, flipped and fitted first - then it
    /// is made at its fitted size the way the CPU reference makes it, and
    /// the effects run over that.
    fn push_layer(
        &mut self,
        draws: &mut Vec<Draw>,
        vertices: &mut Vec<Vertex>,
        plan: &FramePlan,
        layer: &PlannedLayer,
    ) {
        let opacity = layer.weight();
        if opacity <= 0.0 {
            return;
        }
        let Some(source) = &layer.source else {
            return;
        };
        let geometry = layer.geometry(source, plan.width, plan.height);
        let seconds = plan.seconds();
        let clip_start = layer.clip_start.as_f64() as f32;
        let (size, texture, uvs, flips) = if layer.needs_preparing(&geometry) {
            let uploaded = self.upload(source);
            let made = self.make_picture(
                uploaded,
                (source.width(), source.height()),
                &geometry,
                layer.flip_h,
                layer.flip_v,
            );
            let treated = self.run_passes(
                geometry.fitted.0,
                geometry.fitted.1,
                made,
                &layer.effects,
                (seconds, clip_start),
                Some(MotionSource::Clip(layer.clip)),
            );
            (
                geometry.fitted,
                treated,
                geometry.prepared(),
                (false, false),
            )
        } else {
            let mut index = self.upload(source);
            if !layer.effects.is_empty() {
                index = self.run_passes(
                    source.width(),
                    source.height(),
                    index,
                    &layer.effects,
                    (seconds, clip_start),
                    Some(MotionSource::Clip(layer.clip)),
                );
            }
            (
                (source.width(), source.height()),
                index,
                geometry,
                (layer.flip_h, layer.flip_v),
            )
        };
        let mask = match layer.stack_uniform(&geometry) {
            Some(stack) => self.mask_pass(layer.mask.as_deref(), &stack, &geometry),
            None => self.mask_of(layer.mask.as_deref()),
        };
        let ground = matches!(layer.blend, Blend::Lighten | Blend::Darken)
            .then(|| self.claim(plan.width, plan.height));
        draws.push(Draw {
            size,
            texture,
            blend: layer.blend,
            mask,
            ground,
        });
        vertices.extend_from_slice(&Self::quad(
            &geometry,
            &uvs,
            flips,
            opacity,
            layer.shading(),
            layer.shape_uniform(&geometry),
            plan.width,
            plan.height,
        ));
    }

    /// The layer's masks drawn into a matte by one pass - at the size the
    /// picture is shown, no larger than it is fitted, so an edge is sharp
    /// on the output and no pixel is shaded twice - multiplied with the
    /// cutout's matte when it has one. A driver that refuses the pass
    /// leaves the matte alone, and the masks are not drawn.
    fn mask_pass(
        &mut self,
        matte: Option<&Frame>,
        stack: &StackUniform,
        geometry: &Geometry,
    ) -> (u32, u32, usize) {
        let pass = ShaderPass {
            package: "concat.mask-stack".to_owned(),
            key: MASK_STACK_KEY.to_owned(),
            source: self.mask_stack_source.clone(),
            params: MaskStack::params_bytes(stack),
            values: Default::default(),
            intensity: 1.0,
            lut: None,
            reveal_map: None,
            stages: Vec::new(),
        };
        self.shader(&pass);
        if !self.shaders.contains_key(MASK_STACK_KEY) {
            return self.mask_of(matte);
        }
        let (fitted_w, fitted_h) = geometry.fitted;
        let (scale_x, scale_y) = geometry.scale;
        let side = |fitted: u32, scale: f32| {
            ((fitted as f32 * scale).round() as u32).clamp(1, fitted.max(1))
        };
        let (width, height) = (side(fitted_w, scale_x), side(fitted_h, scale_y));
        let (source_size, source) = match matte {
            Some(matte) => ((matte.width(), matte.height()), self.upload(matte)),
            None => {
                let white = std::sync::Arc::clone(&self.white);
                ((1, 1), self.upload(&white))
            }
        };
        let target = self.claim(width, height);
        let lut_id = self.lut_group(None);
        let reveal_id = self.reveal_group(None);
        let shader = &self.shaders[MASK_STACK_KEY];
        let frame_block: [f32; 8] = [width as f32, height as f32, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        let frame_bytes: Vec<u8> = frame_block.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.queue.write_buffer(&shader.frame, 0, &frame_bytes);
        let mut params = pass.params;
        params.resize(shader.params.size() as usize, 0);
        self.queue.write_buffer(&shader.params, 0, &params);
        let view = self.pool[&(width, height)][target]
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("concat mask pass"),
            });
        {
            let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("concat mask pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            render.set_pipeline(&shader.pipeline);
            render.set_bind_group(0, &self.pool[&source_size][source].bind_group, &[]);
            render.set_bind_group(1, &shader.bind_group, &[]);
            render.set_bind_group(2, &self.luts[&lut_id], &[]);
            render.set_bind_group(3, &self.reveals[&reveal_id], &[]);
            render.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        (width, height, target)
    }

    /// The mask a draw binds: the layer's, uploaded, or the one white
    /// pixel for a layer without one.
    fn mask_of(&mut self, mask: Option<&Frame>) -> (u32, u32, usize) {
        match mask {
            Some(mask) => (mask.width(), mask.height(), self.upload(mask)),
            None => {
                let white = std::sync::Arc::clone(&self.white);
                (1, 1, self.upload(&white))
            }
        }
    }

    /// The source through its crop, flips and fit, drawn into a pooled
    /// texture of the fitted size over nothing: the picture as it will be
    /// seen, for the effects to run over. `source` is the pooled index of
    /// the upload.
    fn make_picture(
        &mut self,
        source: usize,
        source_size: (u32, u32),
        geometry: &Geometry,
        flip_h: bool,
        flip_v: bool,
    ) -> usize {
        let (width, height) = geometry.fitted;
        let mask = self.mask_of(None);
        let draws = vec![Draw {
            size: source_size,
            texture: source,
            blend: Blend::Normal,
            ground: None,
            mask,
        }];
        let corner = |x: f32, y: f32, u: f32, v: f32| {
            let (su, sv) = geometry.uv_of(u, v, flip_h, flip_v);
            Vertex {
                position: [x, y],
                uv: [su, sv],
                opacity: 1.0,
                scale: 1.0,
                offset: [0.0; 3],
                edges: [2.0, -1.0],
                pic: [u, v],
                shape_a: MaskUniform::NONE.a,
                shape_b: MaskUniform::NONE.b,
                shape_c: MaskUniform::NONE.c,
            }
        };
        let vertices = [
            corner(-1.0, 1.0, 0.0, 0.0),
            corner(1.0, 1.0, 1.0, 0.0),
            corner(-1.0, -1.0, 0.0, 1.0),
            corner(1.0, 1.0, 1.0, 0.0),
            corner(1.0, -1.0, 1.0, 1.0),
            corner(-1.0, -1.0, 0.0, 1.0),
        ];
        self.render_pooled(width, height, &draws, &vertices, wgpu::Color::TRANSPARENT)
    }

    /// A draw of a pooled texture the size of the output, over the whole
    /// of it: how a stack already drawn is used as the ground for more.
    fn push_pooled(
        &mut self,
        draws: &mut Vec<Draw>,
        vertices: &mut Vec<Vertex>,
        width: u32,
        height: u32,
        index: usize,
        opacity: f32,
    ) {
        let mask = self.mask_of(None);
        draws.push(Draw {
            size: (width, height),
            texture: index,
            blend: Blend::Normal,
            ground: None,
            mask,
        });
        let corner = |x: f32, y: f32, u: f32, v: f32| Vertex {
            position: [x, y],
            uv: [u, v],
            opacity: opacity.clamp(0.0, 1.0),
            scale: 1.0,
            offset: [0.0; 3],
            edges: [2.0, -1.0],
            pic: [u, v],
            shape_a: MaskUniform::NONE.a,
            shape_b: MaskUniform::NONE.b,
            shape_c: MaskUniform::NONE.c,
        };
        vertices.extend_from_slice(&[
            corner(-1.0, 1.0, 0.0, 0.0),
            corner(1.0, 1.0, 1.0, 0.0),
            corner(-1.0, -1.0, 0.0, 1.0),
            corner(1.0, 1.0, 1.0, 0.0),
            corner(1.0, -1.0, 1.0, 1.0),
            corner(-1.0, -1.0, 0.0, 1.0),
        ]);
    }

    /// Writes the quads for the next render, growing the buffer when a
    /// frame has more layers than any before it.
    fn write_vertices(&mut self, vertices: &[Vertex]) {
        if vertices.len() > self.vertex_capacity {
            self.vertex_capacity = vertices.len().next_power_of_two();
            self.vertices = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("concat quads"),
                size: (std::mem::size_of::<Vertex>() * self.vertex_capacity) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if !vertices.is_empty() {
            self.queue
                .write_buffer(&self.vertices, 0, as_bytes(vertices));
        }
    }

    /// Renders `draws` into a fresh pooled texture of `width` by `height`
    /// over `clear`, and returns its index: a stack drawn so far, kept on
    /// the GPU as the ground for a treatment or for the layers above it,
    /// or a picture made for its effects.
    fn render_pooled(
        &mut self,
        width: u32,
        height: u32,
        draws: &[Draw],
        vertices: &[Vertex],
        clear: wgpu::Color,
    ) -> usize {
        let target = self.claim(width, height);
        self.write_vertices(vertices);
        let texture = &self.pool[&(width, height)][target].texture;
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let encoder = self.encode(&view, texture, draws, clear);
        self.queue.submit([encoder.finish()]);
        target
    }

    /// Draws `plan` into a texture that stays on the GPU, and hands it
    /// back: `Rgba8Unorm`, bindable and renderable, exactly the plan's
    /// size. The texture is one of a small ring, so the caller may keep
    /// showing the previous one while this draws. `None` when the device
    /// is dead; the caller then falls back to [`Compositor::render`] on a
    /// CPU compositor.
    pub fn render_texture(&mut self, plan: &FramePlan) -> Option<wgpu::Texture> {
        if self.dead() {
            self.say_why(|| plan.summary());
            return None;
        }
        let (draws, vertices) = self.prepare(plan);
        self.write_vertices(&vertices);
        let (canvas, canvas_texture, canvas_view) = self.canvas(plan.width, plan.height);
        let texture = self.presentable(plan.width, plan.height);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.encode(&canvas_view, &canvas_texture, &draws, clear_of(plan.canvas));
        self.resolve(&mut encoder, (plan.width, plan.height), canvas, &view);
        self.queue.submit([encoder.finish()]);
        self.retire();
        Some(texture)
    }

    /// Runs `pass` once over a sixteen-pixel-square picture and waits at
    /// most `timeout` for the device: what a community package has to
    /// survive before it is enabled. A pass the driver refuses is an
    /// error; a pass that does not finish in time is an error too, and
    /// this compositor is dead from then on, since a device mid-hang
    /// cannot be trusted with the next frame.
    pub fn trial(&mut self, pass: &ShaderPass, timeout: std::time::Duration) -> Result<(), String> {
        self.trial_at(pass, 16, timeout)
    }

    /// [`WgpuCompositor::trial`] over a picture `side` pixels square. A
    /// loop that is bounded but enormous costs a sixteen-pixel trial
    /// nothing and a real frame minutes; a trial at a few hundred pixels
    /// a side is what tells the two apart (audit 2026-09-23, #7).
    pub fn trial_at(
        &mut self,
        pass: &ShaderPass,
        side: u32,
        timeout: std::time::Duration,
    ) -> Result<(), String> {
        if self.dead() {
            return Err("the GPU device is dead".to_owned());
        }
        let side = side.max(1);
        let mut picture = Frame::transparent(side, side);
        picture.fill([128, 96, 64, 255]);
        let mut layer =
            PlannedLayer::picture(crate::plan::detached_clip(), std::sync::Arc::new(picture));
        layer.effects = vec![pass.clone()];
        let plan = FramePlan {
            layers: vec![layer],
            ..FramePlan::empty(side, side)
        };
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (draws, vertices) = self.prepare(&plan);
        if self.refused.contains(&pass.key) {
            let _ = pollster::block_on(scope.pop());
            return Err("the driver refused the pass's pipeline".to_owned());
        }
        self.write_vertices(&vertices);
        let (canvas, canvas_texture, canvas_view) = self.canvas(side, side);
        let texture = self.presentable(side, side);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.encode(&canvas_view, &canvas_texture, &draws, wgpu::Color::BLACK);
        self.resolve(&mut encoder, (side, side), canvas, &view);
        self.queue.submit([encoder.finish()]);
        let waited = self.wait_for(None, timeout, false);
        let refused = pollster::block_on(scope.pop());
        self.retire();
        if let Some(error) = refused {
            return Err(format!("the driver refused the pass: {error}"));
        }
        match waited {
            Ok(_) => Ok(()),
            Err(error) => {
                self.dead = true;
                Err(format!(
                    "the pass did not finish within {timeout:?}: {error}"
                ))
            }
        }
    }

    /// `passes` over a picture `side` pixels square of one colour, straight
    /// RGBA in the working space, and the colour of its middle pixel after
    /// them, read back in the half floats the working space holds: what an
    /// effect package's probes are checked against, with nothing between
    /// the shaders and the numbers - no upload's gamma on the way in, no
    /// resolve's clipping on the way out. The passes see the timeline at
    /// `seconds`, their clip just begun. None when the device is dead or
    /// the read-back fails.
    pub fn probe(
        &mut self,
        passes: &[ShaderPass],
        colour: [f32; 4],
        side: u32,
        seconds: f32,
    ) -> Option<[f32; 4]> {
        // The probe writes and reads half floats: on the eight-bit fallback
        // it has nothing to say, and the caller treats it as untested.
        if self.dead() || self.work != WORK {
            return None;
        }
        let side = side.max(1);
        self.used.values_mut().for_each(|used| *used = 0);
        self.composites += 1;
        let source = self.filled(side, colour);
        let drawn = self.run_passes(side, side, source, passes, (seconds, seconds), None);
        self.middle_of(side, drawn)
    }

    /// [`WgpuCompositor::probe`] for a transition: `pass` combining a
    /// picture of `from` with one of `to`, and the middle pixel of the cut.
    /// None when the device is dead, the shader will not build, or the
    /// read-back fails.
    pub fn probe_transition(
        &mut self,
        pass: &TransitionPass,
        from: [f32; 4],
        to: [f32; 4],
        side: u32,
        seconds: f32,
    ) -> Option<[f32; 4]> {
        if self.dead() || self.work != WORK {
            return None;
        }
        let side = side.max(1);
        self.used.values_mut().for_each(|used| *used = 0);
        self.composites += 1;
        let from_index = self.filled(side, from);
        let to_index = self.filled(side, to);
        let target = self.claim(side, side);
        let pool = &self.pool[&(side, side)];
        let view = |index: usize| {
            pool[index]
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let (from_view, to_view, target_view) = (view(from_index), view(to_index), view(target));
        let Some(encoder) = self.encode_transition(
            side,
            side,
            seconds,
            &from_view,
            &to_view,
            pass,
            &target_view,
        ) else {
            self.retire();
            return None;
        };
        self.queue.submit([encoder.finish()]);
        self.middle_of(side, target)
    }

    /// A pooled texture `side` square claimed and filled with `colour`,
    /// written straight into its half floats.
    fn filled(&mut self, side: u32, colour: [f32; 4]) -> usize {
        let index = self.claim(side, side);
        let texel: Vec<u8> = colour
            .iter()
            .flat_map(|channel| half::f16::from_f32(*channel).to_le_bytes())
            .collect();
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.pool[&(side, side)][index].texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &texel.repeat((side * side) as usize),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side * WORK_BYTES as u32),
                rows_per_image: Some(side),
            },
            wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
        );
        index
    }

    /// The middle texel of the pooled texture at `index`, `side` square,
    /// read back as floats; the composite retired whether or not it reads.
    fn middle_of(&mut self, side: u32, index: usize) -> Option<[f32; 4]> {
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("concat probe"),
            size: wgpu::COPY_BYTES_PER_ROW_ALIGNMENT.into(),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("concat probe"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.pool[&(side, side)][index].texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: side / 2,
                    y: side / 2,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                    rows_per_image: Some(1),
                },
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (mapped_tx, mapped_rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = mapped_tx.send(result);
        });
        let waited = self.wait();
        self.retire();
        if let Err(error) = waited {
            // A device that does not answer a one-pixel read is not one to
            // draw the next frame on.
            log::error!("GPU probe: the device did not finish the pass: {error}");
            self.dead = true;
            return None;
        }
        if !matches!(self.answered(&mapped_rx), Some(Ok(()))) {
            return None;
        }
        let data = slice.get_mapped_range().ok()?;
        let mut out = [0.0; 4];
        for (channel, bytes) in out
            .iter_mut()
            .zip(data[..WORK_BYTES as usize].chunks_exact(2))
        {
            *channel = half::f16::from_le_bytes([bytes[0], bytes[1]]).to_f32();
        }
        Some(out)
    }

    /// The render passes: every draw over `clear` into `view`, which is a
    /// view of `target`. One pass, except that a Lighten or Darken layer
    /// needs the ground as it stands: the pass ends, the target is copied
    /// into the draw's ground texture, and a new pass loads what is there
    /// and carries on. Returns the encoder so the caller can add a readback
    /// before submitting.
    fn encode(
        &self,
        view: &wgpu::TextureView,
        target: &wgpu::Texture,
        draws: &[Draw],
        clear: wgpu::Color,
    ) -> wgpu::CommandEncoder {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("concat composite"),
            });
        let size = (target.width(), target.height());
        let mut load = wgpu::LoadOp::Clear(clear);
        let mut pending: Vec<(usize, &Draw)> = Vec::new();
        for (index, draw) in draws.iter().enumerate() {
            let Some(ground) = draw.ground else {
                pending.push((index, draw));
                continue;
            };
            self.draw_segment(&mut encoder, view, size, load, &pending);
            pending.clear();
            load = wgpu::LoadOp::Load;
            encoder.copy_texture_to_texture(
                target.as_image_copy(),
                self.pool[&size][ground].texture.as_image_copy(),
                wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
            );
            self.draw_segment(&mut encoder, view, size, load, &[(index, draw)]);
        }
        if !pending.is_empty() || matches!(load, wgpu::LoadOp::Clear(_)) {
            self.draw_segment(&mut encoder, view, size, load, &pending);
        }
        encoder
    }

    /// One render pass over `view`, `size` pixels: these draws, in order,
    /// each with the pipeline its blend wants.
    fn draw_segment(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size: (u32, u32),
        load: wgpu::LoadOp<wgpu::Color>,
        draws: &[(usize, &Draw)],
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("concat composite"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        for &(index, draw) in draws {
            match draw.ground {
                Some(ground) => {
                    let which = usize::from(draw.blend == Blend::Darken);
                    pass.set_pipeline(&self.ground_pipelines[which]);
                    pass.set_bind_group(2, &self.pool[&size][ground].bind_group, &[]);
                }
                None => {
                    let which = Blend::ALL
                        .iter()
                        .position(|mode| *mode == draw.blend)
                        .unwrap_or(0);
                    pass.set_pipeline(&self.pipelines[which]);
                }
            }
            pass.set_bind_group(0, &self.pool[&draw.size][draw.texture].bind_group, &[]);
            let (mask_w, mask_h, mask) = draw.mask;
            pass.set_bind_group(1, &self.pool[&(mask_w, mask_h)][mask].bind_group, &[]);
            let first = (index * 6) as u32;
            pass.draw(first..first + 6, 0..1);
        }
    }

    /// Lets the pool go down to `share` of its budget, least recently drawn
    /// first: what the monitor asks for when playback stops, so a pool that
    /// filled while frames streamed past does not keep that memory while
    /// the picture sits still. A scrub back over what was let go uploads
    /// it again from the frame cache, which is quick.
    pub fn shrink_pool(&mut self, share: f64) {
        let keep = (self.pool_budget as f64 * share.clamp(0.0, 1.0)) as u64;
        while self.pool_bytes > keep {
            let oldest = self
                .pool
                .iter()
                .flat_map(|(key, pool)| {
                    pool.iter()
                        .enumerate()
                        .map(move |(slot, texture)| (*key, slot, texture.drawn))
                })
                .min_by_key(|(_, _, drawn)| *drawn);
            let Some((key, slot, _)) = oldest else {
                break;
            };
            self.pool
                .get_mut(&key)
                .expect("found above")
                .swap_remove(slot);
            self.pool_bytes -= u64::from(key.0) * u64::from(key.1) * self.work_bytes();
            self.pool_textures -= 1;
        }
    }

    /// The most the layer pool holds, in bytes; see [`pool_budget_for`].
    pub fn pool_budget(&self) -> u64 {
        self.pool_budget
    }

    /// Retires texture sizes the timeline has moved past. 300 unclaimed
    /// composites (ten seconds of 30fps export) says a size is gone for
    /// good, not just between two clips of it.
    fn retire(&mut self) {
        for (&key, used) in &self.used {
            let idle = self.idle.entry(key).or_insert(0);
            *idle = if *used == 0 { *idle + 1 } else { 0 };
        }
        let doomed: Vec<(u32, u32)> = self
            .idle
            .iter()
            .filter(|(_, idle)| **idle > 300)
            .map(|(key, _)| *key)
            .collect();
        for key in doomed {
            if let Some(pool) = self.pool.remove(&key) {
                self.pool_bytes -=
                    pool.len() as u64 * u64::from(key.0) * u64::from(key.1) * self.work_bytes();
                self.pool_textures -= pool.len();
            }
            self.used.remove(&key);
            self.idle.remove(&key);
            self.staging.remove(&key);
            self.deep_staging.remove(&key);
        }
        Self::trim(
            &mut self.luts,
            &mut self.luts_drawn,
            LUT_CACHE,
            self.composites,
        );
        Self::trim(
            &mut self.reveals,
            &mut self.reveals_drawn,
            REVEAL_CACHE,
            self.composites,
        );
        // A device of this process ran out of memory since the last
        // composite: the card is fuller than the budget allowed for -
        // other programs took theirs, or the decoders and the window hold
        // more than was thought - so the pool holds half as much from now
        // on, and lets the rest go below. Every draw refused for memory
        // until then was a frame lost, and in #873 the device next.
        let pressure = crate::memory::pressure();
        if pressure != self.pressure_seen {
            self.pressure_seen = pressure;
            let halved = (self.pool_budget / 2).max(POOL_FLOOR);
            if halved < self.pool_budget {
                log::warn!(
                    "compositor: the card ran out of memory; its layer textures held to {} from {}",
                    concat_log::bytes(halved),
                    concat_log::bytes(self.pool_budget)
                );
                self.pool_budget = halved;
            }
        }
        // Back under budget, least recently drawn first, never a texture
        // this composite claimed: a pool grows past the budget only when
        // one composite needs that much.
        while self.pool_bytes > self.pool_budget || self.pool_textures > POOL_TEXTURES {
            let oldest = self
                .pool
                .iter()
                .flat_map(|(key, pool)| {
                    let claimed = self.used.get(key).copied().unwrap_or(0);
                    (claimed..pool.len()).map(move |slot| (*key, slot, pool[slot].drawn))
                })
                .min_by_key(|(_, _, drawn)| *drawn);
            let Some((key, slot, _)) = oldest else {
                break;
            };
            self.pool
                .get_mut(&key)
                .expect("found above")
                .swap_remove(slot);
            self.pool_bytes -= u64::from(key.0) * u64::from(key.1) * self.work_bytes();
            self.pool_textures -= 1;
        }
    }

    /// `cache` down to `cap` entries, least recently used first by `drawn`,
    /// keeping whatever composite `now` used.
    fn trim(
        cache: &mut HashMap<u64, wgpu::BindGroup>,
        drawn: &mut HashMap<u64, u64>,
        cap: usize,
        now: u64,
    ) {
        if cache.len() <= cap {
            return;
        }
        let mut oldest: Vec<(u64, u64)> = cache
            .keys()
            .map(|id| (drawn.get(id).copied().unwrap_or(0), *id))
            .filter(|(when, _)| *when < now)
            .collect();
        oldest.sort_unstable();
        for (_, id) in oldest.into_iter().take(cache.len() - cap) {
            cache.remove(&id);
            drawn.remove(&id);
        }
    }

    /// Whether the frame being drawn goes to an HDR file: an HDR plan, with
    /// HDR delivery on (`Compositor::deliver_hdr`).
    fn delivering_hdr(&self) -> bool {
        self.deliver_hdr && self.output != concat_core::frame::Signal::Sdr
    }

    /// Whether the frame being drawn comes back sixteen bits a channel: for
    /// an HDR file, or for a ten-bit SDR one.
    fn delivering_deep(&self) -> bool {
        self.delivering_hdr() || self.deliver_deep_sdr
    }

    /// The signal a frame read back is in: the plan's output for an HDR
    /// file, and SDR otherwise - an HDR timeline rolled off for an SDR file
    /// is SDR by then.
    fn delivered_signal(&self) -> concat_core::frame::Signal {
        if self.delivering_hdr() {
            self.output
        } else {
            concat_core::frame::Signal::Sdr
        }
    }

    /// The reusable readback target for this output size: eight bits a
    /// channel for an SDR frame, sixteen-bit integers for an HDR file's or
    /// a ten-bit SDR one's.
    fn target(&mut self, width: u32, height: u32) -> &Target {
        let deep = self.delivering_deep();
        let slot = if deep {
            &mut self.deep_target
        } else {
            &mut self.target
        };
        let stale = slot
            .as_ref()
            .is_none_or(|target| target.width != width || target.height != height);
        if stale {
            let (format, bytes) = if deep {
                (wgpu::TextureFormat::Rgba16Uint, 8)
            } else {
                (wgpu::TextureFormat::Rgba8Unorm, 4)
            };
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("concat output"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let padded_row = (width as usize * bytes).div_ceil(ROW_ALIGN) * ROW_ALIGN;
            let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("concat readback"),
                size: (padded_row * height as usize) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            *slot = Some(Target {
                width,
                height,
                texture,
                staging,
                padded_row,
            });
        }
        slot.as_ref().expect("just ensured")
    }

    /// The readback target `target` last ensured for the frame in hand.
    fn current_target(&self) -> &Target {
        if self.delivering_deep() {
            self.deep_target.as_ref()
        } else {
            self.target.as_ref()
        }
        .expect("ensured by target")
    }

    /// Claims a pooled texture of the layer's size holding the frame's
    /// pixels: the one that already does, moved into this frame's claimed
    /// run, or a fresh claim with the pixels uploaded into it.
    fn upload(&mut self, frame: &Frame) -> usize {
        use concat_core::frame::{Depth, Signal};
        let key = (frame.width(), frame.height());
        // An HDR frame kept HDR for an HDR timeline is another picture
        // from the same frame conformed for an SDR one, so it is held
        // apart: frame ids count up from one, and never reach the top bit.
        let keep = frame.depth() == Depth::Sixteen
            && matches!(frame.signal(), Signal::Hlg | Signal::Pq)
            && self.output != Signal::Sdr;
        let identity = frame.id() | if keep { 1 << 63 } else { 0 };
        let used = self.used.get(&key).copied().unwrap_or(0);
        if let Some(pool) = self.pool.get_mut(&key)
            && let Some(found) = (used..pool.len()).find(|&slot| pool[slot].holds == identity)
        {
            pool.swap(used, found);
            pool[used].drawn = self.composites;
            *self.used.entry(key).or_insert(0) = used + 1;
            return used;
        }
        let index = self.claim(frame.width(), frame.height());
        self.uploads += 1;
        self.pool.get_mut(&key).expect("just claimed")[index].holds = identity;
        // The eight bits go into this size's staging texture, and a copy
        // on the GPU brings them into the pooled texture in the working
        // format - the one place a frame's pixels change format, and where
        // a clip's own colour will be brought into the working space. The
        // write lands before the submit that copies it, and the next
        // upload's write after it, so one staging texture a size serves.
        let deep = frame.depth() == Depth::Sixteen;
        let (staging, staging_group) = if deep {
            self.deep_staging_for(frame.width(), frame.height())
        } else {
            self.staging_for(frame.width(), frame.height())
        };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &staging,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            frame.pixels(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(frame.width() * frame.bytes_per_pixel() as u32),
                rows_per_image: Some(frame.height()),
            },
            wgpu::Extent3d {
                width: frame.width(),
                height: frame.height(),
                depth_or_array_layers: 1,
            },
        );
        let view = self.pool[&key][index]
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("concat upload"),
            });
        let pipeline = if deep {
            &self.deep_pipelines[match (frame.signal(), keep) {
                (Signal::Hlg, false) => 1,
                (Signal::Pq, false) => 2,
                (Signal::Hlg, true) => 3,
                (Signal::Pq, true) => 4,
                (Signal::SdrWide, _) => 0,
                (Signal::Sdr, _) => 5,
            }]
        } else {
            &self.upload_pipeline
        };
        Self::copy(&mut encoder, pipeline, &staging_group, &view);
        self.queue.submit([encoder.finish()]);
        index
    }

    /// A pooled texture of the output's size, claimed for the composite in
    /// hand, to draw the frame into in the working format before it is
    /// resolved into eight bits: its index, the texture, and a view of it.
    fn canvas(&mut self, width: u32, height: u32) -> (usize, wgpu::Texture, wgpu::TextureView) {
        let index = self.claim(width, height);
        let texture = self.pool[&(width, height)][index].texture.clone();
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (index, texture, view)
    }

    /// Records the finished frame on the pooled `canvas` of `size` copied
    /// into `into`, eight bits a channel: the one conversion out of the
    /// working format, where the timeline's output transform is - as it is
    /// for SDR, rolled off for an HDR timeline on an SDR screen.
    fn resolve(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        size: (u32, u32),
        canvas: usize,
        into: &wgpu::TextureView,
    ) {
        let pipeline = if self.delivering_hdr() {
            &self.hdr_pipelines[usize::from(self.output == concat_core::frame::Signal::Pq)]
        } else if self.deliver_deep_sdr {
            &self.deep_sdr_pipelines[usize::from(self.output != concat_core::frame::Signal::Sdr)]
        } else {
            let sdr = self.output == concat_core::frame::Signal::Sdr;
            match (self.see_through, sdr) {
                (false, true) => &self.resolve_pipeline,
                (false, false) => &self.tone_mapped_pipeline,
                (true, true) => &self.straight_pipelines[0],
                (true, false) => &self.straight_pipelines[1],
            }
        };
        Self::copy(
            encoder,
            pipeline,
            &self.pool[&size][canvas].bind_group,
            into,
        );
    }

    /// This size's sixteen-bit staging texture and its bind group, made on
    /// first use.
    fn deep_staging_for(&mut self, width: u32, height: u32) -> (wgpu::Texture, wgpu::BindGroup) {
        if let Some((texture, group)) = self.deep_staging.get(&(width, height)) {
            return (texture.clone(), group.clone());
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("concat deep staging"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("concat deep staging"),
            layout: &self.deep_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        self.deep_staging
            .insert((width, height), (texture.clone(), group.clone()));
        (texture, group)
    }

    /// This size's staging texture and its bind group, made on first use.
    fn staging_for(&mut self, width: u32, height: u32) -> (wgpu::Texture, wgpu::BindGroup) {
        if let Some((texture, group)) = self.staging.get(&(width, height)) {
            return (texture.clone(), group.clone());
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("concat staging"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let group = self.bind_group_of(&texture, "concat staging");
        self.staging
            .insert((width, height), (texture.clone(), group.clone()));
        (texture, group)
    }

    /// A bind group for `texture` in the layer layout: the picture and the
    /// sampler.
    fn bind_group_of(&self, texture: &wgpu::Texture, label: &str) -> wgpu::BindGroup {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    /// Records a texel-for-texel copy of the picture bound by `from` into
    /// `into`, through `pipeline`: the upload's or the resolve's.
    fn copy(
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        from: &wgpu::BindGroup,
        into: &wgpu::TextureView,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("concat copy"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: into,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, from, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Claims a pooled texture of this size, blank, for a pass to draw into.
    fn claim(&mut self, width: u32, height: u32) -> usize {
        let key = (width, height);
        let bytes = u64::from(width) * u64::from(height) * self.work_bytes();
        let used = *self.used.entry(key).or_insert(0);
        let pool = self.pool.entry(key).or_default();
        // The texture to draw into, from the ones not claimed yet this
        // composite: one holding no frame, first; else a new one, while the
        // pool is under budget, so the frames it holds stay cached; else
        // the least recently drawn frame gives its texture up.
        let spare = (used..pool.len())
            .find(|&slot| pool[slot].holds == 0)
            .or_else(|| {
                (self.pool_bytes + bytes > self.pool_budget || self.pool_textures >= POOL_TEXTURES)
                    .then(|| (used..pool.len()).min_by_key(|&slot| pool[slot].drawn))
                    .flatten()
            });
        if let Some(slot) = spare {
            pool.swap(used, slot);
        } else {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("concat layer"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.work,
                // A render attachment too: a shader pass draws one pooled
                // texture into another of the same size. A copy source and
                // destination for the ground a Lighten or Darken reads.
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("concat layer"),
                layout: &self.bind_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            pool.push(PooledTexture {
                texture,
                bind_group,
                holds: 0,
                drawn: 0,
            });
            let last = pool.len() - 1;
            pool.swap(used, last);
            self.pool_bytes += bytes;
            self.pool_textures += 1;
        }

        let pool = self.pool.get_mut(&key).expect("claimed from above");
        // Whatever is drawn into it next is not the frame it held.
        pool[used].holds = 0;
        pool[used].drawn = self.composites;
        *self.used.get_mut(&key).expect("counted above") = used + 1;
        used
    }

    /// The compiled pipeline for a pass, built the first time its key is
    /// seen. The catalogue validated the module at load, so a failure here
    /// is a driver disagreement: it is caught in an error scope, logged,
    /// and the pass is skipped from then on - the layer draws untreated -
    /// rather than reaching wgpu's uncaptured-error handler, which ends
    /// the process (audit 2026-09-23, #7).
    fn shader(&mut self, pass: &ShaderPass) {
        if self.shaders.contains_key(&pass.key) || self.refused.contains(&pass.key) {
            return;
        }
        let forge = self.forge(std::slice::from_ref(pass));
        self.adopt(forge.compile(pass));
    }

    /// What compiling `passes` takes, apart from this compositor: its
    /// device and the layouts their pipelines are built against, so they
    /// can be compiled on another thread while this one draws, and handed
    /// back with [`WgpuCompositor::adopt`]. A package compiles in 86 ms
    /// on an M5 on average, and Chroma Key in 580: compiled at its first
    /// drawing, every effect's first frame - a look previewed from the
    /// Library under the pointer - waited that long.
    pub fn forge(&mut self, passes: &[ShaderPass]) -> ShaderForge {
        let pictures = passes
            .iter()
            .map(|pass| pass.stages.len())
            .filter(|count| *count > 0)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|count| (count, self.pictures_layout(count)))
            .collect();
        ShaderForge {
            device: self.device.clone(),
            work: self.work,
            bind_layout: self.bind_layout.clone(),
            uniform_layout: self.uniform_layout.clone(),
            lut_layout: self.lut_layout.clone(),
            reveal_layout: self.reveal_layout.clone(),
            pictures,
        }
    }

    /// Keeps a pass [`ShaderForge::compile`] compiled, or that the driver
    /// refused it, unless this compositor has its own already.
    pub fn adopt(&mut self, forged: ForgedShader) {
        if self.shaders.contains_key(&forged.key) || self.refused.contains(&forged.key) {
            return;
        }
        match forged.compiled {
            Some(compiled) => {
                self.shaders.insert(forged.key, compiled);
            }
            None => {
                self.refused.insert(forged.key);
            }
        }
    }

    /// Whether this compositor holds `key`'s pipeline already.
    pub fn has_shader(&self, key: &str) -> bool {
        self.shaders.contains_key(key) || self.refused.contains(key)
    }

    /// Group 0 of a package whose passes draw `pictures` pictures: the
    /// layer and its sampler where a single pass binds them, then each
    /// picture, in the passes' order. Made once for each count.
    fn pictures_layout(&mut self, pictures: usize) -> wgpu::BindGroupLayout {
        if let Some(layout) = self.pictures_layouts.get(&pictures) {
            return layout.clone();
        }
        let entries: Vec<wgpu::BindGroupLayoutEntry> = [picture_entry(0), sampler_entry(1)]
            .into_iter()
            .chain((0..pictures as u32).map(|picture| picture_entry(2 + picture)))
            .collect();
        let layout = self
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("concat pass pictures"),
                entries: &entries,
            });
        self.pictures_layouts.insert(pictures, layout.clone());
        layout
    }

    /// The compiled pipeline for a transition, built the first time its key is
    /// seen. Mirrors [`WgpuCompositor::shader`] but binds two input pictures at
    /// group 0 and lets the shader own the blend.
    fn transition_shader(&mut self, pass: &TransitionPass) {
        if self.transitions.contains_key(&pass.key) || self.refused.contains(&pass.key) {
            return;
        }
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(&pass.key),
                source: wgpu::ShaderSource::Wgsl(pass.source.as_ref().into()),
            });
        let layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(&pass.key),
                bind_group_layouts: &[
                    Some(&self.transition_layout),
                    Some(&self.uniform_layout),
                    Some(&self.lut_layout),
                ],
                immediate_size: 0,
            });
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(&pass.key),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.work,
                        // The transition owns the mix; the pipeline does none.
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        if let Some(error) = pollster::block_on(scope.pop()) {
            log::error!(
                "transition {}: the driver refused its pipeline: {error}",
                pass.key
            );
            self.refused.insert(pass.key.clone());
            return;
        }
        let frame = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("concat transition frame"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("concat transition params"),
            size: pass.params.len().max(ShaderPass::MIN_PARAMS) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("concat transition uniforms"),
            layout: &self.uniform_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        self.transitions.insert(
            pass.key.clone(),
            CompiledShader {
                pipeline,
                frame,
                params,
                bind_group,
                stages: Vec::new(),
            },
        );
    }

    /// The render pass that combines two pictures through `pass`, the
    /// transition's shader, into `target`: recorded, not submitted. `None`
    /// when the shader will not build.
    #[allow(clippy::too_many_arguments)]
    fn encode_transition(
        &mut self,
        width: u32,
        height: u32,
        time: f32,
        from_view: &wgpu::TextureView,
        to_view: &wgpu::TextureView,
        pass: &TransitionPass,
        target: &wgpu::TextureView,
    ) -> Option<wgpu::CommandEncoder> {
        self.transition_shader(pass);
        if !self.transitions.contains_key(&pass.key) {
            return None;
        }
        let lut_id = self.lut_group(pass.lut.as_deref());
        let inputs = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("concat transition inputs"),
            layout: &self.transition_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(from_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(to_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        // The frame block carries progress where a pass carries intensity.
        {
            let shader = &self.transitions[&pass.key];
            let frame_block: [f32; 4] = [width as f32, height as f32, time, pass.progress];
            let frame_bytes: Vec<u8> = frame_block.iter().flat_map(|v| v.to_le_bytes()).collect();
            self.queue.write_buffer(&shader.frame, 0, &frame_bytes);
            let mut params = pass.params.clone();
            params.resize(shader.params.size() as usize, 0);
            self.queue.write_buffer(&shader.params, 0, &params);
        }

        let shader = &self.transitions[&pass.key];
        let lut_group = &self.luts[&lut_id];
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("concat transition"),
            });
        {
            let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("concat transition"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            render.set_pipeline(&shader.pipeline);
            render.set_bind_group(0, &inputs, &[]);
            render.set_bind_group(1, &shader.bind_group, &[]);
            render.set_bind_group(2, lut_group, &[]);
            render.draw(0..3, 0..1);
        }
        Some(encoder)
    }

    /// A packaged transition drawn whole on the GPU and handed back as a
    /// texture, as [`WgpuCompositor::render_texture`] hands back a plan:
    /// `from` and `to` drawn into targets of their own, then combined
    /// through `pass` into a presentable texture. Nothing is read back or
    /// uploaded again, where [`Compositor::combine`] reads both pictures
    /// back and uploads them - three round trips a frame, which is what
    /// the monitor paid for every frame of a transition. `None` when the
    /// device is dead or the shader will not build; the caller falls back.
    pub fn render_transition_texture(
        &mut self,
        from: &FramePlan,
        to: &FramePlan,
        pass: &TransitionPass,
    ) -> Option<wgpu::Texture> {
        if self.dead() {
            return None;
        }
        let (width, height, time) = (from.width, from.height, from.seconds());
        let [from_texture, to_texture] = self.stages(width, height);
        for (plan, texture) in [(from, &from_texture), (to, &to_texture)] {
            let (draws, vertices) = self.prepare(plan);
            self.write_vertices(&vertices);
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let encoder = self.encode(&view, texture, &draws, clear_of(plan.canvas));
            self.queue.submit([encoder.finish()]);
        }
        let from_view = from_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let to_view = to_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let (canvas, _, canvas_view) = self.canvas(width, height);
        let out = self.presentable(width, height);
        let out_view = out.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.encode_transition(
            width,
            height,
            time,
            &from_view,
            &to_view,
            pass,
            &canvas_view,
        )?;
        self.resolve(&mut encoder, (width, height), canvas, &out_view);
        self.queue.submit([encoder.finish()]);
        self.retire();
        Some(out)
    }

    /// The two transition stages at this size, made on first use.
    fn stages(&mut self, width: u32, height: u32) -> [wgpu::Texture; 2] {
        if let Some((w, h, stages)) = &self.stages
            && (*w, *h) == (width, height)
        {
            return stages.clone();
        }
        let make = || {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("concat transition stage"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.work,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let stages = [make(), make()];
        self.stages = Some((width, height, stages.clone()));
        stages
    }

    /// The bind group for a pass's table, uploaded the first time its id is
    /// seen, and the identity's for a pass without one. Returns the id the
    /// group is filed under.
    fn lut_group(&mut self, lut: Option<&Lut>) -> u64 {
        static IDENTITY: std::sync::OnceLock<Lut> = std::sync::OnceLock::new();
        let lut = lut.unwrap_or_else(|| IDENTITY.get_or_init(|| Lut::identity(2)));
        self.luts_drawn.insert(lut.id, self.composites);
        if self.luts.contains_key(&lut.id) {
            return lut.id;
        }
        let size = lut.size;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("concat lut"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: size,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            // Half floats, filterable everywhere: see `Lut` for why not
            // bytes.
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let halves: Vec<u8> = lut
            .rgba
            .iter()
            .flat_map(|value| half::f16::from_f32(*value).to_le_bytes())
            .collect();
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &halves,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * WORK_BYTES as u32),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: size,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("concat lut"),
            layout: &self.lut_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.luts.insert(lut.id, bind_group);
        lut.id
    }

    /// The bind group for a title's reveal map, uploaded the first time its
    /// id is seen, and the identity's - reveals everything - for a pass
    /// without one. Mirrors [`WgpuCompositor::lut_group`]. Returns the id
    /// the group is filed under.
    fn reveal_group(&mut self, reveal: Option<&RevealMap>) -> u64 {
        static IDENTITY: std::sync::OnceLock<RevealMap> = std::sync::OnceLock::new();
        let reveal = reveal.unwrap_or_else(|| IDENTITY.get_or_init(RevealMap::identity));
        self.reveals_drawn.insert(reveal.id, self.composites);
        if self.reveals.contains_key(&reveal.id) {
            return reveal.id;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("concat reveal map"),
            size: wgpu::Extent3d {
                width: reveal.width,
                height: reveal.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &reveal.gray,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(reveal.width),
                rows_per_image: Some(reveal.height),
            },
            wgpu::Extent3d {
                width: reveal.width,
                height: reveal.height,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("concat reveal map"),
            layout: &self.reveal_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.reveals.insert(reveal.id, bind_group);
        reveal.id
    }

    /// Runs `passes` over the pooled texture `source` of `width` × `height`,
    /// and returns the index of the last texture drawn. The passes take
    /// turns between two pooled textures of the same size - each reads the
    /// one the pass before it drew and draws into the other - so a stack of
    /// effects costs two textures, not one a pass: at 8K a pass's texture
    /// is 265 MB. `source` is only ever read, so a cached frame stays as it
    /// was. Each pass is its own submission, which is what makes drawing
    /// into the texture two passes back safe, and keeps the uniforms a pass
    /// wrote the ones it reads.
    ///
    /// A package drawn in several passes draws its stages into pictures of
    /// their own first, in the same submission (see [`Self::run_stages`]).
    /// Those are claimed from the pool the first time a size is wanted and
    /// handed from one package to the next, so a stack of blurs costs one
    /// set of them.
    fn run_passes(
        &mut self,
        width: u32,
        height: u32,
        source: usize,
        passes: &[ShaderPass],
        (time, clip_start): (f32, f32),
        stream: Option<MotionSource>,
    ) -> usize {
        let mut current = source;
        let mut turns: [Option<usize>; 2] = [None, None];
        let mut drawn = 0;
        let mut spare: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (slot, pass) in passes.iter().enumerate() {
            // A pass the driver refused does not take a turn, so the next
            // one never draws into the texture it reads.
            let target = match turns[drawn % 2] {
                Some(target) => target,
                None => {
                    let target = self.claim(width, height);
                    turns[drawn % 2] = Some(target);
                    target
                }
            };
            self.shader(pass);
            let lut_id = self.lut_group(pass.lut.as_deref());
            let reveal_id = self.reveal_group(pass.reveal_map.as_deref());
            // A pass the driver refused leaves the picture as it was.
            if !self.shaders.contains_key(&pass.key) {
                continue;
            }
            if !pass.stages.is_empty() {
                // Only the built-in blur's first two stages are temporal.
                // Trials and single-picture probes use its still fallback.
                let history = stream
                    .filter(|_| {
                        pass.key.starts_with("concat.live-motion-blur@1#")
                            && pass.stages.len() == 3
                            && pass.stages[0].entry == "fs_motion_now"
                            && pass.stages[1].entry == "fs_motion_before"
                            && pass.stages[0].shrink == [4, 4]
                            && pass.stages[1].shrink == [4, 4]
                    })
                    .map(|id| {
                        let h = self.motion.entry((id, slot)).or_default();
                        h.advance(
                            &self.device,
                            self.work,
                            (width, height),
                            time,
                            self.composites,
                        )
                    });
                self.run_stages(
                    (width, height),
                    (current, target),
                    pass,
                    ([time, time - clip_start], history),
                    (lut_id, reveal_id),
                    &mut spare,
                );
                current = target;
                drawn += 1;
                continue;
            }
            let shader = &self.shaders[&pass.key];
            let lut_group = &self.luts[&lut_id];
            let reveal_group = &self.reveals[&reveal_id];
            let frame_block: [f32; 6] = [
                width as f32,
                height as f32,
                time,
                pass.intensity,
                time - clip_start,
                0.0,
            ];
            let frame_bytes: Vec<u8> = frame_block.iter().flat_map(|v| v.to_le_bytes()).collect();
            self.queue.write_buffer(&shader.frame, 0, &frame_bytes);
            let mut params = pass.params.clone();
            params.resize(shader.params.size() as usize, 0);
            self.queue.write_buffer(&shader.params, 0, &params);

            let pool = &self.pool[&(width, height)];
            let view = pool[target]
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("concat pass"),
                });
            {
                let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("concat pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                render.set_pipeline(&shader.pipeline);
                render.set_bind_group(0, &pool[current].bind_group, &[]);
                render.set_bind_group(1, &shader.bind_group, &[]);
                render.set_bind_group(2, lut_group, &[]);
                render.set_bind_group(3, reveal_group, &[]);
                render.draw(0..3, 0..1);
            }
            self.queue.submit([encoder.finish()]);
            current = target;
            drawn += 1;
        }
        current
    }

    /// One package drawn in several passes, over the pooled texture `layer`,
    /// `width` by `height`, and into the pooled texture `into` of the same
    /// size: each stage into a picture of its own - from `spare` where one
    /// of its size is free, else claimed - then the last pass into `into`,
    /// all in one submission. Every pass binds the layer and the pictures
    /// drawn before it, a blank for the rest, its own among them. `time` is
    /// the timeline's seconds and `clip_time` the clip's; `lut_id` and
    /// `reveal_id` name the tables every pass binds. The pictures go back
    /// to `spare` for the next package.
    fn run_stages(
        &mut self,
        (width, height): (u32, u32),
        (layer, into): (usize, usize),
        pass: &ShaderPass,
        ([time, clip_time], history): ([f32; 2], Option<MotionViews>),
        (lut_id, reveal_id): (u64, u64),
        spare: &mut HashMap<(u32, u32), Vec<usize>>,
    ) {
        // Temporal targets already own their views. On the first frame
        // bind the current guide twice so the motion field is zero.
        let mut picture_views = Vec::with_capacity(pass.stages.len());
        let temporal = history.is_some();
        if let Some(history) = history {
            let previous = history.previous.unwrap_or_else(|| history.current.clone());
            picture_views.extend([history.current, previous]);
        }
        let mut pictures = Vec::new();
        for stage in &pass.stages[picture_views.len()..] {
            let size = stage.size(width, height);
            let index = spare
                .get_mut(&size)
                .and_then(Vec::pop)
                .unwrap_or_else(|| self.claim(size.0, size.1));
            pictures.push((size, index));
            picture_views.push(
                self.pool[&size][index]
                    .texture
                    .create_view(&Default::default()),
            );
        }
        let shader = &self.shaders[&pass.key];
        // Every pass of the package reads the same frame block: the layer's
        // size - what a knob in pixels is measured against - whatever the
        // size of the picture it draws.
        let frame_block: [f32; 6] = [
            width as f32,
            height as f32,
            time,
            pass.intensity,
            clip_time,
            0.0,
        ];
        let frame_bytes: Vec<u8> = frame_block.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.queue.write_buffer(&shader.frame, 0, &frame_bytes);
        let mut params = pass.params.clone();
        params.resize(shader.params.size() as usize, 0);
        self.queue.write_buffer(&shader.params, 0, &params);

        let view_of = |size: (u32, u32), index: usize| {
            self.pool[&size][index]
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let layer_view = view_of((width, height), layer);
        let into_view = view_of((width, height), into);
        let layout = &self.pictures_layouts[&picture_views.len()];
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("concat passes"),
            });
        for stage in 0..=picture_views.len() {
            if stage == 1 && temporal {
                continue;
            }
            let entries: Vec<wgpu::BindGroupEntry> =
                [
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&layer_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ]
                .into_iter()
                .chain(picture_views.iter().enumerate().map(|(picture, view)| {
                    wgpu::BindGroupEntry {
                        binding: 2 + picture as u32,
                        resource: wgpu::BindingResource::TextureView(if picture < stage {
                            view
                        } else {
                            &self.blank
                        }),
                    }
                }))
                .collect();
            let inputs = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("concat pass pictures"),
                layout,
                entries: &entries,
            });
            let (pipeline, view) = match shader.stages.get(stage) {
                Some(pipeline) => (pipeline, &picture_views[stage]),
                None => (&shader.pipeline, &into_view),
            };
            let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("concat pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            render.set_pipeline(pipeline);
            render.set_bind_group(0, &inputs, &[]);
            render.set_bind_group(1, &shader.bind_group, &[]);
            render.set_bind_group(2, &self.luts[&lut_id], &[]);
            render.set_bind_group(3, &self.reveals[&reveal_id], &[]);
            render.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        for (size, index) in pictures {
            spare.entry(size).or_default().push(index);
        }
    }

    /// The six vertices of one layer's quad: the fitted picture scaled,
    /// turned about its centre and moved as the geometry says, the forward
    /// form of the CPU path's inverse map, sampling `uvs` through the
    /// flips, weighed by the opacity and the shading.
    fn quad(
        geometry: &Geometry,
        uvs: &Geometry,
        (flip_h, flip_v): (bool, bool),
        opacity: f32,
        shading: Shading,
        shape: MaskUniform,
        out_width: u32,
        out_height: u32,
    ) -> [Vertex; 6] {
        let (fitted_w, fitted_h) = (geometry.fitted.0 as f32, geometry.fitted.1 as f32);
        let (centre_x, centre_y) = geometry.centre;
        let (sin, cos) = geometry.rotation.sin_cos();
        let (scale_x, scale_y) = geometry.scale;

        let corner = |sx: f32, sy: f32, u: f32, v: f32| {
            // Picture-space offset from the centre, scaled per axis, then
            // rotated clockwise in y-down coordinates.
            let dx = sx * fitted_w / 2.0 * scale_x;
            let dy = sy * fitted_h / 2.0 * scale_y;
            let px = centre_x + dx * cos - dy * sin;
            let py = centre_y + dx * sin + dy * cos;
            let (tu, tv) = uvs.uv_of(u, v, flip_h, flip_v);
            Vertex {
                position: [
                    px / out_width as f32 * 2.0 - 1.0,
                    1.0 - py / out_height as f32 * 2.0,
                ],
                uv: [tu, tv],
                opacity,
                scale: shading.scale,
                offset: shading.offset,
                edges: [shading.left_edge, shading.right_edge],
                pic: [u, v],
                shape_a: shape.a,
                shape_b: shape.b,
                shape_c: shape.c,
            }
        };

        let top_left = corner(-1.0, -1.0, 0.0, 0.0);
        let top_right = corner(1.0, -1.0, 1.0, 0.0);
        let bottom_left = corner(-1.0, 1.0, 0.0, 1.0);
        let bottom_right = corner(1.0, 1.0, 1.0, 1.0);
        [
            top_left,
            top_right,
            bottom_left,
            top_right,
            bottom_right,
            bottom_left,
        ]
    }

    /// Copies the rendered target back into a [`Frame`], forcing it opaque.
    ///
    /// `None` means the mapping failed - a lost or reset device, the one GPU
    /// failure the constructor's never-panic policy cannot rule out up
    /// front. The caller falls back to the CPU compositor rather than
    /// panicking mid-export.
    /// `None` when the device did not deliver the pixels - a lost device,
    /// a failed map - and the caller then marks this compositor dead. The
    /// map's own result is what decides, not the poll's: a poll can return
    /// without the map having been served.
    fn read_back(&mut self) -> Option<Frame> {
        let deep = self.delivering_deep();
        let target = if deep {
            self.deep_target.as_ref()?
        } else {
            self.target.as_ref()?
        };
        let (width, height, padded_row) = (target.width, target.height, target.padded_row);

        let slice = target.staging.slice(..);
        let (mapped_tx, mapped_rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = mapped_tx.send(result);
        });
        // Each way the readback fails is said: these are the lines behind
        // "the GPU device was lost", and there were none (#223).
        if let Err(error) = self.wait() {
            log::error!(
                "GPU readback: the device did not finish the frame within {DEVICE_WAIT:?}: \
                 {error}"
            );
            return None;
        }
        match self.answered(&mapped_rx) {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                log::error!("GPU readback: the frame's buffer would not map: {error}");
                return None;
            }
            None => {
                log::error!("GPU readback: the device finished without answering the map");
                return None;
            }
        }

        let shape = Shape::rgba(
            width,
            height,
            padded_row,
            deep,
            self.see_through,
            self.delivered_signal(),
        );
        let drawn = shape.drawn_from(&target.staging);
        target.staging.unmap();
        match drawn {
            Some(crate::Drawn::Rgba(frame)) => Some(frame),
            _ => None,
        }
    }

    /// Starts drawing `plan` and reading it back, without waiting for
    /// either: see [`Compositor::submit`]. The frame lands in a staging
    /// buffer of its own, so the next one can be drawn and copied while
    /// this one is still on its way back.
    fn submit_plan(&mut self, plan: &FramePlan) -> bool {
        if self.dead() {
            self.say_why(|| plan.summary());
            return false;
        }
        // The same scopes as `render`'s, over the same calls: what the
        // device says went wrong with this frame is this frame's.
        let uncaught = self.uncaught.load(std::sync::atomic::Ordering::Relaxed);
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (draws, vertices) = self.prepare(plan);
        self.write_vertices(&vertices);
        let (width, height) = (plan.width, plan.height);
        self.target(width, height);
        let deep = self.delivering_deep();
        // The encoder's YUV where it was asked for and the frame can be:
        // eight bits, opaque, even on both sides.
        let yuv = self.planar.filter(|_| {
            !deep && !self.see_through && width.is_multiple_of(2) && height.is_multiple_of(2)
        });
        let shape = match yuv {
            Some(layout) => Shape::yuv(width, height, layout),
            None => {
                let padded_row = self.current_target().padded_row;
                Shape::rgba(
                    width,
                    height,
                    padded_row,
                    deep,
                    self.see_through,
                    self.delivered_signal(),
                )
            }
        };
        let size = shape.bytes() as u64;
        let staging = match self.spare.iter().position(|buffer| buffer.size() == size) {
            Some(index) => self.spare.swap_remove(index),
            None => self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("concat readback"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
        };
        let clear = clear_of(plan.canvas);
        let submission = match yuv {
            Some(layout) => {
                self.draw_planes(width, height, &draws, clear, &staging, &shape, layout)
            }
            None => {
                let padded_row = shape.planes[0].padded_row;
                self.draw_into(width, height, &draws, clear, &staging, padded_row)
            }
        };
        let (mapped_tx, mapped) = std::sync::mpsc::channel();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = mapped_tx.send(result);
            });
        let refused = pollster::block_on(validation.pop());
        let exhausted = pollster::block_on(memory.pop());
        if exhausted.is_some() {
            self.ran_out_of_memory();
        }
        let mut failed = false;
        for error in [exhausted, refused].into_iter().flatten() {
            log::error!(
                "GPU composite at {:.3}s failed: {error}",
                plan.time.as_f64()
            );
            failed = true;
        }
        if self.uncaught.load(std::sync::atomic::Ordering::Relaxed) != uncaught {
            log::error!(
                "GPU composite at {:.3}s was drawn while the device reported an error",
                plan.time.as_f64()
            );
            failed = true;
        }
        self.in_flight.push_back(Readback {
            shape,
            staging,
            submission,
            mapped,
            failed,
        });
        true
    }

    /// The oldest frame [`WgpuCompositor::submit_plan`] started, waited for
    /// alone: see [`Compositor::collect`].
    fn collect_oldest(&mut self) -> Option<crate::Drawn> {
        let readback = self.in_flight.pop_front()?;
        let Readback {
            shape,
            staging,
            submission,
            mapped,
            failed,
        } = readback;
        let black = || crate::Drawn::Rgba(Frame::black(shape.width, shape.height));
        if self.dead() {
            return Some(black());
        }
        if failed {
            return self.failed_in_flight(black());
        }
        let waited = self.wait_for(Some(submission), DEVICE_WAIT, true);
        if let Err(error) = waited {
            log::error!(
                "GPU readback: the device did not finish the frame within {DEVICE_WAIT:?}: {error}"
            );
            return self.failed_in_flight(black());
        }
        match self.answered(&mapped) {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                log::error!("GPU readback: the frame's buffer would not map: {error}");
                return self.failed_in_flight(black());
            }
            None => {
                log::error!("GPU readback: the device finished without answering the map");
                return self.failed_in_flight(black());
            }
        }
        let frame = shape.drawn_from(&staging);
        staging.unmap();
        // Kept for the next frame of this size: one a frame in flight and
        // one beside them is all an export at one size ever asks for.
        if self.spare.len() < READBACKS {
            self.spare.push(staging);
        }
        match frame {
            Some(frame) => {
                self.drew_frame();
                Some(frame)
            }
            None => self.failed_in_flight(black()),
        }
    }
}

/// How many frames [`Compositor::submit`] keeps on their way back at most,
/// and how many spare staging buffers are kept for them.
const READBACKS: usize = 3;

/// Frames in a row that may fail on a device that says it is still there
/// before it is given up anyway; see [`WgpuCompositor::failed_frame`].
const STRIKES: u32 = 3;

/// One plane of a read-back frame: where its rows start in the staging
/// buffer, how far apart they are there, and how much of each is picture.
struct Plane {
    offset: usize,
    padded_row: usize,
    row_bytes: usize,
    rows: usize,
}

/// What a read-back frame is: its size, its planes in the staging buffer,
/// and how its pixels are to be taken.
struct Shape {
    width: u32,
    height: u32,
    planes: Vec<Plane>,
    kind: Kind,
}

/// What a read-back frame's bytes are.
enum Kind {
    /// RGBA, as the resolve drew it.
    Rgba {
        /// Sixteen-bit integers for an HDR file, else eight bits.
        deep: bool,
        /// The canvas lets something show through, so the alpha is kept.
        see_through: bool,
        /// What the frame's light is in.
        output: concat_core::frame::Signal,
    },
    /// The encoder's YUV, a plane a texture.
    Yuv(concat_core::frame::YuvLayout),
}

/// `bytes` rounded up to a texture-to-buffer copy's row alignment.
fn padded(bytes: usize) -> usize {
    bytes.div_ceil(ROW_ALIGN) * ROW_ALIGN
}

impl Shape {
    /// An RGBA frame, one plane of `padded_row` rows.
    fn rgba(
        width: u32,
        height: u32,
        padded_row: usize,
        deep: bool,
        see_through: bool,
        output: concat_core::frame::Signal,
    ) -> Shape {
        Shape {
            width,
            height,
            planes: vec![Plane {
                offset: 0,
                padded_row,
                row_bytes: width as usize * if deep { 8 } else { 4 },
                rows: height as usize,
            }],
            kind: Kind::Rgba {
                deep,
                see_through,
                output,
            },
        }
    }

    /// A 4:2:0 frame in `layout`: the luma, then the chroma as one plane
    /// or two, each copied out of its own texture.
    fn yuv(width: u32, height: u32, layout: concat_core::frame::YuvLayout) -> Shape {
        let (w, h) = (width as usize, height as usize);
        let mut rows = vec![(w, h)];
        match layout.chroma {
            concat_core::frame::Chroma::Nv12 => rows.push((w, h / 2)),
            concat_core::frame::Chroma::I420 => rows.extend([(w / 2, h / 2), (w / 2, h / 2)]),
        }
        let mut offset = 0;
        let planes = rows
            .into_iter()
            .map(|(row_bytes, rows)| {
                let plane = Plane {
                    offset,
                    padded_row: padded(row_bytes),
                    row_bytes,
                    rows,
                };
                offset += plane.padded_row * rows;
                plane
            })
            .collect();
        Shape {
            width,
            height,
            planes,
            kind: Kind::Yuv(layout),
        }
    }

    /// The staging buffer's size.
    fn bytes(&self) -> usize {
        self.planes
            .iter()
            .map(|plane| plane.padded_row * plane.rows)
            .sum()
    }

    /// The frame in `staging`, which is mapped. `None` when its range will
    /// not map, which is a failed map.
    fn drawn_from(&self, staging: &wgpu::Buffer) -> Option<crate::Drawn> {
        let data = staging.slice(..).get_mapped_range().ok()?;
        // Written once, never zeroed first: at 4K the zeroing alone was a
        // fifth of the copy.
        let mut pixels = Vec::with_capacity(
            self.planes
                .iter()
                .map(|plane| plane.row_bytes * plane.rows)
                .sum(),
        );
        for plane in &self.planes {
            let rows = &data[plane.offset..plane.offset + plane.padded_row * plane.rows];
            if plane.padded_row == plane.row_bytes {
                // Rows a multiple of 256 bytes already: one copy.
                pixels.extend_from_slice(rows);
            } else {
                for row in rows.chunks_exact(plane.padded_row) {
                    pixels.extend_from_slice(&row[..plane.row_bytes]);
                }
            }
        }
        drop(data);
        let (width, height) = (self.width, self.height);
        match self.kind {
            Kind::Yuv(layout) => concat_core::frame::Yuv420::new(width, height, layout, pixels)
                .map(crate::Drawn::Yuv),
            // Sixteen-bit integers, opaque already: the rows as they are.
            Kind::Rgba {
                deep: true, output, ..
            } => Frame::from_rgba64(width, height, pixels, output).map(crate::Drawn::Rgba),
            Kind::Rgba { see_through, .. } => {
                // The output goes to a screen or an encoder, which have
                // nothing to show through, and blending may have left alpha
                // short of one - unless the canvas is see-through, when the
                // alpha is the point (#456). A word at a time, which the
                // compiler widens.
                if !see_through {
                    let opaque = u32::from_le_bytes([0, 0, 0, 255]);
                    for pixel in pixels.chunks_exact_mut(4) {
                        let word =
                            u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]) | opaque;
                        pixel.copy_from_slice(&word.to_le_bytes());
                    }
                }
                Frame::from_rgba(width, height, pixels).map(crate::Drawn::Rgba)
            }
        }
    }
}

/// A frame [`Compositor::submit`] started: copied into a staging buffer of
/// its own, which is being mapped.
struct Readback {
    shape: Shape,
    staging: wgpu::Buffer,
    /// The submit that draws and copies it: what is waited for, alone.
    submission: wgpu::SubmissionIndex,
    mapped: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    /// The device reported an error while it was drawn.
    failed: bool,
}

/// A plan's canvas colour as the working space holds it: each eight-bit
/// level through the 2.4 gamma every picture is uploaded through, so the
/// canvas and a still of the same colour come out the same, 1.0 SDR white;
/// premultiplied by its alpha, as everything drawn over it is.
fn clear_of([r, g, b, a]: [u8; 4]) -> wgpu::Color {
    let alpha = f64::from(a) / 255.0;
    let light = |level: u8| (f64::from(level) / 255.0).powf(2.4) * alpha;
    wgpu::Color {
        r: light(r),
        g: light(g),
        b: light(b),
        a: alpha,
    }
}

/// What the device's own API says became of `device`, where it can say:
/// Direct3D 12's removed reason. `None` from every other API: Vulkan says
/// only that the device is lost, Metal and OpenGL say less.
fn removal_of(device: &wgpu::Device) -> Option<String> {
    Some(match removed_code(device)? {
        None => "Direct3D 12 says the device was not removed".to_owned(),
        Some(code) => removal_words(code),
    })
}

/// Whether Direct3D 12 has removed `device` - asked of one just opened,
/// whether it was dead already - and what it says of it if so; `None` for a live device, and on every
/// other API. Direct3D 12 keeps one device an adapter in a process and
/// hands that one back however many are asked for, so while anything
/// still holds a removed device a "new" one is that dead one again, and
/// dies at its first frame (#824). One question to the device, so cheap
/// enough to ask after every open.
pub fn removed(device: &wgpu::Device) -> Option<String> {
    removed_code(device)?.map(removal_words)
}

/// Direct3D 12's removed reason for `device`: `Some(None)` while it is
/// not removed, `Some(Some(code))` once it is, `None` on another API.
fn removed_code(device: &wgpu::Device) -> Option<Option<u32>> {
    #[cfg(windows)]
    {
        // SAFETY: the raw device is only asked a question, which Direct3D
        // 12 answers on any thread; nothing is created or destroyed on it,
        // and the guard is dropped before this returns.
        let hal = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }?;
        let removed = unsafe { hal.raw_device().GetDeviceRemovedReason() };
        Some(removed.err().map(|error| error.code().0 as u32))
    }
    #[cfg(not(windows))]
    {
        let _ = device;
        None
    }
}

/// A removed reason as the log says it: its name and its code.
fn removal_words(code: u32) -> String {
    format!(
        "Direct3D 12 says {} ({code:#010X})",
        removal_name(code).unwrap_or("an unlisted reason")
    )
}

/// DXGI_ERROR_DEVICE_HUNG: Windows reset the card because a frame on it
/// took too long; see [`WgpuCompositor::failed_frame`].
const DEVICE_HUNG: u32 = 0x887A_0006;

/// The name of a reason Direct3D 12 gives for removing a device, as
/// Microsoft's documentation writes it.
fn removal_name(code: u32) -> Option<&'static str> {
    Some(match code {
        0x887A_0005 => "DXGI_ERROR_DEVICE_REMOVED",
        DEVICE_HUNG => "DXGI_ERROR_DEVICE_HUNG: the device took too long or stopped answering",
        0x887A_0007 => "DXGI_ERROR_DEVICE_RESET: a badly formed command reset it",
        0x887A_0020 => "DXGI_ERROR_DRIVER_INTERNAL_ERROR: the driver failed",
        0x887A_0001 => "DXGI_ERROR_INVALID_CALL: a call it could not take",
        0x8007_000E => "E_OUTOFMEMORY: it ran out of memory",
        _ => return None,
    })
}

impl Compositor for WgpuCompositor {
    fn render(&mut self, plan: &FramePlan) -> Frame {
        // A dead device never comes back for this instance. What it hands
        // back is black, never a mid-export panic, and `lost` says so: the
        // export stops with an error rather than write a file of black. A
        // frame that fails on a device that is still there is drawn again
        // on it, until it draws or the device is given up
        // (`failed_frame`), so the loop ends.
        loop {
            if self.dead() {
                self.say_why(|| plan.summary());
                return Frame::black(plan.width, plan.height);
            }
            if let Some(frame) = self.render_once(plan) {
                return frame;
            }
        }
    }

    fn submit(&mut self, plan: &FramePlan) -> bool {
        // Never more on their way back than there are buffers for: the
        // oldest is the caller's to collect first.
        self.in_flight.len() < READBACKS && self.submit_plan(plan)
    }

    fn collect(&mut self) -> Option<crate::Drawn> {
        self.collect_oldest()
    }

    fn planar(&mut self, layout: Option<concat_core::frame::YuvLayout>) {
        self.planar = layout;
    }

    fn lost(&self) -> bool {
        self.dead()
    }

    fn deliver_hdr(&mut self, on: bool) {
        self.deliver_hdr = on;
    }

    fn deliver_deep_sdr(&mut self, on: bool) {
        self.deliver_deep_sdr = on;
    }

    fn combine(
        &mut self,
        width: u32,
        height: u32,
        time: f32,
        from: &Frame,
        to: &Frame,
        pass: &TransitionPass,
    ) -> Option<Frame> {
        // As `render`: drawn again on a device that is still there, until
        // it draws or the device is given up.
        loop {
            if let Some(frame) = self.combine_once(width, height, time, from, to, pass) {
                return Some(frame);
            }
            if self.dead() {
                return None;
            }
        }
    }
}

impl WgpuCompositor {
    /// One drawing of `plan`: the frame, or `None` when it failed, the
    /// failure counted against the device (`failed_frame`).
    fn render_once(&mut self, plan: &FramePlan) -> Option<Frame> {
        // Whatever the device says went wrong with this frame is caught
        // here: memory it ran out of - an 8 GB card shared with the
        // window, the decoder and the encoder (#297) - or a call it
        // refused. Uncaught, it was logged and the frame went to the
        // encoder wrong (audit 2026-10-11, finding 8). A frame drawn under
        // one is a failed frame, as a failed readback is, and is drawn again
        // (`failed_frame`). The
        // passes' own scopes inside still catch what they catch first, and
        // what a scope misses still reaches the handler, which counts it.
        let uncaught = self.uncaught.load(std::sync::atomic::Ordering::Relaxed);
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (draws, vertices) = self.prepare(plan);
        self.write_vertices(&vertices);
        let frame = self.render_and_read(plan.width, plan.height, &draws, clear_of(plan.canvas));
        let refused = pollster::block_on(validation.pop());
        let exhausted = pollster::block_on(memory.pop());
        if exhausted.is_some() {
            self.ran_out_of_memory();
        }
        let errors = [exhausted, refused].into_iter().flatten();
        let mut failed = frame.is_none();
        for error in errors {
            log::error!(
                "GPU composite at {:.3}s failed: {error}",
                plan.time.as_f64()
            );
            failed = true;
        }
        if self.uncaught.load(std::sync::atomic::Ordering::Relaxed) != uncaught {
            log::error!(
                "GPU composite at {:.3}s was drawn while the device reported an error",
                plan.time.as_f64()
            );
            failed = true;
        }
        match frame {
            Some(frame) if !failed => {
                self.drew_frame();
                Some(frame)
            }
            _ => {
                self.failed_frame();
                None
            }
        }
    }

    /// One drawing of a transition; see [`Compositor::combine`].
    #[allow(clippy::too_many_arguments)]
    fn combine_once(
        &mut self,
        width: u32,
        height: u32,
        time: f32,
        from: &Frame,
        to: &Frame,
        pass: &TransitionPass,
    ) -> Option<Frame> {
        if self.dead() {
            self.say_why(|| format!("the transition {} at {width}x{height}", pass.key));
            return None;
        }
        // The two pictures, uploaded into the working space as any frame
        // is, so the shader reads what the device-kept path hands it.
        self.used.values_mut().for_each(|used| *used = 0);
        let view_of = |gpu: &Self, frame: &Frame, index: usize| {
            gpu.pool[&(frame.width(), frame.height())][index]
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let from_index = self.upload(from);
        let to_index = self.upload(to);
        let from_view = view_of(self, from, from_index);
        let to_view = view_of(self, to, to_index);
        let (canvas, _, canvas_view) = self.canvas(width, height);
        self.target(width, height);
        let target_texture = self.current_target().texture.clone();
        let view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.encode_transition(
            width,
            height,
            time,
            &from_view,
            &to_view,
            pass,
            &canvas_view,
        )?;
        self.resolve(&mut encoder, (width, height), canvas, &view);
        {
            let target = self.current_target();
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &target.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &target.staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(target.padded_row as u32),
                        rows_per_image: Some(height),
                    },
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.queue.submit([encoder.finish()]);
        let frame = self.read_back();
        match frame {
            Some(_) => self.drew_frame(),
            None => {
                self.failed_frame();
                if self.dead() {
                    self.say_why(|| format!("the transition {} at {width}x{height}", pass.key));
                }
            }
        }
        frame
    }

    /// Draws into the readback target and copies it out: one submit, one
    /// wait. `None` when the device did not deliver the pixels.
    fn render_and_read(
        &mut self,
        width: u32,
        height: u32,
        draws: &[Draw],
        clear: wgpu::Color,
    ) -> Option<Frame> {
        self.target(width, height);
        let target = self.current_target();
        let (staging, padded_row) = (target.staging.clone(), target.padded_row);
        self.draw_into(width, height, draws, clear, &staging, padded_row);
        self.read_back()
    }

    /// Draws `draws` over `clear` into the readback target, which
    /// [`WgpuCompositor::target`] has ensured for this size, and copies it
    /// into `staging`: one submit, whose index is handed back.
    fn draw_into(
        &mut self,
        width: u32,
        height: u32,
        draws: &[Draw],
        clear: wgpu::Color,
        staging: &wgpu::Buffer,
        padded_row: usize,
    ) -> wgpu::SubmissionIndex {
        let (canvas, canvas_texture, canvas_view) = self.canvas(width, height);
        let target = self.current_target();
        let texture = target.texture.clone();
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.encode(&canvas_view, &canvas_texture, draws, clear);
        self.resolve(&mut encoder, (width, height), canvas, &view);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row as u32),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let submission = self.queue.submit([encoder.finish()]);
        self.retire();
        submission
    }

    /// Draws `draws` over `clear` into a canvas, converts it into the
    /// encoder's YUV a plane at a time, and copies the planes into
    /// `staging` as `shape` lays them out: one submit, whose index is
    /// handed back.
    fn draw_planes(
        &mut self,
        width: u32,
        height: u32,
        draws: &[Draw],
        clear: wgpu::Color,
        staging: &wgpu::Buffer,
        shape: &Shape,
        layout: concat_core::frame::YuvLayout,
    ) -> wgpu::SubmissionIndex {
        use concat_core::frame::Chroma;
        let tone_mapped = self.output != concat_core::frame::Signal::Sdr;
        let entries: &[&'static str] = match layout.chroma {
            Chroma::Nv12 => &["fs_luma", "fs_chroma"],
            Chroma::I420 => &["fs_luma", "fs_cb", "fs_cr"],
        };
        let pipelines: Vec<wgpu::RenderPipeline> = entries
            .iter()
            .map(|entry| self.yuv_pipeline(entry, tone_mapped, layout.full_range))
            .collect();
        let planes = self.planes_for(width, height, layout.chroma);
        let (canvas, canvas_texture, canvas_view) = self.canvas(width, height);
        let mut encoder = self.encode(&canvas_view, &canvas_texture, draws, clear);
        let from = &self.pool[&(width, height)][canvas].bind_group;
        for ((pipeline, texture), plane) in pipelines.iter().zip(&planes).zip(&shape.planes) {
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            Self::copy(&mut encoder, pipeline, from, &view);
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: plane.offset as u64,
                        bytes_per_row: Some(plane.padded_row as u32),
                        rows_per_image: Some(plane.rows as u32),
                    },
                },
                texture.size(),
            );
        }
        let submission = self.queue.submit([encoder.finish()]);
        self.retire();
        submission
    }

    /// The YUV pass `entry` for a timeline tone-mapped or not and a range,
    /// compiled on first use: an export asks for two or three, and nothing
    /// else asks at all, so no start pays for them.
    fn yuv_pipeline(
        &mut self,
        entry: &'static str,
        tone_mapped: bool,
        full_range: bool,
    ) -> wgpu::RenderPipeline {
        if let Some(pipeline) = self.yuv_pipelines.get(&(entry, tone_mapped, full_range)) {
            return pipeline.clone();
        }
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("concat yuv"),
                source: wgpu::ShaderSource::Wgsl(yuv_shader(tone_mapped, full_range).into()),
            });
        let layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("concat yuv"),
                bind_group_layouts: &[Some(&self.bind_layout)],
                immediate_size: 0,
            });
        let format = if entry == "fs_chroma" {
            wgpu::TextureFormat::Rg8Unorm
        } else {
            wgpu::TextureFormat::R8Unorm
        };
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        self.yuv_pipelines
            .insert((entry, tone_mapped, full_range), pipeline.clone());
        pipeline
    }

    /// The textures a YUV frame of this size and layout is drawn into:
    /// luma, then the chroma as one plane (NV12) or two (I420). Kept for
    /// the next frame; queue order keeps one frame's copies out ahead of
    /// the next one's passes.
    fn planes_for(
        &mut self,
        width: u32,
        height: u32,
        chroma: concat_core::frame::Chroma,
    ) -> Vec<wgpu::Texture> {
        use concat_core::frame::Chroma;
        if let Some((w, h, c, textures)) = &self.planes
            && (*w, *h, *c) == (width, height, chroma)
        {
            return textures.clone();
        }
        let texture = |w: u32, h: u32, format: wgpu::TextureFormat| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("concat yuv plane"),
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
            })
        };
        let (half_w, half_h) = (width / 2, height / 2);
        let mut textures = vec![texture(width, height, wgpu::TextureFormat::R8Unorm)];
        match chroma {
            Chroma::Nv12 => textures.push(texture(half_w, half_h, wgpu::TextureFormat::Rg8Unorm)),
            Chroma::I420 => textures.extend([
                texture(half_w, half_h, wgpu::TextureFormat::R8Unorm),
                texture(half_w, half_h, wgpu::TextureFormat::R8Unorm),
            ]),
        }
        self.planes = Some((width, height, chroma, textures.clone()));
        textures
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum MotionSource {
    Clip(concat_core::timeline::ClipId),
    Treatment(usize, u64),
}

#[derive(Default)]
struct MotionHistory {
    used: u64,
    time: f32,
    size: (u32, u32),
    current: Option<wgpu::TextureView>,
    previous: Option<wgpu::TextureView>,
}

struct MotionViews {
    current: wgpu::TextureView,
    previous: Option<wgpu::TextureView>,
}

impl MotionHistory {
    // Alternate two small GPU targets. Repainting a paused frame must
    // preserve its reference, while a jump must not streak across a cut.
    fn advance(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        time: f32,
        serial: u64,
    ) -> MotionViews {
        let dt = time - self.time;
        if self.size != size || !(0.0..=0.125).contains(&dt) {
            self.current = None;
            self.previous = None;
        } else if dt > 0.0 {
            std::mem::swap(&mut self.current, &mut self.previous);
        }
        self.size = size;
        self.time = time;
        self.used = serial;
        let view = self.current.get_or_insert_with(|| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("concat motion guide"),
                    size: wgpu::Extent3d {
                        width: size.0.div_ceil(4),
                        height: size.1.div_ceil(4),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        });
        MotionViews {
            current: view.clone(),
            previous: self.previous.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
