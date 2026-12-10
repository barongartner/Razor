//! Razor. The app-shell agent owns this file, `app.rs`, `ctx.rs`, `panel.rs`, `theme.rs`,
//! `timeline/`, `monitors/` and `shell/`. The panels agent owns `panels/` (picked up
//! automatically: build.rs sets `razor_panels` when `src/panels/mod.rs` exists).
//!
//! Usage:
//!   Razor.exe [project.razorproj] [media...]    open the project, import the media
//!   Razor.exe --new-instance ...                  don't hand the files to a Razor that's open
//!   Razor.exe mcp --port P --token T      the MCP bridge Claude talks to (razor-ai)
//!   Razor.exe demo <out.razorproj> [cuts]     write the demo edit used for screenshots
//!   Razor.exe gpus                        list GPUs and the one Razor would pick
//!
//! Env: RAZOR_GPU=dx12|vulkan|amd|intel|cpu picks the GPU (cpu: a software adapter); RAZOR_SHOT / RAZOR_BENCH (see
//! shell/shot.rs) render screenshots and benchmarks; RAZOR_SHOT_SIZE=<w>x<h> sizes the screenshot window.
//! RAZOR_PROFILE=1 also logs the time from process start to the first painted frame.
//! RAZOR_NO_ASSOC=1 leaves the .razorproj registration alone; RAZOR_SINGLE=1 makes a cargo build
//! use the single-instance handoff too (installed builds always do, see src/desktop).
//! RAZOR_FAULT=<configure|configure-idle|acquire|validation|lost|panic>@<frame>,... injects GPU
//! failures and a crash to prove recovery (wire/recover.rs); RAZOR_GPU_STRICT=1 keeps wgpu's
//! panicking error handler; RAZOR_GPU_RELAUNCH=1 answers a lost device with a new process on the
//! crash autosave (`--reopen-autosave <file> [--as <project>]`, the fallback when eframe can't
//! start again) instead of a new device in this one.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod cut;
mod creative;
#[path = "creative/shot.rs"]
mod creative_shot;
mod ctx;
mod desktop;
mod dialogs;
mod gaps;
mod icons;
mod items;
mod monitors;
mod panel;
mod panels;
mod profile;
mod shell;
mod theme;
mod timeline;
mod wire;

use eframe::egui;
use eframe::wgpu;
use razor_core::Project;
use std::path::PathBuf;
use std::sync::Arc;

/// Score an adapter: the R7 (AMD) on DX12 first, Vulkan next, then the Intel HD 4600. The GT
/// 730 is never used. Software adapters only with `RAZOR_GPU=llvmpipe` (headless tests).
fn adapter_score(info: &wgpu::AdapterInfo, prefer: &str) -> Option<i32> {
    // RAZOR_GPU naming an adapter picks it, software ones included (`llvmpipe` for tests).
    if prefer.len() > 2 && !matches!(prefer, "dx12" | "vulkan" | "amd" | "intel" | "cpu") && info.name.to_ascii_lowercase().contains(prefer) {
        return Some(1000);
    }
    // RAZOR_GPU=cpu allows any software adapter (llvmpipe), for screenshots on machines with no GPU.
    if info.name.contains("GT 730") || (info.device_type == wgpu::DeviceType::Cpu && prefer != "cpu") {
        return None;
    }
    let mut s = match info.vendor {
        0x1002 => 300,
        0x8086 => 200,
        0x10de => 50,
        _ => 100,
    };
    s += match info.backend {
        wgpu::Backend::Dx12 => 20,
        wgpu::Backend::Vulkan => 10,
        _ => 0,
    };
    if info.device_type == wgpu::DeviceType::DiscreteGpu {
        s += 5;
    }
    match prefer {
        "intel" if info.vendor == 0x8086 => s += 500,
        "amd" if info.vendor == 0x1002 => s += 500,
        _ => {}
    }
    Some(s)
}

fn gpu_pref() -> String {
    std::env::var("RAZOR_GPU").unwrap_or_default().to_ascii_lowercase()
}

fn backends(pref: &str) -> wgpu::Backends {
    match pref {
        "dx12" => wgpu::Backends::DX12,
        "vulkan" => wgpu::Backends::VULKAN,
        _ => wgpu::Backends::DX12 | wgpu::Backends::VULKAN,
    }
}

fn wgpu_options(bench: bool, shared: Option<&razor_gpu::GpuContext>) -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{SurfaceConfig, WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
    let pref = gpu_pref();
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = backends(&pref);
    setup.power_preference = wgpu::PowerPreference::HighPerformance;
    let p2 = pref.clone();
    setup.native_adapter_selector = Some(Arc::new(move |adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| {
        let mut best: Option<(i32, &wgpu::Adapter)> = None;
        for a in adapters {
            let info = a.get_info();
            let ok_surface = surface.map(|s| a.is_surface_supported(s)).unwrap_or(true);
            let score = adapter_score(&info, &p2).filter(|_| ok_surface);
            eprintln!("Razor: adapter {} ({:?}, vendor {:#06x}) score {:?}", info.name, info.backend, info.vendor, score);
            if let Some(s) = score {
                if best.map(|b| s > b.0).unwrap_or(true) {
                    best = Some((s, a));
                }
            }
        }
        best.map(|b| b.1.clone()).ok_or_else(|| "no usable GPU (the GT 730 is excluded)".to_string())
    }));
    let surface = if bench {
        SurfaceConfig { present_mode: wgpu::PresentMode::AutoNoVsync, desired_maximum_frame_latency: Some(1) }
    } else {
        SurfaceConfig::LOW_LATENCY
    };
    // The device razor-gpu opened (renderer, scopes and egui on one device), else eframe's own.
    let wgpu_setup = match shared {
        Some(c) => wire::gpu::existing(c),
        None => WgpuSetup::CreateNew(setup),
    };
    // Failed frame acquires skip, reconfigure or make a new surface, never panic
    // (wire/recover.rs).
    WgpuConfiguration { surface, wgpu_setup, on_surface_status: wire::recover::on_surface_status() }
}

fn list_gpus() {
    let pref = gpu_pref();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: backends(&pref), ..wgpu::InstanceDescriptor::new_without_display_handle() });
    let adapters = pollster_block(instance.enumerate_adapters(backends(&pref)));
    let mut best: Option<(i32, String)> = None;
    for a in &adapters {
        let i = a.get_info();
        let s = adapter_score(&i, &pref);
        println!("{:<40} {:?}  vendor {:#06x}  {:?}  driver {}  score {:?}", i.name, i.backend, i.vendor, i.device_type, i.driver_info, s);
        if let Some(s) = s {
            if best.as_ref().map(|b| s > b.0).unwrap_or(true) {
                best = Some((s, format!("{} ({:?})", i.name, i.backend)));
            }
        }
    }
    println!("Razor would use: {}", best.map(|b| b.1).unwrap_or_else(|| "nothing".into()));
}

/// Tiny executor for the one async wgpu call in `gpus` (no extra dependency).
fn pollster_block<F: std::future::Future>(f: F) -> F::Output {
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
    fn noop(_: *const ()) {}
    fn clone(p: *const ()) -> RawWaker {
        RawWaker::new(p, &VTABLE)
    }
    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
    let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

fn main() {
    desktop::startup::mark_main();
    // `Razor mcp --port P --token T`: Claude Code's MCP server process. It relays stdio to the
    // running editor's tool server and never opens a window.
    if let Some(code) = razor_ai::bridge::main_if_mcp() {
        std::process::exit(code);
    }
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("demo") => {
            let Some(out) = args.get(2) else {
                eprintln!("usage: Razor demo <out.razorproj> [cuts]");
                std::process::exit(2);
            };
            let cuts = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(120);
            let Some(prober) = shell::import::FfprobeProber::find() else {
                eprintln!("Razor: ffprobe.exe not found");
                std::process::exit(1);
            };
            match shell::demo::build(&prober, cuts) {
                Ok(p) => {
                    if let Err(e) = p.save(std::path::Path::new(out)) {
                        eprintln!("Razor: couldn't write {out}: {e}");
                        std::process::exit(1);
                    }
                    let s = p.active().unwrap();
                    println!("Wrote {out}: {} items, {}", s.items().count(), s.duration().timecode(s.settings.rate));
                }
                Err(e) => {
                    eprintln!("Razor: {e}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some("gpus") => {
            list_gpus();
            return;
        }
        _ => {}
    }

    let shot = shell::shot::ShotPlan::from_env();
    // `Razor.exe <file.razorproj> [media...]`: Explorer's open command and the jump list.
    let (launch, flags) = desktop::launch::Launch::parse(&args[1..]);
    let launch = launch.resolve(&std::env::current_dir().unwrap_or_default());
    // One Razor at a time: a second launch gives its files to the one that's open and exits.
    // A self-restart after a lost GPU device (wire/recover.rs `relaunch`) runs on its own: the
    // Razor it replaces may still hold the handoff while it exits.
    let reopen = wire::recover::reopen_args(&args);
    let instance = if reopen.is_none() && single_instance(shot.is_some(), flags.new_instance) {
        match desktop::instance::claim(&desktop::instance::dir(), &launch) {
            desktop::instance::Claim::Primary(i) => {
                eprintln!("Razor: later launches hand their files over on 127.0.0.1:{}", i.info.port);
                Some(Arc::new(i))
            }
            desktop::instance::Claim::Forwarded { pid } => {
                desktop::bring_to_front(pid);
                eprintln!("Razor: handed the files to the Razor that's open (process {pid})");
                return;
            }
            desktop::instance::Claim::Alone(why) => {
                eprintln!("Razor: running as a separate Razor: {why}");
                None
            }
        }
    } else {
        None
    };
    // The GPU device opens while the project loads (after the handoff above: a launch that only
    // passes its files on never touches the GPU).
    let gpu_open = std::thread::Builder::new().name("razor-gpu-open".into()).spawn(|| desktop::startup::step("open GPU device", wire::gpu::open)).ok();
    let mut startup_imports = launch.imports.clone();
    let mut path: Option<PathBuf> = launch.project.clone();
    // The self-restart's project: the crash autosave,
    // saved to the original file. It isn't a crash to offer back.
    let mut reopened = None;
    let mut reopen_view = None;
    if let Some((file, original)) = &reopen {
        reopen_view = wire::recover::ViewFile::read(file);
        match Project::load(file) {
            Ok(p) => {
                eprintln!("Razor: reopened {} after a GPU reset", file.display());
                shell::crash::dismiss();
                reopened = Some(p);
                path = original.clone();
                // The flags' values aren't files to open.
                startup_imports.clear();
            }
            Err(e) => eprintln!("Razor: couldn't reopen {}: {e}", file.display()),
        }
    }
    if let Some(s) = &shot {
        if let Some(p) = &s.project {
            path = Some(p.clone());
        }
    }
    let mut project = None;
    if let Some(mut p) = reopened {
        // Unsaved until Baron saves it.
        p.revision += 1;
        project = Some(p);
    }
    if let Some(n) = shot.as_ref().and_then(|s| s.demo).filter(|_| project.is_none()) {
        if let Some(prober) = shell::import::FfprobeProber::find() {
            match shell::demo::build(&prober, n) {
                Ok(p) => project = Some(p),
                Err(e) => eprintln!("Razor: demo failed: {e}"),
            }
        }
        path = None;
    }
    if shot.is_some() {
        startup_imports.clear();
    }
    let project = match (project, &path) {
        (Some(p), _) => p,
        (None, Some(p)) => match desktop::startup::step("load project", || Project::load(p)) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("Razor: couldn't open {}: {e}", p.display());
                path = None;
                Project::new_blank("Untitled")
            }
        },
        (None, None) => Project::new_blank("Untitled"),
    };

    let bench = shot.as_ref().map(|s| s.bench.is_some()).unwrap_or(false) || std::env::var_os("RAZOR_SHOT_PERF").is_some();
    let settings_dir = shell::paths::settings_dir();
    let _ = std::fs::create_dir_all(&settings_dir);
    // A crash writes a crash autosave and a log first (shell/crash.rs).
    shell::crash::install_panic_hook();
    let (mut project, mut path, mut shot, mut gpu_open) = (project, path, shot, gpu_open);
    let mut restored: Option<wire::recover::Restart> = None;
    loop {
        // After a lost device: wait a moment (the driver resets), then a new device.
        if let Some(r) = &restored {
            std::thread::sleep(wire::recover::restart_delay(r.attempts));
        }
        let gpu_ctx = match gpu_open.take() {
            Some(h) => desktop::startup::step("wait for the GPU device", || h.join().ok().flatten()),
            None => wire::gpu::open(),
        };
        let gpu_ctx2 = gpu_ctx.clone();
        let options = eframe::NativeOptions {
            viewport: viewport(shot.is_some()),
            renderer: eframe::Renderer::Wgpu,
            wgpu_options: wgpu_options(bench, gpu_ctx.as_ref()),
            persist_window: shot.is_none(),
            persistence_path: Some(settings_dir.join("Window.ron")),
            clipboard_shortcuts: false,
            dithering: false,
            ..Default::default()
        };
        let carry = restored.take();
        let view = reopen_view.take();
        let restarting = carry.as_ref().map(|r| (r.autosave.clone(), r.path.clone()));
        let (inst, imports) = (instance.clone(), std::mem::take(&mut startup_imports));
        let res = eframe::run_native(
            "Razor",
            options,
            Box::new(move |cc| {
                let mut app = desktop::startup::step("RazorApp::new", || app::RazorApp::new(cc, project, path, shot, gpu_ctx2));
                app.desktop.attach(inst, imports, &cc.egui_ctx);
                if let Some(r) = carry {
                    wire::recover::restore(&mut app, r);
                } else if let Some(v) = view {
                    v.apply(&mut app);
                }
                Ok(Box::new(app))
            }),
        );
        drop(gpu_ctx);
        // The app closed because the GPU device was lost: run it again on a new one.
        if let Some(r) = wire::recover::take_restart() {
            // The old app's runtime and workers stop on drop; give them a moment to let go.
            wire::recover::wait_released(std::time::Duration::from_secs(3));
            // RAZOR_GPU_RELAUNCH=1: take the fallback (a new process) instead, to prove it.
            if std::env::var_os("RAZOR_GPU_RELAUNCH").is_some_and(|v| v != "0") && wire::recover::relaunch(r.autosave.as_deref(), r.path.as_deref()) {
                std::process::exit(0);
            }
            if r.attempts <= wire::recover::MAX_RESTARTS {
                eprintln!("Razor: reopening the editor on a new GPU device (attempt {})", r.attempts);
                project = r.project.clone();
                path = r.path.clone();
                shot = r.shot.clone();
                restored = Some(r);
                continue;
            }
            eprintln!("Razor: the GPU kept failing ({} resets in a row); the crash autosave has the project", r.attempts);
            std::process::exit(3);
        }
        if let Err(e) = res {
            eprintln!("Razor: {e}");
            // eframe couldn't start again on the new device: a fresh process on the crash
            // autosave instead, and this one leaves quietly.
            if let Some((autosave, original)) = restarting {
                if wire::recover::relaunch(autosave.as_deref(), original.as_deref()) {
                    std::process::exit(0);
                }
            }
            std::process::exit(1);
        }
        break;
    }
}

/// Use the single-instance handoff? Not for screenshot runs or `--new-instance`, and a cargo
/// build only with RAZOR_SINGLE=1 (so a test build never hands its files to Baron's Razor).
fn single_instance(shot: bool, new_instance: bool) -> bool {
    let env = std::env::var("RAZOR_SINGLE").ok();
    if shot || new_instance || env.as_deref() == Some("0") {
        return false;
    }
    let dev = std::env::current_exe().map(|e| desktop::assoc::is_dev_build(&e)).unwrap_or(false);
    !dev || env.is_some_and(|v| !v.is_empty())
}

/// The main window: maximized, or a fixed size for screenshots (1904x1150 unless
/// RAZOR_SHOT_SIZE=<w>x<h>).
fn viewport(shot: bool) -> egui::ViewportBuilder {
    let mut viewport = egui::ViewportBuilder::default().with_title("Razor").with_min_inner_size([960.0, 600.0]).with_app_id("razor");
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/app/razor-256.png")) {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    let shot_size = std::env::var("RAZOR_SHOT_SIZE").ok().and_then(|v| {
        let (w, h) = v.trim().split_once('x')?;
        Some([w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?])
    });
    if shot { viewport.with_inner_size(shot_size.unwrap_or([1904.0, 1150.0])).with_position([8.0, 8.0]) } else { viewport.with_inner_size([1600.0, 980.0]).with_maximized(true) }
}
