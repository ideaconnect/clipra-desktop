// Copies the canvas to the output: the mobile COPY program.

struct Params {
    unused: vec4f,
};

@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var canvas: texture_2d<f32>;

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    return stored(tex(canvas, in.tex));
}
