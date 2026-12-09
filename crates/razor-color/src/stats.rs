//! Frame statistics (Oklab moments, linear means, near-neutral average, histograms) and the
//! parameter fillers built on them: `match_params` for `razor.color.match` and `auto_params`
//! for `razor.color.auto`.
//!
//! `frame_stats` reads back from the GPU and blocks until it's done: call it from analysis or
//! tool threads, not the UI thread.

use crate::math::*;
#[cfg(feature = "gpu")]
use crate::shared::COLOR_WGSL;
#[cfg(feature = "gpu")]
use crate::util::map_read;
use razor_core::Value;
#[cfg(feature = "gpu")]
use razor_gpu::{Frame, Gpu, wgpu};

/// Statistics of one frame. Oklab is computed from linear Rec.709; histograms bin the display
/// values (256 bins per channel: R, G, B, then Rec.709 luma).
#[derive(Clone, Debug, PartialEq)]
pub struct ColorStats {
    pub pixels: u64,
    pub lab_mean: [f32; 3],
    pub lab_std: [f32; 3],
    pub linear_mean: [f32; 3],
    /// Mean linear color of near-neutral pixels (low chroma, not black, not clipped).
    pub neutral_mean: [f32; 3],
    pub neutral_fraction: f32,
    pub histogram: Vec<u32>,
}

pub const HIST_BINS: usize = 256;

fn bin(v: f32) -> usize {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as usize
}

impl ColorStats {
    /// Builds stats from per-record sums: [L, a, b, n], [L2, a2, b2, _], [r, g, b, _], [nr, ng, nb, nn].
    fn from_sums(s: [[f64; 4]; 4], histogram: Vec<u32>) -> ColorStats {
        let n = s[0][3].max(1.0);
        let mean = [s[0][0] / n, s[0][1] / n, s[0][2] / n];
        let std = [0, 1, 2].map(|k| (s[1][k] / n - mean[k] * mean[k]).max(0.0).sqrt() as f32);
        let nn = s[3][3];
        let neutral_mean = if nn > 0.0 { [0, 1, 2].map(|k| (s[3][k] / nn) as f32) } else { [0.0; 3] };
        ColorStats {
            pixels: s[0][3] as u64,
            lab_mean: mean.map(|v| v as f32),
            lab_std: std,
            linear_mean: [0, 1, 2].map(|k| (s[2][k] / n) as f32),
            neutral_mean,
            neutral_fraction: (nn / n) as f32,
            histogram,
        }
    }

    /// CPU version (straight-alpha display RGBA); matches the GPU path.
    pub fn from_pixels(rgba: &[[f32; 4]]) -> ColorStats {
        let mut s = [[0.0f64; 4]; 4];
        let mut hist = vec![0u32; 4 * HIST_BINS];
        for p in rgba {
            if p[3] < 0.01 {
                continue;
            }
            let c = [p[0], p[1], p[2]];
            let l = srgb_to_linear3(c);
            let lab = oklab(l);
            for k in 0..3 {
                s[0][k] += lab[k] as f64;
                s[1][k] += (lab[k] * lab[k]) as f64;
                s[2][k] += l[k] as f64;
            }
            s[0][3] += 1.0;
            let chroma = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
            if chroma < 0.08 && lab[0] > 0.2 && lab[0] < 0.97 {
                for k in 0..3 {
                    s[3][k] += l[k] as f64;
                }
                s[3][3] += 1.0;
            }
            for k in 0..3 {
                hist[k * HIST_BINS + bin(c[k])] += 1;
            }
            hist[3 * HIST_BINS + bin(luma(c))] += 1;
        }
        ColorStats::from_sums(s, hist)
    }

    /// Display value at fraction `p` (0..1) of the pixels for `channel` (0 R, 1 G, 2 B, 3 luma).
    pub fn percentile(&self, channel: usize, p: f64) -> f32 {
        let h = &self.histogram[channel * HIST_BINS..(channel + 1) * HIST_BINS];
        let total: u64 = h.iter().map(|&v| v as u64).sum();
        if total == 0 {
            return 0.0;
        }
        let want = (p.clamp(0.0, 1.0) * total as f64).ceil().max(1.0) as u64;
        let mut acc = 0u64;
        for (i, &v) in h.iter().enumerate() {
            acc += v as u64;
            if acc >= want {
                return i as f32 / 255.0;
            }
        }
        1.0
    }
}

/// Reusable GPU stats pass (keeps its pipeline). `frame_stats` builds one per call.
#[cfg(feature = "gpu")]
pub struct StatsComputer {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
}

#[cfg(feature = "gpu")]
impl StatsComputer {
    pub fn new(gpu: &Gpu) -> StatsComputer {
        let d = &gpu.device;
        let module = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("razor-color stats"),
            source: wgpu::ShaderSource::Wgsl(format!("{COLOR_WGSL}\n{}", include_str!("shaders/stats.wgsl")).into()),
        });
        let storage = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("razor-color stats"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                storage(1),
                storage(2),
            ],
        });
        let pl = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("razor-color stats"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("razor-color stats"),
            layout: Some(&pl),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        StatsComputer { pipeline, layout }
    }

    pub fn compute(&self, gpu: &Gpu, frame: &Frame) -> ColorStats {
        let d = &gpu.device;
        let (gx, gy) = (frame.width.div_ceil(32), frame.height.div_ceil(32));
        let partial_size = (gx * gy * 4 * 16) as u64;
        let buf = |label, size, usage| d.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false });
        let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
        let partials = buf("stats partials", partial_size, storage);
        let hist = buf("stats histogram", 4096, storage);
        let read = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
        let partials_read = buf("stats partials read", partial_size, read);
        let hist_read = buf("stats histogram read", 4096, read);
        let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("razor-color stats"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&frame.view) },
                wgpu::BindGroupEntry { binding: 1, resource: partials.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: hist.as_entire_binding() },
            ],
        });
        let mut enc = d.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("razor-color stats") });
        enc.clear_buffer(&hist, 0, None);
        {
            let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("razor-color stats"), timestamp_writes: None });
            cp.set_pipeline(&self.pipeline);
            cp.set_bind_group(0, &bg, &[]);
            cp.dispatch_workgroups(gx, gy, 1);
        }
        enc.copy_buffer_to_buffer(&partials, 0, &partials_read, 0, partial_size);
        enc.copy_buffer_to_buffer(&hist, 0, &hist_read, 0, 4096);
        gpu.queue.submit([enc.finish()]);
        let pbytes = map_read(gpu, &partials_read);
        let hbytes = map_read(gpu, &hist_read);
        let mut s = [[0.0f64; 4]; 4];
        for rec in pbytes.chunks_exact(64) {
            for (k, row) in s.iter_mut().enumerate() {
                for (j, v) in row.iter_mut().enumerate() {
                    let o = k * 16 + j * 4;
                    *v += f32::from_le_bytes([rec[o], rec[o + 1], rec[o + 2], rec[o + 3]]) as f64;
                }
            }
        }
        let histogram = hbytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        ColorStats::from_sums(s, histogram)
    }
}

/// Stats of a frame on the GPU. Blocks until the GPU is done (tens of ms the first time while
/// the shader compiles); keep a `StatsComputer` around for repeated calls.
#[cfg(feature = "gpu")]
pub fn frame_stats(gpu: &Gpu, frame: &Frame) -> ColorStats {
    StatsComputer::new(gpu).compute(gpu, frame)
}

/// Parameters for `razor.color.match` that map `source`'s color onto `reference`'s.
pub fn match_params(source: &ColorStats, reference: &ColorStats) -> Vec<(&'static str, Value)> {
    let s = |v: f32| Value::Float(v as f64);
    let sd = |v: f32| Value::Float(v.max(1e-4) as f64);
    vec![
        ("src_l", s(source.lab_mean[0])),
        ("src_a", s(source.lab_mean[1])),
        ("src_b", s(source.lab_mean[2])),
        ("src_l_std", sd(source.lab_std[0])),
        ("src_a_std", sd(source.lab_std[1])),
        ("src_b_std", sd(source.lab_std[2])),
        ("ref_l", s(reference.lab_mean[0])),
        ("ref_a", s(reference.lab_mean[1])),
        ("ref_b", s(reference.lab_mean[2])),
        ("ref_l_std", sd(reference.lab_std[0])),
        ("ref_a_std", sd(reference.lab_std[1])),
        ("ref_b_std", sd(reference.lab_std[2])),
    ]
}

/// What `razor.color.auto` should do for a frame with these stats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoGrade {
    pub gains: [f32; 3],
    pub black: f32,
    pub white: f32,
    pub gamma: f32,
}

pub fn auto_grade(s: &ColorStats) -> AutoGrade {
    // White balance: average the near-neutral pixels (gray world on what should be gray); fall
    // back to half-strength gray world when the frame has almost nothing neutral.
    let (src, strength) = if s.neutral_fraction >= 0.01 { (s.neutral_mean, 1.0) } else { (s.linear_mean, 0.5) };
    let y = luma(src);
    let mut gains = [1.0f32; 3];
    if y > 1e-4 && src.iter().all(|&v| v > 1e-5) {
        for k in 0..3 {
            gains[k] = (1.0 + (y / src[k] - 1.0) * strength).clamp(0.6, 1.6);
        }
        let after = luma([gains[0] * src[0], gains[1] * src[1], gains[2] * src[2]]);
        let n = y / after.max(1e-6);
        gains = gains.map(|g| g * n);
    }
    // Levels: put the 0.5% and 99.5% luma points at black and white, within limits.
    let lo = s.percentile(3, 0.005);
    let hi = s.percentile(3, 0.995);
    let black = if lo > 0.01 { lo.min(0.15) } else { 0.0 };
    let white = if hi < 0.98 { hi.max(0.65) } else { 1.0 };
    // Gamma: move the median part of the way toward 0.45.
    let med = s.percentile(3, 0.5);
    let m = ((med - black) / (white - black)).clamp(0.05, 0.95);
    let gamma = (m.ln() / 0.45f32.ln()).powf(0.6).clamp(0.75, 1.4);
    AutoGrade { gains, black, white, gamma }
}

/// Parameters for `razor.color.auto` from a frame's stats.
pub fn auto_params(s: &ColorStats) -> Vec<(&'static str, Value)> {
    let a = auto_grade(s);
    let f = |v: f32| Value::Float(v as f64);
    vec![
        ("gain_r", f(a.gains[0])),
        ("gain_g", f(a.gains[1])),
        ("gain_b", f(a.gains[2])),
        ("black", f(a.black)),
        ("white", f(a.white)),
        ("gamma", f(a.gamma)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(c: [f32; 3], n: usize) -> Vec<[f32; 4]> {
        vec![[c[0], c[1], c[2], 1.0]; n]
    }

    #[test]
    fn stats_of_flat_frames() {
        let s = ColorStats::from_pixels(&flat([0.5, 0.5, 0.5], 100));
        assert_eq!(s.pixels, 100);
        assert!(s.lab_std.iter().all(|&v| v < 1e-3));
        assert!(s.lab_mean[1].abs() < 1e-3 && s.lab_mean[2].abs() < 1e-3);
        assert!((s.neutral_fraction - 1.0).abs() < 1e-6);
        assert_eq!(s.histogram[3 * HIST_BINS + 128], 100);
        assert!((s.percentile(3, 0.5) - 128.0 / 255.0).abs() < 1e-6);
        // Transparent pixels are ignored.
        let mut px = flat([0.2, 0.2, 0.2], 10);
        px.push([1.0, 0.0, 0.0, 0.0]);
        assert_eq!(ColorStats::from_pixels(&px).pixels, 10);
    }

    #[test]
    fn auto_fixes_a_cast_and_stretches_levels() {
        // A dim, blue-cast gray ramp.
        let px: Vec<[f32; 4]> = (0..1000)
            .map(|i| {
                let v = 0.1 + 0.6 * i as f32 / 999.0;
                [v * 0.85, v * 0.95, v * 1.05, 1.0]
            })
            .collect();
        let s = ColorStats::from_pixels(&px);
        let a = auto_grade(&s);
        assert!(a.gains[2] < a.gains[0], "blue cast pulled down: {a:?}");
        assert!(a.black > 0.05 && a.white < 0.8, "levels stretched: {a:?}");
        // A neutral, full-range frame gets (nearly) no change.
        let px: Vec<[f32; 4]> = (0..1000).map(|i| { let v = i as f32 / 999.0; [v, v, v, 1.0] }).collect();
        let a = auto_grade(&ColorStats::from_pixels(&px));
        assert!(a.gains.iter().all(|g| (g - 1.0).abs() < 0.01), "{a:?}");
        assert_eq!((a.black, a.white), (0.0, 1.0));
        assert!((a.gamma - 1.0).abs() < 0.15, "{a:?}");
    }

    #[test]
    fn match_params_cover_every_stat() {
        let a = ColorStats::from_pixels(&flat([0.3, 0.4, 0.5], 10));
        let b = ColorStats::from_pixels(&flat([0.6, 0.4, 0.2], 10));
        let p = match_params(&a, &b);
        assert_eq!(p.len(), 12);
        let d = razor_core::registry::get("razor.color.match").unwrap();
        for (name, v) in &p {
            assert!(d.param_desc(name).is_some(), "{name}");
            assert!(v.f().is_finite());
        }
        let d = razor_core::registry::get("razor.color.auto").unwrap();
        for (name, _) in auto_params(&a) {
            assert!(d.param_desc(name).is_some(), "{name}");
        }
    }
}
