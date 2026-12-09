//! File > Project Manager (razor-manage): Collect Files, Consolidate and Trim, Archive and
//! Restore, Find Missing Media with batch relink, Remove Unused Media, and the Space report
//! with a safe Clean Caches.
//!
//! One manager job runs at a time on a worker thread (they read and write a lot of disk, and the
//! helper takes one job at a time). Each also shows in the Jobs panel. Changes to the open
//! project (relink, remove unused, merge duplicates, forgetting cleaned caches) are each one
//! undo step through `AppCtx::edit`; collect, consolidate and archive write a new project and
//! never touch the open one.

use super::jobs::{Group, JobHandle};
use super::task::{bytes, Task};
use super::{error, folder_field, hint, primary, section, window};
use crate::app::{AfterConfirm, RazorApp};
use crate::panels::dialogs::{pick_file, Pending};
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use razor_core::{MediaId, MediaInfo, Project, SequenceId, Time};
use razor_manage::archive::{ArchiveOptions, ArchiveReport, Format, RestoreReport};
use razor_manage::relink::{Duplicates, Found, Missing, SearchOptions};
use razor_manage::space::{CleanOptions, CleanReport, SpaceReport};
use razor_manage::{Cancel, Ctl, Helper, Intermediate, Options, Plan, Progress, Report, Scope, Tools, TrimMode};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Tab {
    Copy,
    Archive,
    Missing,
    Unused,
    Space,
}

impl Tab {
    const ALL: [Tab; 5] = [Tab::Copy, Tab::Archive, Tab::Missing, Tab::Unused, Tab::Space];
    fn label(self) -> &'static str {
        match self {
            Tab::Copy => "Collect & Consolidate",
            Tab::Archive => "Archive",
            Tab::Missing => "Missing Media",
            Tab::Unused => "Unused & Duplicates",
            Tab::Space => "Space",
        }
    }
}

/// How the copy is made.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Every file whole (Premiere's Collect Files and Copy).
    Collect,
    /// Used ranges plus handles, stream copied on keyframes.
    StreamCopy,
    /// Stream copy where the codec allows, exact trims on the helper otherwise.
    Auto,
    /// Every trimmed file transcoded on the helper, cut on the exact frame.
    Exact,
}

impl Mode {
    const ALL: [Mode; 4] = [Mode::Collect, Mode::StreamCopy, Mode::Auto, Mode::Exact];
    fn label(self) -> &'static str {
        match self {
            Mode::Collect => "Collect files (copy every file whole)",
            Mode::StreamCopy => "Consolidate and trim: stream copy",
            Mode::Auto => "Consolidate and trim: stream copy, exact where needed",
            Mode::Exact => "Consolidate and trim: exact (transcode)",
        }
    }
    fn needs_helper(self) -> bool {
        matches!(self, Mode::Auto | Mode::Exact)
    }
}

pub const CODECS: [Intermediate; 5] = [Intermediate::ProRes422Hq, Intermediate::ProRes422, Intermediate::DnxhrHq, Intermediate::DnxhrHqx, Intermediate::H264High];

/// The dialog's copy settings, turned into razor-manage options.
#[derive(Clone, Debug, PartialEq)]
pub struct CopySettings {
    pub dest: String,
    pub name: String,
    /// The name the copy gets when `name` is empty: the open project's, as the title bar shows it.
    pub default_name: String,
    pub mode: Mode,
    pub handles: f64,
    pub codec: Intermediate,
    pub use_helper: bool,
    pub only_sequence: Option<SequenceId>,
    pub proxies: bool,
    pub analysis: bool,
    pub verify: bool,
}

impl CopySettings {
    pub fn options(&self) -> Result<Options, String> {
        if self.dest.trim().is_empty() {
            return Err("Pick a folder for the copy".into());
        }
        let dest = PathBuf::from(self.dest.trim());
        let mut o = if self.mode == Mode::Collect { Options::collect(dest) } else { Options::consolidate(dest) };
        // Without the helper there's nothing to transcode on: stream copy only.
        o.mode = match (self.mode, self.use_helper) {
            (Mode::Collect, _) => TrimMode::CopyWhole,
            (Mode::StreamCopy, _) | (_, false) => TrimMode::StreamCopy,
            (Mode::Auto, true) => TrimMode::Auto(self.codec),
            (Mode::Exact, true) => TrimMode::Exact(self.codec),
        };
        o.handles = Time::from_secs(self.handles.clamp(0.0, 60.0));
        o.name = [self.name.trim(), self.default_name.trim()].into_iter().find(|n| !n.is_empty()).map(str::to_string);
        if let Some(s) = self.only_sequence {
            o.scope = Scope::Sequences { ids: vec![s] };
        }
        o.include_proxies = self.proxies;
        o.include_analysis = self.analysis;
        if !self.verify {
            o.verify_samples = 0;
        }
        if !cfg!(windows) {
            o.work_dir = super::default_dir("Manage").join("Work");
        }
        Ok(o)
    }
}

/// What a manager job hands back.
pub enum Outcome {
    Helper(bool),
    Plan(Box<Plan>),
    Copied(Box<Report>),
    Archived(Box<ArchiveReport>),
    Restored(RestoreReport),
    Missing(Vec<Missing>),
    Found(Vec<Found>),
    Probed(Vec<(MediaId, String, Result<MediaInfo, String>)>),
    Dups(Vec<Duplicates>),
    Space(Box<SpaceReport>),
    Clean(Box<CleanReport>),
}

type Run = Task<Progress, Result<Outcome, String>>;

pub struct ProjectManager {
    pub visible: bool,
    pub tab: Tab,
    copy: CopySettings,
    dest_pick: Option<Pending<Option<PathBuf>>>,
    run: Option<(Run, Cancel, Option<JobHandle>, &'static str)>,
    helper_up: Option<bool>,
    plan: Option<Box<Plan>>,
    plan_for: Option<CopySettings>,
    copied: Option<Box<Report>>,
    // Archive.
    archive_target: String,
    archive_zip: bool,
    archive_trim: bool,
    archive_pick: Option<Pending<Option<PathBuf>>>,
    archived: Option<Box<ArchiveReport>>,
    restore_src: String,
    restore_dest: String,
    restore_picks: [Option<Pending<Option<PathBuf>>>; 2],
    restored: Option<RestoreReport>,
    // Missing.
    missing: Option<Vec<Missing>>,
    search_folders: Vec<String>,
    folder_pick: Option<Pending<Option<PathBuf>>>,
    found: Vec<Found>,
    choices: HashMap<MediaId, String>,
    relinked: Option<String>,
    // Unused.
    subclips_count: bool,
    dups: Option<Vec<Duplicates>>,
    unused_note: Option<String>,
    // Space.
    space: Option<Box<SpaceReport>>,
    clean: CleanOptions,
    cleaned: Option<Box<CleanReport>>,
    error: Option<String>,
    /// Buttons the screenshot script pressed, run one at a time when nothing is busy.
    pending: Vec<Act>,
}

impl Default for ProjectManager {
    fn default() -> Self {
        ProjectManager {
            visible: false,
            tab: Tab::Copy,
            copy: CopySettings { dest: String::new(), name: String::new(), default_name: String::new(), mode: Mode::Collect, handles: 1.0, codec: Intermediate::ProRes422, use_helper: true, only_sequence: None, proxies: true, analysis: true, verify: true },
            dest_pick: None,
            run: None,
            helper_up: None,
            plan: None,
            plan_for: None,
            copied: None,
            archive_target: String::new(),
            archive_zip: true,
            archive_trim: false,
            archive_pick: None,
            archived: None,
            restore_src: String::new(),
            restore_dest: String::new(),
            restore_picks: [None, None],
            restored: None,
            missing: None,
            search_folders: Vec::new(),
            folder_pick: None,
            found: Vec::new(),
            choices: HashMap::new(),
            relinked: None,
            subclips_count: true,
            dups: None,
            unused_note: None,
            space: None,
            clean: CleanOptions::default(),
            cleaned: None,
            error: None,
            pending: Vec::new(),
        }
    }
}

fn manage_err(e: razor_manage::ManageError) -> String {
    e.to_string()
}

impl ProjectManager {
    pub fn open(&mut self, cx: &crate::ctx::AppCtx) {
        self.visible = true;
        let name = cx.display_name();
        self.copy.default_name = name.clone();
        if self.copy.dest.is_empty() {
            self.copy.dest = super::default_dir("Collected").join(&name).display().to_string();
        }
        if self.archive_target.is_empty() {
            self.archive_target = super::default_dir("Archive").join(format!("{name}.zip")).display().to_string();
        }
        if self.restore_dest.is_empty() {
            self.restore_dest = super::default_dir("Restored").display().to_string();
        }
        self.missing = None;
    }

    /// One line on the last results (the screenshot script logs it).
    pub fn describe(&self) -> String {
        let mut v = Vec::new();
        if let Some(p) = &self.plan {
            v.push(format!("estimate {} from {}", bytes(p.estimated_bytes), bytes(p.source_bytes)));
        }
        if let Some(r) = &self.copied {
            v.push(format!("copied to {} ({} written, frame checks {})", r.project_file.display(), bytes(r.bytes_written), if r.checks_ok() { "ok" } else { "FAILED" }));
        }
        if let Some(m) = &self.missing {
            v.push(format!("{} missing", m.len()));
        }
        if let Some(s) = &self.space {
            v.push(format!("media {}, regenerable {}", bytes(s.media.bytes), bytes(s.regenerable())));
        }
        if let Some(a) = &self.archived {
            v.push(format!("archived {} files, {} to {}", a.files, bytes(a.bytes), a.target.display()));
        }
        if let Some(c) = &self.cleaned {
            v.push(format!("{} {} in {} files", if c.dry_run { "would free" } else { "freed" }, bytes(c.freed), c.deleted.len()));
        }
        if let Some(e) = &self.error {
            v.push(format!("error: {e}"));
        }
        v.join("; ")
    }

    fn busy(&self) -> bool {
        self.run.is_some()
    }
    pub fn working(&self) -> bool {
        self.busy() || !self.pending.is_empty()
    }
    /// Press a button on the next frames (screenshot script): "estimate", "collect" (or
    /// "consolidate"), "clean", "preview", "remove-unused", "archive".
    pub fn press(&mut self, what: &str) {
        let a = match what {
            "estimate" => Act::Plan,
            "collect" | "consolidate" => Act::Copy,
            "clean" => Act::Clean(false),
            "preview" => Act::Clean(true),
            "remove-unused" => Act::RemoveUnused,
            "archive" => Act::Archive,
            _ => return,
        };
        self.pending.push(a);
    }

    /// Start a job. `what` names it in the dialog; `group` puts it in the Jobs panel.
    fn spawn(&mut self, app: &mut RazorApp, ctx: &egui::Context, what: &'static str, jobs_row: bool, f: impl FnOnce(&mut Ctl) -> Result<Outcome, String> + Send + 'static) {
        if self.busy() {
            return;
        }
        self.error = None;
        let cancel = Cancel::new();
        let c2 = cancel.clone();
        let job = jobs_row.then(|| app.cx.media.jobs.add(Group::Manage, format!("{what}: {}", app.cx.display_name()), Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)))));
        let task = Task::spawn("manage", Some(ctx.clone()), move |r| {
            let mut ctl = Ctl::new(c2, |p: &Progress| r.send(p.clone()));
            f(&mut ctl)
        });
        self.run = Some((task, cancel, job, what));
    }

    fn poll(&mut self, app: &mut RazorApp, ctx: &egui::Context) {
        let Some((t, cancel, job, what)) = &mut self.run else { return };
        if let (Some(j), Some(p)) = (job.as_ref(), &t.progress) {
            j.progress(p.fraction() as f32, format!("{:?} {}", p.stage, p.file));
            if j.is_cancelled() {
                cancel.cancel();
            }
        }
        if !t.poll() {
            return;
        }
        let what = *what;
        let job = job.clone();
        let r = t.take();
        self.run = None;
        match r {
            Some(Ok(o)) => {
                if let Some(j) = &job {
                    j.done("");
                }
                self.take(app, ctx, o);
            }
            Some(Err(e)) => {
                if let Some(j) = &job {
                    if e.contains("cancel") {
                        j.cancelled();
                    } else {
                        j.fail(e.clone());
                    }
                }
                self.error = Some(format!("{what}: {e}"));
            }
            None => {}
        }
    }

    fn take(&mut self, app: &mut RazorApp, _ctx: &egui::Context, o: Outcome) {
        match o {
            Outcome::Helper(up) => {
                self.helper_up = Some(up);
                app.cx.media.helper.set(up);
            }
            Outcome::Plan(p) => self.plan = Some(p),
            Outcome::Copied(r) => {
                app.status.set(format!("Copy written to {}", r.project_file.display()));
                self.copied = Some(r);
            }
            Outcome::Archived(r) => {
                app.status.set(format!("Archived to {}", r.target.display()));
                self.archived = Some(r);
            }
            Outcome::Restored(r) => self.restored = Some(r),
            Outcome::Missing(m) => {
                self.missing = Some(m);
                self.found.clear();
            }
            Outcome::Found(f) => {
                self.choices = f.iter().filter_map(|x| x.pick.clone().map(|p| (x.media, p))).collect();
                self.found = f;
            }
            Outcome::Probed(list) => self.relink(app, list),
            Outcome::Dups(d) => self.dups = Some(d),
            Outcome::Space(s) => self.space = Some(s),
            Outcome::Clean(r) => {
                if !r.dry_run && (!r.proxies_dropped.is_empty() || !r.analysis_dropped.is_empty()) {
                    let rr = (*r).clone();
                    app.cx.edit("Clean Caches", |p| razor_manage::space::apply_clean(p, &rr));
                }
                if !r.dry_run {
                    app.status.set(format!("Cleaned {}", bytes(r.freed)));
                    self.space = None;
                }
                self.cleaned = Some(r);
            }
        }
    }

    /// Relink the probed files in one undo step.
    fn relink(&mut self, app: &mut RazorApp, list: Vec<(MediaId, String, Result<MediaInfo, String>)>) {
        let mut errors: Vec<String> = Vec::new();
        let good: Vec<(MediaId, String, MediaInfo)> = list
            .into_iter()
            .filter_map(|(m, path, r)| match r {
                Ok(info) => Some((m, path, info)),
                Err(e) => {
                    errors.push(format!("{path}: {e}"));
                    None
                }
            })
            .collect();
        let n = app.cx.edit("Relink Media", move |p| {
            let mut ok = 0;
            let mut refused = Vec::new();
            for (m, path, info) in good {
                match p.relink_media(m, &path, Some(info)) {
                    Ok(()) => ok += 1,
                    Err(e) => refused.push(format!("{path}: {e}")),
                }
            }
            razor_manage::relink::refresh_offline(p);
            Ok((ok, refused))
        });
        if let Some((ok, refused)) = n {
            errors.extend(refused);
            let msg = if errors.is_empty() { format!("Relinked {ok} files") } else { format!("Relinked {ok} files; {} refused: {}", errors.len(), errors[0]) };
            app.status.set(msg.clone());
            self.relinked = Some(msg);
            self.found.clear();
            let p = app.cx.project.clone();
            self.missing = Some(razor_manage::relink::missing(&p));
        }
    }

    pub fn show(&mut self, app: &mut RazorApp, ctx: &egui::Context) {
        self.poll(app, ctx);
        if !self.visible {
            return;
        }
        // Things a tab needs when it opens.
        if self.tab == Tab::Missing && self.missing.is_none() && !self.busy() {
            let p = app.cx.project.clone();
            self.spawn(app, ctx, "Find missing media", false, move |_| Ok(Outcome::Missing(razor_manage::relink::missing(&p))));
        }
        if self.tab == Tab::Space && self.space.is_none() && !self.busy() {
            let p = with_real_cache(&app.cx.project);
            self.spawn(app, ctx, "Space report", false, move |_| Ok(Outcome::Space(Box::new(razor_manage::space::report(&p)))));
        }
        if self.tab == Tab::Copy && self.helper_up.is_none() && !self.busy() {
            self.helper_up = app.cx.media.helper.up();
            if self.helper_up.is_none() {
                self.spawn(app, ctx, "Check the render helper", false, |_| Ok(Outcome::Helper(Helper::detect().reachable())));
            }
        }
        let mut open = true;
        let mut acts: Vec<Act> = Vec::new();
        if !self.pending.is_empty() && !self.busy() {
            acts.push(self.pending.remove(0));
        }
        window("Project Manager", 680.0).open(&mut open).show(ctx, |ui| {
            ui.horizontal(|ui| {
                for t in Tab::ALL {
                    if ui.selectable_label(self.tab == t, t.label()).clicked() {
                        self.tab = t;
                        self.error = None;
                    }
                }
            });
            super::jobs::rule(ui);
            match self.tab {
                Tab::Copy => self.copy_ui(ui, app, &mut acts),
                Tab::Archive => self.archive_ui(ui, &mut acts),
                Tab::Missing => self.missing_ui(ui, app, &mut acts),
                Tab::Unused => self.unused_ui(ui, app, &mut acts),
                Tab::Space => self.space_ui(ui, &mut acts),
            }
            if let Some(e) = &self.error {
                error(ui, e.clone());
            }
            if let Some((t, cancel, _, what)) = &self.run {
                ui.add_space(6.0);
                let (f, line) = match &t.progress {
                    Some(p) => (p.fraction() as f32, format!("{what}: {:?} {} ({} of {} files)", p.stage, p.file, p.files_done, p.files_total)),
                    None => (0.0, format!("{what}...")),
                };
                super::progress(ui, f, &line);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(if cancel.is_cancelled() { "Stopping..." } else { "Cancel" }).clicked() {
                            cancel.cancel();
                        }
                    });
                });
            }
        });
        for a in acts {
            self.act(app, ctx, a);
        }
        if !open {
            self.visible = false;
        }
    }

    // ---- tabs -----------------------------------------------------------------------------

    fn copy_ui(&mut self, ui: &mut Ui, app: &RazorApp, acts: &mut Vec<Act>) {
        hint(ui, "Makes a new project folder with copies of the media; the open project and its files are never changed.");
        ui.add_enabled_ui(!self.busy(), |ui| {
            ui.horizontal(|ui| {
                super::label_w(ui, "Copy", 96.0);
                egui::ComboBox::from_id_salt("pm-mode").width(360.0).selected_text(self.copy.mode.label()).show_ui(ui, |ui| {
                    for m in Mode::ALL {
                        ui.selectable_value(&mut self.copy.mode, m, m.label());
                    }
                });
            });
            ui.horizontal(|ui| {
                super::label_w(ui, "Sequences", 96.0);
                let active = app.cx.seq;
                let name = app.cx.sequence().name.clone();
                ui.radio_value(&mut self.copy.only_sequence, None, "All");
                ui.radio_value(&mut self.copy.only_sequence, Some(active), format!("Only \"{name}\" (and what it nests)"));
            });
            if self.copy.mode != Mode::Collect {
                ui.horizontal(|ui| {
                    super::label_w(ui, "Handles", 96.0);
                    ui.add(egui::DragValue::new(&mut self.copy.handles).range(0.0..=60.0).speed(0.1).suffix(" s"));
                    ui.add_space(12.0);
                    ui.label(RichText::new("Codec").size(11.0).color(theme::TEXT_DIM));
                    ui.add_enabled_ui(self.copy.mode.needs_helper(), |ui| {
                        egui::ComboBox::from_id_salt("pm-codec").selected_text(self.copy.codec.label()).show_ui(ui, |ui| {
                            for c in CODECS {
                                ui.selectable_value(&mut self.copy.codec, c, c.label());
                            }
                        });
                    });
                });
                ui.horizontal(|ui| {
                    super::label_w(ui, "", 96.0);
                    ui.checkbox(&mut self.copy.use_helper, "Transcode on the render helper");
                    let (t, c) = match self.helper_up {
                        Some(true) => ("helper reachable", theme::OK),
                        Some(false) => ("helper isn't reachable", super::jobs::STATUS_ERR_TEXT),
                        None => ("checking the helper...", theme::TEXT_FAINT),
                    };
                    ui.label(RichText::new(t).size(11.0).color(c));
                });
                if self.copy.mode.needs_helper() && !self.copy.use_helper {
                    hint(ui, "Without the helper, files are stream copied on keyframes (exact trims need a transcode).");
                }
                ui.horizontal(|ui| {
                    super::label_w(ui, "", 96.0);
                    ui.checkbox(&mut self.copy.verify, "Compare frames before and after");
                });
            } else {
                ui.horizontal(|ui| {
                    super::label_w(ui, "Also copy", 96.0);
                    ui.checkbox(&mut self.copy.proxies, "Proxies");
                    ui.checkbox(&mut self.copy.analysis, "Analysis (transcripts, scenes...)");
                });
            }
            folder_field(ui, "To folder", &mut self.copy.dest, &mut self.dest_pick, "Folder for the copy");
            ui.horizontal(|ui| {
                super::label_w(ui, "Project name", 96.0);
                ui.add(egui::TextEdit::singleline(&mut self.copy.name).hint_text(app.cx.display_name()).desired_width(260.0));
            });
        });
        // Size estimate.
        let opts = self.copy.options();
        if self.plan_for.as_ref() != Some(&self.copy) {
            self.plan = None;
        }
        section(ui, "Estimate");
        match (&self.plan, &opts) {
            (Some(p), _) => {
                ui.label(RichText::new(format!("About {} (the media take {} now)", bytes(p.estimated_bytes), bytes(p.source_bytes))).size(12.0).color(theme::TEXT));
                let mut extra = Vec::new();
                if p.helper_bytes > 0 {
                    extra.push(format!("{} through the render helper", bytes(p.helper_bytes)));
                }
                if let Some(f) = p.free_bytes {
                    extra.push(format!("{} free on that drive", bytes(f)));
                }
                if !extra.is_empty() {
                    hint(ui, extra.join(", "));
                }
                if p.free_bytes.map(|f| f < p.estimated_bytes).unwrap_or(false) {
                    error(ui, "Not enough free space on the destination drive");
                }
                for w in p.warnings.iter().take(4) {
                    ui.label(RichText::new(w).size(11.0).color(super::jobs::STATUS_WARN));
                }
                egui::CollapsingHeader::new(format!("{} media files", p.media.len())).id_salt("pm-plan").show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                        for m in &p.media {
                            ui.horizontal(|ui| {
                                super::cell(ui, &m.name, 220.0, 11.0, theme::TEXT);
                                ui.label(RichText::new(format!("{:?}", m.action)).size(11.0).color(theme::TEXT_DIM));
                                ui.label(RichText::new(bytes(m.est_bytes)).size(11.0).color(theme::TEXT_FAINT));
                            });
                        }
                    });
                });
            }
            (None, Ok(_)) => hint(ui, if self.busy() { "Working it out..." } else { "Press Estimate to see how big the copy gets." }),
            (None, Err(e)) => hint(ui, e.clone()),
        }
        if let Some(r) = &self.copied {
            section(ui, "Done");
            ui.label(RichText::new(r.text()).size(11.0).color(theme::TEXT_DIM));
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let go = if self.copy.mode == Mode::Collect { "Collect" } else { "Consolidate" };
                if primary(ui, go, opts.is_ok() && !self.busy()).clicked() {
                    acts.push(Act::Copy);
                }
                if ui.add_enabled(opts.is_ok() && !self.busy(), egui::Button::new("Estimate")).clicked() {
                    acts.push(Act::Plan);
                }
                if let Some(r) = &self.copied {
                    if ui.button("Open the Copy").clicked() {
                        acts.push(Act::OpenProject(r.project_file.clone()));
                    }
                }
            });
        });
    }

    fn archive_ui(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        section(ui, "Archive");
        hint(ui, "The project and its media as one .zip or a folder you can move anywhere.");
        ui.add_enabled_ui(!self.busy(), |ui| {
            ui.horizontal(|ui| {
                super::label_w(ui, "As", 96.0);
                if ui.radio_value(&mut self.archive_zip, true, "A .zip file").clicked() && !self.archive_target.ends_with(".zip") {
                    self.archive_target.push_str(".zip");
                }
                if ui.radio_value(&mut self.archive_zip, false, "A folder").clicked() {
                    if let Some(s) = self.archive_target.strip_suffix(".zip") {
                        self.archive_target = s.to_string();
                    }
                }
                ui.checkbox(&mut self.archive_trim, "Trim to what's used (1 s handles)");
            });
            folder_field(ui, "Archive to", &mut self.archive_target, &mut self.archive_pick, "Archive location");
        });
        if let Some(r) = &self.archived {
            ui.label(RichText::new(format!("Archived {} files, {}, to {}", r.files, bytes(r.bytes), r.target.display())).size(12.0).color(theme::OK));
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, "Archive", !self.busy() && !self.archive_target.trim().is_empty()).clicked() {
                    acts.push(Act::Archive);
                }
            });
        });
        super::jobs::rule(ui);
        section(ui, "Restore");
        ui.add_enabled_ui(!self.busy(), |ui| {
            let [a, b] = &mut self.restore_picks;
            if let Some(p) = a {
                if let Some(r) = p.poll() {
                    if let Some(f) = r {
                        self.restore_src = f.display().to_string();
                    }
                    *a = None;
                }
            }
            ui.horizontal(|ui| {
                super::label_w(ui, "Archive", 96.0);
                let w = ui.available_width() - 76.0;
                ui.add(egui::TextEdit::singleline(&mut self.restore_src).hint_text("A .zip, or an archive folder").desired_width(w));
                if ui.add_enabled(a.is_none(), egui::Button::new("Browse...")).clicked() {
                    *a = Some(pick_file(ui.ctx(), "Archive to restore", &["zip"]));
                }
            });
            folder_field(ui, "Restore into", &mut self.restore_dest, b, "Restore into");
        });
        if let Some(r) = &self.restored {
            ui.label(RichText::new(format!("Restored {} files; {} media still missing", r.files, r.missing.len())).size(12.0).color(theme::OK));
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, "Restore", !self.busy() && !self.restore_src.trim().is_empty() && !self.restore_dest.trim().is_empty()).clicked() {
                    acts.push(Act::Restore);
                }
                if let Some(r) = &self.restored {
                    if ui.button("Open It").clicked() {
                        acts.push(Act::OpenProject(r.project_file.clone()));
                    }
                }
            });
        });
    }

    fn missing_ui(&mut self, ui: &mut Ui, app: &RazorApp, acts: &mut Vec<Act>) {
        if let Some(p) = &self.folder_pick {
            if let Some(r) = p.poll() {
                if let Some(f) = r {
                    let s = f.display().to_string();
                    if !self.search_folders.contains(&s) {
                        self.search_folders.push(s);
                    }
                }
                self.folder_pick = None;
            }
        }
        let Some(missing) = self.missing.clone() else {
            hint(ui, "Checking every media file...");
            return;
        };
        if missing.is_empty() {
            super::jobs::empty(ui, "No missing media", "Every file this project uses is where it was.");
            if let Some(m) = &self.relinked {
                ui.label(RichText::new(m).size(12.0).color(theme::OK));
            }
            return;
        }
        ui.label(RichText::new(format!("{} media files are missing or changed", missing.len())).size(12.0).color(super::jobs::STATUS_WARN));
        section(ui, "Search in");
        let mut remove = None;
        for (i, f) in self.search_folders.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(f).size(12.0));
                if ui.small_button("Remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.search_folders.remove(i);
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(self.folder_pick.is_none(), egui::Button::new("Add Folder...")).clicked() {
                self.folder_pick = Some(crate::panels::dialogs::pick_folder(ui.ctx(), "Search for missing media in"));
            }
            if ui.add_enabled(!self.search_folders.is_empty() && !self.busy(), egui::Button::new("Search")).clicked() {
                acts.push(Act::Search);
            }
        });
        egui::ScrollArea::vertical().max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
            for m in &missing {
                let name = app.cx.project.media(m.media).map(|x| x.name.clone()).unwrap_or_default();
                let found = self.found.iter().find(|f| f.media == m.media);
                ui.horizontal(|ui| {
                    super::cell(ui, &name, 180.0, 12.0, theme::TEXT);
                    let why = match m.why {
                        razor_manage::relink::MissingWhy::NotFound => "not found",
                        razor_manage::relink::MissingWhy::SizeChanged => "size changed",
                    };
                    ui.label(RichText::new(why).size(11.0).color(super::jobs::STATUS_ERR_TEXT));
                    match found {
                        Some(f) if !f.candidates.is_empty() => {
                            let cur = self.choices.get(&m.media).cloned();
                            egui::ComboBox::from_id_salt(("pm-cand", m.media.0)).width(300.0).selected_text(cur.clone().map(|c| super::jobs::elide(&c, 48)).unwrap_or_else(|| "Pick a file".into())).show_ui(ui, |ui| {
                                for c in &f.candidates {
                                    let mut sel = cur.as_deref() == Some(c.path.as_str());
                                    let label = format!("{}{}", c.path, if c.size_matches { "" } else { " (size differs)" });
                                    if ui.toggle_value(&mut sel, label).clicked() {
                                        self.choices.insert(m.media, c.path.clone());
                                    }
                                }
                                if ui.button("Leave missing").clicked() {
                                    self.choices.remove(&m.media);
                                }
                            });
                        }
                        Some(_) => {
                            ui.label(RichText::new("nothing found").size(11.0).color(theme::TEXT_FAINT));
                        }
                        None => {
                            ui.label(RichText::new(super::jobs::elide(&m.path, 50)).size(11.0).color(theme::TEXT_FAINT));
                        }
                    }
                });
            }
        });
        if let Some(m) = &self.relinked {
            ui.label(RichText::new(m).size(12.0).color(theme::OK));
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = self.choices.len();
                if primary(ui, &format!("Relink {n}"), n > 0 && !self.busy()).clicked() {
                    acts.push(Act::Relink);
                }
            });
        });
    }

    fn unused_ui(&mut self, ui: &mut Ui, app: &RazorApp, acts: &mut Vec<Act>) {
        section(ui, "Unused media");
        ui.checkbox(&mut self.subclips_count, "Media used only by subclips counts as used");
        let unused = app.cx.project.unused_media(self.subclips_count);
        if unused.is_empty() {
            hint(ui, "Every media item is used in a sequence.");
        } else {
            let names: Vec<String> = unused.iter().take(6).filter_map(|m| app.cx.project.media(*m).map(|x| x.name.clone())).collect();
            ui.label(RichText::new(format!("{} not used in any sequence: {}{}", unused.len(), names.join(", "), if unused.len() > 6 { ", ..." } else { "" })).size(12.0));
            hint(ui, "Removing takes them out of the project only; the files stay on disk. Undo puts them back.");
        }
        if let Some(n) = &self.unused_note {
            ui.label(RichText::new(n).size(12.0).color(theme::OK));
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, &format!("Remove {} Unused", unused.len()), !unused.is_empty()).clicked() {
                    acts.push(Act::RemoveUnused);
                }
            });
        });
        super::jobs::rule(ui);
        section(ui, "Duplicates");
        hint(ui, "The same file imported twice, by path or byte for byte. Merging keeps the most used one and points every clip at it.");
        match &self.dups {
            None => {}
            Some(d) if d.is_empty() => hint(ui, "No duplicates."),
            Some(d) => {
                for g in d.iter().take(20) {
                    let keep = app.cx.project.media(g.keep).map(|m| m.name.clone()).unwrap_or_default();
                    ui.label(RichText::new(format!("{keep}: {} more ({:?})", g.others.len(), g.why)).size(12.0));
                }
            }
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = self.dups.as_ref().map(|d| d.len()).unwrap_or(0);
                if primary(ui, &format!("Merge {n}"), n > 0).clicked() {
                    acts.push(Act::Merge);
                }
                if ui.add_enabled(!self.busy(), egui::Button::new("Find Duplicates")).clicked() {
                    acts.push(Act::FindDups);
                }
            });
        });
    }

    fn space_ui(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let Some(s) = &self.space else {
            hint(ui, "Measuring...");
            return;
        };
        let rowf = |ui: &mut Ui, label: &str, b: &razor_manage::space::Bucket, note: &str| {
            ui.horizontal(|ui| {
                super::label_w(ui, label, 140.0);
                super::cell(ui, &bytes(b.bytes), 90.0, 12.0, theme::TEXT);
                ui.label(RichText::new(format!("{} files{note}", b.files)).size(11.0).color(theme::TEXT_FAINT));
            });
        };
        section(ui, "This project");
        rowf(ui, "Media", &s.media, &if s.missing_media > 0 { format!(", {} missing", s.missing_media) } else { String::new() });
        rowf(ui, "Proxies", &s.proxies, "");
        rowf(ui, "Analysis", &s.analysis, "");
        rowf(ui, "AI mattes", &s.mattes, "");
        section(ui, "Cache folder");
        hint(ui, format!("{}{}", s.cache_dir, s.cache_free.map(|f| format!(", {} free", bytes(f))).unwrap_or_default()));
        rowf(ui, "Render previews", &s.render_previews, "");
        rowf(ui, "Reframe", &s.reframe, "");
        rowf(ui, "Leftover temp files", &s.temp, "");
        rowf(ui, "Other", &s.other_cache, " (kept)");
        section(ui, "Clean caches");
        hint(ui, "Only Razor's own cache files that it can make again are deleted. Media and anything outside the cache folders are never touched.");
        ui.add_enabled_ui(!self.busy(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.clean.render_previews, "Render previews");
                ui.checkbox(&mut self.clean.temp_files, "Temp files");
                ui.checkbox(&mut self.clean.reframe, "Reframe");
                ui.checkbox(&mut self.clean.proxies, "This project's proxies");
                ui.checkbox(&mut self.clean.analysis, "This project's analysis");
            });
        });
        if let Some(r) = &self.cleaned {
            let what = if r.dry_run { "Would free" } else { "Freed" };
            ui.label(RichText::new(format!("{what} {} in {} files{}", bytes(r.freed), r.deleted.len(), if r.skipped.is_empty() { String::new() } else { format!("; {} left alone", r.skipped.len()) })).size(12.0).color(if r.dry_run { theme::TEXT_DIM } else { theme::OK }));
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, "Clean", !self.busy()).clicked() {
                    acts.push(Act::Clean(false));
                }
                if ui.add_enabled(!self.busy(), egui::Button::new("Preview")).clicked() {
                    acts.push(Act::Clean(true));
                }
                if ui.add_enabled(!self.busy(), egui::Button::new("Measure Again")).clicked() {
                    acts.push(Act::Measure);
                }
            });
        });
    }

    // ---- actions --------------------------------------------------------------------------

    fn act(&mut self, app: &mut RazorApp, ctx: &egui::Context, a: Act) {
        match a {
            Act::Plan => {
                let Ok(o) = self.copy.options() else { return };
                self.plan_for = Some(self.copy.clone());
                let p = app.cx.project.clone();
                self.spawn(app, ctx, "Estimate", false, move |ctl| razor_manage::consolidate::plan(&p, &Tools::detect(), &o, ctl).map(|x| Outcome::Plan(Box::new(x))).map_err(manage_err));
            }
            Act::Copy => {
                let Ok(o) = self.copy.options() else { return };
                let helper = self.copy.use_helper && self.copy.mode.needs_helper();
                self.copied = None;
                let p = app.cx.project.clone();
                let what = if self.copy.mode == Mode::Collect { "Collect files" } else { "Consolidate" };
                self.spawn(app, ctx, what, true, move |ctl| {
                    let tools = Tools::detect();
                    let plan = razor_manage::consolidate::plan(&p, &tools, &o, ctl).map_err(manage_err)?;
                    let h = helper.then(Helper::detect);
                    razor_manage::consolidate::execute(&p, &plan, &tools, h.as_ref(), ctl).map(|r| Outcome::Copied(Box::new(r))).map_err(manage_err)
                });
            }
            Act::Archive => {
                let target = PathBuf::from(self.archive_target.trim());
                let content = if self.archive_trim { Options::consolidate(&target) } else { Options::collect(&target) };
                let o = ArchiveOptions { target, format: if self.archive_zip { Format::Zip } else { Format::Folder }, content };
                let p = app.cx.project.clone();
                self.archived = None;
                self.spawn(app, ctx, "Archive", true, move |ctl| razor_manage::archive::archive(&p, &o, &Tools::detect(), None, ctl).map(|r| Outcome::Archived(Box::new(r))).map_err(manage_err));
            }
            Act::Restore => {
                let (src, dest) = (PathBuf::from(self.restore_src.trim()), PathBuf::from(self.restore_dest.trim()));
                self.restored = None;
                self.spawn(app, ctx, "Restore", true, move |ctl| razor_manage::archive::restore(&src, &dest, ctl).map(Outcome::Restored).map_err(manage_err));
            }
            Act::OpenProject(p) => app.request(AfterConfirm::Open(Some(p)), ctx),
            Act::Search => {
                let p = app.cx.project.clone();
                let o = SearchOptions::new(self.search_folders.iter().map(PathBuf::from).collect());
                self.relinked = None;
                self.spawn(app, ctx, "Search for missing media", false, move |ctl| razor_manage::relink::search(&p, None, &o, ctl).map(Outcome::Found).map_err(manage_err));
            }
            Act::Relink => {
                // Probe the picks with razor-media off the UI thread; the relink itself is one
                // undo step when they come back.
                let picks: Vec<(MediaId, String)> = self.choices.iter().map(|(m, p)| (*m, p.clone())).collect();
                self.spawn(app, ctx, "Relink", false, move |ctl| {
                    let mut out = Vec::new();
                    for (m, path) in picks {
                        ctl.check().map_err(manage_err)?;
                        let r = razor_media::probe(std::path::Path::new(&path)).map_err(|e| e.to_string());
                        out.push((m, path, r));
                    }
                    Ok(Outcome::Probed(out))
                });
            }
            Act::RemoveUnused => {
                let sub = self.subclips_count;
                if let Some(ids) = app.cx.edit("Remove Unused Media", |p| p.remove_unused_media(sub)) {
                    for id in &ids {
                        if let Some(a) = &app.cx.media.analysis {
                            a.queue.cancel_media(*id);
                        }
                    }
                    self.unused_note = Some(format!("Removed {} media items (Undo puts them back)", ids.len()));
                }
            }
            Act::FindDups => {
                let p = app.cx.project.clone();
                self.spawn(app, ctx, "Find duplicates", false, move |ctl| razor_manage::relink::duplicates(&p, ctl).map(Outcome::Dups).map_err(manage_err));
            }
            Act::Merge => {
                let groups = self.dups.take().unwrap_or_default();
                let n = groups.len();
                if app.cx.edit("Merge Duplicate Media", |p| groups.iter().try_for_each(|g| p.merge_media(g.keep, &g.others))).is_some() {
                    self.unused_note = Some(format!("Merged {n} duplicate groups"));
                }
            }
            Act::Measure => self.space = None,
            Act::Clean(dry) => {
                let mut o = self.clean.clone();
                o.dry_run = dry;
                let p = with_real_cache(&app.cx.project);
                self.spawn(app, ctx, "Clean caches", !dry, move |ctl| razor_manage::space::clean(&p, &o, ctl).map(|r| Outcome::Clean(Box::new(r))).map_err(manage_err));
            }
        }
    }
}

enum Act {
    Plan,
    Copy,
    Archive,
    Restore,
    OpenProject(PathBuf),
    Search,
    Relink,
    RemoveUnused,
    FindDups,
    Merge,
    Measure,
    Clean(bool),
}

/// The project as razor-manage should see it for space and cleaning: with the cache folder the
/// app really uses (the project's when its drive is there, else Razor's own).
fn with_real_cache(p: &Project) -> Project {
    let mut c = p.clone();
    c.settings.cache_dir = crate::wire::cache_dir(p).display().to_string();
    c
}

/// For tests and the screenshot script: a project's missing media without the dialog.
pub fn missing_count(p: &Project) -> usize {
    razor_manage::relink::missing(p).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(mode: Mode, helper: bool) -> CopySettings {
        CopySettings { dest: "/tmp/x".into(), name: String::new(), default_name: String::new(), mode, handles: 2.0, codec: Intermediate::DnxhrHq, use_helper: helper, only_sequence: None, proxies: false, analysis: true, verify: false }
    }

    #[test]
    fn settings_map_to_razor_manage_options() {
        let o = settings(Mode::Collect, true).options().unwrap();
        assert_eq!(o.mode, TrimMode::CopyWhole);
        assert!(!o.include_proxies && o.include_analysis);
        let o = settings(Mode::Exact, true).options().unwrap();
        assert_eq!(o.mode, TrimMode::Exact(Intermediate::DnxhrHq));
        assert_eq!(o.handles, Time::from_secs(2.0));
        assert_eq!(o.verify_samples, 0);
        // No helper: nothing can transcode, so stream copy.
        assert_eq!(settings(Mode::Auto, false).options().unwrap().mode, TrimMode::StreamCopy);
        let mut s = settings(Mode::StreamCopy, true);
        s.only_sequence = Some(SequenceId(7));
        assert_eq!(s.options().unwrap().scope, Scope::Sequences { ids: vec![SequenceId(7)] });
        s.dest.clear();
        assert!(s.options().is_err());
    }

    #[test]
    fn manager_names_the_project_as_the_title_bar_does() {
        // A project saved as "Hockey Reel.razorproj" whose internal name is still "Untitled".
        let mut cx = crate::ctx::AppCtx::new(Project::new("Untitled"));
        cx.project_path = Some(PathBuf::from("/reels/Hockey Reel.razorproj"));
        assert_eq!(cx.display_name(), "Hockey Reel");
        let mut pm = ProjectManager::default();
        pm.open(&cx);
        assert!(pm.copy.dest.ends_with("Hockey Reel"), "{}", pm.copy.dest);
        assert!(pm.archive_target.ends_with("Hockey Reel.zip"), "{}", pm.archive_target);
        assert_eq!(pm.copy.options().unwrap().name.as_deref(), Some("Hockey Reel"));
        // A typed name still wins.
        pm.copy.name = "Playoffs".into();
        assert_eq!(pm.copy.options().unwrap().name.as_deref(), Some("Playoffs"));
    }

    #[test]
    fn missing_media_found_on_a_project() {
        let mut p = Project::new("t");
        let info = MediaInfo { kind: razor_core::MediaKind::Video, duration: Time::from_secs(1.0), video: None, audio: vec![], container: String::new(), creation_time: None, timecode: None, file_size: 0 };
        p.import_media("/nope/a.mov", info, None).unwrap();
        assert_eq!(missing_count(&p), 1);
    }
}
