// razor.color.tint: map luminance onto two colors (in linear light).

struct P {
    black: vec4<f32>,
    white: vec4<f32>,
    // x = amount
    a: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    let l = to_lin(c.rgb);
    let y = max(dot(l, LUMA), 0.0);
    let t = mix(u.black.xyz, u.white.xyz, y);
    return finish(to_disp(mix(l, t, u.a.x)), c.a);
}
