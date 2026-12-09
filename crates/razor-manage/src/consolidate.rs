//! Consolidate and trim (and, with trimming off, collect files and copy).
//!
//! `plan` works out what to copy and how big the result will be, without writing anything.
//! `execute` copies, cuts or transcodes each file into the new folder, writes a copy of the
//! project with every path and source range rewritten, and checks frames before and after.
//!
//! - **Copy whole:** the file as it is.
//! - **Stream copy:** the used ranges plus handles, cut on keyframes so nothing is re-encoded
//!   (the start moves back to the keyframe before, the end forward past the next keyframe).
//!   The exact keyframe the piece starts on is found by matching decoded frames, so every clip
//!   still shows the same frames.
//! - **Transcode:** an exact, frame-accurate trim to ProRes, DNxHR or high quality H.264 on the
//!   render helper. Only the keyframe-aligned piece goes over the network.
//!
//! A file used in two far apart places becomes two files ("Clip 1.mov", "Clip 2.mov"), each a
//! media item of its own. Multicam angles always stay one file per angle. The original media
//! are only ever read.

use crate::ctl::{Ctl, IoContext, ManageError, Progress, Result, Stage, invalid};
use crate::ff::{self, Probe, Tools};
use crate::fsops::{self, Meter};
use crate::helper::{self, Helper};
use crate::paths::{self, Names};
use crate::ranges::{self, Use, Via};
use razor_core::ops::PathRole;
use razor_core::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Which part of the project to take.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Scope {
    /// Every sequence.
    All,
    /// These sequences and the sequences they nest. Other sequences are left out.
    Sequences { ids: Vec<SequenceId> },
}

/// Intermediate codecs for exact trims (always in a .mov with 24-bit PCM sound).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intermediate {
    ProRes422Hq,
    ProRes422,
    DnxhrHq,
    DnxhrHqx,
    /// x264 at CRF 14: much smaller than ProRes, still visually lossless.
    H264High,
}

impl Intermediate {
    pub fn label(self) -> &'static str {
        match self {
            Intermediate::ProRes422Hq => "ProRes 422 HQ",
            Intermediate::ProRes422 => "ProRes 422",
            Intermediate::DnxhrHq => "DNxHR HQ",
            Intermediate::DnxhrHqx => "DNxHR HQX",
            Intermediate::H264High => "H.264 High",
        }
    }
    /// Rough bits per pixel per frame, for size estimates.
    fn bpp(self) -> f64 {
        match self {
            Intermediate::ProRes422Hq | Intermediate::DnxhrHq | Intermediate::DnxhrHqx => 3.6,
            Intermediate::ProRes422 => 2.4,
            Intermediate::H264High => 0.3,
        }
    }
    fn video_args(self, v: &VideoInfo) -> Vec<String> {
        let a: &[&str] = match self {
            Intermediate::ProRes422Hq if v.has_alpha => &["-c:v", "prores_ks", "-profile:v", "4", "-vendor", "apl0", "-pix_fmt", "yuva444p10le"],
            Intermediate::ProRes422Hq => &["-c:v", "prores_ks", "-profile:v", "3", "-vendor", "apl0", "-pix_fmt", "yuv422p10le"],
            Intermediate::ProRes422 => &["-c:v", "prores_ks", "-profile:v", "2", "-vendor", "apl0", "-pix_fmt", "yuv422p10le"],
            Intermediate::DnxhrHq => &["-c:v", "dnxhd", "-profile:v", "dnxhr_hq", "-pix_fmt", "yuv422p"],
            Intermediate::DnxhrHqx => &["-c:v", "dnxhd", "-profile:v", "dnxhr_hqx", "-pix_fmt", "yuv422p10le"],
            Intermediate::H264High => &["-c:v", "libx264", "-preset", "medium", "-crf", "14", "-pix_fmt", "yuv420p"],
        };
        let mut out: Vec<String> = a.iter().map(|s| s.to_string()).collect();
        if self == Intermediate::H264High {
            out.extend(["-g".to_string(), format!("{}", (v.rate.fps() * 2.0).round().max(1.0))]);
        }
        out
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "codec", rename_all = "snake_case")]
pub enum TrimMode {
    /// No trimming: every file copied whole (Premiere's "Collect Files and Copy").
    CopyWhole,
    /// Stream copy cut on keyframes where the codec allows; other files are copied whole.
    StreamCopy,
    /// Stream copy where the codec allows, an exact transcode on the helper otherwise.
    Auto(Intermediate),
    /// Every trimmed file transcoded on the helper, cut on the exact frame.
    Exact(Intermediate),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Options {
    /// The new folder. Created; files already in it are never overwritten.
    pub dest: PathBuf,
    /// Project name (and file name) in the new folder. Default: the project's name.
    #[serde(default)]
    pub name: Option<String>,
    pub scope: Scope,
    pub mode: TrimMode,
    /// Extra source kept before and after every used range.
    pub handles: Time,
    /// Used ranges closer than this share one file.
    pub join_gap: Time,
    /// A trim that saves less than this fraction of a file copies the whole file instead.
    pub min_saving: f64,
    /// Trim sound-only files too (exact, to PCM on the helper). Off: they're copied whole.
    pub trim_audio_files: bool,
    /// Subclips' ranges count as used, so subclips survive the trim.
    pub include_subclips: bool,
    /// Keep (and copy whole) media nothing in the scope uses.
    pub keep_unused_media: bool,
    /// Copy proxies of whole-copied files. Off (and for trimmed files): the copy has none and
    /// makes new ones when it needs them.
    pub include_proxies: bool,
    /// Copy analysis results (transcripts, silences...) of whole-copied files. Trimmed files
    /// are analysed again.
    pub include_analysis: bool,
    /// Copy AI mask mattes (shifted to the trimmed files). Off: masks point at the old cache.
    pub include_mattes: bool,
    /// Frames compared before and after (0 turns the check off).
    pub verify_samples: usize,
    /// Scratch for keyframe pieces on their way to the helper.
    pub work_dir: PathBuf,
}

impl Options {
    /// Collect files and copy: everything, whole, with proxies and analysis.
    pub fn collect(dest: impl Into<PathBuf>) -> Options {
        Options {
            dest: dest.into(),
            name: None,
            scope: Scope::All,
            mode: TrimMode::CopyWhole,
            handles: Time::from_secs(1.0),
            join_gap: Time::from_secs(2.0),
            min_saving: 0.2,
            trim_audio_files: false,
            include_subclips: true,
            keep_unused_media: true,
            include_proxies: true,
            include_analysis: true,
            include_mattes: true,
            verify_samples: 0,
            work_dir: PathBuf::from(r"F:\Space\Razor\Manage\Work"),
        }
    }
    /// Consolidate and trim: used media only, stream copy with 1 s handles, no proxies.
    pub fn consolidate(dest: impl Into<PathBuf>) -> Options {
        Options { mode: TrimMode::StreamCopy, keep_unused_media: false, include_proxies: false, include_analysis: false, verify_samples: 24, ..Options::collect(dest) }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "codec", rename_all = "snake_case")]
pub enum Action {
    CopyWhole,
    StreamCopy,
    Transcode(Intermediate),
    /// The file isn't on disk: the copy keeps pointing at where it was, offline.
    Missing,
}

/// One file to make from a media file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Piece {
    /// Source range the edit needs (with handles).
    pub need: TimeRange,
    /// Source range that will be in the file (keyframe or frame aligned).
    pub cut: TimeRange,
    pub file: PathBuf,
    pub name: String,
    pub est_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaPlan {
    pub media: MediaId,
    pub name: String,
    pub src: String,
    pub action: Action,
    /// Empty for whole copies.
    pub pieces: Vec<Piece>,
    /// Destination of a whole copy.
    pub whole: Option<PathBuf>,
    pub src_bytes: u64,
    pub est_bytes: u64,
    /// Bytes that travel to the helper and back.
    pub helper_bytes: u64,
    pub why: String,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtraKind {
    Proxy,
    Analysis,
    /// LUTs and other file parameters.
    EffectFile,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Extra {
    pub kind: ExtraKind,
    pub src: String,
    pub dst: PathBuf,
    pub bytes: u64,
}

/// Everything `execute` will do, with the size estimate.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub options: Options,
    pub name: String,
    pub project_file: PathBuf,
    pub keep_sequences: BTreeSet<SequenceId>,
    pub keep_media: BTreeSet<MediaId>,
    pub keep_multicams: BTreeSet<MulticamId>,
    pub media: Vec<MediaPlan>,
    pub extras: Vec<Extra>,
    /// Matte folders to copy (distinct sources) and their size.
    pub mattes: Vec<String>,
    pub matte_bytes: u64,
    /// What the media in scope take now.
    pub source_bytes: u64,
    /// What the new folder will take, about.
    pub estimated_bytes: u64,
    pub helper_bytes: u64,
    pub free_bytes: Option<u64>,
    pub warnings: Vec<String>,
}

impl Plan {
    pub fn summary(&self) -> String {
        let mut s = format!(
            "{}: {} media files, {} now, about {} after",
            self.name,
            self.media.len(),
            fsops::human(self.source_bytes),
            fsops::human(self.estimated_bytes)
        );
        if self.helper_bytes > 0 {
            s.push_str(&format!(", {} through the render helper", fsops::human(self.helper_bytes)));
        }
        if let Some(f) = self.free_bytes {
            s.push_str(&format!(", {} free there", fsops::human(f)));
        }
        s
    }
}

/// Media, multicams and sequences the scope keeps.
pub fn scope_sets(p: &Project, o: &Options) -> (BTreeSet<SequenceId>, BTreeSet<MulticamId>, BTreeSet<MediaId>) {
    let seqs: BTreeSet<SequenceId> = match &o.scope {
        Scope::All => p.sequences.iter().map(|s| s.id).collect(),
        Scope::Sequences { ids } => ranges::with_nested(p, ids),
    };
    let mut mcs: BTreeSet<MulticamId> = BTreeSet::new();
    let mut media: BTreeSet<MediaId> = BTreeSet::new();
    for s in p.sequences.iter().filter(|s| seqs.contains(&s.id)) {
        media.extend(p.media_used(s.id));
        for it in s.items() {
            if let ItemKind::Multicam { multicam, .. } = it.kind {
                mcs.insert(multicam);
            }
        }
    }
    if o.keep_unused_media {
        media.extend(p.media.iter().map(|m| m.id));
        mcs.extend(p.multicams.iter().map(|m| m.id));
    }
    for mc in p.multicams.iter().filter(|m| mcs.contains(&m.id)) {
        media.extend(mc.angles.iter().map(|a| a.media));
    }
    (seqs, mcs, media)
}

fn stream_copyable(m: &MediaItem) -> bool {
    let ext = paths::split_ext(paths::file_name(&m.path)).1.to_ascii_lowercase();
    let codec = m.info.video.as_ref().map(|v| v.codec.as_str()).unwrap_or("");
    ff::muxer_for(&ext).is_some() && ["h264", "hevc", "prores", "dnxhd", "mjpeg", "mpeg2video", "mpeg4", "av1", "vp9", "vp8"].contains(&codec)
}

fn transcode_bytes(m: &MediaItem, i: Intermediate, dur: Time) -> u64 {
    let s = dur.secs();
    let audio = m.info.audio.iter().map(|a| a.sample_rate as f64 * 3.0 * a.channels as f64).sum::<f64>() * s;
    let video = m.info.video.as_ref().map(|v| v.width as f64 * v.height as f64 * v.rate.fps() * i.bpp() / 8.0 * s).unwrap_or(0.0);
    (audio + video) as u64
}

/// Work out what to copy, cut and transcode, and how big it gets. Reads the media (keyframe
/// lists) but writes nothing.
pub fn plan(p: &Project, tools: &Tools, o: &Options, ctl: &mut Ctl) -> Result<Plan> {
    if !o.dest.is_absolute() {
        return Err(invalid("pick a full folder path for the copy"));
    }
    let dest = o.dest.clone();
    for m in &p.media {
        if paths::is_under(&m.path, &dest.to_string_lossy()) {
            return Err(invalid(format!("{} is already inside {}; pick another folder", m.name, dest.display())));
        }
    }
    let name = paths::safe_name(o.name.as_deref().unwrap_or(&p.name));
    let project_file = dest.join(format!("{name}.{PROJECT_EXT}"));
    if project_file.exists() {
        return Err(invalid(format!("{} already exists", project_file.display())));
    }
    let (seqs, mcs, keep) = scope_sets(p, o);
    let uses = ranges::uses(p, &seqs, o.include_subclips);
    let by_media = ranges::by_media(&uses);
    let media_dir = dest.join("Media");
    let mut names = Names::with_dir(&media_dir);
    let mut warnings = Vec::new();
    let mut plans = Vec::new();
    let (mut lost_proxies, mut lost_analysis) = (0, 0);
    let n_media = keep.len();
    for (k, m) in p.media.iter().filter(|m| keep.contains(&m.id)).enumerate() {
        ctl.check()?;
        ctl.report(Progress { stage: Stage::Scan, done: k as u64, total: n_media as u64, files_done: k, files_total: n_media, file: m.name.clone() }, false);
        let src = Path::new(&m.path);
        let meta = std::fs::metadata(src).ok().filter(|x| x.is_file());
        let src_bytes = meta.as_ref().map(|x| x.len()).unwrap_or(0);
        let (stem, ext) = paths::split_ext(paths::file_name(&m.path));
        let mut mp = MediaPlan {
            media: m.id,
            name: m.name.clone(),
            src: m.path.clone(),
            action: Action::CopyWhole,
            pieces: vec![],
            whole: None,
            src_bytes,
            est_bytes: src_bytes,
            helper_bytes: 0,
            why: String::new(),
        };
        if meta.is_none() {
            mp.action = Action::Missing;
            mp.est_bytes = 0;
            mp.why = "missing".into();
            warnings.push(format!("{} is missing ({}); the copy keeps it offline", m.name, m.path));
            plans.push(mp);
            continue;
        }
        let used: Vec<&Use> = by_media.get(&m.id).map(|v| v.iter().collect()).unwrap_or_default();
        let want = match (o.mode, m.info.kind) {
            (TrimMode::CopyWhole, _) | (_, MediaKind::Image) => None,
            (_, _) if used.is_empty() => {
                mp.why = "not used by the edit".into();
                None
            }
            (TrimMode::StreamCopy, MediaKind::Audio) => None,
            (TrimMode::Auto(i) | TrimMode::Exact(i), MediaKind::Audio) => o.trim_audio_files.then_some(Action::Transcode(i)),
            (TrimMode::StreamCopy, MediaKind::Video) => {
                if stream_copyable(m) {
                    Some(Action::StreamCopy)
                } else {
                    mp.why = format!("{} in .{ext} can't be stream copied", m.info.video.as_ref().map(|v| v.codec.as_str()).unwrap_or("?"));
                    None
                }
            }
            (TrimMode::Auto(i), MediaKind::Video) => Some(if stream_copyable(m) { Action::StreamCopy } else { Action::Transcode(i) }),
            (TrimMode::Exact(i), MediaKind::Video) => Some(Action::Transcode(i)),
        };
        let scanned = match want {
            None => None,
            Some(action) => {
                let stream = m.info.video.as_ref().map(|v| v.stream_index).or_else(|| m.info.audio.first().map(|a| a.stream_index)).unwrap_or(0);
                match ff::probe(tools, src).and_then(|pr| ff::packets(tools, src, &pr, stream)) {
                    Ok(pk) => Some((action, pk)),
                    Err(e) => {
                        warnings.push(format!("{}: couldn't read its frames ({e}); copying it whole", m.name));
                        None
                    }
                }
            }
        };
        if let Some((action, pk)) = scanned {
            let single = used.iter().any(|u| matches!(u.via, Via::Angle { .. }));
            let len = m.info.duration;
            let need = ranges::merge(&used.iter().map(|u| u.range).collect::<Vec<_>>(), len, o.handles, o.join_gap, single);
            let pieces: Vec<(TimeRange, TimeRange)> = match action {
                Action::StreamCopy => ranges::merge_cuts(need.iter().map(|n| (*n, ranges::gop_cut(*n, &pk.keyframes, len))).collect()),
                _ if m.info.kind == MediaKind::Audio => need.iter().map(|n| (*n, *n)).collect(),
                _ => ranges::merge_cuts(need.iter().map(|n| (*n, ranges::frame_cut(*n, &pk.frames, len))).collect()),
            };
            let kept = ranges::total(pieces.iter().map(|p| p.1));
            let saving = 1.0 - kept.secs() / len.secs().max(1e-9);
            if saving < o.min_saving {
                mp.why = format!("trimming saves only {:.0}%", saving.max(0.0) * 100.0);
            } else {
                let out_ext = match action {
                    Action::Transcode(_) => "mov".to_string(),
                    _ => ext.to_string(),
                };
                let n = pieces.len();
                for (k, (need, cut)) in pieces.into_iter().enumerate() {
                    let (fname, mname) = if n == 1 { (names.take(stem, &out_ext), m.name.clone()) } else { (names.take(&format!("{stem} {}", k + 1), &out_ext), format!("{} {}", m.name, k + 1)) };
                    let est = match action {
                        Action::Transcode(i) => transcode_bytes(m, i, cut.duration()),
                        _ => (src_bytes as f64 * cut.duration().secs() / len.secs().max(1e-9)) as u64,
                    };
                    if let Action::Transcode(_) = action {
                        let g = ranges::gop_cut(need, &pk.keyframes, len);
                        let up = if stream_copyable(m) { (src_bytes as f64 * g.duration().secs() / len.secs().max(1e-9)) as u64 } else { src_bytes };
                        mp.helper_bytes += up + est;
                    }
                    mp.pieces.push(Piece { need, cut, file: media_dir.join(&fname), name: mname, est_bytes: est });
                }
                mp.est_bytes = mp.pieces.iter().map(|p| p.est_bytes).sum();
                mp.action = action;
                lost_proxies += m.proxy.is_some() as usize;
                lost_analysis += (!m.analysis.is_empty()) as usize;
                mp.why = format!("keeps {:.1} of {:.1} s", kept.secs(), len.secs());
            }
        }
        if mp.action == Action::CopyWhole {
            mp.whole = Some(media_dir.join(names.take(stem, ext)));
            if mp.why.is_empty() {
                mp.why = match m.info.kind {
                    MediaKind::Image => "still".into(),
                    MediaKind::Audio => "sound only".into(),
                    _ => "copied whole".into(),
                };
            }
        }
        plans.push(mp);
    }

    if lost_proxies > 0 {
        warnings.push(format!("{lost_proxies} trimmed files get new proxies on the helper when they're needed"));
    }
    if lost_analysis > 0 {
        warnings.push(format!("{lost_analysis} trimmed files get analysed again (transcripts, silences, beats)"));
    }

    // Proxies, analysis and effect files.
    let mut extras = Vec::new();
    let mut extra_names: HashMap<&'static str, Names> = HashMap::new();
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    let whole: BTreeSet<MediaId> = plans.iter().filter(|m| m.action == Action::CopyWhole).map(|m| m.media).collect();
    let mut mattes: Vec<String> = Vec::new();
    for (role, path) in p.file_paths() {
        let (kind, sub) = match role {
            PathRole::Proxy(m) if o.include_proxies && whole.contains(&m) => (ExtraKind::Proxy, "Proxies"),
            PathRole::Analysis(m, _) if o.include_analysis && whole.contains(&m) => (ExtraKind::Analysis, "Cache\\Analysis"),
            PathRole::EffectFile => (ExtraKind::EffectFile, "Assets"),
            PathRole::Matte if o.include_mattes => {
                if !mattes.iter().any(|x| paths::same(x, &path)) && Path::new(&path).is_dir() {
                    mattes.push(path);
                }
                continue;
            }
            _ => continue,
        };
        if seen.contains_key(&paths::key(&path)) {
            continue;
        }
        let pth = Path::new(&path);
        if !pth.exists() {
            if kind == ExtraKind::EffectFile {
                warnings.push(format!("{path} is missing; the effect keeps pointing at it"));
            }
            continue;
        }
        let dir = dest.join(sub);
        let nm = extra_names.entry(sub).or_insert_with(|| Names::with_dir(&dir));
        let (stem, ext) = paths::split_ext(paths::file_name(&path));
        let dst = dir.join(nm.take(stem, ext));
        seen.insert(paths::key(&path), dst.clone());
        extras.push(Extra { kind, src: path.clone(), dst, bytes: fsops::size_of(pth).0 });
    }
    let matte_bytes: u64 = mattes.iter().map(|m| fsops::size_of(Path::new(m)).0).sum();

    let source_bytes = plans.iter().map(|m| m.src_bytes).sum();
    let estimated_bytes = plans.iter().map(|m| m.est_bytes).sum::<u64>() + extras.iter().map(|e| e.bytes).sum::<u64>() + matte_bytes;
    let helper_bytes = plans.iter().map(|m| m.helper_bytes).sum();
    let free_bytes = fsops::free_space(&dest);
    if let Some(f) = free_bytes {
        if f < estimated_bytes + estimated_bytes / 20 {
            warnings.push(format!("not enough space: about {} needed, {} free", fsops::human(estimated_bytes), fsops::human(f)));
        }
    }
    Ok(Plan {
        options: o.clone(),
        name,
        project_file,
        keep_sequences: seqs,
        keep_media: keep,
        keep_multicams: mcs,
        media: plans,
        extras,
        mattes,
        matte_bytes,
        source_bytes,
        estimated_bytes,
        helper_bytes,
        free_bytes,
        warnings,
    })
}

/// A finished piece: where it is, what it holds, and where its source time 0 was in the
/// original.
#[derive(Clone, Debug)]
pub struct PieceOut {
    pub need: TimeRange,
    pub offset: Time,
    pub path: String,
    pub info: MediaInfo,
    pub name: String,
}

/// What happened to one media file.
#[derive(Clone, Debug, Default)]
pub struct MediaOut {
    pub pieces: Vec<PieceOut>,
    pub whole: Option<String>,
    pub missing: bool,
    /// Set when the trim failed and the file was copied whole instead.
    pub fell_back: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FrameCheck {
    pub sequence: SequenceId,
    pub item: ItemId,
    /// Item-local time checked.
    pub local: Time,
    /// Source time before and after.
    pub before: Time,
    pub after: Time,
    /// Mean difference of the small gray frames (0 is identical).
    pub diff: f64,
    pub ok: bool,
    pub note: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct MediaReport {
    pub media: MediaId,
    pub name: String,
    pub action: Action,
    pub source: String,
    pub files: Vec<String>,
    pub source_bytes: u64,
    pub new_bytes: u64,
    pub note: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project_file: PathBuf,
    pub media: Vec<MediaReport>,
    pub extras_copied: usize,
    pub mattes_copied: usize,
    pub source_bytes: u64,
    pub bytes_written: u64,
    pub checks: Vec<FrameCheck>,
    pub warnings: Vec<String>,
    pub elapsed_s: f64,
}

impl Report {
    pub fn checks_ok(&self) -> bool {
        self.checks.iter().all(|c| c.ok)
    }
    /// A plain summary for the UI and the Ask AI tools.
    pub fn text(&self) -> String {
        let mut s = format!(
            "Wrote {} ({} media, {} written from {} of originals) in {:.0} s.\n",
            self.project_file.display(),
            self.media.len(),
            fsops::human(self.bytes_written),
            fsops::human(self.source_bytes),
            self.elapsed_s
        );
        for m in &self.media {
            let how = match m.action {
                Action::CopyWhole => "copied".to_string(),
                Action::StreamCopy => "trimmed (stream copy)".to_string(),
                Action::Transcode(i) => format!("trimmed to {}", i.label()),
                Action::Missing => "MISSING".to_string(),
            };
            s.push_str(&format!("- {}: {how}, {} to {}{}\n", m.name, fsops::human(m.source_bytes), fsops::human(m.new_bytes), if m.note.is_empty() { String::new() } else { format!(" ({})", m.note) }));
        }
        if !self.checks.is_empty() {
            let bad = self.checks.iter().filter(|c| !c.ok).count();
            s.push_str(&format!("Frame check: {} of {} frames match.\n", self.checks.len() - bad, self.checks.len()));
        }
        for w in &self.warnings {
            s.push_str(&format!("Note: {w}\n"));
        }
        s
    }
}

/// Run a plan. `helper` is needed when the plan transcodes.
pub fn execute(p: &Project, plan: &Plan, tools: &Tools, helper: Option<&Helper>, ctl: &mut Ctl) -> Result<Report> {
    let t0 = Instant::now();
    let o = &plan.options;
    if let Some(f) = plan.free_bytes {
        if f < plan.estimated_bytes {
            return Err(invalid(format!("not enough space in {}: about {} needed, {} free", o.dest.display(), fsops::human(plan.estimated_bytes), fsops::human(f))));
        }
    }
    let transcodes = plan.media.iter().any(|m| matches!(m.action, Action::Transcode(_)));
    if transcodes {
        let h = helper.ok_or_else(|| invalid("this plan transcodes on the render helper; pass one"))?;
        helper::require(h)?;
    }
    std::fs::create_dir_all(o.dest.join("Media")).ctx(|| format!("making {}", o.dest.display()))?;
    let mut warnings = plan.warnings.clone();
    let files: usize = plan.media.iter().filter(|m| m.action != Action::Missing).map(|m| m.pieces.len().max(1)).sum();
    let mut meter = Meter::new(Stage::Copy, plan.estimated_bytes + plan.helper_bytes, files + plan.extras.len() + plan.mattes.len());
    let mut outs: HashMap<MediaId, MediaOut> = HashMap::new();
    let job_stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    for (n, mp) in plan.media.iter().enumerate() {
        ctl.check()?;
        let m = p.media(mp.media).ok_or_else(|| invalid(format!("media {} left the project", mp.media)))?;
        let mut out = MediaOut::default();
        let src = PathBuf::from(&mp.src);
        match mp.action {
            Action::Missing => out.missing = true,
            Action::CopyWhole => {
                meter.stage = Stage::Copy;
                let dst = mp.whole.clone().unwrap();
                fsops::copy_file(&src, &dst, ctl, &mut meter)?;
                out.whole = Some(dst.to_string_lossy().into_owned());
            }
            Action::StreamCopy | Action::Transcode(_) => {
                let r = match mp.action {
                    Action::StreamCopy => stream_copy_media(tools, m, mp, ctl, &mut meter),
                    Action::Transcode(i) => transcode_media(tools, helper.unwrap(), m, mp, i, &o.work_dir, &format!("razor-manage-{job_stamp}-{n}"), ctl, &mut meter),
                    _ => unreachable!(),
                };
                match r {
                    Ok(pieces) => out.pieces = pieces,
                    Err(ManageError::Cancelled) => return Err(ManageError::Cancelled),
                    Err(e) => {
                        // Never lose a file over a failed trim: copy it whole instead.
                        warnings.push(format!("{}: trim failed ({e}); copied whole instead", m.name));
                        let (stem, ext) = paths::split_ext(paths::file_name(&mp.src));
                        let mut names = Names::with_dir(&o.dest.join("Media"));
                        for f in plan.media.iter().flat_map(|x| x.whole.iter().chain(x.pieces.iter().map(|p| &p.file))) {
                            names.reserve(&f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                        }
                        let dst = o.dest.join("Media").join(names.take(stem, ext));
                        meter.stage = Stage::Copy;
                        fsops::copy_file(&src, &dst, ctl, &mut meter)?;
                        out.whole = Some(dst.to_string_lossy().into_owned());
                        out.fell_back = Some(e.to_string());
                    }
                }
            }
        }
        outs.insert(mp.media, out);
    }

    // The new project.
    let (mut np, offsets) = rewrite(p, plan, &outs);
    // Proxies, analysis, LUTs.
    let mut map: HashMap<String, String> = HashMap::new();
    let mut extras_copied = 0;
    for e in &plan.extras {
        ctl.check()?;
        meter.stage = Stage::Copy;
        let src = Path::new(&e.src);
        let r = if src.is_dir() { fsops::copy_dir(src, &e.dst, ctl, &mut meter) } else { fsops::copy_file(src, &e.dst, ctl, &mut meter) };
        match r {
            Ok(_) => {
                map.insert(paths::key(&e.src), e.dst.to_string_lossy().into_owned());
                extras_copied += 1;
            }
            Err(ManageError::Cancelled) => return Err(ManageError::Cancelled),
            Err(err) => warnings.push(format!("couldn't copy {}: {err}", e.src)),
        }
    }
    paths::map_project(&mut np, &map);
    // Mattes, shifted to the trimmed files.
    let mattes_copied = copy_mattes(&mut np, &offsets, &o.dest.join("Cache").join("Mattes"), o.include_mattes, ctl, &mut meter, &mut warnings)?;
    np.settings.cache_dir = o.dest.join("Cache").to_string_lossy().into_owned();
    np.name = plan.name.clone();
    if let Err(errs) = np.validate() {
        return Err(ManageError::Invalid(format!("the rewritten project doesn't hold together: {}", errs.join("; "))));
    }
    np.save(&plan.project_file).ctx(|| format!("saving {}", plan.project_file.display()))?;

    // Frames before and after.
    let mut checks = Vec::new();
    if o.verify_samples > 0 {
        meter.stage = Stage::Verify;
        meter.report(ctl, "checking frames", true);
        let exact: BTreeSet<MediaId> = plan.media.iter().filter(|m| !matches!(m.action, Action::Transcode(_))).map(|m| m.media).collect();
        checks = check_frames(tools, p, &np, &plan.keep_sequences, &exact, o.verify_samples, ctl)?;
        let bad = checks.iter().filter(|c| !c.ok).count();
        if bad > 0 {
            warnings.push(format!("{bad} of {} checked frames differ; see the frame check", checks.len()));
        }
    }

    let mut media = Vec::new();
    let mut written = 0u64;
    for mp in &plan.media {
        let out = &outs[&mp.media];
        let files: Vec<String> = out.whole.iter().cloned().chain(out.pieces.iter().map(|p| p.path.clone())).collect();
        let new_bytes: u64 = files.iter().map(|f| std::fs::metadata(f).map(|m| m.len()).unwrap_or(0)).sum();
        written += new_bytes;
        media.push(MediaReport {
            media: mp.media,
            name: mp.name.clone(),
            action: if out.fell_back.is_some() { Action::CopyWhole } else { mp.action },
            source: mp.src.clone(),
            files,
            source_bytes: mp.src_bytes,
            new_bytes,
            note: out.fell_back.clone().map(|e| format!("trim failed: {e}")).unwrap_or_else(|| mp.why.clone()),
        });
    }
    written += plan.extras.iter().map(|e| fsops::size_of(&e.dst).0).sum::<u64>();
    written += fsops::size_of(&o.dest.join("Cache").join("Mattes")).0;
    meter.report(ctl, "", true);
    Ok(Report {
        project_file: plan.project_file.clone(),
        media,
        extras_copied,
        mattes_copied,
        source_bytes: plan.source_bytes,
        bytes_written: written,
        checks,
        warnings,
        elapsed_s: t0.elapsed().as_secs_f64(),
    })
}

/// Streams of a media file the copy keeps: its picture and every sound stream.
fn kept_streams(m: &MediaItem) -> Vec<u32> {
    m.info.video.iter().map(|v| v.stream_index).chain(m.info.audio.iter().map(|a| a.stream_index)).collect()
}

fn shifted_tc(m: &MediaItem, offset: Time) -> Option<String> {
    let tc = m.info.timecode.as_deref()?;
    let rate = m.info.video.as_ref()?.rate;
    ranges::shift_timecode(tc, offset.frame_round(rate), rate.nominal_fps())
}

fn new_info(m: &MediaItem, pr: &Probe, offset: Time) -> MediaInfo {
    let mut info = pr.info.clone();
    if info.creation_time.is_none() {
        info.creation_time = m.info.creation_time.clone();
    }
    info.timecode = shifted_tc(m, offset).or(info.timecode);
    info
}

/// The piece must hold everything the edit needs: starting at or before it, ending at or after.
fn check_cover(pc: &Piece, offset: Time, info: &MediaInfo, frame: Time) -> Result<()> {
    if offset > pc.need.start {
        return Err(ManageError::Tool(format!("the cut starts at {:.3} s, after the {:.3} s the edit needs", offset.secs(), pc.need.start.secs())));
    }
    if offset + info.duration + frame < pc.need.end {
        return Err(ManageError::Tool(format!("the cut ends at {:.3} s, before the {:.3} s the edit needs", (offset + info.duration).secs(), pc.need.end.secs())));
    }
    Ok(())
}

/// Removes the files a trim wrote when it fails part way, so nothing half done is left.
struct Written(Vec<PathBuf>);

impl Written {
    fn clean(&mut self) {
        for f in self.0.drain(..) {
            let _ = std::fs::remove_file(f);
        }
    }
}

fn stream_copy_media(tools: &Tools, m: &MediaItem, mp: &MediaPlan, ctl: &mut Ctl, meter: &mut Meter) -> Result<Vec<PieceOut>> {
    let src = Path::new(&mp.src);
    let mut written = Written(Vec::new());
    let r = (|| -> Result<Vec<PieceOut>> {
        let pr = ff::probe(tools, src)?;
        let mut out = Vec::new();
        for pc in &mp.pieces {
            meter.stage = Stage::Cut;
            let tc = shifted_tc(m, pc.cut.start);
            ff::cut_copy(tools, src, &pr, pc.cut.start, pc.cut.duration(), &kept_streams(m), tc.as_deref(), &pc.file, ctl, meter)?;
            written.0.push(pc.file.clone());
            let np = ff::probe(tools, &pc.file)?;
            let offset = find_offset(tools, src, &pr, &pc.file, &np, pc.cut.start, ranges::media_frame(m))?;
            check_cover(pc, offset, &np.info, ranges::media_frame(m))?;
            out.push(PieceOut { need: pc.need, offset, path: pc.file.to_string_lossy().into_owned(), info: new_info(m, &np, offset), name: pc.name.clone() });
        }
        Ok(out)
    })();
    if r.is_err() {
        written.clean();
    }
    r
}

/// Where the first frames of `new` sit in `orig`: decodes both and matches frames exactly.
/// Returns the source time in `orig` of `new`'s time 0.
pub fn find_offset(tools: &Tools, orig: &Path, op: &Probe, new: &Path, np: &Probe, expected: Time, frame: Time) -> Result<Time> {
    let nf = ff::thumbs(tools, new, np, Time::ZERO, 8)?;
    let of = ff::thumbs(tools, orig, op, (expected - frame.scale(6.0)).max(Time::ZERO), 24)?;
    for skip in 0..3usize.min(nf.len()) {
        let want: Vec<u64> = nf[skip..].iter().map(|t| t.hash()).collect();
        if want.len() < 3 {
            break;
        }
        let mut best: Option<Time> = None;
        for j in 0..of.len() {
            let n = want.len().min(of.len() - j);
            if n < 3 {
                break;
            }
            if (0..n).all(|k| of[j + k].hash() == want[k]) {
                let off = of[j].t - nf[skip].t;
                if best.map(|b| (off - expected).abs() < (b - expected).abs()).unwrap_or(true) {
                    best = Some(off);
                }
            }
        }
        if let Some(b) = best {
            return Ok(b);
        }
    }
    Err(ManageError::Tool(format!("couldn't find where {} starts in {} by its frames", new.display(), orig.display())))
}

#[allow(clippy::too_many_arguments)]
fn transcode_media(tools: &Tools, h: &Helper, m: &MediaItem, mp: &MediaPlan, codec: Intermediate, work: &Path, job: &str, ctl: &mut Ctl, meter: &mut Meter) -> Result<Vec<PieceOut>> {
    let src = Path::new(&mp.src);
    let pr = ff::probe(tools, src)?;
    let copyable = m.info.kind == MediaKind::Video && stream_copyable(m);
    let pk = if copyable { ff::packets(tools, src, &pr, m.info.video.as_ref().unwrap().stream_index)? } else { Default::default() };
    let work = work.join(job);
    std::fs::create_dir_all(&work).ctx(|| format!("making {}", work.display()))?;
    let mut written = Written(Vec::new());
    let res = (|| -> Result<Vec<PieceOut>> {
        let mut out = Vec::new();
        for (k, pc) in mp.pieces.iter().enumerate() {
            let name = format!("{job}-{}", k + 1);
            let ext = paths::split_ext(paths::file_name(&mp.src)).1.to_ascii_lowercase();
            // The keyframe-aligned piece goes to the helper (the whole file when it can't be cut).
            let (upload, key, piece_probe) = if copyable {
                let g = ranges::gop_cut(pc.cut, &pk.keyframes, m.info.duration);
                let local = work.join(format!("piece {}.{ext}", k + 1));
                let _ = std::fs::remove_file(&local);
                meter.stage = Stage::Cut;
                let mut scratch = Meter::new(Stage::Cut, 0, 0);
                ff::cut_copy(tools, src, &pr, g.start, g.duration(), &kept_streams(m), None, &local, ctl, &mut scratch)?;
                let lp = ff::probe(tools, &local)?;
                let key = find_offset(tools, src, &pr, &local, &lp, g.start, ranges::media_frame(m))?;
                (local, key, lp)
            } else {
                (src.to_path_buf(), Time::ZERO, pr.clone())
            };
            let in_name = format!("in.{}", if copyable { ext.clone() } else { paths::split_ext(paths::file_name(&mp.src)).1.to_string() });
            h.run(&format!("mkdir -p jobs/{name}"))?;
            meter.stage = Stage::Transcode;
            let label = pc.name.clone();
            h.upload(&upload, &format!("jobs/{name}/{in_name}"), ctl, |n, ctl| {
                meter.done += n;
                meter.report(ctl, &label, false);
            })?;
            if copyable {
                let _ = std::fs::remove_file(&upload);
            }
            let args = trim_args(m, &piece_probe, pc.cut, key, codec, &in_name, shifted_tc(m, pc.cut.start).as_deref());
            let script = format!("set -e\nexec flock ~/razor-helper.lock ffmpeg {}\n", args.iter().map(|a| helper::shq(a)).collect::<Vec<_>>().join(" "));
            h.start_job(&name, &script)?;
            let base = meter.done;
            let dur = pc.cut.duration().secs().max(1e-6);
            let est = pc.est_bytes;
            let r = h.wait_job(&name, ctl, |t, ctl| {
                meter.done = base + (est as f64 * (t.as_secs_f64() / dur).min(1.0)) as u64;
                meter.report(ctl, &label, false);
            });
            if let Err(e) = r {
                h.remove_job(&name);
                return Err(e);
            }
            meter.done = base + est;
            let r = h.download(&format!("jobs/{name}/out.mov"), &pc.file, ctl, |n, ctl| {
                meter.done += n;
                meter.report(ctl, &label, false);
            });
            h.remove_job(&name);
            r?;
            written.0.push(pc.file.clone());
            meter.files_done += 1;
            let np = ff::probe(tools, &pc.file)?;
            check_cover(pc, pc.cut.start, &np.info, ranges::media_frame(m))?;
            out.push(PieceOut { need: pc.need, offset: pc.cut.start, path: pc.file.to_string_lossy().into_owned(), info: new_info(m, &np, pc.cut.start), name: pc.name.clone() });
        }
        Ok(out)
    })();
    if res.is_err() {
        written.clean();
    }
    let _ = std::fs::remove_dir_all(&work);
    res
}

/// FFmpeg arguments (after `ffmpeg`) for an exact trim of source range `cut` out of a piece
/// whose source time 0 is the original's `key`. Video keeps frames starting in the range;
/// sound is trimmed to the sample. Output `out.mov` in the job folder.
pub fn trim_args(m: &MediaItem, piece: &Probe, cut: TimeRange, key: Time, codec: Intermediate, input: &str, timecode: Option<&str>) -> Vec<String> {
    // FFmpeg subtracts the container's start time from every timestamp before the filters.
    let zero = (piece.zero() - piece.format_start).secs();
    let a = zero + (cut.start - key).secs();
    let b = zero + (cut.end - key).secs();
    let q = ranges::media_frame(m).secs() / 4.0;
    let mut fc = Vec::new();
    let mut maps = Vec::new();
    if let Some(v) = &m.info.video {
        let vi = piece.info.video.as_ref().map(|x| x.stream_index).unwrap_or(v.stream_index);
        fc.push(format!("[0:{vi}]trim=start={:.6}:end={:.6},setpts=PTS-STARTPTS[v]", (a - q).max(0.0), (b - q).max(0.0)));
        maps.push("[v]".to_string());
    }
    for (k, au) in piece.info.audio.iter().enumerate() {
        fc.push(format!("[0:{}]atrim=start={:.6}:end={:.6},asetpts=PTS-STARTPTS[a{k}]", au.stream_index, a.max(0.0), b.max(0.0)));
        maps.push(format!("[a{k}]"));
    }
    let mut args: Vec<String> = ["-hide_banner", "-nostdin", "-v", "error", "-y", "-i", input].iter().map(|s| s.to_string()).collect();
    args.extend(["-filter_complex".to_string(), fc.join(";")]);
    for mp in maps {
        args.extend(["-map".to_string(), mp]);
    }
    if let Some(v) = &m.info.video {
        args.extend(codec.video_args(v));
    }
    if !piece.info.audio.is_empty() {
        args.extend(["-c:a", "pcm_s24le"].map(String::from));
    }
    args.extend(["-map_metadata", "0"].map(String::from));
    if let Some(tc) = timecode {
        args.extend(["-timecode".to_string(), tc.to_string()]);
    }
    args.extend(["-progress", "progress.txt", "-nostats", "-f", "mov", "out.mov"].map(String::from));
    args
}

/// Old to new audio stream indexes, matched by position.
fn stream_map(old: &MediaInfo, new: &MediaInfo) -> Vec<(u32, u32)> {
    old.audio.iter().zip(new.audio.iter()).map(|(a, b)| (a.stream_index, b.stream_index)).collect()
}

/// Build the new project from the old one and what the media became. Returns it and, for each
/// clip whose file was trimmed, the source offset its new file starts at (for mattes).
pub fn rewrite(p: &Project, plan: &Plan, outs: &HashMap<MediaId, MediaOut>) -> (Project, HashMap<(SequenceId, ItemId), (MediaId, Time)>) {
    let o = &plan.options;
    let mut np = p.clone();
    np.sequences.retain(|s| plan.keep_sequences.contains(&s.id));
    if np.active_sequence.map(|a| !plan.keep_sequences.contains(&a)).unwrap_or(true) {
        np.active_sequence = np.sequences.first().map(|s| s.id);
    }
    np.multicams.retain(|m| plan.keep_multicams.contains(&m.id));
    np.media.retain(|m| plan.keep_media.contains(&m.id));
    np.subclips.retain(|s| plan.keep_media.contains(&s.media));
    let mut offsets = HashMap::new();
    for mp in &plan.media {
        let Some(out) = outs.get(&mp.media) else { continue };
        if let Some(w) = &out.whole {
            let m = np.media_mut(mp.media).unwrap();
            m.path = w.clone();
            m.offline = false;
        } else if out.missing {
            np.media_mut(mp.media).unwrap().offline = true;
        } else if !out.pieces.is_empty() {
            split_media(&mut np, mp.media, &out.pieces, &mut offsets);
        }
    }
    let whole: BTreeSet<MediaId> = outs.iter().filter(|(_, o)| o.whole.is_some()).map(|(id, _)| *id).collect();
    for m in &mut np.media {
        if !(o.include_proxies && whole.contains(&m.id)) {
            m.proxy = None;
        }
        if !(o.include_analysis && whole.contains(&m.id)) {
            m.analysis.clear();
        }
    }
    (np, offsets)
}

/// Replace one media item by the pieces cut from it, pointing every clip, angle, subclip, mask
/// and marker at the piece that holds it, with source times moved to the piece's start.
pub fn split_media(p: &mut Project, media: MediaId, pieces: &[PieceOut], offsets: &mut HashMap<(SequenceId, ItemId), (MediaId, Time)>) {
    let Some(pos) = p.media.iter().position(|m| m.id == media) else { return };
    let old = p.media[pos].clone();
    let ids: Vec<MediaId> = (0..pieces.len()).map(|k| if k == 0 { media } else { p.alloc() }).collect();
    let mut new_items = Vec::new();
    for (k, pc) in pieces.iter().enumerate() {
        let mut m = old.clone();
        m.id = ids[k];
        m.path = pc.path.clone();
        m.name = pc.name.clone();
        m.info = pc.info.clone();
        m.offline = false;
        m.proxy = None;
        m.analysis.clear();
        let len = m.info.duration;
        m.markers = old.markers.iter().filter(|mk| mk.time >= pc.offset && mk.time - pc.offset < len).map(|mk| Marker { time: mk.time - pc.offset, ..mk.clone() }).collect();
        new_items.push(m);
    }
    p.media.splice(pos..pos + 1, new_items);
    let pick = |r: TimeRange| -> usize {
        pieces
            .iter()
            .position(|pc| pc.need.start <= r.start && r.end <= pc.need.end)
            .or_else(|| pieces.iter().enumerate().max_by_key(|(_, pc)| pc.need.intersect(r).map(|x| x.duration()).unwrap_or(Time::ZERO)).map(|(k, _)| k))
            .unwrap_or(0)
    };
    let frame = ranges::media_frame(&old);
    for s in &mut p.sequences {
        let step = s.settings.rate.frame_duration();
        let sid = s.id;
        for t in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()) {
            let extents: Vec<Option<TimeRange>> = t
                .items
                .iter()
                .map(|it| match &it.kind {
                    ItemKind::Media { media: mm, source_in, speed, .. } if *mm == media => {
                        let (lo, hi) = ranges::local_extent(t, it);
                        Some(ranges::speed_extent(*source_in, speed, it.duration, lo, hi, step, frame))
                    }
                    _ => None,
                })
                .collect();
            for (it, ext) in t.items.iter_mut().zip(extents) {
                let Some(ext) = ext else { continue };
                let k = pick(ext);
                let off = pieces[k].offset;
                let map = stream_map(&old.info, &pieces[k].info);
                if let ItemKind::Media { media: mm, source_in, speed, stream } = &mut it.kind {
                    *mm = ids[k];
                    let want = *source_in - off;
                    *source_in = want.max(Time::ZERO);
                    let delta = want - *source_in;
                    if delta != Time::ZERO {
                        for key in &mut speed.remap {
                            key.source += delta;
                        }
                    }
                    if let Stream::Audio { index } = stream {
                        if let Some(&(_, to)) = map.iter().find(|(f, _)| f == index) {
                            *index = to;
                        }
                    }
                }
                for e in &mut it.effects {
                    if let Some(mask) = &mut e.mask {
                        for sh in &mut mask.shapes {
                            if let Some(pr) = &mut sh.matte_prompt {
                                if pr.media == media {
                                    pr.media = ids[k];
                                    pr.source = TimeRange::new((pr.source.start - off).max(Time::ZERO), (pr.source.end - off).max(Time::ZERO));
                                    pr.frame = (pr.frame - off).max(Time::ZERO);
                                }
                            }
                        }
                    }
                }
                offsets.insert((sid, it.id), (ids[k], off));
            }
        }
    }
    for mc in &mut p.multicams {
        for a in &mut mc.angles {
            if a.media == media {
                // Angles always got one piece (see `plan`); take the one covering most.
                a.media = ids[0];
                a.offset -= pieces[0].offset;
            }
        }
    }
    let mut keep_sub = Vec::new();
    for sc in &p.subclips {
        if sc.media != media {
            keep_sub.push(sc.clone());
            continue;
        }
        if let Some(k) = pieces.iter().position(|pc| pc.offset <= sc.range.start && sc.range.end <= pc.offset + pc.info.duration) {
            let mut c = sc.clone();
            c.media = ids[k];
            c.range = TimeRange::new(sc.range.start - pieces[k].offset, sc.range.end - pieces[k].offset);
            keep_sub.push(c);
        }
    }
    p.subclips = keep_sub;
}

/// Copy each AI matte folder into the new cache once per offset it's used at, shifting its
/// frame times to the trimmed file, and point the masks at the copies.
fn copy_mattes(np: &mut Project, offsets: &HashMap<(SequenceId, ItemId), (MediaId, Time)>, dir: &Path, include: bool, ctl: &mut Ctl, meter: &mut Meter, warnings: &mut Vec<String>) -> Result<usize> {
    if !include {
        for ((sid, iid), (_, off)) in offsets {
            let masked = np.sequence(*sid).and_then(|s| s.item(*iid)).map(|it| it.effects.iter().any(|e| e.mask.as_ref().map(|m| m.shapes.iter().any(|s| s.matte.is_some())).unwrap_or(false))).unwrap_or(false);
            if masked && *off != Time::ZERO {
                warnings.push(format!("clip {iid} has an AI mask made on the untrimmed file; re-run it (mattes weren't copied)"));
            }
        }
        return Ok(0);
    }
    let mut done: HashMap<(String, i64), String> = HashMap::new();
    let mut names = Names::with_dir(dir);
    let media_paths: HashMap<MediaId, String> = np.media.iter().map(|m| (m.id, m.path.clone())).collect();
    let mut todo: Vec<(SequenceId, ItemId)> = Vec::new();
    for s in &np.sequences {
        for it in s.items() {
            if it.effects.iter().any(|e| e.mask.as_ref().map(|m| m.shapes.iter().any(|s| s.matte.is_some())).unwrap_or(false)) {
                todo.push((s.id, it.id));
            }
        }
    }
    let mut copied = 0;
    for (sid, iid) in todo {
        let (mid, off) = offsets.get(&(sid, iid)).copied().unwrap_or_else(|| {
            let m = np.sequence(sid).and_then(|s| s.item(iid)).and_then(|i| i.media()).unwrap_or(MediaId(0));
            (m, Time::ZERO)
        });
        let new_media = media_paths.get(&mid).cloned().unwrap_or_default();
        let it = np.sequence_mut(sid).unwrap().item_mut(iid).unwrap();
        for e in &mut it.effects {
            let Some(mask) = &mut e.mask else { continue };
            for sh in &mut mask.shapes {
                let Some(path) = &mut sh.matte else { continue };
                let src = PathBuf::from(&*path);
                if !src.is_dir() {
                    warnings.push(format!("matte folder {} is missing", path));
                    continue;
                }
                let k = (paths::key(path), off.0);
                if let Some(d) = done.get(&k) {
                    *path = d.clone();
                    continue;
                }
                ctl.check()?;
                let dst = dir.join(names.take(paths::file_name(path.trim_end_matches(['\\', '/'])), ""));
                fsops::copy_dir(&src, &dst, ctl, meter)?;
                patch_manifest(&dst.join("manifest.json"), off, &new_media)?;
                let d = dst.to_string_lossy().into_owned();
                done.insert(k, d.clone());
                *path = d;
                copied += 1;
            }
        }
    }
    Ok(copied)
}

/// Shift a razor-segment matte manifest's source times by `-offset` and point it at the new
/// media file. Unknown fields are left alone.
pub fn patch_manifest(path: &Path, offset: Time, media_path: &str) -> Result<()> {
    let Ok(text) = std::fs::read_to_string(path) else { return Ok(()) };
    let mut j: serde_json::Value = serde_json::from_str(&text).map_err(|e| invalid(format!("{}: {e}", path.display())))?;
    let shift = |v: &mut serde_json::Value| {
        if let Some(t) = v.as_i64() {
            *v = serde_json::Value::from(t - offset.0);
        }
    };
    if let Some(o) = j.as_object_mut() {
        for k in ["start", "end"] {
            if let Some(v) = o.get_mut(k) {
                shift(v);
            }
        }
        if let Some(a) = o.get_mut("frame_times").and_then(|v| v.as_array_mut()) {
            a.iter_mut().for_each(shift);
        }
        if !media_path.is_empty() {
            o.insert("media_path".into(), serde_json::Value::from(media_path));
        }
    }
    std::fs::write(path, serde_json::to_string_pretty(&j).unwrap()).ctx(|| format!("writing {}", path.display()))
}

/// Compare frames the old and new projects show at the same timeline moments. `exact` media
/// must match bit for bit (stream copies and whole copies); others (transcodes) must be the
/// closest of their neighbours and nearly the same.
pub fn check_frames(tools: &Tools, old: &Project, new: &Project, seqs: &BTreeSet<SequenceId>, exact: &BTreeSet<MediaId>, max: usize, ctl: &mut Ctl) -> Result<Vec<FrameCheck>> {
    // Samples: start, middle and end of every picture clip, spread across clips.
    let mut per_item: Vec<Vec<(SequenceId, ItemId, Time)>> = Vec::new();
    for s in new.sequences.iter().filter(|s| seqs.contains(&s.id)) {
        let f = s.settings.rate.frame_duration();
        for t in &s.video_tracks {
            for it in &t.items {
                if !matches!(it.kind, ItemKind::Media { stream: Stream::Video, .. }) {
                    continue;
                }
                let d = it.duration;
                let mut ts = vec![Time::ZERO, Time(d.0 / 2).floor_frame(s.settings.rate), (d - f).max(Time::ZERO)];
                ts.dedup();
                per_item.push(ts.into_iter().map(|l| (s.id, it.id, l)).collect());
            }
        }
    }
    let mut samples = Vec::new();
    let mut round = 0;
    while samples.len() < max && per_item.iter().any(|v| v.len() > round) {
        for v in &per_item {
            if let Some(x) = v.get(round) {
                if samples.len() < max {
                    samples.push(*x);
                }
            }
        }
        round += 1;
    }
    let mut probes: HashMap<String, Probe> = HashMap::new();
    let mut get_probe = |path: &str| -> Result<Probe> {
        if let Some(p) = probes.get(path) {
            return Ok(p.clone());
        }
        let p = ff::probe(tools, Path::new(path))?;
        probes.insert(path.to_string(), p.clone());
        Ok(p)
    };
    let mut out = Vec::new();
    let total = samples.len();
    for (n, (sid, iid, local)) in samples.into_iter().enumerate() {
        ctl.check()?;
        ctl.report(Progress { stage: Stage::Verify, done: n as u64, total: total as u64, files_done: n, files_total: total, file: String::new() }, false);
        let (Some(oi), Some(ni)) = (old.sequence(sid).and_then(|s| s.item(iid)), new.sequence(sid).and_then(|s| s.item(iid))) else { continue };
        let (Some(om), Some(nm)) = (oi.media().and_then(|m| old.media(m)), ni.media().and_then(|m| new.media(m))) else { continue };
        // A still shows its one frame whatever the time.
        let still = |m: &MediaItem| m.info.kind == MediaKind::Image;
        let before = if still(om) { Time::ZERO } else { oi.source_time(local).unwrap_or(Time::ZERO).max(Time::ZERO) };
        let after = if still(nm) { Time::ZERO } else { ni.source_time(local).unwrap_or(Time::ZERO).max(Time::ZERO) };
        let mut fc = FrameCheck { sequence: sid, item: iid, local, before, after, diff: f64::NAN, ok: false, note: String::new() };
        if nm.offline || !Path::new(&nm.path).exists() || !Path::new(&om.path).exists() {
            fc.note = "file missing".into();
            out.push(fc);
            continue;
        }
        let f = ranges::media_frame(om);
        let (op, npb) = (get_probe(&om.path)?, get_probe(&nm.path)?);
        let of = ff::thumbs(tools, Path::new(&om.path), &op, (before - f.scale(3.0)).max(Time::ZERO), 8)?;
        let nf = ff::thumbs(tools, Path::new(&nm.path), &npb, (after - f.scale(3.0)).max(Time::ZERO), 8)?;
        let (Some(a), Some(b)) = (ff::frame_at(&of, before), ff::frame_at(&nf, after)) else {
            fc.note = "no frame decoded".into();
            out.push(fc);
            continue;
        };
        fc.diff = a.diff(b);
        if exact.contains(&om.id) {
            fc.ok = a.hash() == b.hash();
            if !fc.ok {
                fc.note = "frames differ".into();
            }
        } else {
            let k = of.iter().position(|x| x.t == a.t).unwrap();
            let neighbours: Vec<f64> = [k.checked_sub(1), Some(k + 1)].into_iter().flatten().filter_map(|j| of.get(j)).filter(|x| x.hash() != a.hash()).map(|x| x.diff(b)).collect();
            let nearest = neighbours.iter().cloned().fold(f64::INFINITY, f64::min);
            fc.ok = fc.diff <= 4.0 && fc.diff < nearest;
            if !fc.ok {
                fc.note = format!("diff {:.2}, neighbour {:.2}", fc.diff, nearest);
            }
        }
        out.push(fc);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: f64) -> Time {
        Time::from_secs(s)
    }

    fn info(len: f64, audio: &[u32]) -> MediaInfo {
        MediaInfo {
            kind: MediaKind::Video,
            duration: secs(len),
            video: Some(VideoInfo { width: 640, height: 360, rate: Rate::FPS_30, codec: "h264".into(), ..VideoInfo::default() }),
            audio: audio.iter().map(|i| AudioInfo { stream_index: *i, sample_rate: 48000, channels: 2, codec: "aac".into() }).collect(),
            container: "mov".into(),
            creation_time: None,
            timecode: None,
            file_size: 1000,
        }
    }

    fn item(p: &Project, media: MediaId, at: f64, len: f64, source_in: f64, stream: Stream) -> Item {
        Item {
            id: p.alloc(),
            name: "c".into(),
            start: secs(at),
            duration: secs(len),
            kind: ItemKind::Media { media, source_in: secs(source_in), speed: Speed::default(), stream },
            effects: p.intrinsic_effects(stream == Stream::Video, stream != Stream::Video),
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        }
    }

    #[test]
    fn split_points_everything_at_the_right_piece() {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let m = p.import_media(r"D:\Footage\Game.mov", info(20.0, &[1, 2]), None).unwrap();
        let (v1, a1) = (p.sequence(seq).unwrap().video_tracks[0].id, p.sequence(seq).unwrap().audio_tracks[0].id);
        let a = item(&p, m, 0.0, 2.0, 2.0, Stream::Video);
        let a_snd = item(&p, m, 0.0, 2.0, 2.0, Stream::Audio { index: 2 });
        let mut b = item(&p, m, 3.0, 1.0, 12.0, Stream::Video);
        if let ItemKind::Media { speed, .. } = &mut b.kind {
            speed.rate = 2.0;
        }
        let prompt = MattePrompt::object(m, TimeRange::new(secs(12.0), secs(13.0)), secs(12.5), vec![MattePoint { x: 0.5, y: 0.5, include: true }], None);
        b.effects[0].mask = Some(Mask { shapes: vec![MaskShape::matte(r"F:\Cache\Mattes\k1", prompt, MatteRefine::default())] });
        let mut c = item(&p, m, 5.0, 1.0, 10.0, Stream::Video);
        if let ItemKind::Media { speed, .. } = &mut c.kind {
            speed.remap = vec![RemapKey { t: Time::ZERO, source: secs(1.0), interp: Interp::Linear }, RemapKey { t: secs(1.0), source: secs(2.0), interp: Interp::Linear }];
        }
        let (ia, ib, ic) = (a.id, b.id, c.id);
        for (t, it) in [(v1, a), (a1, a_snd), (v1, b), (v1, c)] {
            p.place_item(seq, t, it, razor_core::ops::PlaceMode::Overwrite).unwrap();
        }
        p.create_subclip(m, TimeRange::new(secs(13.0), secs(13.5)), "Kept", None).unwrap();
        p.create_subclip(m, TimeRange::new(secs(18.5), secs(19.0)), "Gone", None).unwrap();
        for t in [2.5, 12.2, 17.0] {
            p.add_media_marker(m, secs(t), "k", MarkerKind::Standard, Label::None).unwrap();
        }
        let old = p.clone();
        let pieces = vec![
            PieceOut { need: TimeRange::new(secs(1.0), secs(5.0)), offset: secs(1.0), path: r"E:\New\Media\Game 1.mov".into(), info: info(4.0, &[1, 2]), name: "Game 1".into() },
            PieceOut { need: TimeRange::new(secs(10.5), secs(16.0)), offset: secs(10.5), path: r"E:\New\Media\Game 2.mov".into(), info: info(5.5, &[3, 4]), name: "Game 2".into() },
        ];
        let mut offsets = HashMap::new();
        split_media(&mut p, m, &pieces, &mut offsets);
        p.validate().unwrap();
        let s = p.sequence(seq).unwrap();
        let get = |id| s.item(id).unwrap();
        let m2 = p.media.iter().find(|x| x.name == "Game 2").unwrap().id;
        assert_eq!((get(ia).media(), get(ia).source_in()), (Some(m), Some(secs(1.0))));
        assert_eq!((get(ib).media(), get(ib).source_in()), (Some(m2), Some(secs(1.5))));
        // The remap clip's source in was before its piece: the difference moves into the keys.
        let ci = get(ic);
        assert_eq!(ci.source_in(), Some(Time::ZERO));
        assert_eq!(ci.speed().unwrap().remap.iter().map(|k| k.source).collect::<Vec<_>>(), vec![secs(0.5), secs(1.5)]);
        // Every clip still shows the same source moment, moved by its piece's start.
        for (id, off) in [(ia, 1.0), (ib, 10.5), (ic, 10.5)] {
            let (o, n) = (old.sequence(seq).unwrap().item(id).unwrap(), get(id));
            for l in [0.0, 0.3, 0.9] {
                assert_eq!(n.source_time(secs(l)).unwrap(), o.source_time(secs(l)).unwrap() - secs(off), "item {id} at {l}");
            }
        }
        let snd = s.audio_tracks[0].items[0].clone();
        assert!(matches!(snd.kind, ItemKind::Media { stream: Stream::Audio { index: 2 }, .. }));
        let pr = get(ib).effects[0].mask.as_ref().unwrap().shapes[0].matte_prompt.clone().unwrap();
        assert_eq!((pr.media, pr.source, pr.frame), (m2, TimeRange::new(secs(1.5), secs(2.5)), secs(2.0)));
        assert_eq!(p.subclips.len(), 1);
        assert_eq!((p.subclips[0].media, p.subclips[0].range), (m2, TimeRange::new(secs(2.5), secs(3.0))));
        assert_eq!(p.media(m).unwrap().markers.iter().map(|k| k.time).collect::<Vec<_>>(), vec![secs(1.5)]);
        assert_eq!(p.media(m2).unwrap().markers.iter().map(|k| k.time).collect::<Vec<_>>(), vec![secs(12.2) - secs(10.5)]);
        assert_eq!(offsets[&(seq, ib)], (m2, secs(10.5)));
        assert_eq!(p.media(m).unwrap().path, r"E:\New\Media\Game 1.mov");
    }

    #[test]
    fn sound_streams_follow_their_position() {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let m = p.import_media(r"D:\Footage\Two.mov", info(10.0, &[1, 2]), None).unwrap();
        let a2 = p.sequence(seq).unwrap().audio_tracks[1].id;
        let it = item(&p, m, 0.0, 2.0, 4.0, Stream::Audio { index: 2 });
        let id = p.place_item(seq, a2, it, razor_core::ops::PlaceMode::Overwrite).unwrap();
        let pieces = vec![PieceOut { need: TimeRange::new(secs(3.0), secs(7.0)), offset: secs(3.0), path: "x.mov".into(), info: info(4.0, &[5, 6]), name: "Two".into() }];
        split_media(&mut p, m, &pieces, &mut HashMap::new());
        assert!(matches!(p.sequence(seq).unwrap().item(id).unwrap().kind, ItemKind::Media { stream: Stream::Audio { index: 6 }, .. }));
        p.validate().unwrap();
    }

    #[test]
    fn matte_manifest_shifts() {
        let d = crate::fsops::tests::scratch("manifest");
        let f = d.join("manifest.json");
        std::fs::write(&f, r#"{"format":"razor-matte","version":1,"start":7056000000,"end":8467200000,"frame_times":[7056000000,7079520000],"media_path":"D:\\a.mov","rate":{"num":30,"den":1},"extra":5}"#).unwrap();
        patch_manifest(&f, secs(10.0), r"E:\New\Media\a 2.mov").unwrap();
        let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(j["start"].as_i64(), Some(0));
        assert_eq!(j["end"].as_i64(), Some(secs(2.0).0));
        assert_eq!(j["frame_times"][1].as_i64(), Some(23_520_000));
        assert_eq!((j["media_path"].as_str(), j["extra"].as_i64()), (Some(r"E:\New\Media\a 2.mov"), Some(5)));
    }

    #[test]
    fn trim_arguments_are_exact() {
        let m = MediaItem {
            id: MediaId(1),
            path: "a.mp4".into(),
            name: "a".into(),
            bin: None,
            info: info(20.0, &[1]),
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        };
        let piece = Probe { info: info(6.0, &[1]), format_start: Time::ZERO, format_name: "mov".into(), streams: vec![] };
        let a = trim_args(&m, &piece, TimeRange::new(secs(5.0), secs(7.0)), secs(4.0), Intermediate::ProRes422Hq, "in.mp4", Some("01:00:05:00"));
        let s = a.join(" ");
        // 1 s into the piece; video a quarter frame early so the frame at 1.0 is kept.
        assert!(s.contains("[0:0]trim=start=0.991667:end=2.991667"), "{s}");
        assert!(s.contains("[0:1]atrim=start=1.000000:end=3.000000"), "{s}");
        assert!(s.contains("prores_ks") && s.contains("-timecode 01:00:05:00") && s.ends_with("out.mov"), "{s}");
    }
}
