//! Opening a GPU with no window: list adapters on every backend, pick one, make a device.
//!
//! On the helper (`razor-cli info` there):
//! - Vulkan: the HD 8570 as "AMD Radeon R7 200 Series (RADV OLAND)", plus llvmpipe (CPU).
//! - GL: Mesa's surfaceless EGL. The HD 7670 (TeraScale, no Vulkan) is only reachable here,
//!   and only cleanly under `only7670` with `EGL_PLATFORM=surfaceless`.
//!
//! `auto` never picks a CPU adapter: a llvmpipe render would be correct but painfully slow,
//! so it has to be asked for (`--adapter cpu`).

use crate::error::{CliError, CliResult};
use crate::frame::FRAME_FORMAT;
use razor_core::helper::HelperEvent;
use serde::Serialize;
use std::sync::{Arc, Mutex};

/// Device, queue and what we know about them. Converts to `razor_gpu::Gpu` once razor-gpu is
/// linked (see `integrate.rs`): the fields line up.
pub struct GpuCtx {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: Arc<wgpu::AdapterInfo>,
    pub limits: wgpu::Limits,
    /// Usages frame textures get here. STORAGE_BINDING only where the adapter allows it for
    /// the frame format (not every GL driver does).
    pub frame_usage: wgpu::TextureUsages,
    errors: Arc<Mutex<Vec<String>>>,
}

impl GpuCtx {
    /// Errors the device reported since the last call (validation, out of memory, lost).
    pub fn take_errors(&self) -> Vec<String> {
        std::mem::take(&mut *self.errors.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Block until every submitted command finished, then surface any device error.
    pub fn wait(&self) -> CliResult<()> {
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| CliError::Gpu(format!("poll: {e}")))?;
        let errs = self.take_errors();
        if errs.is_empty() { Ok(()) } else { Err(CliError::Gpu(errs.join("; "))) }
    }

    pub fn event(&self) -> HelperEvent {
        HelperEvent::Gpu {
            name: self.info.name.clone(),
            backend: self.info.backend.to_str().to_string(),
            device_type: device_type_str(self.info.device_type).into(),
            driver: self.info.driver.clone(),
            driver_info: self.info.driver_info.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct FormatSupport {
    pub render: bool,
    pub blend: bool,
    pub filter: bool,
    pub storage: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AdapterReport {
    /// Position in `razor-cli info`'s list (`--adapter N`).
    pub index: usize,
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
    pub vendor: u32,
    pub device: u32,
    pub pci_bus: String,
    /// What the adapter can do with Razor's frame format (Rgba16Float).
    pub frame_format: FormatSupport,
    pub max_texture_2d: u32,
    pub max_buffer_size: u64,
    pub max_uniform_binding: u64,
    pub max_compute_invocations: u32,
    pub webgpu_compliant: bool,
    /// Can render Razor frames: frame format renderable, blendable and filterable.
    pub usable: bool,
}

pub fn device_type_str(t: wgpu::DeviceType) -> &'static str {
    match t {
        wgpu::DeviceType::DiscreteGpu => "discrete_gpu",
        wgpu::DeviceType::IntegratedGpu => "integrated_gpu",
        wgpu::DeviceType::VirtualGpu => "virtual_gpu",
        wgpu::DeviceType::Cpu => "cpu",
        wgpu::DeviceType::Other => "other",
    }
}

/// `--adapter` values.
#[derive(Clone, Debug, PartialEq)]
pub enum AdapterSpec {
    /// Best non-CPU adapter that can render frames: Vulkan before DX12 before GL, discrete
    /// before integrated.
    Auto,
    /// Best non-CPU adapter on one backend: `vulkan`, `gl`, `dx12`, `metal`.
    Backend(String),
    /// A CPU rasterizer (llvmpipe, WARP). Slow, for checking output only.
    Cpu,
    /// Position in `razor-cli info`'s list.
    Index(usize),
    /// First usable adapter whose name contains this (any case), e.g. `OLAND`, `TURKS`.
    Name(String),
}

impl AdapterSpec {
    pub fn parse(s: &str) -> AdapterSpec {
        let l = s.trim().to_lowercase();
        match l.as_str() {
            "" | "auto" => AdapterSpec::Auto,
            "vulkan" | "gl" | "dx12" | "metal" => AdapterSpec::Backend(l),
            "cpu" => AdapterSpec::Cpu,
            _ => match l.trim_start_matches('#').parse::<usize>() {
                Ok(i) => AdapterSpec::Index(i),
                Err(_) => AdapterSpec::Name(s.trim().to_string()),
            },
        }
    }

    /// `--adapter`, else `RAZOR_ADAPTER`, else auto.
    pub fn from_option(opt: Option<&str>) -> AdapterSpec {
        match opt {
            Some(s) => AdapterSpec::parse(s),
            None => std::env::var("RAZOR_ADAPTER").map(|s| AdapterSpec::parse(&s)).unwrap_or(AdapterSpec::Auto),
        }
    }

    /// Backends worth starting for this spec (GL init is skipped when Vulkan was asked for).
    pub fn backends(&self) -> wgpu::Backends {
        match self {
            AdapterSpec::Backend(b) => match b.as_str() {
                "vulkan" => wgpu::Backends::VULKAN,
                "gl" => wgpu::Backends::GL,
                "dx12" => wgpu::Backends::DX12,
                "metal" => wgpu::Backends::METAL,
                _ => all_backends(),
            },
            _ => all_backends(),
        }
    }
}

pub fn all_backends() -> wgpu::Backends {
    wgpu::Backends::VULKAN | wgpu::Backends::GL | wgpu::Backends::DX12 | wgpu::Backends::METAL
}

fn backend_rank(b: &str) -> u32 {
    match b {
        "vulkan" | "metal" => 3,
        "dx12" => 2,
        "gl" => 1,
        _ => 0,
    }
}

fn type_rank(t: &str) -> u32 {
    match t {
        "discrete_gpu" => 3,
        "integrated_gpu" => 2,
        "virtual_gpu" | "other" => 1,
        _ => 0,
    }
}

/// Score for `auto`; None when the adapter must not be picked automatically.
pub fn auto_score(r: &AdapterReport) -> Option<u32> {
    (r.usable && r.device_type != "cpu").then(|| backend_rank(&r.backend) * 10 + type_rank(&r.device_type))
}

fn best(reports: &[AdapterReport], keep: impl Fn(&AdapterReport) -> bool) -> Option<usize> {
    let mut best: Option<(u32, usize)> = None;
    for r in reports.iter().filter(|r| keep(r)) {
        if let Some(s) = auto_score(r) {
            if best.map(|(b, _)| s > b).unwrap_or(true) {
                best = Some((s, r.index));
            }
        }
    }
    best.map(|(_, i)| i)
}

fn listing(reports: &[AdapterReport]) -> String {
    if reports.is_empty() {
        return "no adapters at all".into();
    }
    reports
        .iter()
        .map(|r| format!("#{} {} ({}, {}{})", r.index, r.name, r.backend, r.device_type, if r.usable { "" } else { ", can't render frames" }))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Which adapter `spec` means. Pure, so the policy is testable without a GPU.
pub fn pick(reports: &[AdapterReport], spec: &AdapterSpec) -> CliResult<usize> {
    let found = match spec {
        AdapterSpec::Auto => best(reports, |_| true),
        AdapterSpec::Backend(b) => best(reports, |r| &r.backend == b),
        AdapterSpec::Cpu => reports.iter().find(|r| r.usable && r.device_type == "cpu").map(|r| r.index),
        AdapterSpec::Index(i) => match reports.iter().find(|r| r.index == *i) {
            Some(r) if r.usable => Some(r.index),
            Some(r) => return Err(CliError::Gpu(format!("adapter #{i} ({}) can't render Razor frames (Rgba16Float render/blend/filter)", r.name))),
            None => None,
        },
        AdapterSpec::Name(n) => {
            let n = n.to_lowercase();
            reports.iter().find(|r| r.usable && r.name.to_lowercase().contains(&n)).map(|r| r.index)
        }
    };
    found.ok_or_else(|| CliError::Gpu(format!("no adapter matches {spec:?}. Found: {}", listing(reports))))
}

fn instance(backends: wgpu::Backends) -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = backends;
    desc.flags = wgpu::InstanceFlags::from_env_or_default();
    desc.backend_options = wgpu::BackendOptions::from_env_or_default();
    wgpu::Instance::new(desc)
}

fn report(index: usize, a: &wgpu::Adapter) -> AdapterReport {
    let info = a.get_info();
    let limits = a.limits();
    let ff = a.get_texture_format_features(FRAME_FORMAT);
    let frame_format = FormatSupport {
        render: ff.allowed_usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT),
        blend: ff.flags.contains(wgpu::TextureFormatFeatureFlags::BLENDABLE),
        filter: ff.flags.contains(wgpu::TextureFormatFeatureFlags::FILTERABLE),
        storage: ff.allowed_usages.contains(wgpu::TextureUsages::STORAGE_BINDING),
    };
    let usable = frame_format.render && frame_format.blend && frame_format.filter;
    AdapterReport {
        index,
        name: info.name.clone(),
        backend: info.backend.to_str().to_string(),
        device_type: device_type_str(info.device_type).into(),
        driver: info.driver.clone(),
        driver_info: info.driver_info.clone(),
        vendor: info.vendor,
        device: info.device,
        pci_bus: info.device_pci_bus_id.clone(),
        frame_format,
        max_texture_2d: limits.max_texture_dimension_2d,
        max_buffer_size: limits.max_buffer_size,
        max_uniform_binding: limits.max_uniform_buffer_binding_size,
        max_compute_invocations: limits.max_compute_invocations_per_workgroup,
        webgpu_compliant: a.get_downlevel_capabilities().is_webgpu_compliant(),
        usable,
    }
}

/// Every adapter on `backends`, in a stable order (the `index` in each report).
pub fn enumerate(backends: wgpu::Backends) -> Vec<(wgpu::Adapter, AdapterReport)> {
    let inst = instance(backends);
    let adapters = pollster::block_on(inst.enumerate_adapters(backends));
    adapters.into_iter().enumerate().map(|(i, a)| {
        let r = report(i, &a);
        (a, r)
    }).collect()
}

/// Pick an adapter for `spec` and open a device on it with everything the adapter offers.
/// Returns the context, the chosen adapter's report and the full list.
pub fn open(spec: &AdapterSpec) -> CliResult<(GpuCtx, AdapterReport, Vec<AdapterReport>)> {
    let list = enumerate(spec.backends());
    let reports: Vec<AdapterReport> = list.iter().map(|(_, r)| r.clone()).collect();
    let i = pick(&reports, spec)?;
    let (adapter, rep) = list.into_iter().find(|(_, r)| r.index == i).expect("picked from this list");
    let ctx = open_adapter(&adapter, &rep)?;
    Ok((ctx, rep, reports))
}

pub fn open_adapter(adapter: &wgpu::Adapter, rep: &AdapterReport) -> CliResult<GpuCtx> {
    let limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("razor-cli"),
        required_features: wgpu::Features::empty(),
        required_limits: limits.clone(),
        ..Default::default()
    }))
    .map_err(|e| CliError::Gpu(format!("opening {} ({}): {e}", rep.name, rep.backend)))?;
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = errors.clone();
    device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
        sink.lock().unwrap_or_else(|p| p.into_inner()).push(e.to_string());
    }));
    let sink = errors.clone();
    device.set_device_lost_callback(move |reason, msg| {
        sink.lock().unwrap_or_else(|p| p.into_inner()).push(format!("device lost ({reason:?}): {msg}"));
    });
    let mut frame_usage = wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::RENDER_ATTACHMENT
        | wgpu::TextureUsages::COPY_SRC
        | wgpu::TextureUsages::COPY_DST;
    if rep.frame_format.storage {
        frame_usage |= wgpu::TextureUsages::STORAGE_BINDING;
    }
    Ok(GpuCtx { device, queue, info: Arc::new(adapter.get_info()), limits, frame_usage, errors })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(index: usize, name: &str, backend: &str, ty: &str, usable: bool) -> AdapterReport {
        AdapterReport {
            index,
            name: name.into(),
            backend: backend.into(),
            device_type: ty.into(),
            driver: String::new(),
            driver_info: String::new(),
            vendor: 0,
            device: 0,
            pci_bus: String::new(),
            frame_format: FormatSupport { render: usable, blend: usable, filter: usable, storage: usable },
            max_texture_2d: 16384,
            max_buffer_size: 1 << 30,
            max_uniform_binding: 65536,
            max_compute_invocations: 256,
            webgpu_compliant: true,
            usable,
        }
    }

    /// What the helper reports with both GPUs visible.
    fn helper() -> Vec<AdapterReport> {
        vec![
            r(0, "llvmpipe (LLVM 19.1.7, 256 bits)", "vulkan", "cpu", true),
            r(1, "AMD Radeon R7 200 Series (RADV OLAND)", "vulkan", "discrete_gpu", true),
            r(2, "AMD TURKS (DRM 2.50.0 / 6.12.0, LLVM 19.1.7)", "gl", "other", true),
        ]
    }

    #[test]
    fn auto_prefers_vulkan_gpu_never_cpu() {
        assert_eq!(pick(&helper(), &AdapterSpec::Auto).unwrap(), 1);
        let cpu_only = vec![r(0, "llvmpipe", "vulkan", "cpu", true)];
        assert!(matches!(pick(&cpu_only, &AdapterSpec::Auto), Err(CliError::Gpu(_))));
        assert_eq!(pick(&cpu_only, &AdapterSpec::Cpu).unwrap(), 0);
    }

    #[test]
    fn backend_name_and_index() {
        let h = helper();
        assert_eq!(pick(&h, &AdapterSpec::parse("gl")).unwrap(), 2);
        assert_eq!(pick(&h, &AdapterSpec::parse("turks")).unwrap(), 2);
        assert_eq!(pick(&h, &AdapterSpec::parse("OLAND")).unwrap(), 1);
        assert_eq!(pick(&h, &AdapterSpec::parse("#0")).unwrap(), 0);
        assert_eq!(pick(&h, &AdapterSpec::parse("2")).unwrap(), 2);
        assert!(pick(&h, &AdapterSpec::parse("9")).is_err());
        assert!(pick(&h, &AdapterSpec::parse("dx12")).is_err());
    }

    #[test]
    fn unusable_adapters_are_refused_with_a_reason() {
        let mut h = helper();
        h[1].usable = false;
        assert_eq!(pick(&h, &AdapterSpec::Auto).unwrap(), 2, "falls back to GL");
        match pick(&h, &AdapterSpec::Index(1)) {
            Err(CliError::Gpu(m)) => assert!(m.contains("can't render"), "{m}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn spec_parsing() {
        assert_eq!(AdapterSpec::parse("Auto"), AdapterSpec::Auto);
        assert_eq!(AdapterSpec::parse("VULKAN"), AdapterSpec::Backend("vulkan".into()));
        assert_eq!(AdapterSpec::parse("cpu"), AdapterSpec::Cpu);
        assert_eq!(AdapterSpec::parse("#3"), AdapterSpec::Index(3));
        assert_eq!(AdapterSpec::parse("Radeon HD"), AdapterSpec::Name("Radeon HD".into()));
        assert_eq!(AdapterSpec::Backend("gl".into()).backends(), wgpu::Backends::GL);
    }
}
