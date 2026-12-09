//! The UI icon atlas: `assets/icons` (Design.md, Icons). White glyphs drawn on a 16 x 16 grid,
//! tinted at draw time. The shell, the timeline, the panels and the menus all draw from here, so
//! there's one set of icons in the app. New glyphs are SVGs in `assets/icons/svg`, rendered into
//! the atlas by `bash assets/build-assets.sh`.

use eframe::egui::{self, pos2, vec2, Color32, Painter, Rect};
use std::collections::HashMap;
use std::sync::Arc;

struct Atlas {
    tex: egui::TextureHandle,
    /// Atlas size in 1x pixels.
    size: [f32; 2],
    rects: HashMap<String, [f32; 4]>,
}

/// The atlas and the egui context its texture lives in. After a GPU device recreation the app
/// runs on a new context (wire/recover.rs), which gets its own upload.
static ATLAS: parking_lot::Mutex<Option<(egui::Context, Option<Arc<Atlas>>)>> = parking_lot::Mutex::new(None);

const PNG: &[u8] = include_bytes!("../../../assets/icons/atlas@2x.png");
const JSON: &str = include_str!("../../../assets/icons/atlas.json");

/// Glyph rects from atlas.json, in 1x pixels.
fn parse_rects(json: &str) -> HashMap<String, [f32; 4]> {
    let mut rects = HashMap::new();
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return rects };
    if let Some(m) = v.get("icons").and_then(|m| m.as_object()) {
        for (k, r) in m {
            if let Some(a) = r.as_array().filter(|a| a.len() == 4) {
                let f = |i: usize| a[i].as_f64().unwrap_or(0.0) as f32;
                rects.insert(k.clone(), [f(0), f(1), f(2), f(3)]);
            }
        }
    }
    rects
}

fn atlas(ctx: &egui::Context) -> Option<Arc<Atlas>> {
    let mut g = ATLAS.lock();
    if let Some((c, a)) = g.as_ref() {
        if c == ctx {
            return a.clone();
        }
    }
    let a = (|| {
        let img = eframe::icon_data::from_png_bytes(PNG).ok()?;
        let rects = parse_rects(JSON);
        if rects.is_empty() {
            return None;
        }
        // The @2x sheet stays sharp at 100% and 200% scaling.
        let size = [img.width as f32 / 2.0, img.height as f32 / 2.0];
        let color = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.rgba);
        let tex = ctx.load_texture("razor-icon-atlas", color, egui::TextureOptions::LINEAR);
        Some(Arc::new(Atlas { tex, size, rects }))
    })();
    *g = Some((ctx.clone(), a.clone()));
    a
}

/// Upload the atlas at startup. Returns false if it couldn't be decoded (no icons get drawn).
pub fn load_atlas(ctx: &egui::Context) -> bool {
    atlas(ctx).is_some()
}

/// Draw the glyph `name` centered in `rect` in `tint`, snapped to whole pixels. Glyphs are drawn
/// at their native 16 points whenever the rect is at least 10 points (the 16 cell carries its own
/// padding, so it can overhang a small hit rect), at 32 in rects that big, and shrunk only for
/// rects under 10. Returns false if the atlas or the glyph is missing.
pub fn draw(p: &Painter, rect: Rect, name: &str, tint: Color32) -> bool {
    let Some(a) = atlas(p.ctx()) else { return false };
    let Some(r) = a.rects.get(name) else { return false };
    let fit = rect.width().min(rect.height());
    let side = if fit >= 32.0 {
        32.0
    } else if fit >= 10.0 {
        16.0
    } else {
        fit
    };
    let ppp = p.ctx().pixels_per_point();
    let min = rect.center() - vec2(side, side) / 2.0;
    let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
    let uv = Rect::from_min_size(pos2(r[0] / a.size[0], r[1] / a.size[1]), vec2(r[2] / a.size[0], r[3] / a.size[1]));
    p.image(a.tex.id(), Rect::from_min_size(min, vec2(side, side)), uv, tint);
    true
}

/// The glyph `name` as a 16 point egui image, for widgets that take one
/// (`Button::image_and_text`, `Ui::menu_image_text_button`). Blank if the glyph is missing.
pub fn image(ctx: &egui::Context, name: &str, tint: Color32) -> egui::Image<'static> {
    match atlas(ctx).and_then(|a| a.rects.get(name).copied().map(|r| (a, r))) {
        Some((a, r)) => {
            let uv = Rect::from_min_size(pos2(r[0] / a.size[0], r[1] / a.size[1]), vec2(r[2] / a.size[0], r[3] / a.size[1]));
            egui::Image::from_texture((a.tex.id(), vec2(16.0, 16.0))).uv(uv).tint(tint)
        }
        None => egui::Image::from_texture((egui::TextureId::default(), vec2(16.0, 16.0))).tint(Color32::TRANSPARENT),
    }
}

/// True if the atlas has a glyph called `name` (tests check every icon the app names).
#[cfg(test)]
pub fn has(name: &str) -> bool {
    parse_rects(JSON).contains_key(name)
}
