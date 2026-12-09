// Shared prelude for every razor-fx-extra shader module (started as a copy of razor-fx's).
//
// One bind group layout for every pass:
//   binding 0: uniforms (16 vec4s). p[0] = target size and texel, p[1] = texture A size and texel,
//              p[2] = texture B size and texel, p[3..] = the pass's own parameters (read with P(i)).
//   binding 1: texture A (the input, or the "from" side of a transition)
//   binding 2: texture B (a second input, or the "to" side)
//   binding 3: sampler (linear clamp or linear mirror, chosen per draw)
//   binding 4: texture C (a third input: a second blur level, a blurred matte)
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
@group(0) @binding(4) var tc: texture_2d<f32>;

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

fn sc(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(tc, sm, uv, 0.0);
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

// ---- razor-fx-extra additions ----

// Interleaved gradient noise (Jimenez): cheap per-pixel jitter for blur taps, turns banding
// into fine noise that vanishes in motion.
fn ign(pos: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pos, vec2<f32>(0.06711056, 0.00583715))));
}

fn lum(c: vec3<f32>) -> f32 {
    return dot(c, LUMA);
}

// Screen blend of straight light `l` onto premultiplied `c`.
fn screen_pm(c: vec4<f32>, l: vec3<f32>) -> vec4<f32> {
    let lc = clamp(l, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(c.rgb + lc * (c.a - c.rgb), c.a);
}

// OKLab (Ottosson), for perceptual color blends.
fn oklab(c: vec3<f32>) -> vec3<f32> {
    let l = 0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b;
    let m = 0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b;
    let s = 0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b;
    let l3 = pow(max(vec3<f32>(l, m, s), vec3<f32>(0.0)), vec3<f32>(1.0 / 3.0));
    return vec3<f32>(
        0.2104542553 * l3.x + 0.7936177850 * l3.y - 0.0040720468 * l3.z,
        1.9779984951 * l3.x - 2.4285922050 * l3.y + 0.4505937099 * l3.z,
        0.0259040371 * l3.x + 0.7827717662 * l3.y - 0.8086757660 * l3.z,
    );
}

fn oklab_inv(c: vec3<f32>) -> vec3<f32> {
    let l = c.x + 0.3963377774 * c.y + 0.2158037573 * c.z;
    let m = c.x - 0.1055613458 * c.y - 0.0638541728 * c.z;
    let s = c.x - 0.0894841775 * c.y - 1.2914855480 * c.z;
    let l3 = l * l * l;
    let m3 = m * m * m;
    let s3 = s * s * s;
    return vec3<f32>(
        4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3,
        -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3,
        -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3,
    );
}

// Procedural film light leak in linear light (can exceed 1 in the hot cores). `p` is in
// frame-height units (x in 0..aspect), `t` in seconds of drift, `k` scales the shapes.
// Three tall soft blooms enter from the left and right edges, slide slowly along them and
// breathe; noise streaks them like light fogging film. Hot cores take color B, then white.
fn light_leak(p: vec2<f32>, aspect: f32, t: f32, seed: u32, k: f32, ca: vec3<f32>, cb: vec3<f32>) -> vec3<f32> {
    let w = vec2<f32>(fbm(p * 1.4 / k + vec2<f32>(t * 0.05, 1.7), seed, 3), fbm(p * 1.4 / k + vec2<f32>(4.1, -t * 0.04), seed + 5u, 3)) - 0.5;
    let q = p + w * 0.35 * k;
    let streak = 0.7 + 0.6 * fbm(vec2<f32>(q.x * 1.2, q.y * 5.0) / k + vec2<f32>(0.0, t * 0.08), seed + 9u, 3);
    var acc = vec3<f32>(0.0);
    var hot = 0.0;
    for (var i = 0u; i < 3u; i++) {
        let fi = f32(i);
        let h1 = hash3(i, seed, 101u);
        let h2 = hash3(i, seed, 102u);
        let h3 = hash3(i, seed, 103u);
        let h4 = hash3(i, seed, 104u);
        let right = (i == 1u) != (h1 > 0.75);
        let ay = 0.15 + 0.7 * fract(h2 + t * (0.02 + 0.015 * fi)) + 0.08 * sin(t * 0.35 + fi * 2.1);
        let ax = select(-0.08, aspect + 0.08, right);
        var d = q - vec2<f32>(ax, ay);
        d.y *= 0.5;
        let rad = (0.14 + 0.14 * aspect) * k * (0.75 + 0.5 * h3);
        let r2 = dot(d, d) / (rad * rad);
        let amp = (0.675 + 0.325 * sin(t * (0.4 + 0.5 * h4) + h1 * TAU)) * select(1.0, 0.6, i == 2u);
        let fall = exp(-r2 * 1.4) * amp;
        acc += mix(ca, cb, exp(-r2 * 5.0)) * fall;
        hot += exp(-r2 * 9.0) * amp;
    }
    return max(acc * streak * 2.2 + vec3<f32>(1.0, 0.95, 0.85) * hot * hot * 0.9, vec3<f32>(0.0));
}

// Signed distances in pixels for the shape wipe. `r` is the shape's size.
fn sd_circle(p: vec2<f32>, r: f32) -> f32 {
    return length(p) - r;
}

fn sd_diamond(p: vec2<f32>, r: f32) -> f32 {
    return (abs(p.x) + abs(p.y) - r) * 0.70710678;
}

// Five-pointed star (Inigo Quilez), outer radius r, inner/outer ratio rf.
fn sd_star5(p0: vec2<f32>, r: f32, rf: f32) -> f32 {
    let k1 = vec2<f32>(0.809016994375, -0.587785252292);
    let k2 = vec2<f32>(-k1.x, k1.y);
    var p = vec2<f32>(abs(p0.x), -p0.y);
    p = p - 2.0 * max(dot(k1, p), 0.0) * k1;
    p = p - 2.0 * max(dot(k2, p), 0.0) * k2;
    p.x = abs(p.x);
    p.y = p.y - r;
    let ba = rf * vec2<f32>(-k1.y, k1.x) - vec2<f32>(0.0, 1.0);
    let h = clamp(dot(p, ba) / dot(ba, ba), 0.0, r);
    return length(p - ba * h) * sign(p.y * ba.x - p.x * ba.y);
}

// Heart (Inigo Quilez), unit size, y up, spans about y in [0, 1].
fn sd_heart_unit(p0: vec2<f32>) -> f32 {
    let p = vec2<f32>(abs(p0.x), p0.y);
    if (p.y + p.x > 1.0) {
        return sqrt(dot(p - vec2<f32>(0.25, 0.75), p - vec2<f32>(0.25, 0.75))) - 0.35355339;
    }
    let a = p - vec2<f32>(0.0, 1.0);
    let b = p - 0.5 * max(p.x + p.y, 0.0);
    return sqrt(min(dot(a, a), dot(b, b))) * sign(p.x - p.y);
}
