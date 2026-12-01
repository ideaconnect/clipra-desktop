// Blends a clip layer (`src`, straight alpha) onto the canvas (`dst`) with one of the 16 blend
// modes: the mobile BLEND program. Where the clip is transparent the canvas is unchanged.

struct Params {
    // x: the mode, numbered as `BlendMode::ALL`.
    mode: vec4i,
};

@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var dst: texture_2d<f32>;
@group(0) @binding(4) var src: texture_2d<f32>;

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    let d = tex(dst, in.tex);
    let s = tex(src, in.tex);
    let c = mix(d.rgb, clamp(blend_color(params.mode.x, d.rgb, s.rgb), vec3f(0.0), vec3f(1.0)), s.a);
    return stored(vec4f(c, s.a + d.a * (1.0 - s.a)));
}
