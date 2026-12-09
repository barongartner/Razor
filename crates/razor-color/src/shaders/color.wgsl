// Color math shared by every color shader (no bindings). Mirrors src/math.rs.

const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
const PIVOT: f32 = 0.4135884;
const STOP: f32 = 0.05707763;
const TAU: f32 = 6.2831853;

fn unpremul(c: vec4<f32>) -> vec4<f32> {
    if (c.a <= 0.0) {
        return vec4<f32>(0.0);
    }
    if (c.a >= 1.0) {
        return c;
    }
    return vec4<f32>(c.rgb / c.a, c.a);
}

// Back to premultiplied, with values kept finite for the f16 target.
fn finish(rgb: vec3<f32>, a: f32) -> vec4<f32> {
    let c = clamp(rgb, vec3<f32>(-1000.0), vec3<f32>(1000.0));
    return vec4<f32>(c * a, a);
}

fn srgb_to_lin1(c: f32) -> f32 {
    let a = abs(c);
    let l = select(pow((a + 0.055) / 1.055, 2.4), a / 12.92, a <= 0.04045);
    return sign(c) * l;
}

fn lin_to_srgb1(l: f32) -> f32 {
    let a = abs(l);
    let c = select(1.055 * pow(max(a, 1e-10), 1.0 / 2.4) - 0.055, a * 12.92, a <= 0.0031308);
    return sign(l) * c;
}

fn to_lin(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(srgb_to_lin1(c.r), srgb_to_lin1(c.g), srgb_to_lin1(c.b));
}

fn to_disp(l: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(lin_to_srgb1(l.r), lin_to_srgb1(l.g), lin_to_srgb1(l.b));
}

fn lin_to_log1(x: f32) -> f32 {
    return select((log2(max(x, 1e-10)) + 9.72) / 17.52, 10.5402377 * x + 0.0729055341, x <= 0.0078125);
}

fn log_to_lin1(y: f32) -> f32 {
    return select(exp2(min(y * 17.52 - 9.72, 30.0)), (y - 0.0729055341) / 10.5402377, y <= 0.155251141);
}

fn to_log(l: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(lin_to_log1(l.r), lin_to_log1(l.g), lin_to_log1(l.b));
}

fn from_log(y: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(log_to_lin1(y.r), log_to_lin1(y.g), log_to_lin1(y.b));
}

fn cbrt1(x: f32) -> f32 {
    return sign(x) * pow(abs(x), 1.0 / 3.0);
}

fn oklab(c: vec3<f32>) -> vec3<f32> {
    let l = 0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b;
    let m = 0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b;
    let s = 0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b;
    let l_ = cbrt1(l);
    let m_ = cbrt1(m);
    let s_ = cbrt1(s);
    return vec3<f32>(
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
    );
}

fn oklab_inv(c: vec3<f32>) -> vec3<f32> {
    let l_ = c.x + 0.3963377774 * c.y + 0.2158037573 * c.z;
    let m_ = c.x - 0.1055613458 * c.y - 0.0638541728 * c.z;
    let s_ = c.x - 0.0894841775 * c.y - 1.2914855480 * c.z;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    return vec3<f32>(
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    );
}

// HSV hue in 0..1: 0 red, 1/6 yellow, 1/3 green, 1/2 cyan, 2/3 blue, 5/6 magenta.
fn hue_of(c: vec3<f32>) -> f32 {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    let d = mx - mn;
    if (d <= 1e-6) {
        return 0.0;
    }
    var h: f32;
    if (mx == c.r) {
        h = (c.g - c.b) / d;
    } else if (mx == c.g) {
        h = 2.0 + (c.b - c.r) / d;
    } else {
        h = 4.0 + (c.r - c.g) / d;
    }
    return fract(h / 6.0 + 1.0);
}

fn hsv_sat(c: vec3<f32>) -> f32 {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    return select(clamp((mx - mn) / mx, 0.0, 1.0), 0.0, mx <= 1e-6);
}

fn rotate2(v: vec2<f32>, a: f32) -> vec2<f32> {
    let c = cos(a);
    let s = sin(a);
    return vec2<f32>(v.x * c - v.y * s, v.x * s + v.y * c);
}

// Saturation on display values around Rec.709 luma (Y'), the way NLE saturation sliders work.
// Scaling Oklab chroma instead extrapolates near-gamut colors (a bright orange jersey) far out of
// gamut, and the clip then turns them red; this clips to a vivid orange.
fn saturate_disp(d: vec3<f32>, k: f32) -> vec3<f32> {
    if (k == 1.0) {
        return d;
    }
    let y = dot(d, LUMA);
    return vec3<f32>(y) + (d - vec3<f32>(y)) * k;
}

// Vibrance: boosts low-saturation colors more and holds back skin hues when boosting.
fn vibrance_disp(d: vec3<f32>, v: f32) -> vec3<f32> {
    if (v == 0.0) {
        return d;
    }
    let mx = max(d.r, max(d.g, d.b));
    let mn = min(d.r, min(d.g, d.b));
    let s = clamp((mx - mn) / max(mx, 1e-6), 0.0, 1.0);
    let h = hue_of(d);
    let skin = smoothstep(0.0, 0.03, h) * (1.0 - smoothstep(0.09, 0.14, h));
    let protect = select(1.0, 1.0 - 0.7 * skin, v > 0.0);
    let k = 1.0 + v * (1.0 - s) * (1.0 - s) * protect;
    return saturate_disp(d, max(k, 0.0));
}
