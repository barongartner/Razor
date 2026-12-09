//! Small widgets every creative panel uses: the helper status line, a job row with progress and
//! Cancel, a primary (amber) button, notes.

use super::helper::{self, egui_color::Kind};
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Stroke, StrokeKind, Ui, vec2};

pub fn small(t: impl Into<String>) -> RichText {
    RichText::new(t.into()).font(theme::body(11.0))
}

pub fn dim(t: impl Into<String>) -> RichText {
    small(t).color(theme::TEXT_DIM)
}

pub fn faint(t: impl Into<String>) -> RichText {
    small(t).color(theme::TEXT_FAINT)
}

pub fn title(ui: &mut Ui, t: &str) {
    ui.label(RichText::new(t).font(theme::semibold(13.0)).color(theme::TEXT));
}

pub fn status_color(k: Kind) -> Color32 {
    match k {
        Kind::Info => Color32::from_rgb(0x6F, 0xA8, 0xFF),
        Kind::Ok => theme::OK,
        Kind::Warn => Color32::from_rgb(0xE8, 0xD1, 0x3A),
    }
}

/// "Render helper 10.0.0.9: online" with a status dot.
pub fn helper_line(ui: &mut Ui) {
    let (text, kind) = helper::describe();
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 3.5, status_color(kind));
        ui.add(egui::Label::new(dim(text)).wrap());
    });
}

/// Primary button (Design.md: accent fill, `text.on-accent` label, radius 4).
pub fn primary(ui: &mut Ui, label: &str, enabled: bool) -> egui::Response {
    let font = theme::semibold(12.0);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, theme::TEXT_ON_ACCENT);
    let size = vec2(galley.size().x + 24.0, 26.0);
    let (r, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let fill = if !enabled {
        theme::BG3
    } else if resp.is_pointer_button_down_on() {
        theme::ACCENT_DEEP
    } else if resp.hovered() {
        theme::ACCENT_HOVER
    } else {
        theme::ACCENT
    };
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(4), fill);
    let color = if enabled { theme::TEXT_ON_ACCENT } else { theme::TEXT_DISABLED };
    let galley = ui.painter().layout_no_wrap(label.to_string(), theme::semibold(12.0), color);
    p.galley(r.center() - galley.size() / 2.0, galley, color);
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// A job's progress: label, bar, and a Cancel button. True when Cancel was clicked.
pub fn job_row(ui: &mut Ui, label: &str, fraction: f32, detail: &str, can_cancel: bool) -> bool {
    let mut cancel = false;
    ui.horizontal(|ui| {
        ui.label(small(label).color(theme::TEXT));
        if can_cancel {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                cancel = ui.small_button("Cancel").clicked();
            });
        }
    });
    let w = ui.available_width().max(40.0);
    let (r, _) = ui.allocate_exact_size(vec2(w, 4.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(2), theme::BG3);
    let f = fraction.clamp(0.0, 1.0);
    if f > 0.0 {
        p.rect_filled(egui::Rect::from_min_size(r.min, vec2(r.width() * f, r.height())), CornerRadius::same(2), Color32::from_rgb(0x6F, 0xA8, 0xFF));
    }
    if !detail.is_empty() {
        ui.label(faint(detail));
    }
    cancel
}

/// A boxed note (errors, missing analysis).
pub fn note(ui: &mut Ui, color: Color32, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme::alpha(color, 0.08))
        .stroke(Stroke::new(1.0, theme::alpha(color, 0.45)))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
}

pub fn error(ui: &mut Ui, msg: &str) {
    note(ui, theme::DANGER, |ui| {
        ui.label(small(msg).color(Color32::from_rgb(0xFF, 0x6B, 0x64)));
    });
}

/// A thin outline box (cards, tiles).
pub fn outline(ui: &Ui, r: egui::Rect, on: bool) {
    let st = if on { Stroke::new(1.5, theme::ACCENT) } else { Stroke::new(1.0, theme::LINE) };
    ui.painter().rect_stroke(r, CornerRadius::same(3), st, StrokeKind::Inside);
}
