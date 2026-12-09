//! File > Import From > Premiere Pro Project (razor-prproj): open a .prproj as a new project or
//! into the current one, re-probe its media with razor-media and relink what's on disk, then
//! show the import report grouped.

use super::task::Task;
use super::{error, hint, primary, section, window};
use crate::app::RazorApp;
use crate::panels::dialogs::{pick_file, Pending};
use crate::theme;
use eframe::egui::{self, vec2, RichText};
use razor_core::{MediaId, Project};
use razor_prproj::{ImportReport, Severity};
use std::path::{Path, PathBuf};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Into {
    NewProject,
    Current,
}

/// What re-probing found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Relinked {
    /// Probed and relinked with fresh info.
    pub probed: usize,
    /// On disk but razor-media couldn't open it (kept Premiere's info).
    pub unreadable: Vec<String>,
    /// Not on disk (offline).
    pub missing: usize,
}

pub struct Imported {
    pub project: Project,
    pub report: ImportReport,
    pub relinked: Relinked,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub enum Step {
    Reading,
    Probing { done: usize, total: usize, name: String },
}

/// Open and re-probe. `first_id` is the current project's `ids().peek()` when importing into
/// it (0 for a new project).
pub fn import(path: &Path, first_id: u64, step: &mut dyn FnMut(Step), cancelled: &dyn Fn() -> bool) -> Result<Imported, String> {
    step(Step::Reading);
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = razor_prproj::xml::read_maybe_gzip(&path).map_err(|e| format!("{e:#}"))?;
    let (mut project, report) = razor_prproj::import_xml_ids(&text, Some(&path), true, first_id).map_err(|e| format!("{e:#}"))?;
    let relinked = reprobe(&mut project, step, cancelled)?;
    Ok(Imported { project, report, relinked, path })
}

/// Probe every media file that's on disk with razor-media and relink it with what it really
/// is (Premiere's project only says so much about codecs, streams and color).
pub fn reprobe(p: &mut Project, step: &mut dyn FnMut(Step), cancelled: &dyn Fn() -> bool) -> Result<Relinked, String> {
    let mut out = Relinked::default();
    let list: Vec<(MediaId, String, String)> = p.media.iter().map(|m| (m.id, m.path.clone(), m.name.clone())).collect();
    let total = list.len();
    for (i, (id, path, name)) in list.into_iter().enumerate() {
        if cancelled() {
            return Err("cancelled".into());
        }
        step(Step::Probing { done: i, total, name: name.clone() });
        if path.is_empty() || !Path::new(&path).exists() {
            out.missing += 1;
            continue;
        }
        match razor_media::probe(Path::new(&path)) {
            Ok(info) => match p.relink_media(id, &path, Some(info)) {
                Ok(()) => out.probed += 1,
                Err(e) => out.unreadable.push(format!("{name}: {e}")),
            },
            Err(e) => out.unreadable.push(format!("{name}: {e}")),
        }
    }
    Ok(out)
}

pub struct PremiereImport {
    pub visible: bool,
    path: String,
    into: Into,
    pick: Option<Pending<Option<PathBuf>>>,
    task: Option<Task<Step, Result<Imported, String>>>,
    /// Done and waiting for the person to choose (new project over unsaved changes).
    ready: Option<Imported>,
    /// The last result's report, shown after it went in.
    shown: Option<(ImportReport, Relinked, String)>,
    error: Option<String>,
}

impl Default for PremiereImport {
    fn default() -> Self {
        PremiereImport { visible: false, path: String::new(), into: Into::NewProject, pick: None, task: None, ready: None, shown: None, error: None }
    }
}

impl PremiereImport {
    pub fn open(&mut self, ctx: &egui::Context) {
        self.visible = true;
        if self.path.is_empty() && self.task.is_none() && self.pick.is_none() {
            self.pick = Some(pick_file(ctx, "Import Premiere Pro project", &["prproj"]));
        }
    }

    pub fn running(&self) -> bool {
        self.task.is_some()
    }
    pub fn describe(&self) -> String {
        if let Some(e) = &self.error {
            return format!("error: {e}");
        }
        match &self.shown {
            Some((r, rel, what)) => format!("{what} {} warnings, {} notes; re-probed {}, missing {}, unreadable {}", r.warning_count(), r.warnings.len() - r.warning_count(), rel.probed, rel.missing, rel.unreadable.len()),
            None if self.ready.is_some() => "waiting: unsaved changes".into(),
            None => "nothing imported".into(),
        }
    }

    /// Start an import (the dialog's Import button; the screenshot script calls it directly).
    pub fn start(&mut self, app: &RazorApp, ctx: &egui::Context, path: PathBuf, into: Into) {
        self.visible = true;
        self.path = path.display().to_string();
        self.into = into;
        self.error = None;
        self.shown = None;
        self.ready = None;
        let first = if into == Into::Current { app.cx.project.ids().peek() } else { 0 };
        self.task = Some(Task::spawn("prproj-import", Some(ctx.clone()), move |r| {
            let flag = r.cancel_flag();
            import(&path, first, &mut |s| r.send(s), &|| flag.load(std::sync::atomic::Ordering::Relaxed))
        }));
    }

    fn apply(&mut self, app: &mut RazorApp, imp: Imported) {
        let name = imp.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Premiere".into());
        let online: Vec<MediaId> = imp.project.media.iter().filter(|m| !m.offline).map(|m| m.id).collect();
        let proxies: Vec<MediaId> = imp.project.media.iter().filter(|m| !m.offline && razor_core::ops::needs_proxy(&m.info)).map(|m| m.id).collect();
        let transcripts: Vec<MediaId> = imp.project.media.iter().filter(|m| !m.offline && m.info.has_audio()).map(|m| m.id).collect();
        let report = (imp.report.clone(), imp.relinked.clone(), String::new());
        match self.into {
            Into::NewProject => {
                app.pause();
                let mut p = imp.project;
                p.name = name.clone();
                app.cx.replace_project(p, None);
                app.timeline.fit();
                app.status.set(format!("Opened Premiere project {name} (not saved yet)"));
                self.shown = Some((report.0, report.1, format!("Opened as a new project, \"{name}\". Save it to keep it.")));
            }
            Into::Current => {
                let label = format!("Import Premiere Project {name}");
                let bin = format!("Premiere: {name}");
                match app.cx.edit(&label, |p| p.absorb_project(imp.project, &bin)) {
                    Some(r) => {
                        app.status.set(format!("Imported {name}: {} media, {} sequences in bin \"{bin}\"", r.media.len(), r.sequences.len()));
                        self.shown = Some((report.0, report.1, format!("Added to this project in the bin \"{bin}\": {} media, {} sequences. Undo takes it all out.", r.media.len(), r.sequences.len())));
                    }
                    None => {
                        self.error = Some("Couldn't add it to this project (see the status bar)".into());
                        return;
                    }
                }
            }
        }
        super::after_ingest(app, &online, &proxies, &transcripts);
    }

    pub fn show(&mut self, app: &mut RazorApp, ctx: &egui::Context) {
        if let Some(p) = &self.pick {
            if let Some(r) = p.poll() {
                self.pick = None;
                if let Some(path) = r {
                    self.path = path.display().to_string();
                }
            }
        }
        if let Some(t) = &mut self.task {
            if t.poll() {
                match t.take() {
                    Some(Ok(imp)) => {
                        if self.into == Into::NewProject && app.cx.dirty() {
                            self.ready = Some(imp);
                        } else {
                            self.apply(app, imp);
                        }
                    }
                    Some(Err(e)) => self.error = Some(e),
                    None => {}
                }
                self.task = None;
            }
        }
        if !self.visible {
            return;
        }
        let mut open = true;
        let mut go = None;
        let mut apply_ready = false;
        let mut drop_ready = false;
        window("Import Premiere Pro Project", 600.0).open(&mut open).show(ctx, |ui| {
            ui.add_enabled_ui(self.task.is_none(), |ui| {
                ui.horizontal(|ui| {
                    super::label_w(ui, "Project file", 96.0);
                    let w = ui.available_width() - 76.0;
                    ui.add(egui::TextEdit::singleline(&mut self.path).hint_text("Choose a .prproj").desired_width(w));
                    if ui.add_enabled(self.pick.is_none(), egui::Button::new("Browse...")).clicked() {
                        self.pick = Some(pick_file(ctx, "Import Premiere Pro project", &["prproj"]));
                    }
                });
                ui.horizontal(|ui| {
                    super::label_w(ui, "Open it", 96.0);
                    ui.radio_value(&mut self.into, Into::NewProject, "As a new project");
                    ui.radio_value(&mut self.into, Into::Current, "Into this project");
                });
                hint(ui, "Media files are opened again with Razor's own probe and relinked; files that aren't on disk come in offline.");
            });
            if let Some(t) = &self.task {
                ui.add_space(6.0);
                let (f, line) = match &t.progress {
                    Some(Step::Probing { done, total, name }) => (*done as f32 / (*total).max(1) as f32, format!("Checking media: {name} ({} of {total})", done + 1)),
                    _ => (0.0, "Reading the project...".into()),
                };
                super::progress(ui, f, &line);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            t.cancel();
                        }
                    });
                });
            }
            if let Some(e) = &self.error {
                error(ui, e.clone());
            }
            if let Some(imp) = &self.ready {
                ui.add_space(6.0);
                ui.label(RichText::new(format!("\"{}\" has unsaved changes that are lost if the Premiere project opens in its place.", app.cx.project.name)).color(super::jobs::STATUS_WARN));
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        drop_ready = true;
                    }
                    if ui.button("Import Into This Project Instead").clicked() {
                        self.into = Into::Current;
                        drop_ready = true;
                        go = Some(PathBuf::from(&self.path));
                    }
                    if primary(ui, "Open Anyway", true).clicked() {
                        apply_ready = true;
                    }
                });
                let _ = imp;
            }
            if let Some((rep, rel, what)) = &self.shown {
                report_ui(ui, rep, rel, what);
            }
            if self.task.is_none() && self.ready.is_none() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let ok = self.path.trim().to_ascii_lowercase().ends_with(".prproj");
                        if primary(ui, if self.shown.is_some() { "Import Another" } else { "Import" }, ok).clicked() {
                            go = Some(PathBuf::from(self.path.trim()));
                        }
                    });
                });
            }
        });
        if drop_ready {
            self.ready = None;
        }
        if apply_ready {
            if let Some(imp) = self.ready.take() {
                self.apply(app, imp);
            }
        }
        if let Some(p) = go {
            let into = self.into;
            self.start(app, ctx, p, into);
        }
        if !open {
            self.visible = false;
        }
    }
}

/// The report: counts, relink results, then every warning folded by message.
fn report_ui(ui: &mut egui::Ui, r: &ImportReport, rel: &Relinked, what: &str) {
    section(ui, "Import report");
    ui.label(RichText::new(what).size(12.0).color(theme::OK));
    let c = &r.counts;
    hint(
        ui,
        format!(
            "{} sequences, {} tracks, {} clips, {} transitions, {} markers, {} captions; {} media ({} offline), {} bins",
            c.sequences, c.tracks, c.items, c.transitions, c.markers, c.captions, c.media, c.media_offline, c.bins
        ),
    );
    hint(ui, format!("Media re-probed and relinked: {}; not on disk: {}; couldn't be read: {}", rel.probed, rel.missing, rel.unreadable.len()));
    let groups = r.grouped();
    let warns = r.warning_count();
    ui.add_space(4.0);
    ui.label(RichText::new(format!("{warns} warnings, {} notes", r.warnings.len() - warns)).size(12.0).color(theme::TEXT_DIM));
    egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
        for u in &rel.unreadable {
            line(ui, Severity::Warning, "probe", u, 1, &[]);
        }
        for (sev, code, msg, n, ctx) in &groups {
            line(ui, *sev, code, msg, *n, ctx);
        }
        if groups.is_empty() && rel.unreadable.is_empty() {
            hint(ui, "Everything came across.");
        }
    });
}

fn line(ui: &mut egui::Ui, sev: Severity, code: &str, msg: &str, n: usize, places: &[String]) {
    ui.horizontal_top(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(10.0, 16.0), egui::Sense::hover());
        let col = if sev == Severity::Warning { super::jobs::STATUS_WARN } else { super::jobs::STATUS_INFO };
        ui.painter().circle_filled(r.center(), 3.5, col);
        let chip = RichText::new(code).size(10.0).color(theme::TEXT_DIM).background_color(theme::BG3);
        ui.label(chip);
        ui.vertical(|ui| {
            let count = if n > 1 { format!("  x{n}") } else { String::new() };
            ui.label(RichText::new(format!("{msg}{count}")).size(12.0).color(theme::TEXT));
            if !places.is_empty() {
                ui.label(RichText::new(places.join("; ")).size(11.0).color(theme::TEXT_FAINT));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny Premiere project: one bin, one media file, no sequences.
    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8" ?>
<PremiereData Version="3">
<Project ObjectRef="1"/>
<Project ObjectID="1" ClassID="62ad66dd-0dcd-42da-a660-6d8fbde94876" Version="42"><Node><Properties></Properties></Node><RootProjectItem ObjectURef="root"/></Project>
<RootProjectItem ObjectUID="root"><ProjectItem><Name>Root Bin</Name></ProjectItem><ProjectItemContainer><Items></Items></ProjectItemContainer></RootProjectItem>
</PremiereData>"#;

    #[test]
    fn imports_new_and_into_current() {
        let dir = std::env::temp_dir().join(format!("razor-prproj-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("Tiny.prproj");
        std::fs::write(&f, XML).unwrap();
        let imp = import(&f, 0, &mut |_| {}, &|| false).unwrap();
        imp.project.validate().unwrap();
        assert_eq!(imp.project.sequences.len(), 1);
        let mut cur = Project::new("Mine");
        let n = cur.sequences.len();
        let imp = import(&f, cur.ids().peek(), &mut |_| {}, &|| false).unwrap();
        cur.absorb_project(imp.project, "Premiere: Tiny").unwrap();
        assert_eq!(cur.sequences.len(), n + 1);
        cur.validate().unwrap();
        assert!(import(&dir.join("nope.prproj"), 0, &mut |_| {}, &|| false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reprobe_counts_missing() {
        let mut p = Project::new("t");
        let info = razor_core::MediaInfo { kind: razor_core::MediaKind::Video, duration: razor_core::Time::from_secs(2.0), video: None, audio: vec![], container: String::new(), creation_time: None, timecode: None, file_size: 0 };
        p.import_media("/definitely/not/here.mov", info, None).unwrap();
        let r = reprobe(&mut p, &mut |_| {}, &|| false).unwrap();
        assert_eq!(r.missing, 1);
        assert_eq!(r.probed, 0);
        assert!(reprobe(&mut p, &mut |_| {}, &|| true).is_err());
    }
}
