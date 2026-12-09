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
use razor_templates::raster::{premul, Img, Raster};
use razor_templates::{images, library, Fields, FieldKind};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MUSTANGS_LOGO: &str = r"C:\Users\Baron\Documents\McKnight Mustangs\Logo.png";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn canvas(aspect: &str, short: u32) -> (u32, u32) {
    let even = |x: f64| ((x / 2.0).round() as u32) * 2;
    let s = short as f64;
    match aspect {
        "9:16" => (short, even(s * 16.0 / 9.0)),
        "1:1" => (short, short),
        "4:5" => (short, even(s * 1.25)),
        _ => (even(s * 16.0 / 9.0), short),
    }
}

/// A small deterministic random stream for backdrops.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    Rgba { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: 1.0 }
}

fn hex(s: &str) -> Rgba {
    Rgba::hex(s).unwrap()
}

/// Stand-in footage: night street bokeh, a rink from the stands, or an app on a desk.
fn backdrop(kind: &str, w: usize, h: usize) -> Img {
    let mut img = Img::new(w, h);
    let short = w.min(h) as f64;
    let mut rng = Lcg(0x5eed ^ (w as u64 * 31 + h as u64));
    match kind {
        "rink" => {
            let (top, bot) = (hex("#dfe7ec"), hex("#b8c7d1"));
            for y in 0..h {
                for x in 0..w {
                    let t = y as f32 / h as f32;
                    img.px[y * w + x] = premul(mix(top, bot, t), 1.0);
                }
            }
            // Boards and glass up top, the yellow kick plate, red and blue lines on the ice.
            let boards = (h as f64 * 0.2) as usize;
            for y in 0..boards {
                for x in 0..w {
                    let t = y as f32 / boards as f32;
                    img.px[y * w + x] = premul(mix(hex("#2a2f38"), hex("#14171c"), t), 1.0);
                }
            }
            let kick = (short * 0.012).max(2.0) as usize;
            for y in boards..(boards + kick).min(h) {
                for x in 0..w {
                    img.px[y * w + x] = premul(hex("#e9c33a"), 1.0);
                }
            }
            let line = |img: &mut Img, cx: f64, half: f64, c: Rgba| {
                for y in boards + kick..h {
                    let skew = (y as f64 - boards as f64) * 0.18;
                    for x in 0..w {
                        let d = (x as f64 - (cx + skew)).abs();
                        if d < half {
                            img.over(x, y, premul(c, 0.75));
                        }
                    }
                }
            };
            line(&mut img, w as f64 * 0.52, short * 0.018, hex("#c8102e"));
            line(&mut img, w as f64 * 0.16, short * 0.018, hex("#1f4fb5"));
            // A faceoff circle.
            let (cx, cy, r) = (w as f64 * 0.78, h as f64 * 0.72, short * 0.22);
            for y in 0..h {
                for x in 0..w {
                    let d = ((x as f64 - cx).powi(2) / 1.0 + ((y as f64 - cy) * 1.9).powi(2)).sqrt();
                    if (d - r).abs() < short * 0.006 {
                        img.over(x, y, premul(hex("#c8102e"), 0.65));
                    }
                }
            }
            img.blur(short / 300.0);
        }
        "studio" => {
            for y in 0..h {
                for x in 0..w {
                    let t = (y as f32 / h as f32) * 0.6 + (x as f32 / w as f32) * 0.4;
                    img.px[y * w + x] = premul(mix(hex("#1a1c22"), hex("#0b0c0f"), t), 1.0);
                }
            }
            // An app window with a sidebar and rows.
            let (x0, y0) = ((w as f64 * 0.12) as usize, (h as f64 * 0.16) as usize);
            let (x1, y1) = ((w as f64 * 0.9) as usize, (h as f64 * 0.86) as usize);
            for y in y0..y1 {
                for x in x0..x1 {
                    let side = x < x0 + (x1 - x0) / 4;
                    img.px[y * w + x] = premul(hex(if side { "#16171b" } else { "#22252b" }), 1.0);
                }
            }
            let row_h = (short * 0.03) as usize;
            let mut y = y0 + row_h * 2;
            while y + row_h < y1 - row_h {
                let len = 0.35 + rng.next() * 0.4;
                let xs = x0 + (x1 - x0) / 4 + row_h * 2;
                let xe = xs + ((x1 - xs - row_h * 2) as f64 * len) as usize;
                for yy in y..y + row_h / 2 {
                    for xx in xs..xe {
                        img.px[yy * w + xx] = premul(hex("#3a3e47"), 1.0);
                    }
                }
                y += row_h * 2;
            }
            img.blur(short / 500.0);
        }
        _ => {
            for y in 0..h {
                for x in 0..w {
                    let t = y as f32 / h as f32;
                    img.px[y * w + x] = premul(mix(hex("#0e1a26"), hex("#2a1c20"), t), 1.0);
                }
            }
            let colors = [hex("#ffb347"), hex("#3fb8af"), hex("#e86a92"), hex("#ffd9a0")];
            for _ in 0..34 {
                let (cx, cy) = (rng.next() * w as f64, rng.next() * h as f64);
                let r = short * (0.03 + rng.next() * 0.07);
                let c = colors[(rng.next() * colors.len() as f64) as usize % colors.len()];
                let a = 0.10 + rng.next() * 0.22;
                let (xa, xb) = ((cx - r).max(0.0) as usize, ((cx + r) as usize).min(w));
                let (ya, yb) = ((cy - r).max(0.0) as usize, ((cy + r) as usize).min(h));
                for y in ya..yb {
                    for x in xa..xb {
                        let d = ((x as f64 - cx).powi(2) + (y as f64 - cy).powi(2)).sqrt() / r;
                        if d < 1.0 {
                            let k = (a * (1.0 - d.powi(6))) as f32;
                            img.over(x, y, premul(c, k));
                        }
                    }
                }
            }
            // A dark street band so light text has something to sit on.
            for y in (h as f64 * 0.62) as usize..h {
                for x in 0..w {
                    let t = ((y as f64 / h as f64 - 0.62) / 0.38) as f32;
                    img.over(x, y, premul(hex("#07090c"), 0.55 * t));
                }
            }
            img.blur(short / 400.0);
        }
    }
    img
}

fn backdrop_for(t: &Template) -> &'static str {
    match t.category.as_str() {
        "sports" | "mustangs" => "rink",
        "app" => "studio",
        _ => "street",
    }
}

/// Field values for a preview: defaults, plus a logo for image fields.
fn preview_fields(t: &Template, stress: bool) -> Fields {
    let mut f = Fields::new();
    for fd in &t.fields {
        if fd.kind == FieldKind::Image && fd.default.is_empty() {
            let logo = if t.category == "mustangs" && Path::new(MUSTANGS_LOGO).is_file() {
                MUSTANGS_LOGO.to_string()
            } else {
                repo().join("assets/brand/mark.png").canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_string()
            };
            f.insert(fd.id.clone(), logo);
        }
        if stress && fd.kind == FieldKind::Text && !fd.default.is_empty() {
            let v = if fd.multiline { fd.default.clone() } else { format!("{} {}", fd.default, fd.default) };
            f.insert(fd.id.clone(), v);
        }
    }
    f
}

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
