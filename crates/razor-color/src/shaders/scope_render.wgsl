// Scopes, step 2: turn the counts into an image with a graticule.

struct SP {
    // frame width, frame height, out width, out height
    a: vec4<f32>,
    // sample step in x, intensity, kind, vectorscope scale (px per unit of chroma)
    b: vec4<f32>,
    // waveform value at the bottom row, at the top row, sample step in y
    c: vec4<f32>,
};

@group(0) @binding(0) var<storage, read> counts: array<u32>;
@group(0) @binding(1) var<uniform> u: SP;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    var o: VsOut;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return o;
}

const BG: vec3<f32> = vec3<f32>(0.035, 0.037, 0.042);
const GRID: vec3<f32> = vec3<f32>(0.62, 0.52, 0.28);

// Coverage of a 1 px line at distance d (px).
fn line(d: f32) -> f32 {
    return 1.0 - smoothstep(0.35, 1.1, abs(d));
}

fn value_row(v: f32) -> f32 {
    let t = (v - u.c.x) / (u.c.y - u.c.x);
    return (1.0 - t) * (u.a.w - 1.0) + 0.5;
}

fn value_grid(py: f32) -> f32 {
    var g = 0.0;
    for (var i = 0; i <= 10; i = i + 1) {
        let strong = (i % 5) == 0;
        g = max(g, line(py - value_row(f32(i) / 10.0)) * select(0.16, 0.38, strong));
    }
    return g;
}

fn count_at(x: u32, y: u32) -> f32 {
    return f32(counts[y * u32(u.a.z) + x]);
}

fn trace_intensity(c: f32) -> f32 {
    return 1.0 - exp(-c * u.b.y);
}

// Output column `x` of a `bins`-wide strip gathers a varying number of sampled frame columns
// (960 into 512 alternates 1 and 2). Scale its counts to the average so the trace has no stripes.
// Same integer math as the accumulate pass.
fn ceil_div(a: u32, b: u32) -> u32 {
    return (a + b - 1u) / b;
}

fn column_weight(x: f32, bins: f32) -> f32 {
    let fw = u32(u.a.x);
    let d = u32(u.b.x) * u32(bins);
    let xi = u32(x);
    let n = f32(ceil_div((xi + 1u) * fw, d) - ceil_div(xi * fw, d));
    let per = u.a.x / (bins * u.b.x);
    return select(per / n, 0.0, n < 0.5);
}

fn waveform(p: vec2<f32>) -> vec3<f32> {
    let i = trace_intensity(count_at(u32(p.x), u32(p.y)) * column_weight(floor(p.x), u.a.z));
    var col = BG + vec3<f32>(0.42, 0.9, 0.52) * i + vec3<f32>(0.45) * i * i;
    return mix(col, GRID, value_grid(p.y));
}

fn parade(p: vec2<f32>) -> vec3<f32> {
    let sw = floor(u.a.z / 3.0);
    let k = min(floor(p.x / sw), 2.0);
    var tint = vec3<f32>(1.0, 0.32, 0.28);
    if (k == 1.0) {
        tint = vec3<f32>(0.3, 1.0, 0.38);
    } else if (k == 2.0) {
        tint = vec3<f32>(0.36, 0.55, 1.0);
    }
    var col = BG;
    if (p.x < sw * 3.0) {
        let i = trace_intensity(count_at(u32(p.x), u32(p.y)) * column_weight(floor(p.x) - k * sw, sw));
        col = BG + tint * i * 0.95 + vec3<f32>(0.35) * i * i;
    }
    col = mix(col, GRID, value_grid(p.y));
    let sep = max(line(p.x - sw), line(p.x - 2.0 * sw));
    return mix(col, vec3<f32>(0.3), sep * 0.8);
}

fn ycc_to_pos(cb: f32, cr: f32) -> vec2<f32> {
    return vec2<f32>(u.a.z * 0.5 + cb * u.b.w, u.a.w * 0.5 - cr * u.b.w);
}

fn target_box(p: vec2<f32>, rgb: vec3<f32>, hs: f32) -> f32 {
    let y = dot(rgb, LUMA);
    let t = ycc_to_pos((rgb.b - y) / 1.8556, (rgb.r - y) / 1.5748);
    let d = abs(p - t);
    if (d.x > hs + 1.0 || d.y > hs + 1.0) {
        return 0.0;
    }
    return max(line(d.x - hs) * step(d.y, hs + 0.5), line(d.y - hs) * step(d.x, hs + 0.5));
}

fn vectorscope(p: vec2<f32>) -> vec3<f32> {
    let center = vec2<f32>(u.a.z, u.a.w) * 0.5;
    let rim = min(u.a.z, u.a.w) * 0.47;
    let d = p - center;
    let r = length(d);
    var col = BG;
    if (r <= rim + 1.0) {
        col = vec3<f32>(0.055, 0.058, 0.066);
    }
    // Graticule: rim, crosshair, skin tone line, 75% and 100% targets.
    var g = line(r - rim) * 0.5;
    g = max(g, max(line(d.x), line(d.y)) * 0.12 * step(r, rim));
    let skin = vec2<f32>(cos(radians(123.0)), -sin(radians(123.0)));
    let along = dot(d, skin);
    if (along > 0.0 && along < rim) {
        g = max(g, line(d.x * skin.y - d.y * skin.x) * 0.45);
    }
    let hs = max(3.0, min(u.a.z, u.a.w) / 90.0);
    var bars = array<vec3<f32>, 6>(
        vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(1.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
        vec3<f32>(0.0, 1.0, 1.0), vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 1.0));
    for (var i = 0; i < 6; i = i + 1) {
        g = max(g, target_box(p, bars[i] * 0.75, hs) * 0.55);
        g = max(g, target_box(p, bars[i], hs * 0.6) * 0.3);
    }
    // Trace, colored by where it sits (the hue it measures).
    let c = count_at(u32(p.x), u32(p.y));
    let i = clamp(log2(1.0 + c) / log2(1.0 + u.b.y), 0.0, 1.0);
    let cb = d.x / u.b.w;
    let cr = -d.y / u.b.w;
    let hue = clamp(vec3<f32>(0.55 + 1.5748 * cr, 0.55 - 0.1873 * cb - 0.4681 * cr, 0.55 + 1.8556 * cb), vec3<f32>(0.0), vec3<f32>(1.0));
    let trace = mix(hue, vec3<f32>(1.0), 0.45) * i * 1.1;
    col = mix(col, GRID, g);
    return col + trace;
}

fn histogram(p: vec2<f32>) -> vec3<f32> {
    let b = min(u32(p.x / u.a.z * 256.0), 255u);
    let mx = max(f32(counts[1024u]), 1.0);
    let f = 1.0 - (p.y + 0.5) / u.a.w;
    let h = vec4<f32>(f32(counts[b]), f32(counts[256u + b]), f32(counts[512u + b]), f32(counts[768u + b])) / mx * 0.94;
    var col = BG;
    for (var i = 1; i < 4; i = i + 1) {
        col = mix(col, GRID, line(p.x - u.a.z * f32(i) / 4.0) * 0.18);
    }
    let fill = step(vec3<f32>(f), min(h.xyz, vec3<f32>(1.0)));
    // Dim enough that all three overlapping read as gray, so the luma outline stands out.
    col = col + vec3<f32>(0.82, 0.16, 0.14) * fill.x * 0.5 + vec3<f32>(0.14, 0.75, 0.2) * fill.y * 0.5 + vec3<f32>(0.18, 0.32, 0.95) * fill.z * 0.5;
    // Luma as a light outline over the colors.
    let lum_top = (1.0 - min(h.w, 1.0)) * u.a.w;
    col = mix(col, vec3<f32>(0.92), line(p.y - lum_top) * 0.85);
    return min(col, vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = floor(in.pos.xy) + vec2<f32>(0.5);
    let kind = u32(u.b.z);
    var col: vec3<f32>;
    switch kind {
        case 0u: { col = waveform(p); }
        case 1u: { col = parade(p); }
        case 2u: { col = vectorscope(p); }
        default: { col = histogram(p); }
    }
    return vec4<f32>(min(col, vec3<f32>(1.0)), 1.0);
}
