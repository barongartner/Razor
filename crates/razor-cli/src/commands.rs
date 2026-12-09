//! The commands. Each one prints a `start` event first and ends with `done` (or the caller
//! prints `error`). Usage is in `main.rs`.

use crate::args::{self, parse_size, Spec};
use crate::error::{CliError, CliResult};
use crate::frame::{write_png, FrameTex, Readback, ReadbackMode};
use crate::gpu::{self, AdapterReport, AdapterSpec};
use crate::integrate::{self, AnalyzeRequest, ExportRequest};
use crate::cpu_compositor;
use crate::prepare;
use crate::progress::Progress;
use crate::{demo, pattern};
use razor_core::helper::HelperEvent;
use razor_export::job::ExportJob;
use razor_core::{resolve_frame, AnalysisKind};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const USAGE: &str = "\
razor-cli: headless Razor for the render helper

  razor-cli info [--backend vulkan|gl|all] [--adapter SPEC]
  razor-cli test-frame <out.png> [--adapter SPEC] [--size WxH]
  razor-cli render-frame <project.razorproj> <seconds>[,<seconds>...] <out.png>
                         [--sequence ID] [--remap FROM=TO]... [--size WxH | --width W]
                         [--renderer auto|gpu|cpu|fallback] [--adapter SPEC]
  razor-cli export <job.json> [--renderer auto|gpu|cpu] [--adapter SPEC] [--dry-run]
  razor-cli analyze <kind> <media> [--out PATH] [--remap FROM=TO]...
  razor-cli bench [<project.razorproj> <seconds>] [--frames N] [--size WxH] [--adapter SPEC]
                  [--sequence ID] [--remap FROM=TO]...
  razor-cli demo <out.razorproj> [--with-media PATH]

SPEC: auto (default), vulkan, gl, cpu, #N from `info`, or part of the adapter name.
Env: RAZOR_ADAPTER (default SPEC), RAZOR_QUIET=1 (no stderr echo), WGPU_* (wgpu's own).
stdout is JSON lines (see the top of main.rs); human notes go to stderr.";

const ANALYSIS_KINDS: &str = "transcript, silences, scenes, beats, loudness, waveform, thumbnails, stabilize, color_stats, subject";

pub fn run<W: Write>(argv: &[String], out: &mut Progress<W>) -> CliResult<()> {
    let Some((cmd, rest)) = argv.split_first() else {
        return Err(CliError::Usage(USAGE.into()));
    };
    match cmd.as_str() {
        "info" => info(rest, out),
        "test-frame" => test_frame(rest, out),
        "render-frame" => render_frame(rest, out),
        "export" => export(rest, out),
        "analyze" => analyze(rest, out),
        "demo" => demo_cmd(rest, out),
        "bench" => bench(rest, out),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        "version" | "--version" | "-V" => {
            println!("razor-cli {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => Err(CliError::Usage(format!("unknown command {other}\n\n{USAGE}"))),
    }
}

fn mkparent(path: &Path) -> CliResult<()> {
    match path.parent().filter(|d| !d.as_os_str().is_empty()) {
        Some(d) => std::fs::create_dir_all(d).map_err(|e| CliError::io(d.display(), e)),
        None => Ok(()),
    }
}

fn adapter_line(r: &AdapterReport, selected: bool) -> String {
    let f = &r.frame_format;
    format!(
        "{} #{} {} | {} {} | {} {} | rgba16f render={} blend={} filter={} storage={} | max tex {}",
        if selected { "*" } else { " " },
        r.index,
        r.name,
        r.backend,
        r.device_type,
        r.driver,
        r.driver_info,
        f.render,
        f.blend,
        f.filter,
        f.storage,
        r.max_texture_2d
    )
}

fn version_str(v: u32) -> String {
    format!("{}.{}.{}", v >> 16, (v >> 8) & 0xff, v & 0xff)
}

/// Linked FFmpeg libraries and the encoders exports care about.
pub fn ffmpeg_info() -> serde_json::Value {
    let init = ffmpeg_next::init().is_ok();
    let encoders: serde_json::Map<String, serde_json::Value> = [
        "libx264", "libx265", "h264_vaapi", "hevc_vaapi", "aac", "libopus", "libmp3lame", "prores_ks", "libsvtav1", "libaom-av1", "png",
    ]
    .iter()
    .map(|n| (n.to_string(), json!(ffmpeg_next::codec::encoder::find_by_name(n).is_some())))
    .collect();
    json!({
        "init": init,
        "avutil": version_str(ffmpeg_next::util::version()),
        "avcodec": version_str(ffmpeg_next::codec::version()),
        "avformat": version_str(ffmpeg_next::format::version()),
        "license": ffmpeg_next::util::license(),
        "encoders": encoders,
    })
}

fn meminfo_mb(key: &str) -> Option<u64> {
    let s = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = s.lines().find(|l| l.starts_with(key))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

pub fn host_info() -> serde_json::Value {
    let hostname = std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_default();
    json!({
        "hostname": hostname,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "cpus": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        "mem_total_mb": meminfo_mb("MemTotal:"),
        "mem_available_mb": meminfo_mb("MemAvailable:"),
    })
}

fn info<W: Write>(argv: &[String], out: &mut Progress<W>) -> CliResult<()> {
    let a = args::parse(argv, &Spec { values: &["backend", "adapter"], flags: &[] })?;
    a.positionals(0, "razor-cli info [--backend vulkan|gl|all] [--adapter SPEC]")?;
    out.start("info", json!({}));
    let backends = match a.value("backend") {
        None | Some("all") => gpu::all_backends(),
        Some(b) => match AdapterSpec::parse(b) {
            s @ AdapterSpec::Backend(_) => s.backends(),
            _ => return Err(CliError::Usage(format!("unknown backend {b}"))),
        },
    };
    let reports: Vec<AdapterReport> = gpu::enumerate(backends).into_iter().map(|(_, r)| r).collect();
    let selected = gpu::pick(&reports, &AdapterSpec::from_option(a.value("adapter"))).ok();
    for r in &reports {
        eprintln!("{}", adapter_line(r, Some(r.index) == selected));
    }
    let ff = ffmpeg_info();
    eprintln!("ffmpeg: avcodec {} avformat {} | encoders {}", ff["avcodec"], ff["avformat"], ff["encoders"]);
    out.emit(&HelperEvent::Info { data: json!({"adapters": reports, "selected": selected, "ffmpeg": ff, "host": host_info()}) });
    out.done(None, json!({"adapters": reports.len(), "selected": selected}));
    Ok(())
}

fn test_frame<W: Write>(argv: &[String], out: &mut Progress<W>) -> CliResult<()> {
    let a = args::parse(argv, &Spec { values: &["adapter", "size"], flags: &[] })?;
    let pos = a.positionals(1, "razor-cli test-frame <out.png> [--adapter SPEC] [--size WxH]")?;
    let (w, h) = a.value("size").map(parse_size).transpose()?.unwrap_or((1280, 720));
    let path = PathBuf::from(&pos[0]);
    out.start("test-frame", json!({"size": [w, h]}));
    let (gpu, rep, _) = gpu::open(&AdapterSpec::from_option(a.value("adapter")))?;
    out.emit(&gpu.event());
    let t0 = Instant::now();
    let frame = FrameTex::new(&gpu, w, h, "test frame");
    pattern::draw(&gpu, &frame);
    let mut rb = Readback::new(&gpu, w, h);
    let rgba = rb.read(&gpu, &frame)?;
    let gpu_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let bad = pattern::check(rgba, w, h);
    write_png(&path, w, h, rgba)?;
    if !bad.is_empty() {
        return Err(CliError::Gpu(format!("{} drew the test pattern wrong ({} saved): {}", rep.name, path.display(), bad.join("; "))));
    }
    out.done(Some(path.display().to_string()), json!({"adapter": rep, "size": [w, h], "gpu_ms": (gpu_ms * 10.0).round() / 10.0, "pattern_ok": true}));
    Ok(())
}

/// `<seconds>` of render-frame: one time or a comma-separated list.
fn parse_times(s: &str, usage: &str) -> CliResult<Vec<f64>> {
    let v: Vec<f64> = s
        .split(',')
        .map(|t| t.trim().parse::<f64>().map_err(|_| CliError::Usage(format!("bad seconds {t}\nusage: {usage}"))))
        .collect::<CliResult<_>>()?;
    if v.is_empty() || v.len() > 64 {
        return Err(CliError::Usage(format!("render-frame takes 1 to 64 times\nusage: {usage}")));
    }
    Ok(v)
}

/// Output path for frame `n` (1-based): `{n}` in the path becomes the number.
fn numbered(path: &str, n: usize, count: usize) -> CliResult<PathBuf> {
    if path.contains("{n}") {
        return Ok(PathBuf::from(path.replace("{n}", &n.to_string())));
    }
    if count > 1 {
        return Err(CliError::Usage(format!("several times need {{n}} in the output path (got {path})")));
    }
    Ok(PathBuf::from(path))
}

fn render_frame<W: Write>(argv: &[String], out: &mut Progress<W>) -> CliResult<()> {
    let usage = "razor-cli render-frame <project.razorproj> <seconds>[,<seconds>...] <out.png> [--sequence ID] [--remap FROM=TO]... [--size WxH | --width W] [--renderer auto|gpu|cpu|fallback] [--adapter SPEC]";
    let a = args::parse(argv, &Spec { values: &["adapter", "sequence", "remap", "size", "width", "renderer"], flags: &[] })?;
    let pos = a.positionals(3, usage)?;
    let secs = parse_times(&pos[1], usage)?;
    let remap = prepare::remap_from_args(&a.values("remap"))?;
    let project_path = PathBuf::from(remap.apply(&pos[0]));
    let out_pattern = remap.apply(&pos[2]);
    let renderer = a.value("renderer").unwrap_or("auto");
    if !["auto", "gpu", "cpu", "fallback"].contains(&renderer) {
        return Err(CliError::Usage(format!("unknown renderer {renderer} (auto, gpu, cpu or fallback)")));
    }
    let adapter_spec = AdapterSpec::from_option(a.value("adapter"));
    out.start("render-frame", json!({"project": project_path, "seconds": secs, "output": out_pattern, "renderer": renderer}));

    let (project, rep) = prepare::load_project(&project_path, &remap)?;
    for u in &rep.unmapped {
        out.warn(format!("no remap rule for {u}"));
    }
    let sid = prepare::pick_sequence(&project, a.value("sequence"))?;
    let settings = project.seq(sid).map_err(|e| CliError::Project(e.to_string()))?.settings.clone();
    let (w, h) = match (a.value("size"), a.value("width")) {
        (Some(_), Some(_)) => return Err(CliError::Usage("--size and --width don't go together".into())),
        (Some(sz), None) => parse_size(sz)?,
        (None, Some(wv)) => {
            let w: u32 = wv.parse().ok().filter(|w| (1..=16384).contains(w)).ok_or_else(|| CliError::Usage(format!("bad --width {wv}")))?;
            (w, ((w as f64 * settings.height as f64 / settings.width.max(1) as f64).round() as u32).max(1))
        }
        (None, None) => (settings.width, settings.height),
    };
    // Resolve every frame and check its media before drawing any.
    let mut frames = Vec::with_capacity(secs.len());
    for (i, s) in secs.iter().enumerate() {
        let t = prepare::frame_time(*s, settings.rate)?;
        let graph = resolve_frame(&project, sid, t).ok_or_else(|| CliError::Project(format!("sequence {sid} didn't resolve at {t}")))?;
        let missing = prepare::missing_media(&project, &prepare::graph_media(&graph));
        if !missing.is_empty() {
            return Err(CliError::MissingMedia(missing));
        }
        if renderer == "cpu" {
            let why = cpu_compositor::unsupported(&graph);
            if !why.is_empty() {
                return Err(CliError::Unsupported(why));
            }
        }
        frames.push((t, graph, numbered(&out_pattern, i + 1, secs.len())?));
    }

    let t0 = Instant::now();
    let mut done = Vec::with_capacity(frames.len());
    let adapter_name;
    let used_renderer;
    let mut stats = serde_json::Value::Null;
    if renderer != "fallback" {
        let mut r = integrate::Frames::open(renderer, &adapter_spec, &project, sid, out)?;
        for (_, graph, _) in &frames {
            let why = r.unsupported(graph);
            if !why.is_empty() {
                return Err(CliError::Unsupported(why));
            }
        }
        for (t, graph, path) in &frames {
            let f0 = Instant::now();
            let rgba = r.draw_rgba8(*t, w, h)?;
            mkparent(path)?;
            write_png(path, w, h, &rgba)?;
            let center = crate::frame::pixel(&rgba, w, w / 2, h / 2);
            done.push((*t, graph.layers.len(), path.clone(), center, f0.elapsed().as_secs_f64()));
        }
        used_renderer = r.name();
        stats = r.stats();
        adapter_name = stats.get("adapter").and_then(|a| a.as_str()).map(String::from);
    } else {
        let (gpu, adapter, _) = gpu::open(&adapter_spec)?;
        out.emit(&gpu.event());
        let max = gpu.limits.max_texture_dimension_2d;
        if w > max || h > max {
            return Err(CliError::Gpu(format!("{w}x{h} is bigger than {} allows ({max})", adapter.name)));
        }
        let frame = FrameTex::new(&gpu, w, h, "frame");
        let mut r = integrate::renderer(&gpu);
        let mut rb = Readback::new(&gpu, w, h);
        for (t, graph, path) in &frames {
            let f0 = Instant::now();
            r.render(&gpu, graph, &frame)?;
            let rgba = rb.read(&gpu, &frame)?;
            mkparent(path)?;
            write_png(path, w, h, rgba)?;
            let center = crate::frame::pixel(rgba, w, w / 2, h / 2);
            done.push((*t, graph.layers.len(), path.clone(), center, f0.elapsed().as_secs_f64()));
        }
        used_renderer = r.name();
        adapter_name = Some(adapter.name);
    }
    let ms = |s: f64| (s * 10000.0).round() / 10.0;
    let list: Vec<serde_json::Value> = done
        .iter()
        .map(|(t, layers, path, center, secs)| {
            json!({
                "time": t.secs(),
                "frame": t.frame(settings.rate),
                "timecode": t.timecode(settings.rate),
                "output": path,
                "layers": layers,
                "center_rgba": center,
                "ms": ms(*secs),
            })
        })
        .collect();
    let (t, layers, path, center, _) = &done[0];
    out.done(
        Some(path.display().to_string()),
        json!({
            "sequence": sid.to_string(),
            "time": t.secs(),
            "frame": t.frame(settings.rate),
            "timecode": t.timecode(settings.rate),
            "size": [w, h],
            "layers": layers,
            "renderer": used_renderer,
            "adapter": adapter_name,
            "ms": ms(t0.elapsed().as_secs_f64()),
            "center_rgba": center,
            "frames": list,
            "stats": stats,
        }),
    );
    Ok(())
}

fn export<W: Write>(argv: &[String], out: &mut Progress<W>) -> CliResult<()> {
    let a = args::parse(argv, &Spec { values: &["adapter", "renderer"], flags: &["dry-run"] })?;
    let pos = a.positionals(1, "razor-cli export <job.json> [--renderer auto|gpu|cpu] [--adapter SPEC] [--dry-run]")?;
    let job_path = Path::new(&pos[0]);
    let text = std::fs::read_to_string(job_path).map_err(|e| CliError::io(job_path.display(), e))?;
    let full: ExportJob = serde_json::from_str(&text).map_err(|e| CliError::Project(format!("{}: {e}", job_path.display())))?;
    if full.version > razor_export::job::JOB_VERSION {
        return Err(CliError::Project(format!("{}: job version {} is newer than this razor-cli understands", job_path.display(), full.version)));
    }
    let job = &full.job;
    out.start("export", json!({"job": job_path, "dry_run": a.flag("dry-run")}));

    let project_path = PathBuf::from(job.remap.apply(&job.project));
    let output = PathBuf::from(job.remap.apply(&job.output));
    let (project, rep) = prepare::load_project(&project_path, &job.remap)?;
    for u in &rep.unmapped {
        out.warn(format!("no remap rule for {u}"));
    }
    let sid = prepare::pick_sequence(&project, job.sequence.as_deref())?;
    let seq = project.seq(sid).map_err(|e| CliError::Project(e.to_string()))?;
    let range = prepare::export_range(seq, job.range)?;
    let frames = prepare::frame_count(range, seq.settings.rate);
    let used = project.media_used(sid);
    let missing = prepare::missing_media(&project, &used);
    if !missing.is_empty() {
        return Err(CliError::MissingMedia(missing));
    }
    mkparent(&output)?;
    let media: Vec<&str> = used.iter().filter_map(|id| project.media(*id)).map(|m| m.path.as_str()).collect();
    let plan = json!({
        "sequence": sid.to_string(),
        "range": [range.start.secs(), range.end.secs()],
        "frames": frames,
        "width": seq.settings.width,
        "height": seq.settings.height,
        "fps": seq.settings.rate.fps(),
        "media": media,
    });
    if a.flag("dry-run") {
        out.done(Some(output.display().to_string()), plan);
        return Ok(());
    }

    let req = ExportRequest { job: &full, project: &project, sequence: sid, range, frames, output: &output, renderer: a.value("renderer").unwrap_or("auto") };
    let detail = integrate::export(&AdapterSpec::from_option(a.value("adapter")), &req, out)?;
    // Encoders exit fine on broken output; at least make sure something real landed.
    let size = std::fs::metadata(&output).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        return Err(CliError::Internal(format!("export said it finished but {} is missing or empty", output.display())));
    }
    out.done(Some(output.display().to_string()), detail);
    Ok(())
}

fn analyze<W: Write>(argv: &[String], out: &mut Progress<W>) -> CliResult<()> {
    let a = args::parse(argv, &Spec { values: &["out", "remap"], flags: &[] })?;
    let pos = a.positionals(2, "razor-cli analyze <kind> <media> [--out PATH] [--remap FROM=TO]...")?;
    let kind: AnalysisKind = serde_json::from_value(serde_json::Value::String(pos[0].clone()))
        .map_err(|_| CliError::Usage(format!("unknown analysis kind {} (one of: {ANALYSIS_KINDS})", pos[0])))?;
    let remap = prepare::remap_from_args(&a.values("remap"))?;
    let media = PathBuf::from(remap.apply(&pos[1]));
    let out_path = match a.value("out") {
        Some(o) => PathBuf::from(remap.apply(o)),
        None => {
            let name = media.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "media".into());
            media.with_file_name(format!("{name}.{}.json", pos[0]))
        }
    };
    out.start("analyze", json!({"kind": pos[0], "media": media, "output": out_path}));
    if !media.is_file() {
        return Err(CliError::MissingMedia(vec![media.display().to_string()]));
    }
    mkparent(&out_path)?;
    let detail = integrate::analyze(&AnalyzeRequest { kind, media: &media, out: &out_path }, out)?;
    out.done(Some(out_path.display().to_string()), detail);
    Ok(())
}

/// Render the same frame over and over: once without reading back (GPU only), once with a
/// readback per frame (what an export pays before encoding). Default: the demo project at
/// t=3 (two mattes), 1080x1920, 120 frames.
fn bench<W: Write>(argv: &[String], out: &mut Progress<W>) -> CliResult<()> {
    let usage = "razor-cli bench [<project.razorproj> <seconds>] [--frames N] [--size WxH] [--adapter SPEC] [--sequence ID] [--remap FROM=TO]...";
    let a = args::parse(argv, &Spec { values: &["frames", "size", "adapter", "sequence", "remap"], flags: &[] })?;
    let remap = prepare::remap_from_args(&a.values("remap"))?;
    let (project, secs) = match a.pos.as_slice() {
        [] => (demo::demo_project(), 3.0),
        [p, t] => {
            let secs: f64 = t.parse().map_err(|_| CliError::Usage(format!("bad seconds {t}\nusage: {usage}")))?;
            (prepare::load_project(Path::new(&remap.apply(p)), &remap)?.0, secs)
        }
        _ => return Err(CliError::Usage(format!("usage: {usage}"))),
    };
    let n: u64 = a.parse_value("frames")?.unwrap_or(120).max(1);
    let sid = prepare::pick_sequence(&project, a.value("sequence"))?;
    let settings = project.seq(sid).map_err(|e| CliError::Project(e.to_string()))?.settings.clone();
    let (w, h) = a.value("size").map(parse_size).transpose()?.unwrap_or((settings.width, settings.height));
    let t = prepare::frame_time(secs, settings.rate)?;
    let graph = resolve_frame(&project, sid, t).ok_or_else(|| CliError::Project(format!("sequence {sid} didn't resolve at {t}")))?;
    out.start("bench", json!({"frames": n, "size": [w, h], "time": t.secs()}));
    let (gpu, adapter, _) = gpu::open(&AdapterSpec::from_option(a.value("adapter")))?;
    out.emit(&gpu.event());
    let frame = FrameTex::new(&gpu, w, h, "bench");
    let mut renderer = integrate::renderer(&gpu);
    let mut rb = Readback::new(&gpu, w, h);
    // Warm up: pipelines, first submit, first map.
    renderer.render(&gpu, &graph, &frame)?;
    rb.read(&gpu, &frame)?;

    let t0 = Instant::now();
    for i in 0..n {
        renderer.render(&gpu, &graph, &frame)?;
        if i % 8 == 7 {
            gpu.wait()?;
        }
        out.progress("render", i + 1, n);
    }
    gpu.wait()?;
    let render_s = t0.elapsed().as_secs_f64();

    // With a readback per frame, once per readback mode (GPU-side 8-bit conversion, then the
    // raw half-float copy converted on the CPU).
    let r2 = |x: f64| (x * 100.0).round() / 100.0;
    let mut modes = Vec::new();
    for mode in [ReadbackMode::Gpu, ReadbackMode::Cpu] {
        if mode == ReadbackMode::Cpu {
            rb = Readback::with_mode(&gpu, w, h, mode);
            rb.read(&gpu, &frame)?;
        }
        let stage = format!("render+readback {mode:?}").to_lowercase();
        let t1 = Instant::now();
        for i in 0..n {
            renderer.render(&gpu, &graph, &frame)?;
            rb.read(&gpu, &frame)?;
            out.progress(&stage, i + 1, n);
        }
        let s = t1.elapsed().as_secs_f64();
        modes.push(json!({
            "mode": format!("{mode:?}").to_lowercase(),
            "fps": r2(n as f64 / s),
            "ms_per_frame": r2(s * 1000.0 / n as f64),
            "bus_mb_s": r2(rb.bytes_per_frame() as f64 * n as f64 / s / 1e6),
        }));
    }
    out.done(
        None,
        json!({
            "adapter": adapter.name,
            "backend": adapter.backend,
            "renderer": renderer.name(),
            "size": [w, h],
            "frames": n,
            "layers": graph.layers.len(),
            "render_fps": r2(n as f64 / render_s),
            "with_readback": modes,
        }),
    );
    Ok(())
}

fn demo_cmd<W: Write>(argv: &[String], out: &mut Progress<W>) -> CliResult<()> {
    let a = args::parse(argv, &Spec { values: &["with-media"], flags: &[] })?;
    let pos = a.positionals(1, "razor-cli demo <out.razorproj> [--with-media PATH]")?;
    let path = PathBuf::from(&pos[0]);
    out.start("demo", json!({}));
    mkparent(&path)?;
    let mut p = demo::demo_project();
    let media = a.value("with-media").map(|m| demo::add_media_clip(&mut p, m).to_string());
    p.save(&path).map_err(|e| CliError::io(path.display(), e))?;
    out.done(
        Some(path.display().to_string()),
        json!({"expect": {"1.0": demo::RED, "3.0": "#e97338", "7.0": demo::BACKGROUND}, "size": [1080, 1920], "media": media}),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_cmd(args: &[&str]) -> (CliResult<()>, Vec<serde_json::Value>) {
        let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut p = Progress::new(Vec::new());
        let r = run(&argv, &mut p);
        if let Err(e) = &r {
            p.error(e);
        }
        let lines = String::from_utf8(p.into_inner()).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        (r, lines)
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join("razor-cli-cmd-test");
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    #[test]
    fn usage_errors_exit_2() {
        let (r, l) = run_cmd(&["frobnicate"]);
        assert_eq!(r.as_ref().unwrap_err().exit_code(), 2);
        assert_eq!(l.last().unwrap()["kind"], "usage");
        let (r, _) = run_cmd(&["render-frame", "a.razorproj"]);
        assert!(matches!(r, Err(CliError::Usage(_))));
        let (r, _) = run_cmd(&["analyze", "vibes", "x.mov"]);
        assert!(matches!(r, Err(CliError::Usage(m)) if m.contains("transcript")));
    }

    #[test]
    fn demo_then_export_dry_run() {
        let proj = tmp("demo.razorproj");
        let (r, l) = run_cmd(&["demo", proj.to_str().unwrap()]);
        r.unwrap();
        assert_eq!(l[0]["event"], "start");
        assert_eq!(l[1]["event"], "done");

        // The job names Windows paths; the remap points them at the temp folder.
        let dir = proj.parent().unwrap().to_str().unwrap().replace('\\', "/");
        let job = tmp("job.json");
        std::fs::write(
            &job,
            serde_json::to_string(&json!({
                "project": r"C:\Users\Baron\Documents\Razor Jobs\demo.razorproj",
                "remap": [[r"C:\Users\Baron\Documents\Razor Jobs", dir]],
                "preset": {"name": "Instagram Reel"},
                "range": [1.0, 3.0],
                "output": r"C:\Users\Baron\Documents\Razor Jobs\out\demo.mp4",
            }))
            .unwrap(),
        )
        .unwrap();
        let (r, l) = run_cmd(&["export", job.to_str().unwrap(), "--dry-run"]);
        r.unwrap();
        let done = l.last().unwrap();
        assert_eq!(done["event"], "done");
        assert_eq!(done["detail"]["frames"], 60);
        assert_eq!(done["detail"]["width"], 1080);
        assert_eq!(done["output"], format!("{dir}/out/demo.mp4"));
        assert!(l.iter().any(|e| e["event"] == "warn" && e["message"].as_str().unwrap().contains(r"F:\Space\Razor\Cache")));
    }

    #[test]
    fn export_reports_missing_media() {
        let mut p = crate::demo::demo_project();
        let id: razor_core::MediaId = p.alloc();
        let mut item_media = razor_core::MediaItem {
            id,
            path: r"C:\Users\Baron\Videos\gone.mov".into(),
            name: "gone".into(),
            bin: None,
            info: razor_core::MediaInfo {
                kind: razor_core::MediaKind::Video,
                duration: razor_core::Time::from_secs(5.0),
                video: Some(Default::default()),
                audio: Vec::new(),
                container: "mov".into(),
                creation_time: None,
                timecode: None,
                file_size: 1,
            },
            proxy: None,
            label: Default::default(),
            rating: Default::default(),
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: Vec::new(),
            audio_role: None,
        };
        item_media.info.video.as_mut().unwrap().rate = razor_core::Rate::FPS_30;
        p.media.push(item_media);
        let s = p.active_sequence.unwrap();
        let v2 = p.seq(s).unwrap().video_tracks[1].id;
        p.add_clip(s, id, None, razor_core::Time::from_secs(10.0), Some(v2), None, razor_core::ops::PlaceMode::Overwrite).unwrap();
        let proj = tmp("missing.razorproj");
        p.save(&proj).unwrap();
        let job = tmp("missing.json");
        std::fs::write(&job, serde_json::to_string(&json!({"project": proj, "output": tmp("x.mp4"), "remap": [[r"C:\Users\Baron\Videos", "/nowhere"]]})).unwrap()).unwrap();
        let (r, l) = run_cmd(&["export", job.to_str().unwrap(), "--dry-run"]);
        assert!(matches!(r, Err(CliError::MissingMedia(ref m)) if m == &vec!["/nowhere/gone.mov".to_string()]), "{r:?}");
        assert_eq!(l.last().unwrap()["kind"], "missing_media");
    }

    #[test]
    fn analyze_validates_before_handing_off() {
        let (r, _) = run_cmd(&["analyze", "silences", "/definitely/not/here.wav"]);
        assert!(matches!(r, Err(CliError::MissingMedia(_))));
        let media = tmp("tone.wav");
        std::fs::write(&media, b"RIFF").unwrap();
        let (r, l) = run_cmd(&["analyze", "silences", media.to_str().unwrap()]);
        assert!(matches!(r, Err(CliError::NotLinked { krate: "razor-analysis", .. })), "{r:?}");
        assert_eq!(r.unwrap_err().exit_code(), 3);
        assert!(l[0]["detail"]["output"].as_str().unwrap().ends_with("tone.wav.silences.json"));
    }

    #[test]
    fn render_frame_cpu_draws_the_demo_without_a_gpu() {
        let proj = tmp("demo-cpu.razorproj");
        run_cmd(&["demo", proj.to_str().unwrap()]).0.unwrap();
        let out = tmp("demo-cpu {n}.png");
        let (r, l) = run_cmd(&["render-frame", proj.to_str().unwrap(), "1,3,7", out.to_str().unwrap(), "--width", "108", "--renderer", "cpu"]);
        r.unwrap();
        let done = l.last().unwrap();
        assert_eq!(done["detail"]["renderer"], "cpu");
        assert_eq!(done["detail"]["size"], json!([108, 192]));
        let frames = done["detail"]["frames"].as_array().unwrap();
        let centers: Vec<_> = frames.iter().map(|f| f["center_rgba"].clone()).collect();
        assert_eq!(centers, vec![json!([214, 40, 40, 255]), json!([233, 115, 56, 255]), json!([20, 33, 61, 255])]);
        for n in 1..=3 {
            assert!(tmp(&format!("demo-cpu {n}.png")).is_file());
        }
        // Several times need {n}.
        let (r, _) = run_cmd(&["render-frame", proj.to_str().unwrap(), "1,3", tmp("x.png").to_str().unwrap()]);
        assert!(matches!(r, Err(CliError::Usage(_))));
    }

    #[test]
    fn render_frame_cpu_refuses_what_it_cannot_draw() {
        let mut p = crate::demo::demo_project();
        let s = p.active_sequence.unwrap();
        let item = p.seq(s).unwrap().video_tracks[0].items[0].id;
        let blur = p.add_effect(s, item, "razor.blur.gaussian", None).unwrap();
        let _ = blur;
        let proj = tmp("blur.razorproj");
        p.save(&proj).unwrap();
        let (r, l) = run_cmd(&["render-frame", proj.to_str().unwrap(), "1", tmp("blur.png").to_str().unwrap(), "--size", "54x96", "--renderer", "cpu"]);
        assert!(matches!(&r, Err(CliError::Unsupported(w)) if w[0].contains("razor.blur.gaussian")), "{r:?}");
        assert_eq!(l.last().unwrap()["kind"], "unsupported");
    }

    /// A real export of the matte demo at a small size with `renderer`: encode, mux, verify,
    /// report. Encodes, so it only runs on the helper (`helper/deploy.sh --test`), never on
    /// Baron's PC.
    fn export_demo(renderer: &str) {
        let proj = tmp(&format!("export-demo-{renderer}.razorproj"));
        run_cmd(&["demo", proj.to_str().unwrap()]).0.unwrap();
        let mut preset = razor_export::preset::find(&razor_export::preset::builtin(), "instagram_reel").unwrap().clone();
        preset.video.as_mut().unwrap().size = razor_export::preset::OutputSize::Exact { width: 270, height: 480 };
        preset.video.as_mut().unwrap().speed = Some("ultrafast".into());
        let out = tmp(&format!("export-demo-{renderer}.mp4"));
        let _ = std::fs::remove_file(&out);
        let job = tmp(&format!("export-demo-{renderer}.json"));
        std::fs::write(&job, serde_json::to_string(&json!({"project": proj, "preset": preset, "range": [1.0, 3.5], "output": out})).unwrap()).unwrap();
        // RAZOR_TEST_ADAPTER picks the adapter like tests/gpu.rs (CI runs on lavapipe).
        let adapter = std::env::var("RAZOR_TEST_ADAPTER").ok().filter(|a| !a.is_empty()).unwrap_or_else(|| "auto".into());
        let (r, l) = run_cmd(&["export", job.to_str().unwrap(), "--renderer", renderer, "--adapter", &adapter]);
        r.unwrap();
        let done = l.last().unwrap();
        assert_eq!(done["event"], "done");
        let d = &done["detail"];
        assert_eq!(d["frames"], 75);
        assert_eq!(d["width"], 270);
        assert_eq!(d["verify"]["ok"], true, "{d}");
        assert_eq!(d["renderer"], renderer);
        assert!(d[renderer]["frames"].as_u64().unwrap() >= 75, "{d}");
        assert!(d["times"]["pipeline"].as_f64().unwrap() > 0.0);
        assert!(d["samples"].as_u64().unwrap() > 0);
        assert!(l.iter().any(|e| e["event"] == "progress" && e["stage"] == "render"));
        assert!(std::fs::metadata(&out).unwrap().len() > 0);
    }

    #[test]
    #[cfg_attr(windows, ignore)]
    fn export_encodes_and_verifies_the_demo_on_the_cpu() {
        export_demo("cpu");
    }

    /// Needs a GPU (the helper's HD 8570, or lavapipe with RAZOR_TEST_ADAPTER=cpu):
    /// `RAZOR_GPU_TESTS=1`, as in tests/gpu.rs.
    #[test]
    #[cfg_attr(windows, ignore)]
    fn export_encodes_and_verifies_the_demo_on_the_gpu() {
        if std::env::var("RAZOR_GPU_TESTS").map(|v| v != "1").unwrap_or(true) {
            eprintln!("skipped: set RAZOR_GPU_TESTS=1 on a machine with a GPU");
            return;
        }
        export_demo("gpu");
    }
}
