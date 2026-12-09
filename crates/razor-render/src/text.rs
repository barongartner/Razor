//! Titles and captions: cosmic-text lays the text out, glyphon draws the glyphs into a layer
//! texture sized to the text block, then GPU passes add the stroke (jump-flood distance field,
//! so corners stay round), the soft shadow (gaussian on the outline) and the background box.
//! Finished layers are cached by content, so a static title costs one textured quad per frame.
//!
//! Units: sizes, strokes, shadow offsets, blur and padding are pixels at 1080p, meaning the
//! short side of the frame is 1080 (1080x1920 reels and 1920x1080 video use the same numbers).
//! Tracking is in thousandths of an em, like Premiere.

use crate::compositor::{Core, L_F1, L_F3, L_NF1};
use crate::gfx::{self, round_size, Scratch};
use glyphon::cosmic_text::Align as CAlign;
use glyphon::{Attrs, Buffer, Cache, Color, ColorMode, Family, FontSystem, Metrics, Resolution, Shaping, Style, SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight};
use razor_core::{Align, Rgba, TextAnim, TextStyle, Time, Title};
use razor_gpu::{wgpu, FRAME_FORMAT};
use std::hash::{Hash, Hasher};

/// Extra font folders loaded next to the system fonts (razor-fonts' list, which
/// razor-templates' measurer loads too).
pub use razor_fonts::FONT_DIRS;

/// How much of the text is showing (typewriter and word-by-word animations).
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Reveal {
    All,
    /// The first n non-space characters.
    Chars(usize),
    /// Words fade in one after another as `p` goes 0 to 1. With `out`, they leave in reading
    /// order as `p` goes 1 to 0.
    Words { p: f32, out: bool },
}

/// One block of text to draw.
#[derive(Clone, Debug)]
pub struct TextReq<'a> {
    pub text: &'a str,
    pub style: &'a TextStyle,
    /// Center of the block, normalized frame coordinates.
    pub position: [f64; 2],
    /// Wrap width as a fraction of the frame width (0 = no wrap).
    pub max_width: f64,
    pub reveal: Reveal,
    /// Word index and its color (caption highlight look).
    pub highlight: Option<(usize, Rgba)>,
}

/// A rendered text layer.
#[derive(Clone, Debug)]
pub struct TextOut {
    pub view: wgpu::TextureView,
    pub tex: [u32; 2],
    /// Where the whole texture sits on the frame, output pixels (x0, y0, x1, y1).
    pub rect: [f64; 4],
    /// The text block (without stroke, shadow or box), output pixels.
    pub block: [f64; 4],
}

/// Animation state of a title at one instant.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Anim {
    pub opacity: f64,
    /// Offset in 1080p pixels.
    pub offset: [f64; 2],
    pub scale: f64,
    pub reveal: Reveal,
}

impl Default for Anim {
    fn default() -> Self {
        Anim { opacity: 1.0, offset: [0.0, 0.0], scale: 1.0, reveal: Reveal::All }
    }
}

fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn ease_out_back(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.70158;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

/// Slide distance in 1080p pixels.
pub const SLIDE_PX: f64 = 140.0;

fn apply(anim: &mut Anim, kind: TextAnim, p: f64, out: bool, chars: usize) {
    if p >= 1.0 {
        return;
    }
    let e = ease_out_cubic(p);
    let away = 1.0 - e;
    let dir = if out { -1.0 } else { 1.0 };
    match kind {
        TextAnim::None => {}
        TextAnim::Fade => anim.opacity *= e,
        TextAnim::SlideUp => {
            anim.offset[1] += dir * away * SLIDE_PX;
            anim.opacity *= e;
        }
        TextAnim::SlideDown => {
            anim.offset[1] -= dir * away * SLIDE_PX;
            anim.opacity *= e;
        }
        TextAnim::SlideLeft => {
            anim.offset[0] += dir * away * SLIDE_PX;
            anim.opacity *= e;
        }
        TextAnim::SlideRight => {
            anim.offset[0] -= dir * away * SLIDE_PX;
            anim.opacity *= e;
        }
        TextAnim::Pop => {
            if out {
                anim.scale *= 0.7 + 0.3 * e;
                anim.opacity *= e;
            } else {
                anim.scale *= 0.5 + 0.5 * ease_out_back(p);
                anim.opacity *= (p / 0.4).clamp(0.0, 1.0);
            }
        }
        TextAnim::Typewriter => {
            let n = (p * chars as f64).ceil() as usize;
            anim.reveal = match anim.reveal {
                Reveal::Chars(m) => Reveal::Chars(m.min(n)),
                _ => Reveal::Chars(n),
            };
        }
        TextAnim::WordByWord => anim.reveal = Reveal::Words { p: p as f32, out },
    }
}

/// Animation of a title at item-local time `local`. The in animation runs over the first
/// `anim_duration`, the out animation over the last.
pub fn title_anim(title: &Title, local: Time, duration: Time) -> Anim {
    let mut a = Anim::default();
    let ad = title.anim_duration.secs().max(1e-6);
    let chars = title.text.chars().filter(|c| !c.is_whitespace()).count();
    let p_in = (local.secs() / ad).clamp(0.0, 1.0);
    let p_out = ((duration - local).secs() / ad).clamp(0.0, 1.0);
    apply(&mut a, title.anim_in, p_in, false, chars);
    apply(&mut a, title.anim_out, p_out, true, chars);
    a
}

/// Scale and offset a block rect (output pixels) for an animation; `unit` is output pixels per
/// 1080p pixel.
pub fn animate_rect(rect: [f64; 4], block: [f64; 4], a: &Anim, unit: f64) -> [f64; 4] {
    let cx = 0.5 * (block[0] + block[2]);
    let cy = 0.5 * (block[1] + block[3]);
    let s = a.scale;
    let dx = a.offset[0] * unit;
    let dy = a.offset[1] * unit;
    [cx + (rect[0] - cx) * s + dx, cy + (rect[1] - cy) * s + dy, cx + (rect[2] - cx) * s + dx, cy + (rect[3] - cy) * s + dy]
}

/// Byte ranges of the words (runs of non-whitespace).
pub fn word_ranges(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in s.char_indices() {
        if c.is_whitespace() {
            if let Some(b) = start.take() {
                out.push((b, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(b) = start {
        out.push((b, s.len()));
    }
    out
}

/// Alpha of word `i` of `n` for a word-by-word reveal.
pub fn word_alpha(i: usize, n: usize, p: f32, out: bool) -> f32 {
    let k = p * n as f32;
    if out { (k - (n - 1 - i) as f32).clamp(0.0, 1.0) } else { (k - i as f32).clamp(0.0, 1.0) }
}

fn color(c: Rgba, alpha: f32) -> Color {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::rgba(q(c.r), q(c.g), q(c.b), q(c.a * alpha))
}

/// Adds Razor's fonts to a font system that already has the system fonts: the extra folders
/// (SF Pro, `RAZOR_FONT_DIRS`), then the bundled Anton and Barlow Condensed. Same faces, same
/// order as razor-templates' measurer (both go through razor-fonts).
pub fn load_razor_fonts(fs: &mut FontSystem) {
    let db = fs.db_mut();
    for d in razor_fonts::extra_dirs() {
        db.load_fonts_dir(d);
    }
    for (_, data) in razor_fonts::BUNDLED {
        db.load_font_data(data.to_vec());
    }
}

struct FontLoader {
    fs: Option<FontSystem>,
    pending: Option<std::thread::JoinHandle<FontSystem>>,
}

impl FontLoader {
    fn start() -> FontLoader {
        let pending = std::thread::Builder::new()
            .name("razor fonts".into())
            .spawn(|| {
                let mut fs = FontSystem::new();
                load_razor_fonts(&mut fs);
                fs
            })
            .ok();
        FontLoader { fs: None, pending }
    }
    fn get(&mut self) -> &mut FontSystem {
        if self.fs.is_none() {
            let fs = self.pending.take().and_then(|h| h.join().ok()).unwrap_or_else(FontSystem::new);
            self.fs = Some(fs);
        }
        self.fs.as_mut().unwrap()
    }
}

struct Cached {
    key: u64,
    tex: Scratch,
    rect: [f64; 4],
    block: [f64; 4],
    last: u64,
    born: u64,
}

pub struct TextEngine {
    fonts: FontLoader,
    swash: SwashCache,
    gcache: Cache,
    atlas: TextAtlas,
    renderers: Vec<(TextRenderer, Viewport)>,
    used: usize,
    buffer: Option<Buffer>,
    cached: Vec<Cached>,
    frame_no: u64,
    p_jfa_init: wgpu::RenderPipeline,
    p_jfa_step: wgpu::RenderPipeline,
    p_stroke: wgpu::RenderPipeline,
    p_blur: wgpu::RenderPipeline,
    p_compose: wgpu::RenderPipeline,
    /// Layers drawn from scratch this frame (cache misses), for stats and tests.
    pub misses: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct TU {
    v: [[f32; 4]; 7],
}

fn rgba(c: Rgba) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

impl TextEngine {
    pub(crate) fn new(core: &Core) -> TextEngine {
        let gpu = &core.gpu;
        let gcache = Cache::new(&gpu.device);
        let atlas = TextAtlas::with_color_mode(&gpu.device, &gpu.queue, &gcache, FRAME_FORMAT, ColorMode::Web);
        let module = gfx::shader(gpu, "razor text", include_str!("shaders/text.wgsl"));
        let l = &core.layouts;
        let mk = |fs: &str, layouts: &[&wgpu::BindGroupLayout], format| {
            gfx::pipeline(gpu, gfx::PipeDesc { label: fs, module: &module, vs: "vs", fs, layouts, format, blend: None, strip: false })
        };
        TextEngine {
            fonts: FontLoader::start(),
            swash: SwashCache::new(),
            gcache,
            atlas,
            renderers: Vec::new(),
            used: 0,
            buffer: None,
            cached: Vec::new(),
            frame_no: 0,
            p_jfa_init: mk("fs_jfa_init", &[&l.ubo, &l.f1], wgpu::TextureFormat::Rg32Float),
            p_jfa_step: mk("fs_jfa_step", &[&l.ubo, &l.nf1], wgpu::TextureFormat::Rg32Float),
            p_stroke: mk("fs_stroke", &[&l.ubo, &l.nf1, &l.f1], FRAME_FORMAT),
            p_blur: mk("fs_blur", &[&l.ubo, &l.f1], FRAME_FORMAT),
            p_compose: mk("fs_compose", &[&l.ubo, &l.f3], FRAME_FORMAT),
            misses: 0,
        }
    }

    /// Block until fonts are loaded (they load on a background thread from startup).
    pub fn font_system(&mut self) -> &mut FontSystem {
        self.fonts.get()
    }

    pub(crate) fn begin_frame(&mut self) {
        self.used = 0;
        self.misses = 0;
    }

    /// The frame being recorded was thrown away: forget layers drawn in it (their GPU work
    /// never ran).
    pub(crate) fn discard_frame(&mut self, core: &mut Core) {
        let now = self.frame_no;
        let mut i = 0;
        while i < self.cached.len() {
            if self.cached[i].born == now {
                let c = self.cached.swap_remove(i);
                core.scratch.put(c.tex);
            } else {
                i += 1;
            }
        }
    }

    pub(crate) fn end_frame(&mut self, core: &mut Core) {
        self.atlas.trim();
        self.frame_no += 1;
        let now = self.frame_no;
        let mut i = 0;
        while i < self.cached.len() {
            if self.cached[i].last + 90 < now {
                let c = self.cached.swap_remove(i);
                core.scratch.put(c.tex);
            } else {
                i += 1;
            }
        }
        while self.cached.len() > 16 {
            let (j, _) = self.cached.iter().enumerate().min_by_key(|(_, c)| c.last).unwrap();
            let c = self.cached.swap_remove(j);
            core.scratch.put(c.tex);
        }
    }

    fn key(req: &TextReq, canvas: [u32; 2]) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        req.text.hash(&mut h);
        let s = req.style;
        s.font.hash(&mut h);
        for v in [s.size, s.tracking, s.line_height, req.position[0], req.position[1], req.max_width] {
            v.to_bits().hash(&mut h);
        }
        s.weight.hash(&mut h);
        s.italic.hash(&mut h);
        s.uppercase.hash(&mut h);
        (s.align as u8).hash(&mut h);
        for c in [Some(s.color), s.stroke.map(|x| x.0), s.shadow.as_ref().map(|x| x.color), s.background.map(|x| x.0)].into_iter().flatten() {
            for v in rgba(c) {
                v.to_bits().hash(&mut h);
            }
        }
        if let Some((_, w)) = s.stroke {
            w.to_bits().hash(&mut h);
        }
        if let Some(sh) = &s.shadow {
            for v in [sh.offset[0], sh.offset[1], sh.blur] {
                v.to_bits().hash(&mut h);
            }
        }
        if let Some((_, p)) = s.background {
            p.to_bits().hash(&mut h);
        }
        match req.reveal {
            Reveal::All => 0u8.hash(&mut h),
            Reveal::Chars(n) => {
                1u8.hash(&mut h);
                n.hash(&mut h);
            }
            Reveal::Words { p, out } => {
                2u8.hash(&mut h);
                ((p * 64.0).round() as i32).hash(&mut h);
                out.hash(&mut h);
            }
        }
        if let Some((i, c)) = req.highlight {
            i.hash(&mut h);
            for v in rgba(c) {
                v.to_bits().hash(&mut h);
            }
        }
        canvas.hash(&mut h);
        h.finish()
    }

    /// Lay the text out in `self.buffer`. Returns the block bounds in buffer coordinates.
    fn layout(&mut self, req: &TextReq, unit: f64, canvas: [f64; 2]) -> Option<[f32; 4]> {
        let s = req.style;
        let text = if s.uppercase { req.text.to_uppercase() } else { req.text.to_string() };
        let font_px = (s.size * unit).max(1.0) as f32;
        let metrics = Metrics::new(font_px, font_px * 1.2 * s.line_height.max(0.1) as f32);
        let fs = self.fonts.get();
        let buffer = self.buffer.get_or_insert_with(|| Buffer::new(fs, metrics));
        buffer.set_metrics(metrics);
        let wrap = if req.max_width > 0.0 { Some((req.max_width * canvas[0]) as f32) } else { None };
        buffer.set_size(wrap, None);
        let family = if s.font.is_empty() { Family::SansSerif } else { Family::Name(&s.font) };
        let base = Attrs::new()
            .family(family)
            .weight(Weight(s.weight))
            .style(if s.italic { Style::Italic } else { Style::Normal })
            .letter_spacing((s.tracking / 1000.0) as f32)
            .color(color(s.color, 1.0));
        let words = word_ranges(&text);
        let mut spans: Vec<(&str, Attrs)> = Vec::new();
        match (req.reveal, req.highlight) {
            (Reveal::All, None) => spans.push((&text, base.clone())),
            (Reveal::Chars(n), hl) => {
                let mut seen = 0;
                let mut cut = text.len();
                for (i, c) in text.char_indices() {
                    if !c.is_whitespace() {
                        if seen == n {
                            cut = i;
                            break;
                        }
                        seen += 1;
                    }
                }
                let _ = hl;
                if cut > 0 {
                    spans.push((&text[..cut], base.clone()));
                }
                if cut < text.len() {
                    spans.push((&text[cut..], base.clone().color(color(s.color, 0.0))));
                }
            }
            (reveal, hl) => {
                let n = words.len();
                let mut at = 0;
                for (i, &(a, b)) in words.iter().enumerate() {
                    if a > at {
                        spans.push((&text[at..a], base.clone()));
                    }
                    let c = match hl {
                        Some((w, c)) if w == i => c,
                        _ => s.color,
                    };
                    let al = match reveal {
                        Reveal::Words { p, out } => word_alpha(i, n, p, out),
                        _ => 1.0,
                    };
                    spans.push((&text[a..b], base.clone().color(color(c, al))));
                    at = b;
                }
                if at < text.len() {
                    spans.push((&text[at..], base.clone()));
                }
            }
        }
        let align = match s.align {
            Align::Left => CAlign::Left,
            Align::Center => CAlign::Center,
            Align::Right => CAlign::Right,
        };
        buffer.set_rich_text(spans, &base, Shaping::Advanced, Some(align));
        buffer.shape_until_scroll(fs, false);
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

    /// Width and height in output pixels of `text` laid out the way `render` lays it out on a
    /// `canvas`-sized frame (the glyph block, without stroke, shadow or box). Template layout
    /// (razor-templates' measurer) has to agree with this.
    pub fn block_size(&mut self, text: &str, style: &TextStyle, max_width: f64, canvas: [u32; 2]) -> Option<[f64; 2]> {
        let cw = [canvas[0] as f64, canvas[1] as f64];
        let unit = cw[0].min(cw[1]) / 1080.0;
        let req = TextReq { text, style, position: [0.5, 0.5], max_width, reveal: Reveal::All, highlight: None };
        let b = self.layout(&req, unit, cw)?;
        Some([(b[2] - b[0]) as f64, (b[3] - b[1]) as f64])
    }

    /// Draw (or fetch from the cache) one text layer for a `canvas`-sized frame.
    pub(crate) fn render(&mut self, core: &mut Core, enc: &mut wgpu::CommandEncoder, req: &TextReq, canvas: [u32; 2]) -> Option<TextOut> {
        let key = Self::key(req, canvas);
        let now = self.frame_no;
        if let Some(c) = self.cached.iter_mut().find(|c| c.key == key) {
            c.last = now;
            return Some(TextOut { view: c.tex.view.clone(), tex: [c.tex.width, c.tex.height], rect: c.rect, block: c.block });
        }
        self.misses += 1;
        let cw = [canvas[0] as f64, canvas[1] as f64];
        let unit = cw[0].min(cw[1]) / 1080.0;
        let block = self.layout(req, unit, cw)?;
        let s = req.style;
        let stroke_px = s.stroke.map(|(_, w)| (w * unit).max(0.0)).unwrap_or(0.0);
        let (sh_off, sh_sigma) = match &s.shadow {
            Some(sh) => ([sh.offset[0] * unit, sh.offset[1] * unit], (sh.blur * unit / 2.0).max(0.0)),
            None => ([0.0, 0.0], 0.0),
        };
        let pad = s.background.map(|(_, p)| (p * unit).max(0.0)).unwrap_or(0.0);
        let sh_extent = if s.shadow.is_some() { sh_off[0].abs().max(sh_off[1].abs()) + 3.0 * sh_sigma + stroke_px } else { 0.0 };
        let m = (stroke_px.max(pad).max(sh_extent) + 3.0).ceil();
        let bw = (block[2] - block[0]) as f64;
        let bh = (block[3] - block[1]) as f64;
        let max_dim = core.gpu.device.limits().max_texture_dimension_2d;
        let w = round_size((bw + 2.0 * m).ceil() as u32).min(max_dim);
        let h = round_size((bh + 2.0 * m).ceil() as u32).min(max_dim);
        let ox = (req.position[0] * cw[0] - (m + bw / 2.0)).round();
        let oy = (req.position[1] * cw[1] - (m + bh / 2.0)).round();
        let left = m as f32 - block[0];
        let top = m as f32 - block[1];

        // Glyphs.
        let g = core.scratch.get(&core.gpu, w, h, FRAME_FORMAT);
        if self.used >= self.renderers.len() {
            let r = TextRenderer::new(&mut self.atlas, &core.gpu.device, wgpu::MultisampleState::default(), None);
            let v = Viewport::new(&core.gpu.device, &self.gcache);
            self.renderers.push((r, v));
        }
        let (renderer, viewport) = &mut self.renderers[self.used];
        self.used += 1;
        viewport.update(&core.gpu.queue, Resolution { width: w, height: h });
        let fs = self.fonts.fs.as_mut().expect("fonts loaded by layout");
        let area = TextArea {
            buffer: self.buffer.as_ref().unwrap(),
            left,
            top,
            scale: 1.0,
            bounds: TextBounds { left: 0, top: 0, right: w as i32, bottom: h as i32 },
            default_color: color(s.color, 1.0),
            custom_glyphs: &[],
        };
        if let Err(e) = renderer.prepare(&core.gpu.device, &core.gpu.queue, fs, &mut self.atlas, viewport, [area], &mut self.swash) {
            eprintln!("razor-render: text prepare failed: {e}");
            core.scratch.put(g);
            return None;
        }
        {
            let mut rp = gfx::begin(enc, &g.view, Some(wgpu::Color::TRANSPARENT));
            if let Err(e) = renderer.render(&self.atlas, viewport, &mut rp) {
                eprintln!("razor-render: text render failed: {e}");
            }
        }

        let tsize = [w as f32, h as f32];
        // Stroke: distance field by jump flooding, then outline alpha.
        let mut outline: Option<Scratch> = None;
        if stroke_px > 0.0 {
            let mut a = core.scratch.get(&core.gpu, w, h, wgpu::TextureFormat::Rg32Float);
            let mut b = core.scratch.get(&core.gpu, w, h, wgpu::TextureFormat::Rg32Float);
            self.fullscreen(core, enc, &self.p_jfa_init, &a.view, &TU::default(), &[(L_F1, &[&g.view])]);
            let mut k = (stroke_px + 2.0).ceil().max(1.0) as u32;
            k = k.next_power_of_two();
            while k >= 1 {
                let mut u = TU::default();
                u.v[0] = [k as f32, tsize[0], tsize[1], 0.0];
                self.fullscreen(core, enc, &self.p_jfa_step, &b.view, &u, &[(L_NF1, &[&a.view])]);
                std::mem::swap(&mut a, &mut b);
                k /= 2;
            }
            let o = core.scratch.get(&core.gpu, w, h, FRAME_FORMAT);
            let mut u = TU::default();
            u.v[0] = [0.0, 0.0, 0.0, stroke_px as f32];
            self.fullscreen(core, enc, &self.p_stroke, &o.view, &u, &[(L_NF1, &[&a.view]), (L_F1, &[&g.view])]);
            core.scratch.put(a);
            core.scratch.put(b);
            outline = Some(o);
        }
        // Shadow: blur the outline (or the glyphs) twice, horizontally then vertically.
        let mut shadow: Option<Scratch> = None;
        if s.shadow.is_some() {
            let src = outline.as_ref().map(|o| o.view.clone()).unwrap_or_else(|| g.view.clone());
            let r = (3.0 * sh_sigma).ceil().min(256.0) as f32;
            let t1 = core.scratch.get(&core.gpu, w, h, FRAME_FORMAT);
            let t2 = core.scratch.get(&core.gpu, w, h, FRAME_FORMAT);
            let mut u = TU::default();
            u.v[0] = [1.0, 0.0, sh_sigma as f32, r];
            self.fullscreen(core, enc, &self.p_blur, &t1.view, &u, &[(L_F1, &[&src])]);
            u.v[0] = [0.0, 1.0, sh_sigma as f32, r];
            self.fullscreen(core, enc, &self.p_blur, &t2.view, &u, &[(L_F1, &[&t1.view])]);
            core.scratch.put(t1);
            shadow = Some(t2);
        }
        // Compose.
        let out = core.scratch.get(&core.gpu, w, h, FRAME_FORMAT);
        let mut u = TU::default();
        u.v[0] = [outline.is_some() as u32 as f32, shadow.is_some() as u32 as f32, s.background.is_some() as u32 as f32, 0.0];
        if let Some((c, _)) = s.stroke {
            u.v[1] = rgba(c);
        }
        if let Some(sh) = &s.shadow {
            u.v[2] = rgba(sh.color);
        }
        u.v[3] = [sh_off[0] as f32, sh_off[1] as f32, tsize[0], tsize[1]];
        let bx = [m - pad, m - pad, m + bw + pad, m + bh + pad];
        u.v[4] = [bx[0] as f32, bx[1] as f32, bx[2] as f32, bx[3] as f32];
        if let Some((c, _)) = s.background {
            u.v[5] = rgba(c);
        }
        u.v[6] = [(pad * 0.6) as f32, 0.0, 0.0, 0.0];
        {
            let ov = outline.as_ref().map(|o| &o.view).unwrap_or(&g.view);
            let sv = shadow.as_ref().map(|o| &o.view).unwrap_or(&g.view);
            self.fullscreen(core, enc, &self.p_compose, &out.view, &u, &[(L_F3, &[&g.view, ov, sv])]);
        }
        core.scratch.put(g);
        if let Some(o) = outline {
            core.scratch.put(o);
        }
        if let Some(o) = shadow {
            core.scratch.put(o);
        }
        let rect = [ox, oy, ox + w as f64, oy + h as f64];
        let blk = [ox + m, oy + m, ox + m + bw, oy + m + bh];
        let res = TextOut { view: out.view.clone(), tex: [w, h], rect, block: blk };
        self.cached.push(Cached { key, tex: out, rect, block: blk, last: now, born: now });
        Some(res)
    }

    fn fullscreen(&self, core: &mut Core, enc: &mut wgpu::CommandEncoder, p: &wgpu::RenderPipeline, target: &wgpu::TextureView, u: &TU, groups: &[(u8, &[&wgpu::TextureView])]) {
        let off = core.ring.push(u);
        let bgs: [Option<wgpu::BindGroup>; 2] = [
            groups.first().map(|(l, v)| core.bind(*l, v)),
            groups.get(1).map(|(l, v)| core.bind(*l, v)),
        ];
        let mut rp = gfx::begin(enc, target, None);
        rp.set_pipeline(p);
        rp.set_bind_group(0, &core.ring.bind, &[off]);
        for (i, bg) in bgs.iter().enumerate() {
            if let Some(bg) = bg {
                rp.set_bind_group(1 + i as u32, bg, &[]);
            }
        }
        rp.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(anim_in: TextAnim, anim_out: TextAnim) -> Title {
        Title {
            text: "HELLO BIG WORLD".into(),
            style: TextStyle::default(),
            position: [0.5, 0.5],
            max_width: 0.9,
            anim_in,
            anim_out,
            anim_duration: Time::from_millis(400),
        }
    }

    #[test]
    fn fade_and_slide_ramp_in_and_out() {
        let d = Time::from_secs(3.0);
        let t = title(TextAnim::Fade, TextAnim::SlideUp);
        assert_eq!(title_anim(&t, Time::ZERO, d).opacity, 0.0);
        let mid = title_anim(&t, Time::from_millis(200), d).opacity;
        assert!(mid > 0.5 && mid < 1.0, "{mid}");
        assert_eq!(title_anim(&t, Time::from_secs(1.0), d), Anim::default());
        // Slide up out: moves up (negative y) and fades.
        let out = title_anim(&t, Time::from_millis(2800), d);
        assert!(out.offset[1] < 0.0 && out.opacity < 1.0, "{out:?}");
        let t = title(TextAnim::SlideUp, TextAnim::None);
        let a = title_anim(&t, Time::from_millis(100), d);
        assert!(a.offset[1] > 0.0, "slide up starts below: {a:?}");
    }

    #[test]
    fn pop_overshoots() {
        let d = Time::from_secs(3.0);
        let t = title(TextAnim::Pop, TextAnim::None);
        assert!((title_anim(&t, Time::ZERO, d).scale - 0.5).abs() < 1e-9);
        let peak = (1..40).map(|i| title_anim(&t, Time::from_millis(i * 10), d).scale).fold(0.0f64, f64::max);
        assert!(peak > 1.0, "pop overshoots: {peak}");
    }

    #[test]
    fn typewriter_and_words_reveal() {
        let d = Time::from_secs(3.0);
        let t = title(TextAnim::Typewriter, TextAnim::None);
        assert_eq!(title_anim(&t, Time::ZERO, d).reveal, Reveal::Chars(0));
        assert_eq!(title_anim(&t, Time::from_millis(200), d).reveal, Reveal::Chars(7));
        assert_eq!(title_anim(&t, Time::from_secs(2.0), d).reveal, Reveal::All);
        assert_eq!(word_alpha(0, 3, 0.0, false), 0.0);
        assert_eq!(word_alpha(0, 3, 0.5, false), 1.0);
        assert_eq!(word_alpha(2, 3, 0.5, false), 0.0);
        assert!((word_alpha(0, 3, 0.9, true) - 0.7).abs() < 1e-5);
        assert_eq!(word_alpha(2, 3, 0.4, true), 1.0);
        assert_eq!(word_alpha(0, 3, 0.4, true), 0.0);
    }

    #[test]
    fn words_split_on_whitespace() {
        assert_eq!(word_ranges("  ab cd\nef "), vec![(2, 4), (5, 7), (8, 10)]);
        assert!(word_ranges("   ").is_empty());
    }

    #[test]
    fn animate_rect_scales_about_the_block_center() {
        let a = Anim { scale: 2.0, offset: [10.0, 0.0], ..Anim::default() };
        let r = animate_rect([0.0, 0.0, 100.0, 50.0], [25.0, 0.0, 75.0, 50.0], &a, 2.0);
        assert_eq!(r, [-30.0, -25.0, 170.0, 75.0]);
    }
}
