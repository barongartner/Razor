//! Ground truth for the library clips, typed. The JSON files live in `<library>/truth/` and a
//! copy is compiled in, so these work on any machine.
//!
//! Times are seconds of media time unless a field says frames.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The truth files compiled into the crate (kept in sync by `testkit-manifest`).
pub const EMBEDDED: &[(&str, &str)] = &[
    ("Talking Head.transcript.json", include_str!("../truth/Talking Head.transcript.json")),
    ("Talking Head.truth.json", include_str!("../truth/Talking Head.truth.json")),
    ("Multicam Event.transcript.json", include_str!("../truth/Multicam Event.transcript.json")),
    ("Multicam Event.truth.json", include_str!("../truth/Multicam Event.truth.json")),
    ("Music 120 BPM.beats.json", include_str!("../truth/Music 120 BPM.beats.json")),
    ("Music 128 BPM.beats.json", include_str!("../truth/Music 128 BPM.beats.json")),
    ("Phone VFR.timestamps.json", include_str!("../truth/Phone VFR.timestamps.json")),
    ("Scene Cuts.truth.json", include_str!("../truth/Scene Cuts.truth.json")),
    ("Shaky Handheld.truth.json", include_str!("../truth/Shaky Handheld.truth.json")),
];

/// Raw text of a truth file (`"Scene Cuts.truth.json"` or `"truth/Scene Cuts.truth.json"`).
pub fn raw(name: &str) -> Option<&'static str> {
    let name = name.strip_prefix("truth/").unwrap_or(name);
    EMBEDDED.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

/// A truth file parsed into `T`.
pub fn load<T: DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_str(raw(name)?).ok()
}

pub fn talking_head() -> SpeechTruth {
    load("Talking Head.truth.json").expect("talking head truth")
}
/// Word-level transcript in razor-analysis's `transcript.json` format.
pub fn talking_head_transcript() -> Transcript {
    load("Talking Head.transcript.json").expect("talking head transcript")
}
pub fn multicam() -> MulticamTruth {
    load("Multicam Event.truth.json").expect("multicam truth")
}
pub fn multicam_transcript() -> Transcript {
    load("Multicam Event.transcript.json").expect("multicam transcript")
}
pub fn music_120() -> BeatsTruth {
    load("Music 120 BPM.beats.json").expect("120 bpm truth")
}
pub fn music_128() -> BeatsTruth {
    load("Music 128 BPM.beats.json").expect("128 bpm truth")
}
pub fn vfr() -> VfrTruth {
    load("Phone VFR.timestamps.json").expect("vfr truth")
}
pub fn scene_cuts() -> SceneCutsTruth {
    load("Scene Cuts.truth.json").expect("scene cuts truth")
}
pub fn shake() -> ShakeTruth {
    load("Shaky Handheld.truth.json").expect("shake truth")
}

/// Mirror of razor-analysis's `Transcript` (only what tests need), so this crate doesn't
/// depend on razor-analysis.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub language: String,
    pub duration: f64,
    pub segments: Vec<Segment>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub words: Vec<TranscriptWord>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptWord {
    pub start: f64,
    pub end: f64,
    /// Punctuation stays attached ("back."), like Whisper.
    pub text: String,
    #[serde(default)]
    pub prob: f32,
}

impl Transcript {
    pub fn words(&self) -> impl Iterator<Item = &TranscriptWord> {
        self.segments.iter().flat_map(|s| s.words.iter())
    }
    pub fn text(&self) -> String {
        self.segments.iter().map(|s| s.text.trim()).collect::<Vec<_>>().join(" ")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Span {
    #[serde(default)]
    pub phrase: u32,
    #[serde(default)]
    pub text: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Gap {
    pub start: f64,
    pub end: f64,
    pub seconds: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimedWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

/// Talking head (and the multicam commentary): where each phrase is, every silence of 300 ms
/// or more under -40 dBFS, and the filler words.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SpeechTruth {
    #[serde(default)]
    pub voice: String,
    pub duration: f64,
    pub phrases: Vec<Span>,
    #[serde(default)]
    pub pauses_designed: Vec<serde_json::Value>,
    pub silences: Vec<Gap>,
    #[serde(default)]
    pub silences_over_1s: Vec<Gap>,
    #[serde(default)]
    pub fillers: Vec<TimedWord>,
    #[serde(default)]
    pub word_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BeatsTruth {
    pub bpm: f64,
    pub first_beat: f64,
    pub beat_seconds: f64,
    pub beats: usize,
    pub bars: usize,
    pub beats_per_bar: u32,
    pub downbeats: Vec<f64>,
    pub beat_times: Vec<f64>,
    /// Last beat's bar ends here; a short tail rings after.
    pub music_ends: f64,
    pub duration: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VfrTruth {
    pub frames: usize,
    /// Presentation time of every frame, sorted.
    pub timestamps: Vec<f64>,
    pub min_gap: f64,
    pub max_gap: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SceneCutsTruth {
    pub fps: u32,
    pub frames: u32,
    /// First frame of each new shot.
    pub hard_cuts_frames: Vec<i64>,
    pub hard_cuts_seconds: Vec<f64>,
    pub dissolve: Dissolve,
    /// A white flash inside a shot, not a cut.
    pub flash_frames: Vec<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Dissolve {
    pub from_frame: i64,
    pub to_frame: i64,
    pub from: f64,
    pub to: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShakeTruth {
    pub fps: u32,
    pub frames: Vec<ShakeFrame>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShakeFrame {
    pub frame: u32,
    /// Top-left of the 1920x1080 window in the rotated 2880x1620 source.
    pub crop_x: i32,
    pub crop_y: i32,
    /// The intended camera move (smooth pan).
    pub pan_x: f64,
    pub pan_y: f64,
    /// The unwanted shake a stabilizer should remove.
    pub jitter_x: f64,
    pub jitter_y: f64,
    pub rotation_cw_deg: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MulticamTruth {
    /// Event length in seconds; angle A covers all of it.
    pub duration: f64,
    pub claps: Vec<f64>,
    pub angles: Vec<AngleTruth>,
    #[serde(default)]
    pub speech: SpeechTruth,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AngleTruth {
    pub file: String,
    pub event_start_frame: i64,
    /// Event time of the angle's first frame.
    pub event_start: f64,
    /// `razor_core::Angle::offset` in seconds when multicam time is event time (= -event_start).
    pub offset: f64,
    pub frames: i64,
    pub duration: f64,
    pub crop: String,
    pub audio: String,
    pub claps_in_angle_time: Vec<f64>,
}
