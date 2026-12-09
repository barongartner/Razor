// razor.color.qualifier, step 3: clean the matte and grade inside it.

struct PQualApply {
    wb0: vec4<f32>,
    wb1: vec4<f32>,
    wb2: vec4<f32>,
    // exposure gain, saturation, hue shift in radians
    a: vec4<f32>,
    // clean black, clean white (0..1), invert, show matte
    b: vec4<f32>,
};

// `raw` is the (blurred) key at this pixel.
fn qual_apply_grade(u: PQualApply, c: vec4<f32>, raw: f32) -> vec4<f32> {
    var m = clamp((raw - u.b.x) / max(1.0 - u.b.x - u.b.y, 1e-4), 0.0, 1.0);
    if (u.b.z > 0.5) {
        m = 1.0 - m;
    }
    if (u.b.w > 0.5) {
        return vec4<f32>(m, m, m, 1.0);
    }
    var l = to_lin(c.rgb);
    l = vec3<f32>(dot(u.wb0.xyz, l), dot(u.wb1.xyz, l), dot(u.wb2.xyz, l)) * u.a.x;
    var lab = oklab(l);
    lab = vec3<f32>(lab.x, rotate2(lab.yz, u.a.z) * u.a.y);
    let g = to_disp(oklab_inv(lab));
    return vec4<f32>(mix(c.rgb, g, m), c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PQualApply;
@group(0) @binding(3) var matte: texture_2d<f32>;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let raw = textureLoad(matte, vec2<i32>(floor(in.pos.xy)), 0).r;
    let g = qual_apply_grade(u, load_src(in.pos), raw);
    return finish(g.rgb, g.a);
}
