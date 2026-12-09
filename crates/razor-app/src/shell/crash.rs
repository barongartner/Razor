//! No work lost to a crash.
//!
//! - `track` keeps a copy of the open project (the same `Arc` the engine and Ask AI get on
//!   every revision), so a panic never has to touch the UI thread's state.
//! - `install_panic_hook` writes, before the process goes down: a crash autosave of that
//!   project through the normal autosave path (razor-core's `VersionStore` in the Autosave
//!   folder, same name and rotation as the two-minute autosave), and a crash log under
//!   `<Razor root>\Crash` (the panic, where, the thread, a backtrace, GPU error counts). A panic
//!   on the UI thread also leaves `Crash\Pending.json`, so the next start offers to reopen that
//!   autosave (`pending`, `dismiss`).
//! - Worker thread panics (decode, render) don't end the app; they still get a log and an
//!   autosave, but no reopen offer.

use super::paths;
use super::project_io::{sanitize, AUTOSAVE_KEEP};
use razor_core::Project;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// What the panic hook saves.
struct Tracked {
    project: Arc<Project>,
    path: Option<PathBuf>,
}

fn tracked() -> &'static Mutex<Option<Tracked>> {
    static T: Mutex<Option<Tracked>> = Mutex::new(None);
    &T
}

/// The project as it is now (call on every revision, and when the file path changes).
pub fn track(project: Arc<Project>, path: Option<PathBuf>) {
    let mut g = tracked().lock().unwrap_or_else(|p| p.into_inner());
    *g = Some(Tracked { project, path });
}

/// The revision `track` last saw.
#[cfg(test)]
fn tracked_revision() -> Option<u64> {
    tracked().lock().ok().and_then(|g| g.as_ref().map(|t| t.project.revision))
}

/// `track` only when the revision or the file changed; `make` gives the project copy.
pub fn track_if_changed(revision: u64, path: Option<&Path>, make: impl FnOnce() -> Arc<Project>) {
    let same = tracked().lock().ok().is_some_and(|g| g.as_ref().is_some_and(|t| t.project.revision == revision && t.path.as_deref() == path));
    if !same {
        track(make(), path.map(Path::to_path_buf));
    }
}

/// The reopen offer the next start reads.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    /// The crash autosave.
    pub autosave: PathBuf,
    /// The project file that was open (Save goes back there after a reopen).
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    pub name: String,
    pub log: PathBuf,
    /// Unix milliseconds.
    pub when_ms: u64,
    pub message: String,
}

/// What one crash wrote.
#[derive(Clone, Debug, Default)]
pub struct CrashFiles {
    pub autosave: Option<PathBuf>,
    pub log: Option<PathBuf>,
    pub pending: Option<PathBuf>,
}

pub fn crash_dir_in(root: &Path) -> PathBuf {
    root.join("Crash")
}

fn pending_file(root: &Path) -> PathBuf {
    crash_dir_in(root).join("Pending.json")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Save `project` the way the two-minute autosave does. When it matches the newest autosave
/// (nothing changed since), that one is the crash autosave.
pub fn crash_autosave(autosave_dir: &Path, project: &Project) -> std::io::Result<PathBuf> {
    let store = razor_core::VersionStore::new(autosave_dir.to_path_buf(), &sanitize(&project.name), AUTOSAVE_KEEP);
    match store.save(project)? {
        Some(v) => Ok(v.path),
        None => store.latest()?.map(|v| v.path).ok_or_else(|| std::io::Error::other("autosave store is empty")),
    }
}

/// Write the crash autosave, the log and (for a crash that ends the app) the reopen marker
/// under `root`. Never panics; whatever fails is noted in the log.
pub fn write_crash(root: &Path, project: Option<(&Project, Option<&Path>)>, report: &str, fatal: bool) -> CrashFiles {
    let mut files = CrashFiles::default();
    let mut notes = String::new();
    let dir = crash_dir_in(root);
    let _ = std::fs::create_dir_all(&dir);
    if let Some((p, _)) = project {
        match crash_autosave(&root.join("Autosave"), p) {
            Ok(a) => files.autosave = Some(a),
            Err(e) => notes.push_str(&format!("\nCrash autosave failed: {e}")),
        }
    } else {
        notes.push_str("\nNo project was open to save.");
    }
    let when = now_ms();
    let log = dir.join(format!("Crash {}.log", razor_core::versions::stamp(when)));
    let mut text = String::new();
    text.push_str(&format!("Razor {} crashed at {} UTC\n", env!("CARGO_PKG_VERSION"), razor_core::versions::stamp(when)));
    if let Some((p, path)) = project {
        text.push_str(&format!("Project: {} (revision {})", p.name, p.revision));
        if let Some(path) = path {
            text.push_str(&format!(", file {}", path.display()));
        }
        text.push('\n');
    }
    if let Some(a) = &files.autosave {
        text.push_str(&format!("Crash autosave: {}\n", a.display()));
    }
    let gpu = razor_gpu::health::stats();
    if gpu.total() > 0 {
        text.push_str(&format!("GPU errors so far: {}\n", gpu.summary()));
        if let Some(l) = &gpu.last {
            text.push_str(&format!("Last GPU error: {l}\n"));
        }
    }
    text.push_str(&notes);
    text.push('\n');
    text.push_str(report);
    if std::fs::write(&log, &text).is_ok() {
        files.log = Some(log.clone());
    }
    if fatal {
        if let Some(a) = &files.autosave {
            let first = report.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
            let pend = Pending {
                autosave: a.clone(),
                project_path: project.and_then(|p| p.1.map(Path::to_path_buf)),
                name: project.map(|p| p.0.name.clone()).unwrap_or_default(),
                log: log.clone(),
                when_ms: when,
                message: first,
            };
            let f = pending_file(root);
            if serde_json::to_string_pretty(&pend).ok().and_then(|j| std::fs::write(&f, j).ok()).is_some() {
                files.pending = Some(f);
            }
        }
    }
    files
}

/// The reopen offer left by the last crash, if its autosave is still there.
pub fn pending_in(root: &Path) -> Option<Pending> {
    let p: Pending = serde_json::from_str(&std::fs::read_to_string(pending_file(root)).ok()?).ok()?;
    p.autosave.is_file().then_some(p)
}

/// The offer was answered (either way): it isn't shown again.
pub fn dismiss_in(root: &Path) {
    let f = pending_file(root);
    if f.exists() {
        let done = crash_dir_in(root).join(format!("Answered {}.json", razor_core::versions::stamp(now_ms())));
        if std::fs::rename(&f, done).is_err() {
            let _ = std::fs::remove_file(&f);
        }
    }
}

pub fn pending() -> Option<Pending> {
    pending_in(&paths::root())
}

pub fn dismiss() {
    dismiss_in(&paths::root())
}

/// The panic as text: message, place, thread and a backtrace.
pub fn panic_report(info: &std::panic::PanicHookInfo<'_>, thread: &str) -> String {
    let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "(no message)".to_string()
    };
    let at = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
    let bt = std::backtrace::Backtrace::force_capture();
    format!("Panic on thread '{thread}' at {at}:\n{msg}\n\nBacktrace:\n{bt}\n")
}

/// Write crash files on any panic, then run the previous hook (which prints the panic). Once.
pub fn install_panic_hook() {
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        static BUSY: AtomicBool = AtomicBool::new(false);
        // A panic inside the hook (or two threads at once) only runs the default hook.
        if !BUSY.swap(true, Ordering::AcqRel) {
            let t = std::thread::current();
            let thread = t.name().unwrap_or("unnamed").to_string();
            // The UI thread is "main"; its panic ends the app.
            let fatal = thread == "main";
            let report = panic_report(info, &thread);
            // try_lock: the panic may have happened while `track` held the lock.
            let snap = match tracked().try_lock() {
                Ok(g) => g.as_ref().map(|t| (t.project.clone(), t.path.clone())),
                Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().as_ref().map(|t| (t.project.clone(), t.path.clone())),
                Err(_) => None,
            };
            let files = write_crash(&paths::root(), snap.as_ref().map(|(p, path)| (&**p, path.as_deref())), &report, fatal);
            eprintln!(
                "Razor: crash on thread '{thread}'. Crash autosave: {}. Log: {}",
                files.autosave.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into()),
                files.log.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into())
            );
            BUSY.store(false, Ordering::Release);
        }
        prev(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let base = if Path::new(r"F:\Space\tmp").is_dir() { PathBuf::from(r"F:\Space\tmp") } else { std::env::temp_dir() };
        let d = base.join(format!("razor-crash-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_fatal_crash_saves_the_project_and_offers_it_back() {
        let root = scratch("fatal");
        let mut p = Project::new("Mustangs: Reel");
        p.revision = 42;
        let file = root.join("Mustangs.razorproj");
        let files = write_crash(&root, Some((&p, Some(&file))), "Panic on thread 'main' at x.rs:1:1:\nboom\n", true);
        let a = files.autosave.clone().expect("autosave written");
        // Through the normal autosave path: the Autosave folder, the project's sanitized name.
        assert_eq!(a.parent().unwrap(), root.join("Autosave"));
        assert!(a.file_name().unwrap().to_string_lossy().starts_with("Mustangs  Reel "));
        let back = Project::load(&a).unwrap();
        assert_eq!(back.name, "Mustangs: Reel");
        let log = std::fs::read_to_string(files.log.unwrap()).unwrap();
        assert!(log.contains("boom") && log.contains("revision 42") && log.contains("Crash autosave"));
        let pend = pending_in(&root).expect("reopen offer");
        assert_eq!(pend.autosave, a);
        assert_eq!(pend.project_path.as_deref(), Some(file.as_path()));
        assert_eq!(pend.message, "Panic on thread 'main' at x.rs:1:1:");
        // Answered once, never again; the marker is kept for the record.
        dismiss_in(&root);
        assert!(pending_in(&root).is_none());
        assert!(std::fs::read_dir(crash_dir_in(&root)).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("Answered ")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unchanged_project_reuses_the_newest_autosave() {
        let root = scratch("same");
        let p = Project::new("Same");
        let first = crash_autosave(&root.join("Autosave"), &p).unwrap();
        let again = crash_autosave(&root.join("Autosave"), &p).unwrap();
        assert_eq!(first, again);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worker_panics_log_and_save_but_offer_nothing() {
        let root = scratch("worker");
        let p = Project::new("Worker");
        let files = write_crash(&root, Some((&p, None)), "Panic on thread 'razor-decode'", false);
        assert!(files.autosave.is_some() && files.log.is_some());
        assert!(files.pending.is_none());
        assert!(pending_in(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_project_still_logs() {
        let root = scratch("none");
        let files = write_crash(&root, None, "boom", true);
        assert!(files.autosave.is_none());
        assert!(std::fs::read_to_string(files.log.unwrap()).unwrap().contains("No project was open"));
        // Nothing to reopen.
        assert!(pending_in(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_autosave_is_not_offered() {
        let root = scratch("gone");
        let p = Project::new("Gone");
        let files = write_crash(&root, Some((&p, None)), "boom", true);
        std::fs::remove_file(files.autosave.unwrap()).unwrap();
        assert!(pending_in(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn track_keeps_the_latest() {
        let mut p = Project::new("T");
        p.revision = 3;
        track(Arc::new(p.clone()), None);
        assert_eq!(tracked_revision(), Some(3));
        p.revision = 4;
        track(Arc::new(p), Some(PathBuf::from("x.razorproj")));
        assert_eq!(tracked_revision(), Some(4));
    }
}
