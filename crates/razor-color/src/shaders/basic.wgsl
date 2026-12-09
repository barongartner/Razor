// razor.color.basic: white balance, exposure (linear), contrast and tone zones (log),
// vibrance and saturation (display values around Rec.709 luma).
//
// Every grading shader has two halves. Above the `@entry` line: the param struct and a grade
// function from an un-premultiplied input pixel to an un-premultiplied output (no bindings), which
// the fused grade (fused.rs) also pastes into its generated shader. Below it: the bindings and
// the fragment entry of the stand-alone pass.

struct PBasic {
    wb0: vec4<f32>,
    wb1: vec4<f32>,
    wb2: vec4<f32>,
    // exposure gain, contrast factor, saturation, vibrance
    a: vec4<f32>,
    // highlights, shadows, whites, blacks as log offsets at full weight
    b: vec4<f32>,
};

fn basic_grade(u: PBasic, c: vec4<f32>) -> vec4<f32> {
    var l = to_lin(c.rgb);
    l = vec3<f32>(dot(u.wb0.xyz, l), dot(u.wb1.xyz, l), dot(u.wb2.xyz, l)) * u.a.x;
    var y = to_log(l);
    y = (y - vec3<f32>(PIVOT)) * u.a.y + vec3<f32>(PIVOT);
    // 0 at black, 1 at diffuse white, measured on log luma.
    let t = clamp((dot(y, LUMA) - 0.0729055) / 0.4818885, 0.0, 1.0);
    let w_h = smoothstep(0.35, 0.8, t);
    let w_s = 1.0 - smoothstep(0.2, 0.65, t);
    let w_w = smoothstep(0.65, 1.0, t);
    let w_b = 1.0 - smoothstep(0.0, 0.35, t);
    y = y + vec3<f32>(u.b.x * w_h + u.b.y * w_s + u.b.z * w_w + u.b.w * w_b);
    l = from_log(y);
    return vec4<f32>(saturate_disp(vibrance_disp(to_disp(l), u.a.w), u.a.z), c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PBasic;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = basic_grade(u, load_src(in.pos));
    return finish(g.rgb, g.a);
}
