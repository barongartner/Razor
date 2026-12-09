
// ---- gen.wgsl: generators. They read no input; everything comes from the uniforms.

// Animated mesh gradient. P0..P3 = colors A..D in OKLab, P4 = (time, aspect, seed, softness).
@fragment
fn fs_mesh(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = uv_at(pos);
    let t = P(4).x;
    let asp = P(4).y;
    let seed = u32(P(4).z) * 7919u;
    var p = vec2<f32>(uv.x * asp, uv.y);
    // Slow domain warp so the blend lines curve and breathe.
    p += (vec2<f32>(vnoise(p * 1.3 + vec2<f32>(t * 0.11, 0.0), seed), vnoise(p * 1.3 + vec2<f32>(4.7, -t * 0.09), seed + 1u)) - 0.5) * 0.45;
    let sigma = 0.16 * P(4).w;
    var lab = vec3<f32>(0.0);
    var ws = 0.0;
    for (var i = 0; i < 6; i++) {
        let fi = f32(i);
        let h1 = hash3(u32(i), seed, 1u);
        let h2 = hash3(u32(i), seed, 2u);
        let h3 = hash3(u32(i), seed, 3u);
        let h4 = hash3(u32(i), seed, 4u);
        let a = vec2<f32>(asp * (0.5 + 0.42 * sin(t * (0.21 + 0.17 * h1) + h2 * TAU)), 0.5 + 0.45 * cos(t * (0.16 + 0.15 * h3) + h4 * TAU + fi));
        let d = p - a;
        let w = exp(-dot(d, d) / (2.0 * sigma * sigma)) + 1e-6;
        let ci = i32(fi) % 4;
        var col = P(0).rgb;
        if (ci == 1) {
            col = P(1).rgb;
        } else if (ci == 2) {
            col = P(2).rgb;
        } else if (ci == 3) {
            col = P(3).rgb;
        }
        lab += col * w;
        ws += w;
    }
    let rgb = to_srgb(max(oklab_inv(lab / ws), vec3<f32>(0.0)));
    return vec4<f32>(rgb + dither(pos.xy), 1.0);
}

// Film grain overlay. P0 = (frame, amount, grain size px, transparent), P1 = (dust, flicker, seed, scale).
@fragment
fn fs_grain(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy;
    let fr = u32(P(0).x);
    let seed = u32(P(1).z) * 7919u;
    let sc = max(P(1).w, 0.05);
    let z = fr * 7u + seed;
    let size = max(P(0).z, 0.5);
    // Grain: triangular per-cell noise, smoothed for sizes above a pixel.
    var g = 0.0;
    if (size <= 1.25) {
        let ix = u32(px.x);
        let iy = u32(px.y);
        g = hash3(ix, iy, z) + hash3(ix, iy, z + 1u) - 1.0;
    } else {
        let q = px / size;
        g = (vnoise(q, z) + vnoise(q * 1.7 + vec2<f32>(3.1, 1.7), z + 1u)) - 1.0;
        g *= 1.6;
    }
    var v = g * 0.22 * P(0).y;
    // Flicker: the whole frame breathes a little.
    v += (hash3(fr, seed, 77u) - 0.5) * 0.06 * P(1).y;
    let dust = P(1).x;
    // Dust specks: sparse dark or bright dots, a new set every frame.
    let cs = 110.0 * sc;
    let cell = floor(px / cs);
    let cx = u32(cell.x);
    let cy = u32(cell.y);
    if (hash3(cx, cy, z + 3u) < dust * 0.05) {
        let ctr = (cell + vec2<f32>(hash3(cx, cy, z + 4u), hash3(cy, cx, z + 5u))) * cs;
        let rad = (1.0 + 3.0 * hash3(cx, cy, z + 6u)) * sc;
        let d = length(px - ctr);
        let cov = clamp(rad - d + 0.5, 0.0, 1.0);
        v += select(-0.6, 0.45, hash3(cx, cy, z + 7u) < 0.3) * cov;
    }
    // A hair now and then: a thin arc.
    if (hash3(fr, seed, 11u) < dust * 0.25) {
        let sz = out_size();
        let hc = vec2<f32>(hash3(fr, seed, 12u), hash3(fr, seed, 13u)) * sz;
        let hr = (25.0 + 60.0 * hash3(fr, seed, 14u)) * sc;
        let d = abs(length(px - hc) - hr);
        let ang = atan2(px.y - hc.y, px.x - hc.x);
        let arc = step(abs(ang - (hash3(fr, seed, 15u) * TAU - PI)), 1.2);
        v -= clamp(0.9 * sc - d + 0.5, 0.0, 1.0) * arc * 0.55;
    }
    // Vertical scratch that holds its column for a few frames and breaks up along its length.
    let sf = fr / 4u;
    if (hash3(sf, seed, 21u) < dust * 0.5) {
        let x0 = hash3(sf, seed, 22u) * out_size().x + (hash3(fr, seed, 23u) - 0.5) * 6.0 * sc;
        let d = abs(px.x - x0);
        let broken = step(0.35, vnoise(vec2<f32>(px.y / (90.0 * sc), f32(fr)), seed + 24u));
        v += clamp(0.8 * sc - d + 0.5, 0.0, 1.0) * broken * 0.35;
    }
    if (P(0).w > 0.5) {
        let a = clamp(abs(v) * 1.8, 0.0, 1.0);
        return select(vec4<f32>(0.0, 0.0, 0.0, a), vec4<f32>(a, a, a, a), v > 0.0);
    }
    let gray = clamp(0.5 + v, 0.0, 1.0);
    return vec4<f32>(vec3<f32>(gray), 1.0);
}

// Bokeh. P0 = (time, size px, density 0..1, seed), P1 = color A linear, P2 = color B linear,
// P3 = background straight sRGB, P4 = (transparent, scale, speed, unused).
@fragment
fn fs_bokeh(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy;
    let t = P(0).x;
    let size = max(P(0).y, 2.0);
    let dens = P(0).z;
    let seed = u32(P(0).w) * 7919u;
    let sc = P(4).y;
    let spd = P(4).z;
    var acc = vec3<f32>(0.0);
    for (var l = 0; l < 3; l++) {
        var lsz = size;
        var gain = 0.9;
        if (l == 0) {
            lsz = size * 0.32;
            gain = 0.32;
        } else if (l == 1) {
            lsz = size * 0.58;
            gain = 0.55;
        }
        let cs = lsz * 1.7;
        let fl = f32(l);
        let q = px + vec2<f32>(sin(t * 0.25 + fl * 1.7) * lsz * 0.35, t * (18.0 + 22.0 * fl) * sc * spd);
        let cell = floor(q / cs);
        // A particle stays within 0.85 + 0.31 of its cell, so only the cell and its three
        // neighbours on the pixel's side can reach this pixel.
        let side = select(vec2<f32>(-1.0), vec2<f32>(1.0), fract(q / cs) >= vec2<f32>(0.5));
        let ls = seed + u32(l) * 101u;
        let soft_k = 0.06 + 0.22 * (2.0 - fl) / 2.0;
        for (var dy = 0; dy <= 1; dy++) {
            for (var dx = 0; dx <= 1; dx++) {
                let id = cell + vec2<f32>(f32(dx), f32(dy)) * side;
                let ix = bitcast<u32>(i32(id.x));
                let iy = bitcast<u32>(i32(id.y));
                if (hash3(ix, iy, ls) > dens * 0.55) {
                    continue;
                }
                let ctr = (id + 0.15 + 0.7 * vec2<f32>(hash3(ix, iy, ls + 1u), hash3(iy, ix, ls + 2u))) * cs;
                let rad = lsz * 0.5 * (0.55 + 0.45 * hash3(ix, iy, ls + 3u));
                let d = length(q - ctr);
                let soft = rad * soft_k + 0.75;
                let disk = 1.0 - smoothstep(rad - soft, rad, d);
                let rim = mix(0.7, 1.2, smoothstep(rad * 0.45, rad, d));
                let tw = 0.72 + 0.28 * sin(t * (0.7 + 1.6 * hash3(ix, iy, ls + 4u)) + hash3(ix, iy, ls + 5u) * TAU);
                let col = mix(P(1).rgb, P(2).rgb, hash3(ix, iy, ls + 6u)) * (0.35 + 0.65 * hash3(ix, iy, ls + 7u)) * gain;
                acc += col * disk * rim * tw;
            }
        }
    }
    if (P(4).x > 0.5) {
        let a = clamp(max(acc.r, max(acc.g, acc.b)), 0.0, 1.0);
        return srgb_pm(vec4<f32>(min(acc, vec3<f32>(a)), a));
    }
    let uv = uv_at(pos);
    let vig = 1.0 + 0.5 * (1.0 - smoothstep(0.0, 0.8, length((uv - 0.5) * vec2<f32>(1.0, 0.8))));
    let bg = to_lin(P(3).rgb) * vig;
    return vec4<f32>(to_srgb(bg + acc) + dither(pos.xy), 1.0);
}

// Grid backgrounds. P0 = (spacing px, line width px, style 0 grid 1 lines 2 dots 3 perspective, glow),
// P1 = line color linear, P2 = background linear, P3 = (scroll px, angle rad, scale, unused).
@fragment
fn fs_grid(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy;
    let sz = out_size();
    let sp = max(P(0).x, 2.0);
    let th = max(P(0).y, 0.5);
    let style = i32(P(0).z + 0.5);
    let sc = max(P(3).z, 0.05);
    let scroll = P(3).x;
    // Perspective floor coordinates, computed for every pixel so the derivatives below stay
    // in uniform control flow.
    let hy = sz.y * 0.42;
    let dy = max(px.y - hy, 1.0);
    let camh = sz.y * 0.35;
    let fx = (px.x - sz.x * 0.5) / dy * camh / sp;
    let fz = (camh * sz.y * 0.5 / dy + scroll) / sp;
    let wx = fwidth(fx);
    let wz = fwidth(fz);
    let gx = abs(fract(fx + 0.5) - 0.5);
    let gz = abs(fract(fz + 0.5) - 0.5);
    var cov = 0.0;
    var glow = 0.0;
    if (style == 3) {
        let lw = th * 0.5;
        let cx = clamp(lw - gx / max(wx, 1e-5) + 0.5, 0.0, 1.0);
        let cz = clamp(lw - gz / max(wz, 1e-5) + 0.5, 0.0, 1.0);
        let below = step(hy, px.y);
        let fade = smoothstep(0.0, sz.y * 0.3, px.y - hy);
        cov = max(cx, cz) * below * fade;
        let gd = min(gx / max(wx, 1e-5), gz / max(wz, 1e-5));
        glow = exp(-gd / (th * 1.5 + 2.0)) * below * fade;
        // Horizon glow above and along the line.
        let ah = abs(px.y - hy);
        glow += exp(-ah / (sz.y * 0.06)) * 0.8 + exp(-max(hy - px.y, 0.0) / (sz.y * 0.25)) * 0.25 * (1.0 - below);
    } else {
        let v = rot2(px - sz * 0.5, -P(3).y) + vec2<f32>(0.0, scroll);
        let g = abs(fract(v / sp + 0.5) - 0.5) * sp;
        var d = min(g.x, g.y);
        if (style == 1) {
            d = g.y;
        } else if (style == 2) {
            d = length(g) - th;
        }
        if (style == 2) {
            cov = clamp(0.5 - d, 0.0, 1.0);
            glow = exp(-max(d, 0.0) / (th * 1.2 + 2.0 * sc));
        } else {
            cov = clamp(th * 0.5 - d + 0.5, 0.0, 1.0);
            glow = exp(-max(d - th * 0.5, 0.0) / (th * 1.5 + 2.5 * sc));
        }
    }
    let uv = uv_at(pos);
    let vig = 1.0 - 0.35 * smoothstep(0.3, 0.9, length((uv - 0.5) * vec2<f32>(1.0, 0.9)));
    let col = P(2).rgb * vig * (1.0 - cov) + P(1).rgb * cov + P(1).rgb * glow * 0.45 * P(0).w;
    return vec4<f32>(to_srgb(col) + dither(pos.xy), 1.0);
}
