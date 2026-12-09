//! AI masks for Razor, like Resolve's Magic Mask, Premiere's Object Masking and Final Cut's
//! Magnetic Mask:
//!
//! - **Person matting:** Robust Video Matting (MobileNetV3, ONNX) finds every person in the
//!   shot and gives a soft matte with hair detail. No clicks.
//! - **Object masks from clicks:** include/exclude clicks or a box on one frame; MobileSAM
//!   (ONNX) cuts the object out, and it's tracked forwards and backwards through the range by
//!   warping the last mask with optical flow and re-prompting SAM on every frame.
//! - **Refinement** baked into the files: temporal smoothing (kills flicker), edge smoothing
//!   (guided filter onto the picture's edges), levels, grow/shrink, feather, invert.
//!
//! The models run on the render helper (`helper/segment/segment.py`, CPU onnxruntime under
//! `~/razor/segment`), never on this PC. [`submit`] cuts the source range here with a stream
//! copy, sends it, follows progress, and brings the matte back into the project cache.
//!
//! Using it:
//!
//! ```ignore
//! let cfg = HelperConfig::detect(&project.settings.cache_dir);
//! let req = SegmentRequest::for_item(&project, seq, item, MatteKind::Person, None, MatteRefine::suggested(MatteKind::Person))?;
//! let job = razor_segment::submit(&cfg, req.clone());
//! // ... show job.progress() ...
//! let done = job.wait()?;
//! history.apply("Person Mask", &mut project, |p| {
//!     p.add_matte_mask(seq, item, effect, &done.dir_string(), req.prompt.clone(), req.refine.clone(), MaskMode::Add)
//! })?;
//! ```
//!
//! The matte file format and how the compositor samples it are in [`matte`].

pub mod helper;
pub mod job;
pub mod key;
pub mod matte;

pub use helper::HelperConfig;
pub use job::{Progress, SegmentError, SegmentJob, SegmentRequest, SegmentResult, Stage, item_source_range, probe_video, run_blocking, submit};
pub use key::{MatteKeys, keys};
pub use matte::{MatteFrame, MatteManifest, MatteSet};
