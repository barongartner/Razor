//! The import: pick what to copy off a device, copy and verify each file, write the manifest.
//!
//! ```text
//! let dev = ShellDevice::open(&devices[0].id)?;          // or FolderDevice for a card
//! let listing = scan(&dev)?;
//! let opts = ImportOptions::for_device(&listing.device);  // F:\Space\Razor\Media\Apple iPhone 2026-12-08
//! let mut index = ManifestIndex::load(&opts.media_root()); // what earlier imports brought in
//! let plan = plan(&listing, &opts, &index);               // show "135 new, 20 already in"
//! let report = run(&dev, &plan, &opts, &mut index, prober, &mut |p| ui(p), &cancel)?;
//! history.apply("Import from iPhone", &mut project, |p| p.ingest_media(&report.ingest_files(), None))?;
//! ```
//!
//! Each file streams off the device into `<name>.razor-part` while it's hashed, is read back
//! from disk and hashed again (a mismatch copies it once more, then fails), gets renamed to its
//! real name, is opened with ffprobe, and gets its manifest line. Nothing on the device is ever
//! written, renamed or deleted; the only files this deletes are its own copies (a duplicate it
//! just made, or a file outside the chosen dates once its real date is known).

use crate::date::{today, DateRange, LocalDateTime, Ymd};
use crate::device::{scan, DateHint, DeviceItem, DeviceListing, DeviceSource, ItemKind};
use crate::hash::{copy_stream, hash_file, is_cancelled, verify_file, Copied};
use crate::manifest::{Check, DateSource, Manifest, ManifestEntry, ManifestIndex, Verified};
use crate::probe::{ProbeInfo, Prober};
use crate::{CancelToken, Phase, Progress, MEDIA_ROOT, PART_SUFFIX};
use razor_core::ops::IngestFile;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// What to copy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum Selection {
    All,
    /// Shot on these days (by the device's date or month folder before copying, by the file's
    /// own date after).
    Dates { range: DateRange },
    /// These items, by `DeviceItem::path`. Kind filters don't apply to items picked by hand.
    Items { paths: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportOptions {
    /// Where the copies go.
    pub dest: PathBuf,
    /// Folder whose subfolders hold earlier imports (for skipping duplicates). Default: the
    /// destination's parent.
    pub media_root: Option<PathBuf>,
    pub selection: Selection,
    pub videos: bool,
    pub photos: bool,
    pub audio: bool,
    /// `.AAE` edit files and the like.
    pub sidecars: bool,
    /// The few seconds of video behind each Live Photo. Off by default: they'd flood the bin.
    pub live_photo_videos: bool,
    /// Open each copy with ffprobe.
    pub probe: bool,
    /// Stop after this many files fail in a row (the phone locked or came unplugged).
    pub max_failures_in_a_row: usize,
}

impl ImportOptions {
    pub fn new(dest: impl Into<PathBuf>) -> ImportOptions {
        ImportOptions {
            dest: dest.into(),
            media_root: None,
            selection: Selection::All,
            videos: true,
            photos: true,
            audio: true,
            sidecars: false,
            live_photo_videos: false,
            probe: true,
            max_failures_in_a_row: 3,
        }
    }

    /// Today's folder for this device under `F:\Space\Razor\Media`.
    pub fn for_device(device: &str) -> ImportOptions {
        let mut o = ImportOptions::new(default_dest(device, today()));
        o.media_root = Some(PathBuf::from(MEDIA_ROOT));
        o
    }

    pub fn media_root(&self) -> PathBuf {
        self.media_root.clone().or_else(|| self.dest.parent().map(Path::to_path_buf)).unwrap_or_else(|| self.dest.clone())
    }

    fn wants(&self, kind: ItemKind) -> bool {
        match kind {
            ItemKind::Video => self.videos,
            ItemKind::Photo => self.photos,
            ItemKind::Audio => self.audio,
            ItemKind::Sidecar => self.sidecars,
            ItemKind::Other => false,
        }
    }
}

/// `F:\Space\Razor\Media\Apple iPhone 2026-12-08`.
pub fn default_dest(device: &str, day: Ymd) -> PathBuf {
    PathBuf::from(MEDIA_ROOT).join(format!("{} {day}", safe_name(device)))
}

/// A device name made safe for a folder name.
pub fn safe_name(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let out = words.join(" ").trim_end_matches(['.', ' ']).to_string();
    if out.is_empty() { "Device".to_string() } else { out }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum SkipReason {
    /// An earlier import has it (same name, size or folder, and date).
    AlreadyImported { file: PathBuf },
    /// Copied, then found to be byte for byte a file already imported; the new copy was removed.
    SameBytesAs { file: PathBuf },
    /// The motion half of a Live Photo.
    LivePhotoMotion,
    /// Its real date (read after copying) is outside the chosen days; the copy was removed.
    OutsideDates { date: Ymd },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Skipped {
    /// `DeviceItem::path`.
    pub path: String,
    #[serde(flatten)]
    pub reason: SkipReason,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportPlan {
    pub device: String,
    pub apple: bool,
    pub copy: Vec<DeviceItem>,
    pub skipped: Vec<Skipped>,
    /// Total size when the device lists every size.
    pub bytes: Option<u64>,
}

/// Pick what to copy and what's already in.
pub fn plan(listing: &DeviceListing, opts: &ImportOptions, index: &ManifestIndex) -> ImportPlan {
    let picked: Option<HashSet<String>> = match &opts.selection {
        Selection::Items { paths } => Some(paths.iter().map(|p| p.to_lowercase()).collect()),
        _ => None,
    };
    let mut p = ImportPlan { device: listing.device.clone(), apple: listing.apple, copy: vec![], skipped: vec![], bytes: Some(0) };
    for item in &listing.items {
        let chosen = match (&opts.selection, &picked) {
            (Selection::All, _) => opts.wants(item.kind),
            (Selection::Dates { range }, _) => opts.wants(item.kind) && item.may_be_in(range),
            (Selection::Items { .. }, Some(set)) => set.contains(&item.path.to_lowercase()),
            _ => false,
        };
        if !chosen {
            continue;
        }
        if item.live_photo && !opts.live_photo_videos && picked.is_none() {
            p.skipped.push(Skipped { path: item.path.clone(), reason: SkipReason::LivePhotoMotion });
            continue;
        }
        if let Some((dir, e)) = index.find_item(item) {
            p.skipped.push(Skipped { path: item.path.clone(), reason: SkipReason::AlreadyImported { file: dir.join(&e.file) } });
            continue;
        }
        p.bytes = match (p.bytes, item.node.size) {
            (Some(t), Some(s)) => Some(t + s),
            _ => None,
        };
        p.copy.push(item.clone());
    }
    p
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub path: String,
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    pub device: String,
    pub dest: PathBuf,
    pub manifest: PathBuf,
    pub imported: Vec<ManifestEntry>,
    pub skipped: Vec<Skipped>,
    pub failed: Vec<Failed>,
    pub cancelled: bool,
    /// Why it stopped early, when it did (too many failures in a row).
    pub stopped: Option<String>,
    pub bytes: u64,
    pub seconds: f64,
    pub warnings: Vec<String>,
}

impl ImportReport {
    /// One line for the status bar.
    pub fn summary(&self) -> String {
        let gb = self.bytes as f64 / 1e9;
        let mut s = format!("Imported {} file{} ({gb:.2} GB) to {}", self.imported.len(), if self.imported.len() == 1 { "" } else { "s" }, self.dest.display());
        let already = self.skipped.iter().filter(|k| matches!(k.reason, SkipReason::AlreadyImported { .. } | SkipReason::SameBytesAs { .. })).count();
        let live = self.skipped.iter().filter(|k| k.reason == SkipReason::LivePhotoMotion).count();
        let dates = self.skipped.iter().filter(|k| matches!(k.reason, SkipReason::OutsideDates { .. })).count();
        if already > 0 {
            s += &format!(", {already} already imported");
        }
        if live > 0 {
            s += &format!(", {live} Live Photo clips left out");
        }
        if dates > 0 {
            s += &format!(", {dates} outside the dates");
        }
        if !self.failed.is_empty() {
            s += &format!(", {} failed", self.failed.len());
        }
        if self.cancelled {
            s += ". Cancelled";
        }
        if let Some(why) = &self.stopped {
            s += &format!(". Stopped: {why}");
        }
        s
    }

    /// The imported files ready for `Project::ingest_media`.
    pub fn ingest_files(&self) -> Vec<IngestFile> {
        ingest_files(&self.dest, &self.imported)
    }
}

/// Manifest entries to `IngestFile`s: the ones ffprobe opened, minus probable converted copies.
pub fn ingest_files(dir: &Path, entries: &[ManifestEntry]) -> Vec<IngestFile> {
    entries
        .iter()
        .filter(|e| e.converted_copy_of.is_none())
        .filter_map(|e| {
            Some(IngestFile {
                path: dir.join(&e.file).to_string_lossy().into_owned(),
                info: e.info.clone()?,
                device: e.device.clone(),
                source_path: format!("{}\\{}", e.device, e.source_path),
                bin_date: e.bin_date(),
                hash: Some(e.hash.clone()),
            })
        })
        .collect()
}

/// A free name in `dir`: `IMG_0001.MOV`, else `IMG_0001 2.MOV`, `IMG_0001 3.MOV`...
fn unique_name(dir: &Path, name: &str, taken: &mut HashSet<String>) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 1.. {
        let cand = if n == 1 { name.to_string() } else { format!("{stem} {n}{ext}") };
        let free = !taken.contains(&cand.to_lowercase()) && !dir.join(&cand).exists() && !dir.join(format!("{cand}{PART_SUFFIX}")).exists();
        if free {
            taken.insert(cand.to_lowercase());
            return cand;
        }
    }
    unreachable!()
}

/// Files in `dir` its manifest doesn't list (name, size): copies a crash finished but never
/// recorded, or anything else someone put there.
fn unrecorded_files(dir: &Path, manifest: &Manifest) -> Vec<(String, u64)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let md = e.metadata().ok().filter(|m| m.is_file())?;
            let n = e.file_name().to_string_lossy().into_owned();
            let ours = n.eq_ignore_ascii_case(crate::manifest::MANIFEST_NAME) || n.ends_with(PART_SUFFIX) || manifest.entry(&n).is_some();
            (!ours).then_some((n, md.len()))
        })
        .collect()
}

/// Delete half-written copies an earlier run left behind (only this crate's own part files).
pub fn remove_stale_parts(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().ends_with(PART_SUFFIX) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Copy one item to `part`. Returns the copy and whether the source was hashed as it streamed
/// (false when the device could only copy through the Windows copy engine).
fn copy_item(dev: &dyn DeviceSource, item: &DeviceItem, part: &Path, bytes: &mut dyn FnMut(u64), cancel: &CancelToken) -> anyhow::Result<(Copied, bool)> {
    // A clip that only lives in iCloud (a folder import of iCloud Photos) downloads first, with
    // retries, because iCloud often times out on the first read of a big one. A phone's shell
    // item isn't a path, so this does nothing there.
    crate::cloud::download(Path::new(&item.node.id), cancel, bytes)?;
    match dev.open(&item.node) {
        Ok(mut src) => {
            let mut f = std::fs::File::create(part)?;
            let c = copy_stream(&mut *src, &mut [&mut f], bytes, cancel)?;
            f.sync_all()?;
            drop(f);
            #[cfg(test)]
            crate::hash::test_fault(part);
            Ok((c, true))
        }
        Err(open_err) => {
            dev.copy_to(&item.node, part, bytes, cancel).map_err(|e| if is_cancelled(&e) { e } else { anyhow::anyhow!("{open_err:#}; {e:#}") })?;
            Ok((hash_file(part, &mut |_| {}, cancel)?, false))
        }
    }
}

/// Copy, verify and record everything in `plan`. Returns when done, cancelled or stopped; the
/// manifest has every file that finished either way, so running the same import again picks up
/// where this one left off.
pub fn run(
    dev: &dyn DeviceSource,
    plan: &ImportPlan,
    opts: &ImportOptions,
    index: &mut ManifestIndex,
    prober: Option<&dyn Prober>,
    progress: &mut dyn FnMut(&Progress),
    cancel: &CancelToken,
) -> anyhow::Result<ImportReport> {
    let started = Instant::now();
    let dest = opts.dest.clone();
    if !plan.copy.is_empty() {
        std::fs::create_dir_all(&dest)?; // no empty folder when everything was already in
    }
    remove_stale_parts(&dest);
    index.add_dir(&dest);
    let mut manifest = Manifest::load(&dest)?;
    let mut report = ImportReport {
        device: plan.device.clone(),
        dest: dest.clone(),
        manifest: manifest.path(),
        imported: vec![],
        skipped: plan.skipped.clone(),
        failed: vec![],
        cancelled: false,
        stopped: None,
        bytes: 0,
        seconds: 0.0,
        warnings: vec![],
    };
    if opts.probe && prober.is_none() {
        report.warnings.push("ffprobe wasn't found, so copies are checksum-verified but not opened, and Razor can't add them until they're probed.".into());
    }
    let apple = plan.apple || dev.is_apple();
    let mut taken: HashSet<String> = HashSet::new();
    let mut orphans = unrecorded_files(&dest, &manifest);
    let mut fails_in_a_row = 0usize;
    let items = plan.copy.len();
    let mut done_bytes = 0u64;

    'items: for (i, item) in plan.copy.iter().enumerate() {
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let mut name = unique_name(&dest, item.name(), &mut taken);
        let part = dest.join(format!("{name}{PART_SUFFIX}"));
        let mut fin = dest.join(&name);
        let base = Progress { phase: Phase::Copying, item: i, items, name: item.name().to_string(), item_bytes: 0, item_size: item.node.size, done_bytes, total_bytes: plan.bytes };
        progress(&base);

        // Copy and verify, once more if the read-back doesn't match.
        let mut result: anyhow::Result<(Copied, bool)> = Err(anyhow::anyhow!("not copied"));
        for attempt in 0..2 {
            let mut on_bytes = |n: u64| progress(&Progress { item_bytes: n, done_bytes: done_bytes + n, ..base.clone() });
            result = copy_item(dev, item, &part, &mut on_bytes, cancel);
            match &result {
                Err(e) if is_cancelled(e) => {
                    let _ = std::fs::remove_file(&part);
                    report.cancelled = true;
                    break 'items;
                }
                Err(_) => break,
                Ok((c, hashed)) => {
                    if let Some(s) = item.node.size {
                        if c.bytes != s {
                            result = Err(anyhow::anyhow!("short copy: got {} of {} bytes", c.bytes, s));
                            continue;
                        }
                    }
                    if !*hashed {
                        break;
                    }
                    progress(&Progress { phase: Phase::Verifying, item_bytes: c.bytes, done_bytes: done_bytes + c.bytes, ..base.clone() });
                    match verify_file(&part, c, cancel) {
                        Ok(()) => break,
                        Err(e) if is_cancelled(&e) => {
                            let _ = std::fs::remove_file(&part);
                            report.cancelled = true;
                            break 'items;
                        }
                        Err(e) => {
                            result = Err(if attempt == 0 { e } else { e.context("copied twice and it didn't match either time") });
                        }
                    }
                }
            }
        }
        let (copied, hashed) = match result {
            Ok(x) => x,
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                report.failed.push(Failed { path: item.path.clone(), error: format!("{e:#}") });
                fails_in_a_row += 1;
                if fails_in_a_row >= opts.max_failures_in_a_row.max(1) {
                    report.stopped = Some(if apple {
                        format!("{fails_in_a_row} files failed in a row. Keep the iPhone unlocked and plugged in, then run the import again; it picks up where it stopped.")
                    } else {
                        format!("{fails_in_a_row} files failed in a row. Check the device is still connected, then run the import again.")
                    });
                    break;
                }
                continue;
            }
        };
        fails_in_a_row = 0;
        done_bytes += copied.bytes;
        // A finished copy of this very file whose manifest line a crash never wrote: keep that
        // one, under its name, instead of a second copy next to it.
        let orphan = orphans.iter().position(|(n, size)| *size == copied.bytes && hash_file(&dest.join(n), &mut |_| {}, cancel).is_ok_and(|c| c == copied));
        if let Some(k) = orphan {
            let (n, _) = orphans.remove(k);
            std::fs::remove_file(&part)?;
            taken.insert(n.to_lowercase());
            fin = dest.join(&n);
            name = n;
        } else {
            std::fs::rename(&part, &fin)?;
        }

        if let Some((dir, e)) = index.find_hash(&copied.hash) {
            let same = dir.join(&e.file);
            if same != fin {
                std::fs::remove_file(&fin)?;
                report.skipped.push(Skipped { path: item.path.clone(), reason: SkipReason::SameBytesAs { file: same } });
                continue;
            }
        }

        let mut warnings = Vec::new();
        if !hashed {
            warnings.push("Copied by the Windows copy engine, so it was checked by size and opened, not checksummed against the device.".to_string());
        }
        let mut probe: Option<ProbeInfo> = None;
        let mut verified = Verified { checksum: if hashed { Check::Passed } else { Check::Skipped }, ..Default::default() };
        if let (true, true, Some(pr)) = (opts.probe, item.kind.is_media(), prober) {
            progress(&Progress { phase: Phase::Probing, item_bytes: copied.bytes, done_bytes, ..base.clone() });
            match pr.probe(&fin, item.kind) {
                Ok(p) => {
                    verified.opens = Check::Passed;
                    probe = Some(p);
                }
                Err(e) => {
                    verified.opens = Check::Failed;
                    verified.probe_error = Some(format!("{e:#}"));
                    warnings.push(format!("FFmpeg can't open it ({e:#}). The copy matches the device byte for byte, so the original is like that too."));
                }
            }
        }

        // The date: the file's own, else the device's, else the month folder.
        let meta_date = match item.kind {
            ItemKind::Photo => crate::exif::capture_date(&fin).or(probe.as_ref().and_then(|p| p.created)),
            _ => probe.as_ref().and_then(|p| p.created),
        };
        let (date, date_source): (Option<LocalDateTime>, DateSource) = match (meta_date, item.date_hint()) {
            (Some(d), _) => (Some(d), DateSource::Metadata),
            (None, DateHint::Day(_)) => (item.node.date, DateSource::Device),
            (None, DateHint::Month(..)) => (None, DateSource::Folder),
            (None, DateHint::Unknown) => (None, DateSource::Unknown),
        };
        if let (Selection::Dates { range }, Some(d)) = (&opts.selection, date) {
            if !range.contains(d.date()) {
                std::fs::remove_file(&fin)?;
                report.skipped.push(Skipped { path: item.path.clone(), reason: SkipReason::OutsideDates { date: d.date() } });
                continue;
            }
        }
        let codec = probe.as_ref().and_then(|p| p.codec.clone());
        if apple && item.kind == ItemKind::Video && codec.as_deref() == Some("h264") {
            warnings.push(
                "H.264 off an iPhone. If it was shot in HEVC, the phone converted it on the way out: set Settings > Photos > Transfer to Mac or PC to Keep Originals and import it again.".into(),
            );
        }
        let size = probe.as_ref().and_then(|p| p.info.display_size());
        let entry = ManifestEntry {
            file: name,
            device: plan.device.clone(),
            source_path: item.path.clone(),
            source_name: item.name().to_string(),
            source_size: item.node.size,
            source_date: item.node.date,
            folder_month: item.folder_month.map(|(y, m)| format!("{y:04}-{m:02}")),
            size: copied.bytes,
            hash: copied.hash,
            kind: item.kind,
            codec,
            duration: probe.as_ref().and_then(|p| p.duration),
            width: size.map(|s| s.0),
            height: size.map(|s| s.1),
            date,
            date_source,
            camera: probe.as_ref().and_then(|p| p.camera.clone()),
            imported_at: crate::date::now(),
            verified,
            warnings,
            converted_copy_of: None,
            info: probe.map(|p| p.info),
        };
        manifest.append(entry.clone())?;
        index.add(&dest, entry.clone());
        report.imported.push(entry);
    }

    flag_converted_copies(&mut report, index, &mut manifest)?;
    for e in &report.imported {
        for w in &e.warnings {
            if !report.warnings.contains(w) && w.starts_with("H.264 off an iPhone") {
                report.warnings.push(w.clone());
            }
        }
    }
    report.bytes = done_bytes;
    report.seconds = started.elapsed().as_secs_f64();
    progress(&Progress { phase: Phase::Done, item: items, items, name: String::new(), item_bytes: 0, item_size: None, done_bytes, total_bytes: plan.bytes });
    Ok(report)
}

/// Same-name videos where one is HEVC and another isn't, with the same length: the other is a
/// converted copy the phone handed out next to the original. Flag it (ingest leaves it out);
/// keep the file.
fn flag_converted_copies(report: &mut ImportReport, index: &ManifestIndex, manifest: &mut Manifest) -> anyhow::Result<()> {
    let hevc: Vec<(String, String, Option<f64>)> = index
        .entries()
        .map(|(_, e)| e)
        .filter(|e| e.kind == ItemKind::Video && e.codec.as_deref() == Some("hevc"))
        .map(|e| (e.source_name.to_lowercase(), e.file.clone(), e.duration))
        .collect();
    for e in report.imported.iter_mut() {
        if e.kind != ItemKind::Video || matches!(e.codec.as_deref(), None | Some("hevc")) {
            continue;
        }
        let name = e.source_name.to_lowercase();
        let original = hevc.iter().find(|(n, file, dur)| {
            *n == name && *file != e.file && match (dur, e.duration) {
                (Some(a), Some(b)) => (a - b).abs() < 0.5,
                _ => true,
            }
        });
        if let Some((_, file, _)) = original {
            e.converted_copy_of = Some(file.clone());
            e.warnings.push(format!("Same name and length as the HEVC original {file}: this one is probably a converted copy, so Razor leaves it out."));
            manifest.append(e.clone())?;
            let w = format!("{} looks like a converted copy of {file}.", e.file);
            report.warnings.push(w);
        }
    }
    Ok(())
}

/// Scan, plan and run in one go, with the defaults for this device.
pub fn import_all(dev: &dyn DeviceSource, opts: &ImportOptions, prober: Option<&dyn Prober>, progress: &mut dyn FnMut(&Progress), cancel: &CancelToken) -> anyhow::Result<ImportReport> {
    progress(&Progress { phase: Phase::Scanning, item: 0, items: 0, name: dev.name().to_string(), item_bytes: 0, item_size: None, done_bytes: 0, total_bytes: None });
    let listing = scan(dev)?;
    let mut index = ManifestIndex::load(&opts.media_root());
    let p = plan(&listing, opts, &index);
    run(dev, &p, opts, &mut index, prober, progress, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::DeviceListing;
    use crate::folder::FolderDevice;
    use crate::hash::{hash_bytes, CORRUPT_NEXT};
    use crate::testutil::*;
    use razor_core::{AudioInfo, MediaInfo, MediaKind, Project, Rate, Time, VideoInfo};

    /// Pretends to be ffprobe for the fake tree's random bytes, keyed on file size: the November
    /// IMG_0001 is an H.264 conversion of December's HEVC IMG_0001 (same length).
    struct FakeProber;

    impl Prober for FakeProber {
        fn probe(&self, path: &Path, kind: ItemKind) -> anyhow::Result<ProbeInfo> {
            let len = std::fs::metadata(path)?.len();
            if kind == ItemKind::Photo {
                let info = MediaInfo {
                    kind: MediaKind::Image,
                    duration: Time::MAX,
                    video: Some(VideoInfo { width: 4032, height: 3024, codec: "hevc".into(), bit_depth: 8, rate: Rate::FPS_30, ..Default::default() }),
                    audio: vec![],
                    container: "mov".into(),
                    creation_time: None,
                    timecode: None,
                    file_size: len,
                };
                return Ok(ProbeInfo { info, codec: Some("hevc".into()), duration: None, created: None, camera: None });
            }
            let (codec, created) = match len {
                300_000 => ("h264", Some("2026-11-20T11:00:00")),
                5_000_000 => ("hevc", Some("2026-12-05T18:00:00")),
                1_200_000 => ("hevc", Some("2026-12-07T18:00:00")),
                _ => ("hevc", None),
            };
            let info = MediaInfo {
                kind: MediaKind::Video,
                duration: Time::from_secs(6.0),
                video: Some(VideoInfo { width: 1920, height: 1080, rotation: 90, codec: codec.into(), bit_depth: 10, rate: Rate::FPS_59_94, ..Default::default() }),
                audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
                container: "mov".into(),
                creation_time: None,
                timecode: None,
                file_size: len,
            };
            Ok(ProbeInfo {
                info,
                codec: Some(codec.into()),
                duration: Some(6.0),
                created: created.and_then(LocalDateTime::parse_iso).map(|x| x.0),
                camera: Some("Apple iPhone 17".into()),
            })
        }
    }

    fn setup(name: &str) -> (Scratch, PathBuf, ImportOptions) {
        let dir = scratch(name);
        let root = fake_iphone(&dir);
        let mut opts = ImportOptions::new(dir.join(r"Media\Apple iPhone 2026-12-08"));
        opts.media_root = Some(dir.join("Media"));
        (dir, root, opts)
    }

    fn import(dev: &dyn DeviceSource, opts: &ImportOptions) -> (DeviceListing, ImportPlan, ImportReport) {
        let listing = scan(dev).unwrap();
        let mut index = ManifestIndex::load(&opts.media_root());
        let p = plan(&listing, opts, &index);
        let r = run(dev, &p, opts, &mut index, Some(&FakeProber), &mut |_| {}, &CancelToken::new()).unwrap();
        (listing, p, r)
    }

    fn parts_left(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(PART_SUFFIX)).count()
    }

    #[test]
    fn scans_an_iphone_tree() {
        let dir = scratch("scan");
        let root = fake_iphone(&dir);
        let l = scan(&FolderDevice::new(&root, "Apple iPhone").without_sizes()).unwrap();
        assert!(l.apple);
        assert_eq!(l.storages, ["Internal Storage"]);
        let folders: Vec<(&str, Option<(i32, u8)>, usize, usize)> = l.folders.iter().map(|f| (f.path.as_str(), f.month, f.videos, f.photos)).collect();
        assert_eq!(
            folders,
            [
                (r"Internal Storage\202611_a", Some((2026, 11)), 1, 0),
                (r"Internal Storage\202612_a", Some((2026, 12)), 2, 2),
                (r"Internal Storage\202612_b", Some((2026, 12)), 1, 0)
            ]
        );
        let items: Vec<(&str, ItemKind, bool)> = l.items.iter().map(|i| (i.path.as_str(), i.kind, i.live_photo)).collect();
        assert_eq!(
            items,
            [
                (r"Internal Storage\202611_a\IMG_0001.MOV", ItemKind::Video, false),
                (r"Internal Storage\202612_a\IMG_0001.MOV", ItemKind::Video, false),
                (r"Internal Storage\202612_a\IMG_0002.HEIC", ItemKind::Photo, false),
                (r"Internal Storage\202612_a\IMG_0002.MOV", ItemKind::Video, true),
                (r"Internal Storage\202612_a\IMG_0003.AAE", ItemKind::Sidecar, false),
                (r"Internal Storage\202612_a\IMG_0003.JPG", ItemKind::Photo, false),
                (r"Internal Storage\202612_b\IMG_0004.MOV", ItemKind::Video, false),
            ]
        );
        assert!(l.items.iter().all(|i| i.node.size.is_none()), "sizes hidden like an iPhone");
        assert_eq!(l.items[1].node.date.unwrap().date(), Ymd::new(2026, 12, 5));
        // A device with nothing on it says why.
        let empty = dir.join("Locked iPhone");
        std::fs::create_dir_all(&empty).unwrap();
        let l = scan(&FolderDevice::new(&empty, "Apple iPhone")).unwrap();
        assert!(l.notes[0].contains("Trust"), "{:?}", l.notes);
    }

    #[test]
    fn imports_verifies_dates_and_skips_next_time() {
        let (_dir, root, opts) = setup("import");
        let dev = FolderDevice::new(&root, "Apple iPhone").without_sizes();
        let (listing, p, r) = import(&dev, &opts);
        assert_eq!(p.copy.len(), 5, "two IMG_0001s, the HEIC, the JPG and IMG_0004; no AAE");
        assert_eq!(p.skipped, vec![Skipped { path: r"Internal Storage\202612_a\IMG_0002.MOV".into(), reason: SkipReason::LivePhotoMotion }]);
        assert!(p.bytes.is_none());
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!(r.imported.len(), 5);
        assert!(!r.cancelled);
        assert_eq!(parts_left(&opts.dest), 0);

        // Same-name files from two month folders both land, under different names.
        let by_src = |path: &str| r.imported.iter().find(|e| e.source_path == path).unwrap();
        let nov = by_src(r"Internal Storage\202611_a\IMG_0001.MOV");
        let dec = by_src(r"Internal Storage\202612_a\IMG_0001.MOV");
        assert_eq!((nov.file.as_str(), dec.file.as_str()), ("IMG_0001.MOV", "IMG_0001 2.MOV"));
        // Every copy matches the device byte for byte, and says so.
        for e in &r.imported {
            let src = std::fs::read(root.join(&e.source_path)).unwrap();
            let copy = std::fs::read(opts.dest.join(&e.file)).unwrap();
            assert_eq!(hash_bytes(&copy), hash_bytes(&src));
            assert_eq!(e.hash, hash_bytes(&src));
            assert_eq!(e.verified.checksum, Check::Passed);
            assert_eq!(e.verified.opens, Check::Passed);
            assert_eq!(e.size, src.len() as u64);
        }
        // Dates: the file's own (QuickTime, EXIF) beats the device's.
        assert_eq!(dec.date.unwrap().to_string(), "2026-12-05T18:00:00");
        assert_eq!(dec.date_source, DateSource::Metadata);
        let heic = by_src(r"Internal Storage\202612_a\IMG_0002.HEIC");
        assert_eq!((heic.date.unwrap().to_string(), heic.date_source), ("2026-12-05T19:31:00".into(), DateSource::Metadata));
        let jpg = by_src(r"Internal Storage\202612_a\IMG_0003.JPG");
        assert_eq!(jpg.date.unwrap().to_string(), "2026-12-06T12:00:00");
        assert_eq!(dec.width, Some(1080), "upright size");
        // The H.264 IMG_0001 next to the HEVC one is flagged as a converted copy, not ingested.
        assert_eq!(nov.converted_copy_of.as_deref(), Some("IMG_0001 2.MOV"));
        assert!(nov.warnings.iter().any(|w| w.contains("Keep Originals")));
        assert!(r.warnings.iter().any(|w| w.contains("converted copy")));
        assert!(r.summary().starts_with("Imported 5 files"), "{}", r.summary());

        // The manifest on disk says the same, converted flag included.
        let m = Manifest::load(&opts.dest).unwrap();
        assert_eq!(m.entries.len(), 5);
        assert_eq!(m.entry("IMG_0001.MOV").unwrap().converted_copy_of.as_deref(), Some("IMG_0001 2.MOV"));
        for e in &r.imported {
            assert_eq!(m.entry(&e.file), Some(e));
        }

        // Into a project: date bins, origin markers, proxies for the HEVC clips.
        let files = r.ingest_files();
        assert_eq!(files.len(), 4);
        let mut proj = Project::new("t");
        let res = proj.ingest_media(&files, None).unwrap();
        assert_eq!(res.added.len(), 4);
        let bins: Vec<String> = res.bins.iter().map(|b| proj.bins.iter().find(|x| x.id == *b).unwrap().name.clone()).collect();
        assert_eq!(bins, ["2026-12-05", "2026-12-06", "2026-12-07"]);
        assert_eq!(res.needs_proxy.len(), 2);
        assert_eq!(res.needs_transcript.len(), 2);
        let first = proj.media.iter().find(|m| m.path.ends_with("IMG_0001 2.MOV")).unwrap();
        assert_eq!(proj.media_origin(first.id), Some(r"Apple iPhone\Internal Storage\202612_a\IMG_0001.MOV"));

        // The next import finds it all already in, whatever day it runs.
        let mut opts2 = opts.clone();
        opts2.dest = opts.media_root().join("Apple iPhone 2026-12-09");
        let index = ManifestIndex::load(&opts2.media_root());
        assert_eq!(index.len(), 5);
        let p2 = plan(&listing, &opts2, &index);
        assert!(p2.copy.is_empty(), "{:?}", p2.copy);
        assert_eq!(p2.skipped.iter().filter(|s| matches!(s.reason, SkipReason::AlreadyImported { .. })).count(), 5);

        // Delete one copy and it comes back on the next run.
        std::fs::remove_file(opts.dest.join(&jpg.file)).unwrap();
        let (_, p3, r3) = import(&dev, &opts2);
        assert_eq!(p3.copy.len(), 1);
        assert_eq!(r3.imported[0].source_path, jpg.source_path);
        assert!(opts2.dest.join("IMG_0003.JPG").exists());
    }

    #[test]
    fn same_bytes_twice_is_kept_once() {
        let (_dir, root, opts) = setup("dupe");
        // The same clip listed in two folders under two names.
        std::fs::copy(root.join(r"Internal Storage\202612_b\IMG_0004.MOV"), root.join(r"Internal Storage\202612_b\IMG_0005.MOV")).unwrap();
        let dev = FolderDevice::new(&root, "Apple iPhone");
        let (_, _, r) = import(&dev, &opts);
        let same: Vec<&Skipped> = r.skipped.iter().filter(|s| matches!(s.reason, SkipReason::SameBytesAs { .. })).collect();
        assert_eq!(same.len(), 1);
        assert_eq!(same[0].path, r"Internal Storage\202612_b\IMG_0005.MOV");
        assert!(!opts.dest.join("IMG_0005.MOV").exists());
        assert!(opts.dest.join("IMG_0004.MOV").exists());
    }

    #[test]
    fn date_range_by_listing_then_by_the_files_own_date() {
        let (_dir, root, mut opts) = setup("dates");
        opts.selection = Selection::Dates { range: DateRange::day(Ymd::new(2026, 12, 5)) };
        // With device dates, the plan narrows it to the day plus a day of slack each side, and
        // the files' own dates settle it.
        let (_, p, r) = import(&FolderDevice::new(&root, "Apple iPhone"), &opts);
        let paths: Vec<&str> = p.copy.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, [r"Internal Storage\202612_a\IMG_0001.MOV", r"Internal Storage\202612_a\IMG_0002.HEIC", r"Internal Storage\202612_a\IMG_0003.JPG"]);
        let kept: Vec<&str> = r.imported.iter().map(|e| e.source_path.as_str()).collect();
        assert_eq!(kept, [r"Internal Storage\202612_a\IMG_0001.MOV", r"Internal Storage\202612_a\IMG_0002.HEIC"]);
        assert!(r.skipped.iter().any(|s| s.reason == SkipReason::OutsideDates { date: Ymd::new(2026, 12, 6) }));

        // With only month folders to go on, December gets copied and the files' own dates decide.
        let (_dir2, root2, mut opts2) = setup("dates2");
        opts2.selection = opts.selection.clone();
        let (_, p, r) = import(&FolderDevice::new(&root2, "Apple iPhone").without_dates().without_sizes(), &opts2);
        assert_eq!(p.copy.len(), 4);
        let kept: Vec<&str> = r.imported.iter().map(|e| e.source_path.as_str()).collect();
        assert_eq!(kept, [r"Internal Storage\202612_a\IMG_0001.MOV", r"Internal Storage\202612_a\IMG_0002.HEIC"]);
        let out: Vec<(String, Ymd)> = r
            .skipped
            .iter()
            .filter_map(|s| match &s.reason {
                SkipReason::OutsideDates { date } => Some((s.path.clone(), *date)),
                _ => None,
            })
            .collect();
        assert_eq!(
            out,
            [
                (r"Internal Storage\202612_a\IMG_0003.JPG".to_string(), Ymd::new(2026, 12, 6)),
                (r"Internal Storage\202612_b\IMG_0004.MOV".to_string(), Ymd::new(2026, 12, 7))
            ]
        );
        assert!(!opts2.dest.join("IMG_0003.JPG").exists(), "the out-of-range copy is removed");
        assert!(root2.join(r"Internal Storage\202612_a\IMG_0003.JPG").exists(), "the device keeps everything");

        // Picking items by hand ignores the kind filters.
        let mut opts3 = opts2.clone();
        opts3.dest = opts2.media_root().join("Hand Picked");
        opts3.selection = Selection::Items { paths: vec![r"internal storage\202612_a\IMG_0003.AAE".into()] };
        let (_, p, r) = import(&FolderDevice::new(&root2, "Apple iPhone"), &opts3);
        assert_eq!(p.copy.len(), 1);
        assert_eq!(r.imported[0].kind, ItemKind::Sidecar);
    }

    #[test]
    fn a_copy_that_lost_its_manifest_line_in_a_crash_is_not_kept_twice() {
        // Built with real subfolders so it reads the same on any OS.
        let dir = scratch("orphan");
        let root = dir.join("Apple iPhone");
        let month = root.join("Internal Storage").join("202612_a");
        put(&month.join("IMG_0001.MOV"), &pseudo_random(5_000_000, 2), Some("2026-12-05T12:00:00"));
        put(&month.join("IMG_0007.MOV"), &pseudo_random(1_200_000, 4), Some("2026-12-07T12:00:00"));
        let mut opts = ImportOptions::new(dir.join("Media").join("Apple iPhone 2026-12-08"));
        opts.media_root = Some(dir.join("Media"));
        let dev = FolderDevice::new(&root, "Apple iPhone").without_sizes();
        let (_, _, r) = import(&dev, &opts);
        assert_eq!(r.imported.len(), 2);

        // The app was closed after IMG_0007.MOV got its real name but before its manifest line
        // was written (it was being probed).
        let mpath = Manifest::path_in(&opts.dest);
        let text = std::fs::read_to_string(&mpath).unwrap();
        let first = text.lines().next().unwrap();
        assert!(first.contains("IMG_0001.MOV"));
        std::fs::write(&mpath, format!("{first}\n")).unwrap();

        // Importing again copies it (nothing says it's in), but keeps one copy and records it.
        let (_, _, r) = import(&dev, &opts);
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        let mut files: Vec<String> = std::fs::read_dir(&opts.dest).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        files.sort();
        assert_eq!(files, ["IMG_0001.MOV", "IMG_0007.MOV", crate::manifest::MANIFEST_NAME]);
        let m = Manifest::load(&opts.dest).unwrap();
        assert_eq!(m.entries.len(), 2);
        assert!(m.entry("IMG_0007.MOV").is_some());
    }

    #[test]
    fn a_corrupted_copy_is_caught() {
        let (_dir, root, opts) = setup("corrupt");
        let dev = FolderDevice::new(&root, "Apple iPhone");
        // One bad write: copied again, and the copy is right.
        CORRUPT_NEXT.with(|c| c.set(1));
        let (_, _, r) = import(&dev, &opts);
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!(r.imported.len(), 5);
        for e in &r.imported {
            assert_eq!(hash_bytes(&std::fs::read(opts.dest.join(&e.file)).unwrap()), hash_bytes(&std::fs::read(root.join(&e.source_path)).unwrap()));
        }

        // Two bad writes of the same file: it fails, nothing of it stays, the rest import.
        let (_dir, root, opts) = setup("corrupt2");
        let dev = FolderDevice::new(&root, "Apple iPhone");
        CORRUPT_NEXT.with(|c| c.set(2));
        let (_, _, r) = import(&dev, &opts);
        assert_eq!(r.failed.len(), 1, "{:?}", r.failed);
        assert!(r.failed[0].error.contains("doesn't match"), "{}", r.failed[0].error);
        assert_eq!(r.imported.len(), 4);
        assert_eq!(parts_left(&opts.dest), 0);
        assert!(r.summary().contains("1 failed"));
        // Run it again and the failed one lands.
        let (_, p, r) = import(&dev, &opts);
        assert_eq!(p.copy.len(), 1);
        assert_eq!(r.imported.len(), 1);
    }

    #[test]
    fn cancel_then_resume() {
        let (_dir, root, opts) = setup("cancel");
        let dev = FolderDevice::new(&root, "Apple iPhone");
        let listing = scan(&dev).unwrap();
        let mut index = ManifestIndex::load(&opts.media_root());
        let p = plan(&listing, &opts, &index);
        let cancel = CancelToken::new();
        let r = run(&dev, &p, &opts, &mut index, Some(&FakeProber), &mut |pr| {
            if pr.item == 1 && pr.phase == Phase::Copying && pr.item_bytes > 0 {
                cancel.cancel();
            }
        }, &cancel)
        .unwrap();
        assert!(r.cancelled);
        assert_eq!(r.imported.len(), 1);
        assert_eq!(parts_left(&opts.dest), 0);
        let (_, p2, r2) = import(&dev, &opts);
        assert_eq!(p2.copy.len(), 4);
        assert_eq!(r2.imported.len(), 4);
        assert_eq!(Manifest::load(&opts.dest).unwrap().entries.len(), 5);
    }

    /// A phone that stopped answering: every read fails.
    struct Unplugged(FolderDevice);

    impl DeviceSource for Unplugged {
        fn name(&self) -> &str {
            self.0.name()
        }
        fn root(&self) -> anyhow::Result<crate::device::Node> {
            self.0.root()
        }
        fn children(&self, f: &crate::device::Node) -> anyhow::Result<Vec<crate::device::Node>> {
            self.0.children(f)
        }
        fn open(&self, _: &crate::device::Node) -> anyhow::Result<Box<dyn std::io::Read + '_>> {
            anyhow::bail!("the device is not responding")
        }
    }

    #[test]
    fn stops_when_the_phone_stops_answering() {
        let (_dir, root, opts) = setup("unplugged");
        let (_, _, r) = import(&Unplugged(FolderDevice::new(&root, "Apple iPhone")), &opts);
        assert_eq!(r.failed.len(), 3);
        assert!(r.failed[0].error.contains("not responding"), "{}", r.failed[0].error);
        assert!(r.stopped.as_deref().unwrap().contains("unlocked"), "{:?}", r.stopped);
        assert!(r.imported.is_empty());
        assert_eq!(parts_left(&opts.dest), 0);
    }

    #[test]
    fn names_and_destinations() {
        assert_eq!(default_dest("Apple iPhone", Ymd::new(2026, 12, 8)), PathBuf::from(r"F:\Space\Razor\Media\Apple iPhone 2026-12-08"));
        assert_eq!(safe_name("Baron's \"iPhone\": 17?"), "Baron's iPhone 17");
        assert_eq!(safe_name("..."), "Device");
        let dir = scratch("names");
        std::fs::write(dir.join("IMG_0001.MOV"), b"x").unwrap();
        let mut taken = HashSet::new();
        assert_eq!(unique_name(&dir, "IMG_0001.MOV", &mut taken), "IMG_0001 2.MOV");
        assert_eq!(unique_name(&dir, "IMG_0001.MOV", &mut taken), "IMG_0001 3.MOV");
        assert_eq!(unique_name(&dir, "README", &mut taken), "README");
    }

    #[test]
    fn real_iphone_clip_through_ffprobe() {
        // The full path with a real iPhone HEVC clip from razor's test library, when it's here.
        let clip = Path::new(r"F:\Space\Razor\TestMedia\Library\video\iPhone HEVC 4K Vertical.mov");
        let Some(ff) = crate::probe::FfprobeCli::find() else { return };
        if !clip.exists() {
            return;
        }
        let dir = scratch("real");
        let root = dir.join("Apple iPhone");
        let src = root.join(r"Internal Storage\202611_a\IMG_0100.MOV");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::copy(clip, &src).unwrap();
        let mut opts = ImportOptions::new(dir.join(r"Media\Apple iPhone 2026-12-08"));
        opts.media_root = Some(dir.join("Media"));
        let dev = FolderDevice::new(&root, "Apple iPhone").without_sizes();
        let r = import_all(&dev, &opts, Some(&ff), &mut |_| {}, &CancelToken::new()).unwrap();
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        let e = &r.imported[0];
        assert_eq!(e.codec.as_deref(), Some("hevc"));
        assert_eq!((e.width, e.height), (Some(2160), Some(3840)));
        assert!((e.duration.unwrap() - 10.0).abs() < 0.1);
        assert_eq!((e.date.unwrap().to_string(), e.date_source), ("2026-11-19T19:15:00".to_string(), DateSource::Metadata));
        assert_eq!(e.camera.as_deref(), Some("Apple iPhone 17"));
        assert!(e.warnings.is_empty(), "{:?}", e.warnings);
        let mut proj = Project::new("real");
        let res = proj.ingest_media(&r.ingest_files(), None).unwrap();
        assert_eq!(res.needs_proxy, res.added, "4K HEVC needs a proxy here");
        assert_eq!(proj.bins[0].name, "2026-11-19");
    }
}
