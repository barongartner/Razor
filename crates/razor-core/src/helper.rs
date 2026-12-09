//! Work that runs on the render helper (the Linux box at 10.0.0.9) through `razor-cli`.
//!
//! Both ends use these types, so the wire format lives in one place:
//! - `HelperExportJob`: the job file the Windows side writes and `razor-cli export` reads.
//! - `HelperEvent`: one JSON object per line on `razor-cli`'s stdout (progress, warnings,
//!   errors, the final result). The Windows side reads them to drive its progress bar.
//! - `PathRemap` and `Project::remap_paths`: a project saved on Windows names files like
//!   `C:\Users\Baron\Videos\a.mov`; on the helper the same file sits somewhere else. A remap
//!   rewrites every path in the project (media, proxies, analysis files, LUTs, mattes, cache).

use crate::ids::*;
use crate::project::Project;
use crate::sequence::{EffectInstance, ItemKind};
use crate::value::Value;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Render helper preferences the app sets (Edit > Preferences): an address that wins over
/// `helper.conf`, and whether Razor may use the helper at all. Every crate that finds the
/// helper (`helper.conf` readers) asks [`helper_host_override`] first.
#[derive(Clone, Debug, PartialEq)]
pub struct HelperPrefs {
    /// Empty: use `helper.conf` (helper.sh keeps the box's current address there).
    pub host: String,
    pub enabled: bool,
}

impl Default for HelperPrefs {
    fn default() -> Self {
        HelperPrefs { host: String::new(), enabled: true }
    }
}

fn helper_prefs_cell() -> &'static std::sync::RwLock<HelperPrefs> {
    static P: std::sync::OnceLock<std::sync::RwLock<HelperPrefs>> = std::sync::OnceLock::new();
    P.get_or_init(Default::default)
}

pub fn set_helper_prefs(p: HelperPrefs) {
    if let Ok(mut g) = helper_prefs_cell().write() {
        *g = p;
    }
}

pub fn helper_prefs() -> HelperPrefs {
    helper_prefs_cell().read().map(|g| g.clone()).unwrap_or_default()
}

/// The address set in Preferences, when one is.
pub fn helper_host_override() -> Option<String> {
    let h = helper_prefs().host;
    let h = h.trim();
    (!h.is_empty()).then(|| h.to_string())
}

/// False when the helper is turned off in Preferences: nothing is sent to it.
pub fn helper_enabled() -> bool {
    helper_prefs().enabled
}

/// Prefix rules, `[[windows_prefix, helper_prefix], ...]` on the wire.
///
/// Matching ignores case and treats `\` and `/` the same (Windows paths), and only matches
/// whole path components: `C:\Videos` maps `C:\Videos\a.mov` but not `C:\Videos2\a.mov`.
/// The longest matching prefix wins. Mapped paths always use `/`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PathRemap(pub Vec<(String, String)>);

/// `C:\x`, `C:/x`, `\\server\share`, `//server/share`.
pub fn looks_like_windows_path(p: &str) -> bool {
    let b = p.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || p.starts_with("\\\\")
        || (p.starts_with("//") && !p.starts_with("///"))
}

fn normalize(p: &str) -> String {
    let mut s = p.replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') && !s.ends_with(":/") {
        s.pop();
    }
    s
}

impl PathRemap {
    pub fn new() -> PathRemap {
        PathRemap(Vec::new())
    }
    pub fn push(&mut self, from: impl Into<String>, to: impl Into<String>) {
        self.0.push((from.into(), to.into()));
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Parse `FROM=TO` (command line form). The split is at the last `=` so Windows paths
    /// with drive colons work: `C:\Users\Baron\Videos=/home/baron/media`.
    pub fn parse_rule(s: &str) -> Option<(String, String)> {
        let i = s.rfind('=')?;
        let (a, b) = (s[..i].trim(), s[i + 1..].trim());
        (!a.is_empty() && !b.is_empty()).then(|| (a.to_string(), b.to_string()))
    }

    /// The mapped path, or None when no rule matches.
    pub fn map(&self, path: &str) -> Option<String> {
        let p = normalize(path);
        let pl = p.to_lowercase();
        let mut best: Option<(usize, &str)> = None;
        for (from, to) in &self.0 {
            let f = normalize(from).to_lowercase();
            if f.is_empty() || !pl.starts_with(&f) {
                continue;
            }
            let rest = &pl[f.len()..];
            if !(rest.is_empty() || rest.starts_with('/') || f.ends_with('/')) {
                continue;
            }
            if best.map(|(n, _)| f.len() > n).unwrap_or(true) {
                best = Some((f.len(), to.as_str()));
            }
        }
        let (n, to) = best?;
        // `p` and `pl` have the same byte length only for ASCII case changes; find the cut in
        // `p` by counting chars so non-ASCII names survive.
        let cut = pl[..n].chars().count();
        let rest: String = p.chars().skip(cut).collect();
        let to = normalize(to);
        let rest = rest.trim_start_matches('/');
        Some(if rest.is_empty() {
            to
        } else if to.ends_with('/') {
            format!("{to}{rest}")
        } else {
            format!("{to}/{rest}")
        })
    }

    /// The mapped path, or `path` unchanged when no rule matches.
    pub fn apply(&self, path: &str) -> String {
        self.map(path).unwrap_or_else(|| path.to_string())
    }
}

/// What `Project::remap_paths` did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RemapReport {
    /// Paths rewritten.
    pub mapped: usize,
    /// Windows-looking paths no rule matched (sorted, no repeats). Usually harmless (an
    /// unused cache dir); missing media is checked separately.
    pub unmapped: Vec<String>,
}

struct Mapper<'a> {
    remap: &'a PathRemap,
    report: RemapReport,
    unmapped: BTreeSet<String>,
}

impl Mapper<'_> {
    fn path(&mut self, p: &mut String) {
        if p.is_empty() {
            return;
        }
        match self.remap.map(p) {
            Some(m) => {
                *p = m;
                self.report.mapped += 1;
            }
            None => {
                if looks_like_windows_path(p) {
                    self.unmapped.insert(p.clone());
                }
            }
        }
    }
    fn value(&mut self, v: &mut Value) {
        if let Value::Path(p) = v {
            self.path(p);
        }
    }
    fn effect(&mut self, e: &mut EffectInstance) {
        for p in e.params.values_mut() {
            self.value(&mut p.value);
            for k in &mut p.keys {
                self.value(&mut k.v);
            }
        }
        if let Some(m) = &mut e.mask {
            for s in &mut m.shapes {
                if let Some(path) = &mut s.matte {
                    self.path(path);
                }
            }
        }
    }
}

impl Project {
    /// Rewrite every file path in the project through `remap`: media, proxies, analysis
    /// results, the cache dir, and path parameters (LUTs, mattes) on items, tracks, generators
    /// and transitions. Not an edit (no History): call it on a freshly loaded copy.
    pub fn remap_paths(&mut self, remap: &PathRemap) -> RemapReport {
        let mut m = Mapper { remap, report: RemapReport::default(), unmapped: BTreeSet::new() };
        m.path(&mut self.settings.cache_dir);
        for media in &mut self.media {
            m.path(&mut media.path);
            if let Some(px) = &mut media.proxy {
                m.path(&mut px.path);
            }
            for a in media.analysis.values_mut() {
                m.path(&mut a.path);
            }
        }
        for s in &mut self.sequences {
            for e in &mut s.master_effects {
                m.effect(e);
            }
            for t in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()) {
                for e in &mut t.effects {
                    m.effect(e);
                }
                for x in &mut t.transitions {
                    for p in x.params.values_mut() {
                        m.value(&mut p.value);
                        for k in &mut p.keys {
                            m.value(&mut k.v);
                        }
                    }
                }
                for it in &mut t.items {
                    for e in &mut it.effects {
                        m.effect(e);
                    }
                    if let ItemKind::Generator(e) = &mut it.kind {
                        m.effect(e);
                    }
                }
            }
        }
        m.report.unmapped = m.unmapped.into_iter().collect();
        m.report
    }

    /// Media a sequence draws or plays, following nested sequences and every angle of the
    /// multicam clips it uses. Sorted, no repeats. Disabled items count (they can be enabled
    /// again); hidden or muted tracks count too.
    pub fn media_used(&self, seq: SequenceId) -> Vec<MediaId> {
        let mut out = BTreeSet::new();
        let mut seen = BTreeSet::new();
        self.collect_media(seq, &mut out, &mut seen);
        out.into_iter().collect()
    }

    fn collect_media(&self, seq: SequenceId, out: &mut BTreeSet<MediaId>, seen: &mut BTreeSet<SequenceId>) {
        if !seen.insert(seq) {
            return;
        }
        let Some(s) = self.sequence(seq) else { return };
        for it in s.items() {
            match &it.kind {
                ItemKind::Media { media, .. } => {
                    out.insert(*media);
                }
                ItemKind::Nested { sequence, .. } => self.collect_media(*sequence, out, seen),
                ItemKind::Multicam { multicam, .. } => {
                    if let Some(mc) = self.multicam(*multicam) {
                        out.extend(mc.angles.iter().map(|a| a.media));
                    }
                }
                _ => {}
            }
        }
    }
}

/// The job file for `razor-cli export <job.json>`:
///
/// ```json
/// {"project": "/home/baron/razor/jobs/x/Reel.razorproj",
///  "remap": [["C:\\Users\\Baron\\Videos", "/home/baron/razor/media/x"]],
///  "preset": {"...": "razor-export's preset, passed through untouched"},
///  "range": [0.0, 30.0],
///  "output": "/home/baron/razor/jobs/x/Reel.mp4"}
/// ```
///
/// `project` and `output` may be Windows paths too; the remap applies to them as well.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HelperExportJob {
    pub project: String,
    #[serde(default)]
    pub remap: PathRemap,
    /// razor-export's preset as JSON. razor-cli doesn't look inside it.
    #[serde(default)]
    pub preset: serde_json::Value,
    /// `[start_s, end_s]` in sequence seconds. None: the sequence's in/out marks, or all of it.
    #[serde(default)]
    pub range: Option<[f64; 2]>,
    pub output: String,
    /// Sequence id (`"s3"` or `"3"`). None: the project's active sequence.
    #[serde(default)]
    pub sequence: Option<String>,
}

/// One line of `razor-cli` stdout. Tagged by `"event"`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum HelperEvent {
    /// First line of every command.
    Start {
        command: String,
        version: String,
        #[serde(default)]
        detail: serde_json::Value,
    },
    /// The GPU the command opened.
    Gpu { name: String, backend: String, device_type: String, driver: String, driver_info: String },
    /// `razor-cli info` output (adapters, FFmpeg, host).
    Info { data: serde_json::Value },
    /// At most about 4 per second, plus one when `done == total`.
    Progress { stage: String, done: u64, total: u64, fps: f64, eta_s: f64 },
    Warn { message: String },
    /// Last line on success.
    Done {
        elapsed_s: f64,
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        detail: serde_json::Value,
    },
    /// Last line on failure. `kind` is one of: usage, io, project, gpu, unsupported,
    /// missing_media, not_linked, internal.
    Error { kind: String, message: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequence::*;
    use crate::time::Time;
    use crate::{MediaInfo, MediaItem, MediaKind};

    fn remap() -> PathRemap {
        let mut r = PathRemap::new();
        r.push(r"C:\Users\Baron\Videos", "/home/baron/razor/media/v");
        r.push(r"C:\Users\Baron\Videos\NEW", "/home/baron/razor/media/new/");
        r.push("F:/Space/Razor/Cache", "/home/baron/razor/cache");
        r
    }

    #[test]
    fn longest_prefix_and_case() {
        let r = remap();
        assert_eq!(r.map(r"C:\Users\Baron\Videos\a b.mov").as_deref(), Some("/home/baron/razor/media/v/a b.mov"));
        assert_eq!(r.map(r"c:\users\baron\videos\NEW\Clip 1.mp4").as_deref(), Some("/home/baron/razor/media/new/Clip 1.mp4"));
        assert_eq!(r.map(r"F:\Space\Razor\Cache\").as_deref(), Some("/home/baron/razor/cache"));
        assert_eq!(r.map(r"F:\Space\Razor\Cache\px\1.mp4").as_deref(), Some("/home/baron/razor/cache/px/1.mp4"));
    }

    #[test]
    fn whole_components_only() {
        let r = remap();
        assert_eq!(r.map(r"C:\Users\Baron\Videos2\a.mov"), None);
        assert_eq!(r.map("/home/baron/x.mov"), None);
        assert_eq!(r.apply("/home/baron/x.mov"), "/home/baron/x.mov");
    }

    #[test]
    fn non_ascii_names_survive() {
        let r = remap();
        assert_eq!(r.map(r"C:\Users\Baron\Videos\Équipe ü.mov").as_deref(), Some("/home/baron/razor/media/v/Équipe ü.mov"));
    }

    #[test]
    fn rule_parsing() {
        assert_eq!(
            PathRemap::parse_rule(r"C:\Users\Baron\Videos=/home/baron/m"),
            Some((r"C:\Users\Baron\Videos".into(), "/home/baron/m".into()))
        );
        assert_eq!(PathRemap::parse_rule("nope"), None);
        assert_eq!(PathRemap::parse_rule("=x"), None);
    }

    #[test]
    fn windows_detection() {
        assert!(looks_like_windows_path(r"C:\a"));
        assert!(looks_like_windows_path("f:/a"));
        assert!(looks_like_windows_path(r"\\nas\share\a"));
        assert!(!looks_like_windows_path("/home/a"));
        assert!(!looks_like_windows_path("C:"));
        assert!(!looks_like_windows_path("relative/a"));
    }

    fn media(p: &mut Project, path: &str) -> MediaId {
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: path.into(),
            name: "m".into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Video,
                duration: Time::from_secs(10.0),
                video: None,
                audio: Vec::new(),
                container: "mov".into(),
                creation_time: None,
                timecode: None,
                file_size: 0,
            },
            proxy: Some(crate::Proxy { path: r"F:\Space\Razor\Proxies\p.mp4".into(), width: 1, height: 1, status: crate::JobStatus::Done }),
            label: Default::default(),
            rating: Default::default(),
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: Vec::new(),
            audio_role: None,
        });
        id
    }

    fn clip(p: &Project, m: MediaId, at: f64) -> Item {
        Item {
            id: p.alloc(),
            name: "c".into(),
            start: Time::from_secs(at),
            duration: Time::from_secs(1.0),
            kind: ItemKind::Media { media: m, source_in: Time::ZERO, speed: Speed::default(), stream: Stream::Video },
            effects: p.intrinsic_effects(true, false),
            enabled: true,
            link: None,
            group: None,
            label: Default::default(),
            markers: Vec::new(),
        }
    }

    #[test]
    fn project_remap_and_media_used() {
        let mut p = Project::new("t");
        let a = media(&mut p, r"C:\Users\Baron\Videos\a.mov");
        let b = media(&mut p, r"C:\Users\Baron\Videos\NEW\b.mov");
        let _unused = media(&mut p, r"D:\elsewhere\c.mov");
        let s = p.active_sequence.unwrap();
        let v1 = p.seq(s).unwrap().video_tracks[0].id;
        let item = clip(&p, a, 0.0);
        p.place_item(s, v1, item, crate::ops::PlaceMode::Overwrite).unwrap();
        // A nested sequence holding b, used from the main sequence.
        let inner = p.add_sequence("inner", Default::default());
        let iv1 = p.seq(inner).unwrap().video_tracks[0].id;
        let item = clip(&p, b, 0.0);
        p.place_item(inner, iv1, item, crate::ops::PlaceMode::Overwrite).unwrap();
        let nest = Item {
            id: p.alloc(),
            name: "n".into(),
            start: Time::from_secs(5.0),
            duration: Time::from_secs(1.0),
            kind: ItemKind::Nested { sequence: inner, source_in: Time::ZERO, speed: Speed::default() },
            effects: Vec::new(),
            enabled: true,
            link: None,
            group: None,
            label: Default::default(),
            markers: Vec::new(),
        };
        p.place_item(s, v1, nest, crate::ops::PlaceMode::Overwrite).unwrap();
        // A LUT path on the clip.
        let lut: EffectId = p.alloc();
        let mut params = std::collections::BTreeMap::new();
        params.insert("file".to_string(), crate::Param::new(Value::Path(r"C:\Users\Baron\Videos\look.cube".into())));
        let first = p.seq(s).unwrap().video_tracks[0].items[0].id;
        p.seq_mut(s).unwrap().item_mut(first).unwrap().effects.push(EffectInstance {
            id: lut,
            kind: "razor.color.lut".into(),
            enabled: true,
            params,
            mask: None,
        });

        assert_eq!(p.media_used(s), vec![a, b]);

        let rep = p.remap_paths(&remap());
        assert_eq!(p.media(a).unwrap().path, "/home/baron/razor/media/v/a.mov");
        assert_eq!(p.media(b).unwrap().path, "/home/baron/razor/media/new/b.mov");
        assert_eq!(p.settings.cache_dir, "/home/baron/razor/cache");
        let it = p.seq(s).unwrap().item(first).unwrap();
        assert_eq!(it.effects.last().unwrap().params["file"].value, Value::Path("/home/baron/razor/media/v/look.cube".into()));
        assert_eq!(rep.mapped, 4);
        assert_eq!(rep.unmapped, vec![r"D:\elsewhere\c.mov".to_string(), r"F:\Space\Razor\Proxies\p.mp4".to_string()]);
    }

    #[test]
    fn job_and_events_round_trip() {
        let j: HelperExportJob = serde_json::from_str(
            r#"{"project":"C:\\p\\a.razorproj","remap":[["C:\\p","/h/p"]],"preset":{"codec":"h264"},"range":[1.5,3],"output":"C:\\p\\out.mp4"}"#,
        )
        .unwrap();
        assert_eq!(j.range, Some([1.5, 3.0]));
        assert_eq!(j.remap.apply(&j.project), "/h/p/a.razorproj");
        assert_eq!(j.sequence, None);
        let j2: HelperExportJob = serde_json::from_str(r#"{"project":"a","preset":null,"range":null,"output":"b"}"#).unwrap();
        assert!(j2.remap.is_empty() && j2.range.is_none());

        let e = HelperEvent::Progress { stage: "render".into(), done: 3, total: 10, fps: 30.0, eta_s: 0.25 };
        let s = serde_json::to_string(&e).unwrap();
        assert_eq!(s, r#"{"event":"progress","stage":"render","done":3,"total":10,"fps":30.0,"eta_s":0.25}"#);
        assert_eq!(serde_json::from_str::<HelperEvent>(&s).unwrap(), e);
        let d: HelperEvent = serde_json::from_str(r#"{"event":"done","elapsed_s":1.0}"#).unwrap();
        assert_eq!(d, HelperEvent::Done { elapsed_s: 1.0, output: None, detail: serde_json::Value::Null });
    }
}
