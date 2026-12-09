// Uploaded planes (integer textures) to an upright, premultiplied FRAME_FORMAT frame.
// Handles NV12/P010, planar 4:2:0/4:2:2/4:4:4 at 8 and 10 bits, RGBA/BGRA, gray, BT.601/709/2020,
// limited/full range, rotation, and HLG/PQ tone mapping to SDR Rec.709.

struct ConvU {
    // out_w, out_h, src_w, src_h
    size: vec4<f32>,
    // chroma_div_x, chroma_div_y, kr, kb
    chroma: vec4<f32>,
    // rotation (quarter turns), layout (0 planar, 1 semi-planar, 2 rgba, 3 gray), bits, shift
    mode: vec4<u32>,
    // full_range, transfer (0 sdr, 1 hlg, 2 pq), swap_rb, unused
    mode2: vec4<u32>,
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

fn hlg_inv_oetf(e: f32) -> f32 {
    let a = 0.17883277;
    let b = 0.28466892;
    let c = 0.55991073;
    if (e <= 0.5) {
        return e * e / 3.0;
    }
    return (exp((e - c) / a) + b) / 12.0;
}

fn pq_eotf(e: f32) -> f32 {
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let p = pow(max(e, 0.0), 1.0 / m2);
    return pow(max(p - c1, 0.0) / (c2 - c3 * p), 1.0 / m1) * 10000.0;
}

fn shoulder(x: f32) -> f32 {
    let k = 0.6;
    if (x <= k) {
        return x;
    }
    return k + (1.0 - k) * (1.0 - exp(-(x - k) / (1.0 - k)));
}

// HDR (BT.2020 non-linear) to SDR Rec.709 display-referred, gamma 2.4.
fn tone_map(rgb2020: vec3<f32>, transfer: u32) -> vec3<f32> {
    var nits: vec3<f32>;
    if (transfer == 1u) {
        let e = vec3<f32>(hlg_inv_oetf(rgb2020.r), hlg_inv_oetf(rgb2020.g), hlg_inv_oetf(rgb2020.b));
        let ys = max(dot(e, vec3<f32>(0.2627, 0.6780, 0.0593)), 1e-6);
        // HLG OOTF for a 1000-nit display (gamma 1.2).
        nits = 1000.0 * pow(ys, 0.2) * e;
    } else {
        nits = vec3<f32>(pq_eotf(rgb2020.r), pq_eotf(rgb2020.g), pq_eotf(rgb2020.b));
    }
    let m = mat3x3<f32>(
        vec3<f32>(1.6605, -0.1246, -0.0182),
        vec3<f32>(-0.5876, 1.1329, -0.1006),
        vec3<f32>(-0.0728, -0.0083, 1.1187),
    );
    // HDR reference white (203 nits) lands on SDR white.
    var lin = max(m * nits / 203.0, vec3<f32>(0.0));
    let l = max(dot(lin, vec3<f32>(0.2126, 0.7152, 0.0722)), 1e-6);
    lin = lin * (shoulder(l) / l);
    lin = min(lin, vec3<f32>(1.0));
    return pow(lin, vec3<f32>(1.0 / 2.4));
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let d = i.pos.xy;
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
    let layout = u.mode.y;
    if (layout == 2u) {
        let t = vec4<f32>(textureLoad(p0, ip, 0)) / 255.0;
        var c = t;
        if (u.mode2.z == 1u) {
            c = vec4<f32>(t.b, t.g, t.r, t.a);
        }
        return vec4<f32>(c.rgb * c.a, c.a);
    }
    let bits = u.mode.z;
    let maxv = f32((1u << bits) - 1u);
    let k = f32(1u << (bits - 8u));
    var y = f32(textureLoad(p0, ip, 0).r >> u.mode.w);
    if (layout == 3u) {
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
    var rgb = vec3<f32>(r, g, bl);
    if (u.mode2.y != 0u) {
        rgb = tone_map(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), u.mode2.y);
    }
    return vec4<f32>(rgb, 1.0);
}
