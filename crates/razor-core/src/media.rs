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
    /// Shape of one stored pixel (HDV is 1440x1080 at 4:3, so it displays 1920x1080). Files
    /// saved before this existed read as square.
    #[serde(default)]
    pub sar: Sar,
    /// Variable frame rate (phones): frames don't arrive at `rate`. `rate` is the nominal
    /// rate; the measured rates below say what really happened. Edit from a constant-rate
    /// proxy.
    #[serde(default)]
    pub vfr: bool,
    /// Measured average rate, frames over duration. 0 when not measured.
    #[serde(default)]
    pub avg_fps: f64,
    /// Measured fastest rate (shortest gap between frames). 0 when not measured.
    #[serde(default)]
    pub max_fps: f64,
}

/// Sample (pixel) aspect ratio, `num:den`. 0 in either half means unknown and reads as square.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Sar {
    pub num: u32,
    pub den: u32,
}

impl Default for Sar {
    fn default() -> Sar {
        Sar::SQUARE
    }
}

impl Sar {
    pub const SQUARE: Sar = Sar { num: 1, den: 1 };
    pub const fn new(num: u32, den: u32) -> Sar {
        Sar { num, den }
    }
    /// This ratio, or square when it has a zero in it (FFmpeg says 0:1 for "not set").
    pub fn usable(self) -> Sar {
        if self.num == 0 || self.den == 0 { Sar::SQUARE } else { self }
    }
    pub fn is_square(self) -> bool {
        let s = self.usable();
        s.num == s.den
    }
    pub fn value(self) -> f64 {
        let s = self.usable();
        s.num as f64 / s.den as f64
    }
    /// Parse FFmpeg's `4:3` (or `4/3`). Unknown or malformed gives None.
    pub fn parse(s: &str) -> Option<Sar> {
        let (a, b) = s.trim().split_once([':', '/'])?;
        let (num, den) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        (num > 0 && den > 0).then_some(Sar { num, den })
    }
}

impl VideoInfo {
    /// Stored size with the pixel shape applied (the width stretches or squeezes, the height
    /// stays), before rotation. 1440x1080 at 4:3 is 1920x1080.
    pub fn square_size(&self) -> (u32, u32) {
        let s = self.sar.usable();
        if s.num == s.den {
            return (self.width, self.height);
        }
        let w = (self.width as u64 * s.num as u64 + s.den as u64 / 2) / s.den as u64;
        (w.clamp(1, u32::MAX as u64) as u32, self.height)
    }
    /// Upright size in square pixels: pixel shape, then rotation.
    pub fn display_size(&self) -> (u32, u32) {
        let (w, h) = self.square_size();
        if self.rotation.rem_euclid(180) == 90 { (h, w) } else { (w, h) }
    }
    /// Width over height as displayed.
    pub fn display_aspect(&self) -> f64 {
        let (w, h) = self.display_size();
        if h == 0 { 0.0 } else { w as f64 / h as f64 }
    }
    /// The rate to step frames at: the nominal rate, or for variable rate footage the measured
    /// average snapped to a standard rate when there is one.
    pub fn edit_rate(&self) -> Rate {
        if self.vfr && self.avg_fps > 0.0 && self.avg_fps.is_finite() { Rate::from_f64(self.avg_fps) } else { self.rate.usable() }
    }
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
    /// Upright size in square pixels (sample aspect ratio and rotation applied).
    pub fn display_size(&self) -> Option<(u32, u32)> {
        Some(self.video.as_ref()?.display_size())
    }
    /// Rate the timecode counts in: the video's nominal rate, 30 for files with no picture.
    pub fn timecode_rate(&self) -> Rate {
        self.video.as_ref().map(|v| v.rate.usable()).unwrap_or_default()
    }
    /// True when the file's start timecode is written drop-frame (`;` before the frames).
    pub fn timecode_is_drop_frame(&self) -> bool {
        self.timecode.as_deref().map(crate::time::is_drop_frame_label).unwrap_or(false)
    }
    /// Where the file's own timecode starts, as a time (00:00:58;00 at 29.97 is frame 1740).
    /// None when the file has no timecode or it doesn't parse.
    pub fn timecode_start(&self) -> Option<Time> {
        Time::parse_timecode(self.timecode.as_deref()?, self.timecode_rate())
    }
    /// The file's timecode at `source` (time from the start of the file): the start offset
    /// added, written drop-frame when the file's timecode is. Files without timecode count
    /// from 00:00:00:00.
    pub fn source_timecode(&self, source: Time) -> String {
        let rate = self.timecode_rate();
        let t = self.timecode_start().unwrap_or(Time::ZERO) + source;
        t.timecode_as(rate, self.timecode_is_drop_frame())
    }
    /// Source time for a timecode label read off this file (the inverse of `source_timecode`).
    pub fn source_time_at_timecode(&self, tc: &str) -> Option<Time> {
        let rate = self.timecode_rate();
        Some(Time::parse_timecode(tc, rate)? - self.timecode_start().unwrap_or(Time::ZERO))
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
    /// A keyword collection: media with this keyword on any range (case ignored). Needs the
    /// project's keyword ranges, so evaluate with `SmartRule::matches_in`.
    Keyword { keyword: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(v: VideoInfo, tc: Option<&str>) -> MediaInfo {
        MediaInfo {
            kind: MediaKind::Video,
            duration: Time::from_secs(10.0),
            video: Some(v),
            audio: vec![],
            container: "mov".into(),
            creation_time: None,
            timecode: tc.map(String::from),
            file_size: 0,
        }
    }

    #[test]
    fn display_size_honors_sar_and_rotation() {
        let hdv = VideoInfo { width: 1440, height: 1080, sar: Sar::new(4, 3), ..Default::default() };
        assert_eq!(hdv.display_size(), (1920, 1080));
        assert_eq!(info(hdv.clone(), None).display_size(), Some((1920, 1080)));
        let turned = VideoInfo { rotation: 90, ..hdv };
        assert_eq!(turned.display_size(), (1080, 1920));
        // NTSC DV 4:3 squeezes: 720x480 at 10:11 is 655x480.
        let dv = VideoInfo { width: 720, height: 480, sar: Sar::new(10, 11), ..Default::default() };
        assert_eq!(dv.display_size(), (655, 480));
        // Unknown (0:1) and missing are square.
        let phone = VideoInfo { width: 1080, height: 1920, sar: Sar::new(0, 1), ..Default::default() };
        assert_eq!(phone.display_size(), (1080, 1920));
        assert!((phone.display_aspect() - 0.5625).abs() < 1e-9);
        assert_eq!(Sar::parse("4:3"), Some(Sar::new(4, 3)));
        assert_eq!(Sar::parse("0:1"), None);
        assert_eq!(Sar::parse("junk"), None);
        assert_eq!(VideoInfo { width: 0, height: 0, sar: Sar::new(4, 3), ..Default::default() }.display_size(), (1, 0));
    }

    #[test]
    fn old_files_read_square_and_constant_rate() {
        let old = r#"{"width":1440,"height":1080,"rate":{"num":25,"den":1},"rotation":0,"codec":"h264","pix_fmt":"yuv420p","bit_depth":8,"has_alpha":false,"color_primaries":"","color_transfer":"","color_matrix":"","full_range":false,"stream_index":0}"#;
        let v: VideoInfo = serde_json::from_str(old).unwrap();
        assert_eq!(v.sar, Sar::SQUARE);
        assert!(!v.vfr);
        assert_eq!(v.avg_fps, 0.0);
        assert_eq!(v.edit_rate(), Rate::FPS_25);
        let back: VideoInfo = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(back, v);
    }

    #[test]
    fn vfr_edit_rate() {
        let v = VideoInfo { rate: Rate::FPS_60, vfr: true, avg_fps: 29.98, max_fps: 60.0, ..Default::default() };
        assert_eq!(v.edit_rate(), Rate::FPS_29_97);
        let v = VideoInfo { rate: Rate::FPS_60, vfr: true, avg_fps: f64::NAN, ..Default::default() };
        assert_eq!(v.edit_rate(), Rate::FPS_60);
    }

    #[test]
    fn timecode_start_offsets() {
        let v = VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_29_97, ..Default::default() };
        let cam = info(v.clone(), Some("00:00:58;00"));
        assert!(cam.timecode_is_drop_frame());
        let start = cam.timecode_start().unwrap();
        assert_eq!(start, Time::from_frames(1740, Rate::FPS_29_97));
        assert_eq!(cam.source_timecode(Time::ZERO), "00:00:58;00");
        assert_eq!(cam.source_timecode(Time::from_frames(60, Rate::FPS_29_97)), "00:01:00;02");
        assert_eq!(cam.source_time_at_timecode("00:01:00;02"), Some(Time::from_frames(60, Rate::FPS_29_97)));
        let ndf = info(VideoInfo { rate: Rate::FPS_25, ..v.clone() }, Some("10:00:00:00"));
        assert_eq!(ndf.source_timecode(Time::from_secs(1.0)), "10:00:01:00");
        let none = info(v.clone(), None);
        assert_eq!(none.timecode_start(), None);
        assert_eq!(none.source_timecode(Time::ZERO), "00:00:00:00");
        let junk = info(v, Some("garbage"));
        assert_eq!(junk.timecode_start(), None);
        assert_eq!(junk.source_time_at_timecode("00:00:01:00"), Some(Time::from_frames(30, Rate::FPS_29_97)));
    }
}
