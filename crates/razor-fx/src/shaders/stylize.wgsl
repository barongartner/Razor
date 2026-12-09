// Stylize: film grain, mosaic, posterize, invert.

// P(0): amount, size px, color amount, seed; P(1): frame
@fragment
fn fs_grain(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    if (c.a <= 0.0001) {
        return c;
    }
    let amount = P(0).x;
    let size = P(0).y;
    let colour = P(0).z;
    let z = u32(P(1).x) * 3u + u32(P(0).w) * 104729u;
    var n: vec3<f32>;
    if (size <= 1.0) {
        let q = floor(pos.xy);
        n = vec3<f32>(hashp(q, z), hashp(q, z + 1u), hashp(q, z + 2u)) - 0.5;
    } else {
        let q = pos.xy / size;
        n = (vec3<f32>(vnoise(q, z), vnoise(q, z + 1u), vnoise(q, z + 2u)) - 0.5) * 1.6;
    }
    let grain = mix(vec3<f32>(n.x), n, colour);
    let s = unpremul(c);
    let l = clamp(dot(s, LUMA), 0.0, 1.0);
    let w = 0.3 + 2.8 * l * (1.0 - l);
    let r = max(s + grain * amount * w * 0.5, vec3<f32>(0.0));
    return vec4<f32>(r * c.a, c.a);
}

// P(0): cell size px (xy), anchor px (xy); P(1): sharp colors
@fragment
fn fs_mosaic(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let cell = P(0).xy;
    let anchor = P(0).zw;
    let b = floor((pos.xy - anchor) / cell);
    let center = anchor + (b + 0.5) * cell;
    let t = out_texel();
    if (P(1).x > 0.5) {
        return sa(center * t);
    }
    let o = cell * 0.25;
    return (sa((center + vec2<f32>(-o.x, -o.y)) * t)
        + sa((center + vec2<f32>(o.x, -o.y)) * t)
        + sa((center + vec2<f32>(-o.x, o.y)) * t)
        + sa((center + o) * t)) * 0.25;
}

// P(0): levels
@fragment
fn fs_posterize(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    let l = max(P(0).x, 2.0);
    let s = clamp(unpremul(c), vec3<f32>(0.0), vec3<f32>(1.0));
    let q = min(floor(s * l), vec3<f32>(l - 1.0)) / (l - 1.0);
    return vec4<f32>(q * c.a, c.a);
}

// P(0): channel mask rgb, alpha; P(1): mix, luma mode
@fragment
fn fs_invert(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = sa(uv_at(pos));
    let s = unpremul(c);
    let k = P(1).x;
    var inv = mix(s, vec3<f32>(1.0) - s, P(0).rgb);
    if (P(1).y > 0.5) {
        let y = dot(s, LUMA);
        inv = s + (1.0 - 2.0 * y);
    }
    let rgb = mix(s, max(inv, vec3<f32>(0.0)), k);
    let a = mix(c.a, 1.0 - c.a, k * P(0).w);
    return vec4<f32>(rgb * a, a);
}
