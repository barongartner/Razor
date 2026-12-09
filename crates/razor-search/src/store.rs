//! Embedding files in the project cache.
//!
//! Layout: `<cache_dir>/vsearch/<model key>/<media key>.json` plus `<media key>.f16`.
//! - The `.f16` file is `samples.len() * views * dim` little-endian float16 values: unit-length
//!   embeddings, sample-major. View 0 is the whole frame; with 3 views, views 1 and 2 are the
//!   squares at either end of the frame's long side (small things and split screens).
//! - The `.json` file is [`EmbedFile`]: model, sample times, shots, tags and indexing stats. It is
//!   written last, so a crash mid-save leaves no half-indexed media behind.
//! - The media key hashes the file path and size ([`media_key`]), so the same file shares one
//!   index across projects that use the same cache folder, and a replaced file re-indexes.
//!
//! Query embeddings and prompt embeddings are cached next to them in `prompts.json`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const STORE_VERSION: u32 = 1;

/// One sampled frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Media time in seconds (same convention as razor-analysis formats).
    pub t: f64,
    /// Index into `EmbedFile::shots`.
    #[serde(default)]
    pub shot: u32,
    /// Zero-shot shot-type tags: `close_up` / `medium` / `wide`, `no_people` / `one_person` /
    /// `two_people` / `group` / `crowd`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShotSpan {
    pub start: f64,
    pub end: f64,
}

/// How a media file was indexed (for the speed log and the UI's "indexed" badge).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IndexStats {
    /// "keyframes", "keyframes+seek", "keyframes+scan", "image".
    pub extract_mode: String,
    pub extract_secs: f64,
    /// JPEG bytes sent to the helper.
    pub bytes_sent: u64,
    pub embed_secs: f64,
    pub images_per_sec: f64,
    /// Which file the frames came from: "original" or "proxy".
    #[serde(default)]
    pub source: String,
    /// When the index was made, Unix seconds.
    #[serde(default)]
    pub made_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbedFile {
    pub version: u32,
    /// Model id as the helper reports it, e.g. "MobileCLIP2-S0/dfndr2b".
    pub model: String,
    /// Folder name of the model on the helper, e.g. "mobileclip2-s0".
    pub model_key: String,
    pub dim: usize,
    /// How frames were fitted to the model's square input: "pad", "crop" or "squash".
    pub fit: String,
    /// Embeddings per sample (1, or 3 with the two end squares).
    #[serde(default = "one")]
    pub views: usize,
    pub path: String,
    pub file_size: u64,
    /// Seconds.
    pub duration: f64,
    pub samples: Vec<Sample>,
    pub shots: Vec<ShotSpan>,
    #[serde(default)]
    pub stats: IndexStats,
}

fn one() -> usize {
    1
}

/// Embeddings of one media file, loaded.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaEmbeddings {
    pub meta: EmbedFile,
    /// `samples.len() * views * dim` floats, sample-major, each row unit length.
    pub vecs: Vec<f32>,
}

impl MediaEmbeddings {
    pub fn len(&self) -> usize {
        self.meta.samples.len()
    }
    pub fn is_empty(&self) -> bool {
        self.meta.samples.is_empty()
    }
    pub fn dim(&self) -> usize {
        self.meta.dim
    }
    pub fn views(&self) -> usize {
        self.meta.views.max(1)
    }
    /// Whole-frame embedding of sample `i`.
    pub fn vec(&self, i: usize) -> &[f32] {
        self.view(i, 0)
    }
    /// Embedding of sample `i`, view `v`.
    pub fn view(&self, i: usize, v: usize) -> &[f32] {
        let d = self.meta.dim;
        let r = i * self.views() + v;
        &self.vecs[r * d..(r + 1) * d]
    }

    /// Writes `<key>.f16` then `<key>.json` into `dir`.
    pub fn save(&self, dir: &Path, key: &str) -> Result<()> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        if self.vecs.len() != self.meta.samples.len() * self.views() * self.meta.dim {
            bail!("embedding count does not match samples");
        }
        let mut bytes = Vec::with_capacity(self.vecs.len() * 2);
        for v in &self.vecs {
            bytes.extend_from_slice(&half::f16::from_f32(*v).to_le_bytes());
        }
        let bin = dir.join(format!("{key}.f16"));
        write_atomic(&bin, &bytes)?;
        let json = serde_json::to_vec_pretty(&self.meta)?;
        write_atomic(&dir.join(format!("{key}.json")), &json)?;
        Ok(())
    }

    pub fn load(dir: &Path, key: &str) -> Result<MediaEmbeddings> {
        let jp = dir.join(format!("{key}.json"));
        let meta: EmbedFile = serde_json::from_slice(&std::fs::read(&jp).with_context(|| format!("reading {}", jp.display()))?)
            .with_context(|| format!("parsing {}", jp.display()))?;
        if meta.version > STORE_VERSION {
            bail!("{} is from a newer Razor (version {})", jp.display(), meta.version);
        }
        let bp = dir.join(format!("{key}.f16"));
        let bytes = std::fs::read(&bp).with_context(|| format!("reading {}", bp.display()))?;
        let want = meta.samples.len().checked_mul(meta.views.max(1)).and_then(|n| n.checked_mul(meta.dim)).and_then(|n| n.checked_mul(2));
        let Some(want) = want else {
            bail!("{} has an impossible size (dim {}, views {})", jp.display(), meta.dim, meta.views);
        };
        if bytes.len() != want {
            bail!("{} has {} bytes, expected {want}", bp.display(), bytes.len());
        }
        let vecs = bytes.chunks_exact(2).map(|c| half::f16::from_le_bytes([c[0], c[1]]).to_f32()).collect();
        let mut m = MediaEmbeddings { meta, vecs };
        m.renormalize();
        Ok(m)
    }

    /// float16 rounding leaves rows a hair off unit length; fix that so dot products are cosines.
    pub fn renormalize(&mut self) {
        let d = self.meta.dim.max(1);
        for row in self.vecs.chunks_mut(d) {
            normalize(row);
        }
    }
}

pub fn normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 1e-12 {
        for x in v.iter_mut() {
            *x /= n;
        }
    }
}

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("renaming to {}", path.display()))?;
    Ok(())
}

/// FNV-1a 64: stable across Rust versions (std's hasher is not), so cache names never change.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Cache key for a media file: hash of the normalized path and the file size. Windows paths
/// compare case-insensitively and with either slash.
pub fn media_key(path: &str, file_size: u64) -> String {
    let norm: String = path.trim().replace('\\', "/").to_lowercase();
    let mut b = norm.into_bytes();
    b.extend_from_slice(&file_size.to_le_bytes());
    format!("{:016x}", fnv1a64(&b))
}

/// `<cache_dir>/vsearch/<model key>`.
pub fn model_root(cache_dir: &Path, model_key: &str) -> PathBuf {
    cache_dir.join("vsearch").join(model_key)
}

/// Text embeddings cached per model: search queries, tag prompts and the background prompts the
/// visual score is calibrated against. Saved as JSON (`prompts.json`) so repeat searches are
/// instant and work with the helper switched off.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PromptCache {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub dim: usize,
    #[serde(default)]
    pub logit_scale: f32,
    /// text -> unit vector.
    #[serde(default)]
    pub vecs: BTreeMap<String, Vec<f32>>,
}

impl PromptCache {
    pub const FILE: &'static str = "prompts.json";

    pub fn load(root: &Path) -> PromptCache {
        std::fs::read(root.join(Self::FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, root: &Path) -> Result<()> {
        std::fs::create_dir_all(root)?;
        write_atomic(&root.join(Self::FILE), &serde_json::to_vec(self)?)
    }
    pub fn get(&self, text: &str) -> Option<&[f32]> {
        self.vecs.get(&cache_text(text)).map(|v| v.as_slice())
    }
    pub fn insert(&mut self, text: &str, mut v: Vec<f32>) {
        normalize(&mut v);
        if self.dim == 0 {
            self.dim = v.len();
        }
        self.vecs.insert(cache_text(text), v);
    }
    pub fn missing<'a>(&self, texts: &[&'a str]) -> Vec<&'a str> {
        let mut out: Vec<&str> = Vec::new();
        for t in texts {
            if self.get(t).is_none() && !out.iter().any(|o| cache_text(o) == cache_text(t)) {
                out.push(t);
            }
        }
        out
    }
}

/// The CLIP tokenizer lowercases and collapses whitespace, so the cache does too.
fn cache_text(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_key_ignores_case_and_slashes() {
        assert_eq!(media_key(r"C:\Clips\A.mp4", 10), media_key("c:/clips/a.mp4", 10));
        assert_ne!(media_key("c:/clips/a.mp4", 10), media_key("c:/clips/a.mp4", 11));
        assert_eq!(media_key("x", 0).len(), 16);
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("razor-search-store-{}", std::process::id()));
        let mut vecs = vec![0.6, 0.8, 0.0, 1.0, 0.0, 0.0];
        normalize(&mut vecs[0..3]);
        let m = MediaEmbeddings {
            meta: EmbedFile {
                version: STORE_VERSION,
                model: "M".into(),
                model_key: "m".into(),
                dim: 3,
                fit: "pad".into(),
                views: 1,
                path: "a.mp4".into(),
                file_size: 1,
                duration: 4.0,
                samples: vec![Sample { t: 0.5, shot: 0, tags: vec!["wide".into()] }, Sample { t: 2.5, shot: 0, tags: vec![] }],
                shots: vec![ShotSpan { start: 0.0, end: 4.0 }],
                stats: IndexStats::default(),
            },
            vecs,
        };
        m.save(&dir, "k").unwrap();
        let back = MediaEmbeddings::load(&dir, "k").unwrap();
        assert_eq!(back.meta, m.meta);
        for (a, b) in back.vecs.iter().zip(&m.vecs) {
            assert!((a - b).abs() < 1e-3);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_sizes_fail_to_load() {
        // A damaged index whose dim makes samples * views * dim * 2 overflow is an error, not a
        // panic (debug) or a wrapped size that matches an empty .f16 (release).
        let dir = std::env::temp_dir().join(format!("razor-search-store-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (dim, views) in [("9223372036854775808", "1"), ("2", "9223372036854775808")] {
            let j = format!(
                r#"{{"version":1,"model":"m","model_key":"m","dim":{dim},"fit":"pad","views":{views},"path":"a","file_size":1,
                "duration":4.0,"samples":[{{"t":0.5}}],"shots":[]}}"#
            );
            std::fs::write(dir.join("k.json"), j).unwrap();
            std::fs::write(dir.join("k.f16"), b"").unwrap();
            assert!(MediaEmbeddings::load(&dir, "k").is_err());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_cache_normalizes_keys() {
        let mut c = PromptCache::default();
        c.insert("A  Goalie save", vec![3.0, 4.0]);
        assert!(c.get("a goalie SAVE").is_some());
        assert_eq!(c.get("a goalie save").unwrap(), &[0.6, 0.8]);
        assert_eq!(c.missing(&["a goalie save", "crowd", "Crowd"]), vec!["crowd"]);
    }
}
