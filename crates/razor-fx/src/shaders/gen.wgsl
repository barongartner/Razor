// Generators: solid, gradients, bars, noise, checkerboard, countdown leader.

// Blend two straight colors premultiplied (as compositors and CSS do), so a fade to a
// transparent color keeps its hue instead of darkening toward the transparent color's rgb.
// Returns premultiplied. `linear` blends in linear light.
fn mix_color(a: vec4<f32>, b: vec4<f32>, t: f32, linear: bool) -> vec4<f32> {
    let al = mix(a.a, b.a, t);
    if (al <= 0.0) {
        return vec4<f32>(0.0);
    }
    if (linear) {
        let rgb = mix(to_lin(a.rgb) * a.a, to_lin(b.rgb) * b.a, t) / al;
        return vec4<f32>(to_srgb(rgb) * al, al);
    }
    return vec4<f32>(mix(a.rgb * a.a, b.rgb * b.a, t), al);
}

// P(0): premultiplied color
@fragment
fn fs_solid(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return P(0);
}

// P(0): start px (xy), end px (zw); P(1), P(2): straight colors; P(3): dither, linear blend
@fragment
fn fs_lgrad(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let s = P(0).xy;
    let e = P(0).zw;
    let d = e - s;
    let t = clamp(dot(pos.xy - s, d) / max(dot(d, d), 0.0001), 0.0, 1.0);
    var c = mix_color(P(1), P(2), t, P(3).y > 0.5);
    if (P(3).x > 0.5) {
        c = vec4<f32>(c.rgb + dither(pos.xy) * c.a, c.a);
    }
    return c;
}

// P(0): center px (xy), radius px; P(1), P(2): inner and outer straight colors; P(3): dither, linear
@fragment
fn fs_rgrad(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let t = clamp(length(pos.xy - P(0).xy) / max(P(0).z, 0.0001), 0.0, 1.0);
    var c = mix_color(P(1), P(2), t, P(3).y > 0.5);
    if (P(3).x > 0.5) {
        c = vec4<f32>(c.rgb + dither(pos.xy) * c.a, c.a);
    }
    return c;
}

// P(0).x: 0 = SMPTE 75% with PLUGE, 1 = full-field 100% bars
@fragment
fn fs_bars(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    var top = array<vec3<f32>, 8>(
        vec3<f32>(0.75, 0.75, 0.75), vec3<f32>(0.75, 0.75, 0.0), vec3<f32>(0.0, 0.75, 0.75), vec3<f32>(0.0, 0.75, 0.0),
        vec3<f32>(0.75, 0.0, 0.75), vec3<f32>(0.75, 0.0, 0.0), vec3<f32>(0.0, 0.0, 0.75), vec3<f32>(0.0, 0.0, 0.0));
    if (P(0).x > 0.5) {
        let i = min(i32(uv.x * 8.0), 7);
        var c = top[i];
        if (i == 0) {
            c = vec3<f32>(1.0);
        } else {
            c = c / 0.75;
        }
        return vec4<f32>(c, 1.0);
    }
    let i = min(i32(uv.x * 7.0), 6);
    if (uv.y < 2.0 / 3.0) {
        return vec4<f32>(top[i], 1.0);
    }
    if (uv.y < 0.75) {
        var mid = array<vec3<f32>, 7>(
            vec3<f32>(0.0, 0.0, 0.75), vec3<f32>(0.0), vec3<f32>(0.75, 0.0, 0.75), vec3<f32>(0.0),
            vec3<f32>(0.0, 0.75, 0.75), vec3<f32>(0.0), vec3<f32>(0.75, 0.75, 0.75));
        return vec4<f32>(mid[i], 1.0);
    }
    // Bottom row: -I, white, +Q, black (5/28 each), PLUGE -4/0/+4 (1/21 each), black (1/7).
    let x = uv.x;
    var c = vec3<f32>(0.0);
    if (x < 5.0 / 28.0) {
        c = vec3<f32>(0.0, 33.0, 76.0) / 255.0;
    } else if (x < 10.0 / 28.0) {
        c = vec3<f32>(1.0);
    } else if (x < 15.0 / 28.0) {
        c = vec3<f32>(50.0, 0.0, 106.0) / 255.0;
    } else if (x < 20.0 / 28.0) {
        c = vec3<f32>(0.0);
    } else if (x < 20.0 / 28.0 + 2.0 / 21.0) {
        c = vec3<f32>(0.0);
    } else if (x < 20.0 / 28.0 + 3.0 / 21.0) {
        c = vec3<f32>(0.04);
    }
    return vec4<f32>(c, 1.0);
}

// P(0): scale px, octaves, color, contrast; P(1): seed, frame, brightness
@fragment
fn fs_noise(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let scale = P(0).x;
    let oct = i32(P(0).y);
    let z = u32(P(1).x) * 7919u + u32(P(1).y) * 3u;
    var n: vec3<f32>;
    if (scale <= 1.0) {
        let q = floor(pos.xy);
        n = vec3<f32>(hashp(q, z), hashp(q, z + 1u), hashp(q, z + 2u));
    } else {
        let q = pos.xy / scale;
        n = vec3<f32>(fbm(q, z, oct), fbm(q, z + 1u, oct), fbm(q, z + 2u, oct));
        // Value noise clusters around 0.5; stretch it back out.
        n = (n - 0.5) * 1.8 + 0.5;
    }
    if (P(0).z < 0.5) {
        n = vec3<f32>(n.x);
    }
    let c = clamp((n - 0.5) * P(0).w + P(1).z, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(c, 1.0);
}

// Box-filtered checker (antialiased). P(0): cell px, anchor px (yz); P(1), P(2): premultiplied colors
@fragment
fn fs_checker(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let cell = max(P(0).x, 0.5);
    let p = (pos.xy - P(0).yz) / cell;
    let w = vec2<f32>(1.0 / cell);
    let i = 2.0 * (abs(fract((p - 0.5 * w) * 0.5) - 0.5) - abs(fract((p + 0.5 * w) * 0.5) - 0.5)) / w;
    let k = 0.5 - 0.5 * i.x * i.y;
    return mix(P(1), P(2), k);
}

fn sd_seg(p: vec2<f32>, c: vec2<f32>, hs: vec2<f32>, r: f32) -> f32 {
    let d = abs(p - c) - (hs - vec2<f32>(r));
    return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0) - r;
}

// Signed distance to a seven-segment digit, in digit heights. p is relative to the digit center.
fn sd_digit(p: vec2<f32>, digit: i32) -> f32 {
    var bits = array<u32, 10>(0x3Fu, 0x06u, 0x5Bu, 0x4Fu, 0x66u, 0x6Du, 0x7Du, 0x07u, 0x7Fu, 0x6Fu);
    let m = bits[clamp(digit, 0, 9)];
    let w = 0.56;
    let t = 0.13;
    let r = t * 0.45;
    let hx = vec2<f32>(w * 0.5 - t * 0.75, t * 0.5);
    let vy = vec2<f32>(t * 0.5, 0.25 - t * 0.5);
    let xl = -w * 0.5 + t * 0.5;
    let xr = w * 0.5 - t * 0.5;
    let yt = -0.25 + t * 0.25;
    let yb = 0.25 - t * 0.25;
    var d = 1e9;
    if ((m & 1u) != 0u) { d = min(d, sd_seg(p, vec2<f32>(0.0, -0.5 + t * 0.5), hx, r)); }
    if ((m & 2u) != 0u) { d = min(d, sd_seg(p, vec2<f32>(xr, yt), vy, r)); }
    if ((m & 4u) != 0u) { d = min(d, sd_seg(p, vec2<f32>(xr, yb), vy, r)); }
    if ((m & 8u) != 0u) { d = min(d, sd_seg(p, vec2<f32>(0.0, 0.5 - t * 0.5), hx, r)); }
    if ((m & 16u) != 0u) { d = min(d, sd_seg(p, vec2<f32>(xl, yb), vy, r)); }
    if ((m & 32u) != 0u) { d = min(d, sd_seg(p, vec2<f32>(xl, yt), vy, r)); }
    if ((m & 64u) != 0u) { d = min(d, sd_seg(p, vec2<f32>(0.0, 0.0), hx, r)); }
    return d;
}

fn over(dst: vec4<f32>, src: vec4<f32>, cov: f32) -> vec4<f32> {
    return mix(dst, src, clamp(cov, 0.0, 1.0));
}

// Film countdown leader. P(0): number, sweep 0..1, active
// P(1): background, P(2): sweep, P(3): lines, P(4): number (all premultiplied)
@fragment
fn fs_countdown(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    if (P(0).z < 0.5) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let size = out_size();
    let m = min(size.x, size.y);
    let d = pos.xy - size * 0.5;
    var c = P(1);
    var a = atan2(d.x, -d.y);
    a = a - floor(a / TAU) * TAU;
    let r = length(d);
    let sweep_edge = (P(0).y * TAU - a) * r;
    c = over(c, P(2), sweep_edge + 0.5);
    let lw = max(m * 0.004, 1.0);
    let ring1 = abs(r - m * 0.40) - lw;
    let ring2 = abs(r - m * 0.34) - lw;
    let hair = min(abs(d.x), abs(d.y)) - lw * 0.6;
    c = over(c, P(3), 0.5 - min(min(ring1, ring2), hair));
    let n = i32(P(0).x + 0.5);
    let h = m * 0.42;
    let p = d / h;
    var sd: f32;
    if (n >= 10) {
        let gap = 0.36;
        sd = min(sd_digit(p + vec2<f32>(gap, 0.0), (n / 10) % 10), sd_digit(p - vec2<f32>(gap, 0.0), n % 10));
    } else {
        sd = sd_digit(p, n);
    }
    c = over(c, P(4), 0.5 - sd * h);
    return c;
}
