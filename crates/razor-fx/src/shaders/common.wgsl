// Shared prelude for every razor-fx shader module.
//
// One bind group layout for every pass:
//   binding 0: uniforms (16 vec4s). p[0] = target size and texel, p[1] = texture A size and texel,
//              p[2] = texture B size and texel, p[3..] = the pass's own parameters (read with P(i)).
//   binding 1: texture A (the input, or the "from" side of a transition)
//   binding 2: texture B (a second input, or the "to" side)
//   binding 3: sampler (linear clamp or linear mirror, chosen per draw)
//
// Frames are premultiplied, sRGB gamma-encoded Rgba16Float. Shaders that need linear light
// convert with lin_pm / srgb_pm.

struct U {
    p: array<vec4<f32>, 16>,
}

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var ta: texture_2d<f32>;
@group(0) @binding(2) var tb: texture_2d<f32>;
@group(0) @binding(3) var sm: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

const PI: f32 = 3.14159265358979;
const TAU: f32 = 6.28318530717959;
const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

fn P(i: i32) -> vec4<f32> {
    return u.p[i + 3];
}

fn out_size() -> vec2<f32> {
    return u.p[0].xy;
}

fn out_texel() -> vec2<f32> {
    return u.p[0].zw;
}

fn a_size() -> vec2<f32> {
    return u.p[1].xy;
}

fn a_texel() -> vec2<f32> {
    return u.p[1].zw;
}

fn uv_at(pos: vec4<f32>) -> vec2<f32> {
    return pos.xy * u.p[0].zw;
}

fn sa(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(ta, sm, uv, 0.0);
}

fn sb(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(tb, sm, uv, 0.0);
}

fn inside01(uv: vec2<f32>) -> bool {
    return all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
}

// sRGB transfer, extended: negative values stay on the linear segment, values above 1 follow
// the power curve.
fn to_lin(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((max(c, vec3<f32>(0.0)) + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

// Premultiplied gamma to premultiplied linear.
fn lin_pm(c: vec4<f32>) -> vec4<f32> {
    if (c.a <= 0.0001) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(to_lin(c.rgb / c.a) * c.a, c.a);
}

// Premultiplied linear to premultiplied gamma.
fn srgb_pm(c: vec4<f32>) -> vec4<f32> {
    if (c.a <= 0.0001) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(to_srgb(c.rgb / c.a) * c.a, c.a);
}

fn unpremul(c: vec4<f32>) -> vec3<f32> {
    return select(c.rgb / max(c.a, 0.0001), vec3<f32>(0.0), c.a <= 0.0001);
}

fn rot2(v: vec2<f32>, a: f32) -> vec2<f32> {
    let c = cos(a);
    let s = sin(a);
    return vec2<f32>(c * v.x - s * v.y, s * v.x + c * v.y);
}

// PCG hash (Jarzynski and Olano).
fn pcg(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

fn hash3(x: u32, y: u32, z: u32) -> f32 {
    return f32(pcg(x ^ pcg(y ^ pcg(z)))) * (1.0 / 4294967295.0);
}

fn hashp(p: vec2<f32>, z: u32) -> f32 {
    let i = vec2<i32>(floor(p));
    return hash3(bitcast<u32>(i.x), bitcast<u32>(i.y), z);
}

// Smooth value noise, 0..1.
fn vnoise(p: vec2<f32>, z: u32) -> f32 {
    let i = floor(p);
    let f = p - i;
    let s = f * f * (3.0 - 2.0 * f);
    let a = hashp(i, z);
    let b = hashp(i + vec2<f32>(1.0, 0.0), z);
    let c = hashp(i + vec2<f32>(0.0, 1.0), z);
    let d = hashp(i + vec2<f32>(1.0, 1.0), z);
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

// 1..6 octaves of value noise, normalized to 0..1.
fn fbm(p: vec2<f32>, z: u32, octaves: i32) -> f32 {
    var sum = 0.0;
    var amp = 1.0;
    var norm = 0.0;
    var q = p;
    for (var o = 0; o < octaves; o++) {
        sum += vnoise(q, z + u32(o) * 7919u) * amp;
        norm += amp;
        amp *= 0.5;
        q = q * 2.03 + vec2<f32>(17.1, 9.7);
    }
    return sum / norm;
}

// Triangular dither of +-1 LSB at 8 bits, so gradients don't band after export.
fn dither(pos: vec2<f32>) -> f32 {
    let h = hashp(pos, 911u) + hashp(pos + vec2<f32>(0.5, 0.25), 3571u);
    return (h - 1.0) / 255.0;
}
