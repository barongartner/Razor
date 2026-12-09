//! Audio role tags (Essential Sound types): per-window role scores from the helper's PANNs CNN14
//! or the local heuristic, folded into one role per clip and runs of roles over time.
//!
//! Stored per media stream as JSON at `CacheKey::tags_path` (see `cache`). The clip-level role
//! goes into `MediaItem::audio_role` through `Project::set_audio_role`.

use razor_core::{AudioRole, RoleKind, Time, TimeRange};
use serde::{Deserialize, Serialize};

/// Windows quieter than this are silence and get no role.
pub const SILENT_DB: f64 = -55.0;
/// Windows whose best score is under this have no clear role.
pub const MIN_SCORE: f64 = 0.15;
/// The local heuristic is much cruder than CNN14: one of its windows only counts towards a role
/// when its best score is at least this. A clip with no sure window stays untagged (talk-like
/// noise with no pitch, a held test tone) rather than taking a guess that Auto Duck and Smart
/// Edits would then trust.
pub const HEURISTIC_SURE: f64 = 0.5;
/// Heuristic windows this far under the clip's loudest window don't vote on its role.
pub const HEURISTIC_RANGE_DB: f64 = 20.0;
/// Share of a clip's sounding windows the heuristic must be sure of, all for one role, to tag
/// it (dialogue still needs only `DIALOGUE_SHARE`).
pub const HEURISTIC_CLIP_SHARE: f64 = 0.4;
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
    /// Score of a role. The tagger knows the four built-in roles; custom roles score 0.
    pub fn get(&self, r: &AudioRole) -> f64 {
        match r.role {
            RoleKind::Dialogue => self.dialogue,
            RoleKind::Music => self.music,
            RoleKind::Effects => self.sfx,
            RoleKind::Ambience => self.ambience,
            RoleKind::Custom { .. } => 0.0,
        }
    }
    pub fn set(&mut self, r: &AudioRole, v: f64) {
        match r.role {
            RoleKind::Dialogue => self.dialogue = v,
            RoleKind::Music => self.music = v,
            RoleKind::Effects => self.sfx = v,
            RoleKind::Ambience => self.ambience = v,
            RoleKind::Custom { .. } => {}
        }
    }
    /// Highest-scoring role and its score.
    pub fn best(&self) -> (AudioRole, f64) {
        RoleKind::BUILTIN
            .into_iter()
            .map(AudioRole::new)
            .map(|r| {
                let v = self.get(&r);
                (r, v)
            })
            .fold((AudioRole::effects(), f64::MIN), |a, b| if b.1 > a.1 { b } else { a })
    }
}

/// CNN14 scores below this mean the model isn't sure; the window then goes by the signal
/// heuristic instead. CNN14 is weak on 2 s windows that are mostly silence between short
/// effects (impacts, beeps, shots scored under 0.15 for every class).
pub const CONFIDENT: f64 = 0.3;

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
    /// The Rust heuristic's scores for the same window, when the model was CNN14.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heuristic: Option<RoleScores>,
}

impl WindowTag {
    /// The window's role. With CNN14 scores plus heuristic scores: a confident model wins,
    /// except that an "effect" whose level never moves for the whole window is a bed
    /// (traffic rumble came out as CNN14 "Vehicle" 0.43); an unsure model defers to the heuristic.
    pub fn role(&self) -> Option<AudioRole> {
        if self.level_db < SILENT_DB {
            return None;
        }
        let (r, s) = self.scores.best();
        if let Some(h) = &self.heuristic {
            if s < CONFIDENT {
                let (hr, hs) = h.best();
                return (hs >= MIN_SCORE).then_some(hr);
            }
            if r == AudioRole::effects() && h.ambience >= 0.5 {
                return Some(AudioRole::ambience());
            }
        }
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
    /// A window's role, as `WindowTag::role`, except that a heuristic-only window needs to be
    /// sure (`HEURISTIC_SURE`) and within `HEURISTIC_RANGE_DB` of the clip's loudest window:
    /// the near-silent pauses between a talker's lines are not what the clip is.
    fn window_role(&self, w: &WindowTag) -> Option<AudioRole> {
        let r = w.role()?;
        if self.model != "heuristic" {
            return Some(r);
        }
        let loudest = self.windows.iter().map(|x| x.level_db).fold(f64::MIN, f64::max);
        (w.scores.best().1 >= HEURISTIC_SURE && w.level_db >= loudest - HEURISTIC_RANGE_DB).then_some(r)
    }

    /// Share of sounding windows per role (sums to 1 unless nothing sounds). For the local
    /// heuristic the share is of every window that sounds within `HEURISTIC_RANGE_DB` of the
    /// loudest, sure or not, so windows it can't call count against every role.
    pub fn shares(&self) -> RoleScores {
        let mut s = RoleScores::default();
        let roles: Vec<AudioRole> = self.windows.iter().filter_map(|w| self.window_role(w)).collect();
        if roles.is_empty() {
            return s;
        }
        let total = if self.model == "heuristic" {
            let loudest = self.windows.iter().map(|x| x.level_db).fold(f64::MIN, f64::max);
            self.windows.iter().filter(|w| w.level_db >= SILENT_DB && w.level_db >= loudest - HEURISTIC_RANGE_DB).count().max(roles.len())
        } else {
            roles.len()
        };
        for r in &roles {
            s.set(r, s.get(r) + 1.0 / total as f64);
        }
        s
    }

    /// The clip's role: dialogue if it talks in at least `DIALOGUE_SHARE` of its sounding
    /// windows, otherwise the role covering the most windows. None for silence, and for the
    /// local heuristic also when no role covers `HEURISTIC_CLIP_SHARE` of it (it isn't sure).
    pub fn dominant(&self) -> Option<AudioRole> {
        let s = self.shares();
        if s.dialogue >= DIALOGUE_SHARE {
            return Some(AudioRole::dialogue());
        }
        let (r, v) = s.best();
        let need = if self.model == "heuristic" { HEURISTIC_CLIP_SHARE } else { f64::MIN_POSITIVE };
        (v >= need).then_some(r)
    }

    /// Role at media time `t`: the window centred nearest to it.
    pub fn role_at(&self, t: Time) -> Option<AudioRole> {
        let s = t.secs();
        self.windows
            .iter()
            .min_by(|a, b| ((a.start + a.end) / 2.0 - s).abs().total_cmp(&((b.start + b.end) / 2.0 - s).abs()))
            .and_then(|w| self.window_role(w))
    }

    /// Runs of the same role over the media, each window owning the hop around its centre.
    pub fn segments(&self) -> Vec<(TimeRange, AudioRole)> {
        let mut out: Vec<(TimeRange, AudioRole)> = Vec::new();
        let n = self.windows.len();
        for (i, w) in self.windows.iter().enumerate() {
            let Some(r) = self.window_role(w) else { continue };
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

    /// Attach the heuristic's scores to each window (the heuristic window starting nearest).
    pub fn with_heuristic(mut self, h: &ClipTags) -> ClipTags {
        if h.windows.is_empty() {
            return self;
        }
        for w in &mut self.windows {
            let near = h.windows.iter().min_by(|a, b| (a.start - w.start).abs().total_cmp(&(b.start - w.start).abs())).unwrap();
            w.heuristic = Some(near.scores);
        }
        self
    }

    /// The same tags with the heuristic dropped (the model on its own).
    pub fn model_only(&self) -> ClipTags {
        let mut t = self.clone();
        t.windows.iter_mut().for_each(|w| w.heuristic = None);
        t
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
