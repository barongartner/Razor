// Built-in fallbacks (solid color generator, cross dissolve) and the readback conversion.

struct BU {
    // solid: premultiplied color. dissolve: progress, has from, has to, unused.
    v0: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: BU;
@group(1) @binding(0) var a0: texture_2d<f32>;
@group(1) @binding(1) var a1: texture_2d<f32>;

struct VOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var o: VOut;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return o;
}

@fragment
fn fs_solid(i: VOut) -> @location(0) vec4<f32> {
    return u.v0;
}

@fragment
fn fs_dissolve(i: VOut) -> @location(0) vec4<f32> {
    let ip = vec2<i32>(floor(i.pos.xy));
    var a = vec4<f32>(0.0);
    var b = vec4<f32>(0.0);
    if (u.v0.y > 0.5) {
        a = textureLoad(a0, ip, 0);
    }
    if (u.v0.z > 0.5) {
        b = textureLoad(a1, ip, 0);
    }
    return mix(a, b, u.v0.x);
}

// Frame to NV12 for the encoder. u.v0 = kr, kb, full range (1) or limited (0), unused.
// Premultiplied color over black (export frames are opaque anyway).
fn to_ycc(c: vec3<f32>) -> vec3<f32> {
    let kr = u.v0.x;
    let kb = u.v0.y;
    let rgb = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let y = kr * rgb.r + (1.0 - kr - kb) * rgb.g + kb * rgb.b;
    let cb = (rgb.b - y) / (2.0 * (1.0 - kb));
    let cr = (rgb.r - y) / (2.0 * (1.0 - kr));
    if (u.v0.z > 0.5) {
        return vec3<f32>(y, cb + 128.0 / 255.0, cr + 128.0 / 255.0);
    }
    return vec3<f32>((16.0 + 219.0 * y) / 255.0, (128.0 + 224.0 * cb) / 255.0, (128.0 + 224.0 * cr) / 255.0);
}

@fragment
fn fs_luma(i: VOut) -> @location(0) vec4<f32> {
    let c = textureLoad(a0, vec2<i32>(floor(i.pos.xy)), 0);
    return vec4<f32>(to_ycc(c.rgb).x, 0.0, 0.0, 1.0);
}

// One chroma sample per 2x2 block (box average).
@fragment
fn fs_chroma(i: VOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(floor(i.pos.xy)) * 2;
    let d = vec2<i32>(textureDimensions(a0)) - vec2<i32>(1, 1);
    let c = textureLoad(a0, min(p, d), 0).rgb + textureLoad(a0, min(p + vec2<i32>(1, 0), d), 0).rgb
        + textureLoad(a0, min(p + vec2<i32>(0, 1), d), 0).rgb + textureLoad(a0, min(p + vec2<i32>(1, 1), d), 0).rgb;
    let y = to_ycc(0.25 * c);
    return vec4<f32>(y.y, y.z, 0.0, 1.0);
}

// Premultiplied float frame to straight-alpha 8-bit (PNG, thumbnails, the AI look tool).
@fragment
fn fs_readback(i: VOut) -> @location(0) vec4<f32> {
    let c = textureLoad(a0, vec2<i32>(floor(i.pos.xy)), 0);
    let a = clamp(c.a, 0.0, 1.0);
    var rgb = vec3<f32>(0.0);
    if (a > 0.0) {
        rgb = c.rgb / a;
    }
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), a);
}
