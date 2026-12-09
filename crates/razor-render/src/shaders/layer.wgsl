// Draws one layer: a textured quad placed by an affine map from item coordinates to output
// pixels, with crop, flip, antialiased edges, opacity and a blend mode.
// fs_over uses hardware premultiplied "over"; fs_blend reads a snapshot of the destination and
// implements every mode in razor_core's BLEND_MODES.

struct LayerU {
    // a, b, c, d of px = [a b; c d] * uv + (e, f)
    m0: vec4<f32>,
    // e, f, out_w, out_h
    m1: vec4<f32>,
    // drawn region in item coordinates (u0, v0, u1, v1), already widened for antialiasing
    quad: vec4<f32>,
    // visible region: edges get antialiased against it
    vis: vec4<f32>,
    // where the texture region sits in the item frame (content space, before flips)
    src_rect: vec4<f32>,
    // the region of the texture that is shown
    src_uv: vec4<f32>,
    // opacity, blend mode index, flip_h, flip_v
    p: vec4<f32>,
    // minification (source texels per output pixel), texel width, texel height, unused
    p2: vec4<f32>,
    // fs_over_bg: the premultiplied background the target was just cleared to
    bg: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: LayerU;
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;
@group(2) @binding(0) var dst: texture_2d<f32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var o: VOut;
    let fx = f32(i & 1u);
    let fy = f32((i >> 1u) & 1u);
    let uv = vec2<f32>(mix(u.quad.x, u.quad.z, fx), mix(u.quad.y, u.quad.w, fy));
    let px = vec2<f32>(u.m0.x * uv.x + u.m0.y * uv.y + u.m1.x, u.m0.z * uv.x + u.m0.w * uv.y + u.m1.y);
    o.pos = vec4<f32>(px.x / u.m1.z * 2.0 - 1.0, 1.0 - px.y / u.m1.w * 2.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}

fn sample_src(uv: vec2<f32>) -> vec4<f32> {
    var c = uv;
    if (u.p.z > 0.5) {
        c.x = 1.0 - c.x;
    }
    if (u.p.w > 0.5) {
        c.y = 1.0 - c.y;
    }
    let r = u.src_rect;
    let k = (c - r.xy) / max(r.zw - r.xy, vec2<f32>(1e-9));
    let t = mix(u.src_uv.xy, u.src_uv.zw, k);
    let m = u.p2.x;
    if (m > 1.5) {
        // Shrinking a lot: average a 2x2 grid of bilinear taps spread over the footprint.
        let o = 0.25 * m * u.p2.yz;
        return 0.25 * (textureSampleLevel(src, samp, t + vec2<f32>(-o.x, -o.y), 0.0)
            + textureSampleLevel(src, samp, t + vec2<f32>(o.x, -o.y), 0.0)
            + textureSampleLevel(src, samp, t + vec2<f32>(-o.x, o.y), 0.0)
            + textureSampleLevel(src, samp, t + vec2<f32>(o.x, o.y), 0.0));
    }
    return textureSampleLevel(src, samp, t, 0.0);
}

fn coverage(uv: vec2<f32>) -> f32 {
    let fw = max(fwidth(uv), vec2<f32>(1e-7));
    let dx = min(uv.x - u.vis.x, u.vis.z - uv.x) / fw.x;
    let dy = min(uv.y - u.vis.y, u.vis.w - uv.y) / fw.y;
    return clamp(min(dx, dy) + 0.5, 0.0, 1.0);
}

fn layer_color(uv: vec2<f32>) -> vec4<f32> {
    let cov = coverage(uv);
    return sample_src(uv) * (u.p.x * cov);
}

@fragment
fn fs_over(i: VOut) -> @location(0) vec4<f32> {
    return layer_color(i.uv);
}

// First layer covering a freshly cleared frame: "over" the known background color, written
// without blending, so the GPU never reads the frame back (saves a full-frame read).
@fragment
fn fs_over_bg(i: VOut) -> @location(0) vec4<f32> {
    let c = layer_color(i.uv);
    return c + u.bg * (1.0 - c.a);
}

fn soft_light(cb: f32, cs: f32) -> f32 {
    if (cs <= 0.5) {
        return cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
    }
    var d: f32;
    if (cb <= 0.25) {
        d = ((16.0 * cb - 12.0) * cb + 4.0) * cb;
    } else {
        d = sqrt(cb);
    }
    return cb + (2.0 * cs - 1.0) * (d - cb);
}

fn hard_light(cb: f32, cs: f32) -> f32 {
    if (cs <= 0.5) {
        return cb * 2.0 * cs;
    }
    let s = 2.0 * cs - 1.0;
    return cb + s - cb * s;
}

fn dodge(cb: f32, cs: f32) -> f32 {
    if (cb <= 0.0) {
        return 0.0;
    }
    if (cs >= 1.0) {
        return 1.0;
    }
    return min(1.0, cb / (1.0 - cs));
}

fn burn(cb: f32, cs: f32) -> f32 {
    if (cb >= 1.0) {
        return 1.0;
    }
    if (cs <= 0.0) {
        return 0.0;
    }
    return 1.0 - min(1.0, (1.0 - cb) / cs);
}

fn blend_ch(mode: i32, cb: f32, cs: f32) -> f32 {
    switch (mode) {
        case 1: { return cb + cs; }
        case 2: { return cb * cs; }
        case 3: { return cb + cs - cb * cs; }
        case 4: { return hard_light(cs, cb); }
        case 5: { return soft_light(clamp(cb, 0.0, 1.0), clamp(cs, 0.0, 1.0)); }
        case 6: { return hard_light(cb, cs); }
        case 7: { return min(cb, cs); }
        case 8: { return max(cb, cs); }
        case 9: { return abs(cb - cs); }
        case 10: { return dodge(cb, cs); }
        case 11: { return burn(cb, cs); }
        default: { return cs; }
    }
}

// W3C separable compositing on premultiplied colors.
fn composite(d: vec4<f32>, s: vec4<f32>, mode: i32) -> vec4<f32> {
    let ab = d.a;
    let as_ = s.a;
    if (as_ <= 0.0) {
        return d;
    }
    let cb = select(vec3<f32>(0.0), d.rgb / ab, ab > 0.0);
    let cs = s.rgb / as_;
    let b = vec3<f32>(blend_ch(mode, cb.r, cs.r), blend_ch(mode, cb.g, cs.g), blend_ch(mode, cb.b, cs.b));
    let co = as_ * (1.0 - ab) * cs + as_ * ab * b + (1.0 - as_) * d.rgb;
    return vec4<f32>(co, as_ + ab * (1.0 - as_));
}

@fragment
fn fs_blend(i: VOut) -> @location(0) vec4<f32> {
    let d = textureLoad(dst, vec2<i32>(floor(i.pos.xy)), 0);
    return composite(d, layer_color(i.uv), i32(u.p.y + 0.5));
}
