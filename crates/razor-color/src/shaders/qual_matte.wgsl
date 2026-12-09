// razor.color.qualifier, step 1: HSL key into a matte (r channel).

struct PQualMatte {
    // center, half width, softness, enabled. Hue in turns, sat and luma in 0..1.
    hue: vec4<f32>,
    sat: vec4<f32>,
    lum: vec4<f32>,
};

fn qual_band(d: f32, hw: f32, soft: f32) -> f32 {
    if (soft <= 1e-5) {
        return select(0.0, 1.0, d <= hw);
    }
    return 1.0 - smoothstep(hw, hw + soft, d);
}

fn qual_key(u: PQualMatte, c: vec4<f32>) -> f32 {
    let d = c.rgb;
    var m = 1.0;
    if (u.hue.w > 0.5) {
        let dh = abs(hue_of(d) - u.hue.x);
        m = m * qual_band(min(dh, 1.0 - dh), u.hue.y, u.hue.z);
    }
    if (u.sat.w > 0.5) {
        m = m * qual_band(abs(hsv_sat(d) - u.sat.x), u.sat.y, u.sat.z);
    }
    if (u.lum.w > 0.5) {
        m = m * qual_band(abs(clamp(dot(d, LUMA), 0.0, 1.0) - u.lum.x), u.lum.y, u.lum.z);
    }
    // Alpha is not part of the selection: the output is premultiplied anyway, so scaling the
    // matte by alpha too would grade soft edges only partly. A fully transparent pixel has no
    // color to judge, so it selects nothing.
    return select(m, 0.0, c.a <= 0.0);
}

// @entry
@group(0) @binding(2) var<uniform> u: PQualMatte;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let m = qual_key(u, load_src(in.pos));
    return vec4<f32>(m, m, m, 1.0);
}
