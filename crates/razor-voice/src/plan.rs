//! A speech request and the job plan the helper runs. The plan's hash names the output files,
//! so asking for the same script, voice and settings again is instant.

use crate::script::{self, Chunk, Pacing};
use crate::voices::{self, Voice};
use crate::VoiceError;
use serde::{Deserialize, Serialize};

/// Bump when the helper's output changes for the same plan, so old cached files aren't reused.
pub const RENDER_VERSION: u32 = 1;
/// Kokoro's useful speed range. Outside it words smear or rush.
pub const MIN_RATE: f32 = 0.5;
pub const MAX_RATE: f32 = 2.0;
/// Pitch shift range, semitones.
pub const MAX_PITCH: f32 = 6.0;
/// Integrated loudness of the finished file. -16 LUFS is the usual voiceover level for social
/// video; music under it gets ducked to taste.
pub const DEFAULT_LOUDNESS: f32 = -16.0;
pub const SAMPLE_RATE: u32 = 48000;

fn one() -> f32 {
    1.0
}
fn default_loudness() -> Option<f32> {
    Some(DEFAULT_LOUDNESS)
}

/// What the Speech Generator panel (or Claude) asks for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceRequest {
    /// The script, with optional markers (see `script`).
    pub text: String,
    /// Voice id (`af_heart`) or picker name (`Heart`).
    pub voice: String,
    /// Speaking rate, 1 = normal, 0.5 to 2. Kokoro changes how long each sound lasts, so pitch
    /// stays put.
    #[serde(default = "one")]
    pub rate: f32,
    /// Pitch shift in semitones, -6 to 6 (rubberband, formants kept, length unchanged).
    #[serde(default)]
    pub pitch: f32,
    /// Target loudness in LUFS. None leaves the level as Kokoro made it.
    #[serde(default = "default_loudness")]
    pub loudness: Option<f32>,
    #[serde(default)]
    pub pacing: Pacing,
}

impl VoiceRequest {
    pub fn new(text: impl Into<String>, voice: impl Into<String>, rate: f32) -> VoiceRequest {
        VoiceRequest { text: text.into(), voice: voice.into(), rate, pitch: 0.0, loudness: default_loudness(), pacing: Pacing::default() }
    }
}

/// Exactly what the helper's `razor_tts.py synth` reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobPlan {
    pub voice: String,
    pub lang: String,
    pub rate: f32,
    pub pitch: f32,
    pub sample_rate: u32,
    pub loudness: Option<f32>,
    pub chunks: Vec<Chunk>,
}

/// FNV-1a, 64 bit. Stable across runs and platforms (std's hasher isn't).
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl JobPlan {
    pub fn new(req: &VoiceRequest) -> Result<JobPlan, VoiceError> {
        let voice: &Voice = voices::find(&req.voice).ok_or_else(|| VoiceError::UnknownVoice(req.voice.clone()))?;
        if !req.rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&req.rate) {
            return Err(VoiceError::Invalid(format!("rate {} is outside {MIN_RATE} to {MAX_RATE}", req.rate)));
        }
        if !req.pitch.is_finite() || req.pitch.abs() > MAX_PITCH {
            return Err(VoiceError::Invalid(format!("pitch {} is outside -{MAX_PITCH} to {MAX_PITCH} semitones", req.pitch)));
        }
        if let Some(l) = req.loudness {
            if !l.is_finite() || !(-40.0..=-5.0).contains(&l) {
                return Err(VoiceError::Invalid(format!("loudness {l} LUFS is outside -40 to -5")));
            }
        }
        let chunks = script::plan_chunks(&req.text, req.rate as f64, &req.pacing);
        if !chunks.iter().any(|c| c.is_speech()) {
            return Err(VoiceError::Empty);
        }
        // Round so float noise in the UI's slider doesn't make a new cache entry.
        let r2 = |x: f32| (x * 100.0).round() / 100.0;
        let chunks = chunks
            .into_iter()
            .map(|c| match c {
                Chunk::Pause { secs } => Chunk::Pause { secs: (secs * 1000.0).round() / 1000.0 },
                c => c,
            })
            .collect();
        Ok(JobPlan {
            voice: voice.id.to_string(),
            lang: voice.lang_code().to_string(),
            rate: r2(req.rate),
            pitch: r2(req.pitch),
            sample_rate: SAMPLE_RATE,
            loudness: req.loudness.map(|l| (l * 10.0).round() / 10.0),
            chunks,
        })
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("plan serializes")
    }

    /// 16 hex digits naming this plan's output files.
    pub fn key(&self) -> String {
        format!("{:016x}", fnv1a(format!("razor-voice {RENDER_VERSION} kokoro-82m-v1.0 {}", self.to_json()).as_bytes()))
    }

    pub fn voice(&self) -> &'static Voice {
        voices::find(&self.voice).expect("plans only hold shipped voices")
    }

    pub fn speech_chunks(&self) -> usize {
        self.chunks.iter().filter(|c| c.is_speech()).count()
    }

    /// The words that will be spoken, markers removed.
    pub fn plain_text(&self) -> String {
        let parts: Vec<String> = self
            .chunks
            .iter()
            .filter_map(|c| match c {
                Chunk::Speech { text } => Some(script::plain_text(text)),
                _ => None,
            })
            .collect();
        parts.join(" ")
    }

    /// Rough length of the result in seconds before it's made (Kokoro reads about 2.6 words a
    /// second at rate 1), for the UI.
    pub fn estimated_secs(&self) -> f64 {
        let words = self.plain_text().split_whitespace().count() as f64;
        let pauses: f64 = self.chunks.iter().map(|c| if let Chunk::Pause { secs } = c { *secs } else { 0.0 }).sum();
        words / (2.6 * self.rate as f64) + pauses + script::CHUNK_PADDING * self.speech_chunks() as f64
    }

    /// Bin name for the result: "Heart: Meet Razor, the video editor".
    pub fn clip_name(&self) -> String {
        let text = self.plain_text();
        let mut words: Vec<&str> = text.split_whitespace().take(6).collect();
        let more = text.split_whitespace().count() > words.len();
        if let Some(last) = words.last_mut() {
            if more {
                *last = last.trim_end_matches(|c: char| !c.is_alphanumeric());
            }
        }
        let mut s = words.join(" ");
        if more {
            s.push_str("...");
        }
        format!("{}: {}", self.voice().name, s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_and_keys() {
        let req = VoiceRequest::new("Meet Razor. It cuts while you sleep.", "Heart", 1.0);
        let p = JobPlan::new(&req).unwrap();
        assert_eq!(p.voice, "af_heart");
        assert_eq!(p.lang, "a");
        assert_eq!(p.sample_rate, 48000);
        assert_eq!(p.loudness, Some(-16.0));
        assert_eq!(p.speech_chunks(), 1);
        assert_eq!(p.clip_name(), "Heart: Meet Razor. It cuts while you...");
        let est = p.estimated_secs();
        assert!((2.0..5.0).contains(&est), "{est}");
        // Same request, same key; any change, new key.
        let k = p.key();
        assert_eq!(k.len(), 16);
        assert_eq!(JobPlan::new(&req).unwrap().key(), k);
        assert_ne!(JobPlan::new(&VoiceRequest { rate: 1.1, ..req.clone() }).unwrap().key(), k);
        assert_ne!(JobPlan::new(&VoiceRequest { voice: "bm_george".into(), ..req.clone() }).unwrap().key(), k);
        // Slider noise rounds away.
        assert_eq!(JobPlan::new(&VoiceRequest { rate: 1.000_001, ..req.clone() }).unwrap().key(), k);
        // The British voices get the British G2P.
        assert_eq!(JobPlan::new(&VoiceRequest { voice: "Emma".into(), ..req.clone() }).unwrap().lang, "b");
        // The JSON the helper reads.
        let j: serde_json::Value = serde_json::from_str(&p.to_json()).unwrap();
        assert_eq!(j["chunks"][0]["type"], "speech");
        assert_eq!(j["voice"], "af_heart");
    }

    #[test]
    fn refuses_bad_requests() {
        let ok = VoiceRequest::new("Hello.", "af_heart", 1.0);
        assert_eq!(JobPlan::new(&VoiceRequest { voice: "am_santa".into(), ..ok.clone() }), Err(VoiceError::UnknownVoice("am_santa".into())));
        assert!(matches!(JobPlan::new(&VoiceRequest { rate: 3.0, ..ok.clone() }), Err(VoiceError::Invalid(_))));
        assert!(matches!(JobPlan::new(&VoiceRequest { rate: f32::NAN, ..ok.clone() }), Err(VoiceError::Invalid(_))));
        assert!(matches!(JobPlan::new(&VoiceRequest { pitch: 9.0, ..ok.clone() }), Err(VoiceError::Invalid(_))));
        assert!(matches!(JobPlan::new(&VoiceRequest { loudness: Some(0.0), ..ok.clone() }), Err(VoiceError::Invalid(_))));
        assert_eq!(JobPlan::new(&VoiceRequest { text: " [pause 1] ".into(), ..ok.clone() }), Err(VoiceError::Empty));
        assert!(JobPlan::new(&VoiceRequest { loudness: None, ..ok }).unwrap().loudness.is_none());
    }
}
