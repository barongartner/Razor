//! The pre-rendered AI audio cache: what a file was rendered with (`Recipe`), where it lives
//! (`CacheKey`), the 30 second block grid, and reading cached audio back (`CacheReader`).
//!
//! # File naming
//!
//! ```text
//! <cache_dir>/ai_audio/<media>/<media>_a<stream>_<start_ms>-<end_ms>_<kind>_<hash>[_<stem>].wav
//! F:\Space\Razor\Cache\ai_audio\m12\m12_a1_0000030000-0000060000_enhance_3fa9c2d1.wav
//! F:\Space\Razor\Cache\ai_audio\m12\m12_a1_0000030000-0000060000_isolate_77b0e413_dialogue.wav
//! ```
//!
//! - `<media>` is the `MediaId` (`m12`), `<stream>` the container stream index of the audio
//!   stream (`Stream::Audio { index }`, the same number as `AudioInfo::stream_index`).
//! - Source time is cut into fixed 30 s blocks (`BLOCK_FRAMES` at 48 kHz) starting at source
//!   time 0. `<start_ms>-<end_ms>` is the block's source range in milliseconds, zero-padded to
//!   10 digits. The last block ends at the media's duration. Blocks never move when an item is
//!   trimmed, so every item cut from the same media and every trim reuses them.
//! - `<kind>` is `enhance` or `isolate`. Isolate writes three stems per block: `_dialogue`,
//!   `_music` and `_other`, which always sum back to the original audio.
//! - `<hash>` is 8 hex digits of FNV-1a over the `Recipe` (model and the params that change the
//!   rendered audio), `HELPER_REV`, and the source fingerprint (file size and duration). Live
//!   mix params (strength, voice and background levels) are not in it, so moving those sliders
//!   never re-renders.
//! - Every file is 48 kHz float32 WAV with 1 channel for mono sources and 2 otherwise
//!   (`CacheKey::channels`). Frame 0 of block `k` is source frame `k * BLOCK_FRAMES` at 48 kHz,
//!   sample-aligned with the decoded original (checked by the end-to-end test: lag 0).
//! - Files are written to `<name>.part` and renamed, so a file that exists is complete.

use crate::wav::Audio;
use razor_core::{EffectInstance, MediaId, MediaItem};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const CACHE_RATE: u32 = 48_000;
pub const BLOCK_SECONDS: i64 = 30;
pub const BLOCK_FRAMES: i64 = BLOCK_SECONDS * CACHE_RATE as i64;
pub const CACHE_SUBDIR: &str = "ai_audio";
/// Bumped when the helper script changes what it renders, so old cache files stop matching.
pub const HELPER_REV: u32 = 3;

pub const ENHANCE_SPEECH: &str = "razor.audio.enhance_speech";
pub const ISOLATE_VOICE: &str = "razor.audio.isolate_voice";

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiKind {
    Enhance,
    Isolate,
}

impl AiKind {
    pub fn id(self) -> &'static str {
        match self {
            AiKind::Enhance => "enhance",
            AiKind::Isolate => "isolate",
        }
    }
    pub fn effect_id(self) -> &'static str {
        match self {
            AiKind::Enhance => ENHANCE_SPEECH,
            AiKind::Isolate => ISOLATE_VOICE,
        }
    }
    pub fn from_effect_id(kind: &str) -> Option<AiKind> {
        match kind {
            ENHANCE_SPEECH => Some(AiKind::Enhance),
            ISOLATE_VOICE => Some(AiKind::Isolate),
            _ => None,
        }
    }
    /// Files per block: one unnamed file for enhance, three stems for isolate.
    pub fn stems(self) -> &'static [Option<Stem>] {
        match self {
            AiKind::Enhance => &[None],
            AiKind::Isolate => &[Some(Stem::Dialogue), Some(Stem::Music), Some(Stem::Other)],
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stem {
    Dialogue,
    Music,
    Other,
}

impl Stem {
    pub const ALL: [Stem; 3] = [Stem::Dialogue, Stem::Music, Stem::Other];
    pub fn id(self) -> &'static str {
        match self {
            Stem::Dialogue => "dialogue",
            Stem::Music => "music",
            Stem::Other => "other",
        }
    }
}

/// Everything that changes a cached file's content.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Recipe {
    pub kind: AiKind,
    /// `deepfilternet3` (enhance), `mrx` or `hybrid` (isolate).
    pub model: String,
    /// DeepFilterNet attenuation limit; 100 is full noise removal (the strength mix happens live).
    pub atten_lim_db: u32,
}

impl Recipe {
    pub fn enhance() -> Recipe {
        Recipe { kind: AiKind::Enhance, model: "deepfilternet3".into(), atten_lim_db: 100 }
    }
    /// `quality` is the effect's choice: `fast` (MRX) or `best` (HTDemucs dialogue + MRX music).
    pub fn isolate(quality: &str) -> Recipe {
        let model = if quality == "best" { "hybrid" } else { "mrx" };
        Recipe { kind: AiKind::Isolate, model: model.into(), atten_lim_db: 100 }
    }
    /// The recipe an effect instance needs, or None if it isn't an AI audio effect.
    pub fn from_effect(e: &EffectInstance) -> Option<Recipe> {
        match AiKind::from_effect_id(&e.kind)? {
            AiKind::Enhance => Some(Recipe::enhance()),
            AiKind::Isolate => {
                let q = e.param("quality").map(|p| p.value.as_str().to_string()).unwrap_or_default();
                Some(Recipe::isolate(&q))
            }
        }
    }
    fn canonical(&self) -> String {
        format!("{}|{}|atten={}|rev={}", self.kind.id(), self.model, self.atten_lim_db, HELPER_REV)
    }
    /// Arguments for `razor_enhance.py` after the input and output paths.
    pub fn helper_command(&self) -> (&'static str, Vec<String>) {
        match self.kind {
            AiKind::Enhance => ("enhance", vec!["--atten-lim".into(), self.atten_lim_db.to_string()]),
            AiKind::Isolate => ("separate", vec!["--model".into(), self.model.clone()]),
        }
    }
}

/// 64-bit FNV-1a folded to 32 bits, as 8 hex digits. Stable across builds and platforms (unlike
/// `std::hash`), so cache names survive upgrades.
pub fn fnv_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", ((h >> 32) ^ (h & 0xffff_ffff)) as u32)
}

/// Where one media stream's cached AI audio for one recipe lives.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub media: MediaId,
    pub stream: u32,
    pub kind: AiKind,
    pub hash: String,
    /// Source length in cache frames (48 kHz).
    pub frames: i64,
    /// 1 for mono sources, 2 otherwise.
    pub channels: u16,
}

impl CacheKey {
    pub fn new(media: &MediaItem, stream: u32, recipe: &Recipe) -> CacheKey {
        let channels = media.info.audio.iter().find(|a| a.stream_index == stream).map(|a| a.channels).unwrap_or(2).clamp(1, 2);
        let frames = if media.info.duration.0 >= razor_core::Time::MAX.0 { 0 } else { media.info.duration.samples(CACHE_RATE).max(0) };
        let hash = fnv_hex(&format!("{}|size={}|dur={}|ch={}", recipe.canonical(), media.info.file_size, media.info.duration.0, channels));
        CacheKey { media: media.id, stream, kind: recipe.kind, hash, frames, channels }
    }
    pub fn block_count(&self) -> i64 {
        (self.frames + BLOCK_FRAMES - 1) / BLOCK_FRAMES
    }
    pub fn block_of(frame: i64) -> i64 {
        frame.div_euclid(BLOCK_FRAMES)
    }
    /// Source frames `[start, end)` of a block, at 48 kHz.
    pub fn block_frames(&self, block: i64) -> (i64, i64) {
        let s = block * BLOCK_FRAMES;
        (s, (s + BLOCK_FRAMES).min(self.frames.max(s)))
    }
    /// Blocks covering source frames `[start, end)`, clamped to the media.
    pub fn blocks_for(&self, start: i64, end: i64) -> std::ops::Range<i64> {
        let s = start.clamp(0, self.frames);
        let e = end.clamp(0, self.frames);
        if e <= s {
            return 0..0;
        }
        Self::block_of(s)..Self::block_of(e - 1) + 1
    }
    pub fn dir(&self, cache_dir: &Path) -> PathBuf {
        cache_dir.join(CACHE_SUBDIR).join(self.media.to_string())
    }
    pub fn file_name(&self, block: i64, stem: Option<Stem>) -> String {
        let (s, e) = self.block_frames(block);
        let ms = |f: i64| f * 1000 / CACHE_RATE as i64;
        let stem = stem.map(|s| format!("_{}", s.id())).unwrap_or_default();
        format!("{}_a{}_{:010}-{:010}_{}_{}{}.wav", self.media, self.stream, ms(s), ms(e), self.kind.id(), self.hash, stem)
    }
    pub fn path(&self, cache_dir: &Path, block: i64, stem: Option<Stem>) -> PathBuf {
        self.dir(cache_dir).join(self.file_name(block, stem))
    }
    /// True when every file of the block exists.
    pub fn block_ready(&self, cache_dir: &Path, block: i64) -> bool {
        self.kind.stems().iter().all(|s| self.path(cache_dir, block, *s).is_file())
    }
    pub fn missing_blocks(&self, cache_dir: &Path, blocks: impl IntoIterator<Item = i64>) -> Vec<i64> {
        blocks.into_iter().filter(|b| !self.block_ready(cache_dir, *b)).collect()
    }
    /// Where audio tags for this media stream go (not block based; one JSON per stream).
    pub fn tags_path(cache_dir: &Path, media: MediaId, stream: u32, model: &str) -> PathBuf {
        cache_dir.join(CACHE_SUBDIR).join(media.to_string()).join(format!("{media}_a{stream}_tags_{model}.json"))
    }
}

/// Reads cached blocks back as one continuous signal. Keeps the last few blocks in memory (one
/// 30 s stereo block is 11.5 MB). Meant for the engine's decode/prefetch thread, not the
/// real-time callback: a cold read loads a whole block from disk.
pub struct CacheReader {
    cache_dir: PathBuf,
    open: Vec<(PathBuf, Arc<Audio>)>,
    missing: Vec<(PathBuf, std::time::Instant)>,
    cap: usize,
}

impl CacheReader {
    pub fn new(cache_dir: impl Into<PathBuf>) -> CacheReader {
        CacheReader { cache_dir: cache_dir.into(), open: Vec::new(), missing: Vec::new(), cap: 8 }
    }
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    fn load(&mut self, path: &Path) -> Option<Arc<Audio>> {
        if let Some(i) = self.open.iter().position(|(p, _)| p == path) {
            let e = self.open.remove(i);
            let a = e.1.clone();
            self.open.insert(0, e);
            return Some(a);
        }
        // A block that isn't rendered yet gets looked for again after a second, not on every
        // engine block.
        if let Some((_, at)) = self.missing.iter().find(|(p, _)| p == path) {
            if at.elapsed() < std::time::Duration::from_secs(1) {
                return None;
            }
        }
        self.missing.retain(|(p, _)| p != path);
        match Audio::read(path) {
            Ok(a) => {
                let a = Arc::new(a);
                self.open.insert(0, (path.to_path_buf(), a.clone()));
                self.open.truncate(self.cap);
                Some(a)
            }
            Err(_) => {
                self.missing.push((path.to_path_buf(), std::time::Instant::now()));
                None
            }
        }
    }

    /// Forget loaded blocks (after a re-render).
    pub fn clear(&mut self) {
        self.open.clear();
        self.missing.clear();
    }

    /// Fill `out` (interleaved, `key.channels` channels) with cached audio from source frame
    /// `start` at 48 kHz. Frames before 0 or past the end are silence. Returns false when a
    /// needed block is missing; its frames are left as silence.
    pub fn read(&mut self, key: &CacheKey, stem: Option<Stem>, start: i64, out: &mut [f32]) -> bool {
        let ch = key.channels as usize;
        let frames = (out.len() / ch) as i64;
        out.fill(0.0);
        let mut ok = true;
        let mut f = start.max(0);
        let end = (start + frames).min(key.frames);
        while f < end {
            let block = CacheKey::block_of(f);
            let (bs, be) = key.block_frames(block);
            let upto = be.min(end);
            let path = key.path(&self.cache_dir.clone(), block, stem);
            match self.load(&path) {
                Some(a) if a.channels as usize == ch => {
                    let have = a.frames() as i64;
                    let (from, to) = (f - bs, (upto - bs).min(have));
                    if to > from {
                        let dst = ((f - start) as usize) * ch;
                        let src = &a.samples[from as usize * ch..to as usize * ch];
                        out[dst..dst + src.len()].copy_from_slice(src);
                    }
                }
                _ => ok = false,
            }
            f = upto;
        }
        ok
    }
}
