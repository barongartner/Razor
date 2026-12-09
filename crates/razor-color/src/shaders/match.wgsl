// razor.color.match: per-channel mean / spread transfer in Oklab.

struct P {
    scale: vec4<f32>,
    bias: vec4<f32>,
    // x = amount
    a: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    let lab = oklab(to_lin(c.rgb));
    let m = lab * u.scale.xyz + u.bias.xyz;
    let g = to_disp(oklab_inv(mix(lab, m, u.a.x)));
    return finish(g, c.a);
}
