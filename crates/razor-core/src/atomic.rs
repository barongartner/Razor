//! Crash-safe file replacement with Windows in mind. A save writes a temp file next to the
//! target, flushes it to disk, then renames it over the target, so the target is always either
//! the old file or the new one, never half of each.
//!
//! Windows makes the rename fail for a moment when something else has the target open without
//! delete sharing (Defender scanning the file we just wrote, the search indexer, a backup tool,
//! Explorer's preview). Those errors (access denied, sharing violation, lock violation) are
//! retried with a growing delay for a few seconds before the save gives up. A save that gives
//! up removes its temp file and leaves the target untouched.
//!
//! With `keep_backup`, the file being replaced is first copied to `<name>.bak` (itself written
//! through a temp file), so there's always one previous good save to fall back to. `backup_check`
//! stops a corrupt target from overwriting a good backup.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Copy, Clone, Debug)]
pub struct SaveOptions {
    /// Copy the file being replaced to `<name>.bak` first.
    pub keep_backup: bool,
    /// Only refresh the backup when the current target passes this (a project save checks it's
    /// JSON with a version). None backs up whatever is there.
    pub backup_check: Option<fn(&[u8]) -> bool>,
    /// Extra attempts after a rename fails because the target is briefly locked.
    pub retries: u32,
    /// First wait between attempts; doubles each time up to `max_delay`.
    pub retry_delay: Duration,
    pub max_delay: Duration,
    /// Flush file data (and on Unix the folder) to the disk before returning. Off only in tests
    /// that don't care about power loss.
    pub fsync: bool,
}

impl Default for SaveOptions {
    fn default() -> Self {
        // 25 + 50 + 100 + 200 + 400 * 8 ms: about 3.6 s of waiting at most.
        SaveOptions {
            keep_backup: true,
            backup_check: None,
            retries: 12,
            retry_delay: Duration::from_millis(25),
            max_delay: Duration::from_millis(400),
            fsync: true,
        }
    }
}

impl SaveOptions {
    /// No backup (version snapshots, journals): just the atomic replace with retries.
    pub fn no_backup() -> Self {
        SaveOptions { keep_backup: false, ..Default::default() }
    }
}

/// What a save did besides replacing the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SaveOutcome {
    /// Rename attempts it took (1 when nothing was in the way).
    pub attempts: u32,
    /// The backup written, when one was.
    pub backup: Option<PathBuf>,
    /// Why the backup wasn't refreshed (the old one, if any, is still there).
    pub backup_skipped: Option<String>,
}

/// `Reel.razorproj` -> `Reel.razorproj.bak`.
pub fn backup_path(path: &Path) -> PathBuf {
    append_ext(path, "bak")
}

fn append_ext(path: &Path, ext: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".");
    s.push(ext);
    PathBuf::from(s)
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A temp name next to `path` no other save (this process or another) is using:
/// `Reel.razorproj.<pid>-<n>.tmp`.
pub fn temp_path(path: &Path) -> PathBuf {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    append_ext(path, &format!("{}-{n}.tmp", std::process::id()))
}

/// True for errors that mean "someone else has the file open right now": worth another try.
pub fn is_transient_lock(e: &io::Error) -> bool {
    #[cfg(windows)]
    {
        // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION,
        // ERROR_USER_MAPPED_FILE, ERROR_DELETE_PENDING.
        if let Some(code) = e.raw_os_error() {
            return matches!(code, 5 | 32 | 33 | 1224 | 303);
        }
    }
    matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
}

/// Replace `path` with `bytes` atomically. See the module docs.
pub fn write_atomic(path: &Path, bytes: &[u8], opts: &SaveOptions) -> io::Result<SaveOutcome> {
    write_atomic_with(path, bytes, opts, &mut |a, b| fs::rename(a, b))
}

/// `write_atomic` with the rename step swapped out (tests play a locked file with it).
pub fn write_atomic_with(
    path: &Path,
    bytes: &[u8],
    opts: &SaveOptions,
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<SaveOutcome> {
    let mut out = SaveOutcome::default();
    let tmp = temp_path(path);
    if let Err(e) = write_file(&tmp, bytes, opts.fsync) {
        let _ = fs::remove_file(&tmp);
        return Err(io::Error::new(e.kind(), format!("couldn't write {}: {e}", tmp.display())));
    }

    if opts.keep_backup {
        match refresh_backup(path, opts, rename) {
            Ok(b) => out.backup = b,
            Err(why) => out.backup_skipped = Some(why),
        }
    }

    match rename_with_retry(&tmp, path, opts, rename) {
        Ok(n) => out.attempts = n,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    }
    if opts.fsync {
        sync_dir(path);
    }
    Ok(out)
}

fn write_file(path: &Path, bytes: &[u8], fsync: bool) -> io::Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(bytes)?;
    f.flush()?;
    if fsync {
        f.sync_all()?;
    }
    Ok(())
}

fn rename_with_retry(
    from: &Path,
    to: &Path,
    opts: &SaveOptions,
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<u32> {
    let mut delay = opts.retry_delay;
    let mut attempt = 0;
    loop {
        attempt += 1;
        match rename(from, to) {
            Ok(()) => return Ok(attempt),
            Err(e) if is_transient_lock(&e) && attempt <= opts.retries => {
                std::thread::sleep(delay);
                delay = (delay * 2).min(opts.max_delay);
            }
            Err(e) => {
                let why = if is_transient_lock(&e) {
                    format!(
                        "{} is locked by another program (antivirus, indexer or backup?) and stayed locked through {attempt} tries: {e}",
                        to.display()
                    )
                } else {
                    format!("couldn't replace {}: {e}", to.display())
                };
                return Err(io::Error::new(e.kind(), why));
            }
        }
    }
}

/// Copy the current target to `<name>.bak` through a temp file. Ok(None) when there's no
/// target yet; Err(reason) when the backup was skipped (the save itself goes ahead).
fn refresh_backup(
    path: &Path,
    opts: &SaveOptions,
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<Option<PathBuf>, String> {
    let current = match read_with_retry(path, opts) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("couldn't read {} to back it up: {e}", path.display())),
    };
    if let Some(check) = opts.backup_check {
        if !check(&current) {
            return Err(format!("{} doesn't look like a good save, so the old backup is kept", path.display()));
        }
    }
    let bak = backup_path(path);
    let tmp = temp_path(&bak);
    if let Err(e) = write_file(&tmp, &current, opts.fsync) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("couldn't write the backup: {e}"));
    }
    match rename_with_retry(&tmp, &bak, opts, rename) {
        Ok(_) => Ok(Some(bak)),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e.to_string())
        }
    }
}

/// Read a whole file, retrying while it's briefly locked.
pub fn read_with_retry(path: &Path, opts: &SaveOptions) -> io::Result<Vec<u8>> {
    let mut delay = opts.retry_delay;
    let mut attempt = 0;
    loop {
        attempt += 1;
        match fs::read(path) {
            Err(e) if is_transient_lock(&e) && attempt <= opts.retries => {
                std::thread::sleep(delay);
                delay = (delay * 2).min(opts.max_delay);
            }
            r => return r,
        }
    }
}

/// Make the rename itself durable (Unix needs the folder flushed; Windows has no equivalent
/// and NTFS journals the rename).
fn sync_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}
