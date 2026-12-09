// Default HDR to SDR tone map, used by the uploader until razor-colorspace's snippet replaces
// it (`Uploader::with_tone_map`). A replacement must define exactly:
//
//   fn hdr_to_sdr(rgb: vec3<f32>, transfer: u32) -> vec3<f32>
//
// `rgb` is non-linear BT.2020 R'G'B' (0..1, after the YUV matrix and range expansion).
// `transfer` is 1 for HLG, 2 for PQ. Return display-referred Rec.709, gamma-encoded 0..1
// (the razor-gpu frame convention). Helper names must not clash with convert.wgsl (`fs`, `vs`,
// `chroma_at`, `ConvU`, `u`, `p0`, `p1`, `p2`, `VOut`).

fn tm_hlg_inv_oetf(e: f32) -> f32 {
    let a = 0.17883277;
    let b = 0.28466892;
    let c = 0.55991073;
    if (e <= 0.5) {
        return e * e / 3.0;
    }
    return (exp((e - c) / a) + b) / 12.0;
}

fn tm_pq_eotf(e: f32) -> f32 {
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let p = pow(max(e, 0.0), 1.0 / m2);
    return pow(max(p - c1, 0.0) / (c2 - c3 * p), 1.0 / m1) * 10000.0;
}

fn tm_shoulder(x: f32) -> f32 {
    let k = 0.6;
    if (x <= k) {
        return x;
    }
    return k + (1.0 - k) * (1.0 - exp(-(x - k) / (1.0 - k)));
}

fn hdr_to_sdr(rgb: vec3<f32>, transfer: u32) -> vec3<f32> {
    let c = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    var nits: vec3<f32>;
    if (transfer == 1u) {
        let e = vec3<f32>(tm_hlg_inv_oetf(c.r), tm_hlg_inv_oetf(c.g), tm_hlg_inv_oetf(c.b));
        let ys = max(dot(e, vec3<f32>(0.2627, 0.6780, 0.0593)), 1e-6);
        // HLG OOTF for a 1000-nit display (gamma 1.2).
        nits = 1000.0 * pow(ys, 0.2) * e;
    } else {
        nits = vec3<f32>(tm_pq_eotf(c.r), tm_pq_eotf(c.g), tm_pq_eotf(c.b));
    }
    // BT.2020 to BT.709 primaries (columns).
    let m = mat3x3<f32>(
        vec3<f32>(1.6605, -0.1246, -0.0182),
        vec3<f32>(-0.5876, 1.1329, -0.1006),
        vec3<f32>(-0.0728, -0.0083, 1.1187),
    );
    // HDR reference white (203 nits) lands on SDR white; highlights roll off smoothly.
    var lin = max(m * nits / 203.0, vec3<f32>(0.0));
    let l = max(dot(lin, vec3<f32>(0.2126, 0.7152, 0.0722)), 1e-6);
    lin = lin * (tm_shoulder(l) / l);
    lin = min(lin, vec3<f32>(1.0));
    return pow(lin, vec3<f32>(1.0 / 2.4));
}
