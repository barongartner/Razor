// Scopes, step 1: every sampled frame pixel adds one count to the bins it lands in.
// Counts layout: waveform / parade / vectorscope use out_w x out_h bins (row major); the
// histogram uses 4 x 256 bins (R, G, B, luma) plus one slot (1024) for the tallest bin.

struct SP {
    // frame width, frame height, out width, out height
    a: vec4<f32>,
    // sample step in x, intensity, kind, vectorscope scale (px per unit of chroma)
    b: vec4<f32>,
    // waveform value at the bottom row, at the top row, sample step in y
    c: vec4<f32>,
};

@group(0) @binding(0) var frame: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> counts: array<atomic<u32>>;
@group(0) @binding(2) var<uniform> u: SP;

// Display value of the sampled pixel, or a < 0 when this invocation is off the frame.
fn sample_at(gid: vec3<u32>) -> vec4<f32> {
    let p = gid.xy * vec2<u32>(u32(u.b.x), u32(max(u.c.z, 1.0)));
    if (p.x >= u32(u.a.x) || p.y >= u32(u.a.y)) {
        return vec4<f32>(0.0, 0.0, 0.0, -1.0);
    }
    let c = unpremul(textureLoad(frame, vec2<i32>(p), 0));
    return vec4<f32>(c.rgb, f32(p.x));
}

fn row_of(v: f32) -> u32 {
    let oh = u.a.w;
    let t = (v - u.c.x) / (u.c.y - u.c.x);
    return u32(clamp((1.0 - t) * (oh - 1.0) + 0.5, 0.0, oh - 1.0));
}

@compute @workgroup_size(16, 16, 1)
fn cs_wave(@builtin(global_invocation_id) gid: vec3<u32>) {
    let s = sample_at(gid);
    if (s.a < 0.0) {
        return;
    }
    let ow = u32(u.a.z);
    // Integer math: a float divide lands 15 * 512 / 960 at 7.9999 and puts the column in the
    // wrong bin, which shows as stripes.
    let col = min(u32(s.a) * ow / u32(u.a.x), ow - 1u);
    atomicAdd(&counts[row_of(dot(s.rgb, LUMA)) * ow + col], 1u);
}

@compute @workgroup_size(16, 16, 1)
fn cs_parade(@builtin(global_invocation_id) gid: vec3<u32>) {
    let s = sample_at(gid);
    if (s.a < 0.0) {
        return;
    }
    let ow = u32(u.a.z);
    let sw = ow / 3u;
    let col = min(u32(s.a) * sw / u32(u.a.x), sw - 1u);
    atomicAdd(&counts[row_of(s.r) * ow + col], 1u);
    atomicAdd(&counts[row_of(s.g) * ow + sw + col], 1u);
    atomicAdd(&counts[row_of(s.b) * ow + 2u * sw + col], 1u);
}

@compute @workgroup_size(16, 16, 1)
fn cs_vector(@builtin(global_invocation_id) gid: vec3<u32>) {
    let s = sample_at(gid);
    if (s.a < 0.0) {
        return;
    }
    let y = dot(s.rgb, LUMA);
    let cb = (s.b - y) / 1.8556;
    let cr = (s.r - y) / 1.5748;
    let x = u.a.z * 0.5 + cb * u.b.w;
    let yy = u.a.w * 0.5 - cr * u.b.w;
    if (x < 0.0 || yy < 0.0 || x >= u.a.z || yy >= u.a.w) {
        return;
    }
    atomicAdd(&counts[u32(yy) * u32(u.a.z) + u32(x)], 1u);
}

fn hbin(v: f32) -> u32 {
    return u32(clamp(v, 0.0, 1.0) * 255.0 + 0.5);
}

@compute @workgroup_size(16, 16, 1)
fn cs_hist(@builtin(global_invocation_id) gid: vec3<u32>) {
    let s = sample_at(gid);
    if (s.a < 0.0) {
        return;
    }
    atomicAdd(&counts[hbin(s.r)], 1u);
    atomicAdd(&counts[256u + hbin(s.g)], 1u);
    atomicAdd(&counts[512u + hbin(s.b)], 1u);
    atomicAdd(&counts[768u + hbin(dot(s.rgb, LUMA))], 1u);
}

// Tallest bin, ignoring the clipped end bins so a blown sky doesn't flatten everything else.
@compute @workgroup_size(256, 1, 1)
fn cs_hist_max(@builtin(local_invocation_index) li: u32) {
    if (li == 0u || li == 255u) {
        return;
    }
    var m = 0u;
    for (var ch = 0u; ch < 4u; ch = ch + 1u) {
        m = max(m, atomicLoad(&counts[ch * 256u + li]));
    }
    atomicMax(&counts[1024u], m);
}
