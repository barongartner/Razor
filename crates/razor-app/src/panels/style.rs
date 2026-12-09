//! Shared look for the panels: sizes, label colors, painted icons, section headers and the
//! label/control row every property editor uses. Colors come from the active egui visuals so
//! the shell's theme decides the palette; only semantic colors (labels, meters, keyframes)
//! are fixed here.

use eframe::egui::{self, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use razor_core::{JobStatus, Label, Rgba};

pub const ROW_H: f32 = 20.0;
pub const ICON: f32 = 16.0;
/// Width of the label column in property rows.
pub const LABEL_W: f32 = 104.0;

pub const ACCENT: Color32 = Color32::from_rgb(64, 132, 255);
pub const KEY: Color32 = Color32::from_rgb(120, 170, 255);
pub const GOOD: Color32 = Color32::from_rgb(92, 186, 110);
pub const WARN: Color32 = Color32::from_rgb(230, 180, 60);
pub const BAD: Color32 = Color32::from_rgb(226, 84, 76);
pub const PLAYHEAD: Color32 = Color32::from_rgb(235, 70, 70);

pub fn small() -> FontId {
    FontId::proportional(11.0)
}
pub fn body() -> FontId {
    FontId::proportional(12.0)
}
pub fn mono() -> FontId {
    FontId::monospace(11.0)
}

pub fn text(ui: &Ui) -> Color32 {
    ui.visuals().text_color()
}
pub fn dim(ui: &Ui) -> Color32 {
    ui.visuals().weak_text_color()
}
/// Inset fields and wells.
pub fn well(ui: &Ui) -> Color32 {
    ui.visuals().extreme_bg_color
}
pub fn line(ui: &Ui) -> Color32 {
    ui.visuals().widgets.noninteractive.bg_stroke.color
}
pub fn hover_fill(ui: &Ui) -> Color32 {
    ui.visuals().widgets.hovered.weak_bg_fill
}
pub fn selected_fill(ui: &Ui) -> Color32 {
    ui.visuals().selection.bg_fill
}

pub const LABELS: [Label; 10] = [
    Label::None,
    Label::Red,
    Label::Orange,
    Label::Yellow,
    Label::Green,
    Label::Cyan,
    Label::Blue,
    Label::Purple,
    Label::Pink,
    Label::Gray,
];

pub fn label_color(l: Label) -> Color32 {
    match l {
        Label::None => Color32::TRANSPARENT,
        Label::Red => Color32::from_rgb(214, 72, 72),
        Label::Orange => Color32::from_rgb(230, 134, 54),
        Label::Yellow => Color32::from_rgb(222, 196, 64),
        Label::Green => Color32::from_rgb(86, 178, 92),
        Label::Cyan => Color32::from_rgb(64, 186, 196),
        Label::Blue => Color32::from_rgb(70, 122, 220),
        Label::Purple => Color32::from_rgb(150, 96, 210),
        Label::Pink => Color32::from_rgb(222, 110, 170),
        Label::Gray => Color32::from_rgb(130, 134, 140),
    }
}

pub fn label_name(l: Label) -> &'static str {
    match l {
        Label::None => "None",
        Label::Red => "Red",
        Label::Orange => "Orange",
        Label::Yellow => "Yellow",
        Label::Green => "Green",
        Label::Cyan => "Cyan",
        Label::Blue => "Blue",
        Label::Purple => "Purple",
        Label::Pink => "Pink",
        Label::Gray => "Gray",
    }
}

pub fn job_color(s: JobStatus) -> Color32 {
    match s {
        JobStatus::Pending => Color32::from_gray(120),
        JobStatus::Running => ACCENT,
        JobStatus::Done => GOOD,
        JobStatus::Failed => BAD,
    }
}

pub fn to_color32(c: Rgba) -> Color32 {
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(u(c.r), u(c.g), u(c.b), u(c.a))
}

pub fn to_u8(c: Rgba) -> [u8; 4] {
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [u(c.r), u(c.g), u(c.b), u(c.a)]
}

pub fn from_u8(c: [u8; 4]) -> Rgba {
    Rgba { r: c[0] as f32 / 255.0, g: c[1] as f32 / 255.0, b: c[2] as f32 / 255.0, a: c[3] as f32 / 255.0 }
}

/// Case-insensitive substring test that doesn't allocate for ASCII (per-frame list filters).
pub fn contains_ci(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if hay.is_ascii() && needle.is_ascii() {
        let (h, n) = (hay.as_bytes(), needle.as_bytes());
        return h.len() >= n.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    hay.to_lowercase().contains(&needle.to_lowercase())
}

/// "cross_dissolve" -> "Cross Dissolve".
pub fn pretty(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut up = true;
    for ch in s.chars() {
        if ch == '_' || ch == '-' {
            out.push(' ');
            up = true;
        } else if up {
            out.extend(ch.to_uppercase());
            up = false;
        } else {
            out.push(ch);
        }
    }
    out
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Icon {
    Stopwatch,
    Key,
    KeyHollow,
    Prev,
    Next,
    Reset,
    Trash,
    Plus,
    Fx,
    Folder,
    SmartFolder,
    Grid,
    List,
    Search,
    Star,
    Reject,
    ChevronRight,
    ChevronDown,
    Grip,
    Stop,
    Send,
    Gear,
    Import,
    Play,
    Close,
}

/// Draw an icon centered in `rect` with stroke color `c`. Painted, so it never depends on a
/// font having the glyph.
pub fn paint_icon(p: &egui::Painter, rect: Rect, icon: Icon, c: Color32) {
    let s = rect.width().min(rect.height());
    let ctr = rect.center();
    let st = Stroke::new(1.3, c);
    let r = s * 0.32;
    match icon {
        Icon::Stopwatch => {
            p.circle_stroke(ctr + vec2(0.0, 1.0), r, st);
            p.line_segment([ctr + vec2(0.0, 1.0), ctr + vec2(0.0, 1.0 - r * 0.7)], st);
            p.line_segment([ctr + vec2(-2.0, -r - 1.5), ctr + vec2(2.0, -r - 1.5)], st);
        }
        Icon::Key | Icon::KeyHollow => {
            let k = r * 0.95;
            let pts = vec![ctr + vec2(0.0, -k), ctr + vec2(k, 0.0), ctr + vec2(0.0, k), ctr + vec2(-k, 0.0)];
            if icon == Icon::Key {
                p.add(egui::Shape::convex_polygon(pts, c, Stroke::NONE));
            } else {
                p.add(egui::Shape::closed_line(pts, st));
            }
        }
        Icon::Prev | Icon::Next => {
            let d = if icon == Icon::Prev { -1.0 } else { 1.0 };
            let k = r * 0.8;
            let pts = vec![ctr + vec2(d * k, 0.0), ctr + vec2(-d * k * 0.6, -k), ctr + vec2(-d * k * 0.6, k)];
            p.add(egui::Shape::convex_polygon(pts, c, Stroke::NONE));
        }
        Icon::Reset => {
            let pts: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let a = std::f32::consts::PI * (0.15 + 1.6 * i as f32 / 12.0);
                    ctr + vec2(a.cos(), -a.sin()) * r
                })
                .collect();
            let tip = pts[0];
            p.add(egui::Shape::line(pts, st));
            p.line_segment([tip, tip + vec2(-3.0, -1.0)], st);
            p.line_segment([tip, tip + vec2(0.5, -3.2)], st);
        }
        Icon::Trash => {
            let body = Rect::from_center_size(ctr + vec2(0.0, 1.5), vec2(r * 1.4, r * 1.6));
            p.rect_stroke(body, 1.0, st, StrokeKind::Inside);
            p.line_segment([pos2(body.left() - 2.0, body.top() - 1.5), pos2(body.right() + 2.0, body.top() - 1.5)], st);
            p.line_segment([ctr + vec2(-1.5, -r - 0.5), ctr + vec2(1.5, -r - 0.5)], st);
        }
        Icon::Plus => {
            p.line_segment([ctr - vec2(r, 0.0), ctr + vec2(r, 0.0)], st);
            p.line_segment([ctr - vec2(0.0, r), ctr + vec2(0.0, r)], st);
        }
        Icon::Fx => {
            p.text(ctr, egui::Align2::CENTER_CENTER, "fx", FontId::proportional(s * 0.62), c);
        }
        Icon::Folder | Icon::SmartFolder => {
            let b = Rect::from_center_size(ctr + vec2(0.0, 1.0), vec2(r * 2.4, r * 1.6));
            let tab = Rect::from_min_size(b.min - vec2(0.0, 2.5), vec2(b.width() * 0.45, 3.0));
            if icon == Icon::Folder {
                p.rect_filled(tab, 1.0, c);
                p.rect_filled(b, 1.5, c);
            } else {
                p.rect_stroke(tab, 1.0, st, StrokeKind::Inside);
                p.rect_stroke(b, 1.5, st, StrokeKind::Inside);
                p.circle_filled(b.center(), 1.6, c);
            }
        }
        Icon::Grid => {
            let g = r * 0.9;
            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let c0 = ctr + vec2(dx * g * 0.55, dy * g * 0.55);
                p.rect_filled(Rect::from_center_size(c0, Vec2::splat(g * 0.85)), 1.0, c);
            }
        }
        Icon::List => {
            for i in -1..=1 {
                let y = ctr.y + i as f32 * r * 0.75;
                p.line_segment([pos2(ctr.x - r, y), pos2(ctr.x + r, y)], st);
            }
        }
        Icon::Search => {
            p.circle_stroke(ctr + vec2(-1.0, -1.0), r * 0.75, st);
            p.line_segment([ctr + vec2(r * 0.45, r * 0.45), ctr + vec2(r * 1.1, r * 1.1)], st);
        }
        Icon::Star => {
            let pts: Vec<Pos2> = (0..10)
                .map(|i| {
                    let a = std::f32::consts::PI * (0.5 + i as f32 / 5.0);
                    let rr = if i % 2 == 0 { r * 1.1 } else { r * 0.45 };
                    ctr + vec2(a.cos(), -a.sin()) * rr
                })
                .collect();
            // Star isn't convex: fill as triangles from the center.
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(ctr, c);
            for q in &pts {
                mesh.colored_vertex(*q, c);
            }
            for i in 0..10u32 {
                mesh.add_triangle(0, 1 + i, 1 + (i + 1) % 10);
            }
            p.add(egui::Shape::mesh(mesh));
        }
        Icon::Reject | Icon::Close => {
            let k = r * 0.8;
            p.line_segment([ctr + vec2(-k, -k), ctr + vec2(k, k)], st);
            p.line_segment([ctr + vec2(-k, k), ctr + vec2(k, -k)], st);
        }
        Icon::ChevronRight => {
            let k = r * 0.6;
            p.add(egui::Shape::line(vec![ctr + vec2(-k * 0.5, -k), ctr + vec2(k * 0.5, 0.0), ctr + vec2(-k * 0.5, k)], st));
        }
        Icon::ChevronDown => {
            let k = r * 0.6;
            p.add(egui::Shape::line(vec![ctr + vec2(-k, -k * 0.5), ctr + vec2(0.0, k * 0.5), ctr + vec2(k, -k * 0.5)], st));
        }
        Icon::Grip => {
            for dx in [-2.0, 2.0] {
                for dy in [-3.5, 0.0, 3.5] {
                    p.circle_filled(ctr + vec2(dx, dy), 1.0, c);
                }
            }
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_center_size(ctr, Vec2::splat(r * 1.4)), 1.5, c);
        }
        Icon::Send => {
            let k = r;
            p.add(egui::Shape::convex_polygon(vec![ctr + vec2(-k, -k), ctr + vec2(k, 0.0), ctr + vec2(-k, k), ctr + vec2(-k * 0.4, 0.0)], c, Stroke::NONE));
        }
        Icon::Gear => {
            p.circle_stroke(ctr, r * 0.55, st);
            for i in 0..8 {
                let a = std::f32::consts::TAU * i as f32 / 8.0;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([ctr + d * r * 0.7, ctr + d * r * 1.05], Stroke::new(2.0, c));
            }
        }
        Icon::Import => {
            p.line_segment([ctr + vec2(0.0, -r), ctr + vec2(0.0, r * 0.5)], st);
            p.add(egui::Shape::line(vec![ctr + vec2(-r * 0.6, 0.0), ctr + vec2(0.0, r * 0.6), ctr + vec2(r * 0.6, 0.0)], st));
            p.line_segment([ctr + vec2(-r, r * 1.05), ctr + vec2(r, r * 1.05)], st);
        }
        Icon::Play => {
            let k = r;
            p.add(egui::Shape::convex_polygon(vec![ctr + vec2(-k * 0.6, -k), ctr + vec2(k, 0.0), ctr + vec2(-k * 0.6, k)], c, Stroke::NONE));
        }
    }
}

/// A small square icon button. `on` draws it highlighted (toggle state).
pub fn icon_button(ui: &mut Ui, icon: Icon, on: bool, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(ICON + 2.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if on {
            p.rect_filled(rect, 3.0, selected_fill(ui).gamma_multiply(0.6));
        } else if resp.hovered() {
            p.rect_filled(rect, 3.0, hover_fill(ui));
        }
        let c = if !ui.is_enabled() {
            dim(ui).gamma_multiply(0.5)
        } else if on {
            Color32::WHITE
        } else if resp.hovered() {
            text(ui)
        } else {
            dim(ui)
        };
        paint_icon(p, rect.shrink(1.0), icon, c);
    }
    resp
}

/// Icon button tinted with a fixed color (keyframe diamonds, stopwatch when animated).
pub fn tinted_icon_button(ui: &mut Ui, icon: Icon, color: Color32, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(ICON + 2.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter().rect_filled(rect, 3.0, hover_fill(ui));
        }
        let c = if ui.is_enabled() { color } else { dim(ui).gamma_multiply(0.5) };
        paint_icon(ui.painter(), rect.shrink(1.0), icon, c);
    }
    resp
}

/// A flat text button that fits the dense rows.
pub fn button(ui: &mut Ui, label: &str) -> egui::Response {
    ui.add(egui::Button::new(egui::RichText::new(label).font(small())).min_size(vec2(0.0, ROW_H - 2.0)))
}

/// Collapsible section header bar (effect headers, style groups). Returns (open, header rect,
/// header response). `right` fills the right end of the bar with buttons.
pub fn section(ui: &mut Ui, id: egui::Id, title: &str, default_open: bool, right: impl FnOnce(&mut Ui)) -> (bool, egui::Response) {
    let open_id = id.with("open");
    let mut open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(default_open);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, ROW_H + 2.0), Sense::hover());
    let resp = ui.interact(Rect::from_min_size(rect.min, vec2(rect.width() * 0.6, rect.height())), id.with("hdr"), Sense::click());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(2), ui.visuals().widgets.inactive.bg_fill.gamma_multiply(0.7));
    paint_icon(p, Rect::from_center_size(pos2(rect.left() + 10.0, rect.center().y), Vec2::splat(12.0)), if open { Icon::ChevronDown } else { Icon::ChevronRight }, dim(ui));
    p.text(pos2(rect.left() + 20.0, rect.center().y), egui::Align2::LEFT_CENTER, title, FontId::proportional(12.0), text(ui));
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(open_id, open));
    }
    let right_rect = Rect::from_min_max(pos2(rect.left() + rect.width() * 0.4, rect.top() + 1.0), rect.max - vec2(2.0, 1.0));
    // A child, not a scope: it must not move the parent's cursor back up into the header.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(right_rect).layout(egui::Layout::right_to_left(egui::Align::Center)).id_salt(id.with("right")));
    child.spacing_mut().item_spacing.x = 1.0;
    right(&mut child);
    (open, resp)
}

/// One property row: a fixed-width label, then the control filling the rest.
pub fn row<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.set_min_height(ROW_H);
        let (r, _) = ui.allocate_exact_size(vec2(LABEL_W, ROW_H), Sense::hover());
        ui.painter().text(pos2(r.left() + 4.0, r.center().y), egui::Align2::LEFT_CENTER, label, small(), dim(ui));
        add(ui)
    })
    .inner
}

/// "Nothing to show" note centered in the remaining space.
pub fn empty_note(ui: &mut Ui, title: &str, detail: &str) {
    let avail = ui.available_rect_before_wrap();
    let h = avail.height().clamp(60.0, 200.0);
    let (rect, _) = ui.allocate_exact_size(vec2(avail.width(), h), Sense::hover());
    let c = rect.center();
    ui.painter().text(c - vec2(0.0, 9.0), egui::Align2::CENTER_CENTER, title, FontId::proportional(13.0), text(ui));
    let g = ui.painter().layout(detail.to_string(), small(), dim(ui), (rect.width() - 40.0).max(80.0));
    let pos = c + vec2(-g.size().x / 2.0, 3.0);
    ui.painter().galley(pos, g, dim(ui));
}

/// The colored dot for a label.
pub fn label_dot(ui: &mut Ui, label: Label) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(12.0, ROW_H), Sense::click());
    let c = label_color(label);
    if label == Label::None {
        ui.painter().circle_stroke(rect.center(), 4.0, Stroke::new(1.0, dim(ui).gamma_multiply(0.6)));
    } else {
        ui.painter().circle_filled(rect.center(), 4.5, c);
    }
    resp
}

/// Thin horizontal rule.
pub fn rule(ui: &mut Ui) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 5.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, line(ui)));
}

/// Toolbar strip at the top of a panel.
pub fn toolbar<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let r = ui
        .horizontal(|ui| {
            ui.set_min_height(ROW_H + 4.0);
            ui.spacing_mut().item_spacing.x = 4.0;
            add(ui)
        })
        .inner;
    rule(ui);
    r
}
