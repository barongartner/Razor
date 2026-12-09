//! Exports on the render helper (the default: Baron wants encodes off his PC).
//!
//! `export_on_helper` takes a project and an `ExportSpec` and:
//! 1. Works out which media the range actually uses, and which source span of each.
//! 2. Trims big files down to the used span (stream copy, no re-encode, cached in
//!    `F:\Space\Razor\Exports\Staging`) when that saves a lot, and shifts the project copy's
//!    source times to match. Small or mostly-used files go as they are.
//! 3. Sends each file once into the helper's media cache (`~/razor/media/export/<key>/`), keyed by path,
//!    size, modification time and trimmed span, so re-exports send nothing.
//! 4. Writes `project.razorproj` (paths pointing at the cache) and `job.json` (`job::ExportJob`)
//!    into `~/razor/jobs/<name>/`.
//! 5. Runs `flock ~/razor-helper.lock razor-cli export job.json` detached (a dropped connection
//!    doesn't kill it), streams its `RAZOR-EVENT` progress lines back, and kills it on cancel.
//! 6. Copies the output (and any sidecars) back, checks the size, probes it locally, and
//!    deletes the job folder. The helper's own report (with its frame-by-frame PSNR check
//!    against its renderer) comes back in the `ExportReport`, and its `times` gets this
//!    side's upload, lock wait, download and local check seconds added to the helper's
//!    render, encode and verify seconds.

use crate::export::{CancelToken, ExportReport, Progress, ProgressMeter, Stage};
use crate::ff::{self, InputCtx, OutputCtx, Packet, check};
use crate::job::{ExportJob, HelperEvent, PathRemap, parse_event, progress_from};
use crate::sequence::{self, ExportSpec};
use crate::timing::{self, Timing};
use crate::verify::{self, Expected};
use anyhow::{Context, Result, anyhow, bail};
use ffmpeg_next::ffi::*;
use razor_core::{ItemKind, MediaId, Project, SequenceId, Stream, Time, TimeRange, Value};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::raw::c_int;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrimPolicy {
    pub enabled: bool,
    /// Extra source time kept on both sides of the used span.
    pub handle_secs: f64,
    /// Only trim when the trimmed span is under this fraction of the file.
    pub max_fraction: f64,
    /// Only trim files at least this big.
    pub min_bytes: u64,
}

impl Default for TrimPolicy {
    fn default() -> Self {
        TrimPolicy { enabled: true, handle_secs: 1.0, max_fraction: 0.6, min_bytes: 50 << 20 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HelperConfig {
    pub host: String,
    pub user: String,
    pub key: PathBuf,
    /// ssh.exe. Git's OpenSSH (10.x) is needed: the helper only allows post-quantum key exchange,
    /// which Windows' own OpenSSH 9.5 doesn't have.
    pub ssh: PathBuf,
    /// Helper folder for jobs and the media cache, relative to its home.
    pub root: String,
    /// razor-cli on the helper (relative to home or absolute).
    pub cli: String,
    /// Lock file every helper job takes (relative to home).
    pub lock: String,
    /// Local folder for trimmed media.
    pub staging: PathBuf,
    pub trim: TrimPolicy,
    /// Drop cached media the helper hasn't used for this many days.
    pub cache_days: u32,
}

impl Default for HelperConfig {
    fn default() -> Self {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        let git_ssh = PathBuf::from(r"C:\Program Files\Git\usr\bin\ssh.exe");
        let mut c = HelperConfig {
            host: "10.0.0.9".into(),
            user: "baron".into(),
            key: home.join(".ssh").join("render_helper"),
            ssh: if git_ssh.exists() { git_ssh } else { PathBuf::from("ssh") },
            root: "razor".into(),
            cli: "razor/bin/razor-cli".into(),
            lock: "razor-helper.lock".into(),
            staging: PathBuf::from(r"F:\Space\Razor\Exports\Staging"),
            trim: TrimPolicy::default(),
            cache_days: 14,
        };
        // helper.sh keeps the helper's current address here (it re-finds it by MAC on DHCP changes).
        if let Ok(conf) = std::fs::read_to_string(r"F:\Space\Render Helper\helper.conf") {
            for line in conf.lines() {
                if let Some(v) = line.strip_prefix("HOST=") {
                    c.host = v.trim().into();
                }
                if let Some(v) = line.strip_prefix("USER_NAME=") {
                    c.user = v.trim().into();
                }
            }
        }
        if let Some(h) = razor_core::helper::helper_host_override() {
            c.host = h;
        }
        c
    }
}

impl HelperConfig {
    fn ssh(&self) -> Command {
        let mut c = Command::new(&self.ssh);
        c.arg("-i").arg(&self.key);
        for o in [
            "BatchMode=yes",
            "ConnectTimeout=8",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=4",
            "StrictHostKeyChecking=accept-new",
            "KexAlgorithms=mlkem768x25519-sha256,sntrup761x25519-sha512",
        ] {
            c.arg("-o").arg(o);
        }
        c.arg(format!("{}@{}", self.user, self.host));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: no console flashing up from the UI.
            c.creation_flags(0x0800_0000);
        }
        c
    }

    /// Run a bash script on the helper (sent on stdin, so nothing needs quoting). Returns stdout.
    pub fn run(&self, script: &str) -> Result<String> {
        let mut child = self.ssh().arg("bash -s").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("starting ssh")?;
        child.stdin.take().unwrap().write_all(script.as_bytes())?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!("helper command failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Is the helper up?
    pub fn ping(&self) -> bool {
        self.run("echo ok").map(|s| s.trim() == "ok").unwrap_or(false)
    }
}

/// Shell-quote for bash.
fn sh(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn fnv(bytes: &[u8], mut h: u64) -> u64 {
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Cache key for a file (and the span it was trimmed to).
pub fn media_key(path: &Path, span: Option<TimeRange>) -> Result<String> {
    let md = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    let mut h = fnv(path.to_string_lossy().to_lowercase().as_bytes(), 0xcbf29ce484222325);
    h = fnv(&md.len().to_le_bytes(), h);
    h = fnv(&mtime.to_le_bytes(), h);
    if let Some(s) = span {
        h = fnv(&s.start.0.to_le_bytes(), h);
        h = fnv(&s.end.0.to_le_bytes(), h);
    }
    Ok(format!("{h:016x}"))
}

// ---------------------------------------------------------------- what the export uses

/// What a range of a sequence touches.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    /// Source span (source time, transition handles included) of each media file used.
    pub media: BTreeMap<MediaId, TimeRange>,
    /// Time ranges of each sequence that show up (the exported one and nested ones).
    pub sequences: BTreeMap<SequenceId, Vec<TimeRange>>,
}

/// Source spans each media item is used for in `range` of `seq`, nested sequences and multicam
/// clips included (every angle of a multicam clip, since razor-cli checks them all).
pub fn used_media(project: &Project, seq: SequenceId, range: TimeRange) -> BTreeMap<MediaId, TimeRange> {
    usage(project, seq, range).media
}

pub fn usage(project: &Project, seq: SequenceId, range: TimeRange) -> Usage {
    let mut u = Usage::default();
    walk(project, seq, range, 0, &mut u);
    u
}

fn add(out: &mut BTreeMap<MediaId, TimeRange>, m: MediaId, a: Time, b: Time) {
    let (lo, hi) = (a.min(b), a.max(b));
    let e = out.entry(m).or_insert(TimeRange::new(lo, hi));
    e.start = e.start.min(lo);
    e.end = e.end.max(hi);
}

/// An item's timeline range including the transition handles on its edges.
fn extended_range(track: &razor_core::Track, item: &razor_core::Item) -> TimeRange {
    let mut r = item.range();
    for x in &track.transitions {
        let xr = x.range();
        if x.at == item.start || x.at == item.end() {
            r.start = r.start.min(xr.start);
            r.end = r.end.max(xr.end);
        }
    }
    r
}

fn walk(p: &Project, seq: SequenceId, range: TimeRange, depth: u32, u: &mut Usage) {
    if depth > 8 {
        return;
    }
    let Some(s) = p.sequence(seq) else { return };
    u.sequences.entry(seq).or_default().push(range);
    for track in s.video_tracks.iter().filter(|t| !t.hidden).chain(s.audio_tracks.iter()) {
        for item in track.items.iter().filter(|i| i.enabled) {
            let Some(used) = extended_range(track, item).intersect(range) else { continue };
            let (la, lb) = (used.start - item.start, used.end - item.start);
            // Sample the mapping at both ends and every remap key in between.
            let mut locals = vec![la, lb];
            if let Some(sp) = item.speed() {
                locals.extend(sp.remap.iter().map(|k| k.t).filter(|t| *t > la && *t < lb));
            }
            match &item.kind {
                ItemKind::Media { media, .. } => {
                    for l in &locals {
                        if let Some(t) = item.source_time(*l) {
                            add(&mut u.media, *media, t, t);
                        }
                    }
                }
                ItemKind::Nested { sequence, .. } => {
                    let ts: Vec<Time> = locals.iter().filter_map(|l| item.source_time(*l)).collect();
                    if let (Some(a), Some(b)) = (ts.iter().min(), ts.iter().max()) {
                        walk(p, *sequence, TimeRange::new(*a, *b + Time(1)), depth + 1, u);
                    }
                }
                ItemKind::Multicam { multicam, source_in, .. } => {
                    if let Some(mc) = p.multicam(*multicam) {
                        for ang in &mc.angles {
                            add(&mut u.media, ang.media, *source_in + la + ang.offset, *source_in + lb + ang.offset);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Drop everything from the project copy that can't show up in the export: items outside the
/// used ranges, disabled items, items on hidden video tracks, sequences that aren't used. Then
/// every media file the copy references is one that gets shipped.
pub fn prune(p: &mut Project, u: &Usage) {
    p.sequences.retain(|s| u.sequences.contains_key(&s.id));
    for s in &mut p.sequences {
        let ranges = &u.sequences[&s.id];
        let nv = s.video_tracks.len();
        for (ti, track) in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()).enumerate() {
            if ti < nv && track.hidden {
                track.items.clear();
                track.transitions.clear();
                continue;
            }
            let keep: Vec<bool> = track.items.iter().map(|i| i.enabled && ranges.iter().any(|r| extended_range(track, i).overlaps(*r))).collect();
            let mut k = keep.iter();
            track.items.retain(|_| *k.next().unwrap());
        }
    }
    let used: std::collections::BTreeSet<_> = p.sequences.iter().flat_map(|s| s.items()).filter_map(|i| match &i.kind {
        ItemKind::Multicam { multicam, .. } => Some(*multicam),
        _ => None,
    }).collect();
    p.multicams.retain(|m| used.contains(&m.id));
    p.media.retain(|m| u.media.contains_key(&m.id));
}
/// Every file path an effect parameter points at (LUTs, images), per project.
fn path_params(p: &mut Project, mut f: impl FnMut(&mut String)) {
    let visit = |e: &mut razor_core::EffectInstance, f: &mut dyn FnMut(&mut String)| {
        for param in e.params.values_mut() {
            if let Value::Path(s) = &mut param.value {
                if !s.is_empty() {
                    f(s);
                }
            }
            for k in &mut param.keys {
                if let Value::Path(s) = &mut k.v {
                    if !s.is_empty() {
                        f(s);
                    }
                }
            }
        }
    };
    for s in &mut p.sequences {
        for e in &mut s.master_effects {
            visit(e, &mut f);
        }
        for t in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()) {
            for e in &mut t.effects {
                visit(e, &mut f);
            }
            for i in &mut t.items {
                for e in &mut i.effects {
                    visit(e, &mut f);
                }
                if let ItemKind::Generator(e) = &mut i.kind {
                    visit(e, &mut f);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- trimming

#[derive(Clone, Debug, PartialEq)]
pub struct Trimmed {
    pub path: PathBuf,
    /// Original source time at the trimmed file's time 0.
    pub shift: Time,
    pub duration: Time,
    /// Original stream index -> trimmed stream index.
    pub streams: BTreeMap<u32, u32>,
}

fn start_secs(input: &InputCtx) -> f64 {
    let s = unsafe { (*input.0).start_time };
    if s == AV_NOPTS_VALUE { 0.0 } else { s as f64 / AV_TIME_BASE as f64 }
}

/// Stream-copy `span` (plus whatever the GOP structure needs) of `src` into a MOV at `dst`.
/// Keeps video and audio streams, starts on the keyframe at or before the span, and measures
/// the exact time shift from the written file instead of trusting the arithmetic.
pub fn trim_media(src: &Path, span: TimeRange, dst: &Path) -> Result<Trimmed> {
    ff::init();
    let mut input = InputCtx::open(src)?;
    if start_secs(&input).abs() > 1e-6 {
        bail!("{} doesn't start at 0", src.display());
    }
    let v = input.first(AVMediaType::AVMEDIA_TYPE_VIDEO).ok_or_else(|| anyhow!("no video"))?;
    let tmp = dst.with_extension("part.mov");
    let mut out = OutputCtx::open("mov", &tmp)?;
    let mut map: BTreeMap<u32, u32> = BTreeMap::new();
    let mut tbs: HashMap<usize, (AVRational, AVRational)> = HashMap::new();
    for i in 0..input.nb_streams() {
        let par = input.params(i);
        if !matches!(par.codec_type, AVMediaType::AVMEDIA_TYPE_VIDEO | AVMediaType::AVMEDIA_TYPE_AUDIO) {
            continue;
        }
        if input.stream(i).disposition & AV_DISPOSITION_ATTACHED_PIC as c_int != 0 {
            continue;
        }
        let st = unsafe { avformat_new_stream(out.0, std::ptr::null()) };
        if st.is_null() {
            bail!("adding a stream");
        }
        unsafe {
            check(avcodec_parameters_copy((*st).codecpar, par), "copying stream parameters")?;
            (*(*st).codecpar).codec_tag = 0;
            (*st).time_base = input.stream(i).time_base;
            map.insert(i as u32, (*st).index as u32);
        }
    }
    // Keep the video's side data (iPhone rotation lives there).
    unsafe {
        let src_par = input.params(v) as *const AVCodecParameters;
        let dst_par = out.stream(map[&(v as u32)] as usize).codecpar;
        for k in 0..(*src_par).nb_coded_side_data {
            let sd = &*(*src_par).coded_side_data.add(k as usize);
            let p = av_packet_side_data_new(&mut (*dst_par).coded_side_data, &mut (*dst_par).nb_coded_side_data, sd.type_, sd.size, 0);
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(sd.data, (*p).data, sd.size);
            }
        }
    }
    out.open_io(&tmp)?;
    check(unsafe { avformat_write_header(out.0, std::ptr::null_mut()) }, "writing the trimmed header")?;
    for (&i, &o) in &map {
        tbs.insert(i as usize, (input.stream(i as usize).time_base, out.stream(o as usize).time_base));
    }
    let vtb = input.stream(v).time_base;
    let to_ts = |t: Time, tb: AVRational| ((t.secs() * tb.den as f64) / tb.num as f64).round() as i64;
    unsafe {
        check(av_seek_frame(input.0, v as c_int, to_ts(span.start, vtb), AVSEEK_FLAG_BACKWARD as c_int), "seeking")?;
    }
    let mut pkt = Packet::new();
    let mut kf: Option<i64> = None;
    let end_v = to_ts(span.end, vtb);
    let mut done_v = false;
    loop {
        if !input.read(&mut pkt)? {
            break;
        }
        let i = unsafe { (*pkt.0).stream_index } as usize;
        let Some(&o) = map.get(&(i as u32)) else { continue };
        let (itb, otb) = tbs[&i];
        let p = unsafe { &mut *pkt.0 };
        if kf.is_none() {
            if i != v || p.flags & AV_PKT_FLAG_KEY as c_int == 0 || p.pts == AV_NOPTS_VALUE {
                continue;
            }
            kf = Some(p.pts);
        }
        let k = kf.unwrap();
        let off = unsafe { av_rescale_q(k, vtb, itb) };
        if i == v {
            if p.dts != AV_NOPTS_VALUE && p.dts > end_v + to_ts(Time::from_secs(1.0), vtb) {
                done_v = true;
            }
            if done_v {
                continue;
            }
        } else if p.pts != AV_NOPTS_VALUE && p.pts > unsafe { av_rescale_q(end_v, vtb, itb) } + to_ts(Time::from_secs(1.0), itb) {
            if done_v {
                break;
            }
            continue;
        }
        if p.pts != AV_NOPTS_VALUE && p.pts < off {
            continue;
        }
        if p.pts != AV_NOPTS_VALUE {
            p.pts -= off;
        }
        if p.dts != AV_NOPTS_VALUE {
            p.dts -= off;
        }
        p.stream_index = o as c_int;
        p.pos = -1;
        unsafe {
            av_packet_rescale_ts(pkt.0, itb, otb);
            check(av_interleaved_write_frame(out.0, pkt.0), "writing the trimmed file")?;
        }
    }
    check(unsafe { av_write_trailer(out.0) }, "finishing the trimmed file")?;
    drop(out);
    let k = kf.ok_or_else(|| anyhow!("no keyframe before the used span"))?;
    // Measure: where is the first keyframe in each file, from each file's start?
    let orig_secs = k as f64 * vtb.num as f64 / vtb.den as f64 - start_secs(&input);
    let check_in = InputCtx::open(&tmp)?;
    let nv = check_in.first(AVMediaType::AVMEDIA_TYPE_VIDEO).ok_or_else(|| anyhow!("trimmed file lost its video"))?;
    let mut first: Option<f64> = None;
    {
        let mut ci = check_in;
        if start_secs(&ci).abs() > 1e-6 {
            bail!("the trimmed file doesn't start at 0");
        }
        let ntb = ci.stream(nv).time_base;
        while ci.read(&mut pkt)? {
            let p = unsafe { &*pkt.0 };
            if p.stream_index as usize == nv && p.flags & AV_PKT_FLAG_KEY as c_int != 0 && p.pts != AV_NOPTS_VALUE {
                first = Some(p.pts as f64 * ntb.num as f64 / ntb.den as f64 - start_secs(&ci));
                break;
            }
        }
    }
    let new_secs = first.ok_or_else(|| anyhow!("the trimmed file has no keyframe"))?;
    let shift = Time::from_secs(orig_secs - new_secs);
    let probe = verify::probe(&tmp)?;
    let duration = Time::from_secs(probe.video().map(|s| s.duration_secs).unwrap_or(0.0));
    std::fs::rename(&tmp, dst)?;
    Ok(Trimmed { path: dst.to_path_buf(), shift, duration, streams: map })
}

// ---------------------------------------------------------------- the runner

struct Upload {
    local: PathBuf,
    /// Relative to the helper root: `media/export/<key>/<name>`.
    remote: String,
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "media".into())
}

fn job_name(project: &Project) -> String {
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let clean: String = project.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).take(32).collect();
    format!("{clean}-{ts}")
}

#[derive(Serialize, Deserialize)]
struct TrimMeta {
    shift: Time,
    duration: Time,
    streams: BTreeMap<u32, u32>,
}

/// The project copy, path rules and files for one helper job.
struct Prepared {
    project: Project,
    remap: Vec<(String, String)>,
    uploads: Vec<Upload>,
    notes: Vec<String>,
}

/// Plan the files and the project copy for the helper. `remote_root` is the absolute helper
/// folder (`/home/baron/razor`).
fn prepare(cfg: &HelperConfig, project: &Project, seq: SequenceId, range: TimeRange, remote_root: &str) -> Result<Prepared> {
    let mut copy = project.clone();
    let mut notes = Vec::new();
    let mut uploads: Vec<Upload> = Vec::new();
    let mut remap: Vec<(String, String)> = Vec::new();
    let usage = usage(project, seq, range);
    prune(&mut copy, &usage);
    let handle = Time::from_secs(cfg.trim.handle_secs);
    for (id, span) in &usage.media {
        let m = project.media(*id).ok_or_else(|| anyhow!("media {id} missing from the project"))?;
        let local = PathBuf::from(&m.path);
        if !local.exists() {
            bail!("{} is offline ({})", m.name, m.path);
        }
        let size = std::fs::metadata(&local)?.len();
        let dur = m.info.duration;
        let want = TimeRange::new((span.start - handle).max(Time::ZERO), (span.end + handle).min(dur.max(span.end)));
        let worth = cfg.trim.enabled
            && m.info.video.is_some()
            && size >= cfg.trim.min_bytes
            && dur < Time::MAX
            && dur.0 > 0
            && (want.duration().0 as f64) < dur.0 as f64 * cfg.trim.max_fraction;
        let mut sent = local.clone();
        let mut key_span = None;
        if worth {
            let key = media_key(&local, Some(want))?;
            let stem = local.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Media".into());
            let dst = cfg.staging.join(format!("{stem} {key}.mov"));
            std::fs::create_dir_all(&cfg.staging)?;
            // A staged copy from an earlier export is reused with its measured shift.
            let meta = dst.with_extension("json");
            let cached = std::fs::read_to_string(&meta).ok().and_then(|s| serde_json::from_str::<TrimMeta>(&s).ok()).filter(|_| dst.exists());
            let trimmed = match cached {
                Some(c) => Ok(Trimmed { path: dst.clone(), shift: c.shift, duration: c.duration, streams: c.streams }),
                None => trim_media(&local, want, &dst).inspect(|t| {
                    let m = TrimMeta { shift: t.shift, duration: t.duration, streams: t.streams.clone() };
                    let _ = std::fs::write(&meta, serde_json::to_string(&m).unwrap_or_default());
                }),
            };
            match trimmed {
                Ok(t) => {
                    apply_trim(&mut copy, *id, &t);
                    sent = t.path;
                    key_span = Some(want);
                }
                Err(e) => notes.push(format!("{}: sent whole ({e:#})", m.name)),
            }
        }
        let key = media_key(&local, key_span)?;
        let rel = format!("media/export/{key}/{}", file_name(&sent));
        let abs = format!("{remote_root}/{rel}");
        remap.push((m.path.clone(), abs.clone()));
        copy.media_mut(*id).unwrap().path = abs;
        uploads.push(Upload { local: sent, remote: rel });
    }
    // Files effects point at (LUTs, images).
    let mut extra: Vec<(String, String)> = Vec::new();
    path_params(&mut copy, |s| {
        let local = PathBuf::from(&*s);
        if local.exists() {
            if let Ok(key) = media_key(&local, None) {
                let rel = format!("media/export/{key}/{}", file_name(&local));
                extra.push((s.clone(), rel.clone()));
                *s = format!("{remote_root}/{rel}");
            }
        }
    });
    for (l, r) in extra {
        if !uploads.iter().any(|u| u.remote == r) {
            remap.push((l.clone(), format!("{remote_root}/{r}")));
            uploads.push(Upload { local: PathBuf::from(l), remote: r });
        }
    }
    // Proxies and analysis caches aren't shipped: exports render from originals.
    for m in &mut copy.media {
        m.proxy = None;
    }
    Ok(Prepared { project: copy, remap, uploads, notes })
}
/// Shift everything that reads `media` so it reads the trimmed file the same way.
fn apply_trim(p: &mut Project, media: MediaId, t: &Trimmed) {
    if let Some(m) = p.media_mut(media) {
        m.info.duration = t.duration;
        if let Some(v) = &mut m.info.video {
            v.stream_index = t.streams.get(&v.stream_index).copied().unwrap_or(v.stream_index);
        }
        for a in &mut m.info.audio {
            a.stream_index = t.streams.get(&a.stream_index).copied().unwrap_or(a.stream_index);
        }
    }
    for s in &mut p.sequences {
        for track in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()) {
            for item in &mut track.items {
                if let ItemKind::Media { media: m, source_in, stream, .. } = &mut item.kind {
                    if *m == media {
                        *source_in -= t.shift;
                        if let Stream::Audio { index } = stream {
                            *index = t.streams.get(index).copied().unwrap_or(*index);
                        }
                    }
                }
            }
        }
    }
    for mc in &mut p.multicams {
        for a in &mut mc.angles {
            if a.media == media {
                a.offset -= t.shift;
            }
        }
    }
}

fn upload(cfg: &HelperConfig, up: &Upload, cancel: &CancelToken, meter: &mut ProgressMeter, done: &mut u64, progress: &mut dyn FnMut(&Progress)) -> Result<()> {
    let dir = up.remote.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let root = &cfg.root;
    let cmd = format!(
        "mkdir -p \"$HOME\"/{r}/{d} && cat > \"$HOME\"/{r}/{p}.part && mv \"$HOME\"/{r}/{p}.part \"$HOME\"/{r}/{p}",
        r = sh(root),
        d = sh(dir),
        p = sh(&up.remote)
    );
    let mut child = cfg.ssh().arg(cmd).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let mut f = std::fs::File::open(&up.local).with_context(|| format!("opening {}", up.local.display()))?;
    let mut pipe_in = child.stdin.take().unwrap();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            bail!("cancelled");
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        pipe_in.write_all(&buf[..n]).context("sending media to the helper")?;
        *done += n as u64;
        meter.tick(*done, false, progress);
    }
    drop(pipe_in);
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("upload of {} failed: {}", up.local.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

fn download(cfg: &HelperConfig, remote: &str, local: &Path, cancel: &CancelToken, meter: &mut ProgressMeter, progress: &mut dyn FnMut(&Progress)) -> Result<u64> {
    let size: u64 = cfg.run(&format!("stat -c %s \"$HOME\"/{}", sh(remote)))?.trim().parse().context("reading the output size")?;
    meter.total = size;
    let tmp = local.with_extension("download.part");
    let mut child = cfg.ssh().arg(format!("cat \"$HOME\"/{}", sh(remote))).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut out = std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    let mut src = child.stdout.take().unwrap();
    let mut buf = vec![0u8; 1 << 20];
    let mut got = 0u64;
    loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            drop(out);
            let _ = std::fs::remove_file(&tmp);
            bail!("cancelled");
        }
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        got += n as u64;
        meter.tick(got, false, progress);
    }
    drop(out);
    let status = child.wait()?;
    if !status.success() || got != size {
        let _ = std::fs::remove_file(&tmp);
        bail!("copying {remote} back failed ({got} of {size} bytes)");
    }
    if local.exists() {
        std::fs::remove_file(local)?;
    }
    std::fs::rename(&tmp, local)?;
    Ok(size)
}

/// Deletes a helper job folder when dropped.
struct RemoteDir<'a> {
    cfg: &'a HelperConfig,
    dir: String,
}

impl Drop for RemoteDir<'_> {
    fn drop(&mut self) {
        let _ = self.cfg.run(&format!("rm -rf \"$HOME\"/{}", sh(&self.dir)));
    }
}

/// Copy many small files (PNG sequence frames, SRT sidecars) back in one connection: the helper
/// prints each file's size on a line, then its bytes.
fn download_many(cfg: &HelperConfig, jobdir: &str, names: &[String], out_dir: &Path, cancel: &CancelToken, progress: &mut dyn FnMut(&Progress)) -> Result<Vec<String>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let mut script = format!("cd \"$HOME\"/{} || exit 1\n", sh(jobdir));
    for n in names {
        script.push_str(&format!("stat -c %s {f} && cat {f}\n", f = sh(n)));
    }
    let mut child = cfg.ssh().arg("bash -s").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut pipe_in = child.stdin.take().unwrap();
    std::thread::spawn(move || {
        let _ = pipe_in.write_all(script.as_bytes());
    });
    let mut r = BufReader::new(child.stdout.take().unwrap());
    let mut meter = ProgressMeter::new(Stage::Downloading, names.len() as u64);
    let mut out = Vec::with_capacity(names.len());
    let mut buf = Vec::new();
    for (i, n) in names.iter().enumerate() {
        if cancel.is_cancelled() {
            let _ = child.kill();
            bail!("cancelled");
        }
        let mut line = String::new();
        r.read_line(&mut line)?;
        let size: usize = line.trim().parse().with_context(|| format!("copying {n} back: no size"))?;
        buf.resize(size, 0);
        r.read_exact(&mut buf).with_context(|| format!("copying {n} back"))?;
        let local = out_dir.join(n);
        std::fs::write(&local, &buf)?;
        out.push(local.to_string_lossy().into_owned());
        meter.tick(i as u64 + 1, false, progress);
    }
    let _ = child.wait();
    Ok(out)
}

/// Export `spec` on the render helper and bring the file back to `spec.output`.
pub fn export_on_helper(cfg: &HelperConfig, project: &Project, spec: &ExportSpec, cancel: &CancelToken, progress: &mut dyn FnMut(&Progress)) -> Result<ExportReport> {
    let started = std::time::Instant::now();
    progress(&ProgressMeter::new(Stage::Preparing, 0).at(0));
    let (seq, req) = sequence::resolve(project, spec)?;
    if !cfg.ping() {
        bail!("the render helper ({}) isn't answering", cfg.host);
    }
    let home = cfg.run("echo \"$HOME\"")?.trim().to_string();
    if !home.starts_with('/') {
        bail!("the helper's home folder looks wrong: {home:?}");
    }
    let root = &cfg.root;
    let remote_root = format!("{home}/{root}");
    let Prepared { project: copy, remap, uploads, notes } = prepare(cfg, project, seq, req.range, &remote_root)?;
    // razor-cli refuses a job when any file `media_used` lists is missing, so the pruned copy
    // must reference exactly what gets uploaded.
    for m in copy.media_used(seq) {
        let path = copy.media(m).map(|x| x.path.clone()).unwrap_or_default();
        if !uploads.iter().any(|u| path.ends_with(&u.remote)) {
            bail!("internal: the helper copy uses {m} ({path}) but it isn't being sent");
        }
    }
    let name = job_name(project);
    let jobdir = format!("{root}/jobs/{name}");
    let jobdir_abs = format!("{home}/{jobdir}");
    // However this ends (done, failed, cancelled), the job folder goes; media stays cached.
    let cleanup = RemoteDir { cfg, dir: jobdir.clone() };
    // Prune export's own media cache (other tools keep folders in ~/razor/media too), then
    // find out what the helper already has.
    let mut check_script = format!(
        "mkdir -p \"$HOME\"/{r}/media/export \"$HOME\"/{j}\nfind \"$HOME\"/{r}/media/export -mindepth 1 -maxdepth 1 -type d -mtime +{d} -exec rm -rf {{}} + 2>/dev/null || true\n",
        r = sh(root),
        j = sh(&jobdir),
        d = cfg.cache_days
    );
    for u in &uploads {
        let size = std::fs::metadata(&u.local)?.len();
        check_script.push_str(&format!(
            "f=\"$HOME\"/{r}/{p}; if [ \"$(stat -c %s \"$f\" 2>/dev/null)\" = {size} ]; then touch \"$(dirname \"$f\")\"; echo have; else echo need; fi\n",
            r = sh(root),
            p = sh(&u.remote)
        ));
    }
    let have: Vec<bool> = cfg.run(&check_script)?.lines().map(|l| l.trim() == "have").collect();
    let need: Vec<&Upload> = uploads.iter().zip(have.iter().chain(std::iter::repeat(&false))).filter(|(_, h)| !**h).map(|(u, _)| u).collect();
    let total: u64 = need.iter().map(|u| std::fs::metadata(&u.local).map(|m| m.len()).unwrap_or(0)).sum();
    let mut meter = ProgressMeter::new(Stage::Uploading, total);
    let mut sent = 0u64;
    let t_upload = std::time::Instant::now();
    for u in &need {
        upload(cfg, u, cancel, &mut meter, &mut sent, progress)?;
    }
    meter.tick(sent, true, progress);
    let upload_secs = t_upload.elapsed().as_secs_f64();

    // Job files.
    let out_name = file_name(&req.output);
    let mut job = ExportJob::new(&name, format!("{jobdir_abs}/project.razorproj"), &req.preset, format!("{jobdir_abs}/{out_name}"));
    job.job.sequence = Some(seq.to_string());
    job.job.remap = PathRemap(remap);
    job.set_range(req.range);
    job.verify = req.verify.clone();
    job.captions = spec.captions;
    let files = [("project.razorproj", copy.to_json()), ("job.json", serde_json::to_string_pretty(&job)?)];
    for (f, body) in files {
        let mut child = cfg.ssh().arg(format!("cat > \"$HOME\"/{}/{}", sh(&jobdir), f)).stdin(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        child.stdin.take().unwrap().write_all(body.as_bytes())?;
        let o = child.wait_with_output()?;
        if !o.status.success() {
            bail!("writing {f} on the helper: {}", String::from_utf8_lossy(&o.stderr).trim());
        }
    }

    // Run detached under the lock, then follow its log.
    let cli = if cfg.cli.starts_with('/') { sh(&cfg.cli) } else { format!("\"$HOME\"/{}", sh(&cfg.cli)) };
    let start = format!(
        "cd \"$HOME\"/{j} && rm -f .exit .log && {{ setsid nohup bash -c 'echo RAZOR-WAITING; flock \"$HOME\"/{lock} {cli} export job.json; echo $? > .exit' > .log 2>&1 < /dev/null & echo $! > .pid; }}",
        j = sh(&jobdir),
        lock = sh(&cfg.lock).replace('\'', ""),
        cli = cli.replace('\'', ""),
    );
    cfg.run(&start)?;
    let follow = format!(
        "cd \"$HOME\"/{j} && tail -n +1 -F .log --pid=$(cat .pid) 2>/dev/null; while kill -0 $(cat .pid) 2>/dev/null; do sleep 1; done; echo RAZOR-EXIT $(cat .exit 2>/dev/null || echo 1)",
        j = sh(&jobdir)
    );
    let mut child = cfg.ssh().arg(follow).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let pipe_out = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(pipe_out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut report: Option<ExportReport> = None;
    let mut warnings: Vec<String> = Vec::new();
    let mut error: Option<String> = None;
    let mut exit: Option<i32> = None;
    let mut log_tail: Vec<String> = Vec::new();
    // Until razor-cli prints its first event it is queued on the lock (or starting up).
    let t_wait = std::time::Instant::now();
    let mut wait_secs: Option<f64> = None;
    progress(&ProgressMeter::new(Stage::Waiting, 0).at(0));
    loop {
        if cancel.is_cancelled() {
            let _ = cfg.run(&format!("cd \"$HOME\"/{} && kill -- -$(cat .pid) 2>/dev/null; kill $(cat .pid) 2>/dev/null; true", sh(&jobdir)));
            let _ = child.kill();
            bail!("cancelled");
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                if let Some(ev) = parse_event(&line) {
                    wait_secs.get_or_insert_with(|| t_wait.elapsed().as_secs_f64());
                    match ev {
                        HelperEvent::Progress { stage, done, total, fps, eta_s } => progress(&progress_from(&stage, done, total, fps, eta_s)),
                        HelperEvent::Done { elapsed_s, output, detail } => {
                            // razor-cli puts razor-export's ExportReport in `detail`.
                            report = Some(serde_json::from_value::<ExportReport>(detail).unwrap_or_else(|_| ExportReport {
                                output: output.unwrap_or_default(),
                                elapsed_secs: elapsed_s,
                                ..Default::default()
                            }));
                        }
                        HelperEvent::Error { kind, message } => error = Some(format!("{kind}: {message}")),
                        HelperEvent::Warn { message } => warnings.push(message),
                        HelperEvent::Gpu { name, backend, .. } => warnings.push(format!("helper GPU: {name} ({backend})")),
                        _ => {}
                    }
                } else if let Some(code) = line.strip_prefix("RAZOR-EXIT ") {
                    exit = code.trim().parse().ok();
                } else if line.trim() != "RAZOR-WAITING" {
                    log_tail.push(line);
                    if log_tail.len() > 40 {
                        log_tail.remove(0);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = child.wait();
    let _ = reader.join();
    let Some(mut report) = report else {
        let why = error.unwrap_or_else(|| format!("razor-cli exited with {:?} without a report. Log tail:\n{}", exit, log_tail.join("\n")));
        bail!("helper export failed: {why}");
    };
    if exit != Some(0) {
        bail!("helper export exited with {:?}: {}", exit, error.unwrap_or_default());
    }

    // Bring the file (and sidecars) back.
    let t_download = std::time::Instant::now();
    let mut meter = ProgressMeter::new(Stage::Downloading, 0);
    if let Some(dir) = req.output.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if req.preset.container != crate::preset::Container::PngSequence {
        let remote_out = format!("{jobdir}/{out_name}");
        download(cfg, &remote_out, &req.output, cancel, &mut meter, progress)?;
    }
    let names: Vec<String> = report
        .files
        .iter()
        .map(|f| f.replace('\\', "/").rsplit('/').next().unwrap_or("").to_string())
        .filter(|n| !n.is_empty())
        .collect();
    let out_dir = req.output.parent().map(Path::to_path_buf).unwrap_or_default();
    let local_files = download_many(cfg, &jobdir, &names, &out_dir, cancel, progress)?;
    let download_secs = t_download.elapsed().as_secs_f64();
    drop(cleanup);
    let t_verify = std::time::Instant::now();

    // Don't trust the copy: probe it here against what it should be.
    let mut verify_meter = ProgressMeter::new(Stage::Verifying, 1);
    verify_meter.tick(0, true, progress);
    if !req.preset.container.is_image() {
        let (geom, rate) = match timing::output_layout(&req.preset, &req.source) {
            Some((g, r)) => (Some(g), r),
            None => (None, req.source.rate),
        };
        let sr = req.preset.audio.as_ref().map(|a| a.output_rate(req.source.sample_rate)).unwrap_or(req.source.sample_rate);
        let t = Timing::new(req.range, rate, sr, geom.is_some());
        let exp = Expected {
            container: req.preset.container,
            geom,
            rate,
            timing: t,
            has_audio: report.samples > 0,
            channels: req.preset.audio.as_ref().and_then(|a| a.channels).unwrap_or(req.source.channels),
            sample_rate: sr,
        };
        let local_check = verify::verify(&req.output, &exp, None, &req.verify.clone().unwrap_or_default())?;
        if !local_check.ok {
            bail!("the file copied back from the helper is wrong: {}", local_check.problems.join("; "));
        }
    }
    report.times.upload = upload_secs;
    report.times.wait = wait_secs.unwrap_or(0.0);
    report.times.download = download_secs;
    report.times.local_verify = t_verify.elapsed().as_secs_f64();
    report.output = req.output.to_string_lossy().into_owned();
    report.files = local_files;
    report.helper = true;
    report.encoders.warnings.extend(notes);
    report.encoders.warnings.extend(warnings);
    report.elapsed_secs = started.elapsed().as_secs_f64();
    progress(&ProgressMeter::new(Stage::Done, 1).at(1));
    Ok(report)
}

/// The default export as a queue job: a snapshot of the project goes to the helper, so the user
/// can keep editing while it runs.
pub fn queue_job(cfg: HelperConfig, project: Project, spec: ExportSpec) -> crate::queue::JobFn {
    Box::new(move |cancel, progress| export_on_helper(&cfg, &project, &spec, cancel, progress))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh("a b"), "'a b'");
        assert_eq!(sh("it's"), r"'it'\''s'");
    }

    #[test]
    fn keys_change_with_span() {
        let p = std::env::current_exe().unwrap();
        let a = media_key(&p, None).unwrap();
        let b = media_key(&p, Some(TimeRange::new(Time::ZERO, Time::from_secs(1.0)))).unwrap();
        assert_eq!(a.len(), 16);
        assert_ne!(a, b);
        assert_eq!(a, media_key(&p, None).unwrap());
    }
}
