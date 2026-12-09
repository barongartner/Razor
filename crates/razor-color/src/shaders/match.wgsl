// razor.color.match: per-channel mean / spread transfer in Oklab.

struct PMatch {
    scale: vec4<f32>,
    bias: vec4<f32>,
    // x = amount
    a: vec4<f32>,
};

fn match_grade(u: PMatch, c: vec4<f32>) -> vec4<f32> {
    let lab = oklab(to_lin(c.rgb));
    let m = lab * u.scale.xyz + u.bias.xyz;
    return vec4<f32>(to_disp(oklab_inv(mix(lab, m, u.a.x))), c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PMatch;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = match_grade(u, load_src(in.pos));
    return finish(g.rgb, g.a);
}
