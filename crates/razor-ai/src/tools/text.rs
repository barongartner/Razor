//! Titles, shapes and captions.

use super::media::{timeline_words, TlWord};
use super::*;

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AnimArg {
    None,
    Fade,
    SlideUp,
    SlideDown,
    SlideLeft,
    SlideRight,
    Pop,
    Typewriter,
    WordByWord,
}

impl AnimArg {
    fn core(self) -> TextAnim {
        match self {
            AnimArg::None => TextAnim::None,
            AnimArg::Fade => TextAnim::Fade,
            AnimArg::SlideUp => TextAnim::SlideUp,
            AnimArg::SlideDown => TextAnim::SlideDown,
            AnimArg::SlideLeft => TextAnim::SlideLeft,
            AnimArg::SlideRight => TextAnim::SlideRight,
            AnimArg::Pop => TextAnim::Pop,
            AnimArg::Typewriter => TextAnim::Typewriter,
            AnimArg::WordByWord => TextAnim::WordByWord,
        }
    }
}

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AlignText {
    Left,
    Center,
    Right,
}

/// Style fields shared by add_title and edit_title. All optional.
#[derive(Deserialize, JsonSchema, Default, Clone)]
pub(crate) struct Style {
    /// Font family, e.g. "SF Pro Display" (default), "SF Pro Rounded".
    #[serde(default)]
    font: Option<String>,
    /// Size in pixels at 1080 px frame height. Default 96.
    #[serde(default)]
    size: Option<f64>,
    /// 100 to 900. Default 700.
    #[serde(default)]
    weight: Option<u16>,
    #[serde(default)]
    italic: Option<bool>,
    /// Text color "#rrggbb". Default white.
    #[serde(default)]
    color: Option<String>,
    /// Outline color; width from stroke_width (default 4 px).
    #[serde(default)]
    stroke: Option<String>,
    #[serde(default)]
    stroke_width: Option<f64>,
    /// Box behind the text, "#rrggbbaa" for see-through.
    #[serde(default)]
    background: Option<String>,
    /// Padding around the text inside the box, px. Default 24.
    #[serde(default)]
    background_padding: Option<f64>,
    /// Soft drop shadow.
    #[serde(default)]
    shadow: Option<bool>,
    #[serde(default)]
    align: Option<AlignText>,
    #[serde(default)]
    uppercase: Option<bool>,
    /// Text block center [x, y] in 0..1 frame coordinates. Default [0.5, 0.5].
    #[serde(default)]
    position: Option<[f64; 2]>,
    /// Wrap width as a fraction of frame width. Default 0.9.
    #[serde(default)]
    max_width: Option<f64>,
    /// In animation: none, fade (default), slide_up, slide_down, slide_left, slide_right, pop, typewriter, word_by_word.
    #[serde(default)]
    anim_in: Option<AnimArg>,
    /// Out animation. Default fade.
    #[serde(default)]
    anim_out: Option<AnimArg>,
    /// Seconds each animation takes. Default 0.4.
    #[serde(default)]
    anim_duration: Option<f64>,
}

impl Style {
    fn apply(&self, t: &mut Title) -> Result<(), String> {
        let st = &mut t.style;
        if let Some(f) = &self.font {
            st.font = f.clone();
        }
        if let Some(s) = self.size {
            if !(4.0..=2000.0).contains(&s) {
                return Err("size must be 4 to 2000 px".into());
            }
            st.size = s;
        }
        if let Some(w) = self.weight {
            st.weight = w.clamp(100, 900);
        }
        if let Some(i) = self.italic {
            st.italic = i;
        }
        if let Some(c) = &self.color {
            st.color = color(c)?;
        }
        if let Some(c) = &self.stroke {
            st.stroke = if c.is_empty() || c == "none" { None } else { Some((color(c)?, self.stroke_width.unwrap_or(4.0))) };
        } else if let (Some(w), Some((c, _))) = (self.stroke_width, st.stroke) {
            st.stroke = Some((c, w));
        }
        if let Some(c) = &self.background {
            st.background = if c.is_empty() || c == "none" { None } else { Some((color(c)?, self.background_padding.unwrap_or(24.0))) };
        } else if let (Some(pad), Some((c, _))) = (self.background_padding, st.background) {
            st.background = Some((c, pad));
        }
        if let Some(s) = self.shadow {
            st.shadow = s.then(|| Shadow { color: Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.6 }, offset: [0.0, 4.0], blur: 12.0 });
        }
        if let Some(a) = self.align {
            st.align = match a {
                AlignText::Left => Align::Left,
                AlignText::Center => Align::Center,
                AlignText::Right => Align::Right,
            };
        }
        if let Some(u) = self.uppercase {
            st.uppercase = u;
        }
        if let Some(p) = self.position {
            t.position = p;
        }
        if let Some(w) = self.max_width {
            t.max_width = w.clamp(0.05, 1.0);
        }
        if let Some(a) = self.anim_in {
            t.anim_in = a.core();
        }
        if let Some(a) = self.anim_out {
            t.anim_out = a.core();
        }
        if let Some(d) = self.anim_duration {
            t.anim_duration = Time::from_secs(d.clamp(0.0, 10.0));
        }
        Ok(())
    }
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct AddTitle {
    /// The words. Use \n for a line break.
    text: String,
    /// Timeline start, seconds.
    start: f64,
    /// Seconds on screen. Default 3.
    #[serde(default)]
    duration: Option<f64>,
    /// Video track name or id. Default: lowest free track above V1.
    #[serde(default)]
    track: Option<String>,
    #[serde(flatten)]
    style: Style,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct EditTitle {
    /// The title item.
    item: String,
    /// New text.
    #[serde(default)]
    text: Option<String>,
    #[serde(flatten)]
    style: Style,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShapeArg {
    Rect,
    Ellipse,
    Line,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddShape {
    /// rect, ellipse or line.
    shape: ShapeArg,
    /// [x, y, w, h] in 0..1 frame coordinates.
    rect: [f64; 4],
    /// Fill color "#rrggbb" or "#rrggbbaa". Default white for rect/ellipse.
    #[serde(default)]
    fill: Option<String>,
    /// Outline color.
    #[serde(default)]
    stroke: Option<String>,
    /// Outline width in px at 1080 px height. Default 6.
    #[serde(default)]
    stroke_width: Option<f64>,
    /// Rounded corners for rect, px.
    #[serde(default)]
    corner_radius: Option<f64>,
    /// Timeline start, seconds.
    start: f64,
    /// Seconds on screen. Default 3.
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    track: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LookArg {
    Subtitle,
    Highlight,
    WordPop,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddCaptions {
    /// Caption only these items' speech. Default: everything audible with a transcript.
    #[serde(default)]
    items: Option<Vec<String>>,
    /// Only words from this timeline time on.
    #[serde(default)]
    start: Option<f64>,
    /// Only words before this timeline time.
    #[serde(default)]
    end: Option<f64>,
    /// subtitle (default), highlight or word_pop.
    #[serde(default)]
    look: Option<LookArg>,
    /// Most words per cue. Default: subtitle 7, highlight 4, word_pop 1.
    #[serde(default)]
    max_words: Option<usize>,
    /// Most characters per cue. Default: subtitle 36, highlight 18.
    #[serde(default)]
    max_chars: Option<usize>,
    /// Center of the caption block [x, y], 0..1. Default lower third.
    #[serde(default)]
    position: Option<[f64; 2]>,
    /// Text size in px at 1080 px frame height. Default depends on look and canvas.
    #[serde(default)]
    size: Option<f64>,
    /// Text color. Default white.
    #[serde(default)]
    color: Option<String>,
    /// Current-word color for highlight. Default "#ffd60a".
    #[serde(default)]
    highlight_color: Option<String>,
    #[serde(default)]
    font: Option<String>,
    /// Default true for highlight and word_pop.
    #[serde(default)]
    uppercase: Option<bool>,
    /// Caption track name. Default "Captions".
    #[serde(default)]
    name: Option<String>,
    /// Draw into the picture (true, default) or sidecar only.
    #[serde(default)]
    burn_in: Option<bool>,
    #[serde(default)]
    sequence: Option<String>,
}

impl LookArg {
    pub(crate) fn core(self) -> CaptionLook {
        match self {
            LookArg::Subtitle => CaptionLook::Subtitle,
            LookArg::Highlight => CaptionLook::Highlight,
            LookArg::WordPop => CaptionLook::WordPop,
        }
    }
}

/// A caption look's defaults: cue size, text style, highlight color and position.
pub(crate) struct LookPreset {
    pub max_words: usize,
    pub max_chars: usize,
    pub style: TextStyle,
    pub highlight: Option<Rgba>,
    pub position: [f64; 2],
}

pub(crate) fn look_preset(look: LookArg, vertical: bool) -> LookPreset {
    let (max_words, max_chars, size) = match (look, vertical) {
        (LookArg::Subtitle, true) => (7, 32, 40.0),
        (LookArg::Subtitle, false) => (8, 42, 48.0),
        (LookArg::Highlight, true) => (4, 18, 56.0),
        (LookArg::Highlight, false) => (5, 24, 64.0),
        (LookArg::WordPop, true) => (1, 40, 80.0),
        (LookArg::WordPop, false) => (1, 40, 90.0),
    };
    let mut style = TextStyle { size, ..TextStyle::default() };
    match look {
        LookArg::Subtitle => {
            style.weight = 600;
            style.background = Some((Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.6 }, 12.0));
        }
        LookArg::Highlight | LookArg::WordPop => {
            style.weight = 800;
            style.stroke = Some((Rgba::BLACK, 6.0));
            style.uppercase = true;
        }
    }
    let highlight = if look == LookArg::Highlight { Rgba::hex("#ffd60a") } else { None };
    let position = if vertical { [0.5, 0.72] } else { [0.5, 0.86] };
    LookPreset { max_words, max_chars, style, highlight, position }
}

fn title_item(p: &Project, text: &str, start: Time, dur: Time, title: Title) -> Item {
    let name: String = text.lines().next().unwrap_or("").chars().take(40).collect();
    Item {
        id: p.alloc(),
        name: if name.is_empty() { "Title".into() } else { name },
        start,
        duration: dur,
        kind: ItemKind::Title(title),
        effects: p.intrinsic_effects(true, false),
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: Vec::new(),
    }
}

/// Lowest unlocked video track above V1 with nothing in `r`; a new track on top otherwise.
pub(crate) fn free_video_track(p: &mut Project, seq: SequenceId, r: TimeRange) -> Result<TrackId, String> {
    let s = p.seq(seq).map_err(e2s)?;
    for t in s.video_tracks.iter().skip(1) {
        if !t.locked && !t.items.iter().any(|i| i.range().overlaps(r)) {
            return Ok(t.id);
        }
    }
    p.add_track(seq, TrackKind::Video, None).map_err(e2s)
}

pub(crate) fn add_title(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddTitle = parse("add_title", args)?;
    if a.text.trim().is_empty() {
        return Err("text is empty".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let start = at(p, seq, a.start)?;
        let dur = length(p, seq, a.duration.unwrap_or(3.0))?;
        let mut title = Title {
            text: a.text.replace("\\n", "\n"),
            style: TextStyle::default(),
            position: [0.5, 0.5],
            max_width: 0.9,
            anim_in: TextAnim::Fade,
            anim_out: TextAnim::Fade,
            anim_duration: Time::from_millis(400),
        };
        a.style.apply(&mut title)?;
        let track = match &a.track {
            Some(t) => track_ref(p, seq, t, true)?,
            None => free_video_track(p, seq, TimeRange::at(start, dur))?,
        };
        let item = title_item(p, &a.text, start, dur, title);
        let id = p.place_item(seq, track, item, PlaceMode::Overwrite).map_err(e2s)?;
        Ok(Done::new(seq, format!("title \"{}\" at {:.2}s", a.text.chars().take(40).collect::<String>(), start.secs())).touch([id]).with("new", json!(id.to_string())))
    }))
}

pub(crate) fn edit_title(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: EditTitle = parse("edit_title", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let mut title = match &p.seq(seq).map_err(e2s)?.item(id).unwrap().kind {
            ItemKind::Title(t) => t.clone(),
            _ => return Err(format!("{id} is not a title")),
        };
        if let Some(t) = &a.text {
            title.text = t.replace("\\n", "\n");
        }
        a.style.apply(&mut title)?;
        let new_name: Option<String> = a.text.as_ref().map(|t| t.lines().next().unwrap_or("").chars().take(40).collect());
        p.update_item(seq, id, |it| {
            it.kind = ItemKind::Title(title);
            if let Some(n) = new_name {
                it.name = n;
            }
        })
        .map_err(e2s)?;
        Ok(Done::new(seq, format!("edited title {id}")).touch([id]))
    }))
}

fn check_rect(r: [f64; 4], line: bool) -> Result<(), String> {
    if r.iter().any(|x| !x.is_finite() || x.abs() > 4.0) {
        return Err("rect must be [x, y, w, h] in 0..1 frame coordinates".into());
    }
    if !line && (r[2] <= 0.0 || r[3] <= 0.0) {
        return Err("rect width and height must be above 0".into());
    }
    if line && r[2] == 0.0 && r[3] == 0.0 {
        return Err("a line needs a length (w or h not 0)".into());
    }
    Ok(())
}

fn check_width(w: Option<f64>) -> Result<(), String> {
    match w {
        Some(w) if !(w > 0.0 && w <= 200.0) => Err("stroke_width must be above 0 and at most 200 px".into()),
        _ => Ok(()),
    }
}

pub(crate) fn add_shape(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddShape = parse("add_shape", args)?;
    check_rect(a.rect, a.shape == ShapeArg::Line)?;
    check_width(a.stroke_width)?;
    if a.corner_radius.map(|r| !(r >= 0.0 && r <= 2000.0)).unwrap_or(false) {
        return Err("corner_radius must be 0 to 2000 px".into());
    }
    if a.corner_radius.is_some() && a.shape != ShapeArg::Rect {
        return Err("corner_radius is for rect".into());
    }
    let fill = match (&a.fill, a.shape) {
        (Some(_), ShapeArg::Line) => return Err("a line has no fill; use stroke".into()),
        (Some(c), _) => Some(color(c)?),
        (None, ShapeArg::Line) => None,
        (None, _) if a.stroke.is_some() => None,
        (None, _) => Some(Rgba::WHITE),
    };
    let stroke = match (&a.stroke, a.shape) {
        (Some(c), _) => Some((color(c)?, a.stroke_width.unwrap_or(6.0))),
        (None, ShapeArg::Line) => Some((Rgba::WHITE, a.stroke_width.unwrap_or(6.0))),
        _ => None,
    };
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let start = at(p, seq, a.start)?;
        let dur = length(p, seq, a.duration.unwrap_or(3.0))?;
        let kind = match a.shape {
            ShapeArg::Rect => ShapeKind::Rect { corner_radius: a.corner_radius.unwrap_or(0.0) },
            ShapeArg::Ellipse => ShapeKind::Ellipse,
            ShapeArg::Line => ShapeKind::Line,
        };
        let track = match &a.track {
            Some(t) => track_ref(p, seq, t, true)?,
            None => free_video_track(p, seq, TimeRange::at(start, dur))?,
        };
        let id = p.add_shape(seq, track, start, dur, Shape { kind, rect: a.rect, fill, stroke }).map_err(e2s)?;
        Ok(Done::new(seq, format!("shape at {:.2}s", start.secs())).touch([id]).with("new", json!(id.to_string())))
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditShape {
    /// The shape item.
    item: String,
    /// Change to rect, ellipse or line.
    #[serde(default)]
    shape: Option<ShapeArg>,
    /// [x, y, w, h] in 0..1 frame coordinates.
    #[serde(default)]
    rect: Option<[f64; 4]>,
    /// "#rrggbb(aa)", or "none" to remove.
    #[serde(default)]
    fill: Option<String>,
    /// "#rrggbb(aa)", or "none" to remove.
    #[serde(default)]
    stroke: Option<String>,
    /// px at 1080 px height.
    #[serde(default)]
    stroke_width: Option<f64>,
    /// rect corner radius, px.
    #[serde(default)]
    corner_radius: Option<f64>,
}

fn color_or_none(c: &str) -> Result<Option<Rgba>, String> {
    if c.trim().eq_ignore_ascii_case("none") { Ok(None) } else { color(c).map(Some) }
}

pub(crate) fn edit_shape(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: EditShape = parse("edit_shape", args)?;
    if a.shape.is_none() && a.rect.is_none() && a.fill.is_none() && a.stroke.is_none() && a.stroke_width.is_none() && a.corner_radius.is_none() {
        return Err("nothing to change".into());
    }
    check_width(a.stroke_width)?;
    if a.corner_radius.map(|r| !(r >= 0.0 && r <= 2000.0)).unwrap_or(false) {
        return Err("corner_radius must be 0 to 2000 px".into());
    }
    let fill = a.fill.as_deref().map(color_or_none).transpose()?;
    let stroke = a.stroke.as_deref().map(color_or_none).transpose()?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let mut sh = match &super::edit::item_ref(p, seq, id)?.kind {
            ItemKind::Shape(s) => s.clone(),
            _ => return Err(format!("{id} is not a shape (edit_title is for titles)")),
        };
        if let Some(k) = a.shape {
            let r = match sh.kind {
                ShapeKind::Rect { corner_radius } => corner_radius,
                _ => 0.0,
            };
            sh.kind = match k {
                ShapeArg::Rect => ShapeKind::Rect { corner_radius: r },
                ShapeArg::Ellipse => ShapeKind::Ellipse,
                ShapeArg::Line => ShapeKind::Line,
            };
        }
        if let Some(r) = a.corner_radius {
            match &mut sh.kind {
                ShapeKind::Rect { corner_radius } => *corner_radius = r,
                _ => return Err("corner_radius is for rect".into()),
            }
        }
        if let Some(r) = a.rect {
            sh.rect = r;
        }
        let line = matches!(sh.kind, ShapeKind::Line);
        check_rect(sh.rect, line)?;
        if let Some(f) = fill {
            if line && f.is_some() {
                return Err("a line has no fill; use stroke".into());
            }
            sh.fill = f;
        }
        if line {
            sh.fill = None;
        }
        if let Some(st) = stroke {
            let w = a.stroke_width.or(sh.stroke.map(|s| s.1)).unwrap_or(6.0);
            sh.stroke = st.map(|c| (c, w));
        } else if let Some(w) = a.stroke_width {
            let c = sh.stroke.map(|s| s.0).unwrap_or(Rgba::WHITE);
            sh.stroke = Some((c, w));
        }
        if sh.fill.is_none() && sh.stroke.is_none() {
            return Err("that would leave the shape with no fill and no stroke".into());
        }
        let name = match sh.kind {
            ShapeKind::Rect { .. } => "Rectangle",
            ShapeKind::Ellipse => "Ellipse",
            ShapeKind::Line => "Line",
        };
        let kind_changed = a.shape.is_some();
        p.update_shape(seq, id, |s| *s = sh).map_err(e2s)?;
        if kind_changed {
            p.rename_item(seq, id, name).map_err(e2s)?;
        }
        Ok(Done::new(seq, format!("edited shape {id}")).touch([id]))
    }))
}

/// Group timeline words into caption cues.
pub(crate) fn make_cues(words: &[TlWord], max_words: usize, max_chars: usize) -> Vec<(f64, f64, Vec<&TlWord>)> {
    const MAX_GAP: f64 = 0.7;
    const MAX_LEN: f64 = 4.0;
    let mut cues: Vec<(f64, f64, Vec<&TlWord>)> = Vec::new();
    let mut cur: Vec<&TlWord> = Vec::new();
    let mut chars = 0usize;
    for w in words {
        if let (Some(first), Some(last)) = (cur.first(), cur.last()) {
            let n = w.text.chars().count();
            let ends = last.text.ends_with(['.', '?', '!', ',']) && cur.len() >= 2;
            if cur.len() >= max_words || chars + 1 + n > max_chars || w.start - last.end > MAX_GAP || w.end - first.start > MAX_LEN || ends {
                cues.push((first.start, last.end, std::mem::take(&mut cur)));
                chars = 0;
            }
        }
        chars += w.text.chars().count() + usize::from(!cur.is_empty());
        cur.push(w);
    }
    if let (Some(first), Some(last)) = (cur.first(), cur.last()) {
        let (s, e) = (first.start, last.end);
        cues.push((s, e, cur));
    }
    // Hold each cue until the next one when the pause is short, so captions don't flicker.
    for i in 0..cues.len() {
        let next = cues.get(i + 1).map(|c| c.0);
        let c = &mut cues[i];
        c.1 = c.1.max(c.0 + 0.3);
        if let Some(n) = next {
            if n - c.1 < 0.35 {
                c.1 = n;
            }
            c.1 = c.1.min(n);
        }
    }
    cues
}

pub(crate) fn add_captions(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddCaptions = parse("add_captions", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    let only = match &a.items {
        Some(list) => Some(list.iter().map(|x| parse_item(x)).collect::<Result<Vec<_>, _>>()?),
        None => None,
    };
    let (mut words, notes) = timeline_words(ctx, &p, s, only.as_deref())?;
    let lo = a.start.unwrap_or(f64::NEG_INFINITY);
    let hi = a.end.unwrap_or(f64::INFINITY);
    words.retain(|w| w.start >= lo && w.start < hi);
    // Two clips of one take can map the same word twice; keep the first.
    words.dedup_by(|b, a| (a.start - b.start).abs() < 0.01 && a.text == b.text);
    if words.is_empty() {
        let mut m = "no transcript words to caption".to_string();
        if !notes.is_empty() {
            m.push_str(&format!(" ({})", notes.join("; ")));
        }
        return Err(m);
    }
    let look = a.look.unwrap_or(LookArg::Subtitle);
    let vertical = s.settings.height > s.settings.width;
    let pre = look_preset(look, vertical);
    let max_words = a.max_words.unwrap_or(pre.max_words).max(1);
    let max_chars = a.max_chars.unwrap_or(pre.max_chars).max(4);
    let cues: Vec<(f64, f64, Vec<(f64, f64, String)>)> =
        make_cues(&words, max_words, max_chars).into_iter().map(|(s0, e0, ws)| (s0, e0, ws.iter().map(|w| (w.start, w.end, w.text.clone())).collect())).collect();
    let mut style = pre.style;
    if let Some(sz) = a.size {
        style.size = sz;
    }
    if let Some(f) = &a.font {
        style.font = f.clone();
    }
    if let Some(c) = &a.color {
        style.color = color(c)?;
    }
    if let Some(u) = a.uppercase {
        style.uppercase = u;
    }
    let highlight = match &a.highlight_color {
        Some(c) => Some(color(c)?),
        None => pre.highlight,
    };
    let position = a.position.unwrap_or(pre.position);
    let name = a.name.clone().unwrap_or_else(|| "Captions".into());
    let burn_in = a.burn_in.unwrap_or(true);
    let n_cues = cues.len();
    let n_words = words.len();
    Ok(Box::new(move |p: &mut Project| {
        // TODO(core): switch to the captions op when razor-core's caption work lands; this
        // writes the model directly inside the AI transaction (still one undo step).
        let rate = rate_of(p, seq);
        let snap = |x: f64| Time::from_secs(x.max(0.0)).round_frame(rate);
        let mut list = Vec::with_capacity(cues.len());
        for (s0, e0, ws) in &cues {
            let (st, en) = (snap(*s0), snap(*e0).max(snap(*s0) + rate.frame_duration()));
            let text: Vec<&str> = ws.iter().map(|w| w.2.as_str()).collect();
            list.push(Cue {
                id: p.alloc(),
                start: st,
                end: en,
                text: text.join(" "),
                words: ws.iter().map(|w| Word { start: Time::from_secs(w.0), end: Time::from_secs(w.1), text: w.2.clone() }).collect(),
            });
        }
        let track = CaptionTrack {
            id: p.alloc(),
            name: name.clone(),
            language: "en".into(),
            style: style.clone(),
            look: look.core(),
            highlight,
            position,
            cues: list,
            burn_in,
            enabled: true,
        };
        let tid = track.id;
        let s = p.seq_mut(seq).map_err(e2s)?;
        let replaced = s.captions.iter().filter(|c| c.name == name).count();
        s.captions.retain(|c| c.name != name);
        s.captions.push(track);
        let mut d = Done::new(seq, format!("captions: {n_cues} cues from {n_words} words")).with("caption_track", json!(tid.to_string())).with("cues", json!(n_cues));
        if replaced > 0 {
            d = d.with("replaced", json!(replaced));
        }
        Ok(d)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_break_on_limits() {
        let w = |s: f64, t: &str| TlWord { start: s, end: s + 0.3, text: t.into(), item: ItemId(1) };
        let words = vec![w(0.0, "one"), w(0.4, "two"), w(0.8, "three."), w(1.2, "four"), w(3.0, "five"), w(3.4, "six")];
        let cues = make_cues(&words, 7, 40);
        let texts: Vec<Vec<&str>> = cues.iter().map(|c| c.2.iter().map(|w| w.text.as_str()).collect()).collect();
        assert_eq!(texts, vec![vec!["one", "two", "three."], vec!["four"], vec!["five", "six"]]);
        // Short pause: the cue holds until the next one.
        assert!((cues[0].1 - 1.2).abs() < 1e-9);
        assert_eq!(make_cues(&words, 1, 40).len(), 6);
    }
}
