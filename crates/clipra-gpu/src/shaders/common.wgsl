// What every pass shares: the vertex stage (the mobile VERTEX program), the sampler and the
// texture helpers. Ported from the mobile `Shaders.kt` (GLSL ES 1.0).
//
// The maths of every pass keeps the mobile GL conventions, so the formulas read line by line as
// on mobile: texture coordinates have their origin at the bottom-left, y up. Every texture here
// holds its top row first (wgpu's convention, and an upright picture), so `tex` turns a GL
// coordinate into a wgpu one before sampling.

// A quad at `corners[i].xy` (NDC, a triangle strip: bottom-left, bottom-right, top-left,
// top-right) sampling through `matrix` applied to the unit coordinates `corners[i].zw`.
struct Quad {
    corners: array<vec4f, 4>,
    matrix: mat4x4f,
};

@group(0) @binding(0) var<uniform> quad: Quad;
@group(0) @binding(1) var linear_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4f,
    // vTex on mobile: GL texture coordinates.
    @location(0) tex: vec2f,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let corner = quad.corners[index];
    var out: VertexOut;
    out.position = vec4f(corner.xy, 0.0, 1.0);
    out.tex = (quad.matrix * vec4f(corner.zw, 0.0, 1.0)).xy;
    return out;
}

// `texture2D(t, uv)` with GL coordinates. Always level 0 (the textures have one level), so it
// may run in non-uniform control flow as GLSL allows.
fn tex(t: texture_2d<f32>, uv: vec2f) -> vec4f {
    return textureSampleLevel(t, linear_sampler, vec2f(uv.x, 1.0 - uv.y), 0.0);
}

// Every texture of the compositor's own has premultiplied colours, from the clip pass that
// first reads a picture to the canvas, so a read that mixes neighbours (a blur's taps, the
// texture filter) gives empty pixels no weight. A shader that calculates with colours divides
// right after it reads (`straight`) and multiplies right before it writes (`premul`).
fn premul(c: vec4f) -> vec4f {
    return vec4f(c.rgb * c.a, c.a);
}

fn unpremul(p: vec4f) -> vec4f {
    if (p.a > 0.0) {
        return vec4f(p.rgb / p.a, p.a);
    }
    return vec4f(0.0);
}

// `tex` of a premultiplied texture, with straight colours.
fn straight(t: texture_2d<f32>, uv: vec2f) -> vec4f {
    return unpremul(tex(t, uv));
}

// The mobile targets are 8-bit (UNORM), which keep 0 to 1; these are 16-bit float, so every
// pass clamps its output to keep the same values.
fn stored(c: vec4f) -> vec4f {
    return clamp(c, vec4f(0.0), vec4f(1.0));
}

// GLSL's `mod`: the remainder of flooring division (WGSL's `%` truncates).
fn gl_mod(x: f32, y: f32) -> f32 {
    return x - y * floor(x / y);
}

fn gl_mod3(x: vec3f, y: f32) -> vec3f {
    return x - y * floor(x / y);
}

fn gl_mod2(x: vec2f, y: f32) -> vec2f {
    return x - y * floor(x / y);
}

// The hash of FILTER and TRANSITION. `sin` of large numbers rounds differently on every GPU, so
// the noise it makes differs between GPUs, as on mobile (the goldens compare it by likeness).
fn hash(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(12.9898, 78.233))) * 43758.5453);
}
