// A clip's colour grade (#28), a line-by-line port of `ColorMath` as the mobile GRADE program:
// exposure and white balance gains, contrast, saturation, the eight HSL ranges, a LUT at its
// strength, and the vignette. Left of `split` the picture shows as it was, for the Color board's
// before and after.
//
// The LUT is a 3D texture, sampled at its points' centres with trilinear filtering: the same
// blend of the eight nearest points as the mobile tiles (bilinear in a slice, mixed between two
// slices).

struct Params {
    // xyz: the gain of each channel (exposure and white balance).
    gain: vec4f,
    // x: contrast, y: saturation, z: vignette (-1 to 1), w: split (-1 for none).
    shape: vec4f,
    // x: 1 with HSL shifts, y: 1 with a LUT.
    flags: vec4i,
    // xyz: the LUT's domain minimum, w: its size (points a side).
    lut_min: vec4f,
    // xyz: the LUT's domain maximum, w: its strength.
    lut_max: vec4f,
    // Per range, in `HueRange::ALL` order: hue, saturation and luminance shifts (-1 to 1).
    hsl: array<vec4f, 8>,
};

@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var picture: texture_2d<f32>;
@group(0) @binding(4) var lut_table: texture_3d<f32>;

const LUMA: vec3f = vec3f(0.2126, 0.7152, 0.0722);

fn range_degrees(i: i32) -> f32 {
    if (i == 0) {
        return 0.0;
    }
    if (i == 1) {
        return 30.0;
    }
    if (i == 2) {
        return 60.0;
    }
    if (i == 3) {
        return 120.0;
    }
    if (i == 4) {
        return 180.0;
    }
    if (i == 5) {
        return 225.0;
    }
    if (i == 6) {
        return 270.0;
    }
    return 315.0;
}

fn range_shift(i: i32) -> vec3f {
    return params.hsl[i].xyz;
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> vec3f {
    let k = clamp(abs(gl_mod3(h / 60.0 + vec3f(0.0, 4.0, 2.0), 6.0) - 3.0) - 1.0, vec3f(0.0), vec3f(1.0));
    return l + s * (k - 0.5) * (1.0 - abs(2.0 * l - 1.0));
}

fn hsl(c: vec3f) -> vec3f {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    let chroma = mx - mn;
    if (chroma <= 0.0) {
        return c;
    }
    let l = (mx + mn) / 2.0;
    let s = chroma / max(1.0 - abs(2.0 * l - 1.0), 0.000001);
    var h: f32;
    if (mx == c.r) {
        h = 60.0 * gl_mod((c.g - c.b) / chroma, 6.0);
    } else if (mx == c.g) {
        h = 60.0 * ((c.b - c.r) / chroma + 2.0);
    } else {
        h = 60.0 * ((c.r - c.g) / chroma + 4.0);
    }
    var i = 7;
    for (var j = 0; j < 8; j++) {
        if (h >= range_degrees(j)) {
            i = j;
        }
    }
    var next = i + 1;
    if (i == 7) {
        next = 0;
    }
    var end = range_degrees(next);
    if (next == 0) {
        end = 360.0;
    }
    let t = (h - range_degrees(i)) / (end - range_degrees(i));
    let f = clamp(chroma * 4.0, 0.0, 1.0);
    let shift = mix(range_shift(i), range_shift(next), t) * f;
    let hue = gl_mod(h + shift.x * 30.0, 360.0);
    let sat = clamp(s * (1.0 + shift.y), 0.0, 1.0);
    let lum = clamp(l * (1.0 + 0.5 * shift.z), 0.0, 1.0);
    return hsl_to_rgb(hue, sat, lum);
}

fn lut(c: vec3f) -> vec3f {
    let size = params.lut_min.w;
    let p = clamp((c - params.lut_min.xyz) / (params.lut_max.xyz - params.lut_min.xyz), vec3f(0.0), vec3f(1.0)) * (size - 1.0);
    // Red across, green down, blue through the slices, as the table lists them.
    return textureSampleLevel(lut_table, linear_sampler, (p + 0.5) / size, 0.0).rgb;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    let source = straight(picture, in.tex);
    if (in.tex.x < params.shape.w) {
        return stored(premul(source));
    }
    var c = source.rgb * params.gain.xyz;
    c = (c - 0.5) * params.shape.x + 0.5;
    let luma = dot(c, LUMA);
    c = clamp(luma + (c - luma) * params.shape.y, vec3f(0.0), vec3f(1.0));
    if (params.flags.x == 1) {
        c = hsl(c);
    }
    if (params.flags.y == 1) {
        c = mix(c, lut(c), params.lut_max.w);
    }
    let vignette = params.shape.z;
    if (vignette != 0.0) {
        let d = (in.tex - 0.5) * 2.0;
        let f = smoothstep(0.3, 1.0, length(d) / sqrt(2.0));
        if (vignette > 0.0) {
            c *= 1.0 - 0.75 * vignette * f;
        } else {
            c += (1.0 - c) * -vignette * 0.5 * f;
        }
    }
    return stored(premul(vec4f(clamp(c, vec3f(0.0), vec3f(1.0)), source.a)));
}
