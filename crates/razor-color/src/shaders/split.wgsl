// Before / after split: `src` is before (left), `after` is right, with a divider line.

struct P {
    // split x in px, divider half width in px
    a: vec4<f32>,
    col: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;
@group(0) @binding(3) var after: texture_2d<f32>;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(floor(in.pos.xy));
    let x = in.pos.x;
    if (abs(x - u.a.x) < u.a.y) {
        return vec4<f32>(u.col.rgb * u.col.a, u.col.a);
    }
    if (x < u.a.x) {
        return textureLoad(src, p, 0);
    }
    return textureLoad(after, p, 0);
}
