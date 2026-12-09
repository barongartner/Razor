//! Renders a thumbnail for every template in the library, plus QA sheets.
//!
//! ```text
//! template-previews [--out DIR] [--qa DIR] [--only id,id] [--short 540] [--stress]
//! ```
//!
//! - `--out`: thumbnails, one `<id>.png` per template at its first `best_for` canvas
//!   (default `assets/templates/previews`).
//! - `--qa`: a sheet per template with all four canvases side by side, plus `All.png` with
//!   every thumbnail, and warnings for text that leaves the frame or the safe area.
//! - `--stress`: QA sheets with every text field doubled, to see long names wrap and shrink.

use razor_core::template::{aspect_of, safe_insets, Content, ResolveCtx, Template};
use razor_core::*;
use razor_templates::fonts::FontMeasure;
use razor_templates::preview::{backdrop, backdrop_for, canvas, preview_fields, repo};
use razor_templates::raster::{Img, Raster};
use razor_templates::{images, library, FieldKind};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// One frame of a template on a canvas, plus warnings about text outside the frame.
fn render(r: &mut Raster, t: &Template, aspect: &str, short: u32, stress: bool, at: Option<f64>) -> (Img, Vec<String>) {
    let (w, h) = canvas(aspect, 1080);
    let mut p = Project::new("preview");
    let seq = p.active_sequence.unwrap();
    let mut st = p.sequence(seq).unwrap().settings.clone();
    st.width = w;
    st.height = h;
    p.set_sequence_settings(seq, st).unwrap();
    let fields = preview_fields(t, stress);
    for fd in t.fields.iter().filter(|f| f.kind == FieldKind::Image) {
        if let Some(path) = fields.get(&fd.id) {
            images::import_image(&mut p, path).unwrap();
        }
    }
    let m = FontMeasure::shared();
    let mut warn = Vec::new();
    if let Err(e) = p.add_template(seq, t, Time::ZERO, None, &fields, None, m) {
        warn.push(format!("{} {aspect}: {e}", t.id));
    }
    // Layout check: titles inside the frame and the safe area.
    let images = |path: &str| p.image_media(path);
    let cx = ResolveCtx { width: w, height: h, duration: t.default_duration(), measure: m, image: &images, span: &|_| None };
    if let Ok(res) = t.resolve(&fields, &cx) {
        let [sl, stp, sr, sb] = safe_insets(aspect_of(w, h));
        let unit = w.min(h) as f64 / 1080.0;
        let (fw, fh) = (w as f64 / unit, h as f64 / unit);
        let layer_roll = |id: &str| t.layer(id).map(|l| l.roll).unwrap_or(false);
        for l in &res.layers {
            if let Content::Title(_) = &l.content {
                if layer_roll(&l.id) {
                    continue;
                }
                let b = l.bounds;
                let bu = [b[0] * fw, b[1] * fh, b[2] * fw, b[3] * fh];
                if b[0] < -0.001 || b[1] < -0.001 || b[2] > 1.001 || b[3] > 1.001 {
                    warn.push(format!("{} {aspect}: {} leaves the frame {bu:.0?}", t.id, l.id));
                } else if bu[0] < sl - 1.0 || bu[1] < stp - 1.0 || bu[2] > fw - sr + 1.0 || bu[3] > fh - sb + 1.0 {
                    warn.push(format!("{} {aspect}: {} is outside the safe area {bu:.0?}", t.id, l.id));
                }
            }
        }
    }
    let time = Time::from_secs(at.or(t.preview_at).unwrap_or(t.duration * 0.6));
    let g = resolve_frame(&p, seq, time).unwrap();
    let (ow, oh) = canvas(aspect, short);
    // Draw at 2x and average down for clean edges.
    let back = backdrop(backdrop_for(t), ow as usize * 2, oh as usize * 2);
    let img = r.render(&p, &g, &back).downscale(ow as usize, oh as usize);
    (img, warn)
}

fn sheet(parts: &[Img], gap: usize, bg: Rgba) -> Img {
    let w = parts.iter().map(|p| p.w).sum::<usize>() + gap * (parts.len() + 1);
    let h = parts.iter().map(|p| p.h).max().unwrap_or(0) + gap * 2;
    let mut s = Img::solid(w, h, bg);
    let mut x = gap;
    for p in parts {
        s.blit(p, x, gap);
        x += p.w + gap;
    }
    s
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let out = arg("--out").map(PathBuf::from).unwrap_or_else(|| repo().join("assets/templates/previews"));
    let qa = arg("--qa").map(PathBuf::from);
    let only: Option<Vec<String>> = arg("--only").map(|s| s.split(',').map(str::to_string).collect());
    let short: u32 = arg("--short").and_then(|s| s.parse().ok()).unwrap_or(540);
    let stress = args.iter().any(|a| a == "--stress");
    let at: Option<f64> = arg("--at").and_then(|s| s.parse().ok());
    for e in razor_templates::library_errors() {
        eprintln!("library: {e}");
    }
    std::fs::create_dir_all(&out).unwrap();
    if let Some(q) = &qa {
        std::fs::create_dir_all(q).unwrap();
    }
    let mut r = Raster::new();
    let mut thumbs = Vec::new();
    let mut warnings = Vec::new();
    let mut by_id: BTreeMap<String, ()> = BTreeMap::new();
    for t in library() {
        if let Some(o) = &only {
            if !o.contains(&t.id) {
                continue;
            }
        }
        by_id.insert(t.id.clone(), ());
        let main = t.best_for.first().map(String::as_str).unwrap_or("16:9");
        if !stress {
            let (img, w) = render(&mut r, t, main, short, false, at);
            warnings.extend(w);
            img.save_png(&out.join(format!("{}.png", t.id))).unwrap();
            println!("{} ({main})", t.id);
            thumbs.push(img);
        }
        if let Some(q) = &qa {
            let mut parts = Vec::new();
            for a in ["16:9", "9:16", "1:1", "4:5"] {
                let (img, w) = render(&mut r, t, a, 360, stress, at);
                warnings.extend(w);
                parts.push(img);
            }
            let name = if stress { format!("{} Stress.png", t.id) } else { format!("{}.png", t.id) };
            sheet(&parts, 12, Rgba::rgb(0.06, 0.06, 0.07)).save_png(&q.join(name)).unwrap();
        }
    }
    if let (Some(q), false) = (&qa, thumbs.is_empty()) {
        // Every thumbnail at 240 px short side, in rows of 6.
        let small: Vec<Img> = thumbs
            .iter()
            .map(|i| {
                let k = 240.0 / i.w.min(i.h) as f64;
                i.downscale((i.w as f64 * k) as usize, (i.h as f64 * k) as usize)
            })
            .collect();
        let rows: Vec<Img> = small.chunks(6).map(|c| sheet(c, 10, Rgba::rgb(0.06, 0.06, 0.07))).collect();
        let w = rows.iter().map(|r| r.w).max().unwrap();
        let h: usize = rows.iter().map(|r| r.h).sum();
        let mut all = Img::solid(w, h, Rgba::rgb(0.06, 0.06, 0.07));
        let mut y = 0;
        for row in &rows {
            all.blit(row, 0, y);
            y += row.h;
        }
        all.save_png(&q.join("All.png")).unwrap();
    }
    for w in &warnings {
        println!("warning: {w}");
    }
    println!("{} templates, {} warnings", by_id.len(), warnings.len());
}
