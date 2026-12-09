//! Recent projects on the taskbar icon's jump list (Windows). Each entry is a shell link to
//! Razor.exe with the project as its argument, so it works even with the file association off,
//! and a click while Razor is open goes through the single-instance handoff.
//!
//! The list is rebuilt on a background thread whenever File > Open Recent changes.

use std::path::{Path, PathBuf};

/// How many projects the jump list shows (Windows may show fewer).
pub const MAX: usize = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    /// What the jump list shows: the project's file name without the extension.
    pub title: String,
    /// Razor.exe's arguments: the quoted path.
    pub args: String,
}

/// The jump list entries for a recent list: projects that still exist, newest first.
pub fn items(recent: &[PathBuf], exists: impl Fn(&Path) -> bool) -> Vec<Item> {
    recent
        .iter()
        .filter(|p| exists(p))
        .take(MAX)
        .map(|p| Item {
            path: p.clone(),
            title: p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string()),
            args: format!("\"{}\"", p.display()),
        })
        .collect()
}

/// Keeps the jump list in step with the recent list without redoing it every frame.
#[derive(Default)]
pub struct Sync {
    shown: Option<Vec<PathBuf>>,
}

impl Sync {
    /// Push `recent` to the jump list when it changed since the last push.
    pub fn update(&mut self, recent: &[PathBuf]) {
        if self.shown.as_deref() == Some(recent) {
            return;
        }
        self.shown = Some(recent.to_vec());
        let recent = recent.to_vec();
        let _ = std::thread::Builder::new().name("razor-jumplist".into()).spawn(move || {
            let list = items(&recent, |p| p.is_file());
            if let Err(e) = super::set_jump_list(&list) {
                eprintln!("Razor: jump list not updated: {e}");
            }
        });
    }

    /// True when `recent` would need a push.
    pub fn stale(&self, recent: &[PathBuf]) -> bool {
        self.shown.as_deref() != Some(recent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_projects_are_left_out() {
        let recent: Vec<PathBuf> = vec!["/p/Wedding.razorproj".into(), "/p/Gone.razorproj".into(), "/p/Vlog 12.razorproj".into()];
        let it = items(&recent, |p| !p.to_string_lossy().contains("Gone"));
        assert_eq!(it.len(), 2);
        assert_eq!(it[0].title, "Wedding");
        assert_eq!(it[1].title, "Vlog 12");
        assert_eq!(it[1].args, format!("\"{}\"", recent[2].display()));
    }

    #[test]
    fn at_most_max_entries() {
        let recent: Vec<PathBuf> = (0..30).map(|i| PathBuf::from(format!("/p/{i}.razorproj"))).collect();
        assert_eq!(items(&recent, |_| true).len(), MAX);
    }

    #[test]
    fn sync_only_pushes_changes() {
        let mut s = Sync::default();
        let a = vec![PathBuf::from("/nope/a.razorproj")];
        assert!(s.stale(&a));
        s.update(&a);
        assert!(!s.stale(&a));
        assert!(s.stale(&[]));
    }
}
