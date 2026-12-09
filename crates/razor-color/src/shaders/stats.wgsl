// Frame statistics for match color and auto color. Each 8x8 workgroup covers a 32x32 pixel
// tile (every thread a 4x4 block), sums Oklab moments and linear means into one partial record,
// and adds its local histograms (R, G, B, luma; 256 bins each) into the global histogram.

@group(0) @binding(0) var frame: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> partials: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> hist: array<atomic<u32>, 1024>;

var<workgroup> sums: array<array<vec4<f32>, 4>, 64>;
var<workgroup> lhist: array<atomic<u32>, 1024>;

fn bin(v: f32) -> u32 {
    return u32(clamp(v, 0.0, 1.0) * 255.0 + 0.5);
}

@compute @workgroup_size(8, 8, 1)
fn main(
    @builtin(local_invocation_index) li: u32,
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(num_workgroups) nwg: vec3<u32>,
) {
    for (var i = 0u; i < 16u; i = i + 1u) {
        atomicStore(&lhist[li * 16u + i], 0u);
    }
    workgroupBarrier();

    let dims = textureDimensions(frame);
    var s0 = vec4<f32>(0.0); // sum L, a, b, count
    var s1 = vec4<f32>(0.0); // sum L^2, a^2, b^2
    var s2 = vec4<f32>(0.0); // sum linear r, g, b
    var s3 = vec4<f32>(0.0); // near-neutral linear r, g, b, count
    for (var dy = 0u; dy < 4u; dy = dy + 1u) {
        for (var dx = 0u; dx < 4u; dx = dx + 1u) {
            let p = gid.xy * 4u + vec2<u32>(dx, dy);
            if (p.x >= dims.x || p.y >= dims.y) {
                continue;
            }
            let c = unpremul(textureLoad(frame, vec2<i32>(p), 0));
            if (c.a < 0.01) {
                continue;
            }
            let l = to_lin(c.rgb);
            let lab = oklab(l);
            s0 = s0 + vec4<f32>(lab, 1.0);
            s1 = s1 + vec4<f32>(lab * lab, 0.0);
            s2 = s2 + vec4<f32>(l, 0.0);
            let chroma = length(lab.yz);
            if (chroma < 0.08 && lab.x > 0.2 && lab.x < 0.97) {
                s3 = s3 + vec4<f32>(l, 1.0);
            }
            atomicAdd(&lhist[bin(c.r)], 1u);
            atomicAdd(&lhist[256u + bin(c.g)], 1u);
            atomicAdd(&lhist[512u + bin(c.b)], 1u);
            atomicAdd(&lhist[768u + bin(dot(c.rgb, LUMA))], 1u);
        }
    }
    sums[li][0] = s0;
    sums[li][1] = s1;
    sums[li][2] = s2;
    sums[li][3] = s3;
    workgroupBarrier();

    if (li == 0u) {
        var t0 = vec4<f32>(0.0);
        var t1 = vec4<f32>(0.0);
        var t2 = vec4<f32>(0.0);
        var t3 = vec4<f32>(0.0);
        for (var i = 0u; i < 64u; i = i + 1u) {
            t0 = t0 + sums[i][0];
            t1 = t1 + sums[i][1];
            t2 = t2 + sums[i][2];
            t3 = t3 + sums[i][3];
        }
        let w = (wg.y * nwg.x + wg.x) * 4u;
        partials[w] = t0;
        partials[w + 1u] = t1;
        partials[w + 2u] = t2;
        partials[w + 3u] = t3;
    }
    for (var i = 0u; i < 16u; i = i + 1u) {
        let k = li * 16u + i;
        let v = atomicLoad(&lhist[k]);
        if (v > 0u) {
            atomicAdd(&hist[k], v);
        }
    }
}
