
// ---- blur.wgsl: small low-resolution blur chain (down 4x, down 2x, separable Gaussian) ----
// Blurs run at a quarter or an eighth of the frame size so the full-size passes stay one read
// of the frame plus one of the small blurred copy: cheap on low-bandwidth GPUs.

// 4x downsample: four bilinear taps, each the average of a 2x2 block. P0.x = 1 converts the
// premultiplied gamma input to premultiplied linear light.
@fragment
fn fs_down4(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let t = a_texel();
    var acc = vec4<f32>(0.0);
    var o = array<vec2<f32>, 4>(vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, 1.0));
    for (var i = 0; i < 4; i++) {
        let c = sa(uv + o[i] * t);
        acc += select(c, lin_pm(c), P(0).x > 0.5);
    }
    return acc * 0.25;
}

// 2x downsample: one bilinear tap at the shared corner of a 2x2 block.
@fragment
fn fs_down2(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return sa(uv_at(pos));
}

// Separable Gaussian. P0 = (direction x, direction y, sigma in texels, half-width in taps).
@fragment
fn fs_gauss(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let d = P(0).xy * a_texel();
    let sigma = max(P(0).z, 0.001);
    let r = i32(P(0).w);
    var acc = sa(uv);
    var wsum = 1.0;
    for (var i = 1; i <= r; i++) {
        let fi = f32(i);
        let w = exp(-0.5 * fi * fi / (sigma * sigma));
        acc += (sa(uv + d * fi) + sa(uv - d * fi)) * w;
        wsum += 2.0 * w;
    }
    return acc / wsum;
}
