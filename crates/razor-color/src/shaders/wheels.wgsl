// razor.color.wheels: offset in log, then lift / gain / gamma on display values like Resolve's
// primaries, then master saturation in linear.

struct P {
    off: vec4<f32>,
    lift: vec4<f32>,
    gain: vec4<f32>,
    gamma: vec4<f32>,
    // x = master saturation
    sat: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    var l = to_lin(c.rgb);
    l = from_log(to_log(l) + u.off.xyz);
    var d = to_disp(l);
    d = d + u.lift.xyz * (vec3<f32>(1.0) - d);
    d = d * u.gain.xyz;
    d = sign(d) * pow(abs(d), u.gamma.xyz);
    l = saturate_lin(to_lin(d), u.sat.x);
    return finish(to_disp(l), c.a);
}
