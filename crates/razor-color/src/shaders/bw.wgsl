// razor.color.bw: channel-mixed black and white, computed in linear light.

struct PBw {
    // red, green, blue weights
    w: vec4<f32>,
    // x = amount
    a: vec4<f32>,
};

fn bw_grade(u: PBw, c: vec4<f32>) -> vec4<f32> {
    let l = to_lin(c.rgb);
    let y = dot(l, u.w.xyz);
    return vec4<f32>(to_disp(mix(l, vec3<f32>(y), u.a.x)), c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PBw;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = bw_grade(u, load_src(in.pos));
    return finish(g.rgb, g.a);
}
