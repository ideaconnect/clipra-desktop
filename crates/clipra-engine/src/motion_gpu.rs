//! Camera motion between frames (#54) on the GPU: the estimator of `crate::motion` as wgpu
//! compute (ADR 0005), checked against it. Frames go in a batch at a time; for each, the corners
//! of the frame before and where they went come back, and RANSAC fits the motion on the CPU
//! ([`crate::motion::MotionEstimator::fit`]), as it is small, branchy and draws random numbers.
//!
//! On the GPU, per frame: the grey picture at the analysis size (from a decoded frame: the mean
//! of the luma of its RGB over each analysed pixel, upright; or uploaded), its pyramid and each
//! level's slopes, the Shi-Tomasi strength, the strongest pixel of each grid cell, the corners
//! (the best cells, strongest first, as the CPU sorts them), and pyramidal Lucas-Kanade, one
//! invocation per corner in the CPU's order of arithmetic. Only the pairs are read back.
//!
//! Differences from the CPU port, all within the tests' tolerance: the corner window sums are
//! added in `f32` (the CPU takes them from `f64` integral images), and the GPU may fuse multiply
//! and add, so a corner can move to a neighbour of equal strength and tracked points differ in
//! the last bits.

use std::sync::Arc;

use clipra_gpu::SharedDevice;
use clipra_gpu::nv12::IN_PLANE_WGSL;
use clipra_media::ColorInfo;
use wgpu::util::DeviceExt;

use crate::motion::{
    CELL, Gray, LEVELS, MAX_CORNERS, MIN_LEVEL_SIDE, MIN_POINTS, Motion, MotionEstimator, WINDOW,
};
use crate::video_import::{FrameImporter, GpuFrame};

/// Frames run together, by default: one submit and one read back each.
pub const BATCH: usize = 12;

/// The most GPU memory the frame slots take; batches shrink to fit it.
const MAX_SLOT_BYTES: u64 = 96 << 20;

/// The most grid cells one workgroup ranks for the corners (a 320 px picture 3300 px tall).
const MAX_CELLS: usize = 4096;

#[derive(Debug, thiserror::Error)]
pub enum GpuMotionError {
    #[error("the picture is {0} x {1}, not the estimator's {2} x {3}")]
    Size(usize, usize, usize, usize),
    #[error("a {0} x {1} picture is too large to analyse on the GPU")]
    TooLarge(usize, usize),
    #[error("the batch is full")]
    Full,
    #[error("GPU: {0}")]
    Gpu(String),
}

const SHADER: &str = r#"
struct Geometry {
    // Level widths, then the number of levels.
    w: vec4<u32>,
    // Level heights, then the floats of one plane (all levels).
    h: vec4<u32>,
    // Level offsets in a plane, then the floats of one slot (values, slopes across, down).
    off: vec4<u32>,
    // Cells across, down, in all, and the most corners.
    cells: vec4<u32>,
    // Slots, batch.
    misc: vec4<u32>,
};

struct Step {
    level: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
};

const NONE: u32 = 0xffffffffu;
const WINDOW: i32 = 5;
const CORNER_WINDOW: i32 = 2;
const MARGIN: u32 = 7u;
const CELL: u32 = 16u;
const QUALITY: f32 = 0.001;
const ITERATIONS: u32 = 10u;
const EPSILON: f32 = 0.005;
const MIN_DET: f32 = 1e-7;

@group(0) @binding(0) var<uniform> geo: Geometry;
@group(0) @binding(1) var<storage, read_write> pyramid: array<f32>;
@group(0) @binding(2) var<storage, read_write> strength: array<f32>;
@group(0) @binding(3) var<storage, read_write> cells: array<vec2<u32>>;
@group(0) @binding(4) var<storage, read_write> corners: array<vec2<f32>>;
// Corners per slot, then pairs per frame of the batch.
@group(0) @binding(5) var<storage, read_write> counts: array<u32>;
@group(0) @binding(6) var<storage, read_write> pairs: array<vec4<f32>>;
// Per frame of the batch: its slot, and the slot of the frame before (or NONE).
@group(0) @binding(7) var<storage, read> table: array<vec2<u32>>;
@group(1) @binding(0) var<uniform> step: Step;

/// Where plane `p` (0 values, 1 slopes across, 2 down) of `level` of `slot` starts.
fn plane(slot: u32, p: u32, level: u32) -> u32 {
    return slot * geo.off.w + p * geo.h.w + geo.off[level];
}

/// Mobile `Gray.bilinear`: the value at (x, y), held at the edges.
fn at(base: u32, w: u32, h: u32, x: f32, y: f32) -> f32 {
    let cx = clamp(x, 0.0, f32(w) - 1.001);
    let cy = clamp(y, 0.0, f32(h) - 1.001);
    let x0 = u32(cx);
    let y0 = u32(cy);
    let fx = cx - f32(x0);
    let fy = cy - f32(y0);
    let i = base + y0 * w + x0;
    let top = pyramid[i] + (pyramid[i + 1u] - pyramid[i]) * fx;
    let bottom = pyramid[i + w] + (pyramid[i + w + 1u] - pyramid[i + w]) * fx;
    return top + (bottom - top) * fy;
}

/// Level `step.level + 1` from `step.level`: each pixel the mean of four.
@compute @workgroup_size(16, 16)
fn halve(@builtin(global_invocation_id) id: vec3<u32>) {
    let l = step.level;
    let sw = geo.w[l];
    let w = geo.w[l + 1u];
    let h = geo.h[l + 1u];
    if (id.x >= w || id.y >= h) {
        return;
    }
    let slot = table[id.z].x;
    let i = plane(slot, 0u, l) + 2u * id.y * sw + 2u * id.x;
    let sum = pyramid[i] + pyramid[i + 1u] + pyramid[i + sw] + pyramid[i + sw + 1u];
    pyramid[plane(slot, 0u, l + 1u) + id.y * w + id.x] = sum / 4.0;
}

/// The slopes of `step.level` across and down, by central differences (0 at the edges).
@compute @workgroup_size(16, 16)
fn slopes(@builtin(global_invocation_id) id: vec3<u32>) {
    let l = step.level;
    let w = geo.w[l];
    let h = geo.h[l];
    if (id.x >= w || id.y >= h) {
        return;
    }
    let slot = table[id.z].x;
    let v = plane(slot, 0u, l);
    let i = id.y * w + id.x;
    var gx = 0.0;
    var gy = 0.0;
    if (id.x >= 1u && id.x + 1u < w && id.y >= 1u && id.y + 1u < h) {
        gx = (pyramid[v + i + 1u] - pyramid[v + i - 1u]) / 2.0;
        gy = (pyramid[v + i + w] - pyramid[v + i - w]) / 2.0;
    }
    pyramid[plane(slot, 1u, l) + i] = gx;
    pyramid[plane(slot, 2u, l) + i] = gy;
}

/// Shi-Tomasi: the smaller eigenvalue of the slopes' structure over a 5 x 5 window.
@compute @workgroup_size(16, 16)
fn strengths(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = geo.w[0];
    let h = geo.h[0];
    if (id.x >= w || id.y >= h) {
        return;
    }
    let slot = table[id.z].x;
    var s = 0.0;
    if (id.x >= MARGIN && id.x + MARGIN < w && id.y >= MARGIN && id.y + MARGIN < h) {
        let bx = plane(slot, 1u, 0u);
        let by = plane(slot, 2u, 0u);
        var xx = 0.0;
        var yy = 0.0;
        var xy = 0.0;
        for (var oy = -CORNER_WINDOW; oy <= CORNER_WINDOW; oy++) {
            let row = u32(i32(id.y) + oy) * w;
            for (var ox = -CORNER_WINDOW; ox <= CORNER_WINDOW; ox++) {
                let j = row + u32(i32(id.x) + ox);
                let gx = pyramid[bx + j];
                let gy = pyramid[by + j];
                xx += gx * gx;
                yy += gy * gy;
                xy += gx * gy;
            }
        }
        let half = (xx - yy) / 2.0;
        s = (xx + yy) / 2.0 - sqrt(half * half + xy * xy);
    }
    strength[slot * w * h + id.y * w + id.x] = s;
}

var<workgroup> top_s: array<f32, 256>;
var<workgroup> top_i: array<u32, 256>;

/// The strongest pixel of each cell (the first of equals in reading order); NONE when no
/// pixel of the cell is above 0.
@compute @workgroup_size(16, 16)
fn cell_tops(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) li: u32,
) {
    let w = geo.w[0];
    let h = geo.h[0];
    let slot = table[wg.z].x;
    let x = MARGIN + wg.x * CELL + lid.x;
    let y = MARGIN + wg.y * CELL + lid.y;
    var s = 0.0;
    var found = NONE;
    if (x + MARGIN < w && y + MARGIN < h) {
        s = strength[slot * w * h + y * w + x];
        if (s > 0.0) {
            found = y * w + x;
        }
    }
    top_s[li] = s;
    top_i[li] = found;
    workgroupBarrier();
    for (var stride = 128u; stride > 0u; stride = stride / 2u) {
        if (li < stride) {
            let os = top_s[li + stride];
            let oi = top_i[li + stride];
            let ms = top_s[li];
            let mi = top_i[li];
            if (oi != NONE && (mi == NONE || os > ms || (os == ms && oi < mi))) {
                top_s[li] = os;
                top_i[li] = oi;
            }
        }
        workgroupBarrier();
    }
    if (li == 0u) {
        cells[slot * geo.cells.z + wg.y * geo.cells.x + wg.x] =
            vec2<u32>(bitcast<u32>(top_s[0]), top_i[0]);
    }
}

var<workgroup> strongest_part: array<f32, 256>;
var<workgroup> chosen: atomic<u32>;

/// The corners: cells above QUALITY of the strongest, strongest first (cell order among
/// equals, as the CPU's stable sort), at most `geo.cells.w`.
@compute @workgroup_size(256)
fn select_corners(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_index) li: u32,
) {
    let slot = table[wg.z].x;
    let n = geo.cells.z;
    let base = slot * n;
    let most = geo.cells.w;
    let w = geo.w[0];
    var m = 0.0;
    for (var c = li; c < n; c += 256u) {
        let e = cells[base + c];
        if (e.y != NONE) {
            m = max(m, bitcast<f32>(e.x));
        }
    }
    strongest_part[li] = m;
    if (li == 0u) {
        atomicStore(&chosen, 0u);
    }
    workgroupBarrier();
    for (var stride = 128u; stride > 0u; stride = stride / 2u) {
        if (li < stride) {
            strongest_part[li] = max(strongest_part[li], strongest_part[li + stride]);
        }
        workgroupBarrier();
    }
    let strongest = strongest_part[0];
    let threshold = strongest * QUALITY;
    if (strongest > 0.0) {
        for (var c = li; c < n; c += 256u) {
            let e = cells[base + c];
            let s = bitcast<f32>(e.x);
            if (e.y != NONE && s > threshold) {
                atomicAdd(&chosen, 1u);
                var rank = 0u;
                for (var j = 0u; j < n; j++) {
                    let o = cells[base + j];
                    let os = bitcast<f32>(o.x);
                    if (o.y != NONE && os > threshold && (os > s || (os == s && j < c))) {
                        rank++;
                    }
                }
                if (rank < most) {
                    corners[slot * most + rank] = vec2<f32>(f32(e.y % w), f32(e.y / w));
                }
            }
        }
    }
    workgroupBarrier();
    if (li == 0u) {
        counts[slot] = min(atomicLoad(&chosen), most);
    }
}

/// Pyramidal Lucas-Kanade: where each corner of the frame before went, coarsest level first,
/// as the CPU does it. Lost points come back with x' = -1.
@compute @workgroup_size(64)
fn track(@builtin(global_invocation_id) id: vec3<u32>) {
    let entry = table[id.z];
    let next = entry.x;
    let prev = entry.y;
    let most = geo.cells.w;
    var count = 0u;
    if (prev != NONE) {
        count = counts[prev];
    }
    if (id.x == 0u) {
        counts[geo.misc.x + id.z] = count;
    }
    if (id.x >= count) {
        return;
    }
    let p = corners[prev * most + id.x];
    var dx = 0.0;
    var dy = 0.0;
    var lost = false;
    for (var lv = i32(geo.w.w) - 1; lv >= 0; lv--) {
        let l = u32(lv);
        let w = geo.w[l];
        let h = geo.h[l];
        let lo = WINDOW + 1;
        let hi_x = i32(w) - WINDOW - 2;
        let hi_y = i32(h) - WINDOW - 2;
        if (hi_x < lo || hi_y < lo) {
            lost = true;
            break;
        }
        let scale = f32(1u << l);
        let cx = clamp(i32(floor(p.x / scale + 0.5)), lo, hi_x);
        let cy = clamp(i32(floor(p.y / scale + 0.5)), lo, hi_y);
        let pv = plane(prev, 0u, l);
        let px = plane(prev, 1u, l);
        let py = plane(prev, 2u, l);
        let nv = plane(next, 0u, l);
        // The window's structure, from the earlier picture.
        var xx = 0.0;
        var yy = 0.0;
        var xy = 0.0;
        for (var oy = -WINDOW; oy <= WINDOW; oy++) {
            for (var ox = -WINDOW; ox <= WINDOW; ox++) {
                let i = u32(cy + oy) * w + u32(cx + ox);
                let sx = pyramid[px + i];
                let sy = pyramid[py + i];
                xx += sx * sx;
                yy += sy * sy;
                xy += sx * sy;
            }
        }
        let det = xx * yy - xy * xy;
        if (det < MIN_DET) {
            lost = true;
            break;
        }
        var vx = 0.0;
        var vy = 0.0;
        for (var iteration = 0u; iteration < ITERATIONS; iteration++) {
            var bx = 0.0;
            var by = 0.0;
            let qx = f32(cx) + dx + vx;
            let qy = f32(cy) + dy + vy;
            for (var oy = -WINDOW; oy <= WINDOW; oy++) {
                for (var ox = -WINDOW; ox <= WINDOW; ox++) {
                    let i = u32(cy + oy) * w + u32(cx + ox);
                    let diff = pyramid[pv + i] - at(nv, w, h, qx + f32(ox), qy + f32(oy));
                    bx += diff * pyramid[px + i];
                    by += diff * pyramid[py + i];
                }
            }
            let ex = (yy * bx - xy * by) / det;
            let ey = (xx * by - xy * bx) / det;
            vx += ex;
            vy += ey;
            if (abs(ex) < EPSILON && abs(ey) < EPSILON) {
                break;
            }
        }
        dx += vx;
        dy += vy;
        if (l > 0u) {
            dx *= 2.0;
            dy *= 2.0;
        }
    }
    var out = vec4<f32>(p, -1.0, -1.0);
    if (!lost) {
        let x = p.x + dx;
        let y = p.y + dy;
        let outside = x < 0.0 || y < 0.0 || x > f32(geo.w[0] - 1u) || y > f32(geo.h[0] - 1u);
        if (!outside) {
            out = vec4<f32>(p, x, y);
        }
    }
    pairs[id.z * most + id.x] = out;
}
"#;

const GREY_SHADER: &str = r#"
struct Grey {
    // Rows of the YCbCr -> RGB matrix, then the range (y offset, y scale, c offset, c scale),
    // as the YUV to RGB pass has them.
    r: vec4f,
    g: vec4f,
    b: vec4f,
    range: vec4f,
    // The picture's width and height before it is turned, then the upright source pixels per
    // analysed pixel across and down.
    src: vec4f,
    // Analysed width and height, where level 0 starts in the pyramid, the clockwise rotation.
    dst: vec4<u32>,
    // Taps across and down per analysed pixel.
    taps: vec4<u32>,
};

@group(0) @binding(0) var y_plane: texture_2d<f32>;
@group(0) @binding(1) var uv_plane: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;
@group(0) @binding(3) var<uniform> p: Grey;
@group(0) @binding(4) var<storage, read_write> pyramid: array<f32>;

/// Where the upright point (x, y) is in the stored picture.
fn stored(x: f32, y: f32) -> vec2f {
    let w = p.src.x;
    let h = p.src.y;
    switch p.dst.w {
        case 90u: {
            return vec2f(y, h - x);
        }
        case 180u: {
            return vec2f(w - x, h - y);
        }
        case 270u: {
            return vec2f(w - y, x);
        }
        default: {
            return vec2f(x, y);
        }
    }
}

/// Each analysed pixel: the mean, over its footprint in the source, of the luma of the RGB
/// picture (mobile `Gray.of` on the scaled bitmap).
@compute @workgroup_size(16, 16)
fn grey(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = p.dst.x;
    let h = p.dst.y;
    if (id.x >= w || id.y >= h) {
        return;
    }
    var sum = 0.0;
    for (var j = 0u; j < p.taps.y; j++) {
        for (var i = 0u; i < p.taps.x; i++) {
            let ux = (f32(id.x) + (f32(i) + 0.5) / f32(p.taps.x)) * p.src.z;
            let uy = (f32(id.y) + (f32(j) + 0.5) / f32(p.taps.y)) * p.src.w;
            let at = stored(ux, uy) / p.src.xy;
            let y_at = in_plane(y_plane, at, p.src.xy);
            let uv_at = in_plane(uv_plane, at, ceil(p.src.xy / 2.0));
            let luma = textureSampleLevel(y_plane, linear_sampler, y_at, 0.0).r;
            let chroma = textureSampleLevel(uv_plane, linear_sampler, uv_at, 0.0).rg;
            let yy = (luma - p.range.x) * p.range.y;
            let c = (chroma - vec2f(p.range.z)) * p.range.w;
            let ycc = vec3f(yy, c.x, c.y);
            let rgb = clamp(
                vec3f(dot(p.r.xyz, ycc), dot(p.g.xyz, ycc), dot(p.b.xyz, ycc)),
                vec3f(0.0),
                vec3f(1.0),
            );
            sum += 0.299 * rgb.r + 0.587 * rgb.g + 0.114 * rgb.b;
        }
    }
    pyramid[p.dst.z + id.y * w + id.x] = sum / f32(p.taps.x * p.taps.y);
}
"#;

const NONE: u32 = u32::MAX;

/// The levels of a `width` x `height` picture: as `MotionEstimator::prepare` makes them.
fn level_sizes(width: usize, height: usize) -> Vec<(usize, usize)> {
    let mut levels = vec![(width, height)];
    while levels.len() < LEVELS && levels[levels.len() - 1].0 >= 2 * MIN_LEVEL_SIDE {
        let (w, h) = levels[levels.len() - 1];
        levels.push((w / 2, h / 2));
    }
    levels
}

/// The YCbCr to RGB rows and range of `color` (as `clipra_gpu::nv12`), for a picture `height`
/// tall: untagged pictures are BT.601 below 720 lines and BT.709 from there, as players read
/// them.
fn yuv_params(color: ColorInfo, height: u32) -> [f32; 16] {
    let (kr, kb) = match color.matrix {
        5 | 6 => (0.299, 0.114),
        9 | 10 => (0.2627, 0.0593),
        1 => (0.2126, 0.0722),
        _ if height < 720 => (0.299, 0.114),
        _ => (0.2126, 0.0722),
    };
    let kg = 1.0 - kr - kb;
    let range = if color.is_full_range() {
        [0.0, 1.0, 128.0 / 255.0, 1.0]
    } else {
        [16.0 / 255.0, 255.0 / 219.0, 128.0 / 255.0, 255.0 / 224.0]
    };
    [
        1.0,
        0.0,
        2.0 * (1.0 - kr),
        0.0,
        1.0,
        -2.0 * kb * (1.0 - kb) / kg,
        -2.0 * kr * (1.0 - kr) / kg,
        0.0,
        1.0,
        2.0 * (1.0 - kb),
        0.0,
        0.0,
        range[0],
        range[1],
        range[2],
        range[3],
    ]
}

fn bytes_u32(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn bytes_f32(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Camera motion between frames on the GPU (see the module). Frames of one clip go in, in
/// order, with [`GpuMotionEstimator::push_gray`] or [`GpuMotionEstimator::push_frame`];
/// [`GpuMotionEstimator::run`] gives the pairs into each.
pub struct GpuMotionEstimator {
    gpu: Arc<SharedDevice>,
    width: usize,
    height: usize,
    levels: Vec<(usize, usize)>,
    slot_floats: usize,
    batch: usize,
    slots: usize,
    max_corners: usize,
    halve: wgpu::ComputePipeline,
    slopes: wgpu::ComputePipeline,
    strengths: wgpu::ComputePipeline,
    cell_tops: wgpu::ComputePipeline,
    select: wgpu::ComputePipeline,
    track: wgpu::ComputePipeline,
    grey: wgpu::ComputePipeline,
    grey_layout: wgpu::BindGroupLayout,
    grey_params: Vec<wgpu::Buffer>,
    sampler: wgpu::Sampler,
    main_bind: wgpu::BindGroup,
    step_binds: Vec<wgpu::BindGroup>,
    pyramid: wgpu::Buffer,
    counts: wgpu::Buffer,
    pairs: wgpu::Buffer,
    table: wgpu::Buffer,
    readback: wgpu::Buffer,
    cells: (u32, u32),
    /// The slot of the last frame run: the frame before the next one.
    carry: Option<usize>,
    /// The slots of the frames waiting for the next run, in order.
    queued: Vec<usize>,
}

impl GpuMotionEstimator {
    /// An estimator for pictures `width` x `height` (the analysis size), running up to `batch`
    /// frames at a time (fewer when the frames would take too much memory). An error for
    /// pictures the GPU's buffers can't hold, or with too many cells to rank in one workgroup
    /// (more than ten times taller than wide); the CPU estimator takes those.
    pub fn new(
        gpu: Arc<SharedDevice>,
        width: usize,
        height: usize,
        batch: usize,
    ) -> Result<Self, GpuMotionError> {
        let levels = level_sizes(width, height);
        let mut level_offsets = Vec::new();
        let mut plane_floats = 0;
        for (w, h) in &levels {
            level_offsets.push(plane_floats);
            plane_floats += w * h;
        }
        let slot_floats = 3 * plane_floats;
        let slot_bytes = (slot_floats + width * height) as u64 * 4;
        let batch = batch
            .min((MAX_SLOT_BYTES / slot_bytes.max(1)).saturating_sub(1) as usize)
            .max(1);
        let slots = batch + 1;
        let max_corners = MAX_CORNERS;
        let margin = WINDOW as usize + 2;
        let cells = (
            width.saturating_sub(2 * margin).div_ceil(CELL) as u32,
            height.saturating_sub(2 * margin).div_ceil(CELL) as u32,
        );
        let cell_count = (cells.0 * cells.1).max(1) as usize;
        let limits = gpu.device.limits();
        let largest = (slots * slot_floats * 4) as u64;
        if width < 2
            || height < 2
            || cell_count > MAX_CELLS
            || largest > limits.max_storage_buffer_binding_size
            || largest > limits.max_buffer_size
        {
            return Err(GpuMotionError::TooLarge(width, height));
        }

        let device = &gpu.device;
        let storage = |label, size: usize, extra: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: (size.max(1) * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | extra,
                mapped_at_creation: false,
            })
        };
        let pyramid = storage(
            "motion pyramid",
            slots * slot_floats,
            wgpu::BufferUsages::COPY_DST,
        );
        let strength = storage(
            "motion strength",
            slots * width * height,
            wgpu::BufferUsages::empty(),
        );
        let cells_buffer = storage(
            "motion cells",
            slots * cell_count * 2,
            wgpu::BufferUsages::empty(),
        );
        let corners = storage(
            "motion corners",
            slots * max_corners * 2,
            wgpu::BufferUsages::empty(),
        );
        let counts = storage("motion counts", slots + batch, wgpu::BufferUsages::COPY_SRC);
        let pairs = storage(
            "motion pairs",
            batch * max_corners * 4,
            wgpu::BufferUsages::COPY_SRC,
        );
        let table = storage("motion table", batch * 2, wgpu::BufferUsages::COPY_DST);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("motion readback"),
            size: ((batch * max_corners * 4 + batch) * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut geometry = [0u32; 20];
        for (l, (w, h)) in levels.iter().enumerate() {
            geometry[l] = *w as u32;
            geometry[4 + l] = *h as u32;
            geometry[8 + l] = level_offsets[l] as u32;
        }
        geometry[3] = levels.len() as u32;
        geometry[7] = plane_floats as u32;
        geometry[11] = slot_floats as u32;
        geometry[12] = cells.0;
        geometry[13] = cells.1;
        geometry[14] = cells.0 * cells.1;
        geometry[15] = max_corners as u32;
        geometry[16] = slots as u32;
        geometry[17] = batch as u32;
        let geometry = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("motion geometry"),
            contents: &bytes_u32(&geometry),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let rw = wgpu::BufferBindingType::Storage { read_only: false };
        let main_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("motion"),
            entries: &[
                entry(0, buffer(wgpu::BufferBindingType::Uniform)),
                entry(1, buffer(rw)),
                entry(2, buffer(rw)),
                entry(3, buffer(rw)),
                entry(4, buffer(rw)),
                entry(5, buffer(rw)),
                entry(6, buffer(rw)),
                entry(
                    7,
                    buffer(wgpu::BufferBindingType::Storage { read_only: true }),
                ),
            ],
        });
        let step_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("motion step"),
            entries: &[entry(0, buffer(wgpu::BufferBindingType::Uniform))],
        });
        let grey_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("motion grey"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                entry(3, buffer(wgpu::BufferBindingType::Uniform)),
                entry(4, buffer(rw)),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("motion"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let grey_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("motion grey"),
            source: wgpu::ShaderSource::Wgsl([IN_PLANE_WGSL, GREY_SHADER].concat().into()),
        });
        let main_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("motion"),
            bind_group_layouts: &[Some(&main_layout), Some(&step_layout)],
            immediate_size: 0,
        });
        let grey_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("motion grey"),
            bind_group_layouts: &[Some(&grey_layout)],
            immediate_size: 0,
        });
        let pipeline = |layout, module, name| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(layout),
                module,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let halve = pipeline(&main_pipeline_layout, &module, "halve");
        let slopes = pipeline(&main_pipeline_layout, &module, "slopes");
        let strengths = pipeline(&main_pipeline_layout, &module, "strengths");
        let cell_tops = pipeline(&main_pipeline_layout, &module, "cell_tops");
        let select = pipeline(&main_pipeline_layout, &module, "select_corners");
        let track = pipeline(&main_pipeline_layout, &module, "track");
        let grey = pipeline(&grey_pipeline_layout, &grey_module, "grey");

        let main_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("motion"),
            layout: &main_layout,
            entries: &[
                (0, &geometry),
                (1, &pyramid),
                (2, &strength),
                (3, &cells_buffer),
                (4, &corners),
                (5, &counts),
                (6, &pairs),
                (7, &table),
            ]
            .map(|(binding, b)| wgpu::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            }),
        });
        let step_binds = (0..LEVELS as u32)
            .map(|level| {
                let step = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("motion step"),
                    contents: &bytes_u32(&[level, 0, 0, 0]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("motion step"),
                    layout: &step_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: step.as_entire_binding(),
                    }],
                })
            })
            .collect();
        let grey_params = (0..batch)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("motion grey"),
                    size: 112,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("motion grey"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            gpu,
            width,
            height,
            levels,
            slot_floats,
            batch,
            slots,
            max_corners,
            halve,
            slopes,
            strengths,
            cell_tops,
            select,
            track,
            grey,
            grey_layout,
            grey_params,
            sampler,
            main_bind,
            step_binds,
            pyramid,
            counts,
            pairs,
            table,
            readback,
            cells,
            carry: None,
            queued: Vec::new(),
        })
    }

    /// The analysed picture's size.
    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Frames run together.
    pub fn batch(&self) -> usize {
        self.batch
    }

    /// Whether the batch is full, so [`GpuMotionEstimator::run`] is due.
    pub fn is_full(&self) -> bool {
        self.queued.len() >= self.batch
    }

    /// Forgets the frame before: the next frame starts a clip.
    pub fn reset(&mut self) {
        self.carry = None;
    }

    fn next_slot(&self) -> Result<usize, GpuMotionError> {
        if self.is_full() {
            return Err(GpuMotionError::Full);
        }
        let k = self.queued.len();
        Ok(match self.carry {
            Some(c) => (c + 1 + k) % self.slots,
            None => k,
        })
    }

    /// Adds a grey picture made on the CPU as the next frame.
    pub fn push_gray(&mut self, picture: &Gray) -> Result<(), GpuMotionError> {
        if (picture.width, picture.height) != (self.width, self.height) {
            return Err(GpuMotionError::Size(
                picture.width,
                picture.height,
                self.width,
                self.height,
            ));
        }
        let slot = self.next_slot()?;
        self.gpu.queue.write_buffer(
            &self.pyramid,
            (slot * self.slot_floats * 4) as u64,
            &bytes_f32(&picture.values),
        );
        self.queued.push(slot);
        Ok(())
    }

    /// Adds a decoded frame as the next one, made grey on the GPU at the analysis size and
    /// upright (`rotation`: clockwise degrees to show it upright). `importer` is the one that
    /// imported it, for a frame decoded on the GPU. The grey picture is made now and the frame
    /// handed back to the decoder once that is done, so a batch holds none of its pictures.
    pub fn push_frame(
        &mut self,
        mut frame: GpuFrame,
        importer: Option<&FrameImporter>,
        rotation: i32,
    ) -> Result<(), GpuMotionError> {
        let slot = self.next_slot()?;
        let k = self.queued.len();
        let turned = rotation.rem_euclid(360);
        let (sw, sh) = (frame.width as f32, frame.height as f32);
        let (uw, uh) = if turned == 90 || turned == 270 {
            (sh, sw)
        } else {
            (sw, sh)
        };
        let across = uw / self.width as f32;
        let down = uh / self.height as f32;
        let taps = |f: f32| (f.ceil() as u32).clamp(1, 8);
        let mut params = yuv_params(frame.color, frame.height).to_vec();
        params.extend([sw, sh, across, down]);
        let mut bytes = bytes_f32(&params);
        bytes.extend(bytes_u32(&[
            self.width as u32,
            self.height as u32,
            (slot * self.slot_floats) as u32,
            turned as u32,
            taps(across),
            taps(down),
            0,
            0,
        ]));
        self.gpu.queue.write_buffer(&self.grey_params[k], 0, &bytes);
        let bind = self
            .gpu
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("motion grey"),
                layout: &self.grey_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(frame.planes().y),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(frame.planes().uv),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.grey_params[k].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.pyramid.as_entire_binding(),
                    },
                ],
            });
        let transition = importer.and_then(|i| frame.transition(i));
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("motion grey"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("motion grey"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.grey);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(
                (self.width as u32).div_ceil(16),
                (self.height as u32).div_ceil(16),
                1,
            );
        }
        self.gpu
            .queue
            .submit(transition.into_iter().chain([encoder.finish()]));
        frame.release_after(&self.gpu.queue);
        self.queued.push(slot);
        Ok(())
    }

    /// Runs the frames added since the last run. For each, in order: the corners of the frame
    /// before and where they went (x, y, x', y'; lost ones left out), or `None` for the first
    /// frame of a clip and when the frame before has too few corners.
    pub fn run(&mut self) -> Result<Vec<Option<Vec<[f32; 4]>>>, GpuMotionError> {
        let queued = std::mem::take(&mut self.queued);
        if queued.is_empty() {
            return Ok(Vec::new());
        }
        let n = queued.len();
        let mut table = Vec::with_capacity(n * 2);
        let mut before = self.carry.map_or(NONE, |c| c as u32);
        for &slot in &queued {
            table.extend([slot as u32, before]);
            before = slot as u32;
        }
        let gpu = self.gpu.clone();
        gpu.queue.write_buffer(&self.table, 0, &bytes_u32(&table));

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("motion"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("motion"),
                timestamp_writes: None,
            });
            let groups = |w: usize, h: usize| ((w as u32).div_ceil(16), (h as u32).div_ceil(16));
            let frames = n as u32;
            pass.set_bind_group(0, &self.main_bind, &[]);
            pass.set_pipeline(&self.halve);
            for l in 0..self.levels.len() - 1 {
                pass.set_bind_group(1, &self.step_binds[l], &[]);
                let (x, y) = groups(self.levels[l + 1].0, self.levels[l + 1].1);
                pass.dispatch_workgroups(x, y, frames);
            }
            pass.set_pipeline(&self.slopes);
            for (l, (w, h)) in self.levels.iter().enumerate() {
                pass.set_bind_group(1, &self.step_binds[l], &[]);
                let (x, y) = groups(*w, *h);
                pass.dispatch_workgroups(x, y, frames);
            }
            pass.set_bind_group(1, &self.step_binds[0], &[]);
            pass.set_pipeline(&self.strengths);
            let (x, y) = groups(self.width, self.height);
            pass.dispatch_workgroups(x, y, frames);
            if self.cells.0 * self.cells.1 > 0 {
                pass.set_pipeline(&self.cell_tops);
                pass.dispatch_workgroups(self.cells.0, self.cells.1, frames);
            }
            pass.set_pipeline(&self.select);
            pass.dispatch_workgroups(1, 1, frames);
            pass.set_pipeline(&self.track);
            pass.dispatch_workgroups((self.max_corners as u32).div_ceil(64), 1, frames);
        }
        let pair_bytes = (n * self.max_corners * 16) as u64;
        let counts_at = (self.batch * self.max_corners * 16) as u64;
        encoder.copy_buffer_to_buffer(&self.pairs, 0, &self.readback, 0, pair_bytes);
        encoder.copy_buffer_to_buffer(
            &self.counts,
            (self.slots * 4) as u64,
            &self.readback,
            counts_at,
            (n * 4) as u64,
        );
        let index = gpu.queue.submit([encoder.finish()]);
        self.carry = Some(before as usize);

        let slice = self.readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        gpu.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            })
            .map_err(|e| GpuMotionError::Gpu(e.to_string()))?;
        let out = {
            let data = slice
                .get_mapped_range()
                .map_err(|e| GpuMotionError::Gpu(e.to_string()))?;
            let f32_at = |at: usize| f32::from_le_bytes(data[at..at + 4].try_into().unwrap());
            let u32_at = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
            (0..n)
                .map(|z| {
                    let count = u32_at(counts_at as usize + z * 4) as usize;
                    let first = z == 0 && table[1] == NONE;
                    if first || count < MIN_POINTS {
                        return None;
                    }
                    let pairs = (0..count)
                        .filter_map(|c| {
                            let at = (z * self.max_corners + c) * 16;
                            let p = [f32_at(at), f32_at(at + 4), f32_at(at + 8), f32_at(at + 12)];
                            (p[2] >= 0.0).then_some(p)
                        })
                        .collect();
                    Some(pairs)
                })
                .collect()
        };
        self.readback.unmap();
        Ok(out)
    }

    /// The motion into each of `pictures` from the one before (the first gets `None`), a batch
    /// at a time, each step fitted by a fresh [`MotionEstimator`] (tests and benchmarks).
    pub fn estimate_all(
        &mut self,
        pictures: &[Gray],
    ) -> Result<Vec<Option<Motion>>, GpuMotionError> {
        self.reset();
        let (cx, cy) = (self.width as f32 / 2.0, self.height as f32 / 2.0);
        let mut out = Vec::with_capacity(pictures.len());
        for chunk in pictures.chunks(self.batch) {
            for picture in chunk {
                self.push_gray(picture)?;
            }
            for pairs in self.run()? {
                out.push(pairs.and_then(|p| MotionEstimator::new().fit(&p, cx, cy)));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::scene::{HEIGHT, WIDTH, frame, shake_path};
    use crate::video_import::padded;

    fn gpu() -> Option<Arc<SharedDevice>> {
        match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
            Ok(gpu) => Some(Arc::new(gpu)),
            Err(e) => {
                eprintln!("no GPU to test on: {e}");
                None
            }
        }
    }

    /// The corners and where they went in three pictures of the shaky scene, decoded frames
    /// turned by `rotation`: alone, and with a decoder's padding around them.
    fn corners_of_frames(gpu: &Arc<SharedDevice>, rotation: i32) -> [Vec<Vec<[f32; 4]>>; 2] {
        let pictures: Vec<[GpuFrame; 2]> = shake_path()[..3]
            .iter()
            .map(|motion| {
                let picture = frame(*motion, None);
                padded::pair(
                    gpu,
                    (WIDTH as u32, HEIGHT as u32),
                    false,
                    |x, y| (picture.values[y as usize * WIDTH + x as usize] * 255.0).round() as u8,
                    padded::chroma,
                )
            })
            .collect();
        let (mut alone, mut stored) = (Vec::new(), Vec::new());
        for [a, s] in pictures {
            alone.push(a);
            stored.push(s);
        }
        let (width, height) = if rotation % 180 == 0 {
            (WIDTH, HEIGHT)
        } else {
            (HEIGHT, WIDTH)
        };
        let mut estimator = GpuMotionEstimator::new(gpu.clone(), width, height, 3).unwrap();
        [alone, stored].map(|frames| {
            estimator.reset();
            for f in frames {
                estimator.push_frame(f, None, rotation).unwrap();
            }
            // The first picture has no picture before it.
            estimator.run().unwrap().into_iter().flatten().collect()
        })
    }

    /// The grey pictures are made of the picture alone, not of what its decoder stored beyond
    /// it (#422), whichever way the picture is turned.
    #[test]
    fn padding_beyond_the_picture_is_not_analysed() {
        let Some(gpu) = gpu() else { return };
        let mut off = Vec::new();
        for rotation in [0, 90, 180, 270] {
            let [alone, stored] = corners_of_frames(&gpu, rotation);
            assert_eq!(alone.len(), 2);
            assert!(
                alone.iter().all(|pairs| pairs.len() >= 20),
                "too few corners"
            );
            for (i, (alone, stored)) in alone.iter().zip(&stored).enumerate() {
                let worst = alone
                    .iter()
                    .zip(stored)
                    .flat_map(|(a, s)| a.iter().zip(s).map(|(a, s)| (a - s).abs()))
                    .fold(0.0f32, f32::max);
                if alone.len() != stored.len() || worst > 0.01 {
                    off.push(format!(
                        "turned {rotation}, picture {}: {} corners, {} with padding, \
                         {worst} px apart",
                        i + 1,
                        alone.len(),
                        stored.len()
                    ));
                }
            }
        }
        assert!(off.is_empty(), "{off:#?}");
    }

    #[test]
    fn levels_are_the_cpu_ones() {
        assert_eq!(level_sizes(320, 180), [(320, 180), (160, 90), (80, 45)]);
        assert_eq!(level_sizes(320, 568), [(320, 568), (160, 284), (80, 142)]);
        assert_eq!(level_sizes(40, 30), [(40, 30)]);
    }

    /// The GPU finds the CPU's corners and tracks them to the same places, and the fitted
    /// motion along the mobile test's shake path is the CPU's within a hundredth of a pixel.
    #[test]
    fn the_gpu_estimates_match_the_cpu_port() {
        let Some(gpu) = gpu() else { return };
        let path = shake_path();
        let pictures: Vec<Gray> = path.iter().map(|m| frame(*m, None)).collect();
        let (w, h) = (pictures[0].width, pictures[0].height);
        // A batch smaller than the clip, so frames carry over between runs.
        let mut estimator = GpuMotionEstimator::new(gpu.clone(), w, h, 7).unwrap();
        estimator.reset();
        let mut gpu_pairs = Vec::new();
        for chunk in pictures.chunks(estimator.batch()) {
            for p in chunk {
                estimator.push_gray(p).unwrap();
            }
            gpu_pairs.extend(estimator.run().unwrap());
        }
        assert_eq!(gpu_pairs.len(), pictures.len());
        assert!(
            gpu_pairs[0].is_none(),
            "the first frame has no frame before"
        );

        let cpu = MotionEstimator::new();
        let prepared: Vec<_> = pictures.iter().map(|p| cpu.prepare(p.clone())).collect();
        let (mut corners, mut same, mut worst_track) = (0, 0, 0.0f32);
        let (mut worst_dx, mut worst_angle) = (0.0f32, 0.0f32);
        for i in 1..pictures.len() {
            let cpu_pairs = cpu.pairs(&prepared[i - 1], &prepared[i]).unwrap();
            let gpu_pairs = gpu_pairs[i].as_ref().expect("pairs");
            for c in &cpu_pairs {
                corners += 1;
                if let Some(g) = gpu_pairs.iter().find(|g| g[0] == c[0] && g[1] == c[1]) {
                    same += 1;
                    worst_track = worst_track
                        .max((g[2] - c[2]).abs())
                        .max((g[3] - c[3]).abs());
                }
            }
            let a = MotionEstimator::new().fit(&cpu_pairs, 160.0, 90.0).unwrap();
            let b = MotionEstimator::new().fit(gpu_pairs, 160.0, 90.0).unwrap();
            worst_dx = worst_dx.max((a.dx - b.dx).abs()).max((a.dy - b.dy).abs());
            worst_angle = worst_angle.max((a.angle - b.angle).abs());
            assert!((a.scale - b.scale).abs() < 1e-4, "{a:?} {b:?}");
        }
        eprintln!(
            "{same} of {corners} corners the same, tracks within {worst_track} px, \
             motion within {worst_dx} px and {worst_angle} rad"
        );
        assert!(same as f32 >= 0.97 * corners as f32, "{same} of {corners}");
        assert!(worst_track < 1e-3, "tracks differ by {worst_track} px");
        assert!(worst_dx < 0.01, "motion differs by {worst_dx} px");
        assert!(worst_angle < 1e-4, "angle differs by {worst_angle}");

        // The same through `estimate_all`, and a flat picture has nothing to track.
        let all = estimator.estimate_all(&pictures[..3]).unwrap();
        assert!(all[0].is_none() && all[1].is_some() && all[2].is_some());
        let flat = Gray::new(w, h, vec![0.4; w * h]);
        let none = estimator.estimate_all(&[flat.clone(), flat]).unwrap();
        assert_eq!(none, [None, None]);
        assert!(matches!(
            GpuMotionEstimator::new(gpu, 320, 20_000, 12),
            Err(GpuMotionError::TooLarge(320, 20_000))
        ));
        let wrong = Gray::new(8, 8, vec![0.0; 64]);
        assert!(matches!(
            estimator.push_gray(&wrong),
            Err(GpuMotionError::Size(..))
        ));
    }
}
