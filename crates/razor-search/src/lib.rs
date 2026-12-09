//! Media intelligence: find footage by what's on screen and by what's said, from one search box
//! in the media bin and as the `search_footage` Ask AI tool.
//!
//! How it works:
//! - **Indexing** ([`Indexer`]): frames are sampled on this PC with a cheap keyframe-only ffmpeg
//!   pass (plus seeks to fill long gaps and empty shots), shrunk to 320 px JPEGs, and streamed over
//!   one SSH pipe to the render helper, which embeds them with MobileCLIP2-S0 (onnxruntime, CPU)
//!   under the shared helper lock. Embeddings land in `<cache>/vsearch/<model>/` as float16
//!   ([`store`]), with shot spans and zero-shot shot tags (close-up / wide / people count).
//! - **Queries** ([`Index::query`]): the query's text embedding comes from a small query server on
//!   the helper that idles out after 5 minutes ([`HelperTextEncoder`]), cached per query. Every
//!   frame is scored against it, calibrated against generic captions so scores mean the same for
//!   any query, grouped into time ranges, and merged with transcript matches into one ranked list
//!   of [`Hit`]s: media, time range, score, and why ("visual", "said" or "both").
//!
//! Integration: razor-app keeps one [`Index`] per open project (`Index::for_project`), runs
//! [`Indexer::run`] as a background job after import (it skips media already indexed), and calls
//! `Index::query` from the bin's search box. razor-ai registers [`tool`] as an MCP tool.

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
