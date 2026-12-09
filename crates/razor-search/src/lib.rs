//! Media intelligence: find footage by what's on screen and by what's said, from one search box
//! in the media bin and as the `search_footage` Ask AI tool.
//!
//! How it works:
//! - **Indexing** ([`Indexer`]): frames are sampled with a cheap keyframe-only ffmpeg pass on this
//!   PC (plus batched seeks, or a decode on the helper, to fill long gaps and empty shots; see
//!   [`extract`]), shrunk to 320 px JPEGs (about 7 KB each) and streamed over one SSH pipe to the
//!   render helper. There MobileCLIP2-S0 (onnxruntime, CPU) embeds each frame three ways (whole
//!   frame plus the squares at either end of the long side) under the shared helper lock, at
//!   about 16 images/s. Embeddings land in `<cache>/vsearch/<model>/` as float16 ([`store`]),
//!   with shot spans and zero-shot shot tags (close-up / medium / wide, people count).
//! - **Queries** ([`Index::query`]): the query's text embedding comes from a small query server on
//!   the helper that idles out after 5 minutes ([`HelperTextEncoder`], 67 ms warm), cached per
//!   query in `prompts.json`. Every frame is scored against it, calibrated against generic
//!   captions so scores mean the same for any query ([`rank`]), grouped into time ranges, and
//!   merged with transcript matches into one ranked list of [`Hit`]s: media, time range, score,
//!   and why ("visual", "said" or "both"). Searching takes about 1 ms per hundred frames.
//!
//! Integration:
//! - razor-app keeps one [`Index`] per open project (`Index::for_project(&project,
//!   "mobileclip2-s0")`), runs [`Indexer::run`] on a background thread after import (it skips
//!   media already indexed and reports [`Progress`]), and calls `Index::query` from the bin's
//!   search box with one long-lived [`HelperTextEncoder`] (call `warm()` when the box gets focus).
//! - razor-ai registers [`tool`] (`NAME`, `DESCRIPTION`, `schema()`, `run()`) as an MCP tool.
//! - Transcripts and scene cuts are read from `MediaItem.analysis` (razor-analysis formats, read
//!   defensively), so search improves as background analysis lands; call `Index::add_media` again
//!   for a media item when its analysis finishes.
//! - The helper side lives in `helper/vsearch/` and is copied over automatically when it changes;
//!   the one-time model install is `bash ~/razor/vsearch/setup.sh` on the helper.

pub mod encoder;
pub mod extract;
pub mod helper;
pub mod index;
pub mod job;
pub mod rank;
pub mod store;
pub mod tags;
pub mod tool;
pub mod transcript;

pub use encoder::{HelperTextEncoder, StaticEncoder, TextEncoder};
pub use extract::SampleOpts;
pub use helper::HelperConfig;
pub use index::{Entry, Index};
pub use job::{IndexReport, Indexer, Progress};
pub use rank::{Hit, SearchOpts, Why};
pub use store::{MediaEmbeddings, PromptCache};
