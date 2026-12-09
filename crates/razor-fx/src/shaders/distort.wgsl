// Distort: affine transform (Transform, Stabilize), mirror, lens distortion.

// Texture A at a position in its pixels. On a texel center (identity, flips, whole-pixel moves,
// quarter turns, mirror lines) read the texel itself: a bilinear tap there still bleeds a
// little of the neighbours on hardware with 8-bit filter weights.
fn sa_px(q: vec2<f32>) -> vec4<f32> {
    let f = q - floor(q);
    if (all(abs(f - 0.5) < vec2<f32>(1.0 / 512.0))) {
        let dims = vec2<i32>(textureDimensions(ta));
        return textureLoad(ta, clamp(vec2<i32>(floor(q)), vec2<i32>(0), dims - 1), 0);
    }
    return sa(q * a_texel());
}

fn affine_tap(o: vec2<f32>) -> vec4<f32> {
    let m0 = P(0);
    let m1 = P(1);
    let r = P(2);
    let s = vec2<f32>(dot(m0.xy, o) + m0.z, dot(m1.xy, o) + m1.z);
    let d = min(min(s.x - r.x, r.z - s.x), min(s.y - r.y, r.w - s.y));
    let cov = clamp(d * m0.w + 0.5, 0.0, 1.0);
    if (cov <= 0.0) {
        return vec4<f32>(0.0);
    }
    var q = s;
    let sz = a_size();
    if (P(3).x > 0.5) {
        q.x = sz.x - q.x;
    }
    if (P(3).y > 0.5) {
        q.y = sz.y - q.y;
    }
    return sa_px(q) * cov;
}

// Output px to source px through a 2x3 matrix, with crop and antialiased edges.
// P(0): m00 m01 m02, output px per source px
// P(1): m10 m11 m12, supersample (minifying)
// P(2): visible rect in source px (x0 y0 x1 y1)
// P(3): flip x, flip y
@fragment
fn fs_affine(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    if (P(1).w > 0.5) {
        return (affine_tap(pos.xy + vec2<f32>(-0.25, -0.25))
            + affine_tap(pos.xy + vec2<f32>(0.25, -0.25))
            + affine_tap(pos.xy + vec2<f32>(-0.25, 0.25))
            + affine_tap(pos.xy + vec2<f32>(0.25, 0.25))) * 0.25;
    }
    return affine_tap(pos.xy);
}

// P(0): center px (xy), normal (xy)
@fragment
fn fs_mirror(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = P(0).xy;
    let n = P(0).zw;
    let d = dot(pos.xy - c, n);
    var q = pos.xy;
    if (d > 0.0) {
        q = pos.xy - 2.0 * d * n;
    }
    return sa_px(q * out_texel() * a_size());
}

// P(0): center px (xy), k, 1 / half diagonal px; P(1): fill scale
@fragment
fn fs_lens(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = P(0).xy;
    let k = P(0).z;
    let ihd = P(0).w;
    let q = (pos.xy - c) * ihd;
    let r2 = dot(q, q);
    let src = c + q * (1.0 + k * r2) * P(1).x / ihd;
    let sz = out_size();
    let d = min(min(src.x, sz.x - src.x), min(src.y, sz.y - src.y));
    let cov = clamp(d + 0.5, 0.0, 1.0);
    return sa(src * out_texel()) * cov;
}
