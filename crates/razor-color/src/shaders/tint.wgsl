// razor.color.tint: map luminance onto two colors (in linear light).

struct PTint {
    black: vec4<f32>,
    white: vec4<f32>,
    // x = amount
    a: vec4<f32>,
};

fn tint_grade(u: PTint, c: vec4<f32>) -> vec4<f32> {
    let l = to_lin(c.rgb);
    let y = max(dot(l, LUMA), 0.0);
    let t = mix(u.black.xyz, u.white.xyz, y);
    return vec4<f32>(to_disp(mix(l, t, u.a.x)), c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PTint;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = tint_grade(u, load_src(in.pos));
    return finish(g.rgb, g.a);
}
