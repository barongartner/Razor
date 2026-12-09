
// ---- trans.wgsl: transitions. A = outgoing ("from"), B = incoming ("to"). A missing side is
// a 1x1 transparent texture. Progress 0 and 1 never reach these shaders (the Rust side copies
// the exact frame), but every shader is also continuous into both ends.

// Copy A (P0.x = 0) or B (P0.x = 1) at this pixel; also a bilinear upsample.
@fragment
fn fs_pick(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    if (P(0).x > 0.5) {
        return sb(uv);
    }
    return sa(uv);
}

fn side(uv: vec2<f32>, to_b: bool) -> vec4<f32> {
    if (to_b) {
        return sb(uv);
    }
    return sa(uv);
}

// Push layout: content coordinate c = uv - m * e. A fills [0, 1], B sits next to it.
fn whip_at(uv: vec2<f32>, m: vec2<f32>, e: f32, zoom: f32) -> vec4<f32> {
    let z = 0.5 + (uv - 0.5) / zoom;
    let c = z - m * e;
    if (inside01(c)) {
        return sa(c);
    }
    return sb(c + m);
}

// Whip pan. P0 = (motion x, y, eased offset, blur span in offset units), P1 = (taps, zoom, unused...).
@fragment
fn fs_whip_pan(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let m = P(0).xy;
    let e = P(0).z;
    let n = i32(P(1).x);
    let zoom = max(P(1).y, 0.01);
    if (n <= 1) {
        return whip_at(uv, m, e, zoom);
    }
    let j = ign(pos.xy);
    var acc = vec4<f32>(0.0);
    for (var k = 0; k < n; k++) {
        let ek = clamp(e + P(0).w * ((f32(k) + j) / f32(n) - 0.5), 0.0, 1.0);
        acc += lin_pm(whip_at(uv, m, ek, zoom));
    }
    return srgb_pm(acc / f32(n));
}

// Glitch transition. P0 = (progress, glitch envelope, pattern step, seed), P1 = (block px, tear px, unused...).
@fragment
fn fs_tglitch(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy;
    let ts = out_texel();
    let p = P(0).x;
    let env = P(0).y;
    let st = u32(P(0).z);
    let seed = u32(P(0).w) * 7919u;
    let blk = max(P(1).x, 2.0);
    // Which side each block shows: B takes over block by block around the middle, some
    // blocks flicker. Each row of blocks has its own block width and offset, so the grid
    // never reads as a grid.
    let row = floor(px.y / (blk * 0.5));
    let ru = bitcast<u32>(i32(row));
    let bw = blk * (0.5 + 3.0 * hash3(ru, st / 3u, seed + 11u));
    let cs = vec2<f32>(bw, blk * 0.5);
    let cx = bitcast<u32>(i32(floor((px.x + hash3(ru, seed, 12u) * bw) / bw)));
    let cy = ru;
    var to_b = hash3(cx, cy, seed + 1u) < smoothstep(0.35, 0.65, p);
    if (hash3(cx, cy ^ (st * 2654435761u), seed + 2u) < env * 0.15) {
        to_b = !to_b;
    }
    // Displaced bands.
    let ba = u32(floor(px.y / blk));
    let ha = hash3(ba + 10000u, st, seed);
    var shift = 0.0;
    if (ha < 0.4 * env) {
        shift = (hash3(ba + 10000u, st, seed + 3u) - 0.5) * blk * 3.0 * env;
    }
    let jump = hash3(cx, cy, st + seed + 4u) < 0.12 * env;
    var q = px + vec2<f32>(shift, 0.0);
    if (jump) {
        q += (vec2<f32>(hash3(cx, cy, st + seed + 5u), hash3(cy, cx, st + seed + 6u)) - 0.5) * cs * 2.0;
    }
    let tt = P(1).y * env * select(0.25, 1.0, ha < 0.6 * env || jump);
    let cr = side((q + vec2<f32>(tt, 0.0)) * ts, to_b);
    let cg = side(q * ts, to_b);
    let cb = side((q - vec2<f32>(tt, 0.0)) * ts, to_b);
    var c = vec4<f32>(cr.r, cg.g, cb.b, max(cr.a, max(cg.a, cb.a)));
    let lh = hash3(u32(floor(px.y / max(blk * 0.05, 1.0))), st, seed + 9u);
    if (lh < 0.01 * env) {
        c = vec4<f32>(mix(c.rgb, vec3<f32>(c.a), 0.6), c.a);
    }
    return c;
}

// Zoom punch. P0 = (side 0 A / 1 B, scale, zoom blur, taps), P1 = (center u, v, flash, unused).
@fragment
fn fs_tzoom(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let cc = P(1).xy;
    let q = cc + (uv - cc) / P(0).y;
    let to_b = P(0).x > 0.5;
    let n = i32(P(0).w);
    var acc = vec4<f32>(0.0);
    if (n <= 1) {
        acc = lin_pm(side(q, to_b));
    } else {
        let j = ign(pos.xy);
        for (var k = 0; k < n; k++) {
            let f = (f32(k) + j) / f32(n);
            acc += lin_pm(side(cc + (q - cc) * (1.0 - P(0).z * f), to_b));
        }
        acc = acc / f32(n);
    }
    let fl = P(1).z;
    let rgb = mix(acc.rgb * (1.0 + 2.0 * fl), vec3<f32>(acc.a), fl * 0.6);
    return srgb_pm(vec4<f32>(rgb, acc.a));
}

// Spin. P0 = (side, angle rad, blur span rad, taps), P1 = (center x px, y px, zoom, unused).
@fragment
fn fs_spin(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = P(1).xy;
    let v = pos.xy - c;
    let t = out_texel();
    let zoom = max(P(1).z, 0.01);
    let to_b = P(0).x > 0.5;
    let n = i32(P(0).w);
    if (n <= 1) {
        return side((c + rot2(v, -P(0).y) / zoom) * t, to_b);
    }
    let j = ign(pos.xy);
    var acc = vec4<f32>(0.0);
    for (var k = 0; k < n; k++) {
        let a = P(0).y + P(0).z * ((f32(k) + j) / f32(n) - 0.5);
        acc += lin_pm(side((c + rot2(v, -a) / zoom) * t, to_b));
    }
    return srgb_pm(acc / f32(n));
}

// Light leak transition field, drawn at a quarter of the frame size. P0 = (progress, intensity,
// seconds of drift, seed), P1 = color A linear, P2 = color B linear, P3 = (aspect, size, unused...).
@fragment
fn fs_tleak_field(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = P(0).x;
    let env = pow(sin(PI * p), 1.5);
    let pp = pos.xy / out_size().y;
    // A hot band of leaked light sweeps across the frame and is brightest over the cut, with
    // the edge leaks flaring around it.
    let asp = P(3).x;
    let sx = mix(-0.5 * asp, 1.5 * asp, p);
    let wob = (fbm(vec2<f32>(pp.y * 2.5, P(0).z * 0.3), u32(P(0).w) * 7919u + 31u, 3) - 0.5) * 0.4 * asp;
    let bd = (pp.x - sx + wob) / (0.45 * asp);
    let band = exp(-bd * bd);
    let streak = 0.75 + 0.5 * fbm(vec2<f32>(pp.x * 3.0, pp.y * 12.0), u32(P(0).w) * 7919u + 37u, 3);
    var l = light_leak(pp, asp, P(0).z, u32(P(0).w) * 7919u, P(3).y, P(1).rgb, P(2).rgb) * env;
    l += (mix(P(1).rgb, P(2).rgb, band * band) * band * 1.6 * streak + vec3<f32>(1.0, 0.95, 0.85) * pow(band, 6.0) * 1.5) * env;
    return vec4<f32>(l * P(0).y, 1.0);
}

// Light leak transition composite. C = the small leak field. P0 = (progress, intensity, unused...).
@fragment
fn fs_tleak(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let p = P(0).x;
    let env = pow(sin(PI * p), 1.5);
    let k = smoothstep(0.3, 0.7, p);
    let base = mix(lin_pm(sa(uv)), lin_pm(sb(uv)), k);
    let lc = 1.0 - exp(-sc(uv).rgb);
    let b = base.rgb * (1.0 + env * 0.3 * P(0).y);
    let a = max(base.a, max(lc.r, max(lc.g, lc.b)));
    return srgb_pm(vec4<f32>(b + lc * (a - b), a));
}

// Flash. P0 = (progress, peak, unused...), P1 = color linear.
@fragment
fn fs_tflash(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let p = P(0).x;
    let x = 1.0 - abs(2.0 * p - 1.0);
    let env = x * x * (3.0 - 2.0 * x);
    let c = lin_pm(side(uv, p >= 0.5));
    let k = env * P(0).y;
    let a = mix(c.a, 1.0, k);
    let rgb = mix(c.rgb * (1.0 + 4.0 * env), P(1).rgb * a, k);
    return srgb_pm(vec4<f32>(rgb, a));
}

// Shape wipe. P0 = (center x px, y px, size px, shape 0 circle 1 diamond 2 star 3 heart),
// P1 = (softness px, rotation rad, border px, unused), P2 = border color premul.
@fragment
fn fs_shape(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let v = rot2(pos.xy - P(0).xy, -P(1).y);
    let r = P(0).z;
    let shape = i32(P(0).w + 0.5);
    var sd = 0.0;
    if (shape == 1) {
        sd = sd_diamond(v, r);
    } else if (shape == 2) {
        sd = sd_star5(v, r, 0.45);
    } else if (shape == 3) {
        sd = sd_heart_unit(vec2<f32>(v.x, -v.y) / (2.0 * r) + vec2<f32>(0.0, 0.5)) * 2.0 * r;
    } else {
        sd = sd_circle(v, r);
    }
    let hs = max(P(1).x * 0.5, 0.75);
    let m = 1.0 - smoothstep(-hs, hs, sd);
    var c = mix(sa(uv), sb(uv), m);
    let bw = P(1).z;
    if (bw > 0.0) {
        let fade = clamp(r / (bw * 2.0), 0.0, 1.0);
        let bm = smoothstep(-0.75, 0.75, sd) * (1.0 - smoothstep(bw - 0.75, bw + 0.75, sd)) * fade;
        c = mix(c, P(2), bm);
    }
    return c;
}

// Doors. P0 = (open 0..1, orientation 0 vertical split / 1 horizontal, B scale, aspect w/h).
@fragment
fn fs_doors(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let e = P(0).x;
    let horiz = P(0).y > 0.5;
    let x = select(uv.x, uv.y, horiz);
    let h = e * 0.5;
    let xl = x + h;
    let xr = x - h;
    if (xl < 0.5) {
        return sa(select(vec2<f32>(xl, uv.y), vec2<f32>(uv.x, xl), horiz));
    }
    if (xr >= 0.5) {
        return sa(select(vec2<f32>(xr, uv.y), vec2<f32>(uv.x, xr), horiz));
    }
    let b = sb(0.5 + (uv - 0.5) / P(0).z);
    // Soft shadow the doors cast on the shot behind them.
    let d = min(x - (0.5 - h), (0.5 + h) - x) * select(P(0).w, 1.0, horiz);
    let sh = 1.0 - 0.5 * exp(-d / 0.025) * (1.0 - e * e);
    return vec4<f32>(b.rgb * sh, b.a);
}

// Ink. P0 = (threshold, softness, noise scale px, seed), P1 = (edge band, center x px, y px,
// 1 / half diagonal px), P2 = edge color premul, P3 = (edge fade, unused...).
@fragment
fn fs_ink(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let seed = u32(P(0).w) * 7919u;
    let q = pos.xy / max(P(0).z, 1.0);
    let w = vec2<f32>(fbm(q * 0.7, seed, 3), fbm(q * 0.7 + vec2<f32>(7.3, 2.1), seed + 1u, 3));
    let n = fbm(q + (w - 0.5) * 1.8, seed + 2u, 4);
    let nn = clamp((n - 0.22) / 0.56, 0.0, 1.0);
    let r = clamp(length(pos.xy - P(1).yz) * P(1).w, 0.0, 1.0);
    let v = mix(nn, r, 0.45);
    let th = P(0).x;
    let s = max(P(0).y, 0.002);
    let m = clamp((th - v) / s, 0.0, 1.0);
    var c = mix(sa(uv), sb(uv), m);
    let ew = P(1).x;
    if (ew > 0.0) {
        let eb = clamp(1.0 - abs(v - th) / ew, 0.0, 1.0) * P(3).x;
        c = mix(c, P(2), eb);
    }
    return c;
}

fn slide_at(uv: vec2<f32>, m: vec2<f32>, e: f32) -> vec4<f32> {
    let cb = uv + m * (1.0 - e);
    if (inside01(cb)) {
        return sb(cb);
    }
    return sa(uv);
}

// Slide with bounce. P0 = (motion x, y, offset e (overshoots past 1), blur span), P1 = (taps, unused...).
@fragment
fn fs_slide(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let m = P(0).xy;
    let e = P(0).z;
    let n = i32(P(1).x);
    if (n <= 1) {
        return slide_at(uv, m, e);
    }
    let j = ign(pos.xy);
    var acc = vec4<f32>(0.0);
    for (var k = 0; k < n; k++) {
        acc += lin_pm(slide_at(uv, m, e + P(0).w * ((f32(k) + j) / f32(n) - 0.5)));
    }
    return srgb_pm(acc / f32(n));
}

struct Hit {
    t: f32,
    uv: vec2<f32>,
    cov: f32,
}

// Ray o + r t against a face with center f, normal n (toward the viewer when visible),
// tangent tu and half extents (hx, hy). t < 0 means no hit.
fn face(o: vec3<f32>, r: vec3<f32>, f: vec3<f32>, n: vec3<f32>, tu: vec3<f32>, hx: f32, hy: f32, two_sided: bool, px_per_unit: f32) -> Hit {
    var h = Hit(-1.0, vec2<f32>(0.0), 0.0);
    let dn = dot(r, n);
    if ((!two_sided && dn >= 0.0) || abs(dn) < 1e-6) {
        return h;
    }
    let t = dot(f - o, n) / dn;
    if (t <= 0.0) {
        return h;
    }
    let x = o + r * t;
    let lu = dot(x - f, tu) / hx;
    let lv = (x.y - f.y) / hy;
    if (abs(lu) > 1.0 || abs(lv) > 1.0) {
        return h;
    }
    let k = px_per_unit / t;
    let cov = clamp((1.0 - abs(lu)) * hx * k + 0.5, 0.0, 1.0) * clamp((1.0 - abs(lv)) * hy * k + 0.5, 0.0, 1.0);
    return Hit(t, vec2<f32>(lu, lv), cov);
}

// 3D flip. P0 = (angle rad, style 0 cube / 1 card, push back, mirror x), P1 = (hx, hy, camera distance,
// vertical), P2 = (pixels per unit, unused...).
@fragment
fn fs_flip(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let asp = out_size().x / out_size().y;
    var s = (uv - 0.5) * 2.0 * vec2<f32>(asp, 1.0);
    let vertical = P(1).w > 0.5;
    if (vertical) {
        s = s.yx;
    }
    let mirror = P(0).w > 0.5;
    if (mirror) {
        s.x = -s.x;
    }
    let hx = P(1).x;
    let hy = P(1).y;
    let dcam = P(1).z;
    let o = vec3<f32>(0.0, 0.0, -dcam);
    let r = vec3<f32>(s.x, s.y, dcam);
    let th = P(0).x;
    let ct = cos(th);
    let st = sin(th);
    let dz = P(0).z;
    let ppu = P(2).x;
    var best = Hit(-1.0, vec2<f32>(0.0), 0.0);
    var to_b = false;
    var shade = 1.0;
    if (P(0).y < 0.5) {
        let c = vec3<f32>(0.0, 0.0, hx + dz);
        let na = vec3<f32>(-st, 0.0, -ct);
        let ta = vec3<f32>(ct, 0.0, -st);
        let nb = vec3<f32>(ct, 0.0, -st);
        let tb = vec3<f32>(st, 0.0, ct);
        let ha = face(o, r, c + na * hx, na, ta, hx, hy, false, ppu);
        let hb = face(o, r, c + nb * hx, nb, tb, hx, hy, false, ppu);
        if (ha.t > 0.0 && (hb.t <= 0.0 || ha.t <= hb.t)) {
            best = ha;
            shade = 1.0 - 0.5 * st;
        } else if (hb.t > 0.0) {
            best = hb;
            to_b = true;
            shade = 1.0 - 0.5 * ct;
        }
    } else {
        let c = vec3<f32>(0.0, 0.0, dz);
        let n = vec3<f32>(-st, 0.0, -ct);
        let ta = vec3<f32>(ct, 0.0, -st);
        best = face(o, r, c, n, ta, hx, hy, true, ppu);
        if (best.t > 0.0 && dot(r, n) > 0.0) {
            to_b = true;
            best.uv.x = -best.uv.x;
        }
        shade = 1.0 - 0.35 * abs(st);
    }
    if (best.t <= 0.0) {
        return vec4<f32>(0.0);
    }
    var lu = best.uv;
    if (mirror) {
        lu.x = -lu.x;
    }
    if (vertical) {
        lu = lu.yx;
    }
    let c = side(lu * 0.5 + 0.5, to_b);
    return vec4<f32>(c.rgb * shade, c.a) * best.cov;
}
