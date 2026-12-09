// razor.color.hue_curves: hue vs sat / hue / luma, luma vs sat, sat vs sat. The lookup uses
// HSV hue and saturation of the display values; the change is made in Oklab so lightness and
// hue stay clean.

struct PHueCurves {
    // x = LUT width
    a: vec4<f32>,
};

fn hue_curves_row1(lut: texture_2d<f32>, n: f32, x: f32) -> vec4<f32> {
    return textureSampleLevel(lut, samp, vec2<f32>((clamp(x, 0.0, 1.0) * (n - 1.0) + 0.5) / n, 0.75), 0.0);
}

// lut row 0 (periodic, sampled with `rsamp` set to repeat): hue_sat, hue_hue, hue_luma.
// Row 1: luma_sat, sat_sat.
fn hue_curves_grade(u: PHueCurves, c: vec4<f32>, lut: texture_2d<f32>, rsamp: sampler) -> vec4<f32> {
    let n = u.a.x;
    let h = hue_of(c.rgb);
    let s = hsv_sat(c.rgb);
    var lab = oklab(to_lin(c.rgb));
    let hv = textureSampleLevel(lut, rsamp, vec2<f32>(h + 0.5 / n, 0.25), 0.0);
    let ls = hue_curves_row1(lut, n, lab.x).r;
    let ss = hue_curves_row1(lut, n, s).g;
    let chroma = length(lab.yz);
    // Grays have no real hue: fade hue-driven brightness changes out near gray.
    let w = smoothstep(0.01, 0.06, chroma);
    let k = (2.0 * hv.r) * (2.0 * ls) * (2.0 * ss);
    let ab = rotate2(lab.yz, (hv.g - 0.5) * TAU) * max(k, 0.0);
    let stops = (hv.b - 0.5) * 3.0 * w;
    lab = vec3<f32>(lab.x * exp2(stops / 3.0), ab);
    return vec4<f32>(to_disp(oklab_inv(lab)), c.a);
}

// @entry
@group(0) @binding(2) var<uniform> u: PHueCurves;
@group(0) @binding(3) var lut: texture_2d<f32>;
@group(0) @binding(4) var rsamp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let g = hue_curves_grade(u, load_src(in.pos), lut, rsamp);
    return finish(g.rgb, g.a);
}
