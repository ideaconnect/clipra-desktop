// Cutout (#50, #51), the mobile CUTOUT program: the clip's picture (upright) keeps what the
// person mask (256 x 256 confidences, top row first) says is a person, as `CutoutMath::alpha`
// works it out line by line; or, keyed, what is far enough from the key's chroma, as
// `CutoutMath::key_alpha` and `despill` do. Behind: 0 lets the layers under the clip show, 1
// puts the blurred background in `blurred_picture` there, 2 the colour. Its picture and what it
// writes are premultiplied.
//
// The blur behind (#238) is a blur of the background alone, so the person's own colours don't
// spread round their outline: 3 draws the picture weighted by how much of each pixel is not the
// person (the premultiplied picture times w = 1 - alpha), the compositor blurs that, and 1
// divides the blurred colour by the blurred weight.

struct Params {
    // Stabilization (#54): where the mask, made on the frame as shot, reads from.
    mask_matrix: mat4x4f,
    // rgb: the colour behind.
    color: vec4f,
    // xy: the key's chroma, z: similarity, w: smoothness.
    key: vec4f,
    // x: spill, y: edge refine, z: hair detail.
    misc: vec4f,
    // x: behind, y: 1 when keyed.
    flags: vec4i,
};

@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var picture: texture_2d<f32>;
@group(0) @binding(4) var person_mask: texture_2d<f32>;
@group(0) @binding(5) var blurred_picture: texture_2d<f32>;

const LUMA: vec3f = vec3f(0.2126, 0.7152, 0.0722);

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    let pic = straight(picture, in.tex);
    var rgb = pic.rgb;
    var a: f32;
    if (params.flags.y == 1) {
        let y = dot(rgb, LUMA);
        let c = vec2f((rgb.b - y) * 0.5389, (rgb.r - y) * 0.6350);
        let d = distance(c, params.key.xy);
        let near = params.key.z * 0.4;
        let smoothness = params.key.w;
        a = smoothstep(near, near + 0.01 + smoothness * 0.25, d);
        let tint = 1.0 - smoothstep(near, near + smoothness * 0.25 + 0.12, d);
        rgb = mix(rgb, vec3f(y), params.misc.x * tint);
    } else {
        // The mask's first row is the top of the picture; it is sampled in its own
        // coordinates (first row at 0), as on mobile.
        let shot = (params.mask_matrix * vec4f(in.tex, 0.0, 1.0)).xy;
        let m = textureSampleLevel(person_mask, linear_sampler, vec2f(shot.x, 1.0 - shot.y), 0.0).r;
        let refine = params.misc.y;
        let centre = 0.5 + 0.15 * refine;
        let width = 0.3 - 0.22 * refine;
        let firm = smoothstep(centre - width, centre + width, m);
        let soft = smoothstep(0.08, 0.6, m);
        a = max(firm, soft * params.misc.z);
    }
    let behind = params.flags.x;
    if (behind == 3) {
        let w = 1.0 - a;
        return stored(premul(pic) * w);
    } else if (behind == 0) {
        return stored(premul(vec4f(rgb, pic.a * a)));
    } else if (behind == 1) {
        // Where hardly any background is near (a hole in the mask well inside the person), the
        // blurred weight is a few 8-bit levels and dividing by it would show their rounding;
        // the picture itself stands in there.
        let blurred = tex(blurred_picture, in.tex);
        var back = min(blurred.rgb / max(blurred.a, 0.02), vec3f(1.0));
        back = mix(rgb, back, smoothstep(0.02, 0.08, blurred.a));
        return stored(premul(vec4f(mix(back, rgb, a), pic.a)));
    }
    return stored(premul(vec4f(mix(params.color.rgb, rgb, a), pic.a)));
}
