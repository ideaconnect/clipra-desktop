// One direction of a Gaussian blur: 25 taps `step` apart (a quarter of the deviation), out to
// three deviations. The mobile BLUR program.

struct Params {
    // xy: the step between taps, in texture coordinates.
    step: vec4f,
};

@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var picture: texture_2d<f32>;

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    var sum = vec4f(0.0);
    var total = 0.0;
    for (var i = -12; i <= 12; i++) {
        let x = f32(i) * 0.25;
        let w = exp(-0.5 * x * x);
        sum += tex(picture, in.tex + params.step.xy * f32(i)) * w;
        total += w;
    }
    return stored(sum / total);
}
