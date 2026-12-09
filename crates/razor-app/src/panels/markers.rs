//! Markers on the sequence: list with color, name, time, length, kind and note. Click the time
//! to jump, edit names and notes in place, change color and kind, delete, add at the playhead.

use super::edit::{self, Change};
use super::style::{self, Icon, ROW_H};
use super::widgets::timecode;
use crate::ctx::{AppCtx, Command};
use crate::panel::Panel;
use eframe::egui::{self, Id, Sense, Ui, pos2, vec2};
use razor_core::*;

#[derive(Default)]
pub struct Markers {
    filter: String,
    acts: Vec<Act>,
}

enum Act {
    Add,
    Name(MarkerId, Change<String>),
    Note(MarkerId, Change<String>),
    Color(MarkerId, Label),
    Kind(MarkerId, MarkerKind),
    Time(MarkerId, Change<Time>),
    Remove(MarkerId),
    Jump(MarkerId, Time),
}

fn kind_name(k: MarkerKind) -> &'static str {
    match k {
        MarkerKind::Standard => "Comment",
        MarkerKind::Chapter => "Chapter",
        MarkerKind::Todo => "To Do",
        MarkerKind::Beat => "Beat",
    }
}

/// Markers that match the filter (name, note or kind), by index.
pub fn filtered(ms: &[Marker], q: &str) -> Vec<usize> {
    let q = q.trim();
    ms.iter().enumerate().filter(|(_, m)| q.is_empty() || ops::contains_ignore_case(&m.name, q) || ops::contains_ignore_case(&m.note, q) || ops::contains_ignore_case(kind_name(m.kind), q)).map(|(i, _)| i).collect()
}

impl Panel for Markers {
    fn title(&self) -> &str {
        "Markers"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        self.draw(ui, cx);
        let seq = cx.seq;
        for a in std::mem::take(&mut self.acts) {
            match a {
                Act::Add => {
                    let at = cx.playhead;
                    let n = cx.sequence().markers.len() + 1;
                    if let Some(id) = cx.edit("Add marker", |p| p.add_marker(seq, at, &format!("Marker {n}"), MarkerKind::Standard, Label::Blue)) {
                        cx.selection.marker = Some(id);
                    }
                }
                Act::Name(id, ch) => edit::apply(cx, "Rename marker", ch, |p, n| p.update_marker(seq, id, |m| m.name = n)),
                Act::Note(id, ch) => edit::apply(cx, "Marker note", ch, |p, n| p.update_marker(seq, id, |m| m.note = n)),
                Act::Color(id, l) => {
                    cx.edit("Marker color", |p| p.update_marker(seq, id, |m| m.color = l));
                }
                Act::Kind(id, k) => {
                    cx.edit("Marker kind", |p| p.update_marker(seq, id, |m| m.kind = k));
                }
                Act::Time(id, ch) => edit::apply(cx, "Move marker", ch, |p, t| p.update_marker(seq, id, |m| m.time = t)),
                Act::Remove(id) => {
                    if cx.edit("Delete marker", |p| p.remove_marker(seq, id)).is_some() && cx.selection.marker == Some(id) {
                        cx.selection.marker = None;
                    }
                }
                Act::Jump(id, t) => {
                    cx.selection.marker = Some(id);
                    cx.commands.push(Command::Seek(t));
                }
            }
        }
    }
}

impl Markers {
    fn draw(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let s = cx.sequence();
        let rate = s.settings.rate;
        style::toolbar(ui, |ui| {
            if style::icon_button(ui, Icon::Plus, false, "Add marker at the playhead (M)").clicked() {
                self.acts.push(Act::Add);
            }
            let (r, _) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::hover());
            style::paint_icon(ui.painter(), r, Icon::Search, style::dim(ui));
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter").font(style::small()).desired_width(140.0));
            ui.label(egui::RichText::new(format!("{} markers", s.markers.len())).font(style::small()).color(style::dim(ui)));
        });
        let rows = filtered(&s.markers, &self.filter);
        if rows.is_empty() {
            style::empty_note(ui, if s.markers.is_empty() { "No markers" } else { "No match" }, if s.markers.is_empty() { "Press + or M to drop a marker at the playhead." } else { "No marker matches the filter." });
            return;
        }
        // Header.
        let cols = [("", 18.0), ("Name", 0.0), ("In", 92.0), ("Length", 70.0), ("Kind", 84.0), ("Note", 0.0), ("", 22.0)];
        let w = ui.available_width();
        let fixed: f32 = cols.iter().map(|c| c.1).sum();
        let flex = ((w - fixed - 20.0) / 2.0).max(80.0);
        let widths: Vec<f32> = cols.iter().map(|c| if c.1 == 0.0 { flex } else { c.1 }).collect();
        let (hr, _) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::hover());
        ui.painter().rect_filled(hr, 0.0, ui.visuals().widgets.inactive.bg_fill.gamma_multiply(0.6));
        let mut x = hr.left();
        for (i, (t, _)) in cols.iter().enumerate() {
            ui.painter().text(pos2(x + 4.0, hr.center().y), egui::Align2::LEFT_CENTER, *t, style::small(), style::dim(ui));
            x += widths[i] + 4.0;
        }
        let now = cx.playhead;
        egui::ScrollArea::vertical().id_salt("markers").auto_shrink([false, false]).show_rows(ui, ROW_H + 2.0, rows.len(), |ui, range| {
            for ri in range {
                let m = &s.markers[rows[ri]];
                let id = Id::unique(("marker", m.id));
                let selected = cx.selection.marker == Some(m.id);
                ui.horizontal(|ui| {
                    ui.set_height(ROW_H + 2.0);
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let full = egui::Rect::from_min_size(ui.max_rect().min, vec2(w, ROW_H + 2.0));
                    if selected {
                        ui.painter().rect_filled(full, 2.0, style::selected_fill(ui).gamma_multiply(0.45));
                    } else if (m.time - now).abs() < rate.frame_duration() {
                        ui.painter().rect_filled(full, 2.0, style::hover_fill(ui));
                    }
                    let dot = style::label_dot(ui, if m.color == Label::None { Label::Gray } else { m.color });
                    dot.context_menu(|ui| {
                        for l in style::LABELS.iter().skip(1) {
                            if ui.selectable_label(m.color == *l, egui::RichText::new(style::label_name(*l)).color(style::label_color(*l))).clicked() {
                                self.acts.push(Act::Color(m.id, *l));
                                ui.close();
                            }
                        }
                    });
                    if dot.clicked() {
                        // Click cycles through the colors; right-click picks one.
                        let i = style::LABELS.iter().position(|l| *l == m.color).unwrap_or(0);
                        let next = style::LABELS[1 + i % (style::LABELS.len() - 1)];
                        self.acts.push(Act::Color(m.id, next));
                    }
                    ui.add_space(widths[0] - 12.0);
                    let mut name = m.name.clone();
                    let r = ui.add(egui::TextEdit::singleline(&mut name).font(style::small()).desired_width(widths[1]).frame(egui::Frame::NONE));
                    let ch = edit::track_with(ui, r.id, &m.name, r.changed().then_some(name), r.has_focus());
                    if !ch.is_none() {
                        self.acts.push(Act::Name(m.id, ch));
                    }
                    let (tr, nt) = timecode::timecode_field(ui, id.with("t"), m.time, rate, widths[2]);
                    if tr.clicked() {
                        self.acts.push(Act::Jump(m.id, m.time));
                    }
                    let ch = edit::track(ui, id.with("time"), &m.time, nt);
                    if !ch.is_none() {
                        self.acts.push(Act::Time(m.id, ch));
                    }
                    let (lr, _) = ui.allocate_exact_size(vec2(widths[3], ROW_H), Sense::hover());
                    let len = if m.duration > Time::ZERO { m.duration.timecode(rate) } else { "-".into() };
                    ui.painter().text(pos2(lr.left() + 2.0, lr.center().y), egui::Align2::LEFT_CENTER, len, style::mono(), style::dim(ui));
                    egui::ComboBox::from_id_salt(id.with("kind")).width(widths[4] - 8.0).selected_text(egui::RichText::new(kind_name(m.kind)).font(style::small())).show_ui(ui, |ui| {
                        for k in [MarkerKind::Standard, MarkerKind::Chapter, MarkerKind::Todo, MarkerKind::Beat] {
                            if ui.selectable_label(m.kind == k, kind_name(k)).clicked() && m.kind != k {
                                self.acts.push(Act::Kind(m.id, k));
                            }
                        }
                    });
                    let mut note = m.note.clone();
                    let r = ui.add(egui::TextEdit::singleline(&mut note).hint_text("Note").font(style::small()).desired_width(widths[5]).frame(egui::Frame::NONE));
                    let ch = edit::track_with(ui, r.id, &m.note, r.changed().then_some(note), r.has_focus());
                    if !ch.is_none() {
                        self.acts.push(Act::Note(m.id, ch));
                    }
                    if style::icon_button(ui, Icon::Trash, false, "Delete marker").clicked() {
                        self.acts.push(Act::Remove(m.id));
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_by_text_and_kind() {
        let mk = |n: &str, note: &str, k: MarkerKind| Marker { id: MarkerId(1), time: Time::ZERO, duration: Time::ZERO, name: n.into(), note: note.into(), color: Label::Blue, kind: k };
        let ms = vec![mk("Goal", "", MarkerKind::Standard), mk("Intro", "music starts", MarkerKind::Chapter), mk("fix", "", MarkerKind::Todo)];
        assert_eq!(filtered(&ms, ""), vec![0, 1, 2]);
        assert_eq!(filtered(&ms, "MUSIC"), vec![1]);
        assert_eq!(filtered(&ms, "chapter"), vec![1]);
        assert_eq!(filtered(&ms, "to do"), vec![2]);
    }
}
