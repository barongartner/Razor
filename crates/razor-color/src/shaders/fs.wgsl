// Prelude for fullscreen color passes. Bindings every pass uses:
//   0: the input frame (Rgba16Float, premultiplied, display-referred Rec.709 / sRGB gamma)
//   1: a linear clamp sampler
//   2: the pass uniform (dynamic offset into a ring buffer)
// Passes add their own bindings from 3 up.

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    var o: VsOut;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}

// Input pixel at this fragment, alpha un-premultiplied.
fn load_src(pos: vec4<f32>) -> vec4<f32> {
    return unpremul(textureLoad(src, vec2<i32>(floor(pos.xy)), 0));
}
