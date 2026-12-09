//! Media in the project: what's in the bin, what FFmpeg found in each file, proxies, and the
//! results of background analysis.

use crate::ids::*;
use crate::sequence::Marker;
use crate::time::{Rate, Time};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Audio,
    Image,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VideoInfo {
    /// Stored (coded) size. Use `MediaInfo::display_size` for the upright size.
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    /// Degrees clockwise the picture must turn to display upright (iPhone side data).
    pub rotation: i32,
    pub codec: String,
    pub pix_fmt: String,
    pub bit_depth: u8,
    pub has_alpha: bool,
    pub color_primaries: String,
    pub color_transfer: String,
    pub color_matrix: String,
    pub full_range: bool,
    pub stream_index: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioInfo {
    pub stream_index: u32,
    pub sample_rate: u32,
    pub channels: u16,
    pub codec: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub kind: MediaKind,
    /// `Time::MAX` for stills (they last as long as you want).
    pub duration: Time,
    pub video: Option<VideoInfo>,
    #[serde(default)]
    pub audio: Vec<AudioInfo>,
    pub container: String,
    #[serde(default)]
    pub creation_time: Option<String>,
    #[serde(default)]
    pub timecode: Option<String>,
    pub file_size: u64,
}

impl MediaInfo {
    pub fn display_size(&self) -> Option<(u32, u32)> {
        let v = self.video.as_ref()?;
        Some(if v.rotation.rem_euclid(180) == 90 { (v.height, v.width) } else { (v.width, v.height) })
    }
    pub fn has_video(&self) -> bool {
        self.video.is_some()
    }
    pub fn has_audio(&self) -> bool {
        !self.audio.is_empty()
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    #[default]
    None,
    Red,
    Orange,
    Yellow,
    Green,
    Cyan,
    Blue,
    Purple,
    Pink,
    Gray,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rating {
    #[default]
    None,
    Favorite,
    Reject,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proxy {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub status: JobStatus,
}

/// Kinds of background analysis. Each result is a file in the project cache; its format is
/// owned by razor-analysis (`razor_analysis::formats`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisKind {
    Transcript,
    Silences,
    Scenes,
    Beats,
    Loudness,
    Waveform,
    Thumbnails,
    Stabilize,
    ColorStats,
    Subject,
}

/// What an audio clip mostly is, like Premiere's Essential Sound types. Set by audio tagging
/// (razor-enhance: PANNs CNN14 on the helper, or a Rust heuristic) or by hand.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioRole {
    Dialogue,
    Music,
    Sfx,
    Ambience,
}

impl AudioRole {
    pub const ALL: [AudioRole; 4] = [AudioRole::Dialogue, AudioRole::Music, AudioRole::Sfx, AudioRole::Ambience];
    /// Id used in files and tools: `dialogue`, `music`, `sfx`, `ambience`.
    pub fn id(self) -> &'static str {
        match self {
            AudioRole::Dialogue => "dialogue",
            AudioRole::Music => "music",
            AudioRole::Sfx => "sfx",
            AudioRole::Ambience => "ambience",
        }
    }
    /// Name shown in the UI.
    pub fn label(self) -> &'static str {
        match self {
            AudioRole::Dialogue => "Dialogue",
            AudioRole::Music => "Music",
            AudioRole::Sfx => "SFX",
            AudioRole::Ambience => "Ambience",
        }
    }
    pub fn from_id(s: &str) -> Option<AudioRole> {
        AudioRole::ALL.into_iter().find(|r| r.id() == s)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnalysisEntry {
    pub path: String,
    pub status: JobStatus,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaItem {
    pub id: MediaId,
    pub path: String,
    pub name: String,
    pub bin: Option<BinId>,
    pub info: MediaInfo,
    #[serde(default)]
    pub proxy: Option<Proxy>,
    #[serde(default)]
    pub label: Label,
    #[serde(default)]
    pub rating: Rating,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub analysis: BTreeMap<AnalysisKind, AnalysisEntry>,
    /// True when the file is missing on disk (relink it).
    #[serde(default)]
    pub offline: bool,
    /// Markers in source time.
    #[serde(default)]
    pub markers: Vec<Marker>,
    /// Essential Sound role of the audio (dialogue, music, SFX, ambience), from audio tagging or
    /// set by hand with `Project::set_audio_role`. None until tagged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_role: Option<AudioRole>,
}

impl MediaItem {
    pub fn analysis_done(&self, kind: AnalysisKind) -> Option<&str> {
        self.analysis.get(&kind).filter(|a| a.status == JobStatus::Done).map(|a| a.path.as_str())
    }
}

/// A named piece of a media file that lives in the bin like a clip of its own. Edits from a
/// subclip can't reach outside its range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Subclip {
    pub id: SubclipId,
    pub name: String,
    pub media: MediaId,
    /// Range of the parent media, in source time.
    pub range: crate::time::TimeRange,
    #[serde(default)]
    pub bin: Option<BinId>,
    #[serde(default)]
    pub label: Label,
    #[serde(default)]
    pub rating: Rating,
    #[serde(default)]
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bin {
    pub id: BinId,
    pub name: String,
    pub parent: Option<BinId>,
}

/// A bin that fills itself from a rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmartBin {
    pub id: BinId,
    pub name: String,
    pub rule: SmartRule,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SmartRule {
    Kind { kind: MediaKind },
    Rating { rating: Rating },
    Label { label: Label },
    /// Matches file name, notes, and the transcript when there is one.
    Text { query: String },
    /// Media whose `audio_role` is `role` (dialogue, music, SFX, ambience).
    AudioRole { role: AudioRole },
    All { rules: Vec<SmartRule> },
    Any { rules: Vec<SmartRule> },
}
