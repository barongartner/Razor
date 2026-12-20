//! File > Import from iPhone or Camera, and File > Offload Card (razor-import).
//!
//! Threading follows razor-import: everything blocks, so each step runs on its own worker, and
//! a phone (`ShellDevice`, Windows only) is opened and used on the same worker thread because
//! its COM objects live in that thread's apartment. The listing, plan and report are plain data
//! that cross back to the UI thread. A folder or a mounted card (`FolderDevice`) works the same
//! way on any OS.

use super::jobs::{Group, JobHandle};
use super::task::{bytes, clock, Task};
use super::{error, folder_field, hint, primary, progress, section, window};
use crate::app::RazorApp;
use crate::panels::dialogs::{pick_folder, Pending};
use crate::theme;
use eframe::egui::{self, vec2, RichText, Ui};
use razor_import::device::DateHint;
use razor_import::*;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// A device to import from.
#[derive(Clone, Debug, PartialEq)]
pub enum DeviceRef {
    /// A phone or camera under This PC (Windows Shell). `id` is its Shell parsing name.
    Shell { id: String, name: String, apple: bool, storages: Vec<String> },
    /// A folder, card or camera that mounts as a drive.
    Folder { path: PathBuf, name: String },
}

impl DeviceRef {
    pub fn name(&self) -> &str {
        match self {
            DeviceRef::Shell { name, .. } | DeviceRef::Folder { name, .. } => name,
        }
    }
    fn detail(&self) -> String {
        match self {
            DeviceRef::Shell { storages, apple, .. } if storages.is_empty() && *apple => "Locked or not trusted: unlock it and tap Trust".into(),
            DeviceRef::Shell { storages, .. } => storages.join(", "),
            DeviceRef::Folder { .. } if self.icloud() => "Your iCloud library. Clips that only live in iCloud download as they copy".into(),
            DeviceRef::Folder { path, .. } => path.display().to_string(),
        }
    }
    /// The iCloud Photos folder iCloud for Windows keeps in sync.
    pub fn icloud(&self) -> bool {
        matches!(self, DeviceRef::Folder { name, .. } if name == ICLOUD)
    }
}

/// What the iCloud Photos source is called in the dialog, folder names and manifests.
pub const ICLOUD: &str = "iCloud Photos";

/// The folder iCloud for Windows syncs iCloud Photos into, when it's installed with Photos on.
/// Files there are placeholders until opened; opening one downloads it, so listing is free and
/// only what gets copied comes down.
pub fn icloud_photos_dir() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let home = PathBuf::from(std::env::var_os("USERPROFILE")?);
    [home.join("iCloudPhotos").join("Photos"), home.join("Pictures").join("iCloud Photos").join("Photos"), home.join("iCloudPhotos")].into_iter().find(|p| p.is_dir())
}

/// Phones and cameras plugged in now. Windows only; elsewhere there are none (pick a folder).
fn list_devices() -> Result<Vec<DeviceRef>, String> {
    #[cfg(windows)]
    {
        let mut v: Vec<DeviceRef> = razor_import::list_devices()
            .map(|v| v.into_iter().map(|d| DeviceRef::Shell { id: d.id, name: d.name, apple: d.apple, storages: d.storages }).collect())
            .map_err(|e| format!("{e:#}"))?;
        if let Some(path) = icloud_photos_dir() {
            v.push(DeviceRef::Folder { path, name: ICLOUD.into() });
        }
        Ok(v)
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

/// Open the device on this thread and use it here.
fn with_device<R>(d: &DeviceRef, f: impl FnOnce(&dyn DeviceSource) -> R) -> Result<R, String> {
    match d {
        DeviceRef::Folder { path, name } => Ok(f(&FolderDevice::new(path, name.clone()))),
        DeviceRef::Shell { id, .. } => {
            #[cfg(windows)]
            {
                let dev = ShellDevice::open(id).map_err(|e| format!("{e:#}"))?;
                Ok(f(&dev))
            }
            #[cfg(not(windows))]
            {
                let _ = (id, f);
                Err("phones over USB need Windows".into())
            }
        }
    }
}

/// razor-media's in-process probe as razor-import's `Prober`, for when ffprobe isn't there.
struct MediaProbe;

impl Prober for MediaProbe {
    fn probe(&self, path: &Path, _kind: ItemKind) -> anyhow::Result<ProbeInfo> {
        let info = razor_media::probe(path).map_err(|e| anyhow::anyhow!("{e}"))?;
        let codec = info.video.as_ref().map(|v| v.codec.clone()).or_else(|| info.audio.first().map(|a| a.codec.clone()));
        let duration = (info.duration < razor_core::Time::MAX).then(|| info.duration.secs());
        Ok(ProbeInfo { info, codec, duration, created: None, camera: None })
    }
}

fn prober() -> Box<dyn Prober> {
    match FfprobeCli::find() {
        Some(f) => Box::new(f),
        None => Box::new(MediaProbe),
    }
}

// ---- grouping by day ------------------------------------------------------------------------

/// The listing's items grouped by the day they were shot (or the month, or undated).
#[derive(Clone, Debug, PartialEq)]
pub struct DayGroup {
    /// `2026-12-05`, `2026-12`, or empty for undated.
    pub key: String,
    pub label: String,
    pub videos: usize,
    pub photos: usize,
    pub audio: usize,
    /// None when the device doesn't say (an iPhone).
    pub bytes: Option<u64>,
    pub paths: Vec<String>,
}

pub fn plural(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// Media items the kind switches allow, grouped newest first; undated last.
pub fn group_by_day(l: &DeviceListing, videos: bool, photos: bool, audio: bool, live_photo_videos: bool) -> Vec<DayGroup> {
    let mut map: BTreeMap<String, DayGroup> = BTreeMap::new();
    for it in &l.items {
        let want = match it.kind {
            ItemKind::Video => videos && (live_photo_videos || !it.live_photo),
            ItemKind::Photo => photos,
            ItemKind::Audio => audio,
            _ => false,
        };
        if !want {
            continue;
        }
        let (key, label) = match it.date_hint() {
            DateHint::Day(d) => (d.to_string(), d.to_string()),
            DateHint::Month(y, m) => (format!("{y}-{m:02}"), format!("{} {y} (day unknown)", MONTHS[(m.clamp(1, 12) - 1) as usize])),
            DateHint::Unknown => (String::new(), "Undated".to_string()),
        };
        let g = map.entry(key.clone()).or_insert_with(|| DayGroup { key, label, videos: 0, photos: 0, audio: 0, bytes: Some(0), paths: Vec::new() });
        match it.kind {
            ItemKind::Video => g.videos += 1,
            ItemKind::Photo => g.photos += 1,
            _ => g.audio += 1,
        }
        g.bytes = match (g.bytes, it.node.size) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
        g.paths.push(it.path.clone());
    }
    let mut v: Vec<DayGroup> = map.into_values().collect();
    v.sort_by(|a, b| match (a.key.is_empty(), b.key.is_empty()) {
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        _ => b.key.cmp(&a.key),
    });
    v
}

/// A day's items, newest first.
fn newest_first<'a>(l: &'a DeviceListing, paths: &[String]) -> Vec<&'a DeviceItem> {
    let want: HashSet<&str> = paths.iter().map(|s| s.as_str()).collect();
    let mut v: Vec<&DeviceItem> = l.items.iter().filter(|i| want.contains(i.path.as_str())).collect();
    v.sort_by(|a, b| b.node.date.map(|d| d.as_utc_secs()).cmp(&a.node.date.map(|d| d.as_utc_secs())).then_with(|| b.path.cmp(&a.path)));
    v
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    All,
    Days,
    Range,
    /// Clips ticked one by one in the thumbnail grid (folders and iCloud).
    Clips,
}

/// The razor-import selection for the dialog's choice.
pub fn selection(pick: Pick, groups: &[DayGroup], checked: &HashSet<String>, clips: &HashSet<String>, from: &str, to: &str) -> Result<Selection, String> {
    match pick {
        Pick::All => Ok(Selection::All),
        Pick::Clips => {
            // In listing order, limited to what the kind switches show.
            let paths: Vec<String> = groups.iter().flat_map(|g| g.paths.iter()).filter(|p| clips.contains(*p)).cloned().collect();
            if paths.is_empty() {
                Err("Pick at least one clip".into())
            } else {
                Ok(Selection::Items { paths })
            }
        }
        Pick::Days => {
            let paths: Vec<String> = groups.iter().filter(|g| checked.contains(&g.key)).flat_map(|g| g.paths.iter().cloned()).collect();
            if paths.is_empty() {
                Err("Pick at least one day".into())
            } else {
                Ok(Selection::Items { paths })
            }
        }
        Pick::Range => {
            let f = Ymd::parse(from.trim()).ok_or_else(|| format!("\"{from}\" isn't a date (YYYY-MM-DD)"))?;
            let t = if to.trim().is_empty() { f } else { Ymd::parse(to.trim()).ok_or_else(|| format!("\"{to}\" isn't a date (YYYY-MM-DD)"))? };
            if t < f {
                return Err("The range ends before it starts".into());
            }
            Ok(Selection::Dates { range: DateRange::new(f, t) })
        }
    }
}

/// Where imports go by default: `F:\Space\Razor\Media\<device> <today>` on the main PC, Razor's
/// own Media folder on a machine without F:.
pub fn default_dest(device: &str) -> PathBuf {
    if cfg!(windows) && Path::new(MEDIA_ROOT).parent().map(|p| p.is_dir()).unwrap_or(false) {
        razor_import::default_dest(device, razor_import::date::today())
    } else {
        super::default_dir("Media").join(format!("{} {}", razor_import::import::safe_name(device), razor_import::date::today()))
    }
}

// ---- the import dialog ----------------------------------------------------------------------

type Listing = Result<DeviceListing, String>;

pub struct PhoneImport {
    pub visible: bool,
    devices: Vec<DeviceRef>,
    devices_task: Option<Task<(), Result<Vec<DeviceRef>, String>>>,
    device_error: Option<String>,
    folder_pick: Option<Pending<Option<PathBuf>>>,
    picked: Option<usize>,
    scan: Option<Task<(), Listing>>,
    listing: Option<DeviceListing>,
    scan_error: Option<String>,
    pick: Pick,
    checked: HashSet<String>,
    from: String,
    to: String,
    videos: bool,
    photos: bool,
    audio: bool,
    live: bool,
    dest: String,
    dest_pick: Option<Pending<Option<PathBuf>>>,
    /// Manifests of earlier imports under the media root, for skipping what's already in.
    index: Option<(PathBuf, ManifestIndex)>,
    index_task: Option<(PathBuf, Task<(), ManifestIndex>)>,
    run: Option<(Task<Progress, Result<ImportReport, String>>, CancelToken, JobHandle)>,
    report: Option<ImportReport>,
    run_error: Option<String>,
    ingested: Option<String>,
    /// Check the newest day once the listing comes in (iCloud: never default to the whole library).
    newest_day: bool,
    /// Clips ticked in the grid (`Pick::Clips`), by razor-import item path.
    clips: HashSet<String>,
    grid: super::picker::Grid,
    /// The clip playing in the preview, by item path.
    player: Option<(String, super::picker::MiniPlayer)>,
    /// Quick previews of the iCloud clips on screen (iCloud only, and only with ffmpeg).
    prefetch: Option<super::prefetch::Prefetch>,
    /// Looked for ffmpeg already this time the window opened.
    prefetch_tried: bool,
    /// A clicked iCloud clip waiting for its quick preview: item path, file, since.
    waiting: Option<(String, PathBuf, std::time::Instant)>,
    /// A clip to preview on the next frame, as if clicked (the screenshot script).
    click_next: Option<(String, PathBuf)>,
}

impl Default for PhoneImport {
    fn default() -> Self {
        PhoneImport {
            visible: false,
            devices: Vec::new(),
            devices_task: None,
            device_error: None,
            folder_pick: None,
            picked: None,
            scan: None,
            listing: None,
            scan_error: None,
            pick: Pick::All,
            checked: HashSet::new(),
            from: String::new(),
            to: String::new(),
            videos: true,
            photos: true,
            audio: true,
            live: false,
            dest: String::new(),
            dest_pick: None,
            index: None,
            index_task: None,
            run: None,
            report: None,
            run_error: None,
            ingested: None,
            newest_day: false,
            clips: HashSet::new(),
            grid: Default::default(),
            player: None,
            prefetch: None,
            prefetch_tried: false,
            waiting: None,
            click_next: None,
        }
    }
}

impl PhoneImport {
    pub fn open(&mut self, ctx: &egui::Context) {
        self.visible = true;
        if self.run.is_none() {
            self.refresh(ctx);
        }
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        self.devices_task = Some(Task::spawn("list-devices", Some(ctx.clone()), |_| list_devices()));
    }

    /// File > Import > From iCloud Photos: open on the iCloud library, newest day's clips checked.
    pub fn open_icloud(&mut self, ctx: &egui::Context) {
        self.visible = true;
        if self.run.is_some() {
            return;
        }
        self.refresh(ctx);
        if let Some(path) = icloud_photos_dir() {
            self.add_named(path, ICLOUD.into(), ctx);
        }
    }

    /// Add a folder or card as a device and scan it (the screenshot script uses this too).
    pub fn add_folder(&mut self, path: PathBuf, ctx: &egui::Context) {
        let name = razor_import::folder::folder_label(&path);
        self.add_named(path, name, ctx);
    }

    fn add_named(&mut self, path: PathBuf, name: String, ctx: &egui::Context) {
        let d = DeviceRef::Folder { path, name };
        let i = match self.devices.iter().position(|x| *x == d) {
            Some(i) => i,
            None => {
                self.devices.push(d);
                self.devices.len() - 1
            }
        };
        self.choose(i, ctx);
    }

    fn choose(&mut self, i: usize, ctx: &egui::Context) {
        self.picked = Some(i);
        self.listing = None;
        self.scan_error = None;
        self.report = None;
        self.run_error = None;
        self.ingested = None;
        self.checked.clear();
        self.clips.clear();
        self.player = None;
        let d = self.devices[i].clone();
        // A phone or card: everything on it. iCloud holds years of stuff: the newest day's clips.
        let cloud = d.icloud();
        self.videos = true;
        self.photos = !cloud;
        self.audio = !cloud;
        self.live = false;
        self.pick = if cloud { Pick::Clips } else { Pick::All };
        self.newest_day = cloud;
        self.dest = default_dest(d.name()).display().to_string();
        self.scan = Some(Task::spawn("device-scan", Some(ctx.clone()), move |_| with_device(&d, |dev| scan(dev).map_err(|e| format!("{e:#}"))).and_then(|r| r)));
    }

    fn options(&self) -> Result<ImportOptions, String> {
        let groups = self.listing.as_ref().map(|l| group_by_day(l, self.videos, self.photos, self.audio, self.live)).unwrap_or_default();
        let mut o = ImportOptions::new(PathBuf::from(self.dest.trim()));
        if self.dest.trim().is_empty() {
            return Err("Pick a destination folder".into());
        }
        o.selection = selection(self.pick, &groups, &self.checked, &self.clips, &self.from, &self.to)?;
        o.videos = self.videos;
        o.photos = self.photos;
        o.audio = self.audio;
        o.live_photo_videos = self.live;
        if cfg!(windows) && Path::new(self.dest.trim()).starts_with(MEDIA_ROOT) {
            o.media_root = Some(PathBuf::from(MEDIA_ROOT));
        }
        Ok(o)
    }

    fn poll(&mut self, app: &mut RazorApp, ctx: &egui::Context) {
        if let Some(t) = &mut self.devices_task {
            if t.poll() {
                match t.take() {
                    Some(Ok(found)) => {
                        // Keep folders the person added; replace the phones.
                        let folders: Vec<DeviceRef> = self.devices.iter().filter(|d| matches!(d, DeviceRef::Folder { .. }) && !found.contains(d)).cloned().collect();
                        let cur = self.picked.and_then(|i| self.devices.get(i)).cloned();
                        self.devices = found.into_iter().chain(folders).collect();
                        self.picked = cur.and_then(|c| self.devices.iter().position(|d| *d == c));
                        self.device_error = None;
                    }
                    Some(Err(e)) => self.device_error = Some(e),
                    None => {}
                }
                self.devices_task = None;
            }
        }
        if let Some(p) = &self.folder_pick {
            if let Some(r) = p.poll() {
                self.folder_pick = None;
                if let Some(path) = r {
                    self.add_folder(path, ctx);
                }
            }
        }
        if let Some(t) = &mut self.scan {
            if t.poll() {
                match t.take() {
                    Some(Ok(l)) => {
                        if std::mem::take(&mut self.newest_day) {
                            if let Some(g) = group_by_day(&l, self.videos, self.photos, self.audio, self.live).into_iter().find(|g| !g.key.is_empty()) {
                                self.clips.extend(g.paths.iter().cloned());
                                // The screenshot script previews the newest clip
                                // (RAZOR_SHOT_PREVIEW=1), or the one with that file name.
                                if let Some(want) = std::env::var("RAZOR_SHOT_PREVIEW").ok().filter(|v| !v.trim().is_empty()) {
                                    let it = if want.trim() == "1" {
                                        newest_first(&l, &g.paths).into_iter().next()
                                    } else {
                                        l.items.iter().find(|i| i.name().eq_ignore_ascii_case(want.trim()))
                                    };
                                    if let Some(it) = it {
                                        self.click_next = Some((it.path.clone(), PathBuf::from(&it.node.id)));
                                    }
                                }
                                self.checked.insert(g.key);
                            }
                        }
                        self.listing = Some(l);
                    }
                    Some(Err(e)) => self.scan_error = Some(e),
                    None => {}
                }
                self.scan = None;
            }
        }
        // Manifests under the destination's media root (re-read when the root changes).
        if let Ok(o) = self.options().or_else(|_| Ok::<_, String>(ImportOptions::new(PathBuf::from(self.dest.trim())))) {
            let root = o.media_root();
            let have = self.index.as_ref().map(|(r, _)| *r == root).unwrap_or(false) || self.index_task.as_ref().map(|(r, _)| *r == root).unwrap_or(false);
            if !have && !self.dest.trim().is_empty() {
                let r2 = root.clone();
                self.index_task = Some((root, Task::spawn("import-manifests", Some(ctx.clone()), move |_| ManifestIndex::load(&r2))));
            }
        }
        if let Some((root, t)) = &mut self.index_task {
            if t.poll() {
                if let Some(ix) = t.take() {
                    self.index = Some((root.clone(), ix));
                }
                self.index_task = None;
            }
        }
        if let Some((t, token, job)) = &mut self.run {
            if let Some(p) = &t.progress {
                job.progress(p.fraction() as f32, format!("{} ({} of {})", p.name, p.item + 1, p.items));
                if job.is_cancelled() {
                    token.cancel();
                }
            }
            if t.poll() {
                let job = job.clone();
                match t.take() {
                    Some(Ok(rep)) => {
                        if rep.cancelled {
                            job.cancelled();
                        } else if rep.failed.is_empty() {
                            job.done(format!("{} files, {}", rep.imported.len(), bytes(rep.bytes)));
                        } else {
                            job.fail(format!("{} imported, {} failed", rep.imported.len(), rep.failed.len()));
                        }
                        self.ingest(app, &rep);
                        self.report = Some(rep);
                        // What's imported now changed: read the manifests again.
                        self.index = None;
                    }
                    Some(Err(e)) => {
                        job.fail(e.clone());
                        self.run_error = Some(e);
                    }
                    None => {}
                }
                self.run = None;
            }
        }
    }

    /// Bring a finished import into the project: date bins in one undo step, then proxies,
    /// transcripts and search indexing.
    pub fn ingest(&mut self, app: &mut RazorApp, rep: &ImportReport) {
        let files = rep.ingest_files();
        if files.is_empty() {
            self.ingested = Some("Nothing new to add to the project".into());
            return;
        }
        let label = format!("Import from {}", rep.device);
        match app.cx.edit(&label, |p| p.ingest_media(&files, None)) {
            Some(r) => {
                let msg = format!("Added {} files in {} date bins{}", r.added.len(), r.bins.len(), if r.skipped.is_empty() { String::new() } else { format!(" ({} skipped)", r.skipped.len()) });
                app.status.set(msg.clone());
                self.ingested = Some(msg);
                super::after_ingest(app, &r.added, &r.needs_proxy, &r.needs_transcript);
            }
            None => self.ingested = Some("Adding the files to the project failed (see the status bar)".into()),
        }
    }

    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }
    /// Scanned, and the earlier imports are known (so the plan is right).
    pub fn ready(&self) -> bool {
        self.listing.is_some() && self.index.is_some()
    }
    pub fn importing(&self) -> bool {
        self.run.is_some()
    }
    pub fn set_dest(&mut self, d: &str) {
        self.dest = d.to_string();
    }
    /// One line on where the dialog is (the screenshot script logs it).
    pub fn describe(&self) -> String {
        if let Some(e) = self.scan_error.as_ref().or(self.run_error.as_ref()) {
            return format!("error: {e}");
        }
        if let Some(r) = &self.report {
            return format!("{}; {}", r.summary().lines().next().unwrap_or(""), self.ingested.clone().unwrap_or_default());
        }
        match &self.listing {
            Some(l) => format!(
                "{} items in {} folders on {}; {} clips picked; preview {}",
                l.items.len(),
                l.folders.len(),
                l.device,
                self.clips.len(),
                self.player.as_ref().map(|(_, p)| p.describe()).unwrap_or_else(|| "none".into())
            ),
            None => "nothing scanned".into(),
        }
    }

    pub fn start_import(&mut self, app: &mut RazorApp, ctx: &egui::Context) {
        let (Some(i), Some(listing)) = (self.picked, self.listing.clone()) else { return };
        let opts = match self.options() {
            Ok(o) => o,
            Err(e) => {
                self.run_error = Some(e);
                return;
            }
        };
        let dev = self.devices[i].clone();
        let token = CancelToken::new();
        let tok = token.clone();
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let job = app.cx.media.jobs.add(Group::Import, dev.name().to_string(), Some(flag));
        self.report = None;
        self.run_error = None;
        self.ingested = None;
        let task = Task::spawn("import", Some(ctx.clone()), move |r| {
            with_device(&dev, |d| {
                let mut index = ManifestIndex::load(&opts.media_root());
                let plan = plan(&listing, &opts, &index);
                let pr = prober();
                run(d, &plan, &opts, &mut index, Some(pr.as_ref()), &mut |p| r.send(p.clone()), &tok).map_err(|e| format!("{e:#}"))
            })
            .and_then(|x| x)
        });
        self.run = Some((task, token, job));
    }

    pub fn show(&mut self, app: &mut RazorApp, ctx: &egui::Context) {
        self.poll(app, ctx);
        if !self.visible {
            return;
        }
        let mut open = true;
        let mut start = false;
        let width = if self.grid_device() { 1000.0 } else { 640.0 };
        window("Import from iPhone, iCloud or Camera", width).open(&mut open).show(ctx, |ui| {
            self.devices_ui(ui, ctx);
            if self.picked.is_some() {
                ui.add_space(4.0);
                super::jobs::rule(ui);
                self.listing_ui(ui);
            }
            ui.add_space(6.0);
            start = self.footer_ui(ui);
        });
        if start {
            self.start_import(app, ctx);
        }
        if let Some(p) = &self.prefetch {
            p.pause(self.importing());
        }
        if !open {
            self.visible = false;
            self.player = None;
            self.waiting = None;
            self.prefetch = None;
            self.prefetch_tried = false;
        }
    }

    /// A folder, card or iCloud: files on disk, so the thumbnail grid can show them.
    fn grid_device(&self) -> bool {
        self.picked.and_then(|i| self.devices.get(i)).map(|d| matches!(d, DeviceRef::Folder { .. })).unwrap_or(false)
    }

    fn devices_ui(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            section(ui, "Devices");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(self.folder_pick.is_none(), egui::Button::new("Folder or Card...")).on_hover_text("Import from a folder, an SD card or a camera that mounts as a drive").clicked() {
                    self.folder_pick = Some(pick_folder(ctx, "Import from a folder or card"));
                }
                if ui.add_enabled(self.devices_task.is_none(), egui::Button::new("Refresh")).clicked() {
                    self.refresh(ctx);
                }
            });
        });
        if let Some(e) = &self.device_error {
            error(ui, format!("Couldn't list devices: {e}"));
        }
        if cfg!(windows) && self.devices_task.is_none() && !self.devices.iter().any(|d| d.icloud()) {
            hint(ui, "No iCloud Photos here. Install iCloud for Windows, sign in and turn on Photos, then Refresh to pull clips straight from your library.");
        }
        if self.devices.is_empty() {
            let (title, detail) = if self.devices_task.is_some() {
                ("Looking for devices...", "")
            } else if cfg!(windows) {
                ("No phone or camera found", "Plug in your iPhone with a cable, unlock it and tap Trust, then Refresh. Cameras and cards that show up as a drive work with Folder or Card.")
            } else {
                ("No phone or camera found", "Phones over USB need Windows. Use Folder or Card to import from a folder, a card or a mounted camera.")
            };
            let h = 96.0;
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::hover());
            ui.painter().rect_filled(rect, 4.0, theme::BG2);
            ui.painter().text(rect.center() - vec2(0.0, 14.0), egui::Align2::CENTER_CENTER, title, theme::semibold(15.0), theme::TEXT);
            let g = ui.painter().layout(detail.to_string(), egui::FontId::proportional(12.0), theme::TEXT_FAINT, rect.width() - 48.0);
            ui.painter().galley(rect.center() + vec2(-g.size().x / 2.0, 2.0), g, theme::TEXT_FAINT);
            return;
        }
        let mut choose = None;
        for (i, d) in self.devices.iter().enumerate() {
            let sel = self.picked == Some(i);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), egui::Sense::click());
            let fill = if sel { theme::ACCENT_MUTED } else if resp.hovered() { theme::BG4 } else { theme::BG2 };
            ui.painter().rect_filled(rect, 3.0, fill);
            if sel {
                ui.painter().rect_stroke(rect, 3.0, egui::Stroke::new(1.0, theme::ACCENT), egui::StrokeKind::Inside);
            }
            let kind = match d {
                DeviceRef::Shell { apple: true, .. } => "iPhone",
                DeviceRef::Shell { .. } => "Device",
                DeviceRef::Folder { .. } if d.icloud() => "iCloud",
                DeviceRef::Folder { .. } => "Folder",
            };
            ui.painter().text(rect.left_center() + vec2(10.0, -7.0), egui::Align2::LEFT_CENTER, d.name(), egui::FontId::proportional(12.0), theme::TEXT);
            ui.painter().text(rect.left_center() + vec2(10.0, 8.0), egui::Align2::LEFT_CENTER, super::jobs::elide(&d.detail(), 90), egui::FontId::proportional(11.0), theme::TEXT_FAINT);
            ui.painter().text(rect.right_center() - vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, kind, egui::FontId::proportional(11.0), theme::TEXT_DIM);
            if resp.clicked() && !sel && self.run.is_none() {
                choose = Some(i);
            }
            ui.add_space(2.0);
        }
        if let Some(i) = choose {
            self.choose(i, ctx);
        }
    }

    fn listing_ui(&mut self, ui: &mut Ui) {
        if self.scan.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Reading the device...").color(theme::TEXT_DIM));
            });
            return;
        }
        if let Some(e) = &self.scan_error {
            error(ui, format!("Couldn't read the device: {e}"));
            return;
        }
        let Some(listing) = self.listing.take() else { return };
        let l = &listing;
        let enabled = self.run.is_none();
        ui.add_enabled_ui(enabled, |ui| {
            section(ui, "What to import");
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.videos, "Videos");
                ui.checkbox(&mut self.photos, "Photos");
                ui.checkbox(&mut self.audio, "Audio");
                ui.checkbox(&mut self.live, "Live Photo videos").on_hover_text("The few seconds of video behind each Live Photo");
            });
            let grid = self.grid_device();
            if grid && self.pick == Pick::Days {
                self.pick = Pick::Clips;
            }
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.pick, Pick::All, "Everything");
                if grid {
                    ui.radio_value(&mut self.pick, Pick::Clips, "Chosen clips");
                } else {
                    ui.radio_value(&mut self.pick, Pick::Days, "Chosen days");
                }
                ui.radio_value(&mut self.pick, Pick::Range, "Date range");
                if self.pick == Pick::Range {
                    ui.add(egui::TextEdit::singleline(&mut self.from).hint_text("2026-12-01").desired_width(84.0));
                    ui.label("to");
                    ui.add(egui::TextEdit::singleline(&mut self.to).hint_text("2026-12-08").desired_width(84.0));
                }
            });
            let groups = group_by_day(l, self.videos, self.photos, self.audio, self.live);
            if groups.is_empty() {
                hint(ui, "No photos or videos on this device match the switches above.");
            } else if grid {
                self.grid_ui(ui, l, &groups);
            } else {
                ui.horizontal(|ui| {
                    hint(ui, format!("{} on {}", plural(groups.iter().map(|g| g.paths.len()).sum::<usize>(), "file"), plural(groups.iter().filter(|g| !g.key.is_empty()).count(), "day")));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Select None").clicked() {
                            self.checked.clear();
                            self.pick = Pick::Days;
                        }
                        if ui.small_button("Select All").clicked() {
                            self.checked = groups.iter().map(|g| g.key.clone()).collect();
                            self.pick = Pick::Days;
                        }
                    });
                });
                egui::ScrollArea::vertical().max_height(180.0).auto_shrink([false, true]).show(ui, |ui| {
                    for g in &groups {
                        let mut on = match self.pick {
                            Pick::All => true,
                            Pick::Days => self.checked.contains(&g.key),
                            Pick::Range => g.key.len() >= 7 && Ymd::parse(&g.key).map(|d| self.range_has(d)).unwrap_or(false),
                            Pick::Clips => g.paths.iter().all(|p| self.clips.contains(p)),
                        };
                        ui.horizontal(|ui| {
                            let was = on;
                            ui.add_enabled_ui(self.pick != Pick::Range, |ui| ui.checkbox(&mut on, ""));
                            if on != was {
                                if self.pick == Pick::All {
                                    self.checked = groups.iter().map(|g| g.key.clone()).collect();
                                    self.pick = Pick::Days;
                                }
                                if on {
                                    self.checked.insert(g.key.clone());
                                } else {
                                    self.checked.remove(&g.key);
                                }
                            }
                            let (r, _) = ui.allocate_exact_size(vec2(200.0, 18.0), egui::Sense::hover());
                            ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, &g.label, egui::FontId::proportional(12.0), theme::TEXT);
                            let mut parts = Vec::new();
                            if g.videos > 0 {
                                parts.push(plural(g.videos, "video"));
                            }
                            if g.photos > 0 {
                                parts.push(plural(g.photos, "photo"));
                            }
                            if g.audio > 0 {
                                parts.push(plural(g.audio, "sound file"));
                            }
                            ui.label(RichText::new(parts.join(", ")).size(11.0).color(theme::TEXT_DIM));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(g.bytes.filter(|b| *b > 0).map(bytes).unwrap_or_default()).size(11.0).color(theme::TEXT_FAINT));
                            });
                        });
                    }
                });
            }
            for n in &l.notes {
                hint(ui, n.clone());
            }
            section(ui, "Copy to");
            folder_field(ui, "Destination", &mut self.dest, &mut self.dest_pick, "Import destination");
        });
        self.listing = Some(listing);
    }

    /// Is this clip ticked, whichever way the choice is made?
    fn clip_on(&self, path: &str, day: &str) -> bool {
        match self.pick {
            Pick::All => true,
            Pick::Days => self.checked.contains(day),
            Pick::Range => day.len() >= 7 && Ymd::parse(day).map(|d| self.range_has(d)).unwrap_or(false),
            Pick::Clips => self.clips.contains(path),
        }
    }

    /// The thumbnail grid on the left, the preview player on the right.
    fn grid_ui(&mut self, ui: &mut Ui, l: &DeviceListing, groups: &[DayGroup]) {
        let today = razor_import::date::today();
        let days: Vec<super::picker::Day> = groups
            .iter()
            .map(|g| {
                let mut parts = Vec::new();
                if g.videos > 0 {
                    parts.push(plural(g.videos, "video"));
                }
                if g.photos > 0 {
                    parts.push(plural(g.photos, "photo"));
                }
                if g.audio > 0 {
                    parts.push(plural(g.audio, "sound file"));
                }
                if let Some(b) = g.bytes.filter(|b| *b > 0) {
                    parts.push(bytes(b));
                }
                let label = if g.key.is_empty() { "Undated".to_string() } else if g.key.len() == 10 { super::picker::day_label(&g.key, today) } else { g.label.clone() };
                let tiles = newest_first(l, &g.paths)
                    .into_iter()
                    .map(|it| super::picker::Tile { key: it.path.clone(), file: PathBuf::from(&it.node.id), video: it.kind == ItemKind::Video, checked: self.clip_on(&it.path, &g.key) })
                    .collect();
                super::picker::Day { key: g.key.clone(), label, detail: parts.join(", "), tiles }
            })
            .collect();
        let picked: usize = days.iter().map(|d| d.tiles.iter().filter(|t| t.checked).count()).sum();
        ui.horizontal(|ui| {
            hint(ui, format!("{} picked of {}. Click a clip to play it, click its circle (or double-click it) to pick it.", picked, plural(days.iter().map(|d| d.tiles.len()).sum(), "file")));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Select None").clicked() {
                    self.clips.clear();
                    self.pick = Pick::Clips;
                }
            });
        });
        let height = (ui.ctx().content_rect().height() - 340.0).clamp(220.0, 520.0);
        let side = 300.0;
        // Quick previews, for the iCloud library only (folders and cards are on disk already).
        if self.icloud_picked() {
            self.ensure_prefetch(ui.ctx());
        } else {
            self.prefetch = None;
        }
        if let Some(p) = &self.prefetch {
            p.set_order(days.iter().flat_map(|d| d.tiles.iter()).filter(|t| t.video).map(|t| t.file.clone()).collect());
            self.grid.making = p.making();
        } else {
            self.grid.making.clear();
        }
        let mut ev = super::picker::GridEvents::default();
        let previewing = self.player.as_ref().map(|(k, _)| k.clone());
        ui.horizontal_top(|ui| {
            let gw = ui.available_width() - side - 12.0;
            ui.allocate_ui(vec2(gw, height), |ui| {
                ui.set_width(gw);
                ev = self.grid.ui(ui, &days, previewing.as_deref(), height);
            });
            ui.add_space(12.0);
            ui.allocate_ui(vec2(side, height), |ui| {
                ui.set_width(side);
                ui.vertical(|ui| self.preview_ui(ui, l, &days, side, height));
            });
        });
        // Ticking one clip turns Everything or a range into the clips they stood for.
        if !ev.toggled.is_empty() || ev.day_all.is_some() {
            if self.pick != Pick::Clips {
                self.clips = days.iter().flat_map(|d| d.tiles.iter()).filter(|t| t.checked).map(|t| t.key.clone()).collect();
                self.pick = Pick::Clips;
            }
            for k in ev.toggled {
                if !self.clips.remove(&k) {
                    self.clips.insert(k);
                }
            }
            if let Some((day, on)) = ev.day_all {
                for t in days.iter().filter(|d| d.key == day).flat_map(|d| d.tiles.iter()) {
                    if on {
                        self.clips.insert(t.key.clone());
                    } else {
                        self.clips.remove(&t.key);
                    }
                }
            }
        }
        if let Some(p) = &self.prefetch {
            p.set_visible(std::mem::take(&mut ev.visible));
        }
        if let Some((key, file)) = ev.preview.or_else(|| self.click_next.take()) {
            self.preview_clip(key, file, ui.ctx());
        }
        self.poll_waiting(ui.ctx());
    }

    fn icloud_picked(&self) -> bool {
        self.picked.and_then(|i| self.devices.get(i)).is_some_and(|d| d.icloud())
    }

    fn ensure_prefetch(&mut self, ctx: &egui::Context) {
        if self.prefetch.is_some() || self.prefetch_tried {
            return;
        }
        self.prefetch_tried = true;
        let dir = crate::shell::paths::root().join("Cache").join("Import Previews");
        match razor_import::preview::PreviewCache::new(dir) {
            Some(c) => self.prefetch = Some(super::prefetch::Prefetch::start(c, ctx.clone())),
            None => eprintln!("import previews: no ffmpeg.exe beside Razor.exe or on PATH, so iCloud clips play once downloaded"),
        }
    }

    /// Play a clicked clip: its quick preview when it only lives in iCloud (made now if it
    /// isn't ready), else the clip itself.
    fn preview_clip(&mut self, key: String, file: PathBuf, ctx: &egui::Context) {
        use super::prefetch::Status;
        self.waiting = None;
        if let Some(p) = &self.prefetch {
            let ready = match p.status(&file) {
                Status::Ready(prev) => Some(prev),
                _ => p.cached(&file),
            };
            if let Some(prev) = ready {
                self.player = Some((key, super::picker::MiniPlayer::open_quick(prev, ctx)));
                return;
            }
            // Clicking again after iCloud failed it tries again.
            if razor_import::cloud::is_cloud_only(&file) {
                p.bump(file.clone());
                self.player = None;
                self.waiting = Some((key, file, std::time::Instant::now()));
                return;
            }
        }
        self.player = Some((key, super::picker::MiniPlayer::open(file, ctx, true)));
    }

    /// The clicked clip's quick preview came in (play it) or couldn't be made (play the clip).
    fn poll_waiting(&mut self, ctx: &egui::Context) {
        use super::prefetch::Status;
        let (Some((key, file, _)), Some(p)) = (&self.waiting, &self.prefetch) else { return };
        match p.status(file) {
            Status::Ready(prev) => {
                self.player = Some((key.clone(), super::picker::MiniPlayer::open_quick(prev, ctx)));
                self.waiting = None;
            }
            // iCloud didn't send it: say so (playing the clip would only ask iCloud again).
            // Anything else (ffmpeg couldn't read it): try the clip itself.
            Status::Failed(e) if e.contains("didn't download from the cloud") => {
                let msg = "iCloud didn't send this clip. If it was shot in the last few hours it may still be uploading from the iPhone. Click it again to retry.".to_string();
                self.player = Some((key.clone(), super::picker::MiniPlayer::with_error(file.clone(), msg)));
                self.waiting = None;
            }
            Status::Failed(_) => {
                self.player = Some((key.clone(), super::picker::MiniPlayer::open(file.clone(), ctx, true)));
                self.waiting = None;
            }
            _ => ctx.request_repaint_after(std::time::Duration::from_millis(200)),
        }
    }

    fn preview_ui(&mut self, ui: &mut Ui, l: &DeviceListing, days: &[super::picker::Day], width: f32, height: f32) {
        if self.player.is_none()
            && let Some((key, _, since)) = &self.waiting
        {
            let (rect, _) = ui.allocate_exact_size(vec2(width, height.min(360.0)), egui::Sense::hover());
            ui.painter().rect_filled(rect, 4.0, egui::Color32::BLACK);
            let secs = since.elapsed().as_secs();
            ui.painter().text(rect.center() - vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, format!("Making a quick preview... {secs}s"), egui::FontId::proportional(12.0), theme::TEXT_DIM);
            ui.painter().text(rect.center() + vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, "iCloud sends the whole clip first", egui::FontId::proportional(11.0), theme::TEXT_FAINT);
            if let Some(it) = l.items.iter().find(|i| &i.path == key) {
                ui.add_space(6.0);
                ui.label(RichText::new(it.name()).font(theme::semibold(13.0)).color(theme::TEXT));
            }
            return;
        }
        let Some((key, player)) = &mut self.player else {
            let (rect, _) = ui.allocate_exact_size(vec2(width, height.min(360.0)), egui::Sense::hover());
            ui.painter().rect_filled(rect, 4.0, theme::BG2);
            ui.painter().text(rect.center() - vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, "Preview", theme::semibold(14.0), theme::TEXT_DIM);
            ui.painter().text(rect.center() + vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, "Click a clip to play it here", egui::FontId::proportional(12.0), theme::TEXT_FAINT);
            return;
        };
        player.ui(ui, width, height - 96.0);
        let quick = player.quick;
        let key = key.clone();
        let Some(it) = l.items.iter().find(|i| i.path == key) else { return };
        ui.add_space(6.0);
        ui.label(RichText::new(it.name()).font(theme::semibold(13.0)).color(theme::TEXT));
        let mut info = Vec::new();
        if let Some(d) = it.node.date {
            info.push(format!("{} {:02}:{:02}", super::picker::day_label(&d.date().to_string(), razor_import::date::today()), d.hour, d.minute));
        }
        if let Some(b) = it.node.size {
            info.push(bytes(b));
        }
        if quick {
            info.push("quick preview, import copies the full clip".into());
        }
        hint(ui, info.join("  |  "));
        let day = days.iter().find(|d| d.tiles.iter().any(|t| t.key == key)).map(|d| d.key.clone()).unwrap_or_default();
        let on = self.clip_on(&key, &day);
        ui.add_space(4.0);
        let label = if on { "Picked (click to remove)" } else { "Pick this clip" };
        if ui.add(egui::Button::new(RichText::new(label).size(12.0).color(if on { theme::TEXT_ON_ACCENT } else { theme::TEXT })).fill(if on { theme::ACCENT } else { theme::BG3 }).min_size(vec2(width, 26.0))).clicked() {
            if self.pick != Pick::Clips {
                self.clips = days.iter().flat_map(|d| d.tiles.iter()).filter(|t| t.checked).map(|t| t.key.clone()).collect();
                self.pick = Pick::Clips;
            }
            if on {
                self.clips.remove(&key);
            } else {
                self.clips.insert(key);
            }
        }
    }

    fn range_has(&self, d: Ymd) -> bool {
        let Some(f) = Ymd::parse(self.from.trim()) else { return false };
        let t = Ymd::parse(self.to.trim()).unwrap_or(f);
        DateRange::new(f, t).contains(d)
    }

    /// Plan summary, progress or report, and the buttons. True when Import was pressed.
    fn footer_ui(&mut self, ui: &mut Ui) -> bool {
        let mut go = false;
        if let Some((t, token, _)) = &self.run {
            let line = match &t.progress {
                Some(p) => format!(
                    "{:?} {} ({} of {}){}",
                    p.phase,
                    p.name,
                    p.item + 1,
                    p.items,
                    p.total_bytes.map(|tb| format!(", {} of {}", bytes(p.done_bytes), bytes(tb))).unwrap_or_else(|| format!(", {}", bytes(p.done_bytes)))
                ),
                None => "Starting...".into(),
            };
            progress(ui, t.progress.as_ref().map(|p| p.fraction() as f32).unwrap_or(0.0), &line);
            ui.horizontal(|ui| {
                hint(ui, format!("Elapsed {}", clock(t.started.elapsed().as_secs_f64())));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(if token.is_cancelled() { "Stopping..." } else { "Cancel" }).clicked() {
                        token.cancel();
                    }
                });
            });
            return false;
        }
        if let Some(r) = &self.report {
            section(ui, if r.cancelled { "Import stopped" } else { "Import finished" });
            ui.label(RichText::new(r.summary()).size(12.0).color(theme::TEXT_DIM));
            if let Some(m) = &self.ingested {
                ui.label(RichText::new(m).size(12.0).color(theme::OK));
            }
            for f in r.failed.iter().take(5) {
                error(ui, format!("{}: {}", f.path, f.error));
            }
        }
        if let Some(e) = &self.run_error {
            error(ui, e.clone());
        }
        // What the import would do.
        let summary = match (&self.listing, &self.index, self.options()) {
            (Some(l), Some((_, ix)), Ok(o)) => {
                let p = plan(l, &o, ix);
                let size = p.bytes.map(bytes).unwrap_or_else(|| "size unknown until copied".into());
                let skipped_dup = p.skipped.iter().filter(|s| matches!(s.reason, SkipReason::AlreadyImported { .. })).count();
                let skip = if skipped_dup == 0 { "none imported before".to_string() } else { format!("{} already imported, skipped", skipped_dup) };
                Some((p.copy.len(), format!("{} to copy ({size}); {skip}", plural(p.copy.len(), "file"))))
            }
            (Some(_), _, Err(e)) => Some((0, e)),
            (Some(_), None, _) => Some((0, "Checking what's already imported...".into())),
            _ => None,
        };
        ui.horizontal(|ui| {
            if let Some((_, s)) = &summary {
                hint(ui, s.clone());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = summary.as_ref().map(|s| s.0).unwrap_or(0);
                if primary(ui, "Import", n > 0).clicked() {
                    go = true;
                }
            });
        });
        go
    }
}

// ---- offload card ---------------------------------------------------------------------------

pub struct Offload {
    pub visible: bool,
    source: String,
    dest1: String,
    dest2: String,
    two: bool,
    folder: String,
    reverify: bool,
    picks: [Option<Pending<Option<PathBuf>>>; 3],
    run: Option<(Task<Progress, Result<CloneReport, String>>, CancelToken, JobHandle)>,
    report: Option<CloneReport>,
    error: Option<String>,
}

impl Default for Offload {
    fn default() -> Self {
        Offload {
            visible: false,
            source: String::new(),
            dest1: super::default_dir("Offload").display().to_string(),
            dest2: String::new(),
            two: false,
            folder: String::new(),
            reverify: false,
            picks: [None, None, None],
            run: None,
            report: None,
            error: None,
        }
    }
}

/// Options for the dialog's fields.
pub fn clone_options(source: &str, dests: &[&str], folder: &str, reverify: bool) -> Result<CloneOptions, String> {
    let src = PathBuf::from(source.trim());
    if source.trim().is_empty() {
        return Err("Pick the card or folder to offload".into());
    }
    let dests: Vec<PathBuf> = dests.iter().map(|d| d.trim()).filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    if dests.is_empty() {
        return Err("Pick at least one destination".into());
    }
    if dests.iter().any(|d| d.starts_with(&src)) {
        return Err("A destination can't be inside the card".into());
    }
    let mut o = CloneOptions::new(src, dests);
    o.folder_name = (!folder.trim().is_empty()).then(|| folder.trim().to_string());
    o.reverify_existing = reverify;
    Ok(o)
}

impl Offload {
    pub fn open(&mut self) {
        self.visible = true;
    }
    pub fn running(&self) -> bool {
        self.run.is_some()
    }
    pub fn describe(&self) -> String {
        match (&self.report, &self.error) {
            (_, Some(e)) => format!("error: {e}"),
            (Some(r), _) => r.summary().replace('\n', "; "),
            _ => "not run".into(),
        }
    }

    pub fn show(&mut self, app: &mut RazorApp, ctx: &egui::Context) {
        if let Some((t, token, job)) = &mut self.run {
            if let Some(p) = &t.progress {
                job.progress(p.fraction() as f32, format!("{:?} {}", p.phase, p.name));
                if job.is_cancelled() {
                    token.cancel();
                }
            }
            if t.poll() {
                let job = job.clone();
                match t.take() {
                    Some(Ok(r)) => {
                        if r.cancelled {
                            job.cancelled();
                        } else if r.ok() {
                            job.done(format!("{} files verified", r.files));
                        } else {
                            job.fail(format!("{} failed", r.failed.len()));
                        }
                        app.status.set(r.summary().lines().next().unwrap_or("Offload finished").to_string());
                        self.report = Some(r);
                    }
                    Some(Err(e)) => {
                        job.fail(e.clone());
                        self.error = Some(e);
                    }
                    None => {}
                }
                self.run = None;
            }
        }
        if !self.visible {
            return;
        }
        let mut open = true;
        let mut go = false;
        window("Offload Card", 560.0).open(&mut open).show(ctx, |ui| {
            hint(ui, "Copies a card or folder to one or two places in one read, checks every copy by checksum, and picks up where it stopped if it's interrupted. The card is only read.");
            ui.add_space(4.0);
            ui.add_enabled_ui(self.run.is_none(), |ui| {
                let [a, b, c] = &mut self.picks;
                folder_field(ui, "Card or folder", &mut self.source, a, "Card or folder to offload");
                folder_field(ui, "Destination", &mut self.dest1, b, "Offload destination");
                ui.checkbox(&mut self.two, "Second destination (backup drive)");
                if self.two {
                    folder_field(ui, "Second copy", &mut self.dest2, c, "Second destination");
                }
                ui.horizontal(|ui| {
                    super::label_w(ui, "Folder name", 96.0);
                    let hint_name = if self.source.trim().is_empty() { "named after the card".to_string() } else { razor_import::folder::folder_label(Path::new(self.source.trim())) };
                    ui.add(egui::TextEdit::singleline(&mut self.folder).hint_text(hint_name).desired_width(240.0));
                });
                ui.checkbox(&mut self.reverify, "Check files already copied again");
            });
            ui.add_space(6.0);
            if let Some((t, token, _)) = &self.run {
                let line = t.progress.as_ref().map(|p| format!("{:?} {} ({} of {}), {}", p.phase, p.name, p.item + 1, p.items, bytes(p.done_bytes))).unwrap_or_else(|| "Starting...".into());
                progress(ui, t.progress.as_ref().map(|p| p.fraction() as f32).unwrap_or(0.0), &line);
                ui.horizontal(|ui| {
                    hint(ui, format!("Elapsed {}", clock(t.started.elapsed().as_secs_f64())));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(if token.is_cancelled() { "Stopping..." } else { "Cancel" }).clicked() {
                            token.cancel();
                        }
                    });
                });
                return;
            }
            if let Some(r) = &self.report {
                section(ui, if r.ok() { "Offload verified" } else { "Offload finished with problems" });
                ui.label(RichText::new(r.summary()).size(12.0).color(theme::TEXT_DIM));
                for f in r.failed.iter().take(5) {
                    error(ui, format!("{}: {}", f.rel, f.error));
                }
            }
            if let Some(e) = &self.error {
                error(ui, e.clone());
            }
            let dests: Vec<&str> = if self.two { vec![&self.dest1, &self.dest2] } else { vec![&self.dest1] };
            let ok = clone_options(&self.source, &dests, &self.folder, self.reverify);
            ui.horizontal(|ui| {
                if let Err(e) = &ok {
                    hint(ui, e.clone());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary(ui, "Offload", ok.is_ok()).clicked() {
                        go = true;
                    }
                });
            });
        });
        if go {
            self.start(app, ctx);
        }
        if !open {
            self.visible = false;
        }
    }

    /// Start with the dialog's fields (the screenshot script sets them first).
    pub fn set(&mut self, source: &str, dests: &[&str]) {
        self.source = source.into();
        self.dest1 = dests.first().map(|s| s.to_string()).unwrap_or_default();
        self.two = dests.len() > 1;
        self.dest2 = dests.get(1).map(|s| s.to_string()).unwrap_or_default();
    }

    pub fn start(&mut self, app: &mut RazorApp, ctx: &egui::Context) {
        let dests: Vec<&str> = if self.two { vec![&self.dest1, &self.dest2] } else { vec![&self.dest1] };
        let o = match clone_options(&self.source, &dests, &self.folder, self.reverify) {
            Ok(o) => o,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        self.report = None;
        self.error = None;
        let token = CancelToken::new();
        let tok = token.clone();
        let job = app.cx.media.jobs.add(Group::Offload, razor_import::folder::folder_label(&o.source), Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))));
        let task = Task::spawn("offload", Some(ctx.clone()), move |r| clone_folder(&o, &mut |p| r.send(p.clone()), &tok).map_err(|e| format!("{e:#}")));
        self.run = Some((task, token, job));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(dir: &Path) -> DeviceListing {
        scan(&FolderDevice::new(dir, "Test Cam")).unwrap()
    }

    fn tree() -> PathBuf {
        let d = std::env::temp_dir().join(format!("razor-phone-test-{}-{}", std::process::id(), rand_suffix()));
        let _ = std::fs::remove_dir_all(&d);
        for (folder, name) in [("202612_a", "IMG_0001.MOV"), ("202612_a", "IMG_0002.HEIC"), ("202611_a", "IMG_0003.MOV"), ("202611_a", "IMG_0003.HEIC"), ("misc", "notes.txt")] {
            let f = d.join("Internal Storage").join(folder);
            std::fs::create_dir_all(&f).unwrap();
            std::fs::write(f.join(name), name.as_bytes()).unwrap();
        }
        d
    }

    fn rand_suffix() -> u128 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    }

    #[test]
    fn groups_by_day_and_honors_kind_switches() {
        let d = tree();
        let l = listing(&d);
        let all = group_by_day(&l, true, true, true, true);
        let files: usize = all.iter().map(|g| g.paths.len()).sum();
        assert_eq!(files, 4, "{all:?}");
        // Live Photo video (IMG_0003.MOV next to IMG_0003.HEIC) is off by default.
        let no_live: usize = group_by_day(&l, true, true, true, false).iter().map(|g| g.paths.len()).sum();
        assert_eq!(no_live, 3);
        let photos: usize = group_by_day(&l, false, true, false, false).iter().map(|g| g.photos).sum();
        assert_eq!(photos, 2);
        // Newest first, undated last.
        let keys: Vec<&str> = all.iter().map(|g| g.key.as_str()).collect();
        let mut sorted = keys.clone();
        sorted.sort_by(|a, b| match (a.is_empty(), b.is_empty()) {
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            _ => b.cmp(a),
        });
        assert_eq!(keys, sorted);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn selection_from_the_dialog() {
        let g = vec![
            DayGroup { key: "2026-12-05".into(), label: String::new(), videos: 1, photos: 0, audio: 0, bytes: None, paths: vec!["a".into()] },
            DayGroup { key: "2026-12-04".into(), label: String::new(), videos: 0, photos: 1, audio: 0, bytes: None, paths: vec!["b".into(), "c".into()] },
        ];
        let mut checked = HashSet::new();
        assert!(selection(Pick::Days, &g, &checked, &HashSet::new(), "", "").is_err());
        checked.insert("2026-12-04".to_string());
        assert_eq!(selection(Pick::Days, &g, &checked, &HashSet::new(), "", "").unwrap(), Selection::Items { paths: vec!["b".into(), "c".into()] });
        assert_eq!(selection(Pick::All, &g, &checked, &HashSet::new(), "", "").unwrap(), Selection::All);
        let r = selection(Pick::Range, &g, &checked, &HashSet::new(), "2026-12-01", "").unwrap();
        assert_eq!(r, Selection::Dates { range: DateRange::new(Ymd::new(2026, 12, 1), Ymd::new(2026, 12, 1)) });
        assert!(selection(Pick::Range, &g, &checked, &HashSet::new(), "2026-12-09", "2026-12-01").is_err());
        assert!(selection(Pick::Range, &g, &checked, &HashSet::new(), "Dec 1", "").is_err());
        // Clips keep listing order and drop what the switches hide.
        let clips: HashSet<String> = ["c".to_string(), "a".to_string(), "zz".to_string()].into();
        assert_eq!(selection(Pick::Clips, &g, &checked, &clips, "", "").unwrap(), Selection::Items { paths: vec!["a".into(), "c".into()] });
        assert!(selection(Pick::Clips, &g, &checked, &HashSet::new(), "", "").is_err());
    }

    /// Real (tiny) media razor-media can open: two PNG stills and a WAV.
    fn media_tree() -> PathBuf {
        let d = std::env::temp_dir().join(format!("razor-phone-media-{}-{}", std::process::id(), rand_suffix()));
        let png = crate::shell::shot::encode_png(4, 4, &[200u8; 64]);
        let png2 = crate::shell::shot::encode_png(4, 4, &[90u8; 64]);
        let mut wav = Vec::new();
        let n: u32 = 8000; // half a second, 8 kHz mono 16-bit
        let data = n * 2;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&32000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data.to_le_bytes());
        wav.resize(wav.len() + data as usize, 0);
        for (folder, name, bytes) in [("202612_a", "IMG_0001.PNG", &png), ("202612_a", "VOICE_01.WAV", &wav), ("202611_a", "IMG_0003.PNG", &png2)] {
            let f = d.join("DCIM").join(folder);
            std::fs::create_dir_all(&f).unwrap();
            std::fs::write(f.join(name), bytes).unwrap();
        }
        d
    }

    #[test]
    fn folder_import_end_to_end_skips_what_is_already_in() {
        let d = media_tree();
        let dest_root = std::env::temp_dir().join(format!("razor-phone-dest-{}", rand_suffix()));
        let dest = dest_root.join("Test Cam 2026-12-09");
        let dev = DeviceRef::Folder { path: d.clone(), name: "Test Cam".into() };
        let l = with_device(&dev, |x| scan(x).unwrap()).unwrap();
        let o = ImportOptions::new(&dest);
        let mut ix = ManifestIndex::load(&o.media_root());
        let p = plan(&l, &o, &ix);
        assert_eq!(p.copy.len(), 3);
        let rep = with_device(&dev, |x| run(x, &p, &o, &mut ix, Some(&MediaProbe), &mut |_| {}, &CancelToken::new()).unwrap()).unwrap();
        assert_eq!(rep.imported.len(), 3, "{}", rep.summary());
        // The project gets them in date bins in one step.
        let mut proj = razor_core::Project::new("t");
        let files = rep.ingest_files();
        let r = proj.ingest_media(&files, None).unwrap();
        assert_eq!(r.added.len(), 3);
        assert!(!r.bins.is_empty());
        // A second plan skips everything.
        let ix2 = ManifestIndex::load(&o.media_root());
        assert_eq!(plan(&l, &o, &ix2).copy.len(), 0);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&dest_root);
    }

    #[test]
    fn offload_options_check_paths() {
        assert!(clone_options("", &["/x"], "", false).is_err());
        assert!(clone_options("/card", &[""], "", false).is_err());
        assert!(clone_options("/card", &["/card/sub"], "", false).is_err());
        let o = clone_options("/card", &["/a", "/b"], "Day 1", true).unwrap();
        assert_eq!(o.dests.len(), 2);
        assert_eq!(o.folder_name.as_deref(), Some("Day 1"));
        assert!(o.reverify_existing);
    }

    #[test]
    fn non_windows_has_no_shell_devices() {
        if !cfg!(windows) {
            assert_eq!(list_devices().unwrap(), vec![]);
            let r = with_device(&DeviceRef::Shell { id: "x".into(), name: "Apple iPhone".into(), apple: true, storages: vec![] }, |_| ());
            assert!(r.is_err());
        }
    }
}
