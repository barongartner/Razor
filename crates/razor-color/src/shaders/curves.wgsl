// razor.color.curves: master then per-channel curves, baked into one 1D LUT per channel.

struct PCurves {
    // x = LUT width
    a: vec4<f32>,
};

fn curves_at(lut: texture_2d<f32>, n: f32, x: f32) -> vec4<f32> {
    return textureSampleLevel(lut, samp, vec2<f32>((clamp(x, 0.0, 1.0) * (n - 1.0) + 0.5) / n, 0.5), 0.0);
}

fn curves_grade(u: PCurves, c: vec4<f32>, lut: texture_2d<f32>) -> vec4<f32> {
    let n = u.a.x;
    // Values outside 0..1 keep the curve's end value plus their distance past the end.
    let e = c.rgb - clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let out = vec3<f32>(curves_at(lut, n, c.r).r, curves_at(lut, n, c.g).g, curves_at(lut, n, c.b).b) + e;
    return vec4<f32>(out, c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PCurves;
@group(0) @binding(3) var lut: texture_2d<f32>;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = curves_grade(u, load_src(in.pos), lut);
    return finish(g.rgb, g.a);
}
