//! Compositor: turns a FrameGraph into a frame on the GPU (layers, transforms, blend modes, masks, titles, captions).
//!
//! Typical use (the engine and export do this):
//!
//! ```ignore
//! let gpu = razor_gpu::open(None)?;
//! let mut up = razor_render::Uploader::new(&gpu);
//! let mut r = razor_render::Renderer::new(&gpu);
//! r.add_video_passes(razor_fx::passes(&gpu));
//! r.add_video_passes(razor_color::passes(&gpu));
//! r.add_transitions(razor_fx::transitions(&gpu));
//! r.add_generators(razor_fx::generators(&gpu));
//! let mut colors = razor_render::ClipColors::new();
//! // per decoded frame (from_proxy: razor-media's VideoFrame::from_proxy):
//! let color = colors.params(&project, seq, media, from_proxy);
//! up.upload_into_with(&gpu, &cpu_frame, &pooled_frame, &color)?;
//! let graph = razor_core::resolve_frame(&project, seq, t).unwrap();
//! let frame = r.render(&graph, &sources, 1080, 1920, 1.0)?;
//! let rgba = r.read_rgba8(&frame)?;
//! r.recycle(frame);
//! ```

mod builtin;
pub mod compositor;
pub mod frame;
pub mod geom;
mod gfx;
pub mod readback;
pub mod text;
pub mod upload;

pub use builtin::{CrossDissolve, SolidGenerator};
pub use compositor::{FrameSources, NoSources, RenderStats, Renderer, StillSources};
pub use frame::{ColorMatrix, CpuFrame, PixelFormat, Rotation, Transfer};
pub use readback::{save_png, PendingRead};
pub use text::FONT_DIRS;
pub use razor_colorspace::ConversionParams;
pub use upload::{convert_wgsl, ClipColors, Uploader};
