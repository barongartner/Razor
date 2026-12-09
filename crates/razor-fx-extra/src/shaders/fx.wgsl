
// ---- fx.wgsl: video effects. Each entry documents its P(i) layout; the Rust side in
// effects.rs fills them. Pixel values arrive already multiplied by the preview scale.

fn pm_from(c: vec4<f32>, rgb: vec3<f32>) -> vec4<f32> {
    return vec4<f32>(rgb * c.a, c.a);
}

// RGB split. P0 = (amount px, mode 0 radial / 1 linear, dir x, dir y),
// P1 = (center x px, center y px, 1 / half diagonal px, unused).
// Six taps along the split with spectral weights, so big splits read as a smooth rainbow
// fringe instead of three hard copies.
@fragment
fn fs_rgb_split(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy;
    let t = out_texel();
    var d = P(0).zw * P(0).x;
    if (P(0).y < 0.5) {
        d = (px - P(1).xy) * P(1).z * P(0).x;
    }
    // Tap f runs -1 (red side) to +1 (blue side).
    var wr = array<f32, 6>(1.0, 0.75, 0.3, 0.0, 0.0, 0.0);
    var wg = array<f32, 6>(0.0, 0.25, 1.0, 1.0, 0.25, 0.0);
    var wb = array<f32, 6>(0.0, 0.0, 0.0, 0.3, 0.75, 1.0);
    var r = 0.0;
    var g = 0.0;
    var b = 0.0;
    var a = 0.0;
    for (var i = 0; i < 6; i++) {
        let f = f32(i) / 2.5 - 1.0;
        let c = sa((px - d * f) * t);
        r += c.r * wr[i];
        g += c.g * wg[i];
        b += c.b * wb[i];
        a = max(a, c.a);
    }
    return vec4<f32>(r / 2.05, g / 2.5, b / 2.05, a);
}

// Glitch. P0 = (pattern step, amount 0..1, block px, tear px), P1 = (seed, unused...).
@fragment
fn fs_glitch(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy;
    let ts = out_texel();
    let st = u32(P(0).x);
    let amt = P(0).y;
    let blk = max(P(0).z, 2.0);
    let tear = P(0).w;
    let seed = u32(P(1).x) * 7919u;
    // Two scales of horizontal bands jump sideways.
    let ba = u32(floor(px.y / blk));
    let bb = u32(floor(px.y / (blk * 0.27)));
    let ha = hash3(ba + 10000u, st, seed);
    let hb = hash3(bb + 50000u, st, seed + 7u);
    var shift = 0.0;
    if (ha < 0.3 * amt) {
        shift += (hash3(ba + 10000u, st, seed + 1u) - 0.5) * blk * 2.5 * amt;
    }
    if (hb < 0.18 * amt) {
        shift += (hash3(bb + 50000u, st, seed + 2u) - 0.5) * blk * 0.8 * amt;
    }
    // Wide blocks jump anywhere.
    let cs = vec2<f32>(blk * 2.2, blk * 0.8);
    let cell = vec2<i32>(floor(px / cs));
    let cx = bitcast<u32>(cell.x);
    let cy = bitcast<u32>(cell.y);
    let hc = hash3(cx, cy ^ (st * 2654435761u), seed + 3u);
    let on = hc < 0.1 * amt;
    var q = px + vec2<f32>(shift, 0.0);
    if (on) {
        q += (vec2<f32>(hash3(cx, cy, st + seed + 4u), hash3(cy, cx, st + seed + 5u)) - 0.5) * cs * 1.6;
    }
    // Channel tear: strong in glitched bands and blocks, a hint everywhere else.
    let torn = ha < 0.5 * amt || on;
    let tt = tear * select(0.12, 1.0, torn) * amt;
    let cr = sa((q + vec2<f32>(tt, 0.0)) * ts);
    let cg = sa(q * ts);
    let cb = sa((q - vec2<f32>(tt, 0.0)) * ts);
    var c = vec4<f32>(cr.r, cg.g, cb.b, max(cr.a, max(cg.a, cb.a)));
    if (on && hc < 0.045 * amt) {
        // Some blocks crush to a few levels with swapped channels: the "corrupt macroblock" look.
        let s = unpremul(c);
        let pz = floor(s.gbr * 3.0 + 0.5) / 3.0;
        c = vec4<f32>(pz * c.a, c.a);
    }
    // Thin bright scan lines.
    let lh = hash3(u32(floor(px.y / max(blk * 0.04, 1.0))), st, seed + 9u);
    if (lh < 0.006 * amt) {
        c = vec4<f32>(mix(c.rgb, vec3<f32>(c.a), 0.55), c.a);
    }
    return c;
}

fn yiq(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(c, vec3<f32>(0.299, 0.587, 0.114)), dot(c, vec3<f32>(0.596, -0.274, -0.322)), dot(c, vec3<f32>(0.211, -0.523, 0.312)));
}

fn yiq_inv(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(c.x + 0.956 * c.y + 0.621 * c.z, c.x - 0.272 * c.y - 0.647 * c.z, c.x - 1.106 * c.y + 1.703 * c.z);
}

// VHS. P0 = (frame, amount, tracking, bleed px), P1 = (noise, jitter px, seed, scale),
// P2 = (seconds, unused...).
@fragment
fn fs_vhs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy;
    let ts = out_texel();
    let fr = u32(P(0).x);
    let amt = P(0).y;
    let seed = u32(P(1).z) * 7919u;
    let sc = P(1).w;
    let t = P(2).x;
    let uv = px * ts;
    let line = u32(floor(px.y / max(1.0, sc * 2.0)));
    let wob = (vnoise(vec2<f32>(px.y / (70.0 * sc), t * 2.5), seed) - 0.5) * 2.0 * P(1).y + (hash3(line, fr, seed) - 0.5) * P(1).y * 0.7;
    // Rolling tracking band, plus head-switching noise along the bottom.
    let yb = fract(t * 0.09 + hash3(seed, 1u, 2u)) * 1.5 - 0.25;
    let bd = (uv.y - yb) / 0.03;
    let band = exp(-bd * bd) * P(0).z;
    let tear = band * (hash3(line, fr, seed + 5u) - 0.3) * 70.0 * sc;
    let hs = smoothstep(0.972, 0.99, uv.y);
    let shift = (wob + tear + hs * (20.0 + 40.0 * hash3(line, fr, seed + 8u)) * sc) * amt;
    let x = px.x - shift;
    let c0 = sa(vec2<f32>(x, px.y) * ts);
    let c1 = sa(vec2<f32>(x - 1.5 * sc, px.y) * ts);
    // Soft luma with the ringing of a VHS deck's sharpening, chroma smeared to the right.
    let c2 = sa(vec2<f32>(x - 6.0 * sc, px.y) * ts);
    var y = mix(yiq(c0.rgb).x, yiq(c1.rgb).x, 0.5);
    y += (y - yiq(c2.rgb).x) * 0.18;
    let bl = P(0).w;
    var iq = vec2<f32>(0.0);
    var ws = 0.0;
    for (var k = 0; k < 5; k++) {
        let f = f32(k) / 4.0;
        let w = 1.0 - f * 0.6;
        iq += yiq(sa(vec2<f32>(x - bl * (0.25 + f), px.y) * ts).rgb).yz * w;
        ws += w;
    }
    iq = iq / ws * 0.9 + vec2<f32>(0.006, -0.004);
    // Tape noise, dropouts and lifted blacks.
    let g = hash3(u32(px.x * 0.5) ^ (line * 4099u), fr, seed + 3u) - 0.5;
    y += g * 0.14 * P(1).x;
    let dl = hash3(line, fr, seed + 13u);
    if (dl < (0.002 + band * 0.08) * P(1).x) {
        let x0 = hash3(line, fr, seed + 14u) * out_size().x;
        let len = (20.0 + 120.0 * hash3(line, fr, seed + 15u)) * sc;
        if (px.x > x0 && px.x < x0 + len) {
            y += 0.55 * (1.0 - (px.x - x0) / len);
        }
    }
    y = 0.055 * c0.a + y * 0.9;
    y *= 1.0 - 0.07 * f32(line & 1u);
    // Slightly warm, slightly crushed highlights.
    let vhs = max(yiq_inv(vec3<f32>(y, iq)) * vec3<f32>(1.02, 1.0, 0.97), vec3<f32>(0.0));
    let orig = sa(uv);
    return vec4<f32>(mix(orig.rgb, vhs, amt), mix(orig.a, c0.a, amt));
}

// Affine resample with motion and zoom blur (camera shake, zoom punch).
// P0 = matrix (m00, m01, m10, m11) mapping output px around P1.xy to input px around P1.zw,
// P2 = (motion dx px, dy px, radial amount, taps), P3 = (radial center x px, y px, unused...).
@fragment
fn fs_xform(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let v = pos.xy - P(1).xy;
    let m = P(0);
    let q = vec2<f32>(m.x * v.x + m.y * v.y, m.z * v.x + m.w * v.y) + P(1).zw;
    let at = a_texel();
    let n = i32(P(2).w);
    if (n <= 1) {
        return sa(q * at);
    }
    let j = ign(pos.xy);
    var acc = vec4<f32>(0.0);
    for (var k = 0; k < n; k++) {
        let f = (f32(k) + j) / f32(n);
        let qk = q + P(2).xy * (f - 0.5) + (P(3).xy - q) * P(2).z * f;
        acc += lin_pm(sa(qk * at));
    }
    return srgb_pm(acc / f32(n));
}

// Light leak field, drawn at a quarter of the frame size (the leaks are soft, so this loses
// nothing and saves the noise math on 15 of every 16 pixels). P0 = (seconds of drift,
// intensity, seed, size), P1 = color A linear, P2 = color B linear, P3 = (aspect, unused...).
@fragment
fn fs_leak_field(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = pos.xy / out_size().y;
    let l = light_leak(p, P(3).x, P(0).x, u32(P(0).z) * 7919u, P(0).w, P(1).rgb, P(2).rgb) * P(0).y;
    return vec4<f32>(l, 1.0);
}

// Light leak composite: B is the small leak field; screened over the picture.
@fragment
fn fs_leak(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let l = sb(uv).rgb;
    return screen_pm(sa(uv), to_srgb(1.0 - exp(-l)));
}

// Lens flare. P0 = (light x px, y px, intensity, streak half length px), P1 = streak tint linear,
// P2 = (frame center x px, y px, ghosts on, glow radius px).
@fragment
fn fs_flare(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    let lp = P(0).xy;
    let d = pos.xy - lp;
    let r = length(d);
    let gr = max(P(2).w, 1.0);
    let warm = vec3<f32>(1.0, 0.93, 0.82);
    var l = warm * (exp(-r / (gr * 0.05)) * 3.0 + exp(-r / (gr * 0.2)) * 1.1 + exp(-r / gr) * 0.4 + exp(-r / (gr * 3.0)) * 0.12);
    // Anamorphic streak: a wide soft band and a thin hot line.
    let sl = max(P(0).w, 1.0);
    let th = gr * 0.05;
    let streak = exp(-abs(d.x) / (sl * 0.3)) * exp(-abs(d.y) / th) * 1.6 + exp(-abs(d.x) / sl) * exp(-abs(d.y) / (th * 0.22)) * 1.4 + exp(-abs(d.x) / (sl * 1.8)) * exp(-abs(d.y) / (th * 3.0)) * 0.12;
    l += P(1).rgb * streak + warm * streak * streak * 0.4;
    if (P(2).z > 0.5) {
        let ctr = P(2).xy;
        var fs = array<f32, 6>(0.45, 0.8, 1.3, 1.55, 2.0, -0.3);
        var rs = array<f32, 6>(0.22, 0.1, 0.45, 0.16, 0.75, 0.08);
        var cols = array<vec3<f32>, 6>(
            vec3<f32>(0.35, 0.55, 1.0),
            vec3<f32>(1.0, 0.55, 0.25),
            vec3<f32>(0.4, 1.0, 0.6),
            vec3<f32>(0.85, 0.4, 1.0),
            vec3<f32>(1.0, 0.75, 0.35),
            vec3<f32>(0.4, 0.85, 1.0),
        );
        for (var i = 0; i < 6; i++) {
            let gp = lp + (ctr - lp) * fs[i];
            let rad = gr * rs[i];
            let dd = length(pos.xy - gp);
            let disc = 1.0 - smoothstep(rad * 0.75, rad, dd);
            let rim = exp(-pow((dd - rad * 0.92) / (rad * 0.06), 2.0));
            l += cols[i] * (disc * 0.07 + rim * 0.05);
        }
        // Faint rainbow halo around the source.
        let hr = gr * 2.6;
        let hd = (r - hr) / (gr * 0.18);
        let hue = clamp(hd * 0.5 + 0.5, 0.0, 1.0);
        let rainbow = clamp(vec3<f32>(1.0 - hue * 2.0, 1.0 - abs(hue * 2.0 - 1.0), hue * 2.0 - 1.0), vec3<f32>(0.0), vec3<f32>(1.0));
        l += rainbow * exp(-hd * hd) * 0.05;
    }
    l *= P(0).z;
    return screen_pm(c, to_srgb(1.0 - exp(-l)));
}

// Letterbox. P0 = visible rect (x0, y0, x1, y1) px, P1 = bar color premultiplied,
// P2 = (softness px, opacity, unused...).
@fragment
fn fs_letterbox(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    let r = P(0);
    let d = min(min(pos.x - r.x, r.z - pos.x), min(pos.y - r.y, r.w - pos.y));
    let s = max(P(2).x, 1.0);
    let bar = clamp(0.5 - d / s, 0.0, 1.0);
    let m = bar * P(2).y;
    return c * (1.0 - m) + P(1) * m;
}

// Duotone. P0 = shadow (straight sRGB), P1 = highlight, P2 = (mix, contrast, unused...).
@fragment
fn fs_duotone(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    let rgb = unpremul(c);
    var l = clamp((lum(rgb) - 0.5) * P(2).y + 0.5, 0.0, 1.0);
    l = l * l * (3.0 - 2.0 * l) * 0.5 + l * 0.5;
    let lab = mix(oklab(to_lin(P(0).rgb)), oklab(to_lin(P(1).rgb)), l);
    let d = to_srgb(max(oklab_inv(lab), vec3<f32>(0.0)));
    return pm_from(c, mix(rgb, d, P(2).x));
}

// One halftone screen: coverage of the dot of channel `ch` (0..3 = C, M, Y, K; 4 = mono ink).
fn ht_dot(px: vec2<f32>, cell: f32, ang: f32, ch: i32) -> f32 {
    let g = rot2(px, -ang) / cell;
    let cc = floor(g) + 0.5;
    let center = rot2(cc * cell, ang);
    let s = unpremul(sa(center * out_texel()));
    var v = 0.0;
    let k = 1.0 - max(s.r, max(s.g, s.b));
    if (ch == 4) {
        v = 1.0 - lum(s);
    } else if (ch == 3) {
        v = k * 0.9;
    } else {
        v = clamp((1.0 - s[ch]) - k * 0.85, 0.0, 1.0);
    }
    let rr = sqrt(clamp(v, 0.0, 1.0)) * 0.75;
    let d = length(g - cc);
    return clamp((rr - d) * cell + 0.5, 0.0, 1.0);
}

// Halftone. P0 = (cell px, angle rad, mode 0 mono / 1 color, mix), P1 = ink, P2 = paper
// (straight sRGB).
@fragment
fn fs_halftone(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    let cell = max(P(0).x, 2.0);
    let ang = P(0).y;
    var rgb = vec3<f32>(0.0);
    if (P(0).z < 0.5) {
        rgb = mix(P(2).rgb, P(1).rgb, ht_dot(pos.xy, cell, ang, 4));
    } else {
        let cy = mix(vec3<f32>(1.0), vec3<f32>(0.0, 0.63, 0.9), ht_dot(pos.xy, cell, ang - 0.5236, 0));
        let mg = mix(vec3<f32>(1.0), vec3<f32>(0.9, 0.05, 0.5), ht_dot(pos.xy, cell, ang + 0.5236, 1));
        let ye = mix(vec3<f32>(1.0), vec3<f32>(1.0, 0.92, 0.05), ht_dot(pos.xy, cell, ang - 0.7854, 2));
        let bk = mix(vec3<f32>(1.0), vec3<f32>(0.1, 0.1, 0.12), ht_dot(pos.xy, cell, ang, 3));
        rgb = P(2).rgb * cy * mg * ye * bk;
    }
    return pm_from(c, mix(unpremul(c), rgb, P(0).w));
}

// Pixel sort. P0 = (dir x, dir y, tap step px, taps each way), P1 = (low, high, reverse, unused).
// Taps sit on a grid along the sort direction so every pixel of a run sees the same samples
// and agrees on where the run starts and ends.
@fragment
fn fs_pixel_sort(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy;
    let t = out_texel();
    let c0 = sa(px * t);
    let l0 = lum(unpremul(c0));
    let lo = P(1).x;
    let hi = P(1).y;
    if (l0 < lo || l0 > hi || c0.a < 0.01) {
        return c0;
    }
    let dir = P(0).xy;
    let stp = max(P(0).z, 1.0);
    let n = i32(P(0).w);
    let a = dot(px, dir);
    let base = floor(a / stp) * stp;
    var cmin = c0;
    var cmax = c0;
    var lmin = l0;
    var lmax = l0;
    var sum = c0;
    var cnt = 1.0;
    var start = base - f32(n - 1) * stp;
    for (var k = 0; k < n; k++) {
        let pa = base - f32(k) * stp;
        let c = sa((px + dir * (pa - a)) * t);
        let l = lum(unpremul(c));
        if (l < lo || l > hi || c.a < 0.01) {
            start = min(a, pa + stp);
            break;
        }
        if (l < lmin) { lmin = l; cmin = c; }
        if (l > lmax) { lmax = l; cmax = c; }
        sum += c;
        cnt += 1.0;
    }
    var end = base + f32(n) * stp;
    for (var k = 1; k <= n; k++) {
        let pa = base + f32(k) * stp;
        let c = sa((px + dir * (pa - a)) * t);
        let l = lum(unpremul(c));
        if (l < lo || l > hi || c.a < 0.01) {
            end = max(a, pa - stp);
            break;
        }
        if (l < lmin) { lmin = l; cmin = c; }
        if (l > lmax) { lmax = l; cmax = c; }
        sum += c;
        cnt += 1.0;
    }
    var f = clamp((a - start) / max(end - start, 1.0), 0.0, 1.0);
    if (P(1).z > 0.5) {
        f = 1.0 - f;
    }
    let mean = sum / cnt;
    if (f < 0.5) {
        return mix(cmin, mean, f * 2.0);
    }
    return mix(mean, cmax, f * 2.0 - 1.0);
}

// Speed lines. P0 = (center x px, y px, mode 0 radial / 1 linear, count), P1 = color premul,
// P2 = (clear radius px, thickness px, pattern step, opacity), P3 = (dir x, dir y, seed, half diagonal px).
@fragment
fn fs_speed_lines(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    let st = u32(P(2).z);
    let seed = u32(P(3).z) * 7919u;
    let nf = max(P(0).w, 1.0);
    let hd = max(P(3).w, 1.0);
    let thick = max(P(2).y, 0.5);
    var cov = 0.0;
    if (P(0).z < 0.5) {
        let d = pos.xy - P(0).xy;
        let r = length(d);
        let ang = atan2(d.y, d.x);
        let b = floor(ang / TAU * nf);
        let n = u32(nf);
        for (var k = -1; k <= 1; k++) {
            let id = b + f32(k);
            let idw = u32(id - floor(id / nf) * nf) % max(n, 1u);
            if (hash3(idw, st, seed) > 0.72) {
                continue;
            }
            let la = (id + 0.5 + (hash3(idw, st, seed + 1u) - 0.5) * 0.9) / nf * TAU;
            var da = ang - la;
            da = da - TAU * round(da / TAU);
            let dist = abs(da) * r;
            let rin = P(2).x * (0.7 + 0.7 * hash3(idw, st, seed + 2u));
            let taper = clamp((r - rin) / (hd * 0.3), 0.0, 1.0);
            let w = thick * (0.5 + 1.8 * hash3(idw, st, seed + 3u)) * taper * (0.6 + 0.4 * r / hd);
            cov = max(cov, clamp(w * 0.5 - dist + 0.5, 0.0, 1.0) * step(rin, r));
        }
    } else {
        let v = rot2(pos.xy - out_size() * 0.5, -atan2(P(3).y, P(3).x));
        let lane = hd * 2.0 / nf;
        let li = floor(v.y / lane);
        for (var k = -1; k <= 1; k++) {
            let id = li + f32(k);
            let iu = bitcast<u32>(i32(id));
            if (hash3(iu, st, seed) > 0.6) {
                continue;
            }
            let yl = (id + 0.2 + 0.6 * hash3(iu, st, seed + 1u)) * lane;
            let len = hd * (0.25 + 0.6 * hash3(iu, st, seed + 2u));
            let xc = (hash3(iu, st, seed + 3u) * 2.0 - 1.0) * hd;
            let along = clamp((v.x - (xc - len * 0.5)) / len, 0.0, 1.0);
            let w = thick * (0.5 + 1.2 * hash3(iu, st, seed + 4u)) * (0.1 + 0.9 * along);
            let dx = max(abs(v.x - xc) - len * 0.5, 0.0);
            let dist = length(vec2<f32>(dx, v.y - yl));
            cov = max(cov, clamp(w * 0.5 - dist + 0.5, 0.0, 1.0));
        }
    }
    let m = cov * P(2).w;
    return c * (1.0 - m) + P(1) * m;
}

// Tilt-shift composite. A = input, B = light blur, C = heavy blur (both small, linear light).
// P0 = (center x px, y px, band normal x, y), P1 = (focus px, falloff px, shape 0 band / 1 radial, saturation).
@fragment
fn fs_tilt_shift(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let v = pos.xy - P(0).xy;
    var d = abs(dot(v, P(0).zw));
    if (P(1).z > 0.5) {
        d = length(v);
    }
    let m = smoothstep(P(1).x, P(1).x + max(P(1).y, 1.0), d) * 2.0;
    let c0 = lin_pm(sa(uv));
    var c = mix(c0, sb(uv), clamp(m, 0.0, 1.0));
    if (m > 1.0) {
        c = mix(sb(uv), sc(uv), m - 1.0);
    }
    let s = c.rgb / max(c.a, 0.0001);
    let l = lum(s);
    let sat = max(mix(vec3<f32>(l), s, P(1).w), vec3<f32>(0.0));
    return srgb_pm(vec4<f32>(select(sat * c.a, vec3<f32>(0.0), c.a <= 0.0001), c.a));
}

// Outline glow. A = input, B = small blurred copy (linear premultiplied; only alpha is used).
// P0 = (outline px, glow intensity, glow on, unused), P1 = outline color premul, P2 = glow color linear.
@fragment
fn fs_edge_glow(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let c = sa(uv);
    let t = out_texel();
    let w = P(0).x;
    var m = c.a;
    // B (a small blurred copy) doubles as a proximity test: inside the subject or far from
    // it, skip the 24 outline taps.
    let near = sb(uv).a;
    if (w > 0.25 && c.a < 0.999 && near > 0.002) {
        for (var i = 0; i < 16; i++) {
            let a = f32(i) * (TAU / 16.0);
            let o = vec2<f32>(cos(a), sin(a)) * w;
            m = max(m, sa((pos.xy + o) * t).a);
            if ((i & 1) == 0) {
                m = max(m, sa((pos.xy + o * 0.5) * t).a);
            }
        }
    }
    var under = P(1) * m;
    if (P(0).z > 0.5) {
        let g = 1.0 - exp(-sb(uv).a * P(0).y * 2.0);
        let glow = srgb_pm(vec4<f32>(P(2).rgb * g, g));
        under = under + glow * (1.0 - under.a);
    }
    return c + under * (1.0 - c.a);
}

// Flash. P0 = (color linear rgb, envelope 0..1).
@fragment
fn fs_flash(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = lin_pm(sa(uv_at(pos)));
    let e = P(0).w;
    let boosted = c.rgb * (1.0 + 3.0 * e);
    let k = smoothstep(0.0, 1.0, e) * 0.85 + e * 0.15;
    return srgb_pm(vec4<f32>(mix(boosted, P(0).rgb * c.a, k), c.a));
}

// Strobe (on frames only). P0 = (mode 0 white, 1 black, 2 color, 3 invert, 4 exposure; intensity),
// P1 = color premultiplied.
@fragment
fn fs_strobe(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    let mode = i32(P(0).x + 0.5);
    var tgt = vec4<f32>(c.a);
    if (mode == 1) {
        tgt = vec4<f32>(0.0, 0.0, 0.0, c.a);
    } else if (mode == 2) {
        tgt = P(1) * c.a;
    } else if (mode == 3) {
        tgt = vec4<f32>(c.a - c.rgb, c.a);
    } else if (mode == 4) {
        let l = lin_pm(c);
        tgt = srgb_pm(vec4<f32>(l.rgb * 4.0, l.a));
    }
    return mix(c, tgt, P(0).y);
}
