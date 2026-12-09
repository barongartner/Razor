// Title and caption effects on a rendered glyph layer:
// - jump flooding (init + steps) finds each pixel's nearest inside pixel, for round strokes
// - stroke turns that distance into an outline alpha
// - blur is a separable gaussian on alpha, for soft shadows
// - compose stacks background box, shadow, stroke and fill into the final layer.
// Bindings are shared by name across entry points; each pipeline binds what its entry uses.

struct TU {
    // jfa_step: step, width, height, unused. stroke: unused, unused, unused, width px.
    // blur: dir x, dir y, sigma, radius. compose: has stroke, has shadow, has box, unused.
    v0: vec4<f32>,
    // compose: stroke color
    v1: vec4<f32>,
    // compose: shadow color
    v2: vec4<f32>,
    // compose: shadow offset x, y (pixels), texture width, height
    v3: vec4<f32>,
    // compose: box x0, y0, x1, y1
    v4: vec4<f32>,
    // compose: box color
    v5: vec4<f32>,
    // compose: box corner radius
    v6: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: TU;
@group(1) @binding(0) var a0: texture_2d<f32>;
@group(1) @binding(1) var a1: texture_2d<f32>;
@group(1) @binding(2) var a2: texture_2d<f32>;
@group(1) @binding(3) var samp: sampler;
@group(2) @binding(0) var b0: texture_2d<f32>;

struct VOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var o: VOut;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return o;
}

const FAR: f32 = -100000.0;

// a0 = glyphs. Out: nearest inside pixel center, or FAR.
@fragment
fn fs_jfa_init(i: VOut) -> @location(0) vec4<f32> {
    let a = textureLoad(a0, vec2<i32>(floor(i.pos.xy)), 0).a;
    if (a >= 0.5) {
        return vec4<f32>(i.pos.xy, 0.0, 0.0);
    }
    return vec4<f32>(FAR, FAR, 0.0, 0.0);
}

// a0 = previous field.
@fragment
fn fs_jfa_step(i: VOut) -> @location(0) vec4<f32> {
    let p = i.pos.xy;
    let ip = vec2<i32>(floor(p));
    let k = i32(u.v0.x);
    let dims = vec2<i32>(i32(u.v0.y), i32(u.v0.z));
    var best = vec2<f32>(FAR, FAR);
    var bd = 1e20;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let q = ip + vec2<i32>(x, y) * k;
            if (q.x < 0 || q.y < 0 || q.x >= dims.x || q.y >= dims.y) {
                continue;
            }
            let s = textureLoad(a0, q, 0).xy;
            if (s.x > FAR * 0.5) {
                let d = dot(p - s, p - s);
                if (d < bd) {
                    bd = d;
                    best = s;
                }
            }
        }
    }
    return vec4<f32>(best, 0.0, 0.0);
}

// a0 = final field, b0 = glyphs. Out alpha: glyphs grown by the stroke width.
@fragment
fn fs_stroke(i: VOut) -> @location(0) vec4<f32> {
    let ip = vec2<i32>(floor(i.pos.xy));
    let g = textureLoad(b0, ip, 0).a;
    let s = textureLoad(a0, ip, 0).xy;
    var a = g;
    if (s.x > FAR * 0.5) {
        let d = distance(i.pos.xy, s);
        // d is measured to the nearest inside pixel center; the glyph edge sits about half a
        // pixel before it.
        a = max(a, clamp(u.v0.w - d + 1.0, 0.0, 1.0));
    }
    return vec4<f32>(0.0, 0.0, 0.0, a);
}

// a0 = alpha source.
@fragment
fn fs_blur(i: VOut) -> @location(0) vec4<f32> {
    let ip = vec2<i32>(floor(i.pos.xy));
    let dims = vec2<i32>(textureDimensions(a0));
    let dir = vec2<i32>(i32(u.v0.x), i32(u.v0.y));
    let sigma = max(u.v0.z, 0.3);
    let r = i32(u.v0.w);
    var sum = 0.0;
    var wsum = 0.0;
    for (var k = -r; k <= r; k = k + 1) {
        let q = ip + dir * k;
        let w = exp(-f32(k * k) / (2.0 * sigma * sigma));
        if (q.x >= 0 && q.y >= 0 && q.x < dims.x && q.y < dims.y) {
            sum = sum + w * textureLoad(a0, q, 0).a;
        }
        wsum = wsum + w;
    }
    return vec4<f32>(0.0, 0.0, 0.0, sum / wsum);
}

fn sd_round_box(p: vec2<f32>, h: vec2<f32>, r: f32) -> f32 {
    let rr = min(r, min(h.x, h.y));
    let q = abs(p) - h + vec2<f32>(rr);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rr;
}

fn over(top: vec4<f32>, bottom: vec4<f32>) -> vec4<f32> {
    return top + bottom * (1.0 - top.a);
}

// a0 = glyphs, a1 = outline alpha, a2 = blurred shadow alpha.
@fragment
fn fs_compose(i: VOut) -> @location(0) vec4<f32> {
    let p = i.pos.xy;
    let ip = vec2<i32>(floor(p));
    var o = vec4<f32>(0.0);
    if (u.v0.z > 0.5) {
        let c = 0.5 * (u.v4.xy + u.v4.zw);
        let h = 0.5 * (u.v4.zw - u.v4.xy);
        let a = clamp(0.5 - sd_round_box(p - c, h, u.v6.x), 0.0, 1.0) * u.v5.a;
        o = vec4<f32>(u.v5.rgb * a, a);
    }
    if (u.v0.y > 0.5) {
        let uv = (p - u.v3.xy) / u.v3.zw;
        let a = textureSampleLevel(a2, samp, uv, 0.0).a * u.v2.a;
        o = over(vec4<f32>(u.v2.rgb * a, a), o);
    }
    if (u.v0.x > 0.5) {
        let a = textureLoad(a1, ip, 0).a * u.v1.a;
        o = over(vec4<f32>(u.v1.rgb * a, a), o);
    }
    return over(textureLoad(a0, ip, 0), o);
}
