// Keying: chroma key (with spill suppression and choke) and luma key.

fn cbcr(rgb: vec3<f32>) -> vec2<f32> {
    let y = dot(rgb, LUMA);
    return vec2<f32>((rgb.b - y) / 1.8556, (rgb.r - y) / 1.5748);
}

// Chroma relative to brightness, so a shadowed part of the screen matches the lit part.
fn kchroma(rgb: vec3<f32>) -> vec2<f32> {
    return cbcr(rgb) / (dot(rgb, LUMA) + 0.05);
}

fn key_dist(uv: vec2<f32>) -> f32 {
    let k = P(0).xy;
    let kl = max(length(k), 0.05);
    return length(kchroma(unpremul(sa(uv))) - k) / kl;
}

// P(0): key chroma (kchroma of the key color), tolerance, softness
// P(1): spill strength, view matte, write straight (for choke), unused
// P(2): key cbcr direction (unit), unused, unused
@fragment
fn fs_ckey(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let t = out_texel();
    let c = sa(uv);
    let s = unpremul(c);
    // Box-filtered distance keeps sensor noise from speckling the matte.
    let dist = (key_dist(uv) * 2.0
        + key_dist(uv + vec2<f32>(t.x, 0.0)) + key_dist(uv - vec2<f32>(t.x, 0.0))
        + key_dist(uv + vec2<f32>(0.0, t.y)) + key_dist(uv - vec2<f32>(0.0, t.y))) / 6.0;
    let tol = P(0).z;
    let soft = max(P(0).w, 0.001);
    let mask = smoothstep(tol, tol + soft, dist);
    // Spill: remove the key hue from the chroma, keep luma.
    let y = dot(s, LUMA);
    var ch = cbcr(s);
    let kd = P(2).xy;
    let along = dot(ch, kd);
    if (along > 0.0) {
        ch -= kd * along * P(1).x;
    }
    let r = y + 1.5748 * ch.y;
    let b = y + 1.8556 * ch.x;
    let g = (y - 0.2126 * r - 0.0722 * b) / 0.7152;
    let rgb = max(vec3<f32>(r, g, b), vec3<f32>(0.0));
    let a = c.a * mask;
    if (P(1).z > 0.5) {
        return vec4<f32>(rgb, a);
    }
    if (P(1).y > 0.5) {
        return vec4<f32>(a, a, a, 1.0);
    }
    return vec4<f32>(rgb * a, a);
}

// Choke one axis of a straight-alpha matte (rgb straight, a matte).
// P(0): direction (xy texels), radius texels, erode (1) or grow (0)
// P(1): final (write premultiplied), view matte
@fragment
fn fs_choke(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let dims = vec2<i32>(textureDimensions(ta));
    let dir = vec2<i32>(P(0).xy);
    let r = i32(P(0).z);
    let erode = P(0).w > 0.5;
    let c = textureLoad(ta, p, 0);
    var a = c.a;
    for (var i = -r; i <= r; i++) {
        let q = clamp(p + dir * i, vec2<i32>(0), dims - 1);
        let v = textureLoad(ta, q, 0).a;
        if (erode) {
            a = min(a, v);
        } else {
            a = max(a, v);
        }
    }
    if (P(1).x > 0.5) {
        if (P(1).y > 0.5) {
            return vec4<f32>(a, a, a, 1.0);
        }
        return vec4<f32>(c.rgb * a, a);
    }
    return vec4<f32>(c.rgb, a);
}

// P(0): threshold, softness, invert, view matte
@fragment
fn fs_lkey(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    let y = dot(unpremul(c), LUMA);
    let thr = P(0).x;
    let soft = max(P(0).y, 0.001);
    var m = smoothstep(thr - soft * 0.5, thr + soft * 0.5, y);
    if (P(0).z > 0.5) {
        m = 1.0 - m;
    }
    let a = c.a * m;
    if (P(0).w > 0.5) {
        return vec4<f32>(a, a, a, 1.0);
    }
    return c * m;
}
