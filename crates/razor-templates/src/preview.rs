//! What the `template-previews` thumbnails are drawn with: the canvas sizes, the stand-in
//! footage behind each shelf (night street, rink, app on a desk) and the preview field values.
//! Shared with razor-render's template test, which draws the same frames on the GPU and
//! compares them with the thumbnails.

use crate::raster::{premul, Img};
use crate::{FieldKind, Fields};
use razor_core::template::Template;
use razor_core::Rgba;
use std::path::{Path, PathBuf};

pub const MUSTANGS_LOGO: &str = r"C:\Users\Baron\Documents\McKnight Mustangs\Logo.png";

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn canvas(aspect: &str, short: u32) -> (u32, u32) {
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
pub fn backdrop(kind: &str, w: usize, h: usize) -> Img {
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

pub fn backdrop_for(t: &Template) -> &'static str {
    match t.category.as_str() {
        "sports" | "mustangs" => "rink",
        "app" => "studio",
        _ => "street",
    }
}

/// Field values for a preview: defaults, plus a logo for image fields.
pub fn preview_fields(t: &Template, stress: bool) -> Fields {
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
