// Mixes an effect's output over its input through a mask: rect, ellipse and pen (polygon)
// shapes with feather, expansion, opacity and invert, combined with add, subtract and
// intersect, plus a matte texture (AI object masks). Everything in output pixels.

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

fn shape_value(i: u32, p: vec2<f32>, uv: vec2<f32>) -> f32 {
    let sh = u.shapes[i];
    let kind = u32(sh.p.x + 0.5);
    if (kind == 3u) {
        let m = textureSampleLevel(matte, samp, uv, 0.0);
        return clamp(dot(m.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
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
