// Transitions. Texture A is the outgoing clip ("from"), B the incoming one ("to"). A missing
// side is a 1x1 transparent texture, so it fades from or to nothing. P(0).x is progress 0..1.

fn prog() -> f32 {
    return P(0).x;
}

@fragment
fn fs_cross(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    return mix(sa(uv), sb(uv), prog());
}

// P(1): dip color (premultiplied)
@fragment
fn fs_dip(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let p = prog();
    let d = P(1);
    if (p < 0.5) {
        return mix(sa(uv), d, p * 2.0);
    }
    return mix(d, sb(uv), p * 2.0 - 1.0);
}

@fragment
fn fs_additive(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let p = prog();
    let a = sa(uv) * clamp(2.0 * (1.0 - p), 0.0, 1.0);
    let b = sb(uv) * clamp(2.0 * p, 0.0, 1.0);
    // Clip the sum at white, but never below either side alone, so superwhites survive and the
    // ends are exactly A and B.
    return min(a + b, max(vec4<f32>(1.0), max(a, b)));
}

@fragment
fn fs_film(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    return srgb_pm(mix(lin_pm(sa(uv)), lin_pm(sb(uv)), prog()));
}

// P(1): direction (unit, px space), half extent px, softness px
@fragment
fn fs_wipe(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let s = dot(pos.xy - out_size() * 0.5, P(1).xy);
    let smax = P(1).z;
    let soft = max(P(1).w, 1.0);
    let e = -smax - soft * 0.5 + prog() * (2.0 * smax + soft);
    let m = clamp((e - s) / soft + 0.5, 0.0, 1.0);
    return mix(sa(uv), sb(uv), m);
}

// P(1): center px (xy), softness (radians), start angle (radians); P(2): counterclockwise
@fragment
fn fs_clock(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let d = pos.xy - P(1).xy;
    var a = atan2(d.x, -d.y) - P(1).w;
    a = a - floor(a / TAU) * TAU;
    if (P(2).x > 0.5) {
        a = TAU - a;
    }
    let soft = max(P(1).z, 1.0 / max(length(d), 1.0));
    let e = -soft * 0.5 + prog() * (TAU + soft);
    let m = clamp((e - a) / soft + 0.5, 0.0, 1.0);
    return mix(sa(uv), sb(uv), m);
}

// P(1): center px (xy), softness px, max radius px; P(2): box, width / height
@fragment
fn fs_iris(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let d = abs(pos.xy - P(1).xy);
    var dist = length(d);
    if (P(2).x > 0.5) {
        dist = max(d.x, d.y * P(2).y);
    }
    let soft = max(P(1).z, 1.0);
    let r = -soft * 0.5 + prog() * (P(1).w + soft);
    let m = clamp((r - dist) / soft + 0.5, 0.0, 1.0);
    return mix(sa(uv), sb(uv), m);
}

fn push_at(uv: vec2<f32>, m: vec2<f32>, e: f32, slide: bool) -> vec4<f32> {
    let uf = uv - m * e;
    let ut = uv - m * (e - 1.0);
    let t = select(vec4<f32>(0.0), sb(ut), inside01(ut));
    if (slide) {
        return t + sa(uv) * (1.0 - t.a);
    }
    let f = select(vec4<f32>(0.0), sa(uf), inside01(uf));
    return f + t;
}

// P(1): motion direction (uv), eased progress, slide (to moves over a still from)
@fragment
fn fs_push(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return push_at(uv_at(pos), P(1).xy, P(1).z, P(1).w > 0.5);
}

// Push with motion blur along the move: first of two passes (the second is fs_line along the
// same direction). Taps are evenly spaced, not jittered, so neighbouring pixels read
// neighbouring texels and the texture cache keeps up.
// P(1): direction (uv), eased progress, blur span (uv); P(2): taps, linear output
@fragment
fn fs_whip(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let m = P(1).xy;
    let e = P(1).z;
    let span = P(1).w;
    let n = max(i32(P(2).x), 1);
    var acc = vec4<f32>(0.0);
    for (var i = 0; i < n; i++) {
        let t = (f32(i) + 0.5) / f32(n) - 0.5;
        acc += lin_pm(push_at(uv + m * span * t, m, e, false));
    }
    let c = acc / f32(n);
    if (P(2).y > 0.5) {
        return c;
    }
    return srgb_pm(c);
}

// One side of the zoom transition, scaled about the center, with the first pass of a zoom
// blur (fs_radial finishes it). Sampled with a mirror sampler so shrinking shows mirrored
// tiles instead of empty edges.
// P(1): center uv (xy), scale, blur (fraction of the ray); P(2): side (0 from, 1 to), taps, linear output
@fragment
fn fs_zoom(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let c = P(1).xy;
    let s = P(1).z;
    let blur = P(1).w;
    let to_side = P(2).x > 0.5;
    let n = max(i32(P(2).y), 1);
    var acc = vec4<f32>(0.0);
    for (var i = 0; i < n; i++) {
        let t = (f32(i) + 0.5) / f32(n);
        let q = c + (uv - c) / s * (1.0 - blur * t);
        var v: vec4<f32>;
        if (to_side) {
            v = sb(q);
        } else {
            v = sa(q);
        }
        acc += lin_pm(v);
    }
    let col = acc / f32(n);
    if (P(2).z > 0.5) {
        return col;
    }
    return srgb_pm(col);
}

// P(1): softness, invert (dark first)
@fragment
fn fs_luma(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let t = sb(uv);
    var y = clamp(dot(unpremul(t), LUMA), 0.0, 1.0);
    if (P(1).y > 0.5) {
        y = 1.0 - y;
    }
    let soft = max(P(1).x, 0.001);
    let th = 1.0 + soft * 0.5 - prog() * (1.0 + soft);
    let m = clamp((y - th) / soft + 0.5, 0.0, 1.0);
    return mix(sa(uv), t, m);
}
