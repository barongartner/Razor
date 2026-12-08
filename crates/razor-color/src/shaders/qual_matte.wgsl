// razor.color.qualifier, step 1: HSL key into a matte (r channel).

struct P {
    // center, half width, softness, enabled. Hue in turns, sat and luma in 0..1.
    hue: vec4<f32>,
    sat: vec4<f32>,
    lum: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

fn band(d: f32, half: f32, soft: f32) -> f32 {
    if (soft <= 1e-5) {
        return select(0.0, 1.0, d <= half);
    }
    return 1.0 - smoothstep(half, half + soft, d);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    let d = c.rgb;
    var m = 1.0;
    if (u.hue.w > 0.5) {
        let dh = abs(hue_of(d) - u.hue.x);
        m = m * band(min(dh, 1.0 - dh), u.hue.y, u.hue.z);
    }
    if (u.sat.w > 0.5) {
        m = m * band(abs(hsv_sat(d) - u.sat.x), u.sat.y, u.sat.z);
    }
    if (u.lum.w > 0.5) {
        m = m * band(abs(clamp(dot(d, LUMA), 0.0, 1.0) - u.lum.x), u.lum.y, u.lum.z);
    }
    m = m * clamp(c.a, 0.0, 1.0);
    return vec4<f32>(m, m, m, 1.0);
}
