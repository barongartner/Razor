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
/// Manual saves kept per project in the Versions folder.
pub const SAVED_KEEP: usize = 30;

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
    /// Named workspaces (Window > Workspaces): every page's layout under a name.
    #[serde(default)]
    pub workspaces: BTreeMap<String, crate::gaps::workspaces::Workspace>,
    /// The workspace picked last ("" is the built-in Default).
    #[serde(default)]
    pub workspace: String,
    /// View > Show Waveforms: audio clips draw their waveform.
    #[serde(default = "yes")]
    pub show_waveforms: bool,
    /// View > Show Thumbnails: video clips draw picture thumbnails.
    #[serde(default = "yes")]
    pub show_thumbnails: bool,
    /// Edit > Preferences: minutes between autosaves (0 turns autosave off).
    #[serde(default = "autosave_minutes")]
    pub autosave_minutes: f64,
    /// Autosaves kept per project.
    #[serde(default = "autosave_versions")]
    pub autosave_versions: usize,
    /// Use the render helper at all.
    #[serde(default = "yes")]
    pub helper_enabled: bool,
    /// Render helper address; empty uses `helper.conf`.
    #[serde(default)]
    pub helper_host: String,
    /// Program monitor resolution while playing: "full", "half" or "quarter".
    #[serde(default = "half")]
    pub playback_resolution: String,
    /// Sound output device name; empty follows the system default.
    #[serde(default)]
    pub audio_device: String,
    /// Windows: .razorproj files open in this Razor (checked at every start, HKCU only).
    #[serde(default = "yes")]
    pub register_file_type: bool,
    /// Window > Second Window: whether it was open and which monitor it was on.
    #[serde(default)]
    pub second_window: crate::shell::second::Place,
    /// The second window's panels per page.
    #[serde(default)]
    pub second_layouts: BTreeMap<String, serde_json::Value>,
}

fn autosave_minutes() -> f64 {
    AUTOSAVE_EVERY.as_secs_f64() / 60.0
}
fn autosave_versions() -> usize {
    AUTOSAVE_KEEP
}
fn half() -> String {
    "half".into()
}

/// Playback resolution names and their preview scales.
pub const PLAYBACK_RESOLUTIONS: &[(&str, &str, f32)] = &[("full", "Full", 1.0), ("half", "1/2", 0.5), ("quarter", "1/4", 0.25)];

impl Settings {
    /// The preview scale while playing.
    pub fn playback_scale(&self) -> f32 {
        PLAYBACK_RESOLUTIONS.iter().find(|r| r.0 == self.playback_resolution).map(|r| r.2).unwrap_or(0.5)
    }
    /// The render helper part, for `razor_core::helper::set_helper_prefs`.
    pub fn helper_prefs(&self) -> razor_core::helper::HelperPrefs {
        razor_core::helper::HelperPrefs { host: self.helper_host.trim().to_string(), enabled: self.helper_enabled }
    }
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
            workspaces: BTreeMap::new(),
            workspace: String::new(),
            show_waveforms: true,
            show_thumbnails: true,
            autosave_minutes: autosave_minutes(),
            autosave_versions: AUTOSAVE_KEEP,
            helper_enabled: true,
            helper_host: String::new(),
            playback_resolution: half(),
            audio_device: String::new(),
            register_file_type: true,
            second_window: Default::default(),
            second_layouts: BTreeMap::new(),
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
    /// Save on a background writer (one thread, newest copy wins), so a page switch or a
    /// panel drag never waits on the disk.
    pub fn save_in_background(&self) {
        use std::sync::mpsc::{Sender, channel};
        use std::sync::{Mutex, OnceLock};
        static WRITER: OnceLock<Mutex<Sender<Settings>>> = OnceLock::new();
        let tx = WRITER.get_or_init(|| {
            let (tx, rx) = channel::<Settings>();
            let _ = std::thread::Builder::new().name("razor-settings".into()).spawn(move || {
                while let Ok(mut s) = rx.recv() {
                    // Skip to the newest queued copy.
                    while let Ok(newer) = rx.try_recv() {
                        s = newer;
                    }
                    if let Err(e) = s.save() {
                        eprintln!("Razor: couldn't save settings: {e}");
                    }
                }
            });
            Mutex::new(tx)
        });
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(self.clone());
        }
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
    pub versions_dir: PathBuf,
    busy: usize,
    /// Time between autosaves (None: off) and autosaves kept (Edit > Preferences).
    pub autosave_every: Option<Duration>,
    pub autosave_keep: usize,
}

impl Default for ProjectIo {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        ProjectIo { tx, rx, last_autosave: Instant::now(), autosaved_rev: None, autosave_dir: paths::autosave_dir(), versions_dir: paths::versions_dir(), busy: 0, autosave_every: Some(AUTOSAVE_EVERY), autosave_keep: AUTOSAVE_KEEP }
    }
}

pub fn sanitize(name: &str) -> String {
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
        let versions = (!autosave).then(|| razor_core::VersionStore::new(self.versions_dir.clone(), &sanitize(&project.name), SAVED_KEEP));
        self.busy += 1;
        std::thread::spawn(move || {
            let res = path.parent().map(std::fs::create_dir_all).unwrap_or(Ok(())).and_then(|_| snapshot.save(&path));
            // Every manual save also lands in the version history (File > Revert To...). A
            // failure here doesn't fail the save itself.
            if let (Ok(()), Some(store)) = (&res, &versions) {
                if let Err(e) = store.save(&snapshot) {
                    eprintln!("Razor: couldn't keep a version of the save: {e}");
                }
            }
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
                Pick::Open => d.add_filter("Razor project", &[razor_core::PROJECT_EXT]).set_title("Open Project").pick_file().into_iter().collect(),
                Pick::SaveAs => d.add_filter("Razor project", &[razor_core::PROJECT_EXT]).set_title("Save Project As").save_file().into_iter().collect(),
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
        let every = self.autosave_every?;
        let since = self.last_autosave.elapsed();
        if since < every {
            return Some(every - since);
        }
        // razor-core's VersionStore keeps the newest ten, timestamped, and skips a save that
        // matches the newest one.
        let snapshot = project.clone();
        let store = razor_core::VersionStore::new(self.autosave_dir.clone(), &sanitize(&project.name), self.autosave_keep.max(1));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.busy += 1;
        std::thread::spawn(move || {
            let ev = match store.save(&snapshot) {
                Ok(v) => IoEvent::Saved { path: v.map(|v| v.path).unwrap_or_default(), revision: snapshot.revision, autosave: true },
                Err(e) => IoEvent::SaveFailed { path: store.dir().to_path_buf(), error: e.to_string(), autosave: true },
            };
            let _ = tx.send(ev);
            ctx.request_repaint();
        });
        self.autosaved_rev = Some(rev);
        self.last_autosave = Instant::now();
        None
    }

    /// Apply the autosave preferences.
    pub fn set_autosave(&mut self, minutes: f64, keep: usize) {
        self.autosave_every = (minutes > 0.0).then(|| Duration::from_secs_f64(minutes.clamp(0.25, 120.0) * 60.0));
        self.autosave_keep = keep.clamp(1, 200);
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
    fn autosaves_go_through_version_store() {
        let d = scratch("autosave");
        let store = razor_core::VersionStore::new(d.clone(), &sanitize("Mustangs: Reel"), AUTOSAVE_KEEP);
        let mut p = Project::new("Mustangs: Reel");
        assert!(store.save_at(&p, 1_000).unwrap().is_some());
        // Same project again: nothing new written.
        assert!(store.save_at(&p, 2_000).unwrap().is_none());
        p.name = "changed".into();
        store.save_at(&p, 3_000).unwrap();
        assert_eq!(store.list().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn settings_round_trip_and_recent() {
        let d = scratch("settings");
        let f = d.join("Settings.json");
        let mut s = Settings::default();
        for i in 0..20 {
            s.add_recent(Path::new(&format!(r"C:\p{i}.razorproj")));
        }
        s.add_recent(Path::new(r"C:\p5.razorproj"));
        assert_eq!(s.recent.len(), RECENT_KEEP);
        assert_eq!(s.recent[0], PathBuf::from(r"C:\p5.razorproj"));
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
    fn view_toggles_default_on_and_persist() {
        // Settings written before the toggles existed show both.
        let old: Settings = serde_json::from_str(r#"{"recent":[],"page":"edit"}"#).unwrap();
        assert!(old.show_waveforms && old.show_thumbnails);
        let d = scratch("view-toggles");
        let f = d.join("Settings.json");
        let s = Settings { show_waveforms: false, show_thumbnails: false, ..Settings::default() };
        s.save_to(&f).unwrap();
        let back = Settings::load_from(&f);
        assert!(!back.show_waveforms && !back.show_thumbnails);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_and_open_round_trip() {
        let d = scratch("io");
        let path = d.join("Round Trip.razorproj");
        let mut p = Project::new("Round Trip");
        p.revision = 7;
        p.save(&path).unwrap();
        let back = Project::load(&path).unwrap();
        assert_eq!(back.name, "Round Trip");
        assert_eq!(back.revision, 7);
        let _ = std::fs::remove_dir_all(&d);
    }
}
