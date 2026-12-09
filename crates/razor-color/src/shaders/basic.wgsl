// razor.color.basic: white balance, exposure (linear), contrast and tone zones (log),
// vibrance and saturation (display values around Rec.709 luma).

struct P {
    wb0: vec4<f32>,
    wb1: vec4<f32>,
    wb2: vec4<f32>,
    // exposure gain, contrast factor, saturation, vibrance
    a: vec4<f32>,
    // highlights, shadows, whites, blacks as log offsets at full weight
    b: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    var l = to_lin(c.rgb);
    l = vec3<f32>(dot(u.wb0.xyz, l), dot(u.wb1.xyz, l), dot(u.wb2.xyz, l)) * u.a.x;
    var y = to_log(l);
    y = (y - vec3<f32>(PIVOT)) * u.a.y + vec3<f32>(PIVOT);
    // 0 at black, 1 at diffuse white, measured on log luma.
    let t = clamp((dot(y, LUMA) - 0.0729055) / 0.4818885, 0.0, 1.0);
    let w_h = smoothstep(0.35, 0.8, t);
    let w_s = 1.0 - smoothstep(0.2, 0.65, t);
    let w_w = smoothstep(0.65, 1.0, t);
    let w_b = 1.0 - smoothstep(0.0, 0.35, t);
    y = y + vec3<f32>(u.b.x * w_h + u.b.y * w_s + u.b.z * w_w + u.b.w * w_b);
    l = from_log(y);
    let d = saturate_disp(vibrance_disp(to_disp(l), u.a.w), u.a.z);
    return finish(d, c.a);
}
