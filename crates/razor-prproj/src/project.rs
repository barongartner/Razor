//! Project level: the bin tree, media files and the order sequences are built in.
//!
//! Object chain for a file in the bin: `ClipProjectItem` -> `MasterClip` -> `Clips/Clip` ->
//! `VideoClip`/`AudioClip` -> `Clip/Source` -> `VideoMediaSource`/`AudioMediaSource` ->
//! `MediaSource/Media` -> `Media` (paths) -> `VideoStream`/`AudioStream` (size, rate, length).
//! A sequence in the bin is a master clip whose source is a `VideoSequenceSource` pointing at
//! the `Sequence`. Generated media (mattes, bars, graphics, caption clips) is a `Media` with the
//! generator importer id and a four-letter code where the path would be.

use crate::graph::Graph;
use crate::labels::{self, ItemType};
use crate::report::ImportReport;
use crate::ticks::{rate_from_ticks, sample_rate_from_ticks, ticks_to_time};
use crate::xml::El;
use razor_core::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Importer id of Premiere's built-in generators.
pub const SYNTHETIC_IMPORTER: &str = "42008e7a-de6f-4270-96de-7e287abb9b4b";

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Synthetic {
    BlackVideo,
    ColorMatte,
    BarsAndTone,
    TransparentVideo,
    CountingLeader,
    Graphic,
    Caption,
    Other(u32),
}

impl Synthetic {
    fn from_code(code: u32) -> Synthetic {
        match code {
            1112293707 => Synthetic::BlackVideo,
            1129270354 => Synthetic::ColorMatte,
            1111577171 => Synthetic::BarsAndTone,
            1414680150 => Synthetic::TransparentVideo,
            1279607108 => Synthetic::CountingLeader,
            1196574294 => Synthetic::Graphic,
            1396920390 => Synthetic::Caption,
            c => Synthetic::Other(c),
        }
    }
    pub fn fourcc(code: u32) -> String {
        code.to_be_bytes().iter().map(|&b| if b.is_ascii_graphic() { b as char } else { '?' }).collect()
    }
}

/// What a clip's source resolves to.
#[derive(Clone, Debug)]
pub enum Source<'a> {
    Media(MediaId),
    Sequence(El<'a>),
    Synthetic(Synthetic, El<'a>),
    /// A file with no picture or sound (a caption file).
    Data(El<'a>),
    Missing,
}

pub struct Ctx<'a> {
    pub g: Graph<'a>,
    pub p: Project,
    pub r: ImportReport,
    /// Folder of the .prproj being opened (relative media paths resolve against it).
    pub dir: Option<PathBuf>,
    /// Folder the project was last saved in (`project.settings.lastknowngoodprojectpath`), for
    /// relative media paths when the .prproj was copied somewhere else.
    pub saved_dir: Option<PathBuf>,
    pub media_by_key: HashMap<&'a str, MediaId>,
    pub stills: HashSet<MediaId>,
    pub seq_by_key: HashMap<&'a str, SequenceId>,
    /// Sequence objects in the order they're built (bin order first).
    pub seq_order: Vec<El<'a>>,
    /// Master clips whose markers were read.
    pub masters_done: HashSet<&'a str>,
    /// Media whose bin entry (name, bin, label) was set.
    pub named: HashSet<MediaId>,
    pub check_files: bool,
}

/// Clip in and out points count from a file's first frame, whatever its start timecode (an
/// Adobe tutorial WAV starting at 01:00:03:18 has clips from InPoint 0). Stills are the
/// exception: Premiere parks them at the one hour mark, so still clips start at 0 in Razor.
pub const MEDIA_ZERO: i64 = 0;

pub fn prop<'a>(e: El<'a>, name: &str) -> Option<&'a str> {
    e.child("Node")?.child("Properties")?.child(name).map(|p| p.text())
}

pub fn ticks_of(e: Option<El>) -> Option<i64> {
    e.and_then(|x| x.text().parse::<i64>().ok())
}

fn clean_path(p: &str) -> String {
    let p = p.trim();
    p.strip_prefix(r"\\?\UNC\").map(|s| format!(r"\\{s}")).or_else(|| p.strip_prefix(r"\\?\").map(str::to_string)).unwrap_or_else(|| p.to_string())
}

impl<'a> Ctx<'a> {
    pub fn new(g: Graph<'a>, dir: Option<PathBuf>, source: String, check_files: bool) -> Ctx<'a> {
        let mut p = Project::new("Imported");
        // Start empty: Premiere's own sequences replace the default one.
        p.sequences.clear();
        p.active_sequence = None;
        let r = ImportReport { source, ..Default::default() };
        let mut c = Ctx {
            g,
            p,
            r,
            dir,
            saved_dir: None,
            media_by_key: HashMap::new(),
            stills: HashSet::new(),
            seq_by_key: HashMap::new(),
            seq_order: Vec::new(),
            masters_done: HashSet::new(),
            named: HashSet::new(),
            check_files,
        };
        c.saved_dir = c
            .project_el()
            .and_then(|p| prop(p, "project.settings.lastknowngoodprojectpath"))
            .map(clean_path)
            .and_then(|p| Path::new(&p).parent().map(|d| d.to_path_buf()));
        c
    }

    /// The Project object (`<Project ObjectRef>` at the top points at it).
    pub fn project_el(&self) -> Option<El<'a>> {
        self.g.root.children_named("Project").find_map(|e| if e.attr("ObjectRef").is_some() { self.g.deref(e) } else { None })
            .or_else(|| self.g.all("Project").find(|e| e.attr("ObjectID").is_some()))
    }

    // ---------------------------------------------------------------- bins

    /// Walk the bin tree: bins become Razor bins, files become media, sequences are queued.
    pub fn read_bins(&mut self) {
        let root = self.project_el().and_then(|p| self.g.follow(p, "RootProjectItem")).or_else(|| self.g.all("RootProjectItem").next());
        let Some(root) = root else {
            self.r.warn("project", "", "No root bin found; only sequences were imported.");
            return;
        };
        self.walk_bin(root, None, "");
    }

    fn walk_bin(&mut self, bin: El<'a>, parent: Option<BinId>, path: &str) {
        let Some(items) = bin.path("ProjectItemContainer/Items") else { return };
        let kids: Vec<El<'a>> = items.children_named("Item").filter_map(|i| self.g.deref(i)).collect();
        for it in kids {
            let name = it.path_text("ProjectItem/Name").unwrap_or("").to_string();
            let here = if path.is_empty() { name.clone() } else { format!("{path}/{name}") };
            match it.name() {
                "BinProjectItem" => {
                    let id: BinId = self.p.alloc();
                    self.p.bins.push(Bin { id, name: name.clone(), parent });
                    self.r.counts.bins += 1;
                    self.walk_bin(it, Some(id), &here);
                }
                "ClipProjectItem" => self.read_clip_item(it, parent, &here),
                other => {
                    let what = match other {
                        "SearchBinProjectItem" => "search bin",
                        _ => "bin item",
                    };
                    self.r.warn("bin", here, format!("{what} '{name}' ({other}) isn't supported"));
                }
            }
        }
    }

    fn read_clip_item(&mut self, it: El<'a>, bin: Option<BinId>, here: &str) {
        let Some(master) = self.g.follow(it, "MasterClip") else {
            self.r.warn("bin", here, "bin item has no master clip");
            return;
        };
        let name = it.path_text("ProjectItem/Name").or_else(|| master.child_text("Name")).unwrap_or("").to_string();
        // Is it a sequence, generated media or a file?
        let clips = self.master_clips(master);
        let label_name = it
            .child("ProjectItem")
            .and_then(|pi| prop(pi, "Column.PropertyText.Label"))
            .or_else(|| clips.iter().find_map(|c| c.child("Clip").and_then(|core| prop(core, "asl.clip.label.name"))));
        if is_true(master.child_text("IsAdjustmentLayer")) {
            return; // Lives on the timeline as an adjustment layer item.
        }
        let mut seq_done = false;
        let mut media_seen = Vec::new();
        for clip in &clips {
            match self.source_of(*clip) {
                Source::Sequence(s) => {
                    if !seq_done {
                        self.queue_sequence(s);
                        seq_done = true;
                        if is_true(prop(master, "Source.Monitor.Multicam.Enabled")) {
                            self.r.warn("multicam", here, format!("multicam clip '{name}' comes across as its source sequence (one angle per track), not as a Razor multicam clip"));
                        }
                    }
                }
                Source::Media(m) => {
                    if !media_seen.contains(&m) {
                        media_seen.push(m);
                    }
                }
                Source::Data(m) => {
                    let file = m.child_text("Title").unwrap_or(&name).to_string();
                    self.r.warn("bin", here, format!("'{file}' (captions or data) isn't imported as media; captions already on a timeline come across"));
                }
                Source::Synthetic(s, _) => {
                    if !matches!(s, Synthetic::Graphic | Synthetic::Caption) {
                        self.r.info("bin", here, format!("'{name}' is generated media; Razor makes it where it's used on a timeline, so it isn't kept in the bin"));
                    }
                }
                Source::Missing => {}
            }
        }
        for m in media_seen {
            let subclip = clips.iter().find_map(|c| self.subclip_bounds(*c));
            if let Some((lo, hi)) = subclip {
                self.add_subclip(m, &name, bin, lo, hi, here);
            } else if self.named.insert(m) {
                let kind = self.item_type(m);
                if let Some(mi) = self.p.media_mut(m) {
                    mi.name = name.clone();
                    mi.bin = bin;
                    mi.label = labels::label_for(label_name, kind);
                }
            } else {
                self.r.info("bin", here, format!("'{name}' is a second bin entry for a file already in the bin; Razor keeps one"));
            }
            if let Some(k) = Graph::key(master) {
                if self.masters_done.insert(k) {
                    self.read_master_markers(master, m);
                }
            }
        }
    }

    fn item_type(&self, m: MediaId) -> ItemType {
        match self.p.media(m).map(|x| x.info.kind) {
            Some(MediaKind::Image) => ItemType::Still,
            Some(MediaKind::Audio) => ItemType::Audio,
            Some(MediaKind::Video) => ItemType::Video,
            None => ItemType::Other,
        }
    }

    /// `VideoClip`/`AudioClip` objects of a master clip.
    pub fn master_clips(&self, master: El<'a>) -> Vec<El<'a>> {
        master.child("Clips").map(|c| c.children_named("Clip").filter_map(|x| self.g.deref(x)).collect()).unwrap_or_default()
    }

    /// Subclip range (`StartBoundary`/`EndBoundary` on the media source), in media ticks.
    fn subclip_bounds(&self, clip: El<'a>) -> Option<(i64, i64)> {
        let core = clip.child("Clip")?;
        let src = self.g.follow(core, "Source")?;
        let content = src.path("MediaSource/Content")?;
        let lo = ticks_of(content.child("StartBoundary"))?;
        let hi = ticks_of(content.child("EndBoundary"))?;
        (hi > lo).then_some((lo, hi))
    }

    fn add_subclip(&mut self, m: MediaId, name: &str, bin: Option<BinId>, lo: i64, hi: i64, here: &str) {
        let Some(mi) = self.p.media(m) else { return };
        let len = mi.info.duration;
        let start = ticks_to_time(lo - MEDIA_ZERO).max(Time::ZERO);
        let end = ticks_to_time(hi - MEDIA_ZERO).min(len);
        if end <= start {
            self.r.warn("subclip", here, format!("subclip '{name}' is outside its file"));
            return;
        }
        let id: SubclipId = self.p.alloc();
        self.p.subclips.push(Subclip { id, name: name.to_string(), media: m, range: TimeRange::new(start, end), bin, label: Label::None, rating: Rating::None, notes: String::new() });
        self.r.counts.subclips += 1;
    }

    fn read_master_markers(&mut self, master: El<'a>, m: MediaId) {
        let still = self.stills.contains(&m);
        let mut seen = HashSet::new();
        let clips = self.master_clips(master);
        for clip in clips {
            let Some(core) = clip.child("Clip") else { continue };
            let (key, list) = crate::markers::of_owner(&self.g, core);
            if let Some(k) = key {
                if !seen.insert(k) {
                    continue;
                }
            }
            for pm in list {
                if still {
                    continue; // markers on a still have no meaningful source time
                }
                let time = ticks_to_time(pm.start - MEDIA_ZERO).max(Time::ZERO);
                let id: MarkerId = self.p.alloc();
                let mk = Marker { id, time, duration: ticks_to_time(pm.duration), name: pm.name.clone(), note: pm.note(), color: pm.color, kind: pm.razor_kind() };
                if let Some(mi) = self.p.media_mut(m) {
                    if !mi.markers.iter().any(|x| x.time == mk.time && x.name == mk.name) {
                        mi.markers.push(mk);
                        self.r.counts.markers += 1;
                    }
                    mi.markers.sort_by_key(|x| x.time);
                }
            }
        }
    }

    pub fn queue_sequence(&mut self, s: El<'a>) {
        let Some(k) = Graph::key(s) else { return };
        if self.seq_by_key.contains_key(k) {
            return;
        }
        let id: SequenceId = self.p.alloc();
        self.seq_by_key.insert(k, id);
        self.seq_order.push(s);
    }

    // ---------------------------------------------------------------- sources and media

    /// What a `VideoClip`/`AudioClip` plays. Creates the media item the first time a file is seen.
    pub fn source_of(&mut self, clip: El<'a>) -> Source<'a> {
        let core = clip.child("Clip").or_else(|| clip.path("DataClip/Clip"));
        let Some(src) = core.and_then(|c| self.g.follow(c, "Source")) else { return Source::Missing };
        match src.name() {
            "VideoSequenceSource" | "AudioSequenceSource" => match self.g.follow(src, "SequenceSource/Sequence") {
                Some(s) => Source::Sequence(s),
                None => Source::Missing,
            },
            _ => match self.g.follow(src, "MediaSource/Media") {
                Some(media) => self.media_from(media, clip),
                None => Source::Missing,
            },
        }
    }

    fn media_from(&mut self, media: El<'a>, clip: El<'a>) -> Source<'a> {
        if media.child_text("ImplementationID") == Some(SYNTHETIC_IMPORTER) {
            let code = media.child_text("FilePath").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            return Source::Synthetic(Synthetic::from_code(code), media);
        }
        let Some(key) = Graph::key(media) else { return Source::Missing };
        if let Some(&m) = self.media_by_key.get(key) {
            return Source::Media(m);
        }
        if media.child("VideoStream").is_none() && media.child("AudioStream").is_none() {
            // Caption files (.srt, .scc) and other data-only media.
            return Source::Data(media);
        }
        let m = self.add_media(media, clip);
        self.media_by_key.insert(key, m);
        Source::Media(m)
    }

    fn add_media(&mut self, media: El<'a>, clip: El<'a>) -> MediaId {
        let raw = media.child_text("ActualMediaFilePath").filter(|s| !s.is_empty()).or_else(|| media.child_text("FilePath")).unwrap_or("");
        let mut path = clean_path(raw);
        let title = media.child_text("Title").unwrap_or("").to_string();
        let mut offline = false;
        if self.check_files && !Path::new(&path).exists() {
            let rel = media.child_text("RelativePath").map(clean_path);
            let dirs: Vec<&PathBuf> = [self.dir.as_ref(), self.saved_dir.as_ref()].into_iter().flatten().collect();
            let mut found = rel.as_ref().and_then(|r| dirs.iter().map(|d| d.join(r)).find(|p| p.exists()));
            if found.is_none() {
                // The project and its media moved together: try the file's last few folders
                // under the project's folder (`Footage\clip.mp4`, then `clip.mp4`).
                let parts: Vec<&str> = path.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
                'outer: for k in (1..=parts.len().min(3)).rev() {
                    let tail = parts[parts.len() - k..].join("\\");
                    for d in &dirs {
                        let p = d.join(&tail);
                        if p.exists() {
                            found = Some(p);
                            break 'outer;
                        }
                    }
                }
            }
            match found {
                Some(p) => {
                    let p = normalize(&p);
                    self.r.info("media_relinked", &title, format!("found '{}' next to the project instead of at {}", p, path));
                    path = p;
                }
                None => {
                    offline = true;
                    self.r.warn("media_offline", &title, format!("file is missing: {path} (marked offline, relink it)"));
                }
            }
        }
        let vs = self.g.follow(media, "VideoStream");
        let aus: Vec<El<'a>> = media.children_named("AudioStream").filter_map(|a| self.g.deref(a)).collect();
        if let Some(v) = vs {
            if is_true(v.child_text("IsFrameRateOverridden")) {
                self.r.warn("interpret", &title, "Premiere played this file at an overridden frame rate (Interpret Footage); Razor plays it at its own rate");
            }
            if is_true(v.child_text("IsPAROverridden")) {
                self.r.warn("interpret", &title, "Premiere's pixel aspect override for this file isn't imported");
            }
        }
        let still = vs.map(|v| is_true(v.child_text("IsStill"))).unwrap_or(false) || is_true(media.child_text("Infinite")) && vs.is_some();
        let mut dur_ticks: i64 = 0;
        let video = vs.map(|v| {
            let (w, h) = frame_rect(v.child_text("FrameRect")).unwrap_or((0, 0));
            dur_ticks = dur_ticks.max(ticks_of(v.child("Duration")).unwrap_or(0));
            VideoInfo {
                width: w,
                height: h,
                rate: v.child_text("FrameRate").and_then(|s| s.parse().ok()).and_then(rate_from_ticks).unwrap_or_default(),
                codec: codec_name(v.child_text("CodecType")),
                stream_index: 0,
                ..Default::default()
            }
        });
        let first_audio = if video.is_some() { 1 } else { 0 };
        let audio: Vec<AudioInfo> = aus
            .iter()
            .enumerate()
            .map(|(i, a)| {
                dur_ticks = dur_ticks.max(ticks_of(a.child("Duration")).unwrap_or(0));
                AudioInfo {
                    stream_index: first_audio + i as u32,
                    sample_rate: a.child_text("FrameRate").and_then(|s| s.parse().ok()).and_then(sample_rate_from_ticks).unwrap_or(48_000),
                    channels: channel_count(a.child_text("AudioChannelLayout")),
                    codec: String::new(),
                }
            })
            .collect();
        if dur_ticks <= 0 {
            // OriginalDuration on the clip's media source.
            dur_ticks = clip
                .child("Clip")
                .and_then(|c| self.g.follow(c, "Source"))
                .and_then(|s| ticks_of(s.child("OriginalDuration")))
                .unwrap_or(0);
        }
        let kind = if still { MediaKind::Image } else if video.is_some() { MediaKind::Video } else { MediaKind::Audio };
        let duration = if still {
            Time::MAX
        } else if dur_ticks > 0 {
            ticks_to_time(dur_ticks)
        } else {
            self.r.warn("media", &title, "Premiere didn't store this file's length; set to 1 hour until it's probed");
            Time::from_secs(3600.0)
        };
        let container = Path::new(&path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let file_size = if offline || !self.check_files { 0 } else { std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) };
        let id: MediaId = self.p.alloc();
        let name = Path::new(&path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| title.clone());
        self.p.media.push(MediaItem {
            id,
            path,
            name,
            bin: None,
            info: MediaInfo { kind, duration, video, audio, container, creation_time: None, timecode: None, file_size },
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline,
            markers: Vec::new(),
            audio_role: None,
        });
        self.r.counts.media += 1;
        if offline {
            self.r.counts.media_offline += 1;
        }
        if still {
            self.stills.insert(id);
        }
        id
    }
}

fn normalize(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    // Collapse `dir\.\Media\x.mp4` the way Windows would show it.
    let mut parts: Vec<&str> = Vec::new();
    for c in s.split(['\\', '/']) {
        match c {
            "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    parts.join("\\")
}

pub fn is_true(s: Option<&str>) -> bool {
    matches!(s.map(str::trim), Some("true") | Some("1"))
}

pub fn frame_rect(s: Option<&str>) -> Option<(u32, u32)> {
    let v: Vec<i64> = s?.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    if v.len() == 4 {
        let (w, h) = (v[2] - v[0], v[3] - v[1]);
        (w > 0 && h > 0).then_some((w as u32, h as u32))
    } else {
        None
    }
}

fn channel_count(layout: Option<&str>) -> u16 {
    layout
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .and_then(|v| v.as_array().map(|a| a.len() as u16))
        .filter(|n| *n > 0)
        .unwrap_or(2)
}

fn codec_name(fourcc: Option<&str>) -> String {
    let Some(code) = fourcc.and_then(|s| s.parse::<u32>().ok()) else { return String::new() };
    match &code.to_be_bytes() {
        b"avc1" => "h264".into(),
        b"hvc1" | b"hev1" => "hevc".into(),
        b"apcn" | b"apch" | b"apcs" | b"apco" | b"ap4h" => "prores".into(),
        _ => String::new(),
    }
}
