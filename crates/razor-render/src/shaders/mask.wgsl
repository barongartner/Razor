// Mixes an effect's output over its input through a mask: rect, ellipse and pen (polygon)
// shapes with feather, expansion, opacity and invert, combined with add, subtract and
// intersect, plus a matte texture (AI masks). Everything in output pixels. The compositor maps
// mask coordinates (normalized to the item frame, i.e. the upright source picture for clips)
// to pixels; the matte is sampled across the item frame (`u.frame`), and is empty outside it.

struct MShape {
    // x0, y0, x1, y1 in pixels (rect and ellipse)
    r: vec4<f32>,
    // kind (0 rect, 1 ellipse, 2 pen, 3 matte), mode (0 add, 1 subtract, 2 intersect), invert, opacity 0..1
    p: vec4<f32>,
    // feather px, expansion px, first point, point count
    q: vec4<f32>,
};

struct MaskU {
    // shape count, starting value, width, height
    info: vec4<f32>,
    // item frame in pixels: x, y, width, height
    frame: vec4<f32>,
    shapes: array<MShape, 8>,
    // two points per entry: (x, y, x, y) in pixels
    pts: array<vec4<f32>, 64>,
};

@group(0) @binding(0) var<uniform> u: MaskU;
@group(1) @binding(0) var input: texture_2d<f32>;
@group(1) @binding(1) var fx: texture_2d<f32>;
@group(1) @binding(2) var matte: texture_2d<f32>;
@group(1) @binding(3) var samp: sampler;

struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var o: VOut;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}

fn pt(k: u32) -> vec2<f32> {
    let v = u.pts[k / 2u];
    if ((k & 1u) == 0u) {
        return v.xy;
    }
    return v.zw;
}

fn sd_box(p: vec2<f32>, h: vec2<f32>) -> f32 {
    let d = abs(p) - h;
    return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0);
}

fn sd_ellipse(p: vec2<f32>, r: vec2<f32>) -> f32 {
    let rr = max(r, vec2<f32>(1e-3));
    let k0 = length(p / rr);
    let k1 = length(p / (rr * rr));
    if (k1 < 1e-6) {
        return -min(rr.x, rr.y);
    }
    return k0 * (k0 - 1.0) / k1;
}

fn sd_poly(p: vec2<f32>, start: u32, n: u32) -> f32 {
    var d = dot(p - pt(start), p - pt(start));
    var s = 1.0;
    var j = n - 1u;
    for (var i = 0u; i < n; i = i + 1u) {
        let vi = pt(start + i);
        let vj = pt(start + j);
        let e = vj - vi;
        let w = p - vi;
        let b = w - e * clamp(dot(w, e) / max(dot(e, e), 1e-9), 0.0, 1.0);
        d = min(d, dot(b, b));
        let c1 = p.y >= vi.y;
        let c2 = p.y < vj.y;
        let c3 = e.x * w.y > e.y * w.x;
        if ((c1 && c2 && c3) || (!c1 && !c2 && !c3)) {
            s = -s;
        }
        j = i;
    }
    return s * sqrt(d);
}

// Matte value at pixel p: 0 outside the item frame.
fn matte_sample(p: vec2<f32>) -> f32 {
    let t = (p - u.frame.xy) / max(u.frame.zw, vec2<f32>(1e-3));
    if (t.x < 0.0 || t.y < 0.0 || t.x > 1.0 || t.y > 1.0) {
        return 0.0;
    }
    let m = textureSampleLevel(matte, samp, t, 0.0);
    return clamp(dot(m.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
}

// Matte softened over a disk `feather` pixels wide (13 taps on a golden-angle spiral).
fn matte_at(p: vec2<f32>, feather: f32) -> f32 {
    var s = matte_sample(p);
    if (feather <= 0.5) {
        return s;
    }
    let r = 0.5 * feather;
    for (var k = 0u; k < 12u; k = k + 1u) {
        let a = f32(k) * 2.39996323;
        let rad = r * sqrt((f32(k) + 0.5) / 12.0);
        s = s + matte_sample(p + rad * vec2<f32>(cos(a), sin(a)));
    }
    return s / 13.0;
}

fn shape_value(i: u32, p: vec2<f32>, uv: vec2<f32>) -> f32 {
    let sh = u.shapes[i];
    let kind = u32(sh.p.x + 0.5);
    if (kind == 3u) {
        let fe = sh.q.x;
        let ex = sh.q.y;
        let m = matte_at(p, fe);
        if (fe <= 0.5 && abs(ex) < 0.01) {
            return m;
        }
        // Treat the soft matte as a distance field one feather wide, so expansion grows or
        // shrinks it and feather softens it like the shape masks.
        let d = (0.5 - m) * max(fe, 2.0) - ex;
        if (fe > 0.5) {
            return 1.0 - smoothstep(-0.5 * fe, 0.5 * fe, d);
        }
        return clamp(0.5 - d, 0.0, 1.0);
    }
    var d: f32;
    let c = 0.5 * (sh.r.xy + sh.r.zw);
    let h = 0.5 * abs(sh.r.zw - sh.r.xy);
    if (kind == 0u) {
        d = sd_box(p - c, h);
    } else if (kind == 1u) {
        d = sd_ellipse(p - c, h);
    } else {
        let n = u32(sh.q.w + 0.5);
        if (n < 3u) {
            return 0.0;
        }
        d = sd_poly(p, u32(sh.q.z + 0.5), n);
    }
    d = d - sh.q.y;
    let f = sh.q.x;
    if (f > 0.5) {
        return 1.0 - smoothstep(-0.5 * f, 0.5 * f, d);
    }
    return clamp(0.5 - d, 0.0, 1.0);
}

fn mask_at(p: vec2<f32>, uv: vec2<f32>) -> f32 {
    var m = u.info.y;
    let n = u32(u.info.x + 0.5);
    for (var i = 0u; i < n; i = i + 1u) {
        let sh = u.shapes[i];
        var s = shape_value(i, p, uv);
        if (sh.p.z > 0.5) {
            s = 1.0 - s;
        }
        s = s * sh.p.w;
        let mode = u32(sh.p.y + 0.5);
        if (mode == 1u) {
            m = min(m, 1.0 - s);
        } else if (mode == 2u) {
            m = min(m, s);
        } else {
            m = max(m, s);
        }
    }
    return m;
}

@fragment
fn fs_mix(i: VOut) -> @location(0) vec4<f32> {
    let ip = vec2<i32>(floor(i.pos.xy));
    let a = textureLoad(input, ip, 0);
    let b = textureLoad(fx, ip, 0);
    return mix(a, b, mask_at(i.pos.xy, i.uv));
}
