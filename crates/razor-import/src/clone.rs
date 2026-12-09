//! Card and folder offload, like Resolve's Clone tool: copy a folder (an SD card, a camera
//! drive, an external disk) to one or more destinations, verify every copy by checksum, and pick
//! up where it stopped if it gets interrupted.
//!
//! - Each file is read off the source once and written to every destination at the same time
//!   (cards are the slow end), hashed as it's read.
//! - Each copy is read back from its own drive (past the file cache) and hashed again. A
//!   mismatch is copied once more from the source; a second mismatch is a failure in the report.
//! - Finished files get the source's modified time, and a line in `Razor Clone.jsonl` in that
//!   destination (path, size, source time, checksum). The next run skips files whose line
//!   matches the source and whose copy is still there at that size; `reverify_existing` re-hashes
//!   them instead of trusting the line.
//! - A copy never replaces a different file already at its name (another card cloned into the
//!   same folder, or an older version): it lands beside it as `NAME 2.EXT` and the report says so.
//! - Every run writes `Razor Clone Report <date> <time>.txt` in each destination. The source is
//!   only read.

use crate::date::now;
use crate::folder::folder_label;
use crate::hash::{copy_stream, hash_file, is_cancelled, Copied};
use crate::{CancelToken, Phase, Progress, PART_SUFFIX};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

pub const CLONE_STATE: &str = "Razor Clone.jsonl";
const REPORT_PREFIX: &str = "Razor Clone Report";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CloneOptions {
    pub source: PathBuf,
    /// Each gets a folder named `folder_name` with the copy in it.
    pub dests: Vec<PathBuf>,
    /// Default: the source folder's name, or `Drive E` for a card at `E:\`.
    pub folder_name: Option<String>,
    /// Re-hash files an earlier run already cloned instead of trusting its record.
    pub reverify_existing: bool,
}

impl CloneOptions {
    pub fn new(source: impl Into<PathBuf>, dests: Vec<PathBuf>) -> CloneOptions {
        CloneOptions { source: source.into(), dests, folder_name: None, reverify_existing: false }
    }

    /// The folders the copies go in.
    pub fn targets(&self) -> Vec<PathBuf> {
        let name = self.folder_name.clone().unwrap_or_else(|| folder_label(&self.source));
        self.dests.iter().map(|d| d.join(&name)).collect()
    }
}

/// A file a destination has, verified.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Record {
    rel: String,
    size: u64,
    /// Source modified time, nanoseconds since 1970.
    mtime: i64,
    hash: String,
    /// Where the copy went, relative to the destination, when that isn't `rel`: a different
    /// file already had the name, so this one was kept beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stored: Option<String>,
}

impl Record {
    fn path(&self, target: &Path) -> PathBuf {
        under(target, self.stored.as_deref().unwrap_or(&self.rel))
    }
}

/// A file that landed under a new name because a different file already had its name there
/// (another card cloned into the same folder, or the source file changed since the last clone).
/// Neither file is overwritten.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CloneKeptBoth {
    /// Path inside the source.
    pub rel: String,
    pub target: PathBuf,
    /// Where the new copy went.
    pub kept_as: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CloneFailure {
    /// Path inside the source.
    pub rel: String,
    /// The destination folder it failed for; None when the source itself couldn't be read.
    pub target: Option<PathBuf>,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CloneReport {
    pub source: PathBuf,
    pub targets: Vec<PathBuf>,
    pub files: usize,
    pub total_bytes: u64,
    /// Files copied and verified this run (to every destination that needed them).
    pub copied: usize,
    /// Files every destination already had, verified by an earlier run.
    pub already: usize,
    /// Copies that matched only on the second try.
    pub retried: usize,
    pub failed: Vec<CloneFailure>,
    /// Copies written under a new name so a different existing file wasn't overwritten.
    #[serde(default)]
    pub kept_both: Vec<CloneKeptBoth>,
    pub bytes_read: u64,
    pub bytes_written: u64,
    pub cancelled: bool,
    pub seconds: f64,
    /// The report written in each destination.
    pub report_files: Vec<PathBuf>,
}

impl CloneReport {
    pub fn ok(&self) -> bool {
        self.failed.is_empty() && !self.cancelled
    }

    pub fn summary(&self) -> String {
        format!(
            "{} of {} files cloned to {} destination{} ({} already there), {} failed{}",
            self.copied + self.already,
            self.files,
            self.targets.len(),
            if self.targets.len() == 1 { "" } else { "s" },
            self.already,
            self.failed.len(),
            if self.cancelled { ", cancelled" } else { "" }
        )
    }
}

fn mtime_nanos(md: &std::fs::Metadata) -> i64 {
    md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos() as i64).unwrap_or(0)
}

fn skip(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "system volume information" || n == "$recycle.bin" || n.ends_with(PART_SUFFIX) || n == CLONE_STATE.to_ascii_lowercase() || n.starts_with(&REPORT_PREFIX.to_ascii_lowercase())
}

/// Every file under `dir`: (path inside it with backslashes, full path, size, mtime).
/// `rel` (backslash separated, as the state file keeps it) under `root`, one folder per part,
/// so the tree comes out the same on any OS.
fn under(root: &Path, rel: &str) -> PathBuf {
    rel.split('\\').filter(|c| !c.is_empty()).fold(root.to_path_buf(), |p, c| p.join(c))
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf, u64, i64)>) -> anyhow::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))?.flatten().collect();
    entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if skip(&name) {
            continue;
        }
        let r = if rel.is_empty() { name.clone() } else { format!("{rel}\\{name}") };
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            walk(&e.path(), &r, out)?;
        } else if md.is_file() {
            out.push((r, e.path(), md.len(), mtime_nanos(&md)));
        }
    }
    Ok(())
}

/// True when `child` is `parent` or somewhere under it (ignoring case and slash direction).
fn inside(child: &Path, parent: &Path) -> bool {
    let norm = |p: &Path| {
        let a = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        let mut s = a.to_string_lossy().replace('/', "\\").to_lowercase();
        if !s.ends_with('\\') {
            s.push('\\');
        }
        s
    };
    norm(child).starts_with(&norm(parent))
}

fn remove_parts(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            remove_parts(&p);
        } else if e.file_name().to_string_lossy().ends_with(PART_SUFFIX) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

fn load_state(target: &Path) -> HashMap<String, Record> {
    let mut m = HashMap::new();
    // Lossy: a line torn inside a multi-byte character (a crash mid-write) costs only that line.
    if let Ok(bytes) = std::fs::read(target.join(CLONE_STATE)) {
        for l in String::from_utf8_lossy(&bytes).lines() {
            if let Ok(r) = serde_json::from_str::<Record>(l) {
                m.insert(r.rel.to_lowercase(), r);
            }
        }
    }
    m
}

fn append_state(target: &Path, r: &Record) -> anyhow::Result<()> {
    let mut f = std::fs::OpenOptions::new().create(true).read(true).append(true).open(target.join(CLONE_STATE))?;
    let mut line = serde_json::to_string(r)?;
    line.push('\n');
    if !crate::manifest::ends_with_newline(&mut f)? {
        // A crash left half a line: end it, or this record joins it and is lost on load.
        line.insert(0, '\n');
    }
    f.write_all(line.as_bytes())?;
    f.sync_data()?;
    Ok(())
}

/// `IMG_0001 2.MP4`, `IMG_0001 3.MP4`, ...: the first name next to `p` that's free.
fn free_path(p: &Path) -> PathBuf {
    let dir = p.parent().unwrap_or(Path::new(""));
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..).map(|n| dir.join(format!("{stem} {n}{ext}"))).find(|c| !c.exists() && !part_of(c).exists()).unwrap()
}

fn part_of(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(PART_SUFFIX);
    PathBuf::from(s)
}

/// Copy `src` into the given part files, all at once. Returns what was read.
fn copy_to_parts(src: &Path, parts: &[PathBuf], on_bytes: &mut dyn FnMut(u64), cancel: &CancelToken) -> anyhow::Result<Copied> {
    let mut input = std::fs::File::open(src).with_context(|| format!("reading {}", src.display()))?;
    let mut files = Vec::new();
    for p in parts {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        files.push(std::fs::File::create(p).with_context(|| format!("writing {}", p.display()))?);
    }
    let c = {
        let mut writers: Vec<&mut dyn Write> = files.iter_mut().map(|f| f as &mut dyn Write).collect();
        copy_stream(&mut input, &mut writers, on_bytes, cancel)?
    };
    for f in &files {
        f.sync_all()?;
    }
    #[cfg(test)]
    for p in parts {
        crate::hash::test_fault(p);
    }
    Ok(c)
}

fn check(part: &Path, want: &Copied, cancel: &CancelToken) -> anyhow::Result<()> {
    crate::hash::verify_file(part, want, cancel)
}

/// Clone `opts.source` to every destination. Blocks; run it on a worker thread.
pub fn clone_folder(opts: &CloneOptions, progress: &mut dyn FnMut(&Progress), cancel: &CancelToken) -> anyhow::Result<CloneReport> {
    let started = Instant::now();
    let started_at = now();
    anyhow::ensure!(opts.source.is_dir(), "{} isn't a folder", opts.source.display());
    anyhow::ensure!(!opts.dests.is_empty(), "pick at least one destination");
    let targets = opts.targets();
    for t in &targets {
        anyhow::ensure!(!inside(t, &opts.source), "{} is inside the source", t.display());
    }
    for t in &targets {
        std::fs::create_dir_all(t).with_context(|| format!("making {}", t.display()))?;
        remove_parts(t);
    }
    let mut files = Vec::new();
    walk(&opts.source, "", &mut files)?;
    let total: u64 = files.iter().map(|f| f.2).sum();
    let mut states: Vec<HashMap<String, Record>> = targets.iter().map(|t| load_state(t)).collect();
    let mut rep = CloneReport { source: opts.source.clone(), targets: targets.clone(), files: files.len(), total_bytes: total, ..Default::default() };
    let mut done = 0u64;

    for (i, (rel, src, size, mtime)) in files.iter().enumerate() {
        if cancel.is_cancelled() {
            rep.cancelled = true;
            break;
        }
        let base = Progress { phase: Phase::Copying, item: i, items: files.len(), name: rel.clone(), item_bytes: 0, item_size: Some(*size), done_bytes: done, total_bytes: Some(total) };
        progress(&base);
        // Which destinations still need this file.
        let mut need = Vec::new();
        for (ti, t) in targets.iter().enumerate() {
            let have = states[ti].get(&rel.to_lowercase()).filter(|r| r.size == *size && r.mtime == *mtime).cloned();
            let dst = have.as_ref().map(|r| r.path(t)).unwrap_or_else(|| under(t, rel));
            let ok = match have {
                Some(r) => {
                    let len_ok = std::fs::metadata(&dst).map(|m| m.len() == *size).unwrap_or(false);
                    len_ok && (!opts.reverify_existing || hash_file(&dst, &mut |_| {}, cancel).map(|c| c.hash == r.hash).unwrap_or(false))
                }
                None => false,
            };
            if !ok {
                need.push(ti);
            }
        }
        if need.is_empty() {
            rep.already += 1;
            done += size;
            continue;
        }
        let parts: Vec<PathBuf> = need.iter().map(|&ti| part_of(&under(&targets[ti], rel))).collect();
        let mut on_bytes = |n: u64| progress(&Progress { item_bytes: n, done_bytes: done + n, ..base.clone() });
        let copied = match copy_to_parts(src, &parts, &mut on_bytes, cancel) {
            Ok(c) => c,
            Err(e) => {
                for p in &parts {
                    let _ = std::fs::remove_file(p);
                }
                if is_cancelled(&e) {
                    rep.cancelled = true;
                    break;
                }
                rep.failed.push(CloneFailure { rel: rel.clone(), target: None, error: format!("{e:#}") });
                done += size;
                continue;
            }
        };
        rep.bytes_read += copied.bytes;
        rep.bytes_written += copied.bytes * parts.len() as u64;
        progress(&Progress { phase: Phase::Verifying, item_bytes: copied.bytes, done_bytes: done + copied.bytes, ..base.clone() });
        let mut all_ok = true;
        for (k, &ti) in need.iter().enumerate() {
            let part = &parts[k];
            let mut res = check(part, &copied, cancel);
            if let Err(e) = &res {
                if is_cancelled(e) {
                    rep.cancelled = true;
                    all_ok = false;
                    break;
                }
                // Once more from the source, to this destination only.
                let again = copy_to_parts(src, std::slice::from_ref(part), &mut |_| {}, cancel);
                res = match again {
                    Ok(c2) if c2 == copied => {
                        rep.bytes_read += c2.bytes;
                        rep.bytes_written += c2.bytes;
                        check(part, &copied, cancel).map(|()| {
                            rep.retried += 1;
                        })
                    }
                    Ok(_) => Err(anyhow::anyhow!("the source read differently twice: the card or reader may be failing")),
                    Err(e) => Err(e),
                };
            }
            match res {
                Ok(()) => {
                    let t = &targets[ti];
                    // Our own earlier copy of this same source file (maybe damaged since) is
                    // replaced. Any other file already at the name is never overwritten: it may
                    // be another card's clip with the same name. Identical bytes are fine.
                    let ours = states[ti].get(&rel.to_lowercase()).filter(|r| r.size == *size && r.mtime == *mtime).map(|r| r.path(t));
                    let want = ours.clone().unwrap_or_else(|| under(t, rel));
                    let taken = ours.is_none()
                        && want.exists()
                        && !hash_file(&want, &mut |_| {}, cancel).is_ok_and(|c| c.hash == copied.hash && c.bytes == copied.bytes);
                    let dst = if taken { free_path(&want) } else { want };
                    std::fs::rename(part, &dst).with_context(|| format!("finishing {}", dst.display()))?;
                    // Backslash separated like `rel`, on any OS.
                    let stored = dst.strip_prefix(t).ok().map(|p| p.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("\\")).filter(|p| p != rel);
                    if taken {
                        rep.kept_both.push(CloneKeptBoth { rel: rel.clone(), target: t.clone(), kept_as: dst.clone() });
                    }
                    if let Ok(md) = std::fs::metadata(src) {
                        if let (Ok(t), Ok(f)) = (md.modified(), std::fs::File::options().write(true).open(&dst)) {
                            let _ = f.set_modified(t);
                        }
                    }
                    let r = Record { rel: rel.clone(), size: *size, mtime: *mtime, hash: copied.hash.clone(), stored };
                    append_state(&targets[ti], &r)?;
                    states[ti].insert(rel.to_lowercase(), r);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(part);
                    if is_cancelled(&e) {
                        rep.cancelled = true;
                        all_ok = false;
                        break;
                    }
                    all_ok = false;
                    rep.failed.push(CloneFailure { rel: rel.clone(), target: Some(targets[ti].clone()), error: format!("{e:#}") });
                }
            }
        }
        if rep.cancelled {
            for p in &parts {
                let _ = std::fs::remove_file(p);
            }
            break;
        }
        if all_ok {
            rep.copied += 1;
        }
        done += size;
    }
    rep.seconds = started.elapsed().as_secs_f64();
    progress(&Progress { phase: Phase::Done, item: files.len(), items: files.len(), name: String::new(), item_bytes: 0, item_size: None, done_bytes: done, total_bytes: Some(total) });
    let stamp = format!("{} {:02}-{:02}-{:02}", started_at.date(), started_at.hour, started_at.minute, started_at.second);
    for t in &targets {
        let p = t.join(format!("{REPORT_PREFIX} {stamp}.txt"));
        if std::fs::write(&p, report_text(&rep, t, &started_at.to_string())).is_ok() {
            rep.report_files.push(p);
        }
    }
    Ok(rep)
}

fn gb(b: u64) -> String {
    format!("{:.2} GB", b as f64 / 1e9)
}

fn disp(p: &Path) -> String {
    p.display().to_string().replace('/', "\\")
}

fn report_text(r: &CloneReport, target: &Path, started: &str) -> String {
    let mine: Vec<&CloneFailure> = r.failed.iter().filter(|f| f.target.as_deref().is_none_or(|t| t == target)).collect();
    let mins = (r.seconds / 60.0).floor();
    let mut l: Vec<String> = vec!["Razor Clone Report".into(), String::new()];
    l.push(format!("Source: {}", disp(&r.source)));
    l.push(format!("This copy: {}", disp(target)));
    if r.targets.len() > 1 {
        let others: Vec<String> = r.targets.iter().filter(|t| t.as_path() != target).map(|t| disp(t)).collect();
        l.push(format!("Other copies: {}", others.join(", ")));
    }
    l.push(format!("Started: {started}, took {}m {:02}s", mins as u64, (r.seconds - mins * 60.0).round() as u64));
    l.push(String::new());
    l.push(format!("Files on the source: {} ({})", r.files, gb(r.total_bytes)));
    l.push(format!("Copied and verified this run: {}", r.copied));
    l.push(format!("Already here and verified before: {}", r.already));
    if r.retried > 0 {
        l.push(format!("Matched only on the second copy: {}", r.retried));
    }
    l.push(format!("Failed: {}", mine.len()));
    l.push(String::new());
    if r.cancelled {
        l.push("Cancelled before the end. Run the clone again to finish; it skips what's done.".into());
    } else if mine.is_empty() {
        l.push("Every file was read back from this drive and its XXH3-128 checksum matched the source.".into());
    }
    for f in mine {
        l.push(format!("FAILED {}: {}", f.rel, f.error));
    }
    for k in r.kept_both.iter().filter(|k| k.target == target) {
        l.push(format!("KEPT BOTH {}: a different file already had that name here; this copy is {}", k.rel, disp(&k.kept_as)));
    }
    l.push(String::new());
    l.push(format!("Checksums for every file: {CLONE_STATE}"));
    l.join("\r\n") + "\r\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::{hash_bytes, CORRUPT_NEXT};
    use crate::testutil::*;

    fn card(root: &Path) -> PathBuf {
        let c = root.join("Card");
        put(&c.join(r"DCIM\100CANON\IMG_0001.CR3"), &pseudo_random(2_000_000, 11), Some("2026-12-05T12:00:00"));
        put(&c.join(r"DCIM\100CANON\MVI_0002.MP4"), &pseudo_random(9_000_000, 12), Some("2026-12-05T12:05:00"));
        put(&c.join(r"DCIM\100CANON\MVI_0003.MP4"), &pseudo_random(3_000_000, 13), Some("2026-12-05T12:09:00"));
        put(&c.join(r"PRIVATE\M4ROOT\STATUS.BIN"), b"status", None);
        put(&c.join("empty.txt"), b"", None);
        c
    }

    fn same_tree(a: &Path, b: &Path) {
        let (mut x, mut y) = (Vec::new(), Vec::new());
        walk(a, "", &mut x).unwrap();
        walk(b, "", &mut y).unwrap();
        assert_eq!(x.len(), y.len());
        for ((ra, pa, sa, ma), (rb, pb, sb, mb)) in x.iter().zip(&y) {
            assert_eq!((ra, sa), (rb, sb));
            assert_eq!(hash_bytes(&std::fs::read(pa).unwrap()), hash_bytes(&std::fs::read(pb).unwrap()), "{ra}");
            assert_eq!(ma / 1_000_000_000, mb / 1_000_000_000, "{ra} keeps its time");
        }
    }

    #[test]
    fn clones_to_two_drives_and_resumes() {
        let dir = scratch("clone");
        let src = card(&dir);
        let opts = CloneOptions::new(&src, vec![dir.join("A"), dir.join("B")]);
        let targets = opts.targets();
        assert_eq!(targets[0], dir.join(r"A\Card"));

        // Stop partway through the third file.
        let cancel = CancelToken::new();
        let r1 = clone_folder(&opts, &mut |p| {
            if p.item == 2 && p.item_bytes > 0 {
                cancel.cancel();
            }
        }, &cancel)
        .unwrap();
        assert!(r1.cancelled);
        assert_eq!(r1.copied, 2);
        for t in &targets {
            assert!(t.join(r"DCIM\100CANON\MVI_0002.MP4").exists());
            assert!(!t.join(r"DCIM\100CANON\MVI_0003.MP4").exists());
            assert!(!part_of(&t.join(r"DCIM\100CANON\MVI_0003.MP4")).exists(), "no half file left");
            assert!(r1.report_files.iter().any(|f| f.starts_with(t)));
        }

        // Run it again: the first two are skipped, the rest lands.
        let r2 = clone_folder(&opts, &mut |_| {}, &CancelToken::new()).unwrap();
        assert!(r2.ok(), "{:?}", r2.failed);
        assert_eq!((r2.already, r2.copied, r2.files), (2, 3, 5));
        for t in &targets {
            same_tree(&src, t);
        }
        let text = std::fs::read_to_string(&r2.report_files[0]).unwrap();
        assert!(text.contains("checksum matched the source"), "{text}");

        // Nothing changed: a third run copies nothing, even re-hashing everything.
        let r3 = clone_folder(&CloneOptions { reverify_existing: true, ..opts.clone() }, &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!((r3.already, r3.copied), (5, 0));

        // A copy damaged after the fact gets caught by a re-verify and copied again.
        let victim = targets[1].join(r"DCIM\100CANON\MVI_0002.MP4");
        let mut bytes = std::fs::read(&victim).unwrap();
        bytes[1000] ^= 0xFF;
        std::fs::write(&victim, bytes).unwrap();
        let r4 = clone_folder(&CloneOptions { reverify_existing: true, ..opts.clone() }, &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!((r4.already, r4.copied), (4, 1));
        same_tree(&src, &targets[1]);

        // A changed source file is copied again, beside the old copy (never over it).
        put(&src.join("empty.txt"), b"not empty now", Some("2026-12-06T12:00:00"));
        let r5 = clone_folder(&opts, &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!((r5.copied, r5.kept_both.len()), (1, 2));
        for t in &targets {
            assert_eq!(std::fs::read(t.join("empty.txt")).unwrap(), b"");
            assert_eq!(std::fs::read(t.join("empty 2.txt")).unwrap(), b"not empty now");
        }
    }

    #[test]
    fn checksum_catches_a_bad_write() {
        let dir = scratch("clone-bad");
        let src = card(&dir);
        let opts = CloneOptions::new(&src, vec![dir.join("A")]);
        // One bad write: the retry fixes it.
        CORRUPT_NEXT.with(|c| c.set(1));
        let r = clone_folder(&opts, &mut |_| {}, &CancelToken::new()).unwrap();
        assert!(r.ok(), "{:?}", r.failed);
        assert_eq!(r.retried, 1);
        same_tree(&src, &opts.targets()[0]);

        // Two bad writes in a row on a fresh destination: that file fails, nothing half-done stays.
        let opts2 = CloneOptions::new(&src, vec![dir.join("B")]);
        CORRUPT_NEXT.with(|c| c.set(2));
        let r = clone_folder(&opts2, &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!(r.failed.len(), 1, "{:?}", r.failed);
        assert!(r.failed[0].error.contains("doesn't match"), "{}", r.failed[0].error);
        let t = &opts2.targets()[0];
        assert!(!under(&t, &r.failed[0].rel).exists());
        assert!(!part_of(&under(&t, &r.failed[0].rel)).exists());
        let text = std::fs::read_to_string(&r.report_files[0]).unwrap();
        assert!(text.contains("FAILED"), "{text}");
        // And the next run fixes it.
        let r = clone_folder(&opts2, &mut |_| {}, &CancelToken::new()).unwrap();
        assert!(r.ok());
        same_tree(&src, t);
    }

    #[test]
    fn resume_survives_a_torn_state_line() {
        // Files at the card's root, so the test reads the same on any OS.
        let dir = scratch("clone-torn");
        let src = dir.join("Card");
        put(&src.join("Caf\u{e9} A.MP4"), &pseudo_random(100_000, 21), Some("2026-12-05T12:00:00"));
        put(&src.join("Caf\u{e9} B.MP4"), &pseudo_random(120_000, 22), Some("2026-12-05T12:01:00"));
        let opts = CloneOptions::new(&src, vec![dir.join("A")]);
        let state = opts.targets()[0].join(CLONE_STATE);
        let tear = |cut: &dyn Fn(&str) -> usize| {
            let line = serde_json::to_string(&Record { rel: "Caf\u{e9} C.MP4".into(), size: 1, mtime: 1, hash: "x".into(), stored: None }).unwrap();
            let mut f = std::fs::OpenOptions::new().append(true).open(&state).unwrap();
            f.write_all(&line.as_bytes()[..cut(&line)]).unwrap();
        };
        let r = clone_folder(&opts, &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!(r.copied, 2);

        // A crash mid-line, inside the two bytes of the accented letter.
        tear(&|s| s.find('\u{e9}').unwrap() + 1);
        let r = clone_folder(&opts, &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!((r.already, r.copied), (2, 0), "the finished files stay done");

        // A crash mid-line, then a new file on the card: its record must not join the torn line.
        tear(&|s| s.len() / 2);
        put(&src.join("Caf\u{e9} D.MP4"), &pseudo_random(90_000, 23), Some("2026-12-05T12:02:00"));
        let r = clone_folder(&opts, &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!((r.already, r.copied), (2, 1));
        let r = clone_folder(&opts, &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!((r.already, r.copied), (3, 0), "the new file's record survived");
    }

    /// Two cards cloned into the same folder (a card at E: always gets "Drive E") both have a
    /// DSC0001.MP4. The second clone used to replace the first card's clip with its own.
    #[test]
    fn a_second_card_with_the_same_names_never_overwrites_the_first() {
        let dir = scratch("clone-two-cards");
        let (a, b) = (dir.join("one").join("Card"), dir.join("two").join("Card"));
        let first = pseudo_random(300_000, 21);
        let second = pseudo_random(200_000, 22);
        put(&a.join("DSC0001.MP4"), &first, Some("2026-12-01T10:00:00"));
        put(&a.join("same.txt"), b"same", Some("2026-12-01T10:00:00"));
        put(&b.join("DSC0001.MP4"), &second, Some("2026-12-02T10:00:00"));
        put(&b.join("same.txt"), b"same", Some("2026-12-02T10:00:00"));
        let dest = dir.join("Dest");
        let r1 = clone_folder(&CloneOptions::new(&a, vec![dest.clone()]), &mut |_| {}, &CancelToken::new()).unwrap();
        assert!(r1.ok());
        let r2 = clone_folder(&CloneOptions::new(&b, vec![dest.clone()]), &mut |_| {}, &CancelToken::new()).unwrap();
        assert!(r2.ok(), "{:?}", r2.failed);
        let t = &r2.targets[0];
        assert_eq!(std::fs::read(t.join("DSC0001.MP4")).unwrap(), first, "first card's clip was overwritten");
        assert_eq!(std::fs::read(t.join("DSC0001 2.MP4")).unwrap(), second);
        // Identical bytes under the same name are just recorded, not duplicated.
        assert!(!t.join("same 2.txt").exists());
        assert_eq!(r2.kept_both.len(), 1);
        assert_eq!(r2.kept_both[0].kept_as, t.join("DSC0001 2.MP4"));
        let report = std::fs::read_to_string(&r2.report_files[0]).unwrap();
        assert!(report.contains("KEPT BOTH DSC0001.MP4"), "{report}");
        // Running the second clone again copies nothing more.
        let r3 = clone_folder(&CloneOptions::new(&b, vec![dest.clone()]), &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!((r3.copied, r3.already, r3.kept_both.len()), (0, 2, 0));
        assert!(!t.join("DSC0001 3.MP4").exists());
    }

    #[test]
    fn refuses_a_destination_inside_the_source() {
        let dir = scratch("clone-inside");
        let src = card(&dir);
        assert!(clone_folder(&CloneOptions::new(&src, vec![src.join("Backup")]), &mut |_| {}, &CancelToken::new()).is_err());
        assert!(clone_folder(&CloneOptions::new(&src, vec![]), &mut |_| {}, &CancelToken::new()).is_err());
    }
}
