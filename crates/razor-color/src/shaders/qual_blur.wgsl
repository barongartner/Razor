// razor.color.qualifier, step 2: one direction of a gaussian blur of the matte.

struct P {
    // direction x, direction y, taps each side, sigma
    a: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(floor(in.pos.xy));
    let hi = vec2<i32>(textureDimensions(src)) - vec2<i32>(1);
    let dir = vec2<i32>(i32(u.a.x), i32(u.a.y));
    let r = i32(u.a.z);
    let k = -1.0 / (2.0 * u.a.w * u.a.w);
    var acc = 0.0;
    var wsum = 0.0;
    for (var i = -r; i <= r; i = i + 1) {
        let q = clamp(p + dir * i, vec2<i32>(0), hi);
        let w = exp(f32(i * i) * k);
        acc = acc + textureLoad(src, q, 0).r * w;
        wsum = wsum + w;
    }
    let m = acc / wsum;
    return vec4<f32>(m, m, m, 1.0);
}
