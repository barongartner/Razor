//! How the audio engine plays `razor.audio.enhance_speech` and `razor.audio.isolate_voice`.
//!
//! # Contract for razor-audio / razor-engine
//!
//! 1. **Source stage.** The AI effect works on the item's *source* audio, before speed, time
//!    stretch, the item's other effects, volume and pan. Wherever the engine has just decoded
//!    source frames for an `AudioSegment` (48 kHz, interleaved, the segment's channel layout),
//!    it calls `Substitute::apply` on that buffer with the segment's effects, media, stream and
//!    the source frame index of the buffer's first frame. Then it carries on with speed and the
//!    effect chain as usual, skipping the AI effect itself (`is_ai_effect`).
//! 2. **Which effect.** The first enabled AI effect in the item's chain wins
//!    (`source_stage`). Two AI effects on one item don't stack; the UI should say so.
//! 3. **Mix.** Enhance: `out = orig * (1 - s) + enhanced * s` with `s = strength / 100`.
//!    Isolate: `out = dialogue * g(voice) + (music + other) * g(background)` with
//!    `g(db) = 10^(db / 20)`, and -96 dB or lower counts as silence. Params are evaluated at
//!    item-local time (`EffectInstance::get`), so keyframes work; call `apply` per engine block
//!    (a few hundred frames) to follow them.
//! 4. **Not rendered yet.** When the cache doesn't have a block, `apply` leaves the buffer as
//!    the original and returns `Status::Pending`, so playback never stops; the UI shows the
//!    clip as rendering (and `plan::plan` / `jobs::Jobs` render it).
//! 5. **Rate.** The cache is 48 kHz. If the engine decodes at another rate it must resample the
//!    cached audio exactly as it resamples the source (or decode at 48 kHz for these items),
//!    because Enhance mixes the two sample by sample.
//! 6. **Channels.** Cached audio is mono or stereo (`CacheKey::channels`). `apply` maps it onto
//!    the buffer's channel count: mono is copied to every channel, stereo goes to channels 0 and
//!    1 (and its average to any more).

use crate::cache::{AiKind, CacheKey, CacheReader, Recipe};
use razor_core::{EffectInstance, MediaId, Project, Time, Value};
use std::path::PathBuf;

/// Level at or below which a gain counts as off.
pub const SILENT_DB: f64 = -96.0;

pub fn is_ai_effect(kind: &str) -> bool {
    AiKind::from_effect_id(kind).is_some()
}

/// The AI effect that replaces this item's source audio: the first enabled one in its chain.
pub fn source_stage(effects: &[EffectInstance]) -> Option<&EffectInstance> {
    effects.iter().find(|e| e.enabled && is_ai_effect(&e.kind))
}

pub fn db_gain(db: f64) -> f32 {
    if db <= SILENT_DB { 0.0 } else { 10f64.powf(db / 20.0) as f32 }
}

/// `out = orig * (1 - s) + enhanced * s`, `s = strength_pct / 100` clamped to 0..1.
pub fn mix_enhance(orig: &[f32], enhanced: &[f32], strength_pct: f64, out: &mut [f32]) {
    let s = (strength_pct / 100.0).clamp(0.0, 1.0) as f32;
    for i in 0..out.len().min(orig.len()).min(enhanced.len()) {
        out[i] = orig[i] + (enhanced[i] - orig[i]) * s;
    }
}

/// `out = dialogue * g(voice_db) + (music + other) * g(background_db)`.
pub fn mix_isolate(dialogue: &[f32], music: &[f32], other: &[f32], voice_db: f64, background_db: f64, out: &mut [f32]) {
    let (gv, gb) = (db_gain(voice_db), db_gain(background_db));
    let n = out.len().min(dialogue.len()).min(music.len()).min(other.len());
    for i in 0..n {
        out[i] = dialogue[i] * gv + (music[i] + other[i]) * gb;
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// The buffer now holds the AI result.
    Applied,
    /// The item has an AI effect but its cache isn't rendered; the buffer is the original.
    Pending,
    /// No enabled AI effect (or not a media item); the buffer is untouched.
    NotAi,
}

/// Engine-side helper: keeps a `CacheReader` and the cache keys it has worked out, so one
/// instance per decode thread does every item.
pub struct Substitute {
    reader: CacheReader,
    keys: Vec<((MediaId, u32, Recipe), CacheKey)>,
}

impl Substitute {
    pub fn new(cache_dir: impl Into<PathBuf>) -> Substitute {
        Substitute { reader: CacheReader::new(cache_dir), keys: Vec::new() }
    }

    /// Forget open blocks and keys (after a re-render or a relink).
    pub fn reset(&mut self) {
        self.reader.clear();
        self.keys.clear();
    }

    fn key(&mut self, project: &Project, media: MediaId, stream: u32, recipe: &Recipe) -> Option<CacheKey> {
        if let Some((_, k)) = self.keys.iter().find(|((m, s, r), _)| *m == media && *s == stream && r == recipe) {
            return Some(k.clone());
        }
        let k = CacheKey::new(project.media(media)?, stream, recipe);
        self.keys.push(((media, stream, recipe.clone()), k.clone()));
        Some(k)
    }

    /// Replace `buf` (interleaved, `channels` channels, 48 kHz source frames starting at source
    /// frame `start`) with the AI result for an item with `effects`, evaluated at item-local
    /// time `local`. See the module docs for the exact rules.
    #[allow(clippy::too_many_arguments)]
    pub fn apply(&mut self, project: &Project, media: MediaId, stream: u32, effects: &[EffectInstance], local: Time, start: i64, channels: u16, buf: &mut [f32]) -> Status {
        let Some(effect) = source_stage(effects) else { return Status::NotAi };
        let Some(recipe) = Recipe::from_effect(effect) else { return Status::NotAi };
        let Some(key) = self.key(project, media, stream, &recipe) else { return Status::Pending };
        let ch = channels.max(1) as usize;
        let frames = buf.len() / ch;
        let kch = key.channels as usize;
        let mut stems: Vec<Vec<f32>> = Vec::with_capacity(3);
        for stem in key.kind.stems() {
            let mut tmp = vec![0.0; frames * kch];
            if !self.reader.read(&key, *stem, start, &mut tmp) {
                return Status::Pending;
            }
            stems.push(map_channels(&tmp, kch, ch));
        }
        let f = |name: &str, d: f64| effect.get(name, local).and_then(|v: Value| v.as_f64()).unwrap_or(d);
        match key.kind {
            AiKind::Enhance => {
                let orig = buf.to_vec();
                mix_enhance(&orig, &stems[0], f("strength", 80.0), buf);
            }
            AiKind::Isolate => mix_isolate(&stems[0], &stems[1], &stems[2], f("voice", 0.0), f("background", -30.0), buf),
        }
        Status::Applied
    }
}

/// Interleaved `from`-channel audio as `to` channels (see module docs, rule 6).
pub fn map_channels(x: &[f32], from: usize, to: usize) -> Vec<f32> {
    if from == to {
        return x.to_vec();
    }
    let frames = x.len() / from.max(1);
    let mut out = vec![0.0; frames * to];
    for f in 0..frames {
        let src = &x[f * from..f * from + from];
        let avg = src.iter().sum::<f32>() / from as f32;
        for c in 0..to {
            out[f * to + c] = if from == 1 { src[0] } else if c < from.min(2) && to >= 2 { src[c] } else { avg };
        }
    }
    out
}
