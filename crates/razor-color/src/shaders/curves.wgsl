// razor.color.curves: master then per-channel curves, baked into one 1D LUT per channel.

struct P {
    // x = LUT width
    a: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;
@group(0) @binding(3) var lut: texture_2d<f32>;

fn at(x: f32) -> vec4<f32> {
    let n = u.a.x;
    return textureSampleLevel(lut, samp, vec2<f32>((clamp(x, 0.0, 1.0) * (n - 1.0) + 0.5) / n, 0.5), 0.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    // Values outside 0..1 keep the curve's end value plus their distance past the end.
    let e = c.rgb - clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let out = vec3<f32>(at(c.r).r, at(c.g).g, at(c.b).b) + e;
    return finish(out, c.a);
}
