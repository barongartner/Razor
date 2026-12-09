// Shapes as signed distance fields: rounded rectangle, ellipse and line, each with fill and a
// stroke centered on the edge. Drawn into a texture sized to the shape's bounds.

struct ShapeU {
    // center x, center y, half width, half height (pixels in the target)
    geo: vec4<f32>,
    // kind (0 rect, 1 ellipse, 2 line), corner radius, stroke width, unused
    p: vec4<f32>,
    // straight-alpha colors
    fill: vec4<f32>,
    stroke: vec4<f32>,
    // line endpoints x0, y0, x1, y1
    line: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: ShapeU;

struct VOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var o: VOut;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return o;
}

fn sd_round_box(p: vec2<f32>, h: vec2<f32>, r: f32) -> f32 {
    let rr = min(r, min(h.x, h.y));
    let q = abs(p) - h + vec2<f32>(rr);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rr;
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

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-9), 0.0, 1.0);
    return length(pa - ba * h);
}

fn over(top: vec4<f32>, bottom: vec4<f32>) -> vec4<f32> {
    return top + bottom * (1.0 - top.a);
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let p = i.pos.xy;
    let kind = u32(u.p.x + 0.5);
    let sw = u.p.z;
    if (kind == 2u) {
        let d = sd_segment(p, u.line.xy, u.line.zw) - 0.5 * sw;
        let a = clamp(0.5 - d, 0.0, 1.0) * u.stroke.a;
        return vec4<f32>(u.stroke.rgb * a, a);
    }
    var d: f32;
    if (kind == 0u) {
        d = sd_round_box(p - u.geo.xy, u.geo.zw, u.p.y);
    } else {
        d = sd_ellipse(p - u.geo.xy, u.geo.zw);
    }
    let fa = clamp(0.5 - d, 0.0, 1.0) * u.fill.a;
    var o = vec4<f32>(u.fill.rgb * fa, fa);
    if (sw > 0.0) {
        let sa = clamp(0.5 - (abs(d) - 0.5 * sw), 0.0, 1.0) * u.stroke.a;
        o = over(vec4<f32>(u.stroke.rgb * sa, sa), o);
    }
    return o;
}
