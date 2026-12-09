//! The number field every parameter uses: a slim bar showing where the value sits in its soft
//! range. Drag left or right to scrub (Shift for fine, Ctrl for coarse), double-click to type.
//! Typed values can go past the soft range up to the hard limits.

use crate::panels::style;
use eframe::egui::{self, Color32, Id, Rect, Response, Sense, Ui, pos2, vec2};

#[derive(Clone, Debug)]
pub struct ValueSlider<'a> {
    value: f64,
    min: f64,
    max: f64,
    soft: (f64, f64),
    step: f64,
    unit: &'a str,
    /// Shown value = value * scale (normalized positions shown in pixels).
    scale: f64,
    width: Option<f32>,
    decimals: Option<usize>,
}

#[derive(Clone, Default)]
struct DragState {
    start: f64,
    acc: f32,
}

#[derive(Clone, Default)]
struct EditState {
    text: String,
    focused_once: bool,
}

impl<'a> ValueSlider<'a> {
    pub fn new(value: f64, min: f64, max: f64) -> Self {
        let (lo, hi) = if min < max { (min, max) } else { (f64::MIN, f64::MAX) };
        let soft = if min < max { (min, max) } else { (value - 100.0, value + 100.0) };
        ValueSlider { value, min: lo, max: hi, soft, step: 0.01, unit: "", scale: 1.0, width: None, decimals: None }
    }
    pub fn soft(mut self, soft: Option<(f64, f64)>) -> Self {
        if let Some(s) = soft {
            self.soft = s;
        }
        self
    }
    pub fn step(mut self, step: f64) -> Self {
        self.step = step.max(0.0);
        self
    }
    pub fn unit(mut self, unit: &'a str) -> Self {
        self.unit = unit;
        self
    }
    pub fn scale(mut self, scale: f64) -> Self {
        self.scale = if scale == 0.0 { 1.0 } else { scale };
        self
    }
    pub fn width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }
    pub fn decimals(mut self, d: usize) -> Self {
        self.decimals = Some(d);
        self
    }

    fn dec(&self) -> usize {
        self.decimals.unwrap_or_else(|| decimals_for(self.step * self.scale.abs()))
    }

    /// Returns the new value when it changed this frame.
    pub fn show(self, ui: &mut Ui, id: Id) -> (Response, Option<f64>) {
        let w = self.width.unwrap_or_else(|| ui.available_width()).max(40.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(w, style::ROW_H - 2.0), Sense::click_and_drag());
        let edit_id = id.with("edit");
        let drag_id = id.with("drag");
        let mut out = None;

        let editing = ui.data(|d| d.get_temp::<EditState>(edit_id));
        if let Some(mut st) = editing {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(edit_id));
            let te = egui::TextEdit::singleline(&mut st.text).font(style::small()).desired_width(rect.width()).margin(vec2(4.0, 1.0)).show(&mut child);
            if !st.focused_once {
                te.response.request_focus();
                st.focused_once = true;
            }
            let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
            if esc {
                ui.data_mut(|d| d.remove::<EditState>(edit_id));
            } else if te.response.lost_focus() || enter {
                if let Some(v) = parse_number(&st.text, self.unit) {
                    let v = (v / self.scale).clamp(self.min, self.max);
                    if v != self.value {
                        out = Some(v);
                    }
                }
                ui.data_mut(|d| d.remove::<EditState>(edit_id));
            } else {
                ui.data_mut(|d| d.insert_temp(edit_id, st));
            }
            return (resp, out);
        }

        if resp.double_clicked() {
            let text = format!("{:.*}", self.dec(), self.value * self.scale);
            ui.data_mut(|d| d.insert_temp(edit_id, EditState { text, focused_once: false }));
        }
        if resp.drag_started() {
            ui.data_mut(|d| d.insert_temp(drag_id, DragState { start: self.value, acc: 0.0 }));
        }
        if resp.dragged() {
            let mut st = ui.data(|d| d.get_temp::<DragState>(drag_id)).unwrap_or(DragState { start: self.value, acc: 0.0 });
            let mods = ui.input(|i| i.modifiers);
            let k = if mods.shift { 0.1 } else if mods.ctrl { 10.0 } else { 1.0 };
            st.acc += resp.drag_delta().x * k as f32;
            let per_px = (self.soft.1 - self.soft.0) / rect.width().max(1.0) as f64;
            let v = snap(st.start + st.acc as f64 * per_px, self.step).clamp(self.min, self.max);
            ui.data_mut(|d| d.insert_temp(drag_id, st));
            if v != self.value {
                out = Some(v);
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }

        if ui.is_rect_visible(rect) {
            let v = out.unwrap_or(self.value);
            paint_bar(ui, rect, v, self.soft, resp.hovered() || resp.dragged());
            let txt = format_value(v * self.scale, self.dec(), self.unit);
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, txt, style::small(), style::text(ui));
        }
        (resp, out)
    }
}

fn paint_bar(ui: &Ui, rect: Rect, v: f64, soft: (f64, f64), hot: bool) {
    let p = ui.painter();
    p.rect_filled(rect, 3.0, style::well(ui));
    let span = (soft.1 - soft.0).max(1e-12);
    let frac = |x: f64| ((x - soft.0) / span).clamp(0.0, 1.0) as f32;
    // Bipolar ranges fill from zero, others from the low end.
    let origin = if soft.0 < 0.0 && soft.1 > 0.0 { frac(0.0) } else { 0.0 };
    let (a, b) = (origin.min(frac(v)), origin.max(frac(v)));
    let fill = Rect::from_min_max(pos2(rect.left() + rect.width() * a, rect.top()), pos2(rect.left() + rect.width() * b, rect.bottom()));
    let c = if hot { style::ACCENT.gamma_multiply(0.55) } else { style::ACCENT.gamma_multiply(0.35) };
    p.rect_filled(fill, 3.0, c);
    if v < soft.0 || v > soft.1 {
        // Past the soft range: a tick at the edge says so.
        let x = if v < soft.0 { rect.left() + 1.0 } else { rect.right() - 1.0 };
        p.vline(x, rect.y_range(), egui::Stroke::new(2.0, Color32::from_rgb(255, 190, 80)));
    }
}

pub fn decimals_for(step: f64) -> usize {
    if step <= 0.0 || step >= 1.0 { 0 } else { (-step.log10()).ceil().clamp(0.0, 4.0) as usize }
}

pub fn snap(v: f64, step: f64) -> f64 {
    if step > 0.0 { (v / step).round() * step } else { v }
}

/// Short unit text after the number.
pub fn unit_suffix(unit: &str) -> &str {
    match unit {
        "deg" => "\u{b0}",
        _ => unit,
    }
}

pub fn format_value(v: f64, dec: usize, unit: &str) -> String {
    let v = if v.abs() < 0.5 * 10f64.powi(-(dec as i32)) { 0.0 } else { v };
    let u = unit_suffix(unit);
    // Ratios ("2.39:1", "4:1") sit on the number like % and degrees.
    if u.is_empty() || u == "%" || u == "\u{b0}" || u.starts_with(':') { format!("{v:.dec$}{u}") } else { format!("{v:.dec$} {u}") }
}

/// Parse what someone typed into a number field: "12.5", "12.5 %", "-3dB", "90deg".
pub fn parse_number(s: &str, unit: &str) -> Option<f64> {
    let mut t = s.trim();
    for u in [unit, unit_suffix(unit), "%", "\u{b0}", "dB", "db", "px", "deg"] {
        if !u.is_empty() {
            t = t.strip_suffix(u).unwrap_or(t).trim_end();
        }
    }
    let t = t.trim().replace(',', ".");
    if t.eq_ignore_ascii_case("-inf") {
        return Some(f64::NEG_INFINITY);
    }
    t.parse::<f64>().ok().filter(|v| !v.is_nan())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_units() {
        assert_eq!(parse_number(" 12.5 % ", "%"), Some(12.5));
        assert_eq!(parse_number("-3dB", "dB"), Some(-3.0));
        assert_eq!(parse_number("90\u{b0}", "deg"), Some(90.0));
        assert_eq!(parse_number("1,5", ""), Some(1.5));
        assert_eq!(parse_number("abc", ""), None);
        assert_eq!(parse_number("-inf", "dB"), Some(f64::NEG_INFINITY));
    }

    #[test]
    fn formats_and_snaps() {
        assert_eq!(decimals_for(0.01), 2);
        assert_eq!(decimals_for(0.1), 1);
        assert_eq!(decimals_for(1.0), 0);
        assert_eq!(format_value(12.345, 1, "%"), "12.3%");
        assert_eq!(format_value(-0.001, 1, "dB"), "0.0 dB");
        assert_eq!(format_value(45.0, 0, "deg"), "45\u{b0}");
        assert_eq!(format_value(2.39, 2, ":1"), "2.39:1");
        assert!((snap(0.123, 0.05) - 0.1).abs() < 1e-12);
    }
}
