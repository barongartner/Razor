//! The sequence tabs over the timeline, like Premiere's: one tab per open sequence. Click a
//! tab to edit that sequence, double-click to rename it, the x (or a middle click) closes the
//! tab, + makes a new sequence. Right-click for Rename, Duplicate, Close, Close Others and
//! Delete. Each sequence remembers its playhead and zoom while it's in the background.

use crate::ctx::{AppCtx, Command};
use crate::shell::keymap::Action;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Align2, Rect, Sense, Stroke};
use razor_core::*;
use std::collections::HashMap;

/// Design.md: a tab strip is 28 px.
pub const TABS_H: f32 = 28.0;

/// Where a background sequence was left: playhead, pixels per second, scroll, vertical scroll.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SeqView {
    pub playhead: Time,
    pub pps: f64,
    pub scroll: f64,
    pub scroll_y: f32,
}

#[derive(Default)]
pub struct SeqTabs {
    /// Open sequences, in tab order.
    pub open: Vec<SequenceId>,
    /// Background sequences' playhead and zoom.
    pub views: HashMap<SequenceId, SeqView>,
    renaming: Option<(SequenceId, String)>,
}

impl SeqTabs {
    /// Add a tab for `seq` (after the current one) unless it has one.
    pub fn open(&mut self, seq: SequenceId, after: Option<SequenceId>) {
        if self.open.contains(&seq) {
            return;
        }
        let at = after.and_then(|a| self.open.iter().position(|s| *s == a)).map(|i| i + 1).unwrap_or(self.open.len());
        self.open.insert(at, seq);
    }

    /// Drop tabs of sequences that are gone, and make sure the current one has a tab.
    pub fn sync(&mut self, p: &Project, current: SequenceId) {
        self.open.retain(|s| p.sequence(*s).is_some());
        self.views.retain(|s, _| p.sequence(*s).is_some());
        if !self.open.contains(&current) {
            self.open.push(current);
        }
    }

    /// The tab to show when `seq`'s tab closes: the one to its right, else its left.
    pub fn neighbor(&self, seq: SequenceId) -> Option<SequenceId> {
        let i = self.open.iter().position(|s| *s == seq)?;
        self.open.get(i + 1).or_else(|| i.checked_sub(1).and_then(|j| self.open.get(j))).copied()
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, rect: Rect, actions: &mut Vec<Action>) {
        self.sync(&cx.project, cx.seq);
        let p = ui.painter().with_clip_rect(rect);
        // Design.md tab strip: bg.raised, a border.subtle hairline along the bottom except under
        // the active tab, tabs in body-size medium with 12 px padding, a 20 px close slot, 72 px
        // minimum, 4 px top corners, 1 px apart.
        p.rect_filled(rect, 0.0, theme::BG2);
        p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, theme::LINE_SOFT));
        let id = ui.scope_id().with("seq_tabs");
        let font = theme::medium(12.0);
        let mut x = rect.left();
        let n = self.open.len();
        for k in 0..n {
            let seq = self.open[k];
            let Some(s) = cx.project.sequence(seq) else { continue };
            let name = s.name.clone();
            let active = seq == cx.seq;
            let g = ui.painter().layout_no_wrap(name.clone(), font.clone(), theme::TEXT);
            let w = (g.size().x + 12.0 + 20.0 + 4.0).clamp(72.0, 240.0);
            let r = Rect::from_min_size(pos2(x, rect.top() + 3.0), vec2(w, rect.height() - 3.0));
            x += w + 1.0;
            let resp = ui.interact(r, id.with(("tab", seq.0)), Sense::click());
            let close_r = Rect::from_center_size(pos2(r.right() - 12.0, r.center().y), vec2(16.0, 16.0));
            let close = ui.interact(close_r, id.with(("close", seq.0)), Sense::click()).on_hover_text("Close (the sequence stays in the bin)");
            let hovered = resp.hovered() || close.hovered();
            let fill = if active {
                theme::BG1
            } else if hovered {
                theme::BG3
            } else {
                theme::BG2
            };
            p.rect_filled(r, egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, fill);
            if active {
                // The active tab runs into the timeline: no hairline under it, an accent cap on top.
                p.hline(r.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, theme::BG1));
                p.hline(r.x_range(), r.top() + 1.0, Stroke::new(2.0, theme::ACCENT));
            }
            let renaming = self.renaming.as_ref().map(|(s, _)| *s == seq).unwrap_or(false);
            if renaming {
                let tr = Rect::from_min_max(pos2(r.left() + 6.0, r.top() + 2.0), pos2(r.right() - 22.0, r.bottom() - 2.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(tr).id_salt(("seq_rename", seq.0)));
                let buf = &mut self.renaming.as_mut().unwrap().1;
                let te = child.add(egui::TextEdit::singleline(buf).font(font.clone()).desired_width(tr.width()));
                if !te.has_focus() && !te.lost_focus() {
                    te.request_focus();
                }
                if te.lost_focus() {
                    let (s, new) = self.renaming.take().unwrap();
                    if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && new.trim() != name {
                        cx.edit("Rename Sequence", |p| p.rename_sequence(s, new.trim()));
                    }
                }
            } else {
                let col = if active || hovered { theme::TEXT } else { theme::TEXT_DIM };
                p.with_clip_rect(Rect::from_min_max(r.min, pos2(r.right() - 20.0, r.bottom()))).text(pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER, &name, font.clone(), col);
            }
            // The X shows on the active or hovered tab (its slot is always kept).
            if active || hovered {
                if close.hovered() {
                    p.rect_filled(close_r, 3.0, theme::BG4);
                }
                let xc = if close.hovered() { theme::TEXT } else { theme::TEXT_FAINT };
                let c = close_r.center();
                for (a, b) in [(vec2(-3.5, -3.5), vec2(3.5, 3.5)), (vec2(-3.5, 3.5), vec2(3.5, -3.5))] {
                    p.line_segment([c + a, c + b], Stroke::new(1.2, xc));
                }
            }
            if close.clicked() || resp.middle_clicked() {
                cx.commands.push(Command::CloseSequence(seq));
            } else if resp.double_clicked() {
                self.renaming = Some((seq, name.clone()));
            } else if resp.clicked() && !active {
                cx.commands.push(Command::ShowSequence { seq, at: None });
            }
            resp.context_menu(|ui| {
                if ui.button("Rename").clicked() {
                    self.renaming = Some((seq, name.clone()));
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    if let Some(d) = cx.edit("Duplicate Sequence", |p| p.duplicate_sequence(seq, None)) {
                        cx.commands.push(Command::ShowSequence { seq: d, at: None });
                    }
                    ui.close();
                }
                ui.separator();
                if ui.add_enabled(n > 1, egui::Button::new("Close")).clicked() {
                    cx.commands.push(Command::CloseSequence(seq));
                    ui.close();
                }
                if ui.add_enabled(n > 1, egui::Button::new("Close Others")).clicked() {
                    cx.commands.push(Command::ShowSequence { seq, at: None });
                    for o in self.open.iter().filter(|o| **o != seq) {
                        cx.commands.push(Command::CloseSequence(*o));
                    }
                    ui.close();
                }
                ui.separator();
                let can_delete = cx.project.sequences.len() > 1 && cx.project.sequence_usage(seq).is_empty();
                if ui.add_enabled(can_delete, egui::Button::new("Delete Sequence")).on_disabled_hover_text("The last sequence, or one used as a nested clip, can't be deleted").clicked() {
                    cx.commands.push(Command::DeleteSequence(seq));
                    ui.close();
                }
            });
        }
        // + New Sequence.
        let pr = Rect::from_center_size(pos2(x + 14.0, rect.center().y + 1.0), vec2(20.0, 20.0));
        if pr.right() < rect.right() {
            let plus = ui.interact(pr, id.with("new"), Sense::click()).on_hover_text("New Sequence (Ctrl+N)");
            if plus.hovered() {
                p.rect_filled(pr, 3.0, theme::BG4);
            }
            let c = pr.center();
            let col = if plus.hovered() { theme::TEXT } else { theme::TEXT_FAINT };
            p.line_segment([c - vec2(4.5, 0.0), c + vec2(4.5, 0.0)], Stroke::new(1.3, col));
            p.line_segment([c - vec2(0.0, 4.5), c + vec2(0.0, 4.5)], Stroke::new(1.3, col));
            if plus.clicked() {
                actions.push(Action::NewSequence);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_open_after_the_current_and_close_to_a_neighbor() {
        let mut t = SeqTabs::default();
        let (a, b, c) = (SequenceId(1), SequenceId(2), SequenceId(3));
        t.open(a, None);
        t.open(b, Some(a));
        t.open(c, Some(a));
        assert_eq!(t.open, vec![a, c, b]);
        assert_eq!(t.neighbor(c), Some(b));
        assert_eq!(t.neighbor(b), Some(c));
        t.open.retain(|s| *s != c);
        t.open.retain(|s| *s != b);
        assert_eq!(t.neighbor(a), None);
    }
}
