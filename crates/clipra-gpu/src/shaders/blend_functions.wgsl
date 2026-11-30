// The 16 blend modes as `blend_color(mode, b, s)`, numbered as `BlendMode::ALL` (mobile
// `Shaders.blendIndex`). The formulas are those of the W3C Compositing and Blending spec (b the
// backdrop, s the source); Hue, Color and Luminosity work on luminosity and saturation as it
// defines them. Ported from the mobile BLEND_FUNCTIONS.

fn overlay_channel(b: f32, s: f32) -> f32 {
    if (b <= 0.5) {
        return 2.0 * b * s;
    }
    return 1.0 - 2.0 * (1.0 - b) * (1.0 - s);
}

// Dodge and Burn jump at 0 and 1; the inputs are 8-bit, so within half a level counts.
const HALF_LEVEL: f32 = 0.5 / 255.0;

fn dodge(b: f32, s: f32) -> f32 {
    if (b <= HALF_LEVEL) {
        return 0.0;
    }
    if (s >= 1.0 - HALF_LEVEL) {
        return 1.0;
    }
    return min(1.0, b / (1.0 - s));
}

fn burn(b: f32, s: f32) -> f32 {
    if (b >= 1.0 - HALF_LEVEL) {
        return 1.0;
    }
    if (s <= HALF_LEVEL) {
        return 0.0;
    }
    return 1.0 - min(1.0, (1.0 - b) / s);
}

fn soft_light(b: f32, s: f32) -> f32 {
    if (s <= 0.5) {
        return b - (1.0 - 2.0 * s) * b * (1.0 - b);
    }
    var d: f32;
    if (b <= 0.25) {
        d = ((16.0 * b - 12.0) * b + 4.0) * b;
    } else {
        d = sqrt(b);
    }
    return b + (2.0 * s - 1.0) * (d - b);
}

fn lum(c: vec3f) -> f32 {
    return dot(c, vec3f(0.3, 0.59, 0.11));
}

fn clip_color(color: vec3f) -> vec3f {
    var c = color;
    let l = lum(c);
    let n = min(c.r, min(c.g, c.b));
    let x = max(c.r, max(c.g, c.b));
    if (n < 0.0) {
        c = l + (c - l) * l / (l - n);
    }
    if (x > 1.0) {
        c = l + (c - l) * (1.0 - l) / (x - l);
    }
    return c;
}

fn set_lum(c: vec3f, l: f32) -> vec3f {
    return clip_color(c + (l - lum(c)));
}

fn sat(c: vec3f) -> f32 {
    return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
}

fn set_sat(c: vec3f, s: f32) -> vec3f {
    let n = min(c.r, min(c.g, c.b));
    let range = sat(c);
    if (range <= 0.0) {
        return vec3f(0.0);
    }
    return (c - n) * s / range;
}

fn blend_color(mode: i32, b: vec3f, s: vec3f) -> vec3f {
    if (mode == 1) {
        return b * s;
    }
    if (mode == 2) {
        return b + s - b * s;
    }
    if (mode == 3) {
        return vec3f(overlay_channel(b.r, s.r), overlay_channel(b.g, s.g), overlay_channel(b.b, s.b));
    }
    if (mode == 4) {
        return vec3f(soft_light(b.r, s.r), soft_light(b.g, s.g), soft_light(b.b, s.b));
    }
    if (mode == 5) {
        return vec3f(overlay_channel(s.r, b.r), overlay_channel(s.g, b.g), overlay_channel(s.b, b.b));
    }
    if (mode == 6) {
        return min(b, s);
    }
    if (mode == 7) {
        return max(b, s);
    }
    if (mode == 8) {
        return vec3f(dodge(b.r, s.r), dodge(b.g, s.g), dodge(b.b, s.b));
    }
    if (mode == 9) {
        return vec3f(burn(b.r, s.r), burn(b.g, s.g), burn(b.b, s.b));
    }
    if (mode == 10) {
        return min(b + s, vec3f(1.0));
    }
    if (mode == 11) {
        return abs(b - s);
    }
    if (mode == 12) {
        return b + s - 2.0 * b * s;
    }
    if (mode == 13) {
        return set_lum(set_sat(s, sat(b)), lum(b));
    }
    if (mode == 14) {
        return set_lum(s, lum(b));
    }
    if (mode == 15) {
        return set_lum(b, lum(s));
    }
    return s;
}
