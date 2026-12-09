//! Library side of `razor-cli` (the binary is `main.rs`; usage and the stdout format are
//! documented there). Split out so tests and the helper's GPU checks can drive it directly.

pub mod args;
pub mod audio_mix;
pub mod commands;
pub mod cpu_compositor;
pub mod demo;
pub mod error;
pub mod fallback;
pub mod frame;
pub mod gpu;
pub mod gpu_compositor;
pub mod integrate;
pub mod media_frames;
pub mod pattern;
pub mod prepare;
pub mod progress;

pub use error::{CliError, CliResult};
