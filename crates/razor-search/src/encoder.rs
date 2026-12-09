//! Turning a search query into a CLIP text embedding.
//!
//! Measured on the helper (i5-3550, onnxruntime, MobileCLIP2-S0 text tower, 2 threads):
//! a warm query server answers in about 0.1 s; a cold one (SSH connect, Python start, model
//! load, first query) takes a couple of seconds. So [`HelperTextEncoder`] keeps one server running
//! over a single SSH connection and lets it quit by itself after `idle_secs` (default 5 minutes)
//! without queries. Running the text tower on this PC instead would add a 250 MB model and
//! onnxruntime to Razor (its RAM target is 1 GB) to save under 0.1 s, so it doesn't.
//!
//! On top of that, [`crate::Index`] caches every query's vector in `prompts.json`, so a repeated
//! search is instant and works with the helper off.

use crate::helper::{HelperConfig, Worker};
use crate::store::normalize;
use anyhow::Result;
use std::time::{Duration, Instant};

pub trait TextEncoder {
    /// One unit-length vector per text.
    fn embed(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
    /// Model folder name ("mobileclip2-s0"); vectors from different models never mix.
    fn model_key(&self) -> &str;
}

/// Text embeddings from the query server on the helper.
pub struct HelperTextEncoder {
    pub cfg: HelperConfig,
    worker: Option<Worker>,
    /// How long the last `embed` took, including any server start.
    pub last_latency: Option<Duration>,
    /// How many times the server had to be started.
    pub starts: u32,
    pub logit_scale: Option<f32>,
}

impl HelperTextEncoder {
    pub fn new(cfg: HelperConfig) -> HelperTextEncoder {
        HelperTextEncoder { cfg, worker: None, last_latency: None, starts: 0, logit_scale: None }
    }

    /// Start the server ahead of time (when the search box gets focus) so the first query is fast.
    pub fn warm(&mut self) -> Result<()> {
        if !self.worker.as_mut().map(|w| w.is_alive()).unwrap_or(false) {
            let w = Worker::start_text(&self.cfg)?;
            self.logit_scale = Some(w.ready.logit_scale);
            self.worker = Some(w);
            self.starts += 1;
        }
        Ok(())
    }

    /// Stop the server now (Razor closing, or the project closed).
    pub fn shutdown(&mut self) {
        if let Some(w) = self.worker.take() {
            w.close();
        }
    }

    pub fn is_running(&mut self) -> bool {
        self.worker.as_mut().map(|w| w.is_alive()).unwrap_or(false)
    }
}

impl TextEncoder for HelperTextEncoder {
    fn embed(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let t0 = Instant::now();
        let mut last_err = None;
        for _ in 0..2 {
            if let Err(e) = self.warm() {
                last_err = Some(e);
                continue;
            }
            match self.worker.as_mut().unwrap().embed_texts(texts) {
                Ok(mut v) => {
                    v.iter_mut().for_each(|x| normalize(x));
                    self.last_latency = Some(t0.elapsed());
                    return Ok(v);
                }
                // The server idled out or the connection dropped: start a fresh one once.
                Err(e) => {
                    self.worker = None;
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap())
    }

    fn model_key(&self) -> &str {
        &self.cfg.model
    }
}

impl Drop for HelperTextEncoder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Fixed vectors, for tests and for callers that already have them.
pub struct StaticEncoder {
    pub key: String,
    pub table: Vec<(String, Vec<f32>)>,
}

impl TextEncoder for StaticEncoder {
    fn embed(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        texts
            .iter()
            .map(|t| {
                self.table
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(t))
                    .map(|(_, v)| v.clone())
                    .ok_or_else(|| anyhow::anyhow!("no vector for {t:?}"))
            })
            .collect()
    }
    fn model_key(&self) -> &str {
        &self.key
    }
}
