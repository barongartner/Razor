// Blurs and the effects built on them (glow, drop shadow, unsharp mask, sharpen).

fn tap(uv: vec2<f32>, lin: bool, trans: bool) -> vec4<f32> {
    var c = sa(uv);
    if (lin) {
        c = lin_pm(c);
    }
    if (trans && !inside01(uv)) {
        c = vec4<f32>(0.0);
    }
    return c;
}

// One source texel in linear light; outside the frame it repeats the edge or is transparent.
fn texel_lin(p: vec2<i32>, trans: bool) -> vec4<f32> {
    let dims = vec2<i32>(textureDimensions(ta));
    if (trans && (any(p < vec2<i32>(0)) || any(p >= dims))) {
        return vec4<f32>(0.0);
    }
    return lin_pm(textureLoad(ta, clamp(p, vec2<i32>(0), dims - 1), 0));
}

// Box of the source texels under this target pixel: 2 per halved axis (m = 1), 1 per kept
// axis, each linearized on its own so the sampler never blends gamma values. Target texel i
// covers source texels 2i and 2i + 1 (an odd last one reads past the edge).
fn down_lin(pos: vec4<f32>, m: vec2<f32>, trans: bool) -> vec4<f32> {
    let mi = vec2<i32>(m + 0.5);
    let base = vec2<i32>(floor(pos.xy)) * (vec2<i32>(1) + mi);
    let dx = vec2<i32>(mi.x, 0);
    let dy = vec2<i32>(0, mi.y);
    return (texel_lin(base, trans) + texel_lin(base + dx, trans) + texel_lin(base + dy, trans) + texel_lin(base + dx + dy, trans)) * 0.25;
}

// Where to read a downsampled level for this target pixel. Level texel j is centered on
// source pixel f * (j + 0.5) (f = 2^levels), so s = 1 / (f * level size) per axis; s = 0 maps
// uv to uv (same-size levels).
fn level_uv(pos: vec4<f32>, s: vec2<f32>) -> vec2<f32> {
    return select(uv_at(pos), pos.xy * s, s.x > 0.0);
}

// Downsample by 2 on the flagged axes. Gamma input: an exact box of whole texels, each
// linearized (down_lin). Already-linear input: a [1 3 3 1] / 8 tent per axis from 4 bilinear
// taps 0.75 texel either side of the center down_lin uses. Unlike a 4-texel box it keeps a
// lone pixel's position, so blurred detail doesn't wobble as it moves.
// P(0): halve x, halve y (0 or 1), linearize, transparent edges
@fragment
fn fs_down(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let m = P(0).xy;
    let lin = P(0).z > 0.5;
    let trans = P(0).w > 0.5;
    if (lin) {
        return down_lin(pos, m, trans);
    }
    let c = select(pos.xy, 2.0 * floor(pos.xy) + 1.0, m > vec2<f32>(0.5));
    let uv = c * a_texel();
    let o = m * 0.75 * a_texel();
    let t = tap(uv + vec2<f32>(-o.x, -o.y), false, trans)
        + tap(uv + vec2<f32>(o.x, -o.y), false, trans)
        + tap(uv + vec2<f32>(-o.x, o.y), false, trans)
        + tap(uv + o, false, trans);
    return t * 0.25;
}

fn kweight(i: f32, box_mode: bool, s: f32) -> f32 {
    if (box_mode) {
        return clamp(s + 0.5 - i, 0.0, 1.0);
    }
    return exp(-0.5 * i * i / (s * s));
}

// One axis of a separable Gaussian or box kernel. Pairs of taps share one bilinear fetch.
// P(0): uv step per texel (xy), sigma or box radius in texels, taps per side
// P(1): box mode, linearize input, gamma output, transparent edges
@fragment
fn fs_sep(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let stp = P(0).xy;
    let s = P(0).z;
    let n = i32(P(0).w);
    let box_mode = P(1).x > 0.5;
    let lin = P(1).y > 0.5;
    let gout = P(1).z > 0.5;
    let trans = P(1).w > 0.5;
    var acc = tap(uv, lin, trans);
    var wsum = 1.0;
    if (lin) {
        // One tap per texel: pairing taps through the bilinear filter would blend gamma values.
        for (var i = 1; i <= n; i++) {
            let w = kweight(f32(i), box_mode, s);
            acc += (tap(uv + stp * f32(i), true, trans) + tap(uv - stp * f32(i), true, trans)) * w;
            wsum += 2.0 * w;
        }
        var c = acc / wsum;
        if (gout) {
            c = srgb_pm(c);
        }
        return c;
    }
    for (var i = 1; i <= n; i += 2) {
        let w0 = kweight(f32(i), box_mode, s);
        var w1 = 0.0;
        if (i + 1 <= n) {
            w1 = kweight(f32(i + 1), box_mode, s);
        }
        let w = w0 + w1;
        if (w <= 0.000001) {
            break;
        }
        let off = f32(i) + w1 / w;
        acc += (tap(uv + stp * off, lin, trans) + tap(uv - stp * off, lin, trans)) * w;
        wsum += 2.0 * w;
    }
    var c = acc / wsum;
    if (gout) {
        c = srgb_pm(c);
    }
    return c;
}

// Linear-light texture (any size) back to gamma at the target size.
// P(0): level uv scale (xy, see level_uv; 0 = plain uv)
@fragment
fn fs_up(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return srgb_pm(sa(level_uv(pos, P(0).xy)));
}

// Taps along a line: uv + step * (start + i), i in 0..n. Two passes of this make a long box.
// P(0): step uv (xy), n, start
// P(1): linearize input, gamma output, jitter (0..1 of a step)
@fragment
fn fs_line(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let stp = P(0).xy;
    let n = i32(P(0).z);
    let start = P(0).w;
    let lin = P(1).x > 0.5;
    let gout = P(1).y > 0.5;
    var acc = vec4<f32>(0.0);
    for (var i = 0; i < n; i++) {
        acc += tap(uv + stp * (start + f32(i)), lin, false);
    }
    var c = acc / f32(max(n, 1));
    if (gout) {
        c = srgb_pm(c);
    }
    return c;
}

// Zoom or spin blur around a center.
// P(0): center px (xy), mode (0 zoom, 1 spin), n
// P(1): amount (zoom: fraction of the distance; spin: radians), linearize, gamma output, symmetric
@fragment
fn fs_radial(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = P(0).xy;
    let spin = P(0).z > 0.5;
    let n = i32(P(0).w);
    let amount = P(1).x;
    let lin = P(1).y > 0.5;
    let gout = P(1).z > 0.5;
    let d = pos.xy - c;
    var acc = vec4<f32>(0.0);
    for (var i = 0; i < n; i++) {
        let t = (f32(i) + 0.5) / f32(n);
        var q: vec2<f32>;
        if (spin) {
            q = c + rot2(d, amount * (t - 0.5));
        } else {
            q = c + d * (1.0 - amount * t);
        }
        acc += tap(q * out_texel(), lin, false);
    }
    var col = acc / f32(max(n, 1));
    if (gout) {
        col = srgb_pm(col);
    }
    return col;
}

// Glow bright pass: half-size downsample in linear light, keeping what is above the threshold.
// P(0): threshold (linear luminance), knee
@fragment
fn fs_bright(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = down_lin(pos, vec2<f32>(1.0), false);
    let y = dot(c.rgb, LUMA) / max(c.a, 0.0001);
    let keep = smoothstep(P(0).x, P(0).x + P(0).y, y);
    return c * keep;
}

// Glow composite: A = original (gamma), B = blurred bright pass (linear).
// P(0): tint rgb, intensity; P(1): level uv scale of B (xy)
@fragment
fn fs_glow(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let base = lin_pm(sa(uv));
    let g = sb(level_uv(pos, P(1).xy));
    let k = P(0).w;
    let rgb = base.rgb + g.rgb * P(0).rgb * k;
    let a = min(1.0, base.a + g.a * k);
    return srgb_pm(vec4<f32>(rgb, a));
}

// Drop shadow source: input alpha shifted by the offset, at full or half size (a half-size
// texel is centered on source pixel 2i + 1, as in fs_down, and its bilinear tap averages 2x2).
// P(0): offset uv (xy), source pixels per target pixel (z: 1 or 2)
@fragment
fn fs_shadow_src(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let f = max(P(0).z, 1.0);
    let uv = (floor(pos.xy) + 0.5) * f * a_texel() - P(0).xy;
    var a = sa(uv).a;
    if (!inside01(uv)) {
        a = 0.0;
    }
    return vec4<f32>(0.0, 0.0, 0.0, a);
}

// Drop shadow composite: A = original, B = blurred shadow alpha.
// P(0): color rgb (straight), opacity; P(1): shadow only, unused, level uv scale of B (zw)
@fragment
fn fs_shadow(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let c = sa(uv);
    let sh_a = clamp(sb(level_uv(pos, P(1).zw)).a * P(0).w, 0.0, 1.0);
    let sh = vec4<f32>(P(0).rgb * sh_a, sh_a);
    if (P(1).x > 0.5) {
        return sh;
    }
    return c + sh * (1.0 - c.a);
}

// Unsharp mask: A = original (gamma), B = blurred (linear).
// P(0): amount, threshold; P(1): level uv scale of B (xy)
@fragment
fn fs_usm(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let c = sa(uv);
    let b = srgb_pm(sb(level_uv(pos, P(1).xy)));
    let d = c.rgb - b.rgb;
    let thr = P(0).y;
    let m = smoothstep(thr, thr + 0.02, abs(dot(d, LUMA)));
    let amount = select(1.0, m, thr > 0.0);
    return vec4<f32>(max(c.rgb + d * P(0).x * amount, vec3<f32>(0.0)), c.a);
}

// 5-tap Laplacian sharpen. P(0): amount
@fragment
fn fs_sharpen(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let t = out_texel();
    let c = sa(uv);
    let nb = sa(uv + vec2<f32>(t.x, 0.0)) + sa(uv - vec2<f32>(t.x, 0.0)) + sa(uv + vec2<f32>(0.0, t.y)) + sa(uv - vec2<f32>(0.0, t.y));
    let r = c + (c * 4.0 - nb) * P(0).x;
    return vec4<f32>(max(r.rgb, vec3<f32>(0.0)), c.a);
}
