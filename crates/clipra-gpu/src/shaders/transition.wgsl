// One of the 24 transitions (#26), numbered as `Transitions::ALL`, the mobile TRANSITION
// program: the outgoing clip (`clip_a`) and the incoming one (`clip_b`), each drawn alone and
// placed, combined at `progress` (eased). It works inside `region` (left, bottom, width, height
// in GL texture coordinates; the whole frame in a project), so motion stays within it. Output
// is straight alpha, blended like a layer.

struct Params {
    // Left, bottom, width, height in GL texture coordinates.
    region: vec4f,
    // x: progress, y: the region's aspect (width over height), z: time in seconds.
    misc: vec4f,
    // x: the transition, numbered as `Transitions::ALL`.
    kind: vec4i,
};

@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var clip_a: texture_2d<f32>;
@group(0) @binding(4) var clip_b: texture_2d<f32>;

const PI: f32 = 3.14159265;

fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    var f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    let bottom = mix(hash(i), hash(i + vec2f(1.0, 0.0)), f.x);
    let top = mix(hash(i + vec2f(0.0, 1.0)), hash(i + vec2f(1.0, 1.0)), f.x);
    return mix(bottom, top, f.y);
}

// d: where in the region, 0 to 1, y down. Outside it nothing is drawn.
fn at(t: texture_2d<f32>, d: vec2f) -> vec4f {
    if (d.x < 0.0 || d.x > 1.0 || d.y < 0.0 || d.y > 1.0) {
        return vec4f(0.0);
    }
    return tex(t, params.region.xy + vec2f(d.x, 1.0 - d.y) * params.region.zw);
}

fn premul(c: vec4f) -> vec4f {
    return vec4f(c.rgb * c.a, c.a);
}

fn unpremul(p: vec4f) -> vec4f {
    if (p.a > 0.0) {
        return vec4f(p.rgb / p.a, p.a);
    }
    return vec4f(0.0);
}

fn blend(x: vec4f, y: vec4f, k: f32) -> vec4f {
    return unpremul(mix(premul(x), premul(y), k));
}

fn over(top: vec4f, bottom: vec4f) -> vec4f {
    return unpremul(premul(top) + premul(bottom) * (1.0 - top.a));
}

fn screen(b: vec3f, s: vec3f, amount: f32) -> vec3f {
    return mix(b, b + s - b * s, amount);
}

// A round blur of radius r (fraction of the region's height).
fn blurred(t: texture_2d<f32>, d: vec2f, r: f32) -> vec4f {
    var sum = premul(at(t, d));
    for (var i = 0; i < 12; i++) {
        let angle = f32(i) * PI / 6.0;
        let o = vec2f(cos(angle) / params.misc.y, sin(angle)) * r;
        sum += premul(at(t, d + o)) + premul(at(t, d + o * 0.5));
    }
    return unpremul(sum / 25.0);
}

// A sideways motion blur of length r.
fn smear(t: texture_2d<f32>, d: vec2f, r: f32) -> vec4f {
    var sum = vec4f(0.0);
    for (var i = -6; i <= 6; i++) {
        sum += premul(at(t, d + vec2f(f32(i) / 6.0 * r, 0.0)));
    }
    return unpremul(sum / 13.0);
}

// Where to sample for a picture turned clockwise by angle and scaled about the centre.
fn turned(d: vec2f, angle: f32, scale: f32) -> vec2f {
    let aspect = params.misc.y;
    var v = (d - 0.5) * vec2f(aspect, 1.0);
    let s = sin(angle);
    let c = cos(angle);
    v = vec2f(c * v.x + s * v.y, -s * v.x + c * v.y) / scale;
    return v / vec2f(aspect, 1.0) + 0.5;
}

// Distance from a point, in fractions of the region's diagonal.
fn reach(d: vec2f, origin: vec2f) -> f32 {
    let aspect = params.misc.y;
    return length((d - origin) * vec2f(aspect, 1.0)) / length(vec2f(aspect, 1.0));
}

// Shifted bands keep to the picture, repeating its edge.
fn glitch_at(shifted: vec2f, k: f32, split: f32) -> vec4f {
    let q = clamp(shifted, vec2f(split), vec2f(1.0 - split));
    var g = blend(at(clip_a, q), at(clip_b, q), k);
    g.r = blend(at(clip_a, q + vec2f(split, 0.0)), at(clip_b, q + vec2f(split, 0.0)), k).r;
    g.b = blend(at(clip_a, q - vec2f(split, 0.0)), at(clip_b, q - vec2f(split, 0.0)), k).b;
    return g;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    let local = (in.tex - params.region.xy) / params.region.zw;
    if (any(local < vec2f(0.0)) || any(local > vec2f(1.0))) {
        // Outside the region the transition draws nothing.
        return vec4f(0.0);
    }
    let d = vec2f(local.x, 1.0 - local.y);
    let p = params.misc.x;
    let aspect = params.misc.y;
    let time = params.misc.z;
    let kind = params.kind.x;
    let peak = sin(PI * p);
    let soft = 0.004;
    let black = vec4f(0.0, 0.0, 0.0, 1.0);
    let white = vec4f(1.0);
    let a = at(clip_a, d);
    let b = at(clip_b, d);
    var c = b;
    if (p < 0.5) {
        c = a;
    }
    if (kind == 0) {
        c = blend(a, b, p);
    } else if (kind == 1) {
        if (p < 0.5) {
            c = blend(a, black, p * 2.0);
        } else {
            c = blend(black, b, p * 2.0 - 1.0);
        }
    } else if (kind == 2) {
        if (p < 0.5) {
            c = blend(a, white, p * 2.0);
        } else {
            c = blend(white, b, p * 2.0 - 1.0);
        }
    } else if (kind == 3) {
        // Wipe left: the incoming clip from the right.
        c = blend(a, b, smoothstep(1.0 - p - soft, 1.0 - p + soft, d.x));
    } else if (kind == 4) {
        // Wipe down: from the top.
        c = blend(a, b, 1.0 - smoothstep(p - soft, p + soft, d.y));
    } else if (kind == 5) {
        // Clock: a hand sweeping clockwise from twelve.
        var t = atan2(d.x - 0.5, 0.5 - d.y);
        if (t < 0.0) {
            t += 2.0 * PI;
        }
        c = blend(a, b, 1.0 - smoothstep(p - 0.003, p + 0.003, t / (2.0 * PI)));
    } else if (kind == 6) {
        let r = reach(d, vec2f(0.5)) * 2.0;
        c = blend(a, b, 1.0 - smoothstep(p - soft, p + soft, r));
    } else if (kind == 7) {
        // Split: opening from the centre.
        let open = p * 0.5;
        c = blend(a, b, 1.0 - smoothstep(open - soft, open + soft, abs(d.x - 0.5)));
    } else if (kind == 8) {
        c = over(at(clip_b, d - vec2f(1.0 - p, 0.0)), a);
    } else if (kind == 9) {
        c = over(at(clip_b, d - vec2f(0.0, 1.0 - p)), a);
    } else if (kind == 10) {
        c = over(at(clip_b, d - vec2f(1.0 - p, 0.0)), at(clip_a, d + vec2f(p, 0.0)));
    } else if (kind == 11) {
        let zoomed = blurred(clip_a, 0.5 + (d - 0.5) / (1.0 + 1.5 * p), 0.02 * p);
        c = blend(zoomed, b, smoothstep(0.2, 0.9, p));
    } else if (kind == 12) {
        c = over(at(clip_b, 0.5 + (d - 0.5) / (0.1 + 0.9 * p)), a);
    } else if (kind == 13) {
        // Whip pan: both race left, smeared, with light streaks.
        let r = 0.08 * peak;
        c = over(smear(clip_b, d - vec2f(1.0 - p, 0.0), r), smear(clip_a, d + vec2f(p, 0.0), r));
        c = vec4f(screen(c.rgb, vec3f(1.0), step(0.8, fract(d.x * 40.0)) * 0.12 * peak), c.a);
    } else if (kind == 14) {
        c = over(at(clip_b, turned(d, radians(70.0) * (1.0 - p), 0.4 + 0.6 * p)), a);
    } else if (kind == 15) {
        let tick = floor(time * 30.0);
        let j = (vec2f(hash(vec2f(tick, 1.0)), hash(vec2f(tick, 2.0))) - 0.5) * 0.06 * peak;
        c = blend(at(clip_a, d + j), at(clip_b, d - j), smoothstep(0.3, 0.7, p));
    } else if (kind == 16) {
        // Cube: the outgoing face turns away to the left, the incoming one comes in.
        let edge = 1.0 - p;
        if (d.x < edge) {
            let x = d.x / max(edge, 1e-4);
            let squeeze = 1.0 - 0.25 * p * (1.0 - x);
            c = at(clip_a, vec2f(x, 0.5 + (d.y - 0.5) / squeeze));
            c = vec4f(c.rgb * (1.0 - 0.5 * p), c.a);
        } else {
            let x = (d.x - edge) / max(p, 1e-4);
            let squeeze = 1.0 - 0.25 * (1.0 - p) * x;
            c = at(clip_b, vec2f(x, 0.5 + (d.y - 0.5) / squeeze));
            c = vec4f(c.rgb * (1.0 - 0.5 * (1.0 - p)), c.a);
        }
    } else if (kind == 17) {
        let tick = floor(time * 20.0);
        let band = floor(d.y * 20.0);
        var shift = 0.0;
        if (hash(vec2f(band, tick)) > 0.55) {
            shift = (hash(vec2f(tick, band)) - 0.5) * 0.25 * peak;
        }
        c = glitch_at(d + vec2f(shift, 0.0), smoothstep(0.45, 0.55, p), 0.02 * peak);
        let f = fract(d.y * 16.0);
        if (f >= 0.4 && f < 0.5333) {
            c = vec4f(screen(c.rgb, vec3f(0.0, 1.0, 0.918), 0.5 * peak), c.a);
        } else if (f >= 0.8667) {
            c = vec4f(screen(c.rgb, vec3f(1.0, 0.0, 0.361), 0.5 * peak), c.a);
        }
    } else if (kind == 18) {
        c = blend(a, b, smoothstep(0.4, 0.6, p));
        // `max` keeps pow off a negative peak (sin(PI) rounds below 0), where GLSL is undefined.
        c = vec4f(mix(c.rgb, vec3f(1.0), 0.95 * pow(max(peak, 0.0), 1.5)), c.a);
    } else if (kind == 19) {
        let r = 0.03 * peak;
        c = blend(blurred(clip_a, d, r), blurred(clip_b, d, r), p);
    } else if (kind == 20) {
        let size = max(0.06 * peak, 0.002);
        let cell = vec2f(size / aspect, size);
        let q = (floor(d / cell) + 0.5) * cell;
        c = blend(at(clip_a, q), at(clip_b, q), smoothstep(0.4, 0.6, p));
    } else if (kind == 21) {
        c = blend(a, b, p);
        let r = reach(d, vec2f(0.7, 0.3));
        let orange = vec3f(1.0, 0.59, 0.24);
        let glow = mix(orange, vec3f(1.0, 0.31, 0.31), smoothstep(0.0, 0.4, r));
        c = vec4f(screen(c.rgb, glow, (1.0 - smoothstep(0.0, 0.7, r)) * 0.95 * peak), c.a);
    } else if (kind == 22) {
        // Film burn: a hot spot moving across, with a ragged edge.
        c = blend(a, b, smoothstep(0.3, 0.7, p));
        let r = reach(d, vec2f(0.2 + 0.6 * p, 0.6)) + (noise(d * 8.0 + time) - 0.5) * 0.08;
        let hot = vec3f(1.0, 0.96, 0.82);
        let orange = vec3f(1.0, 0.47, 0.12);
        let ember = vec3f(0.47, 0.08, 0.0);
        var heat: vec3f;
        if (r < 0.25) {
            heat = mix(hot, orange, smoothstep(0.1, 0.25, r));
        } else {
            heat = mix(orange, ember, clamp((r - 0.25) / 0.2, 0.0, 1.0));
        }
        c = vec4f(screen(c.rgb, heat, (1.0 - smoothstep(0.45, 0.7, r)) * peak), c.a);
    } else if (kind == 23) {
        // Ink: a blot spreading from the lower left.
        let v = (d - vec2f(0.38, 0.6)) * vec2f(aspect, 1.0) / vec2f(1.4, 1.0);
        let r = length(v) / length(vec2f(aspect, 1.0)) + (noise(d * 6.0) - 0.5) * 0.12 + (noise(d * 18.0) - 0.5) * 0.04;
        let spread = p * 1.3 - 0.1;
        c = blend(a, b, 1.0 - smoothstep(spread - 0.01, spread + 0.01, r));
    }
    return stored(c);
}
