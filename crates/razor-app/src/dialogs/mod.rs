//! Media dialogs and panels wired to the backend crates:
//!
//! - File > Import from iPhone or Camera (`phone`, razor-import) and File > Offload Card
//! - File > Import > Premiere Pro Project (`premiere`, razor-prproj)
//! - File > Project Manager (`manager`, razor-manage)
//! - the media bin's footage search mode (`search`, razor-search)
//! - the Jobs panel (`jobs`): razor-analysis's queue, search indexing, exports and every job the
//!   dialogs start, with the render helper's reachability
//!
//! The shell calls `menu_entries` from the File menu, `frame` once per frame (after its own
//! dialogs) and adds `panels()` to its panel list. Long work runs on worker threads (`task`);
//! project changes go through `AppCtx::edit` so each is one undo step.

pub mod jobs;
pub mod manager;
pub mod phone;
pub mod premiere;
pub mod search;
pub mod shot;
pub mod task;

use crate::app::RazorApp;
use crate::panel::Panel;
use crate::theme;
use eframe::egui::{self, vec2, RichText, Ui};
use std::path::PathBuf;
use std::sync::Arc;

/// State the dialogs share with panels (the media bin, the Jobs panel). Lives in
/// `AppCtx::media`.
pub struct Shared {
    pub jobs: jobs::Jobs,
    pub helper: Arc<jobs::Helper>,
    /// The project's razor-analysis queue once it's open.
    pub analysis: Option<Arc<crate::wire::hooks::Analysis>>,
    pub search: search::FootageSearch,
    /// Put the media bin in footage search mode with this query (screenshot script, Ask AI).
    pub bin_request: Option<String>,
}

impl Default for Shared {
    fn default() -> Self {
        Shared { jobs: Default::default(), helper: jobs::Helper::new(), analysis: None, search: Default::default(), bin_request: None }
    }
}

/// Which dialog to open.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Open {
    PhoneImport,
    OffloadCard,
    Premiere,
    ProjectManager,
    Jobs,
}

fn open_id() -> egui::Id {
    egui::Id::unique("razor-media-dialog-open")
}

/// Ask for a dialog from anywhere with the egui context (menus, shortcuts, panels).
pub fn request(ctx: &egui::Context, o: Open) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<Open>>(open_id()).push(o));
}

/// The File menu's entries for these dialogs. One call from the shell's File menu, right after
/// Import.
pub fn menu_entries(ui: &mut Ui) {
    let item = |ui: &mut Ui, label: &str, o: Open| {
        if ui.button(label).clicked() {
            request(ui.ctx(), o);
            ui.close();
        }
    };
    ui.menu_button("Import From", |ui| {
        item(ui, "iPhone or Camera...", Open::PhoneImport);
        item(ui, "Premiere Pro Project...", Open::Premiere);
    });
    item(ui, "Offload Card...", Open::OffloadCard);
    item(ui, "Project Manager...", Open::ProjectManager);
}

/// The panels this module adds (Window > Jobs; the Window menu lists every panel).
pub fn panels() -> Vec<Box<dyn Panel>> {
    vec![Box::new(jobs::JobsPanel::default())]
}

/// Every dialog's state. Lives on `RazorApp`.
#[derive(Default)]
pub struct Dialogs {
    pub phone: phone::PhoneImport,
    pub offload: phone::Offload,
    pub premiere: premiere::PremiereImport,
    pub manager: manager::ProjectManager,
}

/// Once per frame, after the shell's own dialogs.
pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    let asked: Vec<Open> = ctx.data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<Vec<Open>>(open_id())));
    for o in asked {
        match o {
            Open::PhoneImport => app.dialogs.phone.open(ctx),
            Open::OffloadCard => app.dialogs.offload.open(),
            Open::Premiere => app.dialogs.premiere.open(ctx),
            Open::ProjectManager => app.dialogs.manager.open(&app.cx),
            Open::Jobs => app.show_panel("Jobs"),
        }
    }
    let mut d = std::mem::take(&mut app.dialogs);
    d.phone.show(app, ctx);
    d.offload.show(app, ctx);
    d.premiere.show(app, ctx);
    d.manager.show(app, ctx);
    app.dialogs = d;
    let p = app.cx.project.clone();
    app.cx.media.search.tick(&p, ctx);
}

/// After media came into the project (any import path): proxies and transcripts for what
/// needs them, the usual analysis, thumbnails, and footage search indexing.
pub fn after_ingest(app: &mut RazorApp, added: &[razor_core::MediaId], proxies: &[razor_core::MediaId], transcripts: &[razor_core::MediaId]) {
    if let Some(w) = &app.wire {
        w.on_import(&app.cx.project, added);
    }
    if let Some(a) = app.cx.media.analysis.clone() {
        let n = jobs::queue_helper_work(&a, &app.cx.project, proxies, transcripts);
        if n > 0 && app.cx.media.helper.up() == Some(false) {
            let what = if n == 1 { "1 proxy or transcript job waits".to_string() } else { format!("{n} proxy and transcript jobs wait") };
            app.status.set(format!("{what} for the render helper (Window > Jobs)"));
        }
    }
    let p = app.cx.project.clone();
    let shared = &mut app.cx.media;
    shared.search.queue_index(&p, added, &shared.jobs, &shared.helper);
}

// ---- shared bits of dialog UI ---------------------------------------------------------------

/// A dialog window in Razor's style: title in `heading`, fixed width, centered.
pub fn window(title: &str, width: f32) -> egui::Window<'_> {
    egui::Window::new(RichText::new(title).font(theme::semibold(15.0)))
        .id(egui::Id::unique(("razor-media-dialog", title)))
        .collapsible(false)
        .resizable(false)
        .default_width(width)
        .min_width(width)
        .max_width(width)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
}

/// The amber button for the one action a dialog is for.
pub fn primary(ui: &mut Ui, label: &str, enabled: bool) -> egui::Response {
    let text = RichText::new(label).font(theme::semibold(12.0)).color(if enabled { theme::TEXT_ON_ACCENT } else { theme::TEXT_DISABLED });
    let b = egui::Button::new(text).fill(if enabled { theme::ACCENT } else { theme::BG3 }).corner_radius(4.0).min_size(vec2(88.0, 26.0));
    ui.add_enabled(enabled, b)
}

pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).font(theme::semibold(13.0)).color(theme::TEXT));
    ui.add_space(2.0);
}

pub fn hint(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).size(11.0).color(theme::TEXT_FAINT));
}

pub fn error(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).size(12.0).color(jobs::STATUS_ERR_TEXT));
}

/// A form label in a fixed-width column, left aligned.
pub fn label_w(ui: &mut Ui, text: &str, w: f32) {
    cell(ui, text, w, 11.0, theme::TEXT_DIM);
}

/// Text in a fixed-width cell, left aligned and cut short with "..." when it doesn't fit.
pub fn cell(ui: &mut Ui, text: &str, w: f32, size: f32, color: egui::Color32) {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 22.0), egui::Sense::hover());
    let font = egui::FontId::proportional(size);
    let mut t = text.to_string();
    let mut g = ui.painter().layout_no_wrap(t.clone(), font.clone(), color);
    let cut = g.size().x > w - 4.0;
    while g.size().x > w - 4.0 && t.chars().count() > 4 {
        let keep = t.trim_end_matches("...").chars().count().saturating_sub(2);
        t = t.chars().take(keep).collect::<String>() + "...";
        g = ui.painter().layout_no_wrap(t.clone(), font.clone(), color);
    }
    ui.painter().galley(egui::pos2(r.left(), r.center().y - g.size().y / 2.0), g, color);
    if cut {
        resp.on_hover_text(text);
    }
}

/// A path text field with a Browse button that opens a folder picker on a worker thread.
pub fn folder_field(ui: &mut Ui, label: &str, path: &mut String, pending: &mut Option<crate::panels::dialogs::Pending<Option<PathBuf>>>, title: &str) {
    if let Some(p) = pending {
        if let Some(r) = p.poll() {
            if let Some(d) = r {
                *path = d.display().to_string();
            }
            *pending = None;
        }
    }
    ui.horizontal(|ui| {
        label_w(ui, label, 96.0);
        let w = ui.available_width() - 76.0;
        ui.add(egui::TextEdit::singleline(path).desired_width(w).font(egui::FontId::proportional(12.0)));
        if ui.add_enabled(pending.is_none(), egui::Button::new("Browse...")).clicked() {
            *pending = Some(crate::panels::dialogs::pick_folder(ui.ctx(), title));
        }
    });
}

/// A thin progress bar with a line of text under it.
pub fn progress(ui: &mut Ui, fraction: f32, line: &str) {
    ui.add(egui::ProgressBar::new(fraction.clamp(0.0, 1.0)).desired_height(6.0).fill(theme::ACCENT));
    ui.label(RichText::new(line).size(11.0).color(theme::TEXT_DIM));
}

/// Default folder for new things: F:\Space\Razor\<sub> on Windows, Razor's own folder elsewhere.
pub fn default_dir(sub: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"F:\Space\Razor").join(sub)
    } else {
        crate::shell::paths::root().join(sub)
    }
}
