//! Audio role tags (Essential Sound types): per-window role scores from the helper's PANNs CNN14
//! or the local heuristic, folded into one role per clip and runs of roles over time.
//!
//! Stored per media stream as JSON at `CacheKey::tags_path` (see `cache`). The clip-level role
//! goes into `MediaItem::audio_role` through `Project::set_audio_role`.

use razor_core::{AudioRole, Time, TimeRange};
use serde::{Deserialize, Serialize};

/// Windows quieter than this are silence and get no role.
pub const SILENT_DB: f64 = -55.0;
/// Windows whose best score is under this have no clear role.
pub const MIN_SCORE: f64 = 0.15;
/// A clip with dialogue in at least this share of its sounding windows is a dialogue clip, even
/// when music plays under it: for mixing, a talking clip over a music bed is dialogue.
pub const DIALOGUE_SHARE: f64 = 0.3;

#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoleScores {
    pub dialogue: f64,
    pub music: f64,
    pub sfx: f64,
    pub ambience: f64,
}

impl RoleScores {
    pub fn get(&self, r: AudioRole) -> f64 {
        match r {
            AudioRole::Dialogue => self.dialogue,
            AudioRole::Music => self.music,
            AudioRole::Sfx => self.sfx,
            AudioRole::Ambience => self.ambience,
        }
    }
    pub fn set(&mut self, r: AudioRole, v: f64) {
        match r {
            AudioRole::Dialogue => self.dialogue = v,
            AudioRole::Music => self.music = v,
            AudioRole::Sfx => self.sfx = v,
            AudioRole::Ambience => self.ambience = v,
        }
    }
    /// Highest-scoring role and its score.
    pub fn best(&self) -> (AudioRole, f64) {
        AudioRole::ALL.into_iter().map(|r| (r, self.get(r))).fold((AudioRole::Sfx, f64::MIN), |a, b| if b.1 > a.1 { b } else { a })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowTag {
    /// Seconds from the start of the media.
    pub start: f64,
    pub end: f64,
    pub level_db: f64,
    pub scores: RoleScores,
    /// Top AudioSet labels with probabilities (CNN14 only).
    #[serde(default)]
    pub top: Vec<(String, f64)>,
}

impl WindowTag {
    pub fn role(&self) -> Option<AudioRole> {
        if self.level_db < SILENT_DB {
            return None;
        }
        let (r, s) = self.scores.best();
        (s >= MIN_SCORE).then_some(r)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipTags {
    /// `panns_cnn14` or `heuristic`.
    pub model: String,
    /// Seconds.
    pub duration: f64,
    pub window: f64,
    pub hop: f64,
    pub windows: Vec<WindowTag>,
}

impl ClipTags {
    /// Share of sounding windows per role (sums to 1 unless nothing sounds).
    pub fn shares(&self) -> RoleScores {
        let mut s = RoleScores::default();
        let roles: Vec<AudioRole> = self.windows.iter().filter_map(|w| w.role()).collect();
        if roles.is_empty() {
            return s;
        }
        for r in &roles {
            s.set(*r, s.get(*r) + 1.0 / roles.len() as f64);
        }
        s
    }

    /// The clip's role: dialogue if it talks in at least `DIALOGUE_SHARE` of its sounding
    /// windows, otherwise the role covering the most windows. None for silence.
    pub fn dominant(&self) -> Option<AudioRole> {
        let s = self.shares();
        if s.dialogue >= DIALOGUE_SHARE {
            return Some(AudioRole::Dialogue);
        }
        let (r, v) = s.best();
        (v > 0.0).then_some(r)
    }

    /// Role at media time `t`: the window centred nearest to it.
    pub fn role_at(&self, t: Time) -> Option<AudioRole> {
        let s = t.secs();
        self.windows
            .iter()
            .min_by(|a, b| ((a.start + a.end) / 2.0 - s).abs().total_cmp(&((b.start + b.end) / 2.0 - s).abs()))
            .and_then(|w| w.role())
    }

    /// Runs of the same role over the media, each window owning the hop around its centre.
    pub fn segments(&self) -> Vec<(TimeRange, AudioRole)> {
        let mut out: Vec<(TimeRange, AudioRole)> = Vec::new();
        let n = self.windows.len();
        for (i, w) in self.windows.iter().enumerate() {
            let Some(r) = w.role() else { continue };
            let c = (w.start + w.end) / 2.0;
            let a = if i == 0 { 0.0 } else { c - self.hop / 2.0 };
            let b = if i + 1 == n { self.duration } else { c + self.hop / 2.0 };
            let range = TimeRange::new(Time::from_secs(a.max(0.0)), Time::from_secs(b.min(self.duration)));
            match out.last_mut() {
                Some((last, lr)) if *lr == r && (range.start - last.end).abs() <= Time::from_millis(1) => last.end = range.end,
                _ => out.push((range, r)),
            }
        }
        out
    }

    /// Shift every window by `offset` seconds (merging tags of pieces of a long file).
    pub fn offset(mut self, offset: f64) -> ClipTags {
        for w in &mut self.windows {
            w.start += offset;
            w.end += offset;
        }
        self
    }

    pub fn load(path: &std::path::Path) -> crate::Result<ClipTags> {
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    }
    pub fn save(&self, path: &std::path::Path) -> crate::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = crate::wav::part_path(path);
        std::fs::write(&tmp, serde_json::to_string(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}
