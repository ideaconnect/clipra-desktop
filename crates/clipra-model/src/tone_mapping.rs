//! HDR video as SDR: what happens to one pixel of an HLG or PQ video when it is drawn, on the
//! CPU. `yuv_to_rgb` in `clipra-gpu` (`nv12.rs`) does the same maths with the same constants for
//! the preview and the export; this is for the pictures no compositor draws: thumbnails,
//! filmstrips, the pickers' stills and what Auto and the Cutout panel look at (#270). A change to
//! either has to reach the other, and mobile.
//!
//! 1. The signal becomes display light: PQ's EOTF, or HLG's inverse OETF and its OOTF on a
//!    1000 cd/m² display.
//! 2. BT.2020's primaries become BT.709's. A colour outside BT.709 moves onto its edge, toward
//!    the grey of its own luminance.
//! 3. The brightest channel goes through BT.2390's EETF, from [`ToneMapping::PEAK`] to
//!    [`ToneMapping::WHITE`]. The others keep their share of it, which keeps the hue.
//! 4. BT.1886's gamma encodes the result.
//!
//! Light is in PQ's units: 1 is 10000 cd/m². Ported from the mobile `ToneMapping.kt`; the maths
//! stays in `f32`, as the mobile `Float` maths does.

use std::sync::LazyLock;

use crate::color_math::ColorMath;
use crate::kotlin::{coerce_in, exp, ln, pow};

/// The transfer functions of HDR video (ITU-R BT.2100): how its signal stands for light.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdrTransfer {
    Hlg,
    Pq,
}

/// What the signal of an HDR video means: its transfer, and whether its colours are BT.2020's,
/// as HDR video's are, or BT.709's already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HdrSignal {
    pub transfer: HdrTransfer,
    pub bt2020: bool,
}

pub struct ToneMapping;

/// HLG's third constant (BT.2100).
static HLG_C: LazyLock<f32> =
    LazyLock::new(|| 0.5 - ToneMapping::HLG_A * ln(4.0 * ToneMapping::HLG_A));
/// The EETF's source peak as a PQ signal.
static SOURCE: LazyLock<f32> = LazyLock::new(|| pq_signal(ToneMapping::PEAK));
/// SDR white as a share of the source peak's signal.
static MAX_LUM: LazyLock<f32> = LazyLock::new(|| pq_signal(ToneMapping::WHITE) / *SOURCE);
/// Where the EETF starts to bend.
static KNEE: LazyLock<f32> = LazyLock::new(|| 1.5 * *MAX_LUM - 0.5);

impl ToneMapping {
    /// The light every source is taken to reach: 1000 cd/m².
    pub const PEAK: f32 = 0.1;
    /// SDR white, BT.2408's reference white: 203 cd/m².
    pub const WHITE: f32 = 0.0203;
    /// BT.1886's gamma.
    pub const GAMMA: f32 = 2.4;

    pub const PQ_M1: f32 = 2610.0 / 16384.0;
    pub const PQ_M2: f32 = 2523.0 / 4096.0 * 128.0;
    pub const PQ_C1: f32 = 3424.0 / 4096.0;
    pub const PQ_C2: f32 = 2413.0 / 4096.0 * 32.0;
    pub const PQ_C3: f32 = 2392.0 / 4096.0 * 32.0;

    pub const HLG_A: f32 = 0.178_832_77;
    pub const HLG_B: f32 = 1.0 - 4.0 * Self::HLG_A;
    /// HLG's system gamma on a 1000 cd/m² display.
    pub const HLG_GAMMA: f32 = 1.2;

    /// The luminance of BT.2020's red, green and blue.
    pub const LUMA_2020: [f32; 3] = [0.2627, 0.6780, 0.0593];

    /// BT.2020's primaries to BT.709's in linear light (ITU-R BT.2087), row by row.
    pub const TO_709: [[f32; 3]; 3] = [
        [1.660_491, -0.587_641_1, -0.072_849_9],
        [-0.124_550_5, 1.132_899_9, -0.008_349_4],
        [-0.018_150_8, -0.100_578_9, 1.118_729_7],
    ];

    /// The SDR colour (BT.709, 0 to 1) of an HDR video's `signal` (R'G'B', 0 to 1).
    pub fn to_sdr(signal: [f32; 3], hdr: HdrSignal) -> [f32; 3] {
        let light = match hdr.transfer {
            HdrTransfer::Hlg => hlg_light(signal),
            HdrTransfer::Pq => signal.map(pq_light),
        };
        let mut rgb = if hdr.bt2020 { to_bt709(light) } else { light };
        let low = rgb[0].min(rgb[1]).min(rgb[2]);
        if low < 0.0 {
            let luma = ColorMath::luma(rgb);
            rgb = if luma > 0.0 {
                let keep = luma / (luma - low);
                rgb.map(|x| luma + (x - luma) * keep)
            } else {
                [0.0; 3]
            };
        }
        let peak = rgb[0].max(rgb[1]).max(rgb[2]);
        if peak > 0.0 {
            let scale = pq_light(eetf(pq_signal(peak))) / peak;
            rgb = rgb.map(|x| x * scale);
        }
        rgb.map(|x| pow(coerce_in(x / Self::WHITE, 0.0, 1.0), 1.0 / Self::GAMMA))
    }
}

/// PQ's EOTF (SMPTE ST 2084): the light of a signal.
fn pq_light(e: f32) -> f32 {
    let p = pow(coerce_in(e, 0.0, 1.0), 1.0 / ToneMapping::PQ_M2);
    let light = (p - ToneMapping::PQ_C1).max(0.0) / (ToneMapping::PQ_C2 - ToneMapping::PQ_C3 * p);
    pow(light, 1.0 / ToneMapping::PQ_M1)
}

/// The PQ signal of a light.
fn pq_signal(light: f32) -> f32 {
    let y = pow(light.max(0.0), ToneMapping::PQ_M1);
    pow(
        (ToneMapping::PQ_C1 + ToneMapping::PQ_C2 * y) / (1.0 + ToneMapping::PQ_C3 * y),
        ToneMapping::PQ_M2,
    )
}

/// HLG's inverse OETF: the scene's light, 0 to 1.
fn hlg_scene(e: f32) -> f32 {
    if e <= 0.5 {
        e * e / 3.0
    } else {
        (exp((e - *HLG_C) / ToneMapping::HLG_A) + ToneMapping::HLG_B) / 12.0
    }
}

/// An HLG picture's light on its nominal display (the OOTF).
fn hlg_light(signal: [f32; 3]) -> [f32; 3] {
    let scene = signal.map(hlg_scene);
    let [r, g, b] = ToneMapping::LUMA_2020;
    let luma = r * scene[0] + g * scene[1] + b * scene[2];
    let gain = ToneMapping::PEAK * pow(luma.max(1e-6), ToneMapping::HLG_GAMMA - 1.0);
    scene.map(|x| gain * x)
}

/// BT.2020's primaries to BT.709's; below 0 is outside BT.709.
fn to_bt709(c: [f32; 3]) -> [f32; 3] {
    ToneMapping::TO_709.map(|[r, g, b]| r * c[0] + g * c[1] + b * c[2])
}

/// BT.2390's EETF on PQ signals: up to the knee as it is, then bent toward SDR white.
fn eetf(e: f32) -> f32 {
    let (source, max_lum, knee) = (*SOURCE, *MAX_LUM, *KNEE);
    let e1 = coerce_in(e / source, 0.0, 1.0);
    if e1 < knee {
        return e1 * source;
    }
    let t = (e1 - knee) / (1.0 - knee);
    let t2 = t * t;
    let t3 = t2 * t;
    let bent = (2.0 * t3 - 3.0 * t2 + 1.0) * knee
        + (t3 - 2.0 * t2 + t) * (1.0 - knee)
        + (-2.0 * t3 + 3.0 * t2) * max_lum;
    bent * source
}
