//! The menu bar. Items show their current shortcut from the keymap; picking one returns a
//! command the shell runs after the frame.

use super::keymap::{Action, Keymap};
use super::pages::Page;
use crate::ctx::AppCtx;
use crate::icons;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Atom, Atoms, IdSalt, RichText, Stroke, WidgetAtomResponse};
use razor_core::TrackKind;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub enum MenuCmd {
    Act(Action),
    OpenRecent(PathBuf),
    ClearRecent,
    ShowPanel(String),
    ResetLayout,
    Canvas(u32, u32),
    AddTrack(TrackKind),
    About,
    Quit,
}

struct M<'a> {
    keymap: &'a Keymap,
    out: Vec<MenuCmd>,
}

impl M<'_> {
    fn item(&mut self, ui: &mut egui::Ui, a: Action, enabled: bool) {
        self.item_label(ui, a, a.label(), enabled);
    }
    fn item_label(&mut self, ui: &mut egui::Ui, a: Action, label: &str, enabled: bool) {
        let b = egui::Button::new(label).shortcut_text(RichText::new(self.keymap.text(a)).color(theme::TEXT_FAINT));
        if ui.add_enabled(enabled, b).clicked() {
            self.out.push(MenuCmd::Act(a));
            ui.close();
        }
    }
    fn check(&mut self, ui: &mut egui::Ui, a: Action, on: bool) {
        self.check_label(ui, a, a.label(), on);
    }
    fn check_label(&mut self, ui: &mut egui::Ui, a: Action, label: &str, on: bool) {
        let b = egui::Button::new(check_atoms(label, on)).shortcut_text(RichText::new(self.keymap.text(a)).color(theme::TEXT_FAINT));
        let r = b.atom_ui(ui);
        paint_check(ui, &r);
        if r.clicked() {
            self.out.push(MenuCmd::Act(a));
            ui.close();
        }
    }
    fn cmd(&mut self, ui: &mut egui::Ui, label: &str, c: MenuCmd) {
        if ui.button(label).clicked() {
            self.out.push(c);
            ui.close();
        }
    }
    fn cmd_check(&mut self, ui: &mut egui::Ui, label: &str, on: bool, c: MenuCmd) {
        let r = egui::Button::new(check_atoms(label, on)).atom_ui(ui);
        paint_check(ui, &r);
        if r.clicked() {
            self.out.push(c);
            ui.close();
        }
    }
}

fn check_slot() -> IdSalt {
    IdSalt::new("razor_menu_check")
}

/// A menu item's label, with a 16 point slot after it for the checkmark when it's on.
fn check_atoms(label: &str, on: bool) -> Atoms<'static> {
    let mut atoms = Atoms::new(label.to_string());
    if on {
        atoms.push_right(Atom::custom(check_slot(), vec2(16.0, 16.0)));
    }
    atoms
}

/// The checkmark comes from the icon atlas, in the accent like every toggle that's on.
fn paint_check(ui: &egui::Ui, r: &WidgetAtomResponse) {
    if let Some(slot) = r.rect(check_slot()) {
        icons::draw(ui.painter(), slot, "check", theme::ACCENT);
    }
}

pub struct MenuState<'a> {
    pub recent: &'a [PathBuf],
    pub panels: &'a [String],
    pub page: Page,
    pub snapping: bool,
    pub linked: bool,
    pub safe_margins: bool,
    pub loop_playback: bool,
}

pub fn menu_bar(ui: &mut egui::Ui, cx: &AppCtx, keymap: &Keymap, st: &MenuState) -> Vec<MenuCmd> {
    let mut m = M { keymap, out: Vec::new() };
    let has_sel = !cx.selection.items.is_empty();
    let busy = cx.history.in_transaction();
    // Brand mark: a china-marker slash.
    let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
    ui.painter().line_segment([pos2(r.left() + 5.0, r.bottom() - 4.0), pos2(r.right() - 5.0, r.top() + 4.0)], Stroke::new(3.0, theme::ACCENT));
    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button("File", |ui| {
            m.item(ui, Action::NewProject, true);
            m.item(ui, Action::OpenProject, true);
            ui.menu_button("Open Recent", |ui| {
                if st.recent.is_empty() {
                    ui.label(RichText::new("No recent projects").color(theme::TEXT_FAINT));
                }
                for p in st.recent {
                    let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    if ui.button(name).on_hover_text(p.to_string_lossy()).clicked() {
                        m.out.push(MenuCmd::OpenRecent(p.clone()));
                        ui.close();
                    }
                }
                if !st.recent.is_empty() {
                    ui.separator();
                    m.cmd(ui, "Clear Recent", MenuCmd::ClearRecent);
                }
            });
            ui.separator();
            m.item(ui, Action::Save, true);
            m.item(ui, Action::SaveAs, true);
            ui.separator();
            m.item(ui, Action::Import, true);
            m.item_label(ui, Action::PageExport, "Export...", true);
            ui.separator();
            m.cmd(ui, "Exit", MenuCmd::Quit);
        });
        ui.menu_button("Edit", |ui| {
            let undo = cx.history.undo_label().map(|l| format!("Undo {l}")).unwrap_or_else(|| "Undo".into());
            let redo = cx.history.redo_label().map(|l| format!("Redo {l}")).unwrap_or_else(|| "Redo".into());
            m.item_label(ui, Action::Undo, &undo, cx.history.can_undo() && !busy);
            m.item_label(ui, Action::Redo, &redo, cx.history.can_redo() && !busy);
            ui.separator();
            m.item(ui, Action::Cut, has_sel);
            m.item(ui, Action::Copy, has_sel);
            m.item(ui, Action::Paste, !cx.clipboard.items.is_empty());
            m.item(ui, Action::PasteInsert, !cx.clipboard.items.is_empty());
            m.item(ui, Action::PasteAttributes, has_sel && cx.attributes_from.is_some());
            ui.separator();
            m.item(ui, Action::Delete, has_sel || cx.selection.marker.is_some() || cx.selection.transition.is_some());
            m.item(ui, Action::RippleDelete, true);
            m.item(ui, Action::Duplicate, has_sel);
            ui.separator();
            m.item(ui, Action::SelectAll, true);
            m.item(ui, Action::DeselectAll, has_sel);
            ui.separator();
            m.item(ui, Action::ShortcutEditor, true);
        });
        ui.menu_button("Clip", |ui| {
            m.item(ui, Action::SpeedDuration, has_sel);
            m.item(ui, Action::ToggleEnable, has_sel);
            m.item(ui, Action::LinkUnlink, has_sel);
            ui.separator();
            m.item(ui, Action::SplitAtPlayhead, true);
            m.item(ui, Action::SplitAllTracks, true);
            m.item(ui, Action::Insert, cx.source.is_some());
            m.item(ui, Action::Overwrite, cx.source.is_some());
            ui.separator();
            m.item(ui, Action::NudgeLeft, has_sel);
            m.item(ui, Action::NudgeRight, has_sel);
            m.item(ui, Action::AddTitle, true);
        });
        ui.menu_button("Sequence", |ui| {
            ui.menu_button("Canvas", |ui| {
                for (label, w, h) in [("9:16 Vertical (1080 x 1920)", 1080, 1920), ("16:9 (1920 x 1080)", 1920, 1080), ("16:9 4K (3840 x 2160)", 3840, 2160), ("1:1 Square (1080 x 1080)", 1080, 1080), ("4:5 Portrait (1080 x 1350)", 1080, 1350)] {
                    let cur = cx.sequence().settings.width == w && cx.sequence().settings.height == h;
                    m.cmd_check(ui, label, cur, MenuCmd::Canvas(w, h));
                }
            });
            m.cmd(ui, "Add Video Track", MenuCmd::AddTrack(TrackKind::Video));
            m.cmd(ui, "Add Audio Track", MenuCmd::AddTrack(TrackKind::Audio));
            ui.separator();
            m.item(ui, Action::DefaultTransition, true);
            m.item(ui, Action::DefaultAudioTransition, true);
            m.item(ui, Action::Lift, true);
            m.item(ui, Action::Extract, true);
            m.item(ui, Action::CloseGaps, true);
            m.item(ui, Action::RippleTrimPrev, true);
            m.item(ui, Action::RippleTrimNext, true);
            ui.separator();
            m.item(ui, Action::ZoomIn, true);
            m.item(ui, Action::ZoomOut, true);
            m.item(ui, Action::ZoomFit, true);
            m.check(ui, Action::ToggleSnap, st.snapping);
            m.check(ui, Action::ToggleLinked, st.linked);
        });
        ui.menu_button("Marker", |ui| {
            m.item(ui, Action::MarkIn, true);
            m.item(ui, Action::MarkOut, true);
            m.item(ui, Action::MarkClip, true);
            m.item(ui, Action::GoToIn, true);
            m.item(ui, Action::GoToOut, true);
            m.item(ui, Action::ClearInOut, true);
            ui.separator();
            m.item(ui, Action::AddMarker, true);
            m.item(ui, Action::NextMarker, true);
            m.item(ui, Action::PrevMarker, true);
            m.item(ui, Action::ClearMarker, true);
        });
        ui.menu_button("Window", |ui| {
            for p in Page::ALL {
                m.check_label(ui, p.action(), &format!("{} Page", p.label()), p == st.page);
            }
            ui.separator();
            ui.label(RichText::new("Panels").color(theme::TEXT_FAINT).small());
            for name in st.panels {
                m.cmd(ui, name, MenuCmd::ShowPanel(name.clone()));
            }
            ui.separator();
            m.check(ui, Action::ToggleSafeMargins, st.safe_margins);
            m.check(ui, Action::ToggleLoop, st.loop_playback);
            m.item(ui, Action::ToggleFullscreen, true);
            m.cmd(ui, "Reset Page Layout", MenuCmd::ResetLayout);
        });
        ui.menu_button("Help", |ui| {
            m.item(ui, Action::ShortcutEditor, true);
            m.cmd(ui, "About Razor", MenuCmd::About);
        });
    });
    m.out
}

/// The project name in the middle of the menu bar, with an unsaved dot.
pub fn title(ui: &egui::Ui, rect: egui::Rect, cx: &AppCtx) {
    let p = ui.painter();
    let name = cx.project_path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| cx.project.name.clone());
    let g = p.layout_no_wrap(name, theme::medium(12.0), theme::TEXT_DIM);
    let pos = rect.center() - g.size() / 2.0;
    let w = g.size().x;
    p.galley(pos, g, theme::TEXT_DIM);
    if cx.dirty() {
        p.circle_filled(pos2(pos.x + w + 9.0, rect.center().y), 3.0, theme::ACCENT);
    }
}
