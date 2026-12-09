// razor-colorspace: source color space to Razor's working space (Rec.709, gamma 2.4, SDR).
// Concatenate this ahead of a shader, bind a RazorColor uniform, and call
// razor_to_display(rgb, params) on non-linear R'G'B' straight after the Y'CbCr to RGB step,
// before anything else touches the pixel (straight alpha: convert before premultiplying).
// The Rust side (`ConversionParams`) documents every field and fills them;
// razor_colorspace::to_display is the same math on the CPU.
//
// Layout (std140 and std430 identical, 288 bytes, every member 16-byte aligned):
//   0 m_r      vec4<f32>  row 0 of the linear source-to-target gamut matrix (w unused)
//  16 m_g      vec4<f32>  row 1
//  32 m_b      vec4<f32>  row 2
//  48 mode     vec4<u32>  x decode (0 identity, 1 power, 2 sRGB, 3 linear, 4 HLG, 5 PQ)
//                         y curve (0 none, 1 clip, 2 BT.2390 per channel, 3 Hable, 4 ACES,
//                                  5 BT.2390 on max RGB)
//                         z encode (1 power, 2 sRGB, 3 linear)
//                         w flags (1 gamut matrix, 2 gamut compression, 4 clamp 0..1 at the end)
//  64 levels   vec4<f32>  x decode power, y encode power, z scale after decode, w HLG peak nits
//  80 src_luma vec4<f32>  xyz source luminance weights, w HLG system gamma
//  96 dst_luma vec4<f32>  xyz target luminance weights, w unused
// 112 curve    vec4<f32>  BT.2390: x PQ(peak), y maxLum, z KS, w reference white nits
//                         Hable: x bias, y 1/hable(bias * peak); ACES: x gain, y 1/aces(gain * peak)
// 128 gamut    vec4<f32>  x compression threshold, yzw reserved
// 144 hue_lim  array<vec4<f32>, 8>  gamut limit by hue, 32 bins, 4 per vec4
// 272 extra    vec4<f32>  reserved

struct RazorColor {
    m_r: vec4<f32>,
    m_g: vec4<f32>,
    m_b: vec4<f32>,
    mode: vec4<u32>,
    levels: vec4<f32>,
    src_luma: vec4<f32>,
    dst_luma: vec4<f32>,
    curve: vec4<f32>,
    gamut: vec4<f32>,
    hue_lim: array<vec4<f32>, 8>,
    extra: vec4<f32>,
};

fn razor_spow(x: vec3<f32>, p: f32) -> vec3<f32> {
    return sign(x) * pow(abs(x), vec3<f32>(p));
}

fn razor_srgb_eotf(v: vec3<f32>) -> vec3<f32> {
    let a = abs(v);
    let l = select(pow((a + 0.055) / 1.055, vec3<f32>(2.4)), a / 12.92, a <= vec3<f32>(0.04045));
    return sign(v) * l;
}

fn razor_srgb_inv_eotf(l: vec3<f32>) -> vec3<f32> {
    let a = abs(l);
    let v = select(1.055 * pow(a, vec3<f32>(1.0 / 2.4)) - 0.055, a * 12.92, a <= vec3<f32>(0.0031308));
    return sign(l) * v;
}

fn razor_hlg_inv_oetf(v: vec3<f32>) -> vec3<f32> {
    let a = 0.17883277;
    let b = 0.28466892;
    let c = 0.5599107;
    let x = max(v, vec3<f32>(0.0));
    return select((exp((x - c) / a) + b) / 12.0, x * x / 3.0, x <= vec3<f32>(0.5));
}

// PQ signal to nits.
fn razor_pq_eotf(e: vec3<f32>) -> vec3<f32> {
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let p = pow(clamp(e, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / m2));
    return pow(max(p - c1, vec3<f32>(0.0)) / (c2 - c3 * p), vec3<f32>(1.0 / m1)) * 10000.0;
}

// Nits to PQ signal.
fn razor_pq_inv_eotf(nits: vec3<f32>) -> vec3<f32> {
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let y = pow(clamp(nits / 10000.0, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(m1));
    return pow((c1 + c2 * y) / (1.0 + c3 * y), vec3<f32>(m2));
}

fn razor_max3(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b));
}

// BT.2390 Hermite roll-off on a PQ signal normalized to the source peak.
fn razor_eetf(e_in: f32, p: RazorColor) -> f32 {
    let e = clamp(e_in, 0.0, 1.0);
    let ks = p.curve.z;
    if (e < ks || ks >= 1.0) {
        return e;
    }
    let t = (e - ks) / (1.0 - ks);
    let t2 = t * t;
    let t3 = t2 * t;
    return (2.0 * t3 - 3.0 * t2 + 1.0) * ks + (t3 - 2.0 * t2 + t) * (1.0 - ks) + (-2.0 * t3 + 3.0 * t2) * p.curve.y;
}

// BT.2390 on relative light (1.0 = reference white), per channel.
fn razor_bt2390(c: vec3<f32>, p: RazorColor) -> vec3<f32> {
    let e = min(razor_pq_inv_eotf(max(c, vec3<f32>(0.0)) * p.curve.w) / p.curve.x, vec3<f32>(1.0));
    let o = vec3<f32>(razor_eetf(e.x, p), razor_eetf(e.y, p), razor_eetf(e.z, p));
    return razor_pq_eotf(o * p.curve.x) / p.curve.w;
}

fn razor_rolloff(d: f32, thr: f32, lim: f32) -> f32 {
    if (d <= thr || lim <= 1.0) {
        return d;
    }
    let scale = (lim - thr) / pow(pow((1.0 - thr) / (lim - thr), -1.2) - 1.0, 1.0 / 1.2);
    let nd = (d - thr) / scale;
    return thr + scale * nd / pow(1.0 + pow(nd, 1.2), 1.0 / 1.2);
}

fn razor_hue_lim4(p: RazorColor, j: u32) -> vec4<f32> {
    switch (j) {
        case 0u: { return p.hue_lim[0]; }
        case 1u: { return p.hue_lim[1]; }
        case 2u: { return p.hue_lim[2]; }
        case 3u: { return p.hue_lim[3]; }
        case 4u: { return p.hue_lim[4]; }
        case 5u: { return p.hue_lim[5]; }
        case 6u: { return p.hue_lim[6]; }
        default: { return p.hue_lim[7]; }
    }
}

fn razor_hue_lim(p: RazorColor, i: u32) -> f32 {
    let v = razor_hue_lim4(p, i / 4u);
    return v[i % 4u];
}

// Luminance-preserving gamut compression into the target (see razor_colorspace::gamut).
fn razor_gamut_compress(c: vec3<f32>, p: RazorColor) -> vec3<f32> {
    let luma = p.dst_luma.xyz;
    let y = dot(luma, c);
    if (y <= 0.0) {
        return c;
    }
    let d = (vec3<f32>(y) - c) / y;
    let sat = razor_max3(d);
    let thr = p.gamut.x;
    if (sat <= thr) {
        return c;
    }
    // Hue position in the 32-bin limit table, linear between bin centers.
    let a = atan2(0.8660254 * (d.y - d.z), d.x - 0.5 * d.y - 0.5 * d.z);
    let t = (a / 6.2831853 + 0.5) * 32.0 - 0.5;
    let tf = floor(t);
    let i0 = u32(i32(tf) + 32) % 32u;
    let i1 = (i0 + 1u) % 32u;
    let l0 = razor_hue_lim(p, i0);
    let lim = l0 + (razor_hue_lim(p, i1) - l0) * (t - tf);
    if (lim <= 1.0) {
        return c;
    }
    let k = razor_rolloff(sat, thr, lim) / sat;
    return vec3<f32>(y) + (c - vec3<f32>(y)) * k;
}

fn razor_hable(x: vec3<f32>) -> vec3<f32> {
    let a = 0.15;
    let b = 0.50;
    let c = 0.10;
    let d = 0.20;
    let e = 0.02;
    let f = 0.30;
    return ((x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * f)) - e / f;
}

fn razor_aces(v: vec3<f32>) -> vec3<f32> {
    let a = v * (v + 0.0245786) - 0.000090537;
    let b = v * (0.983729 * v + 0.432951) + 0.238081;
    return a / b;
}

fn razor_curve(lin: vec3<f32>, p: RazorColor) -> vec3<f32> {
    let ks = p.curve.z;
    switch (p.mode.y) {
        case 1u: {
            return min(lin, vec3<f32>(1.0));
        }
        case 2u: {
            if (ks >= 1.0) {
                return lin;
            }
            return razor_bt2390(lin, p);
        }
        case 3u: {
            return razor_hable(max(lin, vec3<f32>(0.0)) * p.curve.x) * p.curve.y;
        }
        case 4u: {
            let i = max(lin, vec3<f32>(0.0)) * p.curve.x;
            let ap1 = vec3<f32>(
                dot(vec3<f32>(0.59719, 0.35458, 0.04823), i),
                dot(vec3<f32>(0.07600, 0.90834, 0.01566), i),
                dot(vec3<f32>(0.02840, 0.13383, 0.83777), i),
            );
            let t = razor_aces(ap1) * p.curve.y;
            return vec3<f32>(
                dot(vec3<f32>(1.60475, -0.53108, -0.07367), t),
                dot(vec3<f32>(-0.10208, 1.10813, -0.00605), t),
                dot(vec3<f32>(-0.00327, -0.07276, 1.07602), t),
            );
        }
        case 5u: {
            let n = razor_max3(lin);
            if (ks >= 1.0 || n <= 0.0) {
                return lin;
            }
            return lin * (razor_bt2390(vec3<f32>(n), p).x / n);
        }
        default: {
            return lin;
        }
    }
}

// Anything above white slides toward its own luminance (keeps hue and brightness).
fn razor_fit_to_white(c: vec3<f32>, luma: vec3<f32>) -> vec3<f32> {
    let mx = razor_max3(c);
    if (mx <= 1.0) {
        return c;
    }
    let y = clamp(dot(luma, c), 0.0, 1.0);
    return vec3<f32>(y) + (c - vec3<f32>(y)) * ((1.0 - y) / (mx - y));
}

fn razor_to_display(rgb: vec3<f32>, p: RazorColor) -> vec3<f32> {
    let dec = p.mode.x;
    if (dec == 0u) {
        return rgb;
    }
    var lin: vec3<f32>;
    switch (dec) {
        case 1u: { lin = razor_spow(rgb, p.levels.x); }
        case 2u: { lin = razor_srgb_eotf(rgb); }
        case 4u: {
            let e = razor_hlg_inv_oetf(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)));
            let ys = max(dot(e, p.src_luma.xyz), 0.0);
            var k = 0.0;
            if (ys > 0.0) {
                k = p.levels.w * pow(ys, p.src_luma.w - 1.0);
            }
            lin = e * k;
        }
        case 5u: { lin = razor_pq_eotf(rgb); }
        default: { lin = rgb; }
    }
    lin = lin * p.levels.z;
    let flags = p.mode.w;
    if ((flags & 1u) != 0u) {
        lin = vec3<f32>(dot(p.m_r.xyz, lin), dot(p.m_g.xyz, lin), dot(p.m_b.xyz, lin));
    }
    if ((flags & 2u) != 0u) {
        lin = razor_gamut_compress(lin, p);
    }
    if (p.mode.y != 0u) {
        lin = razor_curve(lin, p);
        lin = razor_fit_to_white(lin, p.dst_luma.xyz);
    }
    if ((flags & 4u) != 0u) {
        lin = clamp(lin, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    switch (p.mode.z) {
        case 2u: { return razor_srgb_inv_eotf(lin); }
        case 3u: { return lin; }
        default: { return razor_spow(lin, 1.0 / p.levels.y); }
    }
}
