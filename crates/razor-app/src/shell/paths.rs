//! Where Razor keeps its files. Everything lives under F:\Space\Razor (C: is full); on a machine
//! without that folder it falls back to the per-user data folder.
//!
//! `RAZOR_ROOT=<dir>` moves all of it (settings, recent list, autosave, projects, caches,
//! Claude's work folder). Screenshot runs (`RAZOR_SHOT`) without `RAZOR_ROOT` get a fresh
//! throwaway root, so scripted runs never touch the real Settings.json, recent list or
//! autosaves.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

/// The root for these settings: an explicit `RAZOR_ROOT` wins; a shot run gets `scratch`;
/// otherwise the usual place.
fn pick_root(explicit: Option<String>, shot: bool, scratch: impl FnOnce() -> PathBuf, usual: impl FnOnce() -> PathBuf) -> PathBuf {
    match explicit {
        Some(r) => PathBuf::from(r),
        None if shot => scratch(),
        None => usual(),
    }
}

/// A new, empty folder for one shot run (F:\Space\tmp when it exists, never C:'s temp there).
fn scratch_root() -> PathBuf {
    let base = if Path::new(r"F:\Space\tmp").is_dir() { PathBuf::from(r"F:\Space\tmp") } else { std::env::temp_dir() };
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = base.join(format!("razor-shot-{}-{stamp}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn usual_root() -> PathBuf {
    let f = PathBuf::from(r"F:\Space\Razor");
    if f.is_dir() {
        return f;
    }
    directories::ProjectDirs::from("", "", "Razor").map(|d| d.data_dir().to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
}

pub fn root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let r = pick_root(env("RAZOR_ROOT"), env("RAZOR_SHOT").is_some(), scratch_root, usual_root);
        if env("RAZOR_SHOT").is_some() {
            eprintln!("Razor: files under {}", r.display());
        }
        r
    })
    .clone()
}

pub fn autosave_dir() -> PathBuf {
    root().join("Autosave")
}

/// A copy of every manual save, newest `SAVED_KEEP` per project (File > Revert To...).
pub fn versions_dir() -> PathBuf {
    root().join("Versions")
}

pub fn settings_dir() -> PathBuf {
    root().join("Settings")
}

pub fn settings_file() -> PathBuf {
    settings_dir().join("Settings.json")
}

pub fn projects_dir() -> PathBuf {
    root().join("Projects")
}

/// Where exports of a project that was never saved go: `<root>/Exports` when Razor has its own
/// root (F:\Space\Razor, or `RAZOR_ROOT`), so nothing lands on C: (full on Baron's PC). On a
/// machine with neither, None: the caller falls back to the user's Videos folder.
pub fn exports_dir() -> Option<PathBuf> {
    pick_exports(env("RAZOR_ROOT").is_some() || env("RAZOR_SHOT").is_some() || Path::new(r"F:\Space\Razor").is_dir(), root())
}

fn pick_exports(own_root: bool, root: PathBuf) -> Option<PathBuf> {
    own_root.then(|| root.join("Exports"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shot_runs_never_use_the_real_root() {
        let real = || PathBuf::from("real");
        let tmp = || PathBuf::from("tmp");
        assert_eq!(pick_root(None, false, tmp, real), PathBuf::from("real"));
        assert_eq!(pick_root(None, true, tmp, real), PathBuf::from("tmp"));
        assert_eq!(pick_root(Some("mine".into()), true, tmp, real), PathBuf::from("mine"));
        assert_eq!(pick_root(Some("mine".into()), false, tmp, real), PathBuf::from("mine"));
    }

    #[test]
    fn exports_of_unsaved_projects_stay_under_razors_root() {
        assert_eq!(pick_exports(true, PathBuf::from("F:/Space/Razor")), Some(PathBuf::from("F:/Space/Razor").join("Exports")));
        assert_eq!(pick_exports(false, PathBuf::from("appdata")), None);
    }

    #[test]
    fn scratch_roots_are_fresh_and_empty() {
        let (a, b) = (scratch_root(), scratch_root());
        assert_ne!(a, b);
        assert!(a.is_dir() && std::fs::read_dir(&a).unwrap().next().is_none());
        let _ = (std::fs::remove_dir(&a), std::fs::remove_dir(&b));
    }
}
