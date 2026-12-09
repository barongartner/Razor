//! GPU probe: lists every DX12 and Vulkan adapter, opens each usable one headless and times a
//! 1080x1920 Rgba16Float workload (3 textured layers blended per frame, like a preview frame).
//!
//! Run: `cargo run -p razor-gpu --example probe --release [-- --all]`
//! `--all` also tests adapters on the avoid list (the GT 730 resets under load; don't).

use razor_gpu::{wgpu, Frame, FRAME_FORMAT};
use std::time::Instant;

const W: u32 = 1080;
const H: u32 = 1920;

const SHADER: &str = r#"
@group(0) @binding(0) var a: texture_2d<f32>;
@group(0) @binding(1) var b: texture_2d<f32>;
@group(0) @binding(2) var c: texture_2d<f32>;
@group(0) @binding(3) var s: sampler;
struct FsOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex
fn vs(@builtin(vertex_index) i: u32) -> FsOut {
    var o: FsOut;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}
@fragment
fn fs(i: FsOut) -> @location(0) vec4<f32> {
    let p = textureSample(a, s, i.uv);
    let q = textureSample(b, s, i.uv * 0.5 + 0.25);
    let r = textureSample(c, s, vec2<f32>(1.0 - i.uv.x, i.uv.y));
    var o = p;
    o = q + o * (1.0 - q.a);
    o = vec4<f32>(o.rgb * (1.0 - r.a * 0.5) + r.rgb * 0.5, 1.0);
    return o;
}
"#;

fn main() {
    let all = std::env::args().any(|a| a == "--all");
    for backend in ["dx12", "vulkan"] {
        let t0 = Instant::now();
        let infos = razor_gpu::list_adapters(Some(backend));
        println!("== {backend}: {} adapters (enumerate {:.0} ms)", infos.len(), t0.elapsed().as_secs_f64() * 1000.0);
        for info in &infos {
            let score = razor_gpu::adapter_score(info);
            println!(
                "  {} | vendor {:04x} device {:04x} | {:?} | driver {} {} | auto-pick score {:?}",
                info.name, info.vendor, info.device, info.device_type, info.driver, info.driver_info, score
            );
        }
        for info in &infos {
            if razor_gpu::adapter_score(info).is_none() && !all {
                println!("  skip {} (avoid list or software)", info.name);
                continue;
            }
            match bench(backend, &info.name) {
                Ok(r) => println!("{r}"),
                Err(e) => println!("  {} FAILED: {e:#}", info.name),
            }
        }
    }
    let t0 = Instant::now();
    match razor_gpu::open(None) {
        Ok(g) => println!("== default pick: {} (open {:.0} ms)", g.describe(), t0.elapsed().as_secs_f64() * 1000.0),
        Err(e) => println!("== default pick failed: {e:#}"),
    }
}

fn bench(backend: &str, name: &str) -> anyhow::Result<String> {
    let t0 = Instant::now();
    let gpu = razor_gpu::open_with(&razor_gpu::OpenOptions { backend: Some(backend.into()), adapter: Some(name.into()) })?;
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let lim = gpu.device.limits();
    let feats = gpu.device.features();
    let d = &gpu.device;
    let t1 = Instant::now();
    let module = d.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    let entry = |b: u32| wgpu::BindGroupLayoutEntry {
        binding: b,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let bgl = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            entry(0),
            entry(1),
            entry(2),
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
    let pipe = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: FRAME_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let pipe_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let src: Vec<Frame> = (0..3).map(|_| Frame::new(&gpu, 1920, 1080, "src")).collect();
    let out = Frame::new(&gpu, W, H, "out");
    let sampler = d.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
    let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src[0].view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&src[1].view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&src[2].view) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sampler) },
        ],
    });
    let frame = |n: u32| {
        let mut enc = d.create_command_encoder(&Default::default());
        for _ in 0..n {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &out.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&pipe);
            rp.set_bind_group(0, &bg, &[]);
            rp.draw(0..3, 0..1);
        }
        gpu.queue.submit(Some(enc.finish()));
    };
    // Warm up.
    frame(4);
    gpu.wait();
    // Latency: one pass, wait for it, 60 times.
    let t2 = Instant::now();
    for _ in 0..60 {
        frame(1);
        gpu.wait();
    }
    let lat_ms = t2.elapsed().as_secs_f64() * 1000.0 / 60.0;
    // Throughput: 300 passes, one wait.
    let t3 = Instant::now();
    for _ in 0..30 {
        frame(10);
    }
    gpu.wait();
    let thr_ms = t3.elapsed().as_secs_f64() * 1000.0 / 300.0;
    let micro = if feats.contains(wgpu::Features::TIMESTAMP_QUERY) { micro(&gpu, &module, &bgl, &sampler) } else { String::new() };
    Ok(format!(
        "  {} [{backend}] open {open_ms:.0} ms, pipeline {pipe_ms:.1} ms | max tex {} | timestamps {} | 16-bit norm {} | 3-layer 1080x1920 pass: {lat_ms:.2} ms round trip, {thr_ms:.3} ms pipelined\n{micro}",
        gpu.adapter_info.name,
        lim.max_texture_dimension_2d,
        feats.contains(wgpu::Features::TIMESTAMP_QUERY),
        feats.contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM),
    ))
}

/// GPU-side times (timestamp queries) for single passes, to tell format, usage and sampling
/// costs apart.
fn micro(gpu: &razor_gpu::Gpu, module: &wgpu::ShaderModule, bgl: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler) -> String {
    let d = &gpu.device;
    let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(bgl)], immediate_size: 0 });
    let pipe_for = |format: wgpu::TextureFormat| {
        d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layout),
            vertex: wgpu::VertexState { module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let tex = |w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages| {
        let t = d.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        let v = t.create_view(&Default::default());
        (t, v)
    };
    let plain = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC;
    let qs = d.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 2 });
    let rbuf = d.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let mbuf = d.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let period = gpu.queue.get_timestamp_period() as f64;
    // Median GPU time of `n` single-pass submissions.
    let time = |target: &wgpu::TextureView, pipe: Option<&wgpu::RenderPipeline>, bg: Option<&wgpu::BindGroup>| -> f64 {
        let mut v = Vec::new();
        for _ in 0..25 {
            let mut enc = d.create_command_encoder(&Default::default());
            {
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: Some(wgpu::RenderPassTimestampWrites { query_set: &qs, beginning_of_pass_write_index: Some(0), end_of_pass_write_index: Some(1) }),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                if let (Some(p), Some(b)) = (pipe, bg) {
                    rp.set_pipeline(p);
                    rp.set_bind_group(0, b, &[]);
                    rp.draw(0..3, 0..1);
                }
            }
            enc.resolve_query_set(&qs, 0..2, &rbuf, 0);
            enc.copy_buffer_to_buffer(&rbuf, 0, &mbuf, 0, 16);
            gpu.queue.submit(Some(enc.finish()));
            mbuf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            gpu.wait();
            let t: Vec<u64> = bytemuck_u64(&mbuf.slice(..).get_mapped_range().expect("mapped"));
            mbuf.unmap();
            v.push((t[1].saturating_sub(t[0])) as f64 * period / 1e6);
        }
        v.sort_by(|a, b| a.total_cmp(b));
        v[v.len() / 2]
    };
    let mut out = String::new();
    for (name, src_fmt, src_usage, dst_fmt, dst_usage) in [
        ("rgba16f frames (FRAME_USAGE)", FRAME_FORMAT, razor_gpu::FRAME_USAGE, FRAME_FORMAT, razor_gpu::FRAME_USAGE),
        ("rgba16f frames (no storage)", FRAME_FORMAT, plain, FRAME_FORMAT, plain),
        ("rgba8 frames", wgpu::TextureFormat::Rgba8Unorm, plain, wgpu::TextureFormat::Rgba8Unorm, plain),
    ] {
        let srcs: Vec<_> = (0..3).map(|_| tex(1920, 1080, src_fmt, src_usage)).collect();
        let (_t, dst) = tex(W, H, dst_fmt, dst_usage);
        let pipe = pipe_for(dst_fmt);
        let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&srcs[0].1) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&srcs[1].1) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&srcs[2].1) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        });
        let clear = time(&dst, None, None);
        let draw = time(&dst, Some(&pipe), Some(&bg));
        out += &format!("    GPU {name}: clear-only pass {clear:.3} ms, 3-texture 1080x1920 pass {draw:.3} ms\n");
    }
    out
}

fn bytemuck_u64(b: &[u8]) -> Vec<u64> {
    b.chunks(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect()
}
