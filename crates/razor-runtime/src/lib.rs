//! The real crates wired into razor-engine's traits, so the app only creates a `Runtime` and
//! hands it a compositor.
//!
//! | Engine or library trait | Implemented here by | On top of |
//! |---|---|---|
//! | `razor_engine::DecodeService` | [`MediaDecoder`] (one per engine, from a shared [`DecodeHub`]) | `razor_media::DecodePool` + `FrameCache` |
//! | `razor_engine::AudioOut` | [`AudioPort`] per engine, on one shared [`ProgramAudio`] | `razor_audio::AudioOutput` |
//! | `razor_audio::AudioProvider` | [`MediaAudio`] | `razor_media::AudioDecoder`, child `Mixer`s for nested sequences |
//! | `razor_engine::Compositor` | [`CompositorSlot`] holding [`GpuCompositor`] (razor-render) or [`CpuCompositor`] (headless fallback) | `razor_render::Renderer` + `Uploader`; `razor_media::RgbaConverter` |
//! | `razor_engine::FrameHandle` | [`Shared<T>`](Shared): [`GpuFrame`] (pooled texture), [`CpuFrame`] (RGBA image) | an `Arc` around the picture |
//! | `razor_interchange::MediaProbe`, `razor_import::Prober` | [`MediaProber`] | `razor_media::probe` |
//!
//! In the app (share eframe's device: `razor_gpu::open_context`, then `WgpuSetup::Existing`):
//!
//! ```ignore
//! let ctx = razor_gpu::open_context(&Default::default())?;
//! let rt: Runtime<GpuFrame> = Runtime::with_gpu(RuntimeConfig::default(), &ctx.gpu);
//! rt.set_project(project_arc.clone());   // after every commit, undo, redo
//! rt.set_sequence(seq);
//! rt.play();                             // or rt.program().shuttle(..) etc.
//! // each UI frame: if let Some(p) = rt.latest() { draw &*p.frame (a razor_gpu::Frame) }
//! ```
//!
//! Headless (tests, a PC without a usable GPU): `Runtime::with_cpu_compositor` plays with
//! [`CpuCompositor`], whose `CpuFrame` is an upright RGBA image of the top media layer only.
//!
//! What a compositor gets per media layer: a [`MediaFrame`], razor-media's `VideoFrame` in its
//! native layout (not rotated: apply `video.rotation`), plus `display_size`, the ORIGINAL
//! file's upright size. Proxy frames (`video.from_proxy`) are smaller; the GPU compositor
//! hands razor-render that size as `FrameSources::native_size` so they line up.
//!
//! Threads: the decode pool's workers plus one reply forwarder; for the one audio output a
//! mixer thread, a device thread and a decoder pre-opener; the render thread; one thread per
//! engine.
//!
//! Sound in tests: `RuntimeConfig::mute` decodes and mixes for real but sends the device
//! silence (see [`Muted`]); `audio: None` runs without any audio device.

pub mod audio;
pub mod cpu;
pub mod decode;
#[cfg(feature = "gpu")]
pub mod gpu;
pub mod handle;
pub mod probe;
pub mod runtime;
mod timer;

pub use audio::{AudioPort, AudioStats, MediaAudio, Muted, ProgramAudio, silent_graph, source_graph};
pub use cpu::CpuCompositor;
pub use decode::{DecodeHub, MediaDecoder, MediaFrame, file_media_id, shows_at};
#[cfg(feature = "gpu")]
pub use gpu::{GpuCompositor, GpuFrame, GpuStats, GpuTexture};
pub use handle::{CpuFrame, FrameBytes, Shared};
pub use probe::MediaProber;
pub use runtime::{CompositorSlot, Runtime, RuntimeConfig};
pub use timer::FineTimer;
