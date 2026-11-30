// A Gaussian blur of a glyph mask, one direction per pass (docs/architecture.md, section 8):
// across from vello's mask (its alpha) into a single channel, then down into the shadow's
// colour, straight alpha, for vello to draw as an image. Taps sit on texel centres out to three
// deviations; outside the texture is clear.

struct Params {
    // x: the deviation in texels, y: taps each side, zw: the direction (1, 0) or (0, 1).
    blur: vec4f,
    // The shadow's colour, straight alpha (the down pass).
    color: vec4f,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var source: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    // One triangle over the whole target.
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn blurred(position: vec2f, channel: u32) -> f32 {
    let size = vec2i(textureDimensions(source));
    let at = vec2i(position);
    let step = vec2i(params.blur.zw);
    let sigma = max(params.blur.x, 1e-3);
    let taps = i32(params.blur.y);
    var sum = 0.0;
    var total = 0.0;
    for (var i = -taps; i <= taps; i++) {
        let x = f32(i) / sigma;
        let w = exp(-0.5 * x * x);
        total += w;
        let q = at + step * i;
        if all(q >= vec2i(0)) && all(q < size) {
            let texel = textureLoad(source, q, 0);
            sum += w * select(texel.r, texel.a, channel == 3u);
        }
    }
    return sum / total;
}

@fragment
fn fs_across(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return vec4f(blurred(position.xy, 3u), 0.0, 0.0, 1.0);
}

@fragment
fn fs_down(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let a = clamp(blurred(position.xy, 0u), 0.0, 1.0) * params.color.a;
    return vec4f(params.color.rgb, a);
}
