//! The WGSL snippet: it parses and validates (naga, no GPU needed), and on a real GPU it
//! produces the same numbers as the CPU reference for every kind of conversion. The GPU part
//! needs `--features gpu-tests` and skips (passes) when no adapter opens.

#![cfg_attr(not(feature = "gpu-tests"), allow(dead_code))]

use razor_colorspace::*;
#[cfg(feature = "gpu-tests")]
use wgpu::util::DeviceExt;

const TEST_MAIN: &str = r#"
@group(0) @binding(0) var<uniform> params: RazorColor;
@group(0) @binding(1) var<storage, read> src: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> dst: array<vec4<f32>>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i >= arrayLength(&src)) {
        return;
    }
    let c = src[i];
    dst[i] = vec4<f32>(razor_to_display(c.rgb, params), c.a);
}
"#;

fn shader() -> String {
    format!("{}\n{}", wgsl::SNIPPET, TEST_MAIN)
}

#[test]
fn snippet_validates() {
    let module = naga::front::wgsl::parse_str(&shader()).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&shader())));
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
    // The struct naga sees has the size the Rust side uploads.
    let ty = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("RazorColor")).expect("RazorColor");
    let size = ty.1.inner.size(module.to_ctx());
    assert_eq!(size as usize, std::mem::size_of::<ConversionParams>());
    // No em or en dashes slipped into the snippet (it gets pasted into other files).
    assert!(wgsl::SNIPPET.is_ascii());
}

fn samples() -> Vec<[f32; 4]> {
    let mut v = Vec::new();
    let n = 10;
    for r in 0..=n {
        for g in 0..=n {
            for b in 0..=n {
                v.push([r as f32 / n as f32, g as f32 / n as f32, b as f32 / n as f32, 1.0]);
            }
        }
    }
    // Greys, and limited-range overshoots.
    for i in 0..=100 {
        let g = i as f32 / 100.0;
        v.push([g, g, g, 1.0]);
    }
    v.push([-0.05, 0.5, 1.08, 1.0]);
    v
}

fn cases() -> Vec<(&'static str, ConversionParams)> {
    let hlg = |t| conversion_with(&ColorSpace::BT2100_HLG, &ColorSpace::REC709, &ConversionOptions { tone_mapper: t, ..Default::default() });
    vec![
        ("rec709", conversion_for(&ColorSpace::REC709, &ColorSpace::REC709)),
        ("p3 sdr", conversion_for(&ColorSpace { primaries: Primaries::DisplayP3, ..ColorSpace::REC709 }, &ColorSpace::REC709)),
        ("p3 srgb", conversion_for(&ColorSpace { primaries: Primaries::DisplayP3, ..ColorSpace::SRGB }, &ColorSpace::REC709)),
        ("hlg razor", hlg(ToneMapper::Razor)),
        ("hlg bt2390", hlg(ToneMapper::Bt2390)),
        ("hlg hable", hlg(ToneMapper::Hable)),
        ("hlg aces", hlg(ToneMapper::Aces)),
        ("hlg clip", hlg(ToneMapper::Clip)),
        ("pq razor", conversion_for(&ColorSpace::BT2100_PQ, &ColorSpace::REC709)),
        (
            "hlg razor +1ev",
            conversion_with(&ColorSpace::BT2100_HLG, &ColorSpace::REC709, &ConversionOptions { exposure: 1.0, ..Default::default() }),
        ),
    ]
}

#[cfg(feature = "gpu-tests")]
#[test]
fn gpu_matches_cpu() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::PRIMARY, ..wgpu::InstanceDescriptor::new_without_display_handle() });
    let adapter = match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("no GPU, skipping: {e}");
            return;
        }
    };
    eprintln!("GPU: {} ({:?})", adapter.get_info().name, adapter.get_info().backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("device");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("colorspace test"), source: wgpu::ShaderSource::Wgsl(shader().into()) });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let input = samples();
    let bytes = (input.len() * 16) as u64;
    let src = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&input), usage: wgpu::BufferUsages::STORAGE });
    let dst = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: bytes, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: bytes, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });

    let mut worst_all = 0.0f32;
    for (name, params) in cases() {
        let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: params.as_bytes(), usage: wgpu::BufferUsages::UNIFORM });
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: src.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: dst.as_entire_binding() },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups((input.len() as u32).div_ceil(64), 1, 1);
        }
        enc.copy_buffer_to_buffer(&dst, 0, &read, 0, bytes);
        queue.submit([enc.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let out: Vec<[f32; 4]> = bytemuck::cast_slice(&slice.get_mapped_range().unwrap()).to_vec();
        read.unmap();

        let mut worst = (0.0f32, [0.0f32; 4], [0.0f32; 3], [0.0f32; 3]);
        for (i, o) in input.iter().zip(out.iter()) {
            let cpu = to_display([i[0], i[1], i[2]], &params);
            for k in 0..3 {
                let e = (cpu[k] - o[k]).abs();
                if !(e <= worst.0) {
                    worst = (e, *i, cpu, [o[0], o[1], o[2]]);
                }
            }
        }
        eprintln!("{name:>16}: max |gpu - cpu| = {:.2e}", worst.0);
        // Half a code value at 10 bits. GPUs run pow/exp/log at reduced precision.
        assert!(worst.0 < 5e-4, "{name}: input {:?} cpu {:?} gpu {:?}", worst.1, worst.2, worst.3);
        worst_all = worst_all.max(worst.0);
    }
    eprintln!("worst over all cases: {worst_all:.2e}");

    // Cost: one 1080p frame's worth of pixels through the HLG default, averaged over 20 runs
    // (compute pass with storage buffers; the upload shader pays about the same per pixel).
    let px = 1920 * 1080;
    let big: Vec<[f32; 4]> = (0..px).map(|i| [(i % 1021) as f32 / 1020.0, (i % 997) as f32 / 996.0, (i % 991) as f32 / 990.0, 1.0]).collect();
    let src = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&big), usage: wgpu::BufferUsages::STORAGE });
    let dst = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (px * 16) as u64, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
    let timing_cases = [
        ("identity (memory only)", ConversionParams::identity()),
        ("hlg clip", cases()[7].1),
        ("hlg razor", conversion_for(&ColorSpace::BT2100_HLG, &ColorSpace::REC709)),
    ];
    for (name, params) in timing_cases {
        let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: params.as_bytes(), usage: wgpu::BufferUsages::UNIFORM });
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: src.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: dst.as_entire_binding() },
            ],
        });
        let run = |n: u32| {
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            for _ in 0..n {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups((px as u32).div_ceil(64), 1, 1);
            }
            queue.submit([enc.finish()]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        };
        run(2);
        let t = std::time::Instant::now();
        run(20);
        eprintln!("{name:>24}, 1920x1080: {:.3} ms per frame", t.elapsed().as_secs_f64() * 1000.0 / 20.0);
    }
}
