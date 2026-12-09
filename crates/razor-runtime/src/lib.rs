//! The real crates wired into razor-engine's traits, so the app only creates a `Runtime` and
//! hands it a compositor.
//!
//! | Engine or library trait | Implemented here by | On top of |
//! |---|---|---|
//! | `razor_engine::DecodeService` | [`MediaDecoder`] (one per engine, from a shared [`DecodeHub`]) | `razor_media::DecodePool` + `FrameCache` |
//! | `razor_engine::AudioOut` | [`ProgramAudio`] | `razor_audio::AudioOutput` |
//! | `razor_audio::AudioProvider` | [`MediaAudio`] | `razor_media::AudioDecoder`, child `Mixer`s for nested sequences |
//! | `razor_engine::Compositor` | [`CompositorSlot`] (the app's compositor goes in it), [`CpuCompositor`] (fallback) | razor-render later; `razor_media::RgbaConverter` now |
//! | `razor_engine::FrameHandle` | [`Shared<T>`](Shared) (`CpuFrame`, `GpuFrame` with feature `gpu`) | an `Arc` around the picture |
//! | `razor_interchange::MediaProbe`, `razor_import::Prober` | [`MediaProber`] | `razor_media::probe` |
//!
//! In the app:
//!
//! ```ignore
//! let rt: Runtime<GpuFrame> = Runtime::new(RuntimeConfig::default());
//! rt.set_compositor(razor_render::Compositor::new(&gpu)?);  // Input = MediaFrame, Output = GpuFrame
//! rt.set_project(project_arc.clone());                      // after every commit, undo, redo
//! rt.set_sequence(seq);
//! rt.play();                                                // or rt.program().shuttle(..) etc.
//! // each UI frame: if let Some(p) = rt.latest() { draw p.frame }
//! ```
//!
//! Until razor-render lands, `Runtime::with_cpu_compositor` plays with [`CpuCompositor`]
//! (`CpuFrame` is an upright RGBA image: upload it to an egui texture).
//!
//! What razor-render's compositor gets per media layer: a [`MediaFrame`], razor-media's
//! `VideoFrame` in its native layout (not rotated: apply `video.rotation`), plus
//! `display_size`, the ORIGINAL file's upright size. Proxy frames (`video.from_proxy`) are
//! smaller and must be drawn at `display_size` so they line up with the original.
//!
//! Threads: the decode pool's workers plus one reply forwarder; per audio output a mixer
//! thread, a device thread and a decoder pre-opener; the render thread; one thread per engine.
//!
//! Sound in tests: `RuntimeConfig::mute` decodes and mixes for real but sends the device
//! silence (see [`Muted`]); `audio: None` runs without any audio device.

pub mod audio;
pub mod cpu;
pub mod decode;
pub mod handle;
pub mod probe;
pub mod runtime;
mod timer;

pub use audio::{AudioStats, MediaAudio, Muted, ProgramAudio, silent_graph, source_graph};
pub use cpu::CpuCompositor;
pub use decode::{DecodeHub, MediaDecoder, MediaFrame, file_media_id, shows_at};
#[cfg(feature = "gpu")]
pub use handle::GpuFrame;
pub use handle::{CpuFrame, FrameBytes, Shared};
pub use probe::MediaProber;
pub use runtime::{CompositorSlot, Runtime, RuntimeConfig};
pub use timer::FineTimer;
