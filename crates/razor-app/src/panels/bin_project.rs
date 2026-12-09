//! The media bin's project items: sequences and adjustment layers, listed above the media in
//! the All view. Double-click a sequence to edit it in a timeline tab; drag one onto the
//! timeline to cut it in as a nested clip. Adjustment layers (File > New > Adjustment Layer)
//! drag onto a track above the clips they should change. Right-click to rename, duplicate or
//! delete.

use super::style;
use super::BinThingDrag;
use crate::ctx::{AppCtx, Command};
use eframe::egui::{self, pos2, vec2, Color32, Id, Rect, Sense, Stroke, Ui};
use razor_core::*;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Thing {
    Sequence(SequenceId),
    Adjustment(BinItemId),
}

enum Act {
    Rename(Thing, String),
    Duplicate(SequenceId),
    Delete(Thing),
}

#[derive(Default)]
pub struct ProjectItems {
    pub selected: Option<Thing>,
    renaming: Option<(Thing, String)>,
    acts: Vec<Act>,
}

/// (thing, name, length, kind text) for every row matching `search`.
fn rows(p: &Project, search: &str) -> Vec<(Thing, String, Time, &'static str)> {
    let q = search.trim().to_lowercase();
    let hit = |n: &str| q.is_empty() || n.to_lowercase().contains(&q);
    let mut v: Vec<_> = p.sequences.iter().filter(|s| hit(&s.name)).map(|s| (Thing::Sequence(s.id), s.name.clone(), s.duration(), "Sequence")).collect();
    v.extend(p.adjustment_layers.iter().filter(|a| hit(&a.name)).map(|a| (Thing::Adjustment(a.id), a.name.clone(), a.duration, "Adjustment layer")));
    v
}

fn glyph(p: &egui::Painter, r: Rect, t: Thing, col: Color32) {
    match t {
        Thing::Sequence(_) => {
            // Three clip bars, like a little timeline.
            for (i, (x0, x1)) in [(0.0, 0.55), (0.3, 1.0), (0.1, 0.7)].into_iter().enumerate() {
                let y = r.top() + 2.0 + i as f32 * 3.6;
                p.rect_filled(Rect::from_min_max(pos2(r.left() + r.width() * x0, y), pos2(r.left() + r.width() * x1, y + 2.4)), 0.5, col);
            }
        }
        Thing::Adjustment(_) => {
            p.rect_stroke(r.shrink(1.0), 1.5, Stroke::new(1.2, col), egui::StrokeKind::Inside);
            p.line_segment([pos2(r.left() + 3.0, r.bottom() - 3.0), pos2(r.right() - 3.0, r.top() + 3.0)], Stroke::new(1.2, col));
        }
    }
}

impl ProjectItems {
    /// Draw the rows. Returns true when anything was drawn.
    pub fn ui(&mut self, ui: &mut Ui, cx: &AppCtx, search: &str) -> bool {
        let list = rows(&cx.project, search);
        if list.is_empty() {
            return false;
        }
        let rate = cx.sequence().settings.rate;
        let w = ui.available_width();
        let row_h = style::ROW_H;
        let max_h = (ui.available_height() * 0.35).max(row_h * 2.0);
        egui::ScrollArea::vertical().id_salt("bin_project_items").max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (thing, name, len, kind) in list {
                let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click_and_drag());
                let p = ui.painter().clone();
                let editing = matches!(thing, Thing::Sequence(s) if s == cx.seq);
                if self.selected == Some(thing) {
                    p.rect_filled(rect, 0.0, style::selected_fill(ui).gamma_multiply(0.6));
                } else if resp.hovered() {
                    p.rect_filled(rect, 0.0, style::hover_fill(ui));
                }
                let col = match thing {
                    Thing::Sequence(_) => crate::theme::NESTED_CLIP,
                    Thing::Adjustment(_) => crate::theme::lighten(crate::theme::ADJUST_CLIP, 0.3),
                };
                glyph(&p, Rect::from_center_size(pos2(rect.left() + 15.0, rect.center().y), vec2(12.0, 12.0)), thing, col);
                let renaming = self.renaming.as_ref().map(|(t, _)| *t == thing).unwrap_or(false);
                // Name, then length, then the kind when there's room for it.
                let wide = w >= 330.0;
                let name_w = (w - if wide { 200.0 } else { 92.0 }).max(60.0);
                if renaming {
                    let tr = Rect::from_min_size(pos2(rect.left() + 24.0, rect.top() + 1.0), vec2(name_w - 28.0, row_h - 2.0));
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(tr).id_salt(("rename_thing", format!("{thing:?}"))));
                    let buf = &mut self.renaming.as_mut().unwrap().1;
                    let te = child.add(egui::TextEdit::singleline(buf).font(style::small()).desired_width(tr.width()));
                    if !te.has_focus() && !te.lost_focus() {
                        te.request_focus();
                    }
                    if te.lost_focus() {
                        let (t, n) = self.renaming.take().unwrap();
                        if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && n.trim() != name {
                            self.acts.push(Act::Rename(t, n));
                        }
                    }
                } else {
                    // The sequence being edited is in the accent color.
                    let tc = if editing { crate::theme::ACCENT } else { style::text(ui) };
                    let g = p.layout_no_wrap(name.clone(), style::small(), tc);
                    p.with_clip_rect(Rect::from_min_size(rect.min, vec2(name_w, row_h))).galley(pos2(rect.left() + 24.0, rect.center().y - g.size().y / 2.0), g, tc);
                }
                let x = rect.left() + name_w;
                p.text(pos2(x + 6.0, rect.center().y), egui::Align2::LEFT_CENTER, len.timecode(rate), style::mono(), style::dim(ui));
                if wide {
                    p.text(pos2(x + 96.0, rect.center().y), egui::Align2::LEFT_CENTER, kind, style::small(), style::dim(ui));
                }
                let resp = resp.on_hover_text(match thing {
                    Thing::Sequence(_) => "Double-click to edit in the timeline; drag onto the timeline to nest it",
                    Thing::Adjustment(_) => "Drag onto a track above the clips it should change",
                });
                if resp.clicked() || resp.drag_started() {
                    self.selected = Some(thing);
                }
                if resp.drag_started() {
                    resp.dnd_set_drag_payload(match thing {
                        Thing::Sequence(s) => BinThingDrag::Sequence(s),
                        Thing::Adjustment(a) => BinThingDrag::Adjustment(a),
                    });
                }
                if resp.double_clicked() {
                    if let Thing::Sequence(s) = thing {
                        cx_push_show(ui, s);
                    }
                }
                resp.context_menu(|ui| {
                    if let Thing::Sequence(s) = thing {
                        if ui.button("Open in Timeline").clicked() {
                            cx_push_show(ui, s);
                            ui.close();
                        }
                    }
                    if ui.button("Rename").clicked() {
                        self.renaming = Some((thing, name.clone()));
                        ui.close();
                    }
                    if let Thing::Sequence(s) = thing {
                        if ui.button("Duplicate").clicked() {
                            self.acts.push(Act::Duplicate(s));
                            ui.close();
                        }
                    }
                    ui.separator();
                    let can = match thing {
                        Thing::Sequence(s) => cx.project.sequences.len() > 1 && cx.project.sequence_usage(s).is_empty(),
                        Thing::Adjustment(_) => true,
                    };
                    if ui.add_enabled(can, egui::Button::new("Delete")).clicked() {
                        self.acts.push(Act::Delete(thing));
                        ui.close();
                    }
                });
            }
        });
        ui.painter().hline(ui.min_rect().x_range(), ui.min_rect().bottom() + 2.0, Stroke::new(1.0, style::line(ui)));
        ui.add_space(5.0);
        true
    }

    pub fn apply(&mut self, ui: &Ui, cx: &mut AppCtx) {
        if let Some(s) = ui.ctx().data_mut(|d| d.remove_temp::<Option<SequenceId>>(Id::unique(SHOW_KEY)).flatten()) {
            cx.commands.push(Command::ShowSequence { seq: s, at: None });
        }
        for a in std::mem::take(&mut self.acts) {
            match a {
                Act::Rename(Thing::Sequence(s), n) => {
                    cx.edit("Rename Sequence", |p| p.rename_sequence(s, n.trim()));
                }
                Act::Rename(Thing::Adjustment(a), n) => {
                    cx.edit("Rename Adjustment Layer", |p| p.rename_adjustment_layer(a, &n));
                }
                Act::Duplicate(s) => {
                    if let Some(d) = cx.edit("Duplicate Sequence", |p| p.duplicate_sequence(s, None)) {
                        cx.commands.push(Command::ShowSequence { seq: d, at: None });
                    }
                }
                Act::Delete(Thing::Sequence(s)) => cx.commands.push(Command::DeleteSequence(s)),
                Act::Delete(Thing::Adjustment(a)) => {
                    cx.edit("Delete Adjustment Layer", |p| p.remove_adjustment_layer(a));
                    self.selected = None;
                }
            }
        }
    }
}

const SHOW_KEY: &str = "bin_project_show";

/// The rows draw with a shared `AppCtx`; the request to open a sequence waits in egui's temp
/// memory until `apply`.
fn cx_push_show(ui: &Ui, s: SequenceId) {
    ui.ctx().data_mut(|d| d.insert_temp(Id::unique(SHOW_KEY), Some(s)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_list_sequences_then_adjustment_layers_and_follow_search() {
        let mut p = Project::new("t");
        let s1 = p.active_sequence.unwrap();
        p.new_sequence(Some("Interview"), Some(s1)).unwrap();
        p.new_adjustment_layer(None, Time::from_secs(5.0)).unwrap();
        let r = rows(&p, "");
        assert_eq!(r.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["Sequence 1", "Interview", "Adjustment Layer"]);
        assert_eq!(rows(&p, "inter").len(), 1);
        assert!(matches!(rows(&p, "adj")[0].0, Thing::Adjustment(_)));
    }
}
