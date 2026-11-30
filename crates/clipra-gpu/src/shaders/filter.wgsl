// One filter (#25) on a clip's picture (straight alpha, upright), the mobile FILTER program: it
// samples the input (plain, in mosaic blocks, with the colours split, or glitched), applies the
// CSS filter functions as one colour matrix, blends an overlay (gradient or pattern) on top with
// its blend mode, and mixes the result with the original (usually the same input) by strength,
// inside the mask (#27) when the clip has one. `FilterRecipes` sets the parameters; positions in
// the overlay and the mask are in fractions of the picture, y down, as in CSS.

struct Params {
    // The colour matrix, applied to vec4(rgb, 1).
    matrix: mat4x4f,
    // xy: the picture's size in pixels, zw: a mosaic block in texture coordinates.
    size_block: vec4f,
    // x: sampling, y: overlay, z: the overlay's blend mode, w: the mask's shape.
    modes: vec4i,
    // x: time in seconds, y: strength, z: the mask's turn (radians), w: its feather.
    misc: vec4f,
    // xy: the mask's centre, zw: its size.
    mask: vec4f,
    // x: the mask's corner radius, y: 1 when inverted.
    mask_more: vec4f,
    // The gradient: direction (linear), or centre and shape (radial).
    gradient: vec4f,
    // The four stops' positions.
    stops: vec4f,
    // The four stops' colours, straight RGBA.
    colors: array<vec4f, 4>,
};

@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var picture: texture_2d<f32>;
@group(0) @binding(4) var original_picture: texture_2d<f32>;

fn split(uv: vec2f, d: f32) -> vec4f {
    var c = tex(picture, uv);
    c.r = tex(picture, uv - vec2f(d, 0.0)).r;
    c.b = tex(picture, uv + vec2f(d, 0.0)).b;
    return c;
}

fn sample_input(uv: vec2f) -> vec4f {
    let sampling = params.modes.x;
    let block = params.size_block.zw;
    if (sampling == 1) {
        return tex(picture, (floor(uv / block) + 0.5) * block);
    }
    if (sampling == 2) {
        return split(uv, 0.006);
    }
    if (sampling == 3) {
        // Some of 24 bands slide sideways with split colours, changing 8 times a second.
        let band = floor((1.0 - uv.y) * 24.0);
        let tick = floor(params.misc.x * 8.0);
        var shift = 0.0;
        if (hash(vec2f(band, tick)) > 0.7) {
            shift = (hash(vec2f(tick, band)) - 0.5) * 0.08;
        }
        let p = vec2f(uv.x + shift, uv.y);
        if (shift != 0.0) {
            return split(p, 0.01);
        }
        return tex(picture, p);
    }
    if (sampling == 4) {
        return split(uv, -0.003);
    }
    return tex(picture, uv);
}

fn premultiplied(c: vec4f) -> vec4f {
    return vec4f(c.rgb * c.a, c.a);
}

// Up to four stops, interpolated premultiplied as CSS does.
fn gradient_at(t: f32) -> vec4f {
    let c0 = premultiplied(params.colors[0]);
    let c1 = premultiplied(params.colors[1]);
    let c2 = premultiplied(params.colors[2]);
    let c3 = premultiplied(params.colors[3]);
    let stops = params.stops;
    var p = c3;
    if (t <= stops.x) {
        p = c0;
    } else if (t <= stops.y) {
        p = mix(c0, c1, (t - stops.x) / max(stops.y - stops.x, 1e-5));
    } else if (t <= stops.z) {
        p = mix(c1, c2, (t - stops.y) / max(stops.z - stops.y, 1e-5));
    } else if (t <= stops.w) {
        p = mix(c2, c3, (t - stops.z) / max(stops.w - stops.z, 1e-5));
    }
    if (p.a > 0.0) {
        return vec4f(p.rgb / p.a, p.a);
    }
    return vec4f(0.0);
}

fn overlay_color(uv: vec2f) -> vec4f {
    let overlay = params.modes.y;
    let size = params.size_block.xy;
    if (overlay == 1) {
        // Linear: the gradient line runs corner to corner at its angle.
        let dir = params.gradient.xy;
        let span = abs(size.x * dir.x) + abs(size.y * dir.y);
        return gradient_at(dot((uv - 0.5) * size, dir) / span + 0.5);
    }
    if (overlay == 2) {
        // Radial, reaching the farthest corner.
        let c = params.gradient.xy;
        if (params.gradient.z > 0.5) {
            let radii = max(c, 1.0 - c);
            return gradient_at(length((uv - c) / radii) / sqrt(2.0));
        }
        let far = max(c, 1.0 - c) * size;
        return gradient_at(length((uv - c) * size) / length(far));
    }
    if (overlay == 3) {
        let f = fract(uv.y * 16.0);
        if (f >= 0.4 && f < 0.5333) {
            return vec4f(0.0, 1.0, 0.918, 0.5);
        }
        if (f >= 0.8667) {
            return vec4f(1.0, 0.0, 0.361, 0.5);
        }
        return vec4f(0.0);
    }
    if (overlay == 4) {
        if (fract(uv.y * 80.0) < 0.3333) {
            return vec4f(0.0, 0.0, 0.0, 0.4);
        }
        return vec4f(0.0);
    }
    if (overlay == 5) {
        let n = hash(floor(uv * size) + fract(params.misc.x * 7.31) * 113.0);
        return vec4f(vec3f(n), 0.35);
    }
    if (overlay == 6) {
        let cell = min(size.x, size.y) / 30.0;
        let local = gl_mod2(uv * size, cell) - cell * 0.5;
        let d = length(local) / cell;
        return vec4f(0.0, 0.0, 0.0, 0.6 * (1.0 - smoothstep(0.24, 0.34, d)));
    }
    return vec4f(0.0);
}

// How much of the effect shows at d: 1 inside the mask, fading over the feather.
fn coverage(d: vec2f) -> f32 {
    let shape = params.modes.w;
    if (shape == 0) {
        return 1.0;
    }
    let size = params.size_block.xy;
    let aspect = size.x / size.y;
    let short_side = min(aspect, 1.0);
    let v = (d - params.mask.xy) * vec2f(aspect, 1.0);
    let s = sin(params.misc.z);
    let c = cos(params.misc.z);
    let local = vec2f(c * v.x + s * v.y, -s * v.x + c * v.y);
    let extent = params.mask.zw * vec2f(aspect, 1.0) * 0.5;
    var dist: f32;
    if (shape == 1) {
        let r = min(params.mask_more.x * short_side, min(extent.x, extent.y));
        let q = abs(local) - extent + r;
        dist = length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
    } else {
        dist = (length(local / max(extent, vec2f(1e-5))) - 1.0) * min(extent.x, extent.y);
    }
    let feather = params.misc.w * short_side;
    var inside: f32;
    if (feather > 0.0) {
        inside = 1.0 - smoothstep(0.0, feather, dist);
    } else if (dist <= 0.0) {
        inside = 1.0;
    } else {
        inside = 0.0;
    }
    if (params.mask_more.y > 0.5) {
        return 1.0 - inside;
    }
    return inside;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    let original = tex(original_picture, in.tex);
    let c = sample_input(in.tex);
    var rgb = clamp((params.matrix * vec4f(c.rgb, 1.0)).rgb, vec3f(0.0), vec3f(1.0));
    if (params.modes.y != 0) {
        let o = overlay_color(vec2f(in.tex.x, 1.0 - in.tex.y));
        rgb = mix(rgb, clamp(blend_color(params.modes.z, rgb, o.rgb), vec3f(0.0), vec3f(1.0)), o.a);
    }
    let amount = params.misc.y * coverage(vec2f(in.tex.x, 1.0 - in.tex.y));
    return stored(vec4f(mix(original.rgb, rgb, amount), mix(original.a, c.a, amount)));
}
