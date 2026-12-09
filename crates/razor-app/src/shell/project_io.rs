//! Saving, opening, autosave, recent projects and app settings. Disk work and file dialogs run
//! on background threads; results come back through a channel and wake the UI.

use super::paths;
use crossbeam_channel::{unbounded, Receiver, Sender};
use razor_core::Project;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const AUTOSAVE_EVERY: Duration = Duration::from_secs(120);
pub const AUTOSAVE_KEEP: usize = 10;
pub const RECENT_KEEP: usize = 12;

fn yes() -> bool {
    true
}

/// Everything Razor remembers between runs (F:\Space\Razor\Settings\Settings.json).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub recent: Vec<PathBuf>,
    /// Shortcuts that differ from Premiere's defaults.
    #[serde(default)]
    pub keymap: BTreeMap<String, Vec<String>>,
    /// Dock layout per page.
    #[serde(default)]
    pub layouts: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub page: String,
    #[serde(default = "yes")]
    pub snapping: bool,
    #[serde(default = "yes")]
    pub linked_selection: bool,
    #[serde(default)]
    pub safe_margins: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            recent: Vec::new(),
            keymap: BTreeMap::new(),
            layouts: BTreeMap::new(),
            page: "edit".into(),
            snapping: true,
            linked_selection: true,
            safe_margins: false,
        }
    }
}

impl Settings {
    pub fn load_from(path: &Path) -> Settings {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn load() -> Settings {
        Settings::load_from(&paths::settings_file())
    }
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, path)
    }
    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&paths::settings_file())
    }
    pub fn add_recent(&mut self, p: &Path) {
        self.recent.retain(|r| r != p);
        self.recent.insert(0, p.to_path_buf());
        self.recent.truncate(RECENT_KEEP);
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Open,
    SaveAs,
    Import,
}

pub enum IoEvent {
    Saved { path: PathBuf, revision: u64, autosave: bool },
    SaveFailed { path: PathBuf, error: String, autosave: bool },
    Opened { path: PathBuf, project: Box<Project> },
    OpenFailed { path: PathBuf, error: String },
    Picked { pick: Pick, paths: Vec<PathBuf> },
}

pub struct ProjectIo {
    tx: Sender<IoEvent>,
    rx: Receiver<IoEvent>,
    last_autosave: Instant,
    autosaved_rev: Option<u64>,
    pub autosave_dir: PathBuf,
    busy: usize,
}

impl Default for ProjectIo {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        ProjectIo { tx, rx, last_autosave: Instant::now(), autosaved_rev: None, autosave_dir: paths::autosave_dir(), busy: 0 }
    }
}

/// "Name Autosave 3.razor": the slot after the newest existing autosave of this project, so the
/// ten files rotate and the oldest is always the one replaced.
pub fn autosave_path(dir: &Path, project_name: &str) -> PathBuf {
    let base = sanitize(project_name);
    let prefix = format!("{base} Autosave ");
    let mut newest: Option<(std::time::SystemTime, usize)> = None;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(rest) = name.strip_prefix(&prefix).and_then(|r| r.strip_suffix(".razor")) else { continue };
            let Ok(n) = rest.parse::<usize>() else { continue };
            let Ok(m) = e.metadata().and_then(|m| m.modified()) else { continue };
            if newest.map(|(t, _)| m > t).unwrap_or(true) {
                newest = Some((m, n));
            }
        }
    }
    let slot = newest.map(|(_, n)| n % AUTOSAVE_KEEP + 1).unwrap_or(1);
    dir.join(format!("{prefix}{slot}.razor"))
}

fn sanitize(name: &str) -> String {
    let s: String = name.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { ' ' } else { c }).collect();
    let s = s.trim().to_string();
    if s.is_empty() { "Untitled".into() } else { s }
}

impl ProjectIo {
    pub fn busy(&self) -> bool {
        self.busy > 0
    }

    /// Save a snapshot on a background thread (the clone is the only UI-thread cost).
    pub fn save(&mut self, project: &Project, path: PathBuf, autosave: bool, ctx: &eframe::egui::Context) {
        let snapshot = project.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.busy += 1;
        std::thread::spawn(move || {
            let res = path.parent().map(std::fs::create_dir_all).unwrap_or(Ok(())).and_then(|_| snapshot.save(&path));
            let ev = match res {
                Ok(()) => IoEvent::Saved { path, revision: snapshot.revision, autosave },
                Err(e) => IoEvent::SaveFailed { path, error: e.to_string(), autosave },
            };
            let _ = tx.send(ev);
            ctx.request_repaint();
        });
    }

    pub fn open(&mut self, path: PathBuf, ctx: &eframe::egui::Context) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.busy += 1;
        std::thread::spawn(move || {
            let ev = match Project::load(&path) {
                Ok(p) => IoEvent::Opened { path, project: Box::new(p) },
                Err(e) => IoEvent::OpenFailed { path, error: e.to_string() },
            };
            let _ = tx.send(ev);
            ctx.request_repaint();
        });
    }

    /// A native file dialog on its own thread so the editor keeps drawing.
    pub fn pick(&mut self, pick: Pick, start_dir: Option<PathBuf>, ctx: &eframe::egui::Context) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.busy += 1;
        std::thread::spawn(move || {
            let mut d = rfd::FileDialog::new();
            if let Some(dir) = start_dir.filter(|d| d.is_dir()) {
                d = d.set_directory(dir);
            }
            let paths = match pick {
                Pick::Open => d.add_filter("Razor project", &["razor"]).set_title("Open Project").pick_file().into_iter().collect(),
                Pick::SaveAs => d.add_filter("Razor project", &["razor"]).set_title("Save Project As").save_file().into_iter().collect(),
                Pick::Import => d.set_title("Import Media").pick_files().unwrap_or_default(),
            };
            let _ = tx.send(IoEvent::Picked { pick, paths });
            ctx.request_repaint();
        });
    }

    /// Call every frame. Saves a rotating autosave when the project changed and two minutes
    /// passed; returns how long until the next check so the app can sleep until then.
    pub fn autosave_tick(&mut self, project: &Project, ctx: &eframe::egui::Context) -> Option<Duration> {
        let rev = project.revision;
        if self.autosaved_rev.is_none() {
            self.autosaved_rev = Some(rev);
            self.last_autosave = Instant::now();
        }
        if self.autosaved_rev == Some(rev) {
            return None;
        }
        let since = self.last_autosave.elapsed();
        if since < AUTOSAVE_EVERY {
            return Some(AUTOSAVE_EVERY - since);
        }
        let path = autosave_path(&self.autosave_dir, &project.name);
        self.save(project, path, true, ctx);
        self.autosaved_rev = Some(rev);
        self.last_autosave = Instant::now();
        None
    }

    /// A new or opened project starts its autosave clock fresh.
    pub fn reset_autosave(&mut self, rev: u64) {
        self.autosaved_rev = Some(rev);
        self.last_autosave = Instant::now();
    }

    pub fn poll(&mut self) -> Vec<IoEvent> {
        let v: Vec<IoEvent> = self.rx.try_iter().collect();
        self.busy = self.busy.saturating_sub(v.len());
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let base = if Path::new(r"F:\Space\tmp").is_dir() { PathBuf::from(r"F:\Space\tmp") } else { std::env::temp_dir() };
        let d = base.join(format!("razor-shell-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn autosave_slots_rotate() {
        let d = scratch("autosave");
        assert_eq!(autosave_path(&d, "Mustangs: Reel"), d.join("Mustangs  Reel Autosave 1.razor"));
        for i in 1..=AUTOSAVE_KEEP {
            let p = autosave_path(&d, "Reel");
            assert_eq!(p, d.join(format!("Reel Autosave {i}.razor")));
            std::fs::write(&p, "{}").unwrap();
            std::thread::sleep(Duration::from_millis(15));
        }
        // All ten exist: the next one overwrites slot 1, the oldest.
        assert_eq!(autosave_path(&d, "Reel"), d.join("Reel Autosave 1.razor"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn settings_round_trip_and_recent() {
        let d = scratch("settings");
        let f = d.join("Settings.json");
        let mut s = Settings::default();
        for i in 0..20 {
            s.add_recent(Path::new(&format!(r"C:\p{i}.razor")));
        }
        s.add_recent(Path::new(r"C:\p5.razor"));
        assert_eq!(s.recent.len(), RECENT_KEEP);
        assert_eq!(s.recent[0], PathBuf::from(r"C:\p5.razor"));
        s.save_to(&f).unwrap();
        let back = Settings::load_from(&f);
        assert_eq!(back.recent, s.recent);
        assert!(back.snapping);
        // Missing or broken files give defaults.
        std::fs::write(&f, "not json").unwrap();
        assert_eq!(Settings::load_from(&f).page, "edit");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_and_open_round_trip() {
        let d = scratch("io");
        let path = d.join("Round Trip.razor");
        let mut p = Project::new("Round Trip");
        p.revision = 7;
        p.save(&path).unwrap();
        let back = Project::load(&path).unwrap();
        assert_eq!(back.name, "Round Trip");
        assert_eq!(back.revision, 7);
        let _ = std::fs::remove_dir_all(&d);
    }
}
