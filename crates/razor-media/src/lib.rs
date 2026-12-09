//! Probe, decode (video, audio, stills), frame cache, decode workers, thumbnails, waveforms
//! and the proxy spec. Built on ffmpeg-next 9.1 with the FFmpeg 8.1 shared libraries.
//!
//! # Time
//!
//! Every time here is source time in flicks (`razor_core::Time`). Source time zero is the
//! video stream's start (its first frame: pts minus the stream's start_time), or the audio
//! stream's start in an audio-only file. Audio of the same file measures from that same
//! origin, so audio and video stay in sync even when a container starts at a non-zero
//! timestamp. Segment mattes and every other source-time consumer use the same convention.
//!
//! # `VideoFrame`: the CPU frame the renderer uploads
//!
//! Decoders hand out `VideoFrame`s in the stream's native layout, never converted to RGB on the
//! CPU. A frame is a cheap `Clone` (an `Arc` around one FFmpeg `AVFrame` reference). Its pixel
//! memory comes from a pool (FFmpeg's decoder buffer pool, or `AVBufferPool`s for hardware
//! downloads and conversions), so steady-state decoding allocates no picture-sized buffers:
//! when the last clone drops, the buffer goes back to its pool. Only a small header (the Arc
//! and the AVFrame struct, under 1 KB) is allocated per frame.
//!
//! Fields:
//! - `pts`: source time of the frame's first instant. `duration`: until the next frame.
//!   The frame shows for `pts <= t < pts + duration`.
//! - `index`: `pts.frame_round(rate)`, the frame number used by `FrameCache` keys.
//! - `width` x `height`: the stored (coded) size, BEFORE rotation.
//! - `rotation`: degrees clockwise to turn the picture to show it upright (0, 90, 180, 270).
//!   iPhone portrait video is stored 1920x1080 with rotation 90. `display_size()` is the
//!   upright size. The renderer applies the rotation; pixels are never rotated on the CPU.
//! - `layout`: one of the `PixelLayout`s below. `bit_depth`: significant bits per sample.
//! - `color`: matrix, primaries, transfer (`Bt709`, `Srgb`, `Pq`, `Hlg`, `Linear`) and range,
//!   with unspecified tags already replaced by the usual guess.
//! - `keyframe`, `from_proxy`.
//!
//! Planes: `frame.plane(i)` gives `data` (`stride * height` bytes), `stride` (bytes from one
//! row to the next, a multiple of 32, usually 64), the plane's `width` and `height` in texels
//! and its `PlaneFormat`, named after the wgpu texture format it uploads to with
//! `queue.write_texture(.., bytes_per_row = stride, rows_per_image = height)`:
//!
//! | Layout | Planes | Texel formats | Chroma size |
//! |---|---|---|---|
//! | `Yuv420p` | Y, U, V | R8, R8, R8 | w/2 x h/2 |
//! | `Yuv422p` | Y, U, V | R8, R8, R8 | w/2 x h |
//! | `Yuv444p` | Y, U, V | R8, R8, R8 | w x h |
//! | `Yuv420p16` / `422p16` / `444p16` | Y, U, V | R16 x3 | as above |
//! | `Nv12` | Y, UV | R8, Rg8 | w/2 x h/2 |
//! | `P010` | Y, UV | R16, Rg16 | w/2 x h/2 |
//! | `Rgba` / `Bgra` | RGBA | Rgba8 / Bgra8 | |
//! | `Gray` / `Gray16` | Y | R8 / R16 | |
//!
//! Chroma sizes round up for odd frame sizes. 16-bit samples are little-endian. In
//! `Yuv4xxp16` and `Gray16` the value sits in the LOW `bit_depth` bits (10-bit HEVC is 0..1023),
//! so multiply a unorm16 read by `frame.sample_scale()` (65535/1023 for 10-bit). `P010` holds
//! the value in the HIGH bits, so its unorm16 reads are already 0..1 (`sample_scale` is 1.0).
//! RGBA is straight alpha, sRGB. Limited-range YUV (`color.full_range == false`) has luma
//! 16..235 and chroma 16..240 (scaled by 2^(bit_depth-8)).
//!
//! Which layouts show up: H.264 and HEVC 8-bit give `Yuv420p` in software and `Nv12` from
//! D3D11VA; 10-bit HEVC gives `Yuv420p16` (bit_depth 10) or `P010`; JPEG gives full-range
//! `Yuv420p`/`Yuv422p`/`Yuv444p`; PNG gives `Rgba`; ProRes 422 gives `Yuv422p16`. Formats
//! outside the table are converted once on decode: anything with alpha, RGB or a palette
//! to `Rgba`, other YUV to the planar layout with the same subsampling.
//!
//! # Pieces
//!
//! - `probe`: `MediaInfo` for a file (kind, duration, streams, rotation, color, timecode).
//! - `VideoDecoder`: `seek_to` (exact), `seek_fast` (keyframe, for scrubbing), `next_frame`.
//!   D3D11VA hardware decoding for H.264 (Intel QuickSync first, see `hw`) with silent software
//!   fallback; FFmpeg frame threads; exact seeks skip non-reference frames before the target.
//! - `AudioDecoder`: f32 interleaved at any rate and channel count, sample-accurate `seek`,
//!   `read`, `read_range`.
//! - `FrameCache`: LRU of frames under a byte budget, keyed by (media, frame index, proxy).
//! - `DecodePool`: worker threads, requests in, frames out on a channel, lane cancellation.
//! - `thumbs`: filmstrip JPEG sheets. `waveform`: multi-level peak files. Formats are in each
//!   module's docs.
//! - `proxy`: which files need proxies and the ffmpeg command that makes them.
//!
//! Tools: `examples/inspect.rs` prints a file's probe, keyframes and seek results (`--verify`
//! checks every exact seek against a sequential decode); `examples/bench.rs` measures decode
//! speed and CPU per frame.
//!
//! Builds against FFmpeg 8.1 (Windows) and 7.1 (the render helper's Debian). Don't use
//! 8.x-only API (for example the `SwsFlags` enum) without a fallback.

pub mod audio;
pub mod cache;
pub mod frame;
pub mod hw;
mod input;
pub mod probe;
pub mod proxy;
pub mod thumbs;
mod util;
pub mod video;
pub mod waveform;
pub mod workers;

pub use audio::AudioDecoder;
pub use cache::{CacheStats, DEFAULT_FRAME_CACHE_BYTES, FrameCache, FrameKey};
pub use frame::{ColorInfo, Matrix, PixelLayout, Plane, PlaneFormat, Primaries, RgbaConverter, Transfer, VideoFrame, fit_size};
pub use hw::{HwDecode, VENDOR_AMD, VENDOR_INTEL, VENDOR_NVIDIA};
pub use probe::{STILL_EXTENSIONS, is_still_path, probe};
pub use proxy::{PROXY_DIR, needs_proxy, proxy_args, proxy_command, proxy_conversion, proxy_lut, proxy_path, proxy_reasons, proxy_size};
pub use thumbs::{ThumbIndex, ThumbSpec, TileRef, build_thumbnails, load_thumbnails, thumbnails};
pub use util::{ensure_init, fnv1a, media_key};
pub use video::{DecodeStats, DecoderOptions, StreamInfo, VideoDecoder, default_threads};
pub use waveform::{WaveLevel, Waveform, waveform, waveform_path};
pub use workers::{Accuracy, DecodePool, FrameReply, FrameRequest, PoolConfig, RequestId};
