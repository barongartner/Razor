// razor.color.auto: white balance gains in linear, then levels and gamma on display values.

struct PAuto {
    gains: vec4<f32>,
    // black, 1 / (white - black), 1 / gamma, amount
    lv: vec4<f32>,
};

fn auto_grade(u: PAuto, c: vec4<f32>) -> vec4<f32> {
    var d = to_disp(to_lin(c.rgb) * u.gains.xyz);
    d = (d - vec3<f32>(u.lv.x)) * u.lv.y;
    d = sign(d) * pow(abs(d), vec3<f32>(u.lv.z));
    return vec4<f32>(mix(c.rgb, d, u.lv.w), c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PAuto;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = auto_grade(u, load_src(in.pos));
    return finish(g.rgb, g.a);
}
