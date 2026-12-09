// razor.color.wheels: offset in log, then lift / gain / gamma on display values like Resolve's
// primaries, then master saturation in linear.

struct PWheels {
    off: vec4<f32>,
    lift: vec4<f32>,
    gain: vec4<f32>,
    gamma: vec4<f32>,
    // x = master saturation
    sat: vec4<f32>,
};

fn wheels_grade(u: PWheels, c: vec4<f32>) -> vec4<f32> {
    var l = to_lin(c.rgb);
    l = from_log(to_log(l) + u.off.xyz);
    var d = to_disp(l);
    d = d + u.lift.xyz * (vec3<f32>(1.0) - d);
    d = d * u.gain.xyz;
    d = sign(d) * pow(abs(d), u.gamma.xyz);
    return vec4<f32>(saturate_disp(d, u.sat.x), c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PWheels;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = wheels_grade(u, load_src(in.pos));
    return finish(g.rgb, g.a);
}
