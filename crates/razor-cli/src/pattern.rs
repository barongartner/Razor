//! `razor-cli test-frame`: a clear plus one fragment shader, read back and saved as PNG. It
//! proves a GPU works headless without needing a project. `expected` is the same pattern on
//! the CPU, so tests can check the GPU's pixels.
//!
//! Layout (uv from the top left): a 2% border shows the clear color. Inside it, the top 60%
//! is seven 75% color bars, the next 20% a black to white ramp, the bottom 20% dark gray with
//! a white ellipse in the middle.

use crate::frame::{FrameTex, FRAME_FORMAT};
use crate::gpu::GpuCtx;

pub const CLEAR: [f32; 4] = [0.05, 0.05, 0.08, 1.0];
const BORDER: f32 = 0.02;
const BARS: [[f32; 3]; 7] = [
    [0.75, 0.75, 0.75],
    [0.75, 0.75, 0.0],
    [0.0, 0.75, 0.75],
    [0.0, 0.75, 0.0],
    [0.75, 0.0, 0.75],
    [0.75, 0.0, 0.0],
    [0.0, 0.0, 0.75],
];

/// The color at uv (pixel centers are `(x + 0.5) / w`). None is the border (clear color).
pub fn expected(u: f32, v: f32) -> Option<[f32; 3]> {
    if u < BORDER || u > 1.0 - BORDER || v < BORDER || v > 1.0 - BORDER {
        return None;
    }
    let (x, y) = ((u - BORDER) / (1.0 - 2.0 * BORDER), (v - BORDER) / (1.0 - 2.0 * BORDER));
    if y < 0.6 {
        let i = ((x * 7.0).floor() as i32).clamp(0, 6) as usize;
        return Some(BARS[i]);
    }
    if y < 0.8 {
        return Some([x, x, x]);
    }
    let (dx, dy) = ((x - 0.5) / 0.05, (y - 0.9) / 0.07);
    Some(if dx * dx + dy * dy < 1.0 { [1.0, 1.0, 1.0] } else { [0.1, 0.1, 0.1] })
}

const SHADER: &str = r#"
struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VOut {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    var o: VOut;
    o.pos = vec4<f32>(x, y, 0.0, 1.0);
    o.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    return o;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let b = 0.02;
    let uv = i.uv;
    if (uv.x < b || uv.x > 1.0 - b || uv.y < b || uv.y > 1.0 - b) {
        discard;
    }
    let p = (uv - vec2<f32>(b, b)) / (1.0 - 2.0 * b);
    if (p.y < 0.6) {
        var bars = array<vec3<f32>, 7>(
            vec3<f32>(0.75, 0.75, 0.75),
            vec3<f32>(0.75, 0.75, 0.0),
            vec3<f32>(0.0, 0.75, 0.75),
            vec3<f32>(0.0, 0.75, 0.0),
            vec3<f32>(0.75, 0.0, 0.75),
            vec3<f32>(0.75, 0.0, 0.0),
            vec3<f32>(0.0, 0.0, 0.75),
        );
        let idx = u32(clamp(floor(p.x * 7.0), 0.0, 6.0));
        return vec4<f32>(bars[idx], 1.0);
    }
    if (p.y < 0.8) {
        return vec4<f32>(p.x, p.x, p.x, 1.0);
    }
    let d = (p - vec2<f32>(0.5, 0.9)) / vec2<f32>(0.05, 0.07);
    if (dot(d, d) < 1.0) {
        return vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }
    return vec4<f32>(0.1, 0.1, 0.1, 1.0);
}
"#;

/// Clear `target` and draw the pattern into it. Submits; doesn't wait.
pub fn draw(gpu: &GpuCtx, target: &FrameTex) {
    let d = &gpu.device;
    let module = d.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("test pattern"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("test pattern"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("test pattern"),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: FRAME_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let mut enc = d.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("test pattern") });
    {
        let [r, g, b, a] = CLEAR.map(|v| v as f64);
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("test pattern"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }
    gpu.queue.submit([enc.finish()]);
}

/// Compare a read-back RGBA8 pattern frame against `expected` at a grid of sample points that
/// sit well inside each region. Returns the mismatches (empty when the GPU got it right).
pub fn check(rgba: &[u8], w: u32, h: u32) -> Vec<String> {
    let mut bad = Vec::new();
    let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let mut probe = |x: u32, y: u32| {
        let (u, v) = ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
        let want = match expected(u, v) {
            Some(c) => [to8(c[0]), to8(c[1]), to8(c[2]), 255],
            None => [to8(CLEAR[0]), to8(CLEAR[1]), to8(CLEAR[2]), 255],
        };
        let got = crate::frame::pixel(rgba, w, x, y);
        if got.iter().zip(want.iter()).any(|(a, b)| (*a as i32 - *b as i32).abs() > 2) {
            bad.push(format!("({x},{y}) got {got:?} want {want:?}"));
        }
    };
    let inner = |f: f32, n: u32| ((BORDER + f * (1.0 - 2.0 * BORDER)) * n as f32) as u32;
    probe(1, 1);
    probe(w - 2, h - 2);
    for i in 0..7 {
        probe(inner((i as f32 + 0.5) / 7.0, w), inner(0.3, h));
    }
    for f in [0.1, 0.5, 0.9] {
        probe(inner(f, w), inner(0.7, h));
    }
    probe(inner(0.5, w), inner(0.9, h));
    probe(inner(0.1, w), inner(0.9, h));
    bad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions() {
        assert_eq!(expected(0.01, 0.5), None);
        assert_eq!(expected(0.5, 0.99), None);
        assert_eq!(expected(0.03, 0.1), Some(BARS[0]));
        assert_eq!(expected(0.97, 0.1), Some(BARS[6]));
        let g = expected(0.5, 0.7).unwrap();
        assert!((g[0] - 0.5).abs() < 1e-6);
        assert_eq!(expected(0.5, 0.9), Some([1.0; 3]));
        assert_eq!(expected(0.1, 0.9), Some([0.1; 3]));
    }

    #[test]
    fn check_accepts_a_cpu_rendered_pattern() {
        let (w, h) = (320u32, 180u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        for y in 0..h {
            for x in 0..w {
                let c = expected((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32).unwrap_or([CLEAR[0], CLEAR[1], CLEAR[2]]);
                let i = ((y * w + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&[to8(c[0]), to8(c[1]), to8(c[2]), 255]);
            }
        }
        assert!(check(&rgba, w, h).is_empty());
        rgba[(((h / 2) * w + 2) * 4) as usize] = 200; // not a probe point
        assert!(check(&rgba, w, h).is_empty());
        let i = ((1 * w + 1) * 4) as usize;
        rgba[i] = 200;
        assert_eq!(check(&rgba, w, h).len(), 1);
    }
}
