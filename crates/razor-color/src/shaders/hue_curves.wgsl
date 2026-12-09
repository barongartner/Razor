// razor.color.hue_curves: hue vs sat / hue / luma, luma vs sat, sat vs sat. The lookup uses
// HSV hue and saturation of the display values; the change is made in Oklab so lightness and
// hue stay clean.

struct P {
    // x = LUT width
    a: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;
// Row 0 (periodic, sampled with repeat): hue_sat, hue_hue, hue_luma. Row 1: luma_sat, sat_sat.
@group(0) @binding(3) var lut: texture_2d<f32>;
@group(0) @binding(4) var rsamp: sampler;

fn row1(x: f32) -> vec4<f32> {
    let n = u.a.x;
    return textureSampleLevel(lut, samp, vec2<f32>((clamp(x, 0.0, 1.0) * (n - 1.0) + 0.5) / n, 0.75), 0.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    let n = u.a.x;
    let h = hue_of(c.rgb);
    let s = hsv_sat(c.rgb);
    var lab = oklab(to_lin(c.rgb));
    let hv = textureSampleLevel(lut, rsamp, vec2<f32>(h + 0.5 / n, 0.25), 0.0);
    let ls = row1(lab.x).r;
    let ss = row1(s).g;
    let chroma = length(lab.yz);
    // Grays have no real hue: fade hue-driven brightness changes out near gray.
    let w = smoothstep(0.01, 0.06, chroma);
    let k = (2.0 * hv.r) * (2.0 * ls) * (2.0 * ss);
    let ab = rotate2(lab.yz, (hv.g - 0.5) * TAU) * max(k, 0.0);
    let stops = (hv.b - 0.5) * 3.0 * w;
    lab = vec3<f32>(lab.x * exp2(stops / 3.0), ab);
    return finish(to_disp(oklab_inv(lab)), c.a);
}
