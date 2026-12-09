//! Small shared widgets.

use crate::theme;
use crate::timeline::geom::parse_timecode;
use eframe::egui::{self, Align2, Color32, CornerRadius, Id, Rect, Sense};
use razor_core::{Rate, Time};

/// A timecode readout you can click and type into (Premiere style: `510` is 5 s 10 f, `+15`
/// moves 15 frames). Returns the new time when Enter is pressed.
pub fn timecode_field(ui: &mut egui::Ui, id: Id, rect: Rect, t: Time, rate: Rate, color: Color32, size: f32) -> Option<Time> {
    let editing: Option<String> = ui.ctx().data(|d| d.get_temp(id));
    if let Some(mut text) = editing {
        let edit = egui::TextEdit::singleline(&mut text)
            .id(id.with("edit"))
            .font(theme::mono(size))
            .text_color(color)
            .desired_width(rect.width())
            .margin(egui::Margin::symmetric(4, 1));
        let resp = ui.put(rect, edit);
        let first = ui.ctx().data(|d| d.get_temp::<bool>(id.with("first"))).unwrap_or(true);
        if first {
            resp.request_focus();
            ui.ctx().data_mut(|d| d.insert_temp(id.with("first"), false));
        }
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if enter || esc || (resp.lost_focus() && !first) {
            ui.ctx().data_mut(|d| {
                d.remove::<String>(id);
                d.remove::<bool>(id.with("first"));
            });
            if enter {
                return parse_timecode(&text, rate, t);
            }
            return None;
        }
        ui.ctx().data_mut(|d| d.insert_temp(id, text));
        None
    } else {
        let resp = ui.interact(rect, id, Sense::click()).on_hover_text("Click to type a timecode");
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect, CornerRadius::same(3), theme::BG3);
        }
        p.text(rect.left_center() + egui::vec2(4.0, 0.0), Align2::LEFT_CENTER, t.timecode(rate), theme::mono(size), color);
        if resp.clicked() {
            ui.ctx().data_mut(|d| d.insert_temp(id, t.timecode(rate)));
            ui.ctx().request_repaint();
        }
        None
    }
}

/// A flat icon button. Returns its response.
pub fn icon_button(ui: &mut egui::Ui, rect: Rect, id: Id, icon: crate::timeline::icons::Icon, on: bool, tip: &str) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click()).on_hover_text(tip);
    let p = ui.painter();
    if resp.is_pointer_button_down_on() {
        p.rect_filled(rect, CornerRadius::same(3), theme::BG4);
    } else if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(3), theme::BG3);
    }
    let color = if on { theme::ACCENT } else if resp.hovered() { theme::TEXT } else { theme::TEXT_DIM };
    crate::timeline::icons::draw(p, rect.shrink(rect.height() * 0.2), icon, color);
    resp
}
