// A picture (photo, text, a decoded and converted video frame) or a texture of the
// compositor's own with an opacity, premultiplied out: the mobile CLIP_2D and CLIP_EXTERNAL
// programs (decoded frames reach the compositor as plain textures).

struct Params {
    // x: the opacity, y: 1 when the picture has straight alpha.
    opacity: vec4f,
};

@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var picture: texture_2d<f32>;

// `tex` of a picture with straight alpha, premultiplied: its four texels are multiplied by their
// alpha before they mix, which the sampler can't do.
fn entered(t: texture_2d<f32>, uv: vec2f) -> vec4f {
    let last = vec2i(textureDimensions(t)) - 1;
    let at = vec2f(uv.x, 1.0 - uv.y) * vec2f(last + 1) - 0.5;
    let first = vec2i(floor(at));
    let part = fract(at);
    let a = premul(textureLoad(t, clamp(first, vec2i(0), last), 0));
    let b = premul(textureLoad(t, clamp(first + vec2i(1, 0), vec2i(0), last), 0));
    let c = premul(textureLoad(t, clamp(first + vec2i(0, 1), vec2i(0), last), 0));
    let d = premul(textureLoad(t, clamp(first + vec2i(1, 1), vec2i(0), last), 0));
    return mix(mix(a, b, part.x), mix(c, d, part.x), part.y);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    var c: vec4f;
    if (params.opacity.y > 0.5) {
        c = entered(picture, in.tex);
    } else {
        c = tex(picture, in.tex);
    }
    return stored(c * params.opacity.x);
}
