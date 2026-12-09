// razor.color.auto: white balance gains in linear, then levels and gamma on display values.

struct P {
    gains: vec4<f32>,
    // black, 1 / (white - black), 1 / gamma, amount
    lv: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    var d = to_disp(to_lin(c.rgb) * u.gains.xyz);
    d = (d - vec3<f32>(u.lv.x)) * u.lv.y;
    d = sign(d) * pow(abs(d), vec3<f32>(u.lv.z));
    return finish(mix(c.rgb, d, u.lv.w), c.a);
}
