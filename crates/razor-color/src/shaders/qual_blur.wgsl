// razor.color.qualifier, step 2: one direction of a gaussian blur of the matte (R16Float).
// Taps come in pairs read with one bilinear fetch each, so a radius of r costs about r fetches.

struct P {
    // direction x, direction y, taps each side, sigma
    a: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let dims = vec2<f32>(textureDimensions(src));
    let uv = in.pos.xy / dims;
    let dstep = u.a.xy / dims;
    let r = i32(u.a.z);
    let k = -1.0 / (2.0 * u.a.w * u.a.w);
    var acc = textureLoad(src, vec2<i32>(floor(in.pos.xy)), 0).r;
    var wsum = 1.0;
    for (var i = 1; i <= r; i = i + 2) {
        let w0 = exp(f32(i * i) * k);
        let w1 = exp(f32((i + 1) * (i + 1)) * k);
        let w = w0 + w1;
        let o = dstep * (f32(i) + w1 / w);
        acc = acc + (textureSampleLevel(src, samp, uv + o, 0.0).r + textureSampleLevel(src, samp, uv - o, 0.0).r) * w;
        wsum = wsum + 2.0 * w;
    }
    let m = acc / wsum;
    return vec4<f32>(m, m, m, 1.0);
}
