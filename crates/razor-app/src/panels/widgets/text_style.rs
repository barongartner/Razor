//! Text style controls shared by titles and captions: font, size, weight, color, stroke,
//! shadow, background box, tracking, line height, alignment and caps.

use super::value::ValueSlider;
use crate::panels::style::{self, row};
use eframe::egui::{self, Id, Ui};
use razor_core::{Align, Rgba, Shadow, TextStyle};

/// Color swatch that opens a picker. Returns the new color when it changed.
pub fn color_button(ui: &mut Ui, c: Rgba) -> Option<Rgba> {
    let mut u = style::to_u8(c);
    let before = u;
    ui.color_edit_button_srgba_unmultiplied(&mut u);
    (u != before).then(|| style::from_u8(u))
}

const WEIGHTS: [(u16, &str); 9] = [
    (100, "Thin"),
    (200, "Extra Light"),
    (300, "Light"),
    (400, "Regular"),
    (500, "Medium"),
    (600, "Semibold"),
    (700, "Bold"),
    (800, "Heavy"),
    (900, "Black"),
];

pub fn weight_name(w: u16) -> &'static str {
    WEIGHTS.iter().min_by_key(|(x, _)| (*x as i32 - w as i32).abs()).map(|(_, n)| *n).unwrap_or("Regular")
}

/// All the controls. Returns the edited style when anything changed this frame.
pub fn text_style_ui(ui: &mut Ui, id: Id, s: &TextStyle, fonts: &[String]) -> Option<TextStyle> {
    let mut out: Option<TextStyle> = None;
    let mut edit = |f: &mut dyn FnMut(&mut TextStyle)| {
        let mut n = out.clone().unwrap_or_else(|| s.clone());
        f(&mut n);
        out = Some(n);
    };

    // Rows with a control of fixed width at the end lay out from the right: the fixed ones
    // first, then the stretchy one takes what's left, so nothing runs past the panel's edge
    // at any width (a combo box's width is only its minimum).
    row(ui, "Font", |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !fonts.is_empty() {
                egui::ComboBox::from_id_salt(id.with("fonts")).width(0.0).selected_text("").show_ui(ui, |ui| {
                    for f in fonts {
                        if ui.selectable_label(*f == s.font, f.as_str()).clicked() {
                            edit(&mut |t| t.font = f.clone());
                        }
                    }
                });
            }
            let mut font = s.font.clone();
            let r = ui.add(egui::TextEdit::singleline(&mut font).font(style::small()).desired_width(f32::INFINITY));
            if r.changed() {
                edit(&mut |t| t.font = font.clone());
            }
        });
    });
    row(ui, "Size", |ui| {
        if let (_, Some(v)) = ValueSlider::new(s.size, 1.0, 1000.0).soft(Some((8.0, 300.0))).step(1.0).unit("px").show(ui, id.with("size")) {
            edit(&mut |t| t.size = v);
        }
    });
    row(ui, "Weight", |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut up = s.uppercase;
            if ui.toggle_value(&mut up, egui::RichText::new("AA").font(style::small())).on_hover_text("All caps").changed() {
                edit(&mut |t| t.uppercase = up);
            }
            let mut it = s.italic;
            if ui.toggle_value(&mut it, egui::RichText::new("I").italics().font(style::small())).on_hover_text("Italic").changed() {
                edit(&mut |t| t.italic = it);
            }
            egui::ComboBox::from_id_salt(id.with("weight")).width(ui.available_width()).selected_text(weight_name(s.weight)).show_ui(ui, |ui| {
                for (w, n) in WEIGHTS {
                    if ui.selectable_label(s.weight == w, n).clicked() {
                        edit(&mut |t| t.weight = w);
                    }
                }
            });
        });
    });
    row(ui, "Color", |ui| {
        if let Some(c) = color_button(ui, s.color) {
            edit(&mut |t| t.color = c);
        }
        ui.add_space(8.0);
        for (a, name) in [(Align::Left, "Left"), (Align::Center, "Center"), (Align::Right, "Right")] {
            if ui.selectable_label(s.align == a, egui::RichText::new(name).font(style::small())).clicked() && s.align != a {
                edit(&mut |t| t.align = a);
            }
        }
    });
    row(ui, "Tracking", |ui| {
        if let (_, Some(v)) = ValueSlider::new(s.tracking, -200.0, 1000.0).soft(Some((-50.0, 200.0))).step(1.0).show(ui, id.with("tracking")) {
            edit(&mut |t| t.tracking = v);
        }
    });
    row(ui, "Line Height", |ui| {
        if let (_, Some(v)) = ValueSlider::new(s.line_height, 0.5, 4.0).soft(Some((0.6, 2.0))).step(0.01).show(ui, id.with("lh")) {
            edit(&mut |t| t.line_height = v);
        }
    });
    row(ui, "Stroke", |ui| {
        let mut on = s.stroke.is_some();
        if ui.checkbox(&mut on, "").changed() {
            edit(&mut |t| t.stroke = on.then_some((Rgba::BLACK, 6.0)));
        }
        if let Some((c, w)) = s.stroke {
            if let Some(nc) = color_button(ui, c) {
                edit(&mut |t| t.stroke = Some((nc, w)));
            }
            if let (_, Some(v)) = ValueSlider::new(w, 0.0, 100.0).soft(Some((0.0, 30.0))).step(0.5).unit("px").show(ui, id.with("stroke_w")) {
                edit(&mut |t| t.stroke = Some((c, v)));
            }
        }
    });
    row(ui, "Shadow", |ui| {
        let mut on = s.shadow.is_some();
        if ui.checkbox(&mut on, "").changed() {
            edit(&mut |t| t.shadow = on.then(|| Shadow { color: Rgba { a: 0.6, ..Rgba::BLACK }, offset: [4.0, 6.0], blur: 10.0 }));
        }
        if let Some(sh) = &s.shadow {
            if let Some(nc) = color_button(ui, sh.color) {
                edit(&mut |t| t.shadow.as_mut().unwrap().color = nc);
            }
            let w = (ui.available_width() / 3.0 - 3.0).max(30.0);
            if let (_, Some(v)) = ValueSlider::new(sh.offset[0], -200.0, 200.0).soft(Some((-40.0, 40.0))).step(0.5).width(w).show(ui, id.with("sh_x")) {
                edit(&mut |t| t.shadow.as_mut().unwrap().offset[0] = v);
            }
            if let (_, Some(v)) = ValueSlider::new(sh.offset[1], -200.0, 200.0).soft(Some((-40.0, 40.0))).step(0.5).width(w).show(ui, id.with("sh_y")) {
                edit(&mut |t| t.shadow.as_mut().unwrap().offset[1] = v);
            }
            if let (_, Some(v)) = ValueSlider::new(sh.blur, 0.0, 200.0).soft(Some((0.0, 60.0))).step(0.5).width(w).show(ui, id.with("sh_b")) {
                edit(&mut |t| t.shadow.as_mut().unwrap().blur = v);
            }
        }
    });
    row(ui, "Background", |ui| {
        let mut on = s.background.is_some();
        if ui.checkbox(&mut on, "").changed() {
            edit(&mut |t| t.background = on.then_some((Rgba { a: 0.75, ..Rgba::BLACK }, 16.0)));
        }
        if let Some((c, pad)) = s.background {
            if let Some(nc) = color_button(ui, c) {
                edit(&mut |t| t.background = Some((nc, pad)));
            }
            if let (_, Some(v)) = ValueSlider::new(pad, 0.0, 300.0).soft(Some((0.0, 80.0))).step(1.0).unit("px").show(ui, id.with("bg_pad")) {
                edit(&mut |t| t.background = Some((c, v)));
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn weight_names_snap() {
        assert_eq!(super::weight_name(700), "Bold");
        assert_eq!(super::weight_name(650), "Semibold");
        assert_eq!(super::weight_name(950), "Black");
    }
}
