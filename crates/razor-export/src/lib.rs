//! Export: render and encode, presets, the export queue, verification, smart rendering and
//! exports on the render helper.
//!
//! - `render`: the `FrameRenderer` / `AudioRenderer` traits export consumes (the compositor and
//!   the mixer plug in through adapters).
//! - `preset`: serde presets and the built-in list.
//! - `export`: the local pipeline (render thread, encode thread, recycled buffers), progress,
//!   cancel, ETA.
//! - `encode`, `gif`, `still`: FFmpeg encoders and muxers, GIF palettes, PNG stills/sequences.
//! - `verify`, `decode`: probing and frame-by-frame PSNR checks of every export.
//! - `sequence`: exporting a sequence of a `Project` (range from in/out, SRT sidecars, smart
//!   rendering).
//! - `smart`: stream-copy unchanged stretches, encode only around edits.
//! - `job`: the `ExportJob` JSON contract for `razor-cli export <job.json>` on the helper.
//! - `helper`: the Windows-side runner that ships a job to the helper and brings the file back.
//! - `queue`: runs exports one at a time.
//! - `captions`: SRT sidecars.
//! - `custom`: the settings model behind the custom export settings (valid combinations,
//!   validation messages, size estimate, file name tokens, My Presets).
//! - `loudness`: BS.1770 integrated loudness, for normalizing an export to a LUFS target.
//! - `testkit`: synthetic renderers (moving pattern with frame numbers, tone with beeps).

pub mod captions;
pub mod custom;
pub mod decode;
pub mod encode;
pub mod export;
pub mod ff;
pub mod gif;
pub mod helper;
pub mod job;
pub mod loudness;
pub mod preset;
pub mod queue;
pub mod render;
pub mod sequence;
pub mod smart;
pub mod still;
pub mod testkit;
pub mod timing;
pub mod verify;

pub use captions::CaptionExport;
pub use encode::EncoderInfo;
pub use export::{CancelToken, ExportReport, ExportRequest, Progress, SmartStats, Stage, StageTimes, export};
pub use job::ExportJob;
pub use preset::Preset;
pub use queue::ExportQueue;
pub use render::{AudioRenderer, FrameRenderer, FrameTarget, PixelLayout};
pub use sequence::{ExportSpec, export_sequence};
pub use timing::SourceFormat;
pub use verify::{VerifyOptions, VerifyReport};
