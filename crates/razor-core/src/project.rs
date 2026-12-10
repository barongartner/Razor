//! The project file: media, bins, sequences, multicam clips and settings. Saved as JSON.

use crate::ids::*;
use crate::media::*;
use crate::sequence::*;
use crate::time::Time;
use crate::{EditError, EditResult};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const PROJECT_VERSION: u32 = 1;
/// Project files end in `.razorproj` (`.razor` is Blazor's and `.rzr` was Speed Razor's).
pub const PROJECT_EXT: &str = "razorproj";

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// Play proxies when they exist.
    #[default]
    Auto,
    /// Always play originals.
    Off,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectSettings {
    pub proxy_mode: ProxyMode,
    /// Where proxies, analysis and render cache live for this project.
    pub cache_dir: String,
    pub default_sequence: SequenceSettings,
    /// How long a still image is when it goes on the timeline (Edit > Preferences).
    #[serde(default = "default_still")]
    pub still_duration: crate::time::Time,
    /// Per-media color overrides (HDR handling). Missing means defaults. Entries for removed
    /// media are harmless: ids are never reused.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub media_color: std::collections::BTreeMap<MediaId, crate::color_mgmt::MediaColor>,
}

fn default_still() -> Time {
    Time::from_secs(5.0)
}

impl Default for ProjectSettings {
    fn default() -> Self {
        ProjectSettings {
            proxy_mode: ProxyMode::Auto,
            cache_dir: r"F:\Space\Razor\Cache".into(),
            default_sequence: SequenceSettings::default(),
            still_duration: default_still(),
            media_color: Default::default(),
        }
    }
}

/// Hands out ids through `&self`, so ops can allocate while holding a mutable borrow of a
/// sequence. Always compares equal (a used-up id is not a project change).
#[derive(Debug, Default)]
pub struct IdCounter(std::sync::atomic::AtomicU64);

impl IdCounter {
    pub fn next<T: From<u64>>(&self) -> T {
        T::from(self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
    /// The id the next `next()` hands out. Every id in a valid project is below it.
    pub fn peek(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Never hand out anything below `v` again (undo keeps the high-water mark so ids that
    /// existed in an undone state are never reused for something else).
    pub(crate) fn bump_to(&self, v: u64) {
        self.0.fetch_max(v, std::sync::atomic::Ordering::Relaxed);
    }
    /// `bump_to` for callers outside razor-core: replacing a whole project with an older copy
    /// (restoring a version) keeps the current high-water mark so no id is handed out twice.
    pub fn keep_at_least(&self, v: u64) {
        self.bump_to(v);
    }
}
impl Clone for IdCounter {
    fn clone(&self) -> Self {
        IdCounter(std::sync::atomic::AtomicU64::new(self.0.load(std::sync::atomic::Ordering::Relaxed)))
    }
}
impl PartialEq for IdCounter {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Serialize for IdCounter {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }
}
impl<'de> Deserialize<'de> for IdCounter {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(IdCounter(std::sync::atomic::AtomicU64::new(u64::deserialize(d)?)))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    pub name: String,
    pub(crate) next_id: IdCounter,
    /// Bumped on every committed change. Caches key off it.
    #[serde(default)]
    pub revision: u64,
    pub settings: ProjectSettings,
    pub media: Vec<MediaItem>,
    pub bins: Vec<Bin>,
    #[serde(default)]
    pub smart_bins: Vec<SmartBin>,
    pub sequences: Vec<Sequence>,
    #[serde(default)]
    pub multicams: Vec<Multicam>,
    #[serde(default)]
    pub active_sequence: Option<SequenceId>,
    /// Saved title styles by name.
    #[serde(default)]
    pub title_styles: Vec<(String, TextStyle)>,
    #[serde(default)]
    pub subclips: Vec<Subclip>,
    /// Motion graphics templates used in this project. Instances find their definition here,
    /// so they keep working when the template library changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<crate::template::Template>,
    /// Fields from the file this build doesn't know (a newer build added them), written back
    /// on save so they survive a round trip through this build. Filled by `load_robust`.
    #[serde(skip)]
    pub unknown: crate::load::UnknownFields,
    /// Final Cut keywords on media and source ranges (keyword collections).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyword_ranges: Vec<crate::ops::KeywordRange>,
    /// Favorite and reject ranges of media.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rated_ranges: Vec<crate::ops::RatedRange>,
    /// Saved effect stacks and single effects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effect_presets: Vec<crate::ops::EffectPreset>,
    /// Custom audio roles, and the subroles and colors of every role.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_roles: Vec<crate::ops::RoleDef>,
    /// Source monitor in and out marks per media file, so they come back when the clip is
    /// opened again and undo like any other mark (`ops/source_marks.rs`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub source_marks: std::collections::BTreeMap<MediaId, (Option<Time>, Option<Time>)>,
    /// Adjustment layers made in the bin (File > New > Adjustment Layer), dragged onto a
    /// track as often as wanted (`ops/bin_extras.rs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adjustment_layers: Vec<crate::ops::AdjustmentLayerDef>,
}

impl Project {
    pub fn new(name: impl Into<String>) -> Project {
        let mut p = Project {
            version: PROJECT_VERSION,
            name: name.into(),
            next_id: IdCounter(std::sync::atomic::AtomicU64::new(1)),
            revision: 0,
            settings: ProjectSettings::default(),
            media: Vec::new(),
            bins: Vec::new(),
            smart_bins: Vec::new(),
            sequences: Vec::new(),
            multicams: Vec::new(),
            active_sequence: None,
            title_styles: Vec::new(),
            subclips: Vec::new(),
            templates: Vec::new(),
            unknown: Default::default(),
            keyword_ranges: Vec::new(),
            rated_ranges: Vec::new(),
            effect_presets: Vec::new(),
            audio_roles: Vec::new(),
            source_marks: Default::default(),
            adjustment_layers: Vec::new(),
        };
        let settings = p.settings.default_sequence.clone();
        let s = p.add_sequence("Sequence 1", settings);
        p.active_sequence = Some(s);
        p
    }

    /// A fresh id of any kind.
    pub fn alloc<T: From<u64>>(&self) -> T {
        self.next_id.next()
    }
    pub fn ids(&self) -> &IdCounter {
        &self.next_id
    }

    pub fn media(&self, id: MediaId) -> Option<&MediaItem> {
        self.media.iter().find(|m| m.id == id)
    }
    pub fn media_mut(&mut self, id: MediaId) -> Option<&mut MediaItem> {
        self.media.iter_mut().find(|m| m.id == id)
    }
    pub fn sequence(&self, id: SequenceId) -> Option<&Sequence> {
        self.sequences.iter().find(|s| s.id == id)
    }
    pub fn sequence_mut(&mut self, id: SequenceId) -> Option<&mut Sequence> {
        self.sequences.iter_mut().find(|s| s.id == id)
    }
    pub fn seq(&self, id: SequenceId) -> EditResult<&Sequence> {
        self.sequence(id).ok_or_else(|| EditError::NotFound(format!("sequence {id}")))
    }
    pub fn seq_mut(&mut self, id: SequenceId) -> EditResult<&mut Sequence> {
        self.sequence_mut(id).ok_or_else(|| EditError::NotFound(format!("sequence {id}")))
    }
    pub fn active(&self) -> Option<&Sequence> {
        self.active_sequence.and_then(|id| self.sequence(id))
    }
    pub fn multicam(&self, id: MulticamId) -> Option<&Multicam> {
        self.multicams.iter().find(|m| m.id == id)
    }
    pub fn subclip(&self, id: SubclipId) -> Option<&Subclip> {
        self.subclips.iter().find(|s| s.id == id)
    }

    /// New sequence with V1, V2, A1, A2.
    pub fn add_sequence(&mut self, name: impl Into<String>, settings: SequenceSettings) -> SequenceId {
        let id = self.alloc();
        let v1 = Track::new(self.alloc(), TrackKind::Video, "V1");
        let v2 = Track::new(self.alloc(), TrackKind::Video, "V2");
        let a1 = Track::new(self.alloc(), TrackKind::Audio, "A1");
        let a2 = Track::new(self.alloc(), TrackKind::Audio, "A2");
        self.sequences.push(Sequence {
            id,
            name: name.into(),
            settings,
            video_tracks: vec![v1, v2],
            audio_tracks: vec![a1, a2],
            markers: Vec::new(),
            captions: Vec::new(),
            mark_in: None,
            mark_out: None,
            master_effects: Vec::new(),
            master_volume_db: 0.0,
            auditions: Vec::new(),
            track_folders: Vec::new(),
            item_roles: Vec::new(),
            shape_from_first_clip: false,
        });
        id
    }

    /// Length of a source (media or nested sequence) for clamping trims. `Time::MAX` for stills.
    pub fn source_duration(&self, kind: &ItemKind) -> Time {
        match kind {
            ItemKind::Media { media, .. } => self.media(*media).map(|m| m.info.duration).unwrap_or(Time::MAX),
            ItemKind::Nested { sequence, .. } => self.sequence(*sequence).map(|s| s.duration()).unwrap_or(Time::MAX),
            ItemKind::Multicam { multicam, .. } => self.multicam(*multicam).map(|m| m.duration).unwrap_or(Time::MAX),
            _ => Time::MAX,
        }
    }

    /// The project file's JSON, with any fields kept from a newer build (`unknown`) put back.
    pub fn to_json(&self) -> String {
        if self.unknown.is_empty() {
            return serde_json::to_string_pretty(self).expect("project serializes");
        }
        let mut v = serde_json::to_value(self).expect("project serializes");
        self.unknown.merge_into(&mut v);
        serde_json::to_string_pretty(&v).expect("project serializes")
    }
    /// Strict load: any problem is an error. Opening files the user picked goes through
    /// `open` / `load_robust` instead, which keep what they can and report the rest.
    pub fn from_json(s: &str) -> Result<Project, serde_json::Error> {
        serde_json::from_str(s)
    }
    /// Atomic save: write a temp file next to it, flush it to disk, keep the file it replaces
    /// as `<name>.bak`, then rename over, retrying while antivirus or the indexer briefly
    /// holds the old file. See `atomic` and `save_with`.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        self.save_with(path, &crate::atomic::SaveOptions { backup_check: Some(looks_like_project), ..Default::default() }).map(|_| ())
    }

    /// `save` with the options spelled out. Refuses to write a project whose format is newer
    /// than this build's (it was opened read-only from a newer Razor; saving would drop what
    /// this build doesn't understand).
    pub fn save_with(&self, path: &Path, opts: &crate::atomic::SaveOptions) -> std::io::Result<crate::atomic::SaveOutcome> {
        if self.version > PROJECT_VERSION {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "this project is format {} from a newer Razor; this build writes format {PROJECT_VERSION}, so it won't save over it",
                    self.version
                ),
            ));
        }
        crate::atomic::write_atomic(path, self.to_json().as_bytes(), opts)
    }
    /// Strict load of a file. See `open` for the robust one (backup fallback, repair, report).
    pub fn load(path: &Path) -> std::io::Result<Project> {
        let s = std::fs::read_to_string(path)?;
        Project::from_json(&s).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// Ids of every item linked to any of `ids` (including the ids themselves).
    pub fn expand_linked(&self, seq: SequenceId, ids: &[ItemId]) -> Vec<ItemId> {
        let Some(s) = self.sequence(seq) else { return ids.to_vec() };
        let links: Vec<LinkId> = ids.iter().filter_map(|id| s.item(*id).and_then(|i| i.link)).collect();
        let mut out: Vec<ItemId> = ids.to_vec();
        for it in s.items() {
            if it.link.map(|l| links.contains(&l)).unwrap_or(false) && !out.contains(&it.id) {
                out.push(it.id);
            }
        }
        out
    }

    /// Default intrinsic effects for a new item of this kind.
    pub fn intrinsic_effects(&self, video: bool, audio: bool) -> Vec<EffectInstance> {
        let mut v = Vec::new();
        if video {
            for k in ["razor.transform", "razor.opacity"] {
                if let Some(e) = self.new_effect(k) {
                    v.push(e);
                }
            }
        }
        if audio {
            for k in ["razor.volume", "razor.pan"] {
                if let Some(e) = self.new_effect(k) {
                    v.push(e);
                }
            }
        }
        v
    }

    /// An effect instance with the registry's default values.
    pub fn new_effect(&self, kind: &str) -> Option<EffectInstance> {
        let d = crate::registry::get(kind)?;
        let id = self.alloc();
        Some(d.instantiate(id))
    }

    /// Duration a still image gets when dropped on the timeline.
    pub fn default_still_duration(&self) -> Time {
        let d = self.settings.still_duration;
        if d > Time::ZERO { d } else { default_still() }
    }
}

/// Cheap check that bytes are a saved project (JSON object with a version), used so a corrupt
/// file never replaces a good `.bak`.
pub fn looks_like_project(b: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(b).ok().and_then(|v| v.get("version").and_then(|x| x.as_u64())).is_some()
}
