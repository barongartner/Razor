//! History: every undo step, oldest first. Click a step to go back (or forward) to just after
//! it; "Project opened" undoes everything. Steps past the current point are dimmed (redo).

use super::style::{self, ROW_H};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use crate::panel::Panel;
use eframe::egui::{self, Color32, Sense, Ui, pos2, vec2};

#[derive(Default)]
pub struct HistoryPanel {}

/// How many undos (negative) or redos (positive) reach row `target`, where row 0 is the
/// opened project, rows 1..=undo are done steps and the rest are redo steps.
pub fn steps_to(undo_len: usize, target: usize) -> i64 {
    target as i64 - undo_len as i64
}

impl Panel for HistoryPanel {
    fn title(&self) -> &str {
        "History"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        let busy = cx.history.in_transaction();
        let undo_n = cx.history.undo_labels().len();
        let redo_n = cx.history.redo_labels().len();
        let mut go: Option<usize> = None;
        super::style::toolbar(ui, |ui| {
            ui.add_enabled_ui(cx.history.can_undo() && !busy, |ui| {
                if style::button(ui, "Undo").clicked() {
                    go = Some(undo_n - 1);
                }
            });
            ui.add_enabled_ui(cx.history.can_redo() && !busy, |ui| {
                if style::button(ui, "Redo").clicked() {
                    go = Some(undo_n + 1);
                }
            });
            ui.label(egui::RichText::new(format!("{undo_n} steps{}", if redo_n > 0 { format!(", {redo_n} to redo") } else { String::new() })).font(style::small()).color(style::dim(ui)));
            if busy {
                ui.label(egui::RichText::new("Claude is editing").font(style::small()).color(style::WARN));
            }
        });
        let total = 1 + undo_n + redo_n;
        let w = ui.available_width();
        egui::ScrollArea::vertical().id_salt("history").auto_shrink([false, false]).stick_to_bottom(true).show_rows(ui, ROW_H, total, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row in range {
                let label: &str = if row == 0 {
                    "Project opened"
                } else if row <= undo_n {
                    cx.history.undo_labels().nth(row - 1).unwrap_or("")
                } else {
                    cx.history.redo_labels().nth(row - 1 - undo_n).unwrap_or("")
                };
                let current = row == undo_n;
                let future = row > undo_n;
                let (r, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click());
                let p = ui.painter();
                if current {
                    p.rect_filled(r, 2.0, style::selected_fill(ui).gamma_multiply(0.6));
                } else if resp.hovered() && !busy {
                    p.rect_filled(r, 2.0, style::hover_fill(ui));
                }
                let ai = label.starts_with(super::hooks::AI_UNDO_PREFIX);
                if ai {
                    p.text(pos2(r.left() + 6.0, r.center().y), egui::Align2::LEFT_CENTER, "AI", egui::FontId::proportional(9.0), style::ACCENT);
                }
                let col = if future { style::dim(ui).gamma_multiply(0.7) } else if current { Color32::WHITE } else { style::text(ui) };
                p.text(pos2(r.left() + 24.0, r.center().y), egui::Align2::LEFT_CENTER, label, style::small(), col);
                if resp.clicked() && !busy && !current {
                    go = Some(row);
                }
            }
        });
        if let Some(target) = go {
            let n = steps_to(undo_n, target);
            for _ in 0..n.unsigned_abs() {
                let ok = if n < 0 { cx.history.undo(&mut cx.project) } else { cx.history.redo(&mut cx.project) };
                if !ok {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::Project;

    #[test]
    fn jump_back_and_forward() {
        let mut cx = AppCtx::new(Project::new("t"));
        let seq = cx.seq;
        for (i, db) in [-1.0f32, -2.0, -3.0].iter().enumerate() {
            cx.edit(&format!("step {}", i + 1), |p| p.set_master_volume(seq, *db));
        }
        assert_eq!(steps_to(3, 1), -2);
        // Go to just after step 1.
        for _ in 0..2 {
            cx.history.undo(&mut cx.project);
        }
        assert_eq!(cx.sequence().master_volume_db, -1.0);
        let labels: Vec<&str> = cx.history.redo_labels().collect();
        assert_eq!(labels, vec!["step 2", "step 3"], "next redo first");
        assert_eq!(steps_to(1, 3), 2);
        assert_eq!(HistoryPanel::default().title(), "History");
    }
}
