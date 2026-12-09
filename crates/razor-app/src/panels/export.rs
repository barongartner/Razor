//! Export panel, laid out like an export settings dialog: the preset list on the left (My
//! Presets first), the settings on the right. Picking a preset loads it into the custom
//! settings, where every field razor-export supports can be changed (format, codec, size and
//! fit, frame rate, quality or bitrate or two-pass, speed, profile, level, bit depth, keyframes,
//! color tags, audio codec, bitrate, sample rate, channels, loudness normalization, captions,
//! range, folder and file name with tokens, where it renders, verification). The estimate and
//! the validation messages update as you go; the result can be saved as a named preset. The
//! queue below shows each job's settings. Presets, validity rules and the queue live in
//! razor-export behind the `ExportQueue` hook; the full custom preset goes through it.

use super::dialogs::{self, Pending};
use super::hooks::{CaptionChoice, ExportJob, ExportPreset, ExportRequest, ExportWhere, JobState};
use super::style::{self, Icon, ROW_H};
use crate::ctx::{AppCtx, Command};
use crate::panel::Panel;
use eframe::egui::{self, Color32, Rect, RichText, Sense, Ui, pos2, vec2};
use razor_core::*;
use razor_export::custom::{self, Severity};
use razor_export::preset::{AudioCodec, Container, Fit, LoudnessTarget, Matrix, OutputSize, PixFmt, Preset, Range as ColorRange, RateControl, VideoCodec};
use razor_export::timing::SourceFormat;
use std::path::{Path, PathBuf};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RangeMode {
    Whole,
    InOut,
    /// From the first selected clip to the end of the last one.
    WorkArea,
}

#[derive(Clone, Debug, PartialEq)]
enum Naming {
    /// Save the current settings as a new preset (or over the user preset with that name).
    SaveAs(String),
    Rename(String, String),
}

pub struct Export {
    /// Selected preset id, and the settings being edited (a copy of it, maybe changed).
    preset: Option<String>,
    work: Option<Preset>,
    range: RangeMode,
    folder: String,
    /// `folder` is the default (the project's folder or Videos), not one the user chose, so it
    /// follows the project when it's saved somewhere.
    folder_auto: bool,
    /// File name without extension; may hold tokens like {sequence}.
    name: String,
    location: ExportWhere,
    verify: bool,
    captions: CaptionChoice,
    lock_aspect: bool,
    /// The size picker is on "Custom" (shows the width and height fields).
    custom_size: bool,
    naming: Option<Naming>,
    focus_name: bool,
    /// `RAZOR_SHOT_EXPORT_PRESET` was applied.
    shot_done: bool,
    note: Option<(String, bool)>,
    /// When the current note first showed (success notes clear after `NOTE_HOLD`).
    note_since: Option<(String, std::time::Instant)>,
    save: Option<Pending<Option<PathBuf>>>,
    folder_pick: Option<Pending<Option<PathBuf>>>,
    exists: ExistsCheck,
}

impl Default for Export {
    fn default() -> Self {
        Export {
            preset: None,
            work: None,
            range: RangeMode::Whole,
            folder: String::new(),
            folder_auto: true,
            name: "{sequence}".into(),
            location: ExportWhere::Helper,
            verify: true,
            captions: CaptionChoice::default(),
            lock_aspect: true,
            custom_size: false,
            naming: None,
            focus_name: false,
            shot_done: false,
            note: None,
            note_since: None,
            save: None,
            folder_pick: None,
            exists: ExistsCheck::default(),
        }
    }
}

/// "Does the output file exist?", asked off the UI thread (the output can be on a network
/// share that takes seconds to answer) and asked again when the path changes or every 2 s.
#[derive(Default)]
struct ExistsCheck {
    path: String,
    asked: Option<std::time::Instant>,
    answer: std::sync::Arc<std::sync::Mutex<Option<(String, bool)>>>,
}

impl ExistsCheck {
    fn get(&mut self, path: &str, ctx: &egui::Context) -> bool {
        let stale = self.asked.map(|t| t.elapsed() > std::time::Duration::from_secs(2)).unwrap_or(true);
        if path != self.path || stale {
            self.path = path.to_string();
            self.asked = Some(std::time::Instant::now());
            let (p, slot, ctx) = (path.to_string(), self.answer.clone(), ctx.clone());
            std::thread::spawn(move || {
                let e = !p.trim().is_empty() && Path::new(&p).exists();
                if let Ok(mut g) = slot.lock() {
                    *g = Some((p, e));
                }
                ctx.request_repaint();
            });
        }
        self.answer.lock().ok().and_then(|g| g.as_ref().filter(|(p, _)| p == path).map(|(_, e)| *e)).unwrap_or(false)
    }
}

/// Span of the selected clips on the timeline.
pub fn work_area(s: &Sequence, items: &[ItemId]) -> Option<TimeRange> {
    let mut r: Option<TimeRange> = None;
    for id in items {
        if let Some(it) = s.item(*id) {
            let (a, b) = (it.start, it.start + it.duration);
            r = Some(match r {
                Some(x) => TimeRange::new(x.start.min(a), x.end.max(b)),
                None => TimeRange::new(a, b),
            });
        }
    }
    r.filter(|r| !r.is_empty())
}

/// The time range an export covers. None when there's nothing to export.
pub fn export_range(s: &Sequence, mode: RangeMode, work: Option<TimeRange>) -> Option<TimeRange> {
    let end = s.duration();
    let r = match mode {
        RangeMode::Whole => TimeRange::new(Time::ZERO, end),
        RangeMode::InOut => TimeRange::new(s.mark_in.unwrap_or(Time::ZERO), s.mark_out.unwrap_or(end)),
        RangeMode::WorkArea => work?,
    };
    (!r.is_empty()).then_some(r)
}

/// Where exports go unless the user picks a folder: next to the saved project, else `videos`
/// (Razor's Exports folder on F:, or the user's Videos folder off Baron's PC) (`home/Videos` when the system doesn't name one). Always absolute.
pub fn default_folder(project: Option<&Path>, videos: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    let abs = |p: PathBuf| if p.is_absolute() { Some(p) } else { std::env::current_dir().ok().map(|c| c.join(p)) };
    project
        .and_then(|p| p.parent())
        .filter(|d| !d.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .and_then(abs)
        .or_else(|| videos.and_then(abs))
        .or_else(|| home.clone().map(|h| h.join("Videos")).and_then(abs))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR))
}

/// Output path: folder, the expanded name, the container's extension.
pub fn output_path(folder: &str, name: &str, p: &Preset, seq: &str, src: &SourceFormat, now: i64) -> PathBuf {
    let stem = custom::expand_name(name, &custom::tokens_for(p, seq, src, now));
    Path::new(folder).join(p.file_name(&stem))
}

fn now_local() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------- choices

const SIZES: [(&str, OutputSize); 11] = [
    ("1920 x 1080   HD", OutputSize::Exact { width: 1920, height: 1080 }),
    ("3840 x 2160   UHD 4K", OutputSize::Exact { width: 3840, height: 2160 }),
    ("2560 x 1440   QHD", OutputSize::Exact { width: 2560, height: 1440 }),
    ("1280 x 720   HD 720", OutputSize::Exact { width: 1280, height: 720 }),
    ("1080 x 1920   Vertical 9:16", OutputSize::Exact { width: 1080, height: 1920 }),
    ("1080 x 1350   Portrait 4:5", OutputSize::Exact { width: 1080, height: 1350 }),
    ("1080 x 1080   Square", OutputSize::Exact { width: 1080, height: 1080 }),
    ("Short side 2160, keep shape", OutputSize::ShortEdge { pixels: 2160 }),
    ("Short side 1080, keep shape", OutputSize::ShortEdge { pixels: 1080 }),
    ("Short side 720, keep shape", OutputSize::ShortEdge { pixels: 720 }),
    ("Long side 480, keep shape", OutputSize::LongEdge { pixels: 480 }),
];

const RATES: [(&str, Rate); 11] = [
    ("23.976", Rate::FPS_23_976),
    ("24", Rate::FPS_24),
    ("25", Rate::FPS_25),
    ("29.97", Rate::FPS_29_97),
    ("30", Rate::FPS_30),
    ("50", Rate::FPS_50),
    ("59.94", Rate::FPS_59_94),
    ("60", Rate::FPS_60),
    ("15", Rate::new(15, 1)),
    ("12", Rate::new(12, 1)),
    ("10", Rate::new(10, 1)),
];

fn fps_text(r: Rate) -> String {
    let f = r.fps();
    if (f - f.round()).abs() < 0.001 { format!("{}", f.round() as i64) } else { format!("{f:.3}") }
}

fn size_text(s: OutputSize) -> String {
    match s {
        OutputSize::Sequence => "Match sequence".into(),
        OutputSize::Exact { width, height } => format!("{width} x {height}"),
        OutputSize::ShortEdge { pixels } => format!("Short side {pixels}"),
        OutputSize::LongEdge { pixels } => format!("Long side {pixels}"),
    }
}

fn matrix_label(m: Matrix) -> &'static str {
    match m {
        Matrix::Bt709 => "Rec.709",
        Matrix::Bt601 => "Rec.601",
        Matrix::Bt2020 => "Rec.2020",
    }
}

#[derive(Copy, Clone, PartialEq)]
enum QMode {
    Crf,
    Bitrate,
    TwoPass,
    Default,
}

fn qmode(r: &RateControl) -> QMode {
    match r {
        RateControl::Crf { .. } | RateControl::Quantizer { .. } => QMode::Crf,
        RateControl::Bitrate { .. } => QMode::Bitrate,
        RateControl::TwoPass { .. } => QMode::TwoPass,
        RateControl::Default => QMode::Default,
    }
}

// ---------------------------------------------------------------- small widgets

fn label(ui: &mut Ui, text: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(74.0, ROW_H), Sense::hover());
    if !text.is_empty() {
        ui.painter().text(pos2(r.right() - 2.0, r.center().y), egui::Align2::RIGHT_CENTER, text, style::small(), style::dim(ui));
    }
}

fn combo<T: PartialEq + Clone>(ui: &mut Ui, id: &str, width: f32, value: &mut T, items: &[(T, String)]) -> bool {
    let cur = items.iter().find(|i| i.0 == *value).map(|i| i.1.clone()).unwrap_or_default();
    let mut changed = false;
    egui::ComboBox::from_id_salt(id).width(width).height(320.0).truncate().selected_text(RichText::new(cur).font(style::small())).show_ui(ui, |ui| {
        for (v, text) in items {
            if ui.selectable_label(*value == *v, RichText::new(text).font(style::small())).clicked() && *value != *v {
                *value = v.clone();
                changed = true;
            }
        }
    });
    changed
}

fn seg<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, items: &[(T, &str, &str)]) -> bool {
    let mut changed = false;
    ui.spacing_mut().item_spacing.x = 0.0;
    for (v, text, tip) in items {
        let on = *value == *v;
        let b = egui::Button::new(RichText::new(*text).font(style::small()).color(if on { crate::theme::TEXT_ON_ACCENT } else { style::text(ui) }))
            .fill(if on { style::ACCENT } else { ui.visuals().widgets.inactive.weak_bg_fill })
            .corner_radius(0)
            .min_size(vec2(0.0, ROW_H - 2.0));
        let mut r = ui.add(b);
        if !tip.is_empty() {
            r = r.on_hover_text(*tip);
        }
        if r.clicked() && !on {
            *value = *v;
            changed = true;
        }
    }
    ui.spacing_mut().item_spacing.x = 6.0;
    changed
}

fn check(ui: &mut Ui, on: &mut bool, text: &str) -> bool {
    ui.checkbox(on, RichText::new(text).font(style::small())).changed()
}

fn section_title(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
    ui.painter().text(pos2(r.left(), r.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(10.0), style::dim(ui));
    let x = r.left() + ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(10.0), Color32::WHITE).size().x + 8.0;
    ui.painter().hline(x..=r.right(), r.center().y, egui::Stroke::new(1.0, style::line(ui)));
}

/// A 4-column grid: label, control, label, control.
fn grid(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    egui::Grid::new(id).num_columns(4).spacing(vec2(6.0, 3.0)).min_row_height(ROW_H).show(ui, add);
}

impl Panel for Export {
    fn title(&self) -> &str {
        "Export"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        if let Some(res) = self.save.as_ref().and_then(|d| d.poll()) {
            self.save = None;
            if let Some(p) = res {
                if let Some(d) = p.parent() {
                    self.folder = d.to_string_lossy().into_owned();
                    self.folder_auto = false;
                }
                if let Some(n) = p.file_stem() {
                    self.name = n.to_string_lossy().into_owned();
                }
            }
        }
        if let Some(res) = self.folder_pick.as_ref().and_then(|d| d.poll()) {
            self.folder_pick = None;
            if let Some(p) = res {
                self.folder = p.to_string_lossy().into_owned();
                self.folder_auto = false;
            }
        }
        if self.folder.trim().is_empty() {
            self.folder_auto = true;
        }
        if self.folder_auto {
            let d = default_folder(cx.project_path.as_deref(), crate::shell::paths::exports_dir().or_else(|| directories::UserDirs::new().and_then(|u| u.video_dir().map(Path::to_path_buf))), directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()));
            self.folder = d.to_string_lossy().into_owned();
        }
        let Some(q) = cx.panels.hooks.export.as_ref() else {
            style::empty_note(ui, "Export not connected", "The render queue isn't hooked up in this build, so there's nothing to export with yet.");
            return;
        };
        let presets: Vec<ExportPreset> = q.presets().to_vec();
        let jobs: Vec<ExportJob> = q.jobs().to_vec();
        if self.preset.as_ref().map(|id| !presets.iter().any(|p| &p.id == id)).unwrap_or(true) || self.work.is_none() {
            let keep = self.preset.as_ref().and_then(|id| presets.iter().find(|p| &p.id == id)).or_else(|| presets.iter().find(|p| p.id == "youtube_1080p")).or(presets.first());
            self.preset = keep.map(|p| p.id.clone());
            if self.work.is_none() || keep.is_none() {
                self.work = keep.map(|p| p.preset.clone());
            }
        }
        if !self.shot_done {
            self.shot_done = true;
            // Screenshots: start from a preset id, or from custom settings in a JSON file.
            if let Ok(v) = std::env::var("RAZOR_SHOT_EXPORT_PRESET") {
                if let Some(p) = presets.iter().find(|p| p.id == v) {
                    self.preset = Some(p.id.clone());
                    self.work = Some(p.preset.clone());
                } else if let Some(p) = std::fs::read_to_string(&v).ok().and_then(|t| serde_json::from_str::<Preset>(&t).ok()) {
                    self.work = Some(p);
                }
            }
            if std::env::var_os("RAZOR_SHOT_EXPORT_SAVE").is_some() {
                self.naming = Some(Naming::SaveAs("HEVC 720p small".into()));
            }
        }
        let s = cx.project.sequence(cx.seq).expect("active sequence").clone();
        let src = SourceFormat::from(&s.settings);
        let base = presets.iter().find(|p| Some(&p.id) == self.preset.as_ref()).cloned();

        let mut add: Option<ExportRequest> = None;
        let mut cancel: Option<u64> = None;
        let mut clear = false;
        let mut action: Option<Naming> = None;
        let mut delete: Option<String> = None;
        let mut rename_from_list: Option<Naming> = None;

        let full = ui.available_rect_before_wrap();
        let queue_h = (full.height() * 0.2).clamp(80.0, 220.0);
        let top_h = full.height() - queue_h - 6.0;
        let list_w = (full.width() * 0.27).clamp(150.0, 220.0);
        let left = Rect::from_min_size(full.min, vec2(list_w, top_h));
        let right = Rect::from_min_max(pos2(full.left() + list_w + 9.0, full.top()), pos2(full.right(), full.top() + top_h));
        ui.painter().vline(full.left() + list_w + 4.0, left.y_range(), egui::Stroke::new(1.0, style::line(ui)));

        // ---- presets
        let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("presets"));
        egui::ScrollArea::vertical().id_salt("preset_scroll").auto_shrink([false, false]).show(&mut lui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut group = "";
            if !presets.iter().any(|p| p.user) {
                ui.add_space(2.0);
                ui.label(RichText::new(custom::MY_GROUP.to_uppercase()).font(egui::FontId::proportional(9.5)).color(style::dim(ui)));
                ui.label(RichText::new("  Change a setting, then Save Preset").font(egui::FontId::proportional(10.0)).color(style::dim(ui).gamma_multiply(0.8)));
            }
            for p in &presets {
                if p.group != group {
                    group = &p.group;
                    ui.add_space(5.0);
                    ui.label(RichText::new(group.to_uppercase()).font(egui::FontId::proportional(9.5)).color(style::dim(ui)));
                    ui.add_space(1.0);
                }
                let on = self.preset.as_ref() == Some(&p.id);
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                if on {
                    ui.painter().rect_filled(r, 2.0, style::selected_fill(ui).gamma_multiply(0.6));
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 2.0, style::hover_fill(ui));
                }
                let name = ui.painter().layout(p.name.clone(), style::small(), style::text(ui), r.width() - 44.0);
                ui.painter().galley(pos2(r.left() + 6.0, r.center().y - name.size().y / 2.0), name, style::text(ui));
                ui.painter().text(pos2(r.right() - 4.0, r.center().y), egui::Align2::RIGHT_CENTER, p.container.to_uppercase(), egui::FontId::proportional(9.0), style::dim(ui).gamma_multiply(0.8));
                if resp.clicked() && !on {
                    self.preset = Some(p.id.clone());
                    self.work = Some(p.preset.clone());
                    self.custom_size = false;
                    self.naming = None;
                    self.note = None;
                }
                if p.user {
                    resp.context_menu(|ui| {
                        if ui.button(RichText::new("Rename...").font(style::small())).clicked() {
                            rename_from_list = Some(Naming::Rename(p.id.clone(), p.name.clone()));
                            ui.close();
                        }
                        if ui.button(RichText::new("Delete").font(style::small())).clicked() {
                            delete = Some(p.id.clone());
                            ui.close();
                        }
                    });
                }
            }
        });

        if let Some(n) = rename_from_list.take() {
            self.naming = Some(n);
            self.focus_name = true;
        }

        // ---- settings
        let mut rui = ui.new_child(egui::UiBuilder::new().max_rect(right).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("export_settings"));
        rui.style_mut().override_font_id = Some(style::small());
        rui.spacing_mut().item_spacing = vec2(6.0, 3.0);
        rui.spacing_mut().interact_size.y = ROW_H - 2.0;
        rui.spacing_mut().combo_height = 320.0;
        let Some(mut work) = self.work.take() else {
            style::empty_note(&mut rui, "No presets", "The preset list is empty.");
            return;
        };
        let modified = base.as_ref().map(|b| b.preset != work).unwrap_or(true);

        // Header: preset name, modified mark, preset actions.
        rui.horizontal(|ui| {
            ui.set_min_height(ROW_H + 4.0);
            match self.naming.clone() {
                Some(n) => {
                    let (saving, mut text) = match &n {
                        Naming::SaveAs(t) => (true, t.clone()),
                        Naming::Rename(_, t) => (false, t.clone()),
                    };
                    ui.label(RichText::new(if saving { "Save preset as" } else { "Rename to" }).color(style::dim(ui)));
                    let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(190.0).hint_text("Preset name"));
                    if self.focus_name {
                        r.request_focus();
                        self.focus_name = false;
                    }
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    self.naming = Some(match n {
                        Naming::SaveAs(_) => Naming::SaveAs(text),
                        Naming::Rename(id, _) => Naming::Rename(id, text),
                    });
                    if ui.add(egui::Button::new(RichText::new("Save").color(crate::theme::TEXT_ON_ACCENT)).fill(style::ACCENT)).clicked() || enter {
                        action = self.naming.clone();
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.naming = None;
                    }
                }
                None => {
                    let title = base.as_ref().map(|b| b.name.clone()).unwrap_or_else(|| "Custom".into());
                    ui.label(RichText::new(title).font(egui::FontId::proportional(13.0)).strong());
                    if modified {
                        ui.label(RichText::new("CUSTOM").font(egui::FontId::proportional(9.0)).color(style::ACCENT)).on_hover_text("Changed from the preset. Save Preset keeps these settings under My Presets.");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(b) = base.as_ref().filter(|b| b.user) {
                            if style::icon_button(ui, Icon::Trash, false, "Delete this preset").clicked() {
                                delete = Some(b.id.clone());
                            }
                            if ui.small_button("Rename").clicked() {
                                self.naming = Some(Naming::Rename(b.id.clone(), b.name.clone()));
                                self.focus_name = true;
                            }
                        }
                        if modified && base.is_some() && ui.small_button("Revert").on_hover_text("Back to the preset's settings").clicked() {
                            if let Some(b) = &base {
                                work = b.preset.clone();
                                self.custom_size = false;
                            }
                        }
                        if ui.small_button("Save Preset...").on_hover_text("Keep these settings as a preset under My Presets").clicked() {
                            let name = if base.as_ref().map(|b| b.user).unwrap_or(false) { work.name.clone() } else { format!("{} custom", work.name) };
                            self.naming = Some(Naming::SaveAs(name));
                            self.focus_name = true;
                        }
                    });
                }
            }
        });
        // A success note ("Saved ... under My Presets") clears after a few seconds or once the
        // settings change again; it used to stay up next to the CUSTOM badge it contradicted.
        // Errors stay until they're dealt with.
        let now = std::time::Instant::now();
        if note_expired(&self.note, &mut self.note_since, modified, now) {
            self.note = None;
        }
        if let Some((msg, ok)) = &self.note {
            rui.label(RichText::new(msg).color(if *ok { style::GOOD } else { style::BAD }));
            if *ok {
                rui.ctx().request_repaint_after(NOTE_HOLD);
            }
        }

        // Footer (estimate, problems, button) is laid out from the bottom up first, so the
        // scrolling settings get what's left.
        let footer_h = 58.0;
        let body = Rect::from_min_max(pos2(right.left(), rui.cursor().top() + 2.0), pos2(right.right(), right.bottom() - footer_h));
        let foot = Rect::from_min_max(pos2(right.left(), right.bottom() - footer_h + 4.0), right.max);
        // A hairline between the scrolling settings and the footer, so a row cut by the
        // scroll edge reads as scrolled rather than broken.
        rui.painter().hline(right.x_range(), body.bottom() + 1.5, egui::Stroke::new(1.0, style::line(&rui)));
        let mut bui = rui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("export_body"));
        let work_r = work_area(&s, &cx.selection.items);
        let range = export_range(&s, self.range, work_r);
        let has_caps = s.captions.iter().any(|c| c.enabled && !c.cues.is_empty());
        let mut scroll = egui::ScrollArea::vertical().id_salt("export_settings_scroll").auto_shrink([false, false]);
        if let Some(y) = shot_scroll() {
            scroll = scroll.vertical_scroll_offset(y);
        }
        scroll.show(&mut bui, |ui| {
            ui.set_width(ui.available_width() - 10.0);
            self.format_section(ui, &mut work, &src);
            if work.video.is_some() {
                self.video_section(ui, &mut work, &src);
            }
            if work.audio.is_some() {
                self.audio_section(ui, &mut work, &src);
            }
            self.output_section(ui, &mut work, &s, &src, range, work_r);
            ui.add_space(6.0);
        });

        // Footer.
        let issues = custom::issues(&work, &src);
        let out = output_path(&self.folder, &self.name, &work, &s.name, &src, now_local());
        let out_exists = self.exists.get(&out.to_string_lossy(), ui.ctx());
        let mut problems: Vec<(Severity, String)> = issues.iter().map(|i| (i.severity.clone(), i.text.clone())).collect();
        if range.is_none() {
            let why = match self.range {
                RangeMode::Whole => "The timeline is empty",
                RangeMode::InOut => "The in and out points leave nothing to export",
                RangeMode::WorkArea => "Select clips on the timeline to export the work area",
            };
            problems.insert(0, (Severity::Error, why.into()));
        }
        if self.folder.trim().is_empty() {
            problems.insert(0, (Severity::Error, "Choose a folder to export to".into()));
        }
        // Say so before queueing when the helper is down (the job would only fail later). The
        // choice stays the user's: exports belong on the helper unless they pick This PC.
        let (host, helper) = crate::creative::helper::status();
        if let Some(note) = helper_note(self.location, &helper, &host) {
            problems.push((Severity::Warning, note));
        }
        let blocked = problems.iter().any(|p| p.0 == Severity::Error);
        let mut fui = rui.new_child(egui::UiBuilder::new().max_rect(foot).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("export_footer"));
        fui.painter().hline(foot.x_range(), foot.top() - 2.0, egui::Stroke::new(1.0, style::line(&fui)));
        fui.horizontal(|ui| {
            ui.set_min_height(ROW_H);
            let dur = range.map(|r| r.duration()).unwrap_or(Time::ZERO);
            let e = custom::estimate(&work, &src, dur.secs());
            let mut parts = vec![format!("Duration {}", dur.timecode(s.settings.rate))];
            if e.width > 0 {
                parts.push(format!("{} x {}  {} fps", e.width, e.height, fps_text(e.rate)));
            }
            let size = format!("{}{}", if e.rough { "about " } else { "" }, custom::format_bytes(e.bytes));
            let rate = e.video_kbps + e.audio_kbps;
            let mut est = format!("Estimated size {size}");
            if rate > 0.0 {
                est.push_str(&format!("  ({:.1} Mbps)", rate / 1000.0));
            }
            ui.label(RichText::new(parts.join("     ")).color(style::dim(ui)));
            ui.label(RichText::new(est).color(style::text(ui)))
                .on_hover_text(if e.rough { "Constant quality: the real size depends on the picture. This is typical for camera footage." } else { "Bitrate x duration" });
        });
        fui.horizontal(|ui| {
            ui.set_min_height(ROW_H + 6.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if self.location == ExportWhere::Helper { "Queue on Helper" } else { "Queue Here" };
                let b = egui::Button::new(RichText::new(label).font(crate::theme::semibold(12.0)).color(crate::theme::TEXT_ON_ACCENT)).fill(style::ACCENT).min_size(vec2(124.0, 24.0)).corner_radius(4);
                let r = ui.add_enabled(!blocked, b);
                if r.clicked() {
                    let range = range.unwrap_or_default();
                    add = Some(ExportRequest {
                        summary: custom::summary(&work, &src),
                        preset: work.clone(),
                        sequence: cx.seq,
                        range,
                        output: out.clone(),
                        location: self.location,
                        verify: self.verify,
                        captions: CaptionChoice { sidecar: self.captions.sidecar && has_caps, ..self.captions },
                    });
                }
                ui.add_space(8.0);
                // Where it renders, right by the button that queues it (right to left here, so
                // the choices are listed last first).
                seg(
                    ui,
                    &mut self.location,
                    &[
                        (ExportWhere::Local, "This PC (full power)", "Renders here. Uses this PC's CPU and GPU"),
                        (ExportWhere::Helper, "Render helper", "The OptiPlex in the laundry room renders it; this PC stays free"),
                    ],
                );
                ui.add_space(6.0);
                ui.label(RichText::new("Render on").color(style::dim(ui)));
                ui.add_space(12.0);
                // Problems, worst first; the rest on hover.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if let Some((sev, text)) = problems.first() {
                        let (icon, col) = if *sev == Severity::Error { ("Can't export: ", style::BAD) } else { ("", style::WARN) };
                        let more = problems.len().saturating_sub(1);
                        let mut t = format!("{icon}{text}");
                        if more > 0 {
                            t.push_str(&format!("  (+{more} more)"));
                        }
                        let all = problems.iter().map(|p| format!("{} {}", if p.0 == Severity::Error { "Error:" } else { "Note:" }, p.1)).collect::<Vec<_>>().join("\n");
                        ui.add(egui::Label::new(RichText::new(t).color(col)).truncate()).on_hover_text(all);
                    } else if out_exists {
                        ui.label(RichText::new("A file with that name exists: it will be replaced").color(style::WARN));
                    } else {
                        ui.label(RichText::new("Ready").color(style::GOOD));
                    }
                });
            });
        });
        self.work = Some(work);

        // ---- queue
        let qr = Rect::from_min_max(pos2(full.left(), full.top() + top_h + 6.0), full.max);
        ui.painter().hline(full.x_range(), qr.top() - 3.0, egui::Stroke::new(1.0, style::line(ui)));
        let mut qui = ui.new_child(egui::UiBuilder::new().max_rect(qr).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("export_queue"));
        qui.horizontal(|ui| {
            ui.label(RichText::new(format!("QUEUE  ({})", jobs.len())).font(egui::FontId::proportional(9.5)).color(style::dim(ui)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if jobs.iter().any(|j| matches!(j.state, JobState::Done | JobState::Failed(_) | JobState::Cancelled)) && ui.small_button(RichText::new("Clear finished").font(style::small())).clicked() {
                    clear = true;
                }
            });
        });
        if jobs.is_empty() {
            qui.label(RichText::new("Nothing queued.").font(style::small()).color(style::dim(&qui)));
        }
        egui::ScrollArea::vertical().id_salt("queue_scroll").auto_shrink([false, false]).show(&mut qui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for j in jobs.iter().rev() {
                job_row(ui, j, &mut cancel);
            }
        });
        ui.allocate_rect(full, Sense::hover());

        // ---- apply
        let hook = cx.panels.hooks.export.as_mut().unwrap();
        if let Some(n) = action {
            self.note = Some(match &n {
                Naming::SaveAs(name) => match hook.save_preset(self.work.as_ref().unwrap(), name) {
                    Ok(id) => {
                        self.preset = Some(id);
                        if let Some(w) = self.work.as_mut() {
                            w.name = name.trim().to_string();
                            w.group = custom::MY_GROUP.into();
                            w.id = self.preset.clone().unwrap_or_default();
                        }
                        self.naming = None;
                        (format!("Saved \"{}\" under My Presets", name.trim()), true)
                    }
                    Err(e) => (e, false),
                },
                Naming::Rename(id, name) => match hook.rename_preset(id, name) {
                    Ok(()) => {
                        if let Some(w) = self.work.as_mut().filter(|w| &w.id == id) {
                            w.name = name.trim().to_string();
                        }
                        self.naming = None;
                        (format!("Renamed to \"{}\"", name.trim()), true)
                    }
                    Err(e) => {
                        self.naming = Some(n.clone());
                        (e, false)
                    }
                },
            });
            if self.note.as_ref().map(|n| !n.1).unwrap_or(false) && self.naming.is_none() {
                self.naming = Some(n);
            }
        }
        if let Some(id) = delete {
            match hook.delete_preset(&id) {
                Ok(()) => {
                    self.note = Some(("Preset deleted".into(), true));
                    if self.preset.as_deref() == Some(&id) {
                        // Keep the settings on screen; they're just not a saved preset now.
                        self.preset = None;
                    }
                }
                Err(e) => self.note = Some((e, false)),
            }
        }
        if let Some(req) = add {
            let name = req.output.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match hook.add(&cx.project, req) {
                Ok(_) => cx.commands.push(Command::Status(format!("Queued {name}"))),
                Err(e) => cx.commands.push(Command::Status(format!("Export failed to queue: {e}"))),
            }
        }
        if let Some(id) = cancel {
            hook.cancel(id);
        }
        if clear {
            hook.clear_finished();
        }
        if hook.jobs().iter().any(|j| matches!(j.state, JobState::Running { .. } | JobState::Queued)) {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

impl Export {
    fn format_section(&mut self, ui: &mut Ui, w: &mut Preset, _src: &SourceFormat) {
        section_title(ui, "FORMAT");
        grid(ui, "fmt_grid", |ui| {
            label(ui, "Format");
            let mut c = w.container;
            let items: Vec<(Container, String)> = Container::ALL.iter().map(|c| (*c, c.label().to_string())).collect();
            if combo(ui, "container", 164.0, &mut c, &items) {
                custom::set_container(w, c);
                self.custom_size = false;
            }
            let has_both = w.container.has_video() && w.container.has_audio();
            if has_both {
                label(ui, "Audio");
                let mut on = w.audio.is_some();
                ui.horizontal(|ui| {
                    if check(ui, &mut on, "Include") {
                        w.audio = if on { custom::audio_codecs(w.container).first().map(|c| custom::default_audio(*c)) } else { None };
                    }
                    if matches!(w.container, Container::Mp4 | Container::Mov) {
                        check(ui, &mut w.faststart, "Fast start");
                    }
                });
            } else {
                ui.label("");
                ui.label("");
            }
            ui.end_row();
        });
    }

    fn video_section(&mut self, ui: &mut Ui, w: &mut Preset, src: &SourceFormat) {
        section_title(ui, "VIDEO");
        let container = w.container;
        let Some(v) = w.video.as_mut() else { return };
        grid(ui, "video_grid", |ui| {
            // Codec, bit depth.
            label(ui, "Codec");
            let mut codecs: Vec<(VideoCodec, String)> = custom::video_codecs(container)
                .into_iter()
                .filter(|c| *c == v.codec || custom::video_available(*c))
                .map(|c| (c, c.label().to_string()))
                .collect();
            if !codecs.iter().any(|c| c.0 == v.codec) {
                codecs.push((v.codec, format!("{} (not in {})", v.codec.label(), container.extension().to_uppercase())));
            }
            let mut c = v.codec;
            if combo(ui, "vcodec", 164.0, &mut c, &codecs) {
                custom::set_video_codec(v, c);
            }
            label(ui, "Picture");
            let fmts: Vec<(PixFmt, String)> = custom::pix_fmts(v.codec).into_iter().map(|f| (f, f.label().to_string())).collect();
            let mut f = v.pix_fmt;
            ui.add_enabled_ui(fmts.len() > 1, |ui| {
                if combo(ui, "pixfmt", 164.0, &mut f, &fmts) {
                    custom::set_pix_fmt(v, f);
                }
            });
            ui.end_row();

            // Size and fit.
            label(ui, "Size");
            let seq_text = format!("Sequence ({} x {})", src.width, src.height);
            let cur = if self.custom_size { "Custom size".to_string() } else if v.size == OutputSize::Sequence { seq_text.clone() } else { size_text(v.size) };
            egui::ComboBox::from_id_salt("vsize").width(164.0).truncate().selected_text(cur).show_ui(ui, |ui| {
                if ui.selectable_label(v.size == OutputSize::Sequence && !self.custom_size, seq_text.as_str()).clicked() {
                    v.size = OutputSize::Sequence;
                    self.custom_size = false;
                }
                ui.separator();
                for (text, size) in SIZES {
                    if ui.selectable_label(v.size == size && !self.custom_size, text).clicked() {
                        v.size = size;
                        self.custom_size = false;
                    }
                }
                ui.separator();
                if ui.selectable_label(self.custom_size, "Custom size").clicked() {
                    self.custom_size = true;
                    if !matches!(v.size, OutputSize::Exact { .. }) {
                        let (lw, lh) = razor_export::timing::output_layout(&Preset { video: Some(v.clone()), ..dummy() }, src).map(|(l, _)| (l.out_w, l.out_h)).unwrap_or((src.width, src.height));
                        v.size = OutputSize::Exact { width: lw.max(16), height: lh.max(16) };
                    }
                }
            });
            label(ui, "Fit");
            let exact = matches!(v.size, OutputSize::Exact { .. });
            ui.add_enabled_ui(exact, |ui| {
                ui.horizontal(|ui| {
                    seg(
                        ui,
                        &mut v.fit,
                        &[
                            (Fit::Letterbox, "Letterbox", "Whole picture, black bars where the shape differs"),
                            (Fit::Fill, "Fill", "Fill the frame, crop what spills over"),
                            (Fit::Stretch, "Stretch", "Squash the picture to the frame"),
                        ],
                    );
                })
                .response
                .on_disabled_hover_text("Only an exact size can have a different shape from the sequence");
            });
            ui.end_row();
            if self.custom_size || (exact && !SIZES.iter().any(|s| s.1 == v.size)) {
                label(ui, "");
                if let OutputSize::Exact { width, height } = &mut v.size {
                    ui.horizontal(|ui| {
                        let (ow, oh) = (*width, *height);
                        let rw = ui.add(egui::DragValue::new(width).range(16..=8192).speed(2.0).suffix(" w"));
                        ui.label("x");
                        let rh = ui.add(egui::DragValue::new(height).range(16..=8192).speed(2.0).suffix(" h"));
                        let lock = ui.selectable_label(self.lock_aspect, "Keep shape").on_hover_text("Changing one side changes the other");
                        if lock.clicked() {
                            self.lock_aspect = !self.lock_aspect;
                        }
                        if self.lock_aspect && oh > 0 && ow > 0 {
                            let ratio = ow as f64 / oh as f64;
                            if rw.changed() {
                                *height = (((*width as f64 / ratio) / 2.0).round() as u32 * 2).clamp(16, 8192);
                            } else if rh.changed() {
                                *width = (((*height as f64 * ratio) / 2.0).round() as u32 * 2).clamp(16, 8192);
                            }
                        }
                    });
                } else {
                    ui.label("");
                }
                ui.label("");
                ui.label("");
                ui.end_row();
            }

            // Frame rate, keyframes.
            label(ui, "Frame rate");
            let mut items: Vec<(Option<Rate>, String)> = vec![(None, format!("Match sequence ({} fps)", fps_text(src.rate)))];
            items.extend(RATES.iter().map(|(t, r)| (Some(*r), format!("{t} fps"))));
            if let Some(r) = v.rate.filter(|r| !RATES.iter().any(|x| x.1 == *r)) {
                items.push((Some(r), format!("{} fps", fps_text(r))));
            }
            combo(ui, "vrate", 164.0, &mut v.rate, &items);
            label(ui, "Keyframes");
            ui.add_enabled_ui(v.codec.has_rate_control(), |ui| {
                ui.horizontal(|ui| {
                    let mut auto = v.keyframe_secs.is_none() && v.keyframe_frames.is_none();
                    if check(ui, &mut auto, "Auto") {
                        v.keyframe_secs = if auto { None } else { Some(2.0) };
                        v.keyframe_frames = None;
                    }
                    if !auto {
                        let mut secs = v.keyframe_secs.unwrap_or_else(|| v.keyframe_frames.map(|f| f as f64 / src.rate.fps()).unwrap_or(2.0));
                        if ui.add(egui::DragValue::new(&mut secs).range(0.1..=60.0).speed(0.05).max_decimals(2).suffix(" s")).changed() {
                            v.keyframe_secs = Some(secs);
                            v.keyframe_frames = None;
                        }
                    }
                })
                .response
                .on_hover_text("Seconds between keyframes. 2 s is what streaming sites ask for; shorter seeks faster, longer is smaller.");
            });
            ui.end_row();

            // Quality.
            label(ui, "Quality");
            if v.codec.has_rate_control() {
                let mut m = qmode(&v.rate_control);
                let mut modes = vec![(QMode::Crf, "Constant quality".to_string()), (QMode::Bitrate, "Target bitrate".to_string())];
                if v.codec.has_two_pass() {
                    modes.push((QMode::TwoPass, "Two-pass bitrate".to_string()));
                }
                if combo(ui, "qmode", 164.0, &mut m, &modes) {
                    let (lw, lh, fps) = razor_export::timing::output_layout(&Preset { video: Some(v.clone()), ..dummy() }, src).map(|(l, r)| (l.out_w, l.out_h, r.fps())).unwrap_or((src.width, src.height, src.rate.fps()));
                    let kbps = match v.rate_control {
                        RateControl::Bitrate { kbps, .. } | RateControl::TwoPass { kbps, .. } => kbps,
                        _ => custom::suggested_kbps(v.codec, lw, lh, fps),
                    };
                    v.rate_control = match m {
                        QMode::Crf => RateControl::Crf { crf: custom::crf_range(v.codec).map(|c| c.2).unwrap_or(20.0), max_kbps: None, buffer_kbps: None },
                        QMode::Bitrate => RateControl::Bitrate { kbps, max_kbps: None, buffer_kbps: None },
                        QMode::TwoPass => RateControl::TwoPass { kbps, max_kbps: None },
                        QMode::Default => RateControl::Default,
                    };
                }
                match &mut v.rate_control {
                    RateControl::Crf { crf, max_kbps, .. } => {
                        let (lo, hi, _) = custom::crf_range(v.codec).unwrap_or((0.0, 51.0, 20.0));
                        let crf_now = *crf;
                        label(ui, "CRF");
                        ui.horizontal(|ui| {
                            ui.spacing_mut().slider_width = 92.0;
                            ui.add(egui::Slider::new(crf, lo..=hi).step_by(1.0).show_value(true))
                                .on_hover_text("Lower is better quality and a bigger file. Each step of about 6 doubles or halves the size.");
                            let _ = max_kbps;
                        });
                        ui.end_row();
                        label(ui, "");
                        ui.label(RichText::new(custom::quality_label(v.codec, crf_now)).color(style::KEY));
                        label(ui, "Max rate");
                        if let RateControl::Crf { max_kbps, buffer_kbps, .. } = &mut v.rate_control {
                            ui.horizontal(|ui| {
                                let mut capped = max_kbps.is_some();
                                if check(ui, &mut capped, "Cap") {
                                    *max_kbps = capped.then_some(20_000);
                                    *buffer_kbps = max_kbps.map(|k| k * 2);
                                }
                                if let Some(k) = max_kbps {
                                    if ui.add(egui::DragValue::new(k).range(100..=400_000).speed(50.0).suffix(" kbps")).changed() {
                                        *buffer_kbps = Some(*k * 2);
                                    }
                                }
                            })
                            .response
                            .on_hover_text("Limit the peaks (Instagram and TikTok re-encode anything over about 20 Mbps)");
                        }
                    }
                    RateControl::Quantizer { q } => {
                        label(ui, "Quantizer");
                        ui.add(egui::DragValue::new(q).range(0..=63));
                    }
                    RateControl::Bitrate { kbps, max_kbps, .. } | RateControl::TwoPass { kbps, max_kbps } => {
                        label(ui, "Target");
                        ui.add(egui::DragValue::new(kbps).range(100..=400_000).speed(50.0).suffix(" kbps"));
                        ui.end_row();
                        label(ui, "");
                        ui.label(RichText::new(format!("{:.1} Mbps average", *kbps as f64 / 1000.0)).color(style::KEY));
                        label(ui, "Max rate");
                        ui.horizontal(|ui| {
                            let mut capped = max_kbps.is_some();
                            if check(ui, &mut capped, "Cap") {
                                *max_kbps = capped.then_some(*kbps * 3 / 2);
                            }
                            if let Some(k) = max_kbps {
                                ui.add(egui::DragValue::new(k).range(100..=400_000).speed(50.0).suffix(" kbps"));
                            }
                        });
                    }
                    RateControl::Default => {
                        ui.label("");
                        ui.label("");
                    }
                }
            } else {
                let text = match v.codec {
                    VideoCodec::ProRes | VideoCodec::Dnxhr => "Set by the profile",
                    VideoCodec::Png => "Lossless",
                    VideoCodec::Gif => "256 colors per frame",
                    _ => "Encoder default",
                };
                ui.label(RichText::new(text).color(style::dim(ui)));
                ui.label("");
                ui.label("");
            }
            ui.end_row();

            // Speed, profile, level.
            let speeds = custom::speeds(v.codec);
            let mut profiles: Vec<&str> = Vec::new();
            for f in custom::pix_fmts(v.codec) {
                for p in custom::profiles(v.codec, f) {
                    if matches!(v.codec, VideoCodec::ProRes | VideoCodec::Dnxhr) || f == v.pix_fmt {
                        if !profiles.contains(&p) {
                            profiles.push(p);
                        }
                    }
                }
            }
            let levels = custom::levels(v.codec);
            if !speeds.is_empty() || !profiles.is_empty() {
                label(ui, "Speed");
                if speeds.is_empty() {
                    ui.label(RichText::new("Fixed").color(style::dim(ui)));
                } else {
                    let mut items: Vec<(Option<String>, String)> = vec![(None, "Encoder default".into())];
                    items.extend(speeds.iter().map(|s| (Some(s.to_string()), custom::speed_label(v.codec, s))));
                    combo(ui, "vspeed", 164.0, &mut v.speed, &items);
                }
                label(ui, "Profile");
                if profiles.is_empty() {
                    ui.label(RichText::new("Auto").color(style::dim(ui)));
                } else {
                    let mut items: Vec<(Option<String>, String)> = Vec::new();
                    if !matches!(v.codec, VideoCodec::ProRes | VideoCodec::Dnxhr) {
                        items.push((None, "Auto".into()));
                    }
                    items.extend(profiles.iter().map(|p| (Some(p.to_string()), custom::profile_label(p).to_string())));
                    let mut pr = v.profile.clone();
                    if combo(ui, "vprofile", 164.0, &mut pr, &items) {
                        custom::set_profile(v, pr);
                    }
                }
                ui.end_row();
            }
            if !levels.is_empty() {
                label(ui, "Level");
                let mut items: Vec<(Option<String>, String)> = vec![(None, "Auto".into())];
                items.extend(levels.iter().map(|l| (Some(l.to_string()), l.to_string())));
                combo(ui, "vlevel", 164.0, &mut v.level, &items);
                label(ui, "B-frames");
                ui.horizontal(|ui| {
                    let mut auto = v.max_b_frames.is_none();
                    if check(ui, &mut auto, "Auto") {
                        v.max_b_frames = if auto { None } else { Some(2) };
                    }
                    if let Some(b) = v.max_b_frames.as_mut() {
                        ui.add(egui::DragValue::new(b).range(0..=8));
                    }
                });
                ui.end_row();
            }

            // Color.
            if v.pix_fmt.is_yuv() {
                label(ui, "Color");
                let items: Vec<(Matrix, String)> = [Matrix::Bt709, Matrix::Bt2020, Matrix::Bt601].iter().map(|m| (*m, matrix_label(*m).to_string())).collect();
                combo(ui, "vmatrix", 164.0, &mut v.color.matrix, &items);
                label(ui, "Data levels");
                ui.horizontal(|ui| {
                    seg(ui, &mut v.color.range, &[(ColorRange::Limited, "Limited (TV)", "16-235: what players and platforms expect"), (ColorRange::Full, "Full (PC)", "0-255")]);
                });
                ui.end_row();
            }
        });
        if razor_export::smart::applies(w) {
            ui.horizontal(|ui| {
                ui.add_space(80.0);
                ui.checkbox(&mut w.smart_render, "Smart render: copy unchanged stretches instead of re-encoding").on_hover_text("Only when the sources already match these settings; otherwise it encodes everything");
            });
        }
    }

    fn audio_section(&mut self, ui: &mut Ui, w: &mut Preset, src: &SourceFormat) {
        section_title(ui, "AUDIO");
        let container = w.container;
        let Some(a) = w.audio.as_mut() else { return };
        grid(ui, "audio_grid", |ui| {
            label(ui, "Codec");
            let mut codecs: Vec<(AudioCodec, String)> = custom::audio_codecs(container)
                .into_iter()
                .filter(|c| *c == a.codec || custom::audio_available(*c))
                .map(|c| (c, c.label().to_string()))
                .collect();
            if !codecs.iter().any(|c| c.0 == a.codec) {
                codecs.push((a.codec, format!("{} (not in {})", a.codec.label(), container.extension().to_uppercase())));
            }
            let mut c = a.codec;
            ui.add_enabled_ui(codecs.len() > 1 || !custom::audio_codecs(container).contains(&a.codec), |ui| {
                if combo(ui, "acodec", 164.0, &mut c, &codecs) {
                    custom::set_audio_codec(a, c);
                }
            });
            label(ui, "Bitrate");
            if a.codec.has_bitrate() {
                let list: &[u32] = if a.codec == AudioCodec::Opus { &[64, 96, 128, 160, 192, 256] } else { &[96, 128, 160, 192, 256, 320] };
                let mut items: Vec<(Option<u32>, String)> = list.iter().map(|k| (Some(*k), format!("{k} kbps"))).collect();
                if let Some(k) = a.bitrate_kbps.filter(|k| !list.contains(k)) {
                    items.push((Some(k), format!("{k} kbps")));
                }
                items.insert(0, (None, "Encoder default".into()));
                combo(ui, "abitrate", 164.0, &mut a.bitrate_kbps, &items);
            } else {
                ui.label(RichText::new(if a.codec == AudioCodec::Flac { "Lossless" } else { "Uncompressed" }).color(style::dim(ui)));
            }
            ui.end_row();

            label(ui, "Sample rate");
            let mut items: Vec<(Option<u32>, String)> = vec![(None, format!("Match sequence ({} kHz)", src.sample_rate as f64 / 1000.0))];
            items.extend([44100u32, 48000, 96000].iter().filter(|r| !(a.codec == AudioCodec::Mp3 && **r > 48000)).map(|r| (Some(*r), format!("{} kHz", *r as f64 / 1000.0))));
            combo(ui, "arate", 164.0, &mut a.sample_rate, &items);
            label(ui, "Channels");
            let items: Vec<(Option<u16>, String)> = vec![(None, format!("Match sequence ({})", if src.channels == 1 { "mono" } else { "stereo" })), (Some(2), "Stereo".into()), (Some(1), "Mono".into())];
            combo(ui, "achannels", 164.0, &mut a.channels, &items);
            ui.end_row();

            label(ui, "Loudness");
            let mut on = a.normalize.is_some();
            ui.horizontal(|ui| {
                if check(ui, &mut on, "Normalize to") {
                    a.normalize = on.then(custom::default_normalize);
                }
                if let Some(n) = a.normalize.as_mut() {
                    ui.add(egui::DragValue::new(&mut n.lufs).range(-40.0..=-5.0).speed(0.1).max_decimals(1).suffix(" LUFS"));
                }
            })
            .response
            .on_hover_text("Measures the whole mix first (EBU R128), then turns it up or down so it lands on the target");
            label(ui, "Target");
            if let Some(n) = a.normalize.as_mut() {
                let mut items: Vec<(f64, String)> = custom::LOUDNESS_TARGETS.iter().map(|(l, t)| (*l, format!("{l} LUFS  {t}"))).collect();
                if !items.iter().any(|i| i.0 == n.lufs) {
                    items.push((n.lufs, format!("{} LUFS  custom", n.lufs)));
                }
                let mut l = n.lufs;
                if combo(ui, "atarget", 164.0, &mut l, &items) {
                    *n = LoudnessTarget { lufs: l, peak_db: n.peak_db };
                }
            } else {
                ui.label(RichText::new("Off: the mix as it plays").color(style::dim(ui)));
            }
            ui.end_row();
            if let Some(n) = a.normalize.as_mut() {
                label(ui, "Peak limit");
                ui.add(egui::DragValue::new(&mut n.peak_db).range(-12.0..=0.0).speed(0.1).max_decimals(1).suffix(" dBFS")).on_hover_text("The gain never pushes the loudest sample above this");
                ui.label("");
                ui.label("");
                ui.end_row();
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn output_section(&mut self, ui: &mut Ui, w: &mut Preset, s: &Sequence, src: &SourceFormat, range: Option<TimeRange>, work_r: Option<TimeRange>) {
        section_title(ui, "CAPTIONS");
        let has_caps = s.captions.iter().any(|c| c.enabled && !c.cues.is_empty());
        line(ui, "Captions", |ui| {
            const NONE: &str = "This sequence has no captions. Add some on the Captions panel first.";
            if has_caps {
                check(ui, &mut self.captions.sidecar, "SRT file alongside");
                let mut burn = self.captions.burn_in.unwrap_or_else(|| s.captions.iter().any(|c| c.enabled && c.burn_in));
                if ui.add_enabled(w.video.is_some(), egui::Checkbox::new(&mut burn, "Burn into picture")).changed() {
                    self.captions.burn_in = Some(burn);
                }
            } else {
                // Shown unticked and disabled: there's nothing to write, whatever the setting.
                ui.add_enabled_ui(false, |ui| {
                    check(ui, &mut false, "SRT file alongside");
                    ui.checkbox(&mut false, RichText::new("Burn into picture").font(style::small()));
                })
                .response
                .on_disabled_hover_text(NONE);
                ui.label(RichText::new("No captions in this sequence").font(style::small()).color(style::dim(ui)));
            }
        });

        section_title(ui, "OUTPUT");
        let rate = s.settings.rate;
        line(ui, "Range", |ui| {
            let has_marks = s.mark_in.is_some() || s.mark_out.is_some();
            let mut m = self.range;
            seg(
                ui,
                &mut m,
                &[
                    (RangeMode::Whole, "Whole sequence", ""),
                    (RangeMode::InOut, "In to Out", if has_marks { "" } else { "Set an in or out point on the timeline first" }),
                    (RangeMode::WorkArea, "Work area", "From the first selected clip to the end of the last one"),
                ],
            );
            if m != RangeMode::InOut || has_marks {
                self.range = m;
            }
            let txt = match range {
                Some(r) => format!("{} - {}", r.start.timecode(rate), r.end.timecode(rate)),
                None if self.range == RangeMode::WorkArea && work_r.is_none() => "Select clips first".into(),
                None => "Nothing to export".into(),
            };
            ui.add_space(6.0);
            ui.label(RichText::new(txt).font(style::mono()).color(style::dim(ui)));
        });
        line(ui, "Folder", |ui| {
            if ui.add(egui::TextEdit::singleline(&mut self.folder).desired_width((ui.available_width() - 30.0).min(460.0))).changed() {
                self.folder_auto = false;
            }
            if style::icon_button(ui, Icon::Folder, false, "Choose a folder").clicked() && self.folder_pick.is_none() {
                self.folder_pick = Some(dialogs::pick_folder(ui.ctx(), "Export to"));
            }
        });
        line(ui, "File name", |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.name).desired_width((ui.available_width() - 92.0).min(432.0)).hint_text("{sequence}"));
            let tokens = style::icon_button(ui, Icon::Plus, false, "Insert a token: {sequence} {preset} {date} {time} {width} {height} {fps} {codec}");
            egui::Popup::menu(&tokens).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                ui.label(RichText::new("Insert a token").color(style::dim(ui)));
                for t in custom::TOKENS {
                    if ui.button(t).clicked() {
                        if !self.name.is_empty() && !self.name.ends_with(' ') {
                            self.name.push(' ');
                        }
                        self.name.push_str(t);
                        ui.close();
                    }
                }
            });
            if ui.small_button(RichText::new("Browse").font(style::small())).on_hover_text("Choose the folder and file name").clicked() && self.save.is_none() {
                let p = output_path(&self.folder, &self.name, w, &s.name, src, now_local());
                self.save = Some(dialogs::save_file(ui.ctx(), "Export to", p, w.container.extension().to_string()));
            }
        });
        let out = output_path(&self.folder, &self.name, w, &s.name, src, now_local());
        line(ui, "", |ui| {
            let fname = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            ui.add(egui::Label::new(RichText::new(format!("Saves as  {fname}")).color(style::dim(ui))).truncate()).on_hover_text(out.to_string_lossy());
        });
        // Render on (helper or this PC) sits in the footer next to the Queue button.
        line(ui, "", |ui| {
            check(ui, &mut self.verify, "Verify after export");
        });
    }
}

/// A footer warning when the export is set to render on a helper that isn't answering.
fn helper_note(location: ExportWhere, helper: &crate::creative::helper::HelperState, host: &str) -> Option<String> {
    (location == ExportWhere::Helper && *helper == crate::creative::helper::HelperState::Down).then(|| format!("Helper {host} isn't answering: start it or pick This PC"))
}

const NOTE_HOLD: std::time::Duration = std::time::Duration::from_secs(6);

/// True when a success note should go: shown for `NOTE_HOLD`, or the settings were changed
/// after it. `since` remembers which note is showing and from when.
fn note_expired(note: &Option<(String, bool)>, since: &mut Option<(String, std::time::Instant)>, modified: bool, now: std::time::Instant) -> bool {
    let Some((msg, ok)) = note else {
        *since = None;
        return false;
    };
    if since.as_ref().map(|s| &s.0 != msg).unwrap_or(true) {
        *since = Some((msg.clone(), now));
    }
    *ok && (modified || since.as_ref().map(|s| now.duration_since(s.1) >= NOTE_HOLD).unwrap_or(false))
}

/// One full-width settings row: the label column, then the controls.
fn line(ui: &mut Ui, text: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(ROW_H);
        label(ui, text);
        ui.add_space(6.0 - ui.spacing().item_spacing.x);
        add(ui);
    });
}

/// Screenshot switches: `RAZOR_SHOT_EXPORT_SCROLL=<px>` scrolls the settings down this far (the
/// lower sections don't fit at 1080p), `RAZOR_SHOT_EXPORT_PRESET=<id or preset .json>` starts
/// from that preset or those custom settings, `RAZOR_SHOT_EXPORT_SAVE=1` opens Save Preset.
fn shot_scroll() -> Option<f32> {
    static V: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("RAZOR_SHOT_EXPORT_SCROLL").ok().and_then(|v| v.parse().ok()))
}

/// A preset shell for layout math on video settings alone.
fn dummy() -> Preset {
    Preset { id: String::new(), name: String::new(), group: String::new(), container: Container::Mp4, video: None, audio: None, faststart: false, smart_render: false }
}

fn job_row(ui: &mut Ui, j: &ExportJob, cancel: &mut Option<u64>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 2.0, ui.visuals().faint_bg_color);
    let where_ = match j.location {
        ExportWhere::Helper => "helper",
        ExportWhere::Local => "this PC",
    };
    let text_w = (r.width() - 250.0).max(80.0);
    let name = p.layout(j.name.clone(), style::small(), style::text(ui), text_w);
    p.galley(pos2(r.left() + 6.0, r.top() + 3.0), name, style::text(ui));
    let line2 = if j.summary.is_empty() { format!("{}  -  {where_}", j.output.display()) } else { format!("{}   on {where_}", j.summary) };
    let g = p.layout(line2, egui::FontId::proportional(9.5), style::dim(ui), text_w);
    p.galley(pos2(r.left() + 6.0, r.top() + 18.0), g, style::dim(ui));
    let bar = Rect::from_min_size(pos2(r.right() - 230.0, r.center().y - 4.0), vec2(150.0, 8.0));
    let (frac, label, col) = match &j.state {
        JobState::Queued => (0.0, "Queued".to_string(), style::dim(ui)),
        JobState::Running { progress, eta_secs } => (*progress, match eta_secs {
            Some(e) => format!("{:.0}%  {}:{:02} left", progress * 100.0, (*e as u32) / 60, (*e as u32) % 60),
            None => format!("{:.0}%", progress * 100.0),
        }, style::ACCENT),
        JobState::Done => (1.0, if j.verify { "Done, checked".to_string() } else { "Done".to_string() }, style::GOOD),
        JobState::Failed(e) => (1.0, format!("Failed: {e}"), style::BAD),
        JobState::Cancelled => (0.0, "Cancelled".to_string(), style::dim(ui)),
    };
    let resp = ui.interact(r, ui.scope_id().with(("job", j.id)), Sense::hover());
    if matches!(j.state, JobState::Running { .. } | JobState::Queued) {
        p.rect_filled(bar, 3.0, style::well(ui));
        p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * frac.clamp(0.0, 1.0), bar.height())), 3.0, col);
        p.text(pos2(bar.left(), bar.top() - 2.0), egui::Align2::LEFT_BOTTOM, label, egui::FontId::proportional(9.5), style::dim(ui));
        let cr = Rect::from_center_size(pos2(r.right() - 14.0, r.center().y), vec2(18.0, 18.0));
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(cr).id_salt(("cancel", j.id)));
        if style::icon_button(&mut c, Icon::Close, false, "Cancel").clicked() {
            *cancel = Some(j.id);
        }
    } else {
        let g = p.layout(label, style::small(), col, 220.0);
        p.galley(pos2(r.right() - 230.0, r.center().y - g.size().y / 2.0), g, col);
    }
    resp.on_hover_text(format!("{}\n{}", j.output.display(), j.summary));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_and_paths() {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!(export_range(s, RangeMode::Whole, None), None, "empty sequence");
        let v1 = s.video_tracks[0].id;
        let g = p.new_effect("razor.gen.solid").unwrap();
        let id = p.alloc();
        let it = Item {
            id,
            name: "x".into(),
            start: Time::from_secs(1.0),
            duration: Time::from_secs(9.0),
            kind: ItemKind::Generator(g),
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        };
        p.place_item(seq, v1, it, ops::PlaceMode::Overwrite).unwrap();
        p.sequence_mut(seq).unwrap().mark_in = Some(Time::from_secs(2.0));
        let s = p.sequence(seq).unwrap();
        assert_eq!(export_range(s, RangeMode::Whole, None), Some(TimeRange::new(Time::ZERO, Time::from_secs(10.0))));
        assert_eq!(export_range(s, RangeMode::InOut, None), Some(TimeRange::new(Time::from_secs(2.0), Time::from_secs(10.0))));
        // Work area: the selected clips' span, nothing without a selection.
        let w = work_area(s, &[id]);
        assert_eq!(w, Some(TimeRange::new(Time::from_secs(1.0), Time::from_secs(10.0))));
        assert_eq!(export_range(s, RangeMode::WorkArea, w), w);
        assert_eq!(export_range(s, RangeMode::WorkArea, work_area(s, &[])), None);
    }

    #[test]
    fn exports_default_next_to_the_project_or_in_videos_never_relative() {
        let root = std::env::temp_dir();
        let proj = root.join("Shoot").join("Edit.razorproj");
        assert_eq!(default_folder(Some(&proj), Some(root.join("Videos")), None), root.join("Shoot"));
        assert_eq!(default_folder(None, Some(root.join("Vids")), Some(root.join("home"))), root.join("Vids"));
        assert_eq!(default_folder(None, None, Some(root.join("home"))), root.join("home").join("Videos"));
        // A bare file name (no folder) or a relative one never leaves a relative path.
        assert!(default_folder(Some(Path::new("Edit.razorproj")), None, None).is_absolute());
        assert!(default_folder(Some(Path::new("rel/Edit.razorproj")), None, None).is_absolute());
    }

    #[test]
    fn warns_before_queueing_on_a_helper_that_is_down() {
        use crate::creative::helper::HelperState;
        assert!(helper_note(ExportWhere::Helper, &HelperState::Down, "10.0.0.9").unwrap().contains("10.0.0.9"));
        assert!(helper_note(ExportWhere::Helper, &HelperState::Up, "10.0.0.9").is_none());
        assert!(helper_note(ExportWhere::Helper, &HelperState::Checking, "10.0.0.9").is_none());
        assert!(helper_note(ExportWhere::Local, &HelperState::Down, "10.0.0.9").is_none());
    }

    #[test]
    fn success_notes_clear_errors_stay() {
        let t0 = std::time::Instant::now();
        let mut since = None;
        let saved = Some(("Saved \"Mustangs Reel\" under My Presets".to_string(), true));
        assert!(!note_expired(&saved, &mut since, false, t0));
        assert!(!note_expired(&saved, &mut since, false, t0 + std::time::Duration::from_secs(2)));
        assert!(note_expired(&saved, &mut since, false, t0 + NOTE_HOLD));
        // Changing a setting clears it at once.
        let mut since = None;
        assert!(note_expired(&saved, &mut since, true, t0));
        // An error stays.
        let mut since = None;
        let err = Some(("A preset with that name exists".to_string(), false));
        assert!(!note_expired(&err, &mut since, true, t0 + NOTE_HOLD * 10));
    }

    #[test]
    fn output_names_take_the_container_extension() {
        let list = razor_export::preset::builtin();
        let mut p = razor_export::preset::find(&list, "youtube_1080p").unwrap().clone();
        let src = SourceFormat { width: 1920, height: 1080, rate: Rate::FPS_30, sample_rate: 48000, channels: 2 };
        let out = output_path("out", "{sequence} {width}p", &p, "Reel", &src, 0);
        assert_eq!(out, Path::new("out").join("Reel 1920p.mp4"));
        custom::set_container(&mut p, Container::Mkv);
        assert_eq!(output_path("out", "{sequence}", &p, "A/B", &src, 0), Path::new("out").join("A B.mkv"));
    }
}
