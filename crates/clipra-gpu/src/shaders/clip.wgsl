// A picture (photo, text, a decoded and converted video frame) with an opacity: the mobile
// CLIP_2D and CLIP_EXTERNAL programs (decoded frames reach the compositor as plain textures).

struct Params {
    // x: the opacity.
    opacity: vec4f,
};

@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var picture: texture_2d<f32>;

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    let c = tex(picture, in.tex);
    return stored(vec4f(c.rgb, c.a * params.opacity.x));
}
