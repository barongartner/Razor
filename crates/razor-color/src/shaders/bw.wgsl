// razor.color.bw: channel-mixed black and white, computed in linear light.

struct P {
    // red, green, blue weights
    w: vec4<f32>,
    // x = amount
    a: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    let l = to_lin(c.rgb);
    let y = dot(l, u.w.xyz);
    return finish(to_disp(mix(l, vec3<f32>(y), u.a.x)), c.a);
}
