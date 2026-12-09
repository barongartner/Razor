//! Fonts and text measuring. Text is laid out exactly the way the renderer does it (cosmic-text,
//! font px = size x unit, line height = px x 1.2 x line height, glyph advances across, line
//! boxes down), so templates placed with these sizes land where the renderer draws them.
//!
//! Fonts loaded, in order: the system fonts, SF Pro from `F:\Space\SF Pro Fonts` when that
//! folder exists (Apple's license: local use only, never bundled), the folders in
//! `RAZOR_FONT_DIRS` (`;` separated), and the open-licensed fonts bundled from `assets/fonts`
//! (Anton and Barlow Condensed, SIL OFL), which the McKnight Mustangs templates use.

use cosmic_text::{Align as CAlign, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, Style, Weight};
use razor_core::template::{TextBox, TextMeasure};
use razor_core::{Align, TextStyle};
use std::sync::{Mutex, OnceLock};

/// Folders searched for extra fonts (the renderer's list).
pub const FONT_DIRS: &[&str] = &[r"F:\Space\SF Pro Fonts"];

/// Fonts shipped with Razor (SIL Open Font License, see `assets/fonts/OFL.txt`).
pub const BUNDLED: &[(&str, &[u8])] = &[
    ("Anton-Regular.ttf", include_bytes!("../../../assets/fonts/Anton-Regular.ttf")),
    ("BarlowCondensed-Medium.ttf", include_bytes!("../../../assets/fonts/BarlowCondensed-Medium.ttf")),
    ("BarlowCondensed-SemiBold.ttf", include_bytes!("../../../assets/fonts/BarlowCondensed-SemiBold.ttf")),
    ("BarlowCondensed-Bold.ttf", include_bytes!("../../../assets/fonts/BarlowCondensed-Bold.ttf")),
    ("BarlowCondensed-ExtraBold.ttf", include_bytes!("../../../assets/fonts/BarlowCondensed-ExtraBold.ttf")),
];

/// A font system with every font Razor's templates use.
pub fn font_system() -> FontSystem {
    let mut fs = FontSystem::new();
    let db = fs.db_mut();
    for d in FONT_DIRS {
        if std::path::Path::new(d).is_dir() {
            db.load_fonts_dir(d);
        }
    }
    if let Ok(extra) = std::env::var("RAZOR_FONT_DIRS") {
        for d in extra.split(';').filter(|s| !s.is_empty()) {
            db.load_fonts_dir(d);
        }
    }
    for (_, data) in BUNDLED {
        db.load_font_data(data.to_vec());
    }
    fs
}

/// Whether a family is installed (exact family name, any weight).
pub fn has_family(fs: &FontSystem, family: &str) -> bool {
    fs.db().faces().any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(family)))
}

fn color(c: razor_core::Rgba, alpha: f32) -> Color {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::rgba(q(c.r), q(c.g), q(c.b), q(c.a * alpha))
}

/// Per-word or per-character alpha for reveals: (byte range, alpha). Empty: everything shows.
pub type Reveal = Vec<(std::ops::Range<usize>, f32)>;

/// Lay `text` out the way the renderer does. `unit` is output pixels per design unit; `wrap`
/// is the wrap width in output pixels. Returns the buffer and the text actually laid out
/// (uppercased when the style says so).
pub fn layout(fs: &mut FontSystem, text: &str, style: &TextStyle, unit: f64, wrap: Option<f64>, reveal: &Reveal) -> (Buffer, String) {
    let text = if style.uppercase { text.to_uppercase() } else { text.to_string() };
    let font_px = (style.size * unit).max(1.0) as f32;
    let metrics = Metrics::new(font_px, font_px * 1.2 * style.line_height.max(0.1) as f32);
    let mut buffer = Buffer::new(fs, metrics);
    buffer.set_size(wrap.map(|w| w as f32), None);
    let family = if style.font.is_empty() { Family::SansSerif } else { Family::Name(&style.font) };
    let opaque = razor_core::Rgba { a: 1.0, ..style.color };
    let base = Attrs::new()
        .family(family)
        .weight(Weight(style.weight))
        .style(if style.italic { Style::Italic } else { Style::Normal })
        .letter_spacing((style.tracking / 1000.0) as f32)
        // Opaque: glyph alpha only carries the reveal (fill alpha is applied when drawing).
        .color(color(opaque, 1.0));
    let align = match style.align {
        Align::Left => CAlign::Left,
        Align::Center => CAlign::Center,
        Align::Right => CAlign::Right,
    };
    if reveal.is_empty() {
        buffer.set_rich_text([(text.as_str(), base.clone())], &base, Shaping::Advanced, Some(align));
    } else {
        let mut spans: Vec<(&str, Attrs)> = Vec::new();
        let mut at = 0;
        for (r, a) in reveal {
            if r.start > at {
                spans.push((&text[at..r.start], base.clone()));
            }
            spans.push((&text[r.clone()], base.clone().color(color(opaque, *a))));
            at = r.end;
        }
        if at < text.len() {
            spans.push((&text[at..], base.clone()));
        }
        buffer.set_rich_text(spans, &base, Shaping::Advanced, Some(align));
    }
    buffer.shape_until_scroll(fs, false);
    (buffer, text)
}

/// Block bounds the renderer centers on the title position: `[x0, y0, x1, y1]` in buffer
/// pixels. None for text with no glyphs.
pub fn block_bounds(buffer: &Buffer) -> Option<[f32; 4]> {
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let mut any = false;
    for run in buffer.layout_runs() {
        for g in run.glyphs {
            b[0] = b[0].min(g.x);
            b[2] = b[2].max(g.x + g.w);
            any = true;
        }
        if !run.glyphs.is_empty() {
            b[1] = b[1].min(run.line_top);
            b[3] = b[3].max(run.line_top + run.line_height);
        }
    }
    (any && b[2] > b[0]).then_some(b)
}

/// Cap height of a glyph's font in pixels.
fn cap_px(fs: &mut FontSystem, g: &cosmic_text::LayoutGlyph) -> f32 {
    match fs.get_font(g.font_id, g.font_weight) {
        Some(f) => {
            let m = f.metrics();
            let upem = m.units_per_em.max(1) as f32;
            m.cap_height.filter(|c| *c > 0.0).unwrap_or(0.7 * upem) / upem * g.font_size
        }
        None => 0.7 * g.font_size,
    }
}

/// Measure text in design units (`unit` 1).
pub fn measure_with(fs: &mut FontSystem, text: &str, style: &TextStyle, wrap: Option<f64>) -> TextBox {
    let (buffer, _) = layout(fs, text, style, 1.0, wrap, &Vec::new());
    let Some(b) = block_bounds(&buffer) else {
        return TextBox { block: [0.0, 0.0], caps: [0.0; 4], lines: 0 };
    };
    let mut first: Option<(f32, f32)> = None;
    let mut last_base = 0.0f32;
    let mut lines = 0;
    for run in buffer.layout_runs() {
        let Some(g) = run.glyphs.first() else { continue };
        lines += 1;
        if first.is_none() {
            first = Some((run.line_y, cap_px(fs, g)));
        }
        last_base = run.line_y;
    }
    let (base0, cap) = first.unwrap_or((0.0, 0.0));
    let (bw, bh) = ((b[2] - b[0]) as f64, (b[3] - b[1]) as f64);
    TextBox { block: [bw, bh], caps: [0.0, (base0 - cap - b[1]) as f64, bw, (last_base - b[1]) as f64], lines }
}

/// `TextMeasure` backed by real fonts. Cheap to share: one font system behind a lock.
pub struct FontMeasure {
    fs: Mutex<FontSystem>,
}

impl FontMeasure {
    pub fn new() -> FontMeasure {
        FontMeasure { fs: Mutex::new(font_system()) }
    }
    /// The process-wide measurer (fonts load on first use, about a second).
    pub fn shared() -> &'static FontMeasure {
        static M: OnceLock<FontMeasure> = OnceLock::new();
        M.get_or_init(FontMeasure::new)
    }
    pub fn with<R>(&self, f: impl FnOnce(&mut FontSystem) -> R) -> R {
        let mut g = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }
}

impl Default for FontMeasure {
    fn default() -> Self {
        FontMeasure::new()
    }
}

impl TextMeasure for FontMeasure {
    fn measure(&self, text: &str, style: &TextStyle, wrap: Option<f64>) -> TextBox {
        self.with(|fs| measure_with(fs, text, style, wrap))
    }
}
