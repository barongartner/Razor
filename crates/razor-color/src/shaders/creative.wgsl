// razor.color.creative: sharpen, faded film, look LUT, split toning, vibrance, saturation.

struct P {
    // look intensity, faded film, sharpen, vibrance
    a: vec4<f32>,
    // saturation, tint balance (-1..1), sharpen radius in px, look LUT size (0 = no look)
    b: vec4<f32>,
    // shadow tint and highlight tint as log offsets
    st: vec4<f32>,
    ht: vec4<f32>,
    // 1 / width, 1 / height
    px: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;
@group(0) @binding(3) var look: texture_3d<f32>;

fn tap(uv: vec2<f32>) -> vec3<f32> {
    return unpremul(textureSampleLevel(src, samp, uv, 0.0)).rgb;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    var d = c.rgb;
    if (u.a.z > 0.0) {
        let uv = in.pos.xy * u.px.xy;
        let o = u.px.xy * u.b.z;
        let blur = (tap(uv + vec2<f32>(o.x, 0.0)) + tap(uv - vec2<f32>(o.x, 0.0)) + tap(uv + vec2<f32>(0.0, o.y)) + tap(uv - vec2<f32>(0.0, o.y))) * 0.25;
        d = d + vec3<f32>(dot(d - blur, LUMA) * u.a.z * 2.0);
    }
    if (u.a.y > 0.0) {
        let k = clamp(vec3<f32>(1.0) - d, vec3<f32>(0.0), vec3<f32>(1.0));
        d = d + 0.22 * u.a.y * k * k * k;
    }
    let n = u.b.w;
    if (n > 1.0 && u.a.x > 0.0) {
        let t = clamp(d, vec3<f32>(0.0), vec3<f32>(1.0));
        let lk = textureSampleLevel(look, samp, (t * (n - 1.0) + 0.5) / n, 0.0).rgb;
        d = mix(d, lk + (d - t), u.a.x);
    }
    var l = to_lin(d);
    if (any(u.st.xyz != vec3<f32>(0.0)) || any(u.ht.xyz != vec3<f32>(0.0))) {
        var y = to_log(l);
        let t = clamp((dot(y, LUMA) - 0.0729055) / 0.4818885, 0.0, 1.0);
        let mid = 0.5 - 0.3 * u.b.y;
        let wh = smoothstep(mid - 0.3, mid + 0.3, t);
        y = y + u.st.xyz * (1.0 - wh) + u.ht.xyz * wh;
        l = from_log(y);
    }
    l = vibrance_lin(l, u.a.w);
    l = saturate_lin(l, u.b.x);
    return finish(to_disp(l), c.a);
}
