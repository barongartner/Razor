// razor.color.vignette: darken or lighten toward the frame edges.

struct P {
    // amount (-1..1), midpoint (0..1), roundness (-1..1), feather (0..1)
    a: vec4<f32>,
    // width, height
    b: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u: P;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = load_src(in.pos);
    let uv = in.pos.xy / u.b.xy;
    let q = abs(uv - vec2<f32>(0.5)) * 2.0;
    let ar = u.b.x / u.b.y;
    let r = u.a.z;
    var d: f32;
    if (r >= 0.0) {
        // Oval matching the frame, blended toward a true circle. Both reach 1 at the corners.
        let circ = q * vec2<f32>(ar, 1.0) * (1.41421356 / length(vec2<f32>(ar, 1.0)));
        d = length(mix(q, circ, r)) / 1.41421356;
    } else {
        // Rounded rectangle: a superellipse that squares up as roundness goes to -100.
        let n = 2.0 + (-r) * 8.0;
        d = pow(pow(q.x, n) + pow(q.y, n), 1.0 / n) / pow(2.0, 1.0 / n);
    }
    let mid = 0.3 + 0.75 * u.a.y;
    let w = max(u.a.w * 0.5, 0.002);
    let v = smoothstep(mid - w, mid + w, d);
    var l = to_lin(c.rgb);
    if (u.a.x < 0.0) {
        l = l * (1.0 + u.a.x * v);
    } else {
        l = mix(l, vec3<f32>(1.0), u.a.x * v);
    }
    return finish(to_disp(l), c.a);
}
