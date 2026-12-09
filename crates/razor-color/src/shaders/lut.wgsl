// razor.color.lut: optional 1D shaper then 3D LUT (trilinear), mixed by intensity.

struct PLut {
    dmin3: vec4<f32>,
    dmax3: vec4<f32>,
    dmin1: vec4<f32>,
    dmax1: vec4<f32>,
    // 3D size, 1D size, intensity, flags (1 = has 1D, 2 = has 3D)
    a: vec4<f32>,
};

fn lut_grade(u: PLut, c: vec4<f32>, lut3: texture_3d<f32>, lut1: texture_2d<f32>) -> vec4<f32> {
    var x = c.rgb;
    let flags = u32(u.a.w + 0.5);
    if ((flags & 1u) != 0u) {
        let n = u.a.y;
        let t = clamp((x - u.dmin1.xyz) / (u.dmax1.xyz - u.dmin1.xyz), vec3<f32>(0.0), vec3<f32>(1.0));
        let p = (t * (n - 1.0) + 0.5) / n;
        x = vec3<f32>(
            textureSampleLevel(lut1, samp, vec2<f32>(p.r, 0.5), 0.0).r,
            textureSampleLevel(lut1, samp, vec2<f32>(p.g, 0.5), 0.0).g,
            textureSampleLevel(lut1, samp, vec2<f32>(p.b, 0.5), 0.0).b,
        );
    }
    if ((flags & 2u) != 0u) {
        let n = u.a.x;
        let t = clamp((x - u.dmin3.xyz) / (u.dmax3.xyz - u.dmin3.xyz), vec3<f32>(0.0), vec3<f32>(1.0));
        x = textureSampleLevel(lut3, samp, (t * (n - 1.0) + 0.5) / n, 0.0).rgb;
    }
    return vec4<f32>(mix(c.rgb, x, u.a.z), c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PLut;
@group(0) @binding(3) var lut3: texture_3d<f32>;
@group(0) @binding(4) var lut1: texture_2d<f32>;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = lut_grade(u, load_src(in.pos), lut3, lut1);
    return finish(g.rgb, g.a);
}
