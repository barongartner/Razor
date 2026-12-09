//! Icons: the brand atlas (assets/icons, white glyphs tinted at draw time, Design.md) where it
//! has the glyph, and small vector drawings on the same 16 x 16 grid for the rest.

use eframe::egui::{self, pos2, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke};
use std::collections::HashMap;
use std::sync::OnceLock;

struct Atlas {
    tex: egui::TextureHandle,
    /// Atlas size in 1x pixels.
    size: [f32; 2],
    rects: HashMap<String, [f32; 4]>,
}

static ATLAS: OnceLock<Atlas> = OnceLock::new();

/// Load the icon atlas once (the @2x sheet stays sharp at 100% and 200% scaling). Returns
/// false if it couldn't be decoded; vector icons are drawn instead.
pub fn load_atlas(ctx: &egui::Context) -> bool {
    if ATLAS.get().is_some() {
        return true;
    }
    let png = include_bytes!("../../../../assets/icons/atlas@2x.png");
    let json = include_str!("../../../../assets/icons/atlas.json");
    let Ok(img) = eframe::icon_data::from_png_bytes(png) else { return false };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return false };
    let mut rects = HashMap::new();
    if let Some(m) = v.get("icons").and_then(|m| m.as_object()) {
        for (k, r) in m {
            if let Some(a) = r.as_array().filter(|a| a.len() == 4) {
                let f = |i: usize| a[i].as_f64().unwrap_or(0.0) as f32;
                rects.insert(k.clone(), [f(0), f(1), f(2), f(3)]);
            }
        }
    }
    let size = [img.width as f32 / 2.0, img.height as f32 / 2.0];
    let color = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.rgba);
    let tex = ctx.load_texture("razor-icon-atlas", color, egui::TextureOptions::LINEAR);
    ATLAS.set(Atlas { tex, size, rects }).is_ok()
}

fn atlas_name(icon: Icon) -> Option<&'static str> {
    Some(match icon {
        Icon::Select => "tool-selection",
        Icon::TrackSelect => "tool-track-select",
        Icon::Ripple => "tool-ripple",
        Icon::Roll => "tool-roll",
        Icon::RateStretch => "tool-rate-stretch",
        Icon::Razor => "tool-razor",
        Icon::Slip => "tool-slip",
        Icon::Slide => "tool-slide",
        Icon::Hand => "tool-hand",
        Icon::Zoom => "tool-zoom",
        Icon::Text => "tool-text",
        Icon::Lock => "lock",
        Icon::Eye => "eye",
        Icon::SyncLock => "sync-lock",
        Icon::Magnet => "snap",
        Icon::Link => "link",
        Icon::Marker => "marker-filled",
        Icon::Play => "play",
        Icon::Pause => "pause",
        Icon::StepBack => "step-back",
        Icon::StepForward => "step-forward",
        Icon::MarkIn => "mark-in",
        Icon::MarkOut => "mark-out",
        Icon::Loop => "loop",
        Icon::SmartInsert => "edit-smart-insert",
        Icon::Append => "edit-append",
        Icon::RippleOverwrite => "edit-ripple-overwrite",
        Icon::PlaceOnTop => "edit-place-on-top",
        Icon::CloseUp => "edit-close-up",
        Icon::SourceTape => "source-tape",
        Icon::RippleDelete => "ripple-delete",
        _ => return None,
    })
}

/// Draw an atlas glyph at 16 points (smaller if the rect is), snapped to whole pixels.
fn draw_atlas(p: &Painter, rect: Rect, icon: Icon, color: Color32) -> bool {
    let (Some(a), Some(name)) = (ATLAS.get(), atlas_name(icon)) else { return false };
    let Some(r) = a.rects.get(name) else { return false };
    // Glyphs are drawn for 16 points; callers pass the inset area of their button.
    let fit = rect.width().min(rect.height());
    let side = if fit >= 12.0 { 16.0 } else { fit };
    let ppp = p.ctx().pixels_per_point();
    let min = rect.center() - vec2(side, side) / 2.0;
    let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
    let uv = Rect::from_min_size(pos2(r[0] / a.size[0], r[1] / a.size[1]), vec2(r[2] / a.size[0], r[3] / a.size[1]));
    p.image(a.tex.id(), Rect::from_min_size(min, vec2(side, side)), uv, color);
    true
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Icon {
    Select,
    TrackSelect,
    Ripple,
    Roll,
    RateStretch,
    Razor,
    Slip,
    Slide,
    Hand,
    Zoom,
    Text,
    Lock,
    Eye,
    EyeOff,
    SyncLock,
    Magnet,
    Link,
    Marker,
    Play,
    Pause,
    StepBack,
    StepForward,
    ToIn,
    ToOut,
    MarkIn,
    MarkOut,
    Loop,
    Insert,
    Overwrite,
    SafeMargins,
    // Cut page edits.
    SmartInsert,
    Append,
    RippleOverwrite,
    PlaceOnTop,
    CloseUp,
    SourceTape,
    RippleDelete,
}

struct G {
    o: Pos2,
    k: f32,
}

impl G {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.o.x + x * self.k, self.o.y + y * self.k)
    }
    fn pts(&self, v: &[(f32, f32)]) -> Vec<Pos2> {
        v.iter().map(|(x, y)| self.p(*x, *y)).collect()
    }
}

pub fn draw(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    if draw_atlas(p, rect, icon, color) {
        return;
    }
    draw_vector(p, rect, icon, color);
}

/// The hand-drawn fallback (and the glyphs the atlas doesn't have).
pub fn draw_vector(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height());
    let k = side / 16.0;
    let g = G { o: pos2(rect.center().x - side / 2.0, rect.center().y - side / 2.0), k };
    let st = Stroke::new((1.3 * k).max(1.0), color);
    let line = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([g.p(a.0, a.1), g.p(b.0, b.1)], st);
    };
    let poly = |v: &[(f32, f32)], closed: bool| {
        let pts = g.pts(v);
        if closed {
            p.add(Shape::closed_line(pts, st));
        } else {
            p.add(Shape::line(pts, st));
        }
    };
    let fill = |v: &[(f32, f32)]| {
        p.add(Shape::convex_polygon(g.pts(v), color, Stroke::NONE));
    };
    let arrow_l = |x: f32, y: f32| {
        fill(&[(x, y), (x + 3.0, y - 2.5), (x + 3.0, y + 2.5)]);
    };
    let arrow_r = |x: f32, y: f32| {
        fill(&[(x, y), (x - 3.0, y - 2.5), (x - 3.0, y + 2.5)]);
    };
    match icon {
        Icon::Select => {
            fill(&[(4.0, 2.0), (4.0, 13.5), (7.0, 10.6), (9.6, 15.2), (11.2, 14.4), (8.7, 9.9), (12.6, 9.7)]);
        }
        Icon::TrackSelect => {
            line((2.5, 3.0), (2.5, 13.0));
            line((4.5, 8.0), (11.0, 8.0));
            arrow_r(10.0, 8.0);
            arrow_r(14.5, 8.0);
        }
        Icon::Ripple => {
            poly(&[(9.0, 2.5), (6.5, 2.5), (6.5, 13.5), (9.0, 13.5)], false);
            line((9.5, 8.0), (14.0, 8.0));
            arrow_r(14.8, 8.0);
            line((1.5, 8.0), (4.5, 8.0));
            arrow_l(1.0, 8.0);
        }
        Icon::Roll => {
            poly(&[(4.0, 2.5), (6.6, 2.5), (6.6, 13.5), (4.0, 13.5)], false);
            poly(&[(12.0, 2.5), (9.4, 2.5), (9.4, 13.5), (12.0, 13.5)], false);
            arrow_l(0.8, 8.0);
            arrow_r(15.2, 8.0);
        }
        Icon::RateStretch => {
            line((2.0, 3.0), (2.0, 13.0));
            line((14.0, 3.0), (14.0, 13.0));
            line((5.0, 8.0), (11.0, 8.0));
            arrow_l(3.5, 8.0);
            arrow_r(12.5, 8.0);
            for x in [5.5, 8.0, 10.5] {
                line((x, 4.5), (x, 5.5));
            }
        }
        Icon::Razor => {
            fill(&[(2.5, 11.0), (11.0, 2.5), (13.5, 5.0), (5.0, 13.5)]);
            let hole = Stroke::new((1.6 * k).max(1.0), Color32::from_black_alpha(200));
            p.line_segment([g.p(6.6, 9.4), g.p(9.4, 6.6)], hole);
        }
        Icon::Slip => {
            poly(&[(1.5, 3.5), (14.5, 3.5), (14.5, 12.5), (1.5, 12.5)], true);
            line((5.5, 8.0), (10.5, 8.0));
            arrow_l(3.5, 8.0);
            arrow_r(12.5, 8.0);
        }
        Icon::Slide => {
            fill(&[(5.5, 4.0), (10.5, 4.0), (10.5, 12.0), (5.5, 12.0)]);
            line((1.0, 4.0), (1.0, 12.0));
            line((15.0, 4.0), (15.0, 12.0));
            arrow_l(1.8, 8.0);
            arrow_r(14.2, 8.0);
        }
        Icon::Hand => {
            poly(&[(4.0, 8.5), (4.0, 12.0), (6.0, 14.5), (11.0, 14.5), (12.5, 11.5), (12.5, 7.0)], false);
            for (x, top) in [(5.5, 5.5), (7.5, 3.0), (9.5, 3.5), (11.5, 5.0)] {
                line((x, top), (x, 9.5));
            }
            line((4.0, 8.5), (2.5, 7.0));
        }
        Icon::Zoom => {
            p.circle_stroke(g.p(6.8, 6.8), 4.3 * k, st);
            p.line_segment([g.p(10.0, 10.0), g.p(14.5, 14.5)], Stroke::new(2.0 * k, color));
        }
        Icon::Text => {
            line((3.0, 3.0), (13.0, 3.0));
            line((8.0, 3.0), (8.0, 14.0));
            line((6.0, 14.0), (10.0, 14.0));
        }
        Icon::Lock => {
            fill(&[(3.5, 7.5), (12.5, 7.5), (12.5, 14.0), (3.5, 14.0)]);
            poly(&[(5.5, 7.5), (5.5, 4.5), (6.5, 3.0), (9.5, 3.0), (10.5, 4.5), (10.5, 7.5)], false);
        }
        Icon::Eye | Icon::EyeOff => {
            poly(&[(1.5, 8.0), (4.0, 5.0), (8.0, 3.8), (12.0, 5.0), (14.5, 8.0), (12.0, 11.0), (8.0, 12.2), (4.0, 11.0)], true);
            p.circle_filled(g.p(8.0, 8.0), 2.2 * k, color);
            if icon == Icon::EyeOff {
                p.line_segment([g.p(2.5, 14.0), g.p(13.5, 2.0)], Stroke::new(1.6 * k, color));
            }
        }
        Icon::SyncLock => {
            poly(&[(2.0, 5.0), (8.0, 5.0), (8.0, 9.5), (2.0, 9.5)], true);
            poly(&[(8.0, 6.5), (14.0, 6.5), (14.0, 11.0), (8.0, 11.0)], true);
            line((5.0, 7.3), (11.0, 8.7));
        }
        Icon::Magnet => {
            let thick = Stroke::new(2.4 * k, color);
            let u = g.pts(&[(4.0, 2.5), (4.0, 9.0), (5.2, 12.0), (8.0, 13.3), (10.8, 12.0), (12.0, 9.0), (12.0, 2.5)]);
            p.add(Shape::line(u, thick));
            p.line_segment([g.p(2.8, 3.5), g.p(5.2, 3.5)], Stroke::new(2.0 * k, Color32::from_black_alpha(160)));
            p.line_segment([g.p(10.8, 3.5), g.p(13.2, 3.5)], Stroke::new(2.0 * k, Color32::from_black_alpha(160)));
        }
        Icon::Link => {
            poly(&[(1.5, 6.0), (7.5, 6.0), (8.5, 8.0), (7.5, 10.0), (1.5, 10.0), (0.8, 8.0)], true);
            poly(&[(8.5, 6.0), (14.5, 6.0), (15.2, 8.0), (14.5, 10.0), (8.5, 10.0), (7.5, 8.0)], true);
        }
        Icon::Marker => {
            fill(&[(4.0, 2.5), (12.0, 2.5), (12.0, 10.0), (8.0, 14.0), (4.0, 10.0)]);
        }
        Icon::Play => fill(&[(4.5, 2.5), (13.5, 8.0), (4.5, 13.5)]),
        Icon::Pause => {
            fill(&[(4.0, 3.0), (7.0, 3.0), (7.0, 13.0), (4.0, 13.0)]);
            fill(&[(9.0, 3.0), (12.0, 3.0), (12.0, 13.0), (9.0, 13.0)]);
        }
        Icon::StepBack => {
            fill(&[(3.0, 3.0), (5.0, 3.0), (5.0, 13.0), (3.0, 13.0)]);
            fill(&[(13.0, 3.0), (6.0, 8.0), (13.0, 13.0)]);
        }
        Icon::StepForward => {
            fill(&[(11.0, 3.0), (13.0, 3.0), (13.0, 13.0), (11.0, 13.0)]);
            fill(&[(3.0, 3.0), (10.0, 8.0), (3.0, 13.0)]);
        }
        Icon::ToIn => {
            poly(&[(4.5, 3.0), (2.5, 3.0), (2.5, 13.0), (4.5, 13.0)], false);
            fill(&[(14.0, 3.0), (6.0, 8.0), (14.0, 13.0)]);
        }
        Icon::ToOut => {
            poly(&[(11.5, 3.0), (13.5, 3.0), (13.5, 13.0), (11.5, 13.0)], false);
            fill(&[(2.0, 3.0), (10.0, 8.0), (2.0, 13.0)]);
        }
        Icon::MarkIn => {
            let s2 = Stroke::new(2.0 * k, color);
            p.add(Shape::line(g.pts(&[(10.5, 2.5), (5.5, 2.5), (5.5, 13.5), (10.5, 13.5)]), s2));
        }
        Icon::MarkOut => {
            let s2 = Stroke::new(2.0 * k, color);
            p.add(Shape::line(g.pts(&[(5.5, 2.5), (10.5, 2.5), (10.5, 13.5), (5.5, 13.5)]), s2));
        }
        Icon::Loop => {
            poly(&[(4.0, 10.0), (2.5, 8.5), (2.5, 6.0), (4.0, 4.5), (12.0, 4.5), (13.5, 6.0), (13.5, 8.0)], false);
            fill(&[(13.5, 10.5), (11.0, 7.5), (16.0, 7.5)]);
            poly(&[(12.0, 11.5), (4.5, 11.5)], false);
        }
        Icon::Insert => {
            poly(&[(1.5, 4.0), (6.0, 4.0), (6.0, 12.0), (1.5, 12.0)], false);
            poly(&[(14.5, 4.0), (10.0, 4.0), (10.0, 12.0), (14.5, 12.0)], false);
            fill(&[(8.0, 9.5), (5.8, 2.5), (10.2, 2.5)]);
            line((8.0, 9.0), (8.0, 14.0));
        }
        Icon::Overwrite => {
            poly(&[(1.5, 6.0), (14.5, 6.0), (14.5, 13.0), (1.5, 13.0)], true);
            fill(&[(8.0, 11.0), (5.5, 2.0), (10.5, 2.0)]);
        }
        Icon::SafeMargins => {
            poly(&[(1.0, 2.5), (15.0, 2.5), (15.0, 13.5), (1.0, 13.5)], true);
            poly(&[(3.5, 4.8), (12.5, 4.8), (12.5, 11.2), (3.5, 11.2)], true);
        }
        // Fallbacks for the Cut page glyphs (the atlas has the real ones).
        Icon::SmartInsert => {
            fill(&[(1.0, 9.0), (6.0, 9.0), (6.0, 14.0), (1.0, 14.0)]);
            fill(&[(10.0, 9.0), (15.0, 9.0), (15.0, 14.0), (10.0, 14.0)]);
            fill(&[(5.0, 4.0), (11.0, 4.0), (8.0, 7.5)]);
            line((8.0, 1.0), (8.0, 4.0));
        }
        Icon::Append => {
            fill(&[(1.0, 6.0), (8.0, 6.0), (8.0, 10.0), (1.0, 10.0)]);
            fill(&[(9.0, 4.5), (12.5, 8.0), (9.0, 11.5)]);
            line((14.5, 2.5), (14.5, 13.5));
        }
        Icon::RippleOverwrite => {
            fill(&[(5.0, 1.0), (11.0, 1.0), (8.0, 4.5)]);
            fill(&[(4.0, 6.0), (12.0, 6.0), (12.0, 11.0), (4.0, 11.0)]);
            arrow_l(0.5, 8.5);
            arrow_r(15.5, 8.5);
            line((1.0, 13.5), (15.0, 13.5));
        }
        Icon::PlaceOnTop => {
            fill(&[(4.0, 2.0), (12.0, 2.0), (12.0, 7.0), (4.0, 7.0)]);
            poly(&[(1.5, 9.5), (14.5, 9.5), (14.5, 13.5), (1.5, 13.5)], true);
        }
        Icon::CloseUp => {
            poly(&[(1.5, 2.5), (14.5, 2.5), (14.5, 13.5), (1.5, 13.5)], true);
            fill(&[(6.0, 6.0), (10.0, 6.0), (10.0, 10.0), (6.0, 10.0)]);
            line((2.0, 3.0), (5.5, 6.5));
            line((14.0, 3.0), (10.5, 6.5));
            line((2.0, 13.0), (5.5, 9.5));
            line((14.0, 13.0), (10.5, 9.5));
        }
        Icon::SourceTape => {
            fill(&[(1.0, 6.0), (5.0, 6.0), (5.0, 11.0), (1.0, 11.0)]);
            fill(&[(6.0, 6.0), (10.0, 6.0), (10.0, 11.0), (6.0, 11.0)]);
            fill(&[(11.0, 6.0), (15.0, 6.0), (15.0, 11.0), (11.0, 11.0)]);
            line((8.5, 2.0), (8.5, 14.0));
        }
        Icon::RippleDelete => {
            fill(&[(1.0, 5.0), (6.0, 5.0), (6.0, 11.0), (1.0, 11.0)]);
            fill(&[(10.0, 5.0), (15.0, 5.0), (15.0, 11.0), (10.0, 11.0)]);
            fill(&[(6.5, 8.0), (9.5, 5.5), (9.5, 10.5)]);
            line((1.0, 13.5), (15.0, 13.5));
        }
    }
}
