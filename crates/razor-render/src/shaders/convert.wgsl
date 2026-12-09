// Uploaded planes (integer textures) to an upright, premultiplied FRAME_FORMAT frame.
// Handles NV12/P010, planar 4:2:0/4:2:2/4:4:4 at 8 and 10 bits, RGBA/BGRA, gray, BT.601/709/2020,
// limited/full range and rotation. razor-colorspace's snippet (RazorColor, razor_to_display) is
// concatenated ahead of this file: every pixel goes through razor_to_display straight after
// Y'CbCr to R'G'B' (and before premultiplying, for RGBA), which brings HLG, PQ, BT.2020 and P3
// sources into Razor's Rec.709 gamma 2.4 working space. `fs_plain` is the same decode without
// the conversion, for clips whose conversion is the identity (plain Rec.709, sRGB stills).

struct ConvU {
    // out_w, out_h, src_w, src_h
    size: vec4<f32>,
    // chroma_div_x, chroma_div_y, kr, kb
    chroma: vec4<f32>,
    // rotation (quarter turns), lay (0 planar, 1 semi-planar, 2 rgba, 3 gray), bits, shift
    mode: vec4<u32>,
    // full_range, unused, swap_rb, unused
    mode2: vec4<u32>,
    // The clip's conversion (razor_colorspace::ConversionParams), at byte offset 64.
    color: RazorColor,
};

@group(0) @binding(0) var<uniform> u: ConvU;
@group(1) @binding(0) var p0: texture_2d<u32>;
@group(1) @binding(1) var p1: texture_2d<u32>;
@group(1) @binding(2) var p2: texture_2d<u32>;

struct VOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var o: VOut;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return o;
}

fn chroma_at(c: vec2<i32>) -> vec2<f32> {
    let dims = vec2<i32>(textureDimensions(p1));
    let q = clamp(c, vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
    if (u.mode.y == 1u) {
        let t = textureLoad(p1, q, 0);
        return vec2<f32>(f32(t.r >> u.mode.w), f32(t.g >> u.mode.w));
    }
    return vec2<f32>(f32(textureLoad(p1, q, 0).r), f32(textureLoad(p2, q, 0).r));
}

// The source pixel at output position `d`: non-linear R'G'B' in the source's own color space
// (straight, not premultiplied) and alpha.
fn decode(d: vec2<f32>) -> vec4<f32> {
    let sw = u.size.z;
    let sh = u.size.w;
    var s: vec2<f32>;
    switch (u.mode.x) {
        case 1u: { s = vec2<f32>(d.y, sh - d.x); }
        case 2u: { s = vec2<f32>(sw - d.x, sh - d.y); }
        case 3u: { s = vec2<f32>(sw - d.y, d.x); }
        default: { s = d; }
    }
    let ip = vec2<i32>(floor(s));
    let lay = u.mode.y;
    if (lay == 2u) {
        let t = vec4<f32>(textureLoad(p0, ip, 0)) / 255.0;
        if (u.mode2.z == 1u) {
            return vec4<f32>(t.b, t.g, t.r, t.a);
        }
        return t;
    }
    let bits = u.mode.z;
    let maxv = f32((1u << bits) - 1u);
    let k = f32(1u << (bits - 8u));
    let y = f32(textureLoad(p0, ip, 0).r >> u.mode.w);
    if (lay == 3u) {
        var g = y / maxv;
        if (u.mode2.x == 0u) {
            g = (y - 16.0 * k) / (219.0 * k);
        }
        return vec4<f32>(vec3<f32>(g), 1.0);
    }
    // Chroma position: co-sited horizontally when subsampled, centered vertically for 4:2:0.
    let dx = u.chroma.x;
    let dy = u.chroma.y;
    let cx = f32(ip.x) / dx;
    var cy = f32(ip.y);
    if (dy > 1.5) {
        cy = (f32(ip.y) - 0.5) / dy;
    }
    let c0 = vec2<i32>(floor(vec2<f32>(cx, cy)));
    let f = vec2<f32>(cx, cy) - floor(vec2<f32>(cx, cy));
    let a = chroma_at(c0);
    let b = chroma_at(c0 + vec2<i32>(1, 0));
    let c = chroma_at(c0 + vec2<i32>(0, 1));
    let e = chroma_at(c0 + vec2<i32>(1, 1));
    let uv = mix(mix(a, b, f.x), mix(c, e, f.x), f.y);
    var yn: f32;
    var cb: f32;
    var cr: f32;
    if (u.mode2.x == 1u) {
        yn = y / maxv;
        cb = (uv.x - 128.0 * k) / maxv;
        cr = (uv.y - 128.0 * k) / maxv;
    } else {
        yn = (y - 16.0 * k) / (219.0 * k);
        cb = (uv.x - 128.0 * k) / (224.0 * k);
        cr = (uv.y - 128.0 * k) / (224.0 * k);
    }
    let kr = u.chroma.z;
    let kb = u.chroma.w;
    let kg = 1.0 - kr - kb;
    let r = yn + 2.0 * (1.0 - kr) * cr;
    let bl = yn + 2.0 * (1.0 - kb) * cb;
    let g = (yn - kr * r - kb * bl) / kg;
    return vec4<f32>(r, g, bl, 1.0);
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let px = decode(i.pos.xy);
    var rgb = px.rgb;
    rgb = razor_to_display(rgb, u.color);
    return vec4<f32>(rgb * px.a, px.a);
}

@fragment
fn fs_plain(i: VOut) -> @location(0) vec4<f32> {
    let px = decode(i.pos.xy);
    return vec4<f32>(px.rgb * px.a, px.a);
}
