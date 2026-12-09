//! The one GPU device Razor uses. razor-gpu opens it; eframe gets it through
//! `WgpuSetup::Existing`, so egui, the compositor, the scopes and the monitors share a device
//! and textures move between them without copies.

use razor_gpu::{GpuContext, OpenOptions};

/// `RAZOR_GPU` picks a backend (`dx12`, `vulkan`, `gl`) or an adapter by name (`amd`, `intel`,
/// `llvmpipe` for software Vulkan in tests). Unset: razor-gpu's choice (Vulkan first, the GT
/// 730 and software adapters never).
pub fn options() -> OpenOptions {
    let pref = std::env::var("RAZOR_GPU").unwrap_or_default().trim().to_ascii_lowercase();
    match pref.as_str() {
        // An empty adapter string means "no name filter" (it also keeps razor-gpu from reading
        // RAZOR_GPU as an adapter name).
        "dx12" | "d3d12" | "vulkan" | "vk" | "gl" | "gles" => OpenOptions { backend: Some(pref.clone()), adapter: Some(String::new()) },
        "" => OpenOptions { backend: None, adapter: Some(String::new()) },
        name => OpenOptions { backend: None, adapter: Some(name.to_string()) },
    }
}

pub fn open() -> Option<GpuContext> {
    match razor_gpu::open_context(&options()) {
        Ok(c) => {
            eprintln!("Razor: GPU {}", c.gpu.describe());
            Some(c)
        }
        Err(e) => {
            eprintln!("Razor: razor-gpu couldn't open a GPU ({e}); the UI makes its own device and preview is off");
            None
        }
    }
}

/// eframe's wgpu setup on the shared device.
pub fn existing(ctx: &GpuContext) -> eframe::egui_wgpu::WgpuSetup {
    eframe::egui_wgpu::WgpuSetup::Existing(eframe::egui_wgpu::WgpuSetupExisting {
        instance: ctx.instance.clone(),
        adapter: ctx.adapter.clone(),
        device: ctx.gpu.device.clone(),
        queue: ctx.gpu.queue.clone(),
    })
}
