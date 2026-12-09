//! Motion graphics templates: Premiere's Essential Graphics and Final Cut's titles. A template
//! is a named group of layers (titles, shapes, generators, adjustment layers, images) with
//! relative timing, a layout that adapts to 16:9, 9:16, 1:1 and 4:5, animation, and fields the
//! user (or Claude) edits: text, colors, fonts and a logo.
//!
//! This module is the format and the resolver (template + field values + frame size to
//! concrete titles, shapes and keyframes). The ops that put an instance on the timeline and
//! edit its fields later are in `ops/templates.rs`. The library of ready-made templates and the
//! font-backed text measurer live in the `razor-templates` crate; the full format reference is
//! `assets/templates/Format.md`.
//!
//! Units: lengths are design units, pixels when the frame's short side is 1080 (the same unit
//! `TextStyle` sizes use). A 1080x1920 reel is 1080 x 1920 units, a 1920x1080 video is
//! 1920 x 1080 units, so one design scales to every canvas. Percentages are of the reference
//! box (the safe area, the frame, or another layer).
//!
//! Text placement needs real text sizes, so the resolver takes a `TextMeasure`. Titles are
//! placed by their cap-height box (cap top of the first line to the baseline of the last), the
//! way designers align type, and other layers can hug a title (`rel`).

use crate::ids::MediaId;
use crate::sequence::{Align, Shadow, Shape, ShapeKind, TextAnim, TextStyle, Title};
use crate::time::Time;
use crate::value::{Interp, Param, Rgba, Value};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap};

pub const FORMAT_VERSION: u32 = 1;

/// Transform param on every item of a template instance holding its `TemplateTag` as JSON.
/// Renderers ignore it; it travels with the item through split, copy, paste and nest.
pub const TAG_PARAM: &str = "template";

/// Reserved instance fields every template takes: `_scale` (percent, sizes everything around
/// its anchors) and `_offset` ("dx,dy" in design units, moves everything placed in the safe
/// area). Field ids starting with `_` are reserved.
pub const FIELD_SCALE: &str = "_scale";
pub const FIELD_OFFSET: &str = "_offset";

/// The four canvases every template supports.
pub const ASPECTS: [&str; 4] = ["16:9", "9:16", "1:1", "4:5"];

// ------------------------------------------------------------------------------------------
// Format
// ------------------------------------------------------------------------------------------

fn v1() -> u32 {
    FORMAT_VERSION
}
fn hundred() -> f64 {
    100.0
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(v: &f64) -> bool {
    *v == 0.0
}
fn is_hundred(v: &f64) -> bool {
    *v == 100.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    #[serde(default = "v1")]
    pub format: u32,
    /// Stable id, lowercase with hyphens (`lower-third-jcut`). Project files keep it.
    pub id: String,
    pub name: String,
    /// Browser shelf: lower_third, title, social, sports, callout, end_card, caption, credits,
    /// app, mustangs.
    #[serde(default)]
    pub category: String,
    /// One or two sentences: what it is and when to use it. Claude reads this.
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Canvases the design was made for first; every template works on all four.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub best_for: Vec<String>,
    /// Default length in seconds.
    pub duration: f64,
    /// Shortest length that still plays the animations, seconds (default: half of `duration`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_duration: Option<f64>,
    /// Time of the thumbnail frame, seconds (default: 60% of `duration`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_at: Option<f64>,
    #[serde(default)]
    pub fields: Vec<Field>,
    /// Bottom first, like tracks.
    pub layers: Vec<LayerSpec>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    /// `#rrggbb` or `#rrggbbaa`.
    Color,
    /// A font family name.
    Font,
    /// Path to a PNG or JPEG (a logo). Image layers using it show only when the file is in the
    /// project's media.
    Image,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// Lowercase letters, digits and underscores. Used as `{id}` in layer strings.
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: FieldKind,
    #[serde(default)]
    pub default: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub multiline: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    Title,
    Shape,
    /// A registry generator filling the frame (`razor.gen.solid` by default).
    Generator,
    /// Applies its `effects` to everything below it.
    Adjustment,
    /// A picture from an image field (logo).
    Image,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerSpec {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: LayerKind,
    /// Clip name on the timeline (default: the template name and the layer id).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// When the layer starts: seconds from the template start, or `"end-1.5"` from its end.
    #[serde(rename = "in", default = "TimeRef::start", skip_serializing_if = "TimeRef::is_start")]
    pub t_in: TimeRef,
    /// When the layer ends (default `"end"`).
    #[serde(rename = "out", default = "TimeRef::end", skip_serializing_if = "TimeRef::is_end")]
    pub t_out: TimeRef,
    /// Only when this field is not empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Only when this field is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless: Option<String>,

    // Title.
    /// Text with `{field}` placeholders. A title whose text comes out blank is left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<StyleSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shrink: Option<Shrink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_in: Option<TextAnim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_out: Option<TextAnim>,
    /// Seconds for `text_in` / `text_out` (default 0.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_anim_dur: Option<f64>,
    /// Credits: the title rolls from below the frame to above it over its length.
    #[serde(default, skip_serializing_if = "is_false")]
    pub roll: bool,

    // Shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<ShapeSpec>,

    // Generator.
    /// Generator id (default `razor.gen.solid`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<String>,
    /// Shortcut for the generator's `color` param.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, serde_json::Value>,

    // Image.
    /// Path with a `{field}` placeholder, usually `"{logo}"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,

    // Any layer.
    #[serde(default, skip_serializing_if = "Layout::is_empty")]
    pub layout: Layout,
    /// Per-canvas overrides ("16:9", "9:16", "1:1", "4:5"), merged over `layout`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub aspect: BTreeMap<String, Layout>,
    /// Static rotation in degrees, clockwise, about the pivot.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rotate: f64,
    /// Point the layer scales and rotates about, as fractions of its box (default: its origin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<[f64; 2]>,
    #[serde(default = "hundred", skip_serializing_if = "is_hundred")]
    pub opacity: f64,
    /// Blend mode (`razor.opacity` choices).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
    /// Hand keyframes: param (`opacity`, `offset`, `scale`, `scale_x`, `scale_y`, `rotation`,
    /// `crop_left`, `crop_top`, `crop_right`, `crop_bottom`) to `[time, value, ease]` lists.
    /// Replace what `enter` / `exit` make for the same param.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, Vec<KeySpec>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StyleSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<StrokeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ShadowSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BoxSpec>,
    /// Thousandths of an em.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uppercase: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrokeSpec {
    pub color: String,
    pub width: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowSpec {
    pub color: String,
    #[serde(default)]
    pub offset: [f64; 2],
    #[serde(default)]
    pub blur: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoxSpec {
    pub color: String,
    pub pad: f64,
}

/// Text that has to fit: shrink the font until it does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shrink {
    /// Most lines after wrapping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_lines: Option<usize>,
    /// Smallest size, design units.
    pub min_size: f64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKindSpec {
    Rect,
    Ellipse,
    /// From the box's top left by its size (sizes may be negative for other directions).
    Line,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeSpec {
    pub kind: ShapeKindSpec,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub radius: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<StrokeSpec>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectSpec {
    /// Registry id.
    pub kind: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, serde_json::Value>,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    /// Inside the canvas's safe margins (default). Reels keep clear of the app's buttons.
    #[default]
    Safe,
    /// The whole frame.
    Frame,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    #[default]
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Anchor {
    pub fn frac(self) -> [f64; 2] {
        match self {
            Anchor::TopLeft => [0.0, 0.0],
            Anchor::Top => [0.5, 0.0],
            Anchor::TopRight => [1.0, 0.0],
            Anchor::Left => [0.0, 0.5],
            Anchor::Center => [0.5, 0.5],
            Anchor::Right => [1.0, 0.5],
            Anchor::BottomLeft => [0.0, 1.0],
            Anchor::Bottom => [0.5, 1.0],
            Anchor::BottomRight => [1.0, 1.0],
        }
    }
}

/// Where a layer sits. Every key is optional so per-canvas overrides merge field by field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    /// Reference box: the safe area (default) or the frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<Area>,
    /// Use another layer's box as the reference instead (a title's cap-height box, or its
    /// background box when it has one), or several (`"name,role"`: the box around all of
    /// them). The layer is left out when any of them is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel: Option<String>,
    /// Point of the reference box to measure from (default center).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    /// Offset from the anchor, + right and down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[Len; 2]>,
    /// Point of this layer's box that lands there, fractions (default: the anchor's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<[f64; 2]>,
    /// Box size (shapes and images).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[Len; 2]>,
    /// Title size, design units (overrides `style.size`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    /// Title wrap width (default: the width of its area, safe or frame; percentages too).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<Len>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// Shape corner radius override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    /// Leave the layer out on this canvas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    /// Pivot for this canvas (overrides the layer's `pivot`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<[f64; 2]>,
}

impl Layout {
    pub fn is_empty(&self) -> bool {
        *self == Layout::default()
    }
    /// `over` wins key by key.
    pub fn merged(&self, over: &Layout) -> Layout {
        Layout {
            area: over.area.or(self.area),
            rel: over.rel.clone().or_else(|| self.rel.clone()),
            anchor: over.anchor.or(self.anchor),
            at: over.at.or(self.at),
            origin: over.origin.or(self.origin),
            size: over.size.or(self.size),
            font_size: over.font_size.or(self.font_size),
            max_width: over.max_width.or(self.max_width),
            align: over.align.or(self.align),
            radius: over.radius.or(self.radius),
            hidden: over.hidden.or(self.hidden),
            pivot: over.pivot.or(self.pivot),
        }
    }
}

/// A length: design units plus a percentage of the reference size. JSON takes a number
/// (`24`), a percentage (`"50%"`) or both (`"100%+24"`, `"100%-12"`).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Len {
    pub pct: f64,
    pub px: f64,
}

impl Len {
    pub const ZERO: Len = Len { pct: 0.0, px: 0.0 };
    pub fn px(v: f64) -> Len {
        Len { pct: 0.0, px: v }
    }
    pub fn pct(v: f64) -> Len {
        Len { pct: v, px: 0.0 }
    }
    /// Value against a reference size, with the design units scaled by `k`.
    pub fn of(self, reference: f64, k: f64) -> f64 {
        self.pct / 100.0 * reference + self.px * k
    }
    pub fn parse(s: &str) -> Option<Len> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if let Some(i) = s.find('%') {
            let pct: f64 = s[..i].parse().ok()?;
            let rest = &s[i + 1..];
            let px = if rest.is_empty() { 0.0 } else { rest.parse::<f64>().ok()? };
            Some(Len { pct, px })
        } else {
            s.parse().ok().map(Len::px)
        }
    }
}

impl Serialize for Len {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.pct == 0.0 {
            s.serialize_f64(self.px)
        } else if self.px == 0.0 {
            s.serialize_str(&format!("{}%", self.pct))
        } else {
            s.serialize_str(&format!("{}%{:+}", self.pct, self.px))
        }
    }
}

impl<'de> Deserialize<'de> for Len {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Len, D::Error> {
        match serde_json::Value::deserialize(d)? {
            serde_json::Value::Number(n) => Ok(Len::px(n.as_f64().unwrap_or(0.0))),
            serde_json::Value::String(s) => Len::parse(&s).ok_or_else(|| D::Error::custom(format!("bad length {s:?}"))),
            v => Err(D::Error::custom(format!("a length is a number or a string like \"50%+12\", not {v}"))),
        }
    }
}

/// A time inside the template (or inside a layer, for keys): seconds from the start, or from
/// the end. JSON: `1.5`, `"end"`, `"end-0.4"`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TimeRef {
    pub from_end: bool,
    pub secs: f64,
}

impl TimeRef {
    pub fn start() -> TimeRef {
        TimeRef { from_end: false, secs: 0.0 }
    }
    pub fn end() -> TimeRef {
        TimeRef { from_end: true, secs: 0.0 }
    }
    pub fn at(secs: f64) -> TimeRef {
        TimeRef { from_end: false, secs }
    }
    pub fn before_end(secs: f64) -> TimeRef {
        TimeRef { from_end: true, secs }
    }
    pub fn is_start(&self) -> bool {
        *self == TimeRef::start()
    }
    pub fn is_end(&self) -> bool {
        *self == TimeRef::end()
    }
    /// Seconds from the start of a span `len` seconds long.
    pub fn resolve(self, len: f64) -> f64 {
        if self.from_end { len - self.secs } else { self.secs }
    }
    pub fn parse(s: &str) -> Option<TimeRef> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if s == "end" {
            return Some(TimeRef::end());
        }
        if let Some(r) = s.strip_prefix("end-") {
            return r.parse().ok().map(TimeRef::before_end);
        }
        s.parse().ok().map(TimeRef::at)
    }
}

impl Serialize for TimeRef {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if !self.from_end {
            s.serialize_f64(self.secs)
        } else if self.secs == 0.0 {
            s.serialize_str("end")
        } else {
            s.serialize_str(&format!("end-{}", self.secs))
        }
    }
}

impl<'de> Deserialize<'de> for TimeRef {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<TimeRef, D::Error> {
        match serde_json::Value::deserialize(d)? {
            serde_json::Value::Number(n) => Ok(TimeRef::at(n.as_f64().unwrap_or(0.0))),
            serde_json::Value::String(s) => TimeRef::parse(&s).ok_or_else(|| D::Error::custom(format!("bad time {s:?}"))),
            v => Err(D::Error::custom(format!("a time is seconds or \"end-1.5\", not {v}"))),
        }
    }
}

/// A key value: a number, or a pair for `offset`.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KeyValue {
    Num(f64),
    Pair([f64; 2]),
}

/// One hand keyframe. JSON: `[time, value]` or `[time, value, "ease"]`; the ease shapes the
/// move from this key to the next.
#[derive(Clone, Debug, PartialEq)]
pub struct KeySpec {
    pub t: TimeRef,
    pub v: KeyValue,
    pub ease: Option<String>,
}

impl Serialize for KeySpec {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut q = s.serialize_seq(Some(if self.ease.is_some() { 3 } else { 2 }))?;
        q.serialize_element(&self.t)?;
        q.serialize_element(&self.v)?;
        if let Some(e) = &self.ease {
            q.serialize_element(e)?;
        }
        q.end()
    }
}

impl<'de> Deserialize<'de> for KeySpec {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<KeySpec, D::Error> {
        let a = Vec::<serde_json::Value>::deserialize(d)?;
        if a.len() < 2 || a.len() > 3 {
            return Err(D::Error::custom("a key is [time, value] or [time, value, \"ease\"]"));
        }
        let t = TimeRef::deserialize(a[0].clone()).map_err(D::Error::custom)?;
        let v = KeyValue::deserialize(a[1].clone()).map_err(D::Error::custom)?;
        let ease = match a.get(2) {
            None => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(v) => return Err(D::Error::custom(format!("ease must be a name, not {v}"))),
        };
        Ok(KeySpec { t, v, ease })
    }
}

/// A ready-made move: `"wipe_right"`, or `{"preset": "slide_up", "dur": 0.5, "delay": 0.1,
/// "dist": 60, "ease": "out_expo"}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Motion {
    Name(String),
    Full(MotionSpec),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionSpec {
    pub preset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dur: Option<f64>,
    /// Enter: wait this long after the layer starts. Exit: finish this long before it ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<f64>,
    /// Slides: distance in design units (default 48).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dist: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<String>,
}

impl Motion {
    pub fn spec(&self) -> MotionSpec {
        match self {
            Motion::Name(n) => MotionSpec { preset: n.clone(), dur: None, delay: None, dist: None, ease: None },
            Motion::Full(m) => m.clone(),
        }
    }
}

/// Motion presets for `enter` and `exit`.
pub const PRESETS: &[&str] =
    &["fade", "wipe_right", "wipe_left", "wipe_up", "wipe_down", "grow", "grow_x", "grow_y", "pop", "punch", "slide_up", "slide_down", "slide_left", "slide_right", "rise"];

/// Params `keys` may animate.
pub const KEY_PARAMS: &[&str] =
    &["opacity", "offset", "scale", "scale_x", "scale_y", "rotation", "crop_left", "crop_top", "crop_right", "crop_bottom"];

/// Named eases: CSS-style curves. `ease_*` are the CSS keywords.
pub fn ease(name: &str) -> Option<Interp> {
    let b = |x1, y1, x2, y2| Interp::Bezier { x1, y1, x2, y2 };
    Some(match name {
        "linear" => Interp::Linear,
        "hold" => Interp::Hold,
        "ease_in" => Interp::EaseIn,
        "ease_out" => Interp::EaseOut,
        "ease_in_out" => Interp::EaseInOut,
        "in_cubic" => b(0.32, 0.0, 0.67, 0.0),
        "out_cubic" => b(0.33, 1.0, 0.68, 1.0),
        "in_out_cubic" => b(0.65, 0.0, 0.35, 1.0),
        "out_quart" => b(0.25, 1.0, 0.5, 1.0),
        "in_quart" => b(0.5, 0.0, 0.75, 0.0),
        "out_expo" => b(0.16, 1.0, 0.3, 1.0),
        "in_expo" => b(0.7, 0.0, 0.84, 0.0),
        "in_out_expo" => b(0.87, 0.0, 0.13, 1.0),
        "out_back" => b(0.34, 1.56, 0.64, 1.0),
        "in_back" => b(0.36, 0.0, 0.66, -0.56),
        _ => return None,
    })
}

// ------------------------------------------------------------------------------------------
// Instance tag
// ------------------------------------------------------------------------------------------

/// What every item of a template instance carries (JSON in the `template` transform param).
/// The instance is the item's group; items without a group are an instance of one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TemplateTag {
    pub template: String,
    pub layer: String,
    /// Seconds from the instance start to the start of this layer when it was placed.
    #[serde(default)]
    pub offset: f64,
    /// The instance's field values (every field, defaults filled in).
    pub fields: BTreeMap<String, String>,
}

impl TemplateTag {
    pub fn to_param(&self) -> Param {
        Param::new(Value::Text(serde_json::to_string(self).expect("tag serializes")))
    }
    pub fn from_param(p: &Param) -> Option<TemplateTag> {
        match &p.value {
            Value::Text(s) => serde_json::from_str(s).ok(),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------------------------------
// Text measuring
// ------------------------------------------------------------------------------------------

/// Size of a block of text as the renderer lays it out.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TextBox {
    /// What the renderer centers on `Title::position`: glyph advances across, line boxes
    /// (size x 1.2 x line height each) down. Design units.
    pub block: [f64; 2],
    /// Cap-height box inside the block, `[x0, y0, x1, y1]` from the block's top left: the
    /// glyph advances across, cap top of the first line to the baseline of the last.
    pub caps: [f64; 4],
    pub lines: usize,
}

/// Measures text. `razor-templates` has one backed by the same fonts and layout engine the
/// renderer uses; `EstimateMeasure` guesses from character classes when fonts aren't loaded.
pub trait TextMeasure {
    /// `style.size` is in design units; `wrap` is the wrap width in design units (None: only
    /// hard line breaks). Uppercase and tracking apply as in the renderer.
    fn measure(&self, text: &str, style: &TextStyle, wrap: Option<f64>) -> TextBox;
}

/// Rough text sizes from character classes, for tests and for when no fonts are loaded.
pub struct EstimateMeasure;

impl EstimateMeasure {
    fn char_w(c: char) -> f64 {
        match c {
            ' ' => 0.26,
            'i' | 'l' | 'j' | '.' | ',' | ';' | ':' | '!' | '\'' | '|' | 'I' => 0.27,
            'f' | 't' | 'r' | '(' | ')' | '-' => 0.36,
            'm' | 'w' | 'M' | 'W' | '@' => 0.86,
            c if c.is_ascii_digit() => 0.6,
            c if c.is_uppercase() => 0.66,
            _ => 0.54,
        }
    }
}

impl TextMeasure for EstimateMeasure {
    fn measure(&self, text: &str, style: &TextStyle, wrap: Option<f64>) -> TextBox {
        let text = if style.uppercase { text.to_uppercase() } else { text.to_string() };
        let size = style.size.max(1.0);
        let bold = if style.weight >= 700 { 1.06 } else { 1.0 };
        let track = style.tracking / 1000.0 * size;
        let width = |s: &str| s.chars().map(|c| Self::char_w(c) * size * bold + track).sum::<f64>();
        let mut lines: Vec<f64> = Vec::new();
        for para in text.split('\n') {
            let mut cur = String::new();
            for word in para.split(' ') {
                let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
                if wrap.map(|w| width(&cand) > w).unwrap_or(false) && !cur.is_empty() {
                    lines.push(width(&cur));
                    cur = word.to_string();
                } else {
                    cur = cand;
                }
            }
            lines.push(width(&cur));
        }
        let n = lines.len().max(1);
        let lh = size * 1.2 * style.line_height.max(0.1);
        let w = lines.iter().cloned().fold(0.0, f64::max);
        let base = |i: usize| i as f64 * lh + (lh - size * 1.2) / 2.0 + size * 0.95;
        TextBox { block: [w, n as f64 * lh], caps: [0.0, base(0) - size * 0.71, w, base(n - 1)], lines: n }
    }
}

// ------------------------------------------------------------------------------------------
// Resolving
// ------------------------------------------------------------------------------------------

/// Nearest of the four canvases for a frame size.
pub fn aspect_of(width: u32, height: u32) -> &'static str {
    let r = (width.max(1) as f64 / height.max(1) as f64).ln();
    let cands = [("16:9", 16.0 / 9.0), ("9:16", 9.0 / 16.0), ("1:1", 1.0), ("4:5", 0.8)];
    cands.iter().min_by(|a, b| (r - f64::ln(a.1)).abs().total_cmp(&(r - f64::ln(b.1)).abs())).unwrap().0
}

/// Safe margins (left, top, right, bottom) in design units. Reels keep clear of the
/// Instagram and TikTok chrome: the header, the caption and the buttons down the right.
pub fn safe_insets(aspect: &str) -> [f64; 4] {
    match aspect {
        "16:9" => [96.0, 64.0, 96.0, 64.0],
        "9:16" => [64.0, 220.0, 140.0, 440.0],
        "4:5" => [64.0, 72.0, 64.0, 96.0],
        _ => [64.0, 64.0, 64.0, 64.0],
    }
}

/// Replace `{field}` placeholders with field values. Unknown names stay as written.
pub fn substitute(s: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j) if after[..j].chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && values.contains_key(&after[..j]) => {
                out.push_str(&values[&after[..j]]);
                rest = &after[j + 1..];
            }
            _ => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Field names used as `{name}` in a string.
pub fn placeholders(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j) if j > 0 && after[..j].chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
                out.push(after[..j].to_string());
                rest = &after[j + 1..];
            }
            _ => rest = after,
        }
    }
    out
}

/// `#rrggbb`, `#rrggbbaa`, optionally `@0.6` to scale the alpha.
pub fn parse_color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    let (hex, alpha) = match s.split_once('@') {
        Some((h, a)) => (h.trim(), a.trim().parse::<f32>().ok()?),
        None => (s, 1.0),
    };
    if hex.eq_ignore_ascii_case("transparent") {
        return Some(Rgba::TRANSPARENT);
    }
    let mut c = Rgba::hex(hex)?;
    c.a *= alpha.clamp(0.0, 1.0);
    Some(c)
}

/// A template laid out for one frame size and one set of field values.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub aspect: &'static str,
    /// Bottom first. Left-out layers (blank text, no logo, hidden on this canvas) are absent.
    pub layers: Vec<ResolvedLayer>,
    /// Every field with defaults filled in.
    pub fields: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Title(Title),
    Shape(Shape),
    Generator { kind: String, params: BTreeMap<String, Value> },
    Adjustment,
    Image { media: MediaId },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedLayer {
    pub id: String,
    pub name: String,
    /// From the instance start.
    pub start: Time,
    pub duration: Time,
    pub content: Content,
    /// `razor.transform` params to set.
    pub transform: BTreeMap<String, Param>,
    /// `razor.opacity` opacity param.
    pub opacity: Param,
    pub blend: Option<String>,
    pub effects: Vec<EffectSpec>,
    /// The layer's box on the frame at rest, normalized `[x0, y0, x1, y1]` (for tests, the UI
    /// and thumbnails). Titles: the cap-height box.
    pub bounds: [f64; 4],
}

/// What resolving needs besides the template and values.
pub struct ResolveCtx<'a> {
    pub width: u32,
    pub height: u32,
    /// Instance length.
    pub duration: Time,
    pub measure: &'a dyn TextMeasure,
    /// Media for an image path, with its upright pixel size.
    pub image: &'a dyn Fn(&str) -> Option<(MediaId, [u32; 2])>,
    /// Actual (start, length) of a layer when it already exists on the timeline (updates keep
    /// trimmed clips' keys at their ends).
    pub span: &'a dyn Fn(&str) -> Option<(Time, Time)>,
}

/// Everything wrong with a template, all at once.
pub fn check(t: &Template) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    let mut e = |m: String| errs.push(format!("{}: {m}", t.id));
    if t.format > FORMAT_VERSION {
        e(format!("format {} is newer than this Razor ({FORMAT_VERSION})", t.format));
    }
    if t.id.is_empty() || !t.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        e("id must be lowercase letters, digits and hyphens".into());
    }
    if !(t.duration > 0.0) {
        e("duration must be positive".into());
    }
    for a in &t.best_for {
        if !ASPECTS.contains(&a.as_str()) {
            e(format!("best_for {a} isn't one of {ASPECTS:?}"));
        }
    }
    let mut fields: HashMap<&str, FieldKind> = HashMap::new();
    for f in &t.fields {
        if f.id.is_empty() || f.id.starts_with('_') || !f.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
            e(format!("field id {:?} must be lowercase letters, digits and underscores", f.id));
        }
        if fields.insert(&f.id, f.kind).is_some() {
            e(format!("field {} twice", f.id));
        }
        if f.kind == FieldKind::Color && parse_color(&f.default).is_none() {
            e(format!("field {} default {:?} isn't a color", f.id, f.default));
        }
    }
    let defaults: BTreeMap<String, String> = t.fields.iter().map(|f| (f.id.clone(), f.default.clone())).collect();
    let field_ok = |name: &str| fields.contains_key(name) || name == FIELD_SCALE || name == FIELD_OFFSET;
    let mut ids: HashMap<&str, usize> = HashMap::new();
    for (i, l) in t.layers.iter().enumerate() {
        if ids.insert(&l.id, i).is_some() {
            e(format!("layer {} twice", l.id));
        }
    }
    let color_ok = |s: &str| parse_color(&substitute(s, &defaults)).is_some();
    for l in &t.layers {
        let mut le = |m: String| e(format!("layer {}: {m}", l.id));
        let mut strings: Vec<&str> = Vec::new();
        for c in [&l.when, &l.unless].into_iter().flatten() {
            if !field_ok(c) {
                le(format!("condition on unknown field {c}"));
            }
        }
        match l.kind {
            LayerKind::Title => {
                match &l.text {
                    Some(s) => strings.push(s),
                    None => le("a title needs text".into()),
                }
            }
            LayerKind::Shape => {
                if l.shape.is_none() {
                    le("a shape needs shape".into());
                }
            }
            LayerKind::Image => match &l.image {
                Some(s) => {
                    strings.push(s);
                    for p in placeholders(s) {
                        if fields.get(p.as_str()) != Some(&FieldKind::Image) {
                            le(format!("image uses {p}, which isn't an image field"));
                        }
                    }
                }
                None => le("an image layer needs image".into()),
            },
            LayerKind::Generator => {
                let g = l.generator.as_deref().unwrap_or("razor.gen.solid");
                match crate::registry::get(g) {
                    Some(d) if d.kind == crate::registry::EffectKind::Generator => {
                        for k in l.params.keys() {
                            if d.param_desc(k).is_none() {
                                le(format!("{g} has no param {k}"));
                            }
                        }
                    }
                    _ => le(format!("{g} isn't a registered generator")),
                }
                if let Some(c) = &l.color {
                    strings.push(c);
                    if !color_ok(c) {
                        le(format!("color {c:?} isn't a color"));
                    }
                }
            }
            LayerKind::Adjustment => {
                if l.effects.is_empty() {
                    le("an adjustment layer needs effects".into());
                }
            }
        }
        if l.kind != LayerKind::Title && (l.text.is_some() || l.style.is_some()) {
            le("text and style are for titles".into());
        }
        if let Some(st) = &l.style {
            if let Some(f) = &st.font {
                strings.push(f);
            }
            for c in [st.color.as_ref(), st.stroke.as_ref().map(|s| &s.color), st.shadow.as_ref().map(|s| &s.color), st.background.as_ref().map(|b| &b.color)]
                .into_iter()
                .flatten()
            {
                strings.push(c);
                if !color_ok(c) {
                    le(format!("color {c:?} isn't a color"));
                }
            }
        }
        if let Some(sh) = &l.shape {
            for c in [sh.fill.as_ref(), sh.stroke.as_ref().map(|s| &s.color)].into_iter().flatten() {
                strings.push(c);
                if !color_ok(c) {
                    le(format!("color {c:?} isn't a color"));
                }
            }
        }
        for s in strings {
            for p in placeholders(s) {
                if !field_ok(&p) {
                    le(format!("{{{p}}} isn't a field"));
                }
            }
        }
        for (a, lay) in std::iter::once(("", &l.layout)).chain(l.aspect.iter().map(|(k, v)| (k.as_str(), v))) {
            if !a.is_empty() && !ASPECTS.contains(&a) {
                le(format!("aspect {a} isn't one of {ASPECTS:?}"));
            }
            for r in lay.rel.iter().flat_map(|r| rel_ids(r)) {
                if !ids.contains_key(r) {
                    le(format!("rel {r} isn't a layer"));
                } else if r == l.id {
                    le("rel points at itself".into());
                }
            }
        }
        if matches!(l.kind, LayerKind::Shape | LayerKind::Image) && l.layout.size.is_none() && l.aspect.values().all(|a| a.size.is_none()) {
            le("needs a layout size".into());
        }
        for fx in &l.effects {
            match crate::registry::get(&fx.kind) {
                Some(d) if matches!(d.kind, crate::registry::EffectKind::Video) => {
                    for k in fx.params.keys() {
                        if d.param_desc(k).is_none() {
                            le(format!("{} has no param {k}", fx.kind));
                        }
                    }
                }
                _ => le(format!("{} isn't a registered video effect", fx.kind)),
            }
        }
        if let Some(b) = &l.blend {
            if !crate::registry::get("razor.opacity").and_then(|d| d.param_desc("blend")).map(|p| p.choices.contains(&b.as_str())).unwrap_or(false) {
                le(format!("blend {b} isn't a blend mode"));
            }
        }
        for m in [&l.enter, &l.exit].into_iter().flatten() {
            let m = m.spec();
            if !PRESETS.contains(&m.preset.as_str()) {
                le(format!("motion {} isn't one of {PRESETS:?}", m.preset));
            }
            if let Some(x) = &m.ease {
                if ease(x).is_none() {
                    le(format!("ease {x} is unknown"));
                }
            }
        }
        for (p, keys) in &l.keys {
            if !KEY_PARAMS.contains(&p.as_str()) {
                le(format!("keys on {p}: animatable params are {KEY_PARAMS:?}"));
            }
            if keys.is_empty() {
                le(format!("keys on {p} is empty"));
            }
            for k in keys {
                if let Some(x) = &k.ease {
                    if ease(x).is_none() {
                        le(format!("ease {x} is unknown"));
                    }
                }
                let pair = matches!(k.v, KeyValue::Pair(_));
                if pair != (p == "offset") {
                    le(format!("keys on {p} take {}", if p == "offset" { "[dx, dy] pairs" } else { "numbers" }));
                }
            }
        }
    }
    // rel never loops (on any canvas).
    let deps = |x: &LayerSpec| -> Vec<String> {
        std::iter::once(&x.layout).chain(x.aspect.values()).filter_map(|y| y.rel.as_deref()).flat_map(|r| rel_ids(r).map(str::to_string).collect::<Vec<_>>()).collect()
    };
    for l in &t.layers {
        let mut stack = deps(l);
        let mut seen: Vec<String> = Vec::new();
        while let Some(r) = stack.pop() {
            if r == l.id {
                errs.push(format!("{}: layer {} is placed relative to itself through other layers", t.id, l.id));
                break;
            }
            if seen.contains(&r) {
                continue;
            }
            if let Some(n) = t.layers.iter().find(|x| x.id == r) {
                stack.extend(deps(n));
            }
            seen.push(r);
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

impl Template {
    pub fn from_json(s: &str) -> Result<Template, String> {
        let t: Template = serde_json::from_str(s).map_err(|e| e.to_string())?;
        check(&t).map_err(|e| e.join("\n"))?;
        Ok(t)
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("template serializes")
    }
    pub fn field(&self, id: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.id == id)
    }
    pub fn layer(&self, id: &str) -> Option<&LayerSpec> {
        self.layers.iter().find(|l| l.id == id)
    }
    /// Every field with its default, overlaid with `values` (unknown names are dropped, the
    /// reserved `_scale` and `_offset` kept).
    pub fn values(&self, values: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut out: BTreeMap<String, String> = self.fields.iter().map(|f| (f.id.clone(), f.default.clone())).collect();
        for (k, v) in values {
            if out.contains_key(k) || k == FIELD_SCALE || k == FIELD_OFFSET {
                out.insert(k.clone(), v.clone());
            }
        }
        out
    }
    pub fn default_duration(&self) -> Time {
        Time::from_secs(self.duration)
    }
    pub fn min_len(&self) -> Time {
        Time::from_secs(self.min_duration.unwrap_or(self.duration * 0.5).max(0.1))
    }
    /// Lay the template out. Fails only on values that can't be used (a color field that
    /// isn't a color).
    pub fn resolve(&self, values: &BTreeMap<String, String>, cx: &ResolveCtx) -> Result<Resolved, String> {
        Resolver::new(self, values, cx)?.run()
    }
}

/// A box in design units.
#[derive(Copy, Clone, Debug, PartialEq)]
struct R {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl R {
    fn at(&self, f: [f64; 2]) -> [f64; 2] {
        [self.x + f[0] * self.w, self.y + f[1] * self.h]
    }
    fn norm(&self) -> R {
        let (x0, x1) = if self.w < 0.0 { (self.x + self.w, self.x) } else { (self.x, self.x + self.w) };
        let (y0, y1) = if self.h < 0.0 { (self.y + self.h, self.y) } else { (self.y, self.y + self.h) };
        R { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }
}

/// Geometry of one placed layer.
#[derive(Clone, Debug)]
struct Placed {
    /// The layer's box (titles: the cap box), design units. Lines may have negative sizes.
    bx: R,
    /// What other layers measure from (titles with a background: the background box).
    visual: R,
    /// Crop reference: the box grown to cover strokes, shadows and boxes.
    crop: R,
    pivot: [f64; 2],
    content: Content,
    /// Images: base scale percent.
    base_scale: f64,
    /// Titles: block height (for rolls).
    block: Option<R>,
}

struct Resolver<'a> {
    t: &'a Template,
    cx: &'a ResolveCtx<'a>,
    vals: BTreeMap<String, String>,
    aspect: &'static str,
    /// Frame in design units.
    fw: f64,
    fh: f64,
    safe: R,
    k: f64,
    offset: [f64; 2],
}

impl<'a> Resolver<'a> {
    fn new(t: &'a Template, values: &BTreeMap<String, String>, cx: &'a ResolveCtx<'a>) -> Result<Self, String> {
        let vals = t.values(values);
        let aspect = aspect_of(cx.width, cx.height);
        let unit = cx.width.min(cx.height).max(1) as f64 / 1080.0;
        let (fw, fh) = (cx.width as f64 / unit, cx.height as f64 / unit);
        let [l, tp, r, b] = safe_insets(aspect);
        let safe = R { x: l, y: tp, w: fw - l - r, h: fh - tp - b };
        let k = vals.get(FIELD_SCALE).and_then(|v| v.trim().trim_end_matches('%').parse::<f64>().ok()).map(|v| (v / 100.0).clamp(0.1, 10.0)).unwrap_or(1.0);
        let offset = vals
            .get(FIELD_OFFSET)
            .and_then(|v| {
                let (a, b) = v.split_once(',')?;
                Some([a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?])
            })
            .unwrap_or([0.0, 0.0]);
        for f in &t.fields {
            if f.kind == FieldKind::Color && parse_color(&vals[&f.id]).is_none() {
                return Err(format!("{} isn't a color ({:?})", f.label, vals[&f.id]));
            }
        }
        Ok(Resolver { t, cx, vals, aspect, fw, fh, safe, k, offset })
    }

    fn color(&self, s: &str) -> Rgba {
        parse_color(&substitute(s, &self.vals)).unwrap_or(Rgba::WHITE)
    }

    fn layout(&self, l: &LayerSpec) -> Layout {
        match l.aspect.get(self.aspect) {
            Some(o) => l.layout.merged(o),
            None => l.layout.clone(),
        }
    }

    fn present(&self, l: &LayerSpec) -> bool {
        let filled = |f: &str| self.vals.get(f).map(|v| !v.trim().is_empty()).unwrap_or(false);
        if l.when.as_deref().map(|f| !filled(f)).unwrap_or(false) || l.unless.as_deref().map(filled).unwrap_or(false) {
            return false;
        }
        !self.layout(l).hidden.unwrap_or(false)
    }

    fn style(&self, l: &LayerSpec, lay: &Layout) -> TextStyle {
        let k = self.k;
        let st = l.style.clone().unwrap_or_default();
        let d = TextStyle::default();
        TextStyle {
            font: st.font.map(|f| substitute(&f, &self.vals)).unwrap_or(d.font),
            size: lay.font_size.or(st.size).unwrap_or(72.0) * k,
            weight: st.weight.unwrap_or(d.weight),
            italic: st.italic.unwrap_or(false),
            color: st.color.as_deref().map(|c| self.color(c)).unwrap_or(Rgba::WHITE),
            stroke: st.stroke.as_ref().map(|s| (self.color(&s.color), s.width * k)),
            shadow: st.shadow.as_ref().map(|s| Shadow { color: self.color(&s.color), offset: [s.offset[0] * k, s.offset[1] * k], blur: s.blur * k }),
            background: st.background.as_ref().map(|b| (self.color(&b.color), b.pad * k)),
            tracking: st.tracking.unwrap_or(0.0),
            line_height: st.line_height.unwrap_or(1.0),
            align: lay.align.or(st.align).unwrap_or(Align::Left),
            uppercase: st.uppercase.unwrap_or(false),
        }
    }

    /// Reference box, whether the safe-area offset applies, and the anchor point.
    fn reference(&self, lay: &Layout, placed: &HashMap<String, Placed>) -> Option<(R, bool)> {
        match &lay.rel {
            Some(r) => {
                let mut u: Option<R> = None;
                for id in rel_ids(r) {
                    let v = placed.get(id)?.visual.norm();
                    u = Some(match u {
                        None => v,
                        Some(a) => {
                            let (x0, y0) = (a.x.min(v.x), a.y.min(v.y));
                            let (x1, y1) = ((a.x + a.w).max(v.x + v.w), (a.y + a.h).max(v.y + v.h));
                            R { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
                        }
                    });
                }
                u.map(|u| (u, false))
            }
            None => match lay.area.unwrap_or_default() {
                Area::Safe => Some((self.safe, true)),
                Area::Frame => Some((R { x: 0.0, y: 0.0, w: self.fw, h: self.fh }, false)),
            },
        }
    }

    fn point(&self, lay: &Layout, rf: R, shift: bool) -> ([f64; 2], [f64; 2]) {
        let anchor = lay.anchor.unwrap_or_default().frac();
        let a = rf.at(anchor);
        let at = lay.at.unwrap_or([Len::ZERO, Len::ZERO]);
        let mut p = [a[0] + at[0].of(rf.w, self.k), a[1] + at[1].of(rf.h, self.k)];
        if shift {
            p[0] += self.offset[0];
            p[1] += self.offset[1];
        }
        (p, lay.origin.unwrap_or(anchor))
    }

    fn place(&self, l: &LayerSpec, placed: &HashMap<String, Placed>) -> Option<Placed> {
        let lay = self.layout(l);
        let k = self.k;
        if matches!(l.kind, LayerKind::Generator | LayerKind::Adjustment) {
            let mut full = R { x: 0.0, y: 0.0, w: self.fw, h: self.fh };
            // With a size or a reference they're cropped to a box (frosted panels, blocks).
            if lay.size.is_some() || lay.rel.is_some() {
                let (rf, shift) = self.reference(&lay, placed)?;
                let (p, origin) = self.point(&lay, rf, shift);
                let size = lay.size.unwrap_or([Len::pct(100.0), Len::pct(100.0)]);
                let (w, h) = (size[0].of(rf.w, k).abs(), size[1].of(rf.h, k).abs());
                full = R { x: p[0] - origin[0] * w, y: p[1] - origin[1] * h, w, h };
            }
            let content = if l.kind == LayerKind::Adjustment {
                Content::Adjustment
            } else {
                let kind = l.generator.clone().unwrap_or_else(|| "razor.gen.solid".into());
                let d = crate::registry::get(&kind)?;
                let mut params: BTreeMap<String, Value> = d.params.iter().map(|p| (p.name.to_string(), p.default.clone())).collect();
                for (n, v) in &l.params {
                    if let Some(pd) = d.param_desc(n) {
                        if let Some(v) = json_value(v, &pd.default, &self.vals) {
                            params.insert(n.clone(), v);
                        }
                    }
                }
                if let Some(c) = &l.color {
                    params.insert("color".into(), Value::Color(self.color(c)));
                }
                Content::Generator { kind, params }
            };
            let pivot = full.at(lay.pivot.or(l.pivot).unwrap_or([0.5, 0.5]));
            return Some(Placed { bx: full, visual: full, crop: full, pivot, content, base_scale: 100.0, block: None });
        }
        let (rf, shift) = self.reference(&lay, placed)?;
        let (p, origin) = self.point(&lay, rf, shift);
        match l.kind {
            LayerKind::Title => {
                let text = substitute(l.text.as_deref().unwrap_or(""), &self.vals);
                if text.trim().is_empty() {
                    return None;
                }
                let mut style = self.style(l, &lay);
                // Wrap against the area (a title placed next to another isn't squeezed to it).
                let area_w = match lay.area.unwrap_or_default() {
                    Area::Safe => self.safe.w,
                    Area::Frame => self.fw,
                };
                let wrap = lay.max_width.map(|m| m.of(area_w, k)).unwrap_or(area_w).max(1.0);
                let mut tb = self.cx.measure.measure(&text, &style, Some(wrap));
                if let Some(sh) = &l.shrink {
                    let min = sh.min_size * k;
                    for _ in 0..40 {
                        let lines_ok = sh.max_lines.map(|n| tb.lines <= n).unwrap_or(true);
                        let width_ok = tb.block[0] <= wrap + 0.5;
                        if (lines_ok && width_ok) || style.size <= min {
                            break;
                        }
                        style.size = (style.size * 0.94).max(min);
                        tb = self.cx.measure.measure(&text, &style, Some(wrap));
                    }
                }
                let caps = [tb.caps[2] - tb.caps[0], tb.caps[3] - tb.caps[1]];
                let pad = style.background.map(|(_, p)| p).unwrap_or(0.0);
                // The box the eye sees: the background box when there is one.
                let (vis_size, vis_off) = if style.background.is_some() {
                    // Background box = block grown by pad; place it relative to the caps box.
                    ([tb.block[0] + 2.0 * pad, tb.block[1] + 2.0 * pad], [tb.caps[0] + pad, tb.caps[1] + pad])
                } else {
                    (caps, [0.0, 0.0])
                };
                let vis_tl = [p[0] - origin[0] * vis_size[0], p[1] - origin[1] * vis_size[1]];
                let caps_tl = [vis_tl[0] + vis_off[0], vis_tl[1] + vis_off[1]];
                let block_tl = [caps_tl[0] - tb.caps[0], caps_tl[1] - tb.caps[1]];
                let center = [block_tl[0] + tb.block[0] / 2.0, block_tl[1] + tb.block[1] / 2.0];
                let bx = R { x: caps_tl[0], y: caps_tl[1], w: caps[0], h: caps[1] };
                let visual = R { x: vis_tl[0], y: vis_tl[1], w: vis_size[0], h: vis_size[1] };
                let block = R { x: block_tl[0], y: block_tl[1], w: tb.block[0], h: tb.block[1] };
                let grow = style.stroke.map(|s| s.1).unwrap_or(0.0)
                    + style.shadow.as_ref().map(|s| s.offset[0].abs().max(s.offset[1].abs()) + s.blur * 1.5).unwrap_or(0.0)
                    + pad
                    + 0.25 * style.size;
                let crop = R { x: block.x - grow, y: block.y - grow, w: block.w + 2.0 * grow, h: block.h + 2.0 * grow };
                let pivot = visual.at(lay.pivot.or(l.pivot).unwrap_or(origin));
                let title = Title {
                    text,
                    style,
                    position: [center[0] / self.fw, center[1] / self.fh],
                    max_width: wrap / self.fw,
                    anim_in: l.text_in.unwrap_or(TextAnim::None),
                    anim_out: l.text_out.unwrap_or(TextAnim::None),
                    anim_duration: Time::from_secs(l.text_anim_dur.unwrap_or(0.4)),
                };
                Some(Placed { bx, visual, crop, pivot, content: Content::Title(title), base_scale: 100.0, block: Some(block) })
            }
            LayerKind::Shape => {
                let sh = l.shape.as_ref()?;
                let size = lay.size.unwrap_or([Len::pct(100.0), Len::pct(100.0)]);
                let (w, h) = (size[0].of(rf.w, k), size[1].of(rf.h, k));
                let bx = R { x: p[0] - origin[0] * w, y: p[1] - origin[1] * h, w, h };
                let stroke = sh.stroke.as_ref().map(|s| (self.color(&s.color), s.width * k));
                let kind = match sh.kind {
                    ShapeKindSpec::Rect => ShapeKind::Rect { corner_radius: lay.radius.unwrap_or(sh.radius) * k },
                    ShapeKindSpec::Ellipse => ShapeKind::Ellipse,
                    ShapeKindSpec::Line => ShapeKind::Line,
                };
                let shape = Shape {
                    kind,
                    rect: [bx.x / self.fw, bx.y / self.fh, bx.w / self.fw, bx.h / self.fh],
                    fill: sh.fill.as_deref().map(|c| self.color(c)),
                    stroke,
                };
                let grow = stroke.map(|s| s.1).unwrap_or(0.0) + if sh.kind == ShapeKindSpec::Line { 6.0 * k } else { 2.0 };
                let n = bx.norm();
                let crop = R { x: n.x - grow, y: n.y - grow, w: n.w + 2.0 * grow, h: n.h + 2.0 * grow };
                let pivot = bx.at(lay.pivot.or(l.pivot).unwrap_or(origin));
                Some(Placed { bx, visual: bx, crop, pivot, content: Content::Shape(shape), base_scale: 100.0, block: None })
            }
            LayerKind::Image => {
                let path = substitute(l.image.as_deref().unwrap_or(""), &self.vals);
                if path.trim().is_empty() {
                    return None;
                }
                let (media, px) = (self.cx.image)(path.trim())?;
                let size = lay.size.unwrap_or([Len::pct(100.0), Len::pct(100.0)]);
                let (w, h) = (size[0].of(rf.w, k).abs(), size[1].of(rf.h, k).abs());
                let slot = R { x: p[0] - origin[0] * w, y: p[1] - origin[1] * h, w, h };
                // Contain the picture in its slot, pushed toward the origin side.
                let (iw, ih) = (px[0].max(1) as f64, px[1].max(1) as f64);
                let fit = (w / iw).min(h / ih);
                let (sw, sh) = (iw * fit, ih * fit);
                let bx = R { x: slot.x + (w - sw) * origin[0], y: slot.y + (h - sh) * origin[1], w: sw, h: sh };
                // The renderer first fits the picture to the frame, then scales it.
                let frame_fit = (self.fw / iw).min(self.fh / ih);
                let base_scale = 100.0 * fit / frame_fit;
                let pivot = bx.at(lay.pivot.or(l.pivot).unwrap_or([0.5, 0.5]));
                Some(Placed { bx, visual: bx, crop: bx, pivot, content: Content::Image { media }, base_scale, block: None })
            }
            LayerKind::Generator | LayerKind::Adjustment => unreachable!(),
        }
    }

    fn timing(&self, l: &LayerSpec) -> Option<(Time, Time)> {
        if let Some(s) = (self.cx.span)(&l.id) {
            return Some(s);
        }
        let len = self.cx.duration.secs();
        let a = l.t_in.resolve(len).clamp(0.0, len);
        let b = l.t_out.resolve(len).clamp(0.0, len);
        if b - a < 0.04 {
            return None;
        }
        Some((Time::from_secs(a), Time::from_secs(b - a)))
    }

    fn run(&self) -> Result<Resolved, String> {
        // Place in dependency order, keep stack order.
        let mut placed: HashMap<String, Placed> = HashMap::new();
        let mut gone: Vec<&str> = Vec::new();
        let present: Vec<&LayerSpec> = self.t.layers.iter().filter(|l| self.present(l)).collect();
        for l in &self.t.layers {
            if !present.iter().any(|p| p.id == l.id) {
                gone.push(&l.id);
            }
        }
        let mut todo: Vec<&LayerSpec> = present.clone();
        while !todo.is_empty() {
            let before = todo.len();
            let mut next = Vec::new();
            for l in todo {
                let rel = self.layout(l).rel.unwrap_or_default();
                let ids: Vec<&str> = rel_ids(&rel).collect();
                match () {
                    _ if ids.iter().any(|r| gone.contains(r)) => gone.push(&l.id),
                    _ if ids.iter().any(|r| !placed.contains_key(*r)) => next.push(l),
                    _ => match self.place(l, &placed) {
                        Some(p) => {
                            placed.insert(l.id.clone(), p);
                        }
                        None => gone.push(&l.id),
                    },
                }
            }
            if next.len() == before {
                return Err(format!("{}: layers placed relative to each other in a loop", self.t.id));
            }
            todo = next;
        }
        let mut layers = Vec::new();
        for l in &self.t.layers {
            let Some(p) = placed.get(&l.id) else { continue };
            let Some((start, duration)) = self.timing(l) else { continue };
            layers.push(self.finish(l, p, start, duration));
        }
        Ok(Resolved { aspect: self.aspect, layers, fields: self.vals.clone() })
    }

    fn finish(&self, l: &LayerSpec, p: &Placed, start: Time, duration: Time) -> ResolvedLayer {
        let len = duration.secs();
        let (fw, fh) = (self.fw, self.fh);
        let pivot = [p.pivot[0] / fw, p.pivot[1] / fh];
        let image = matches!(p.content, Content::Image { .. });
        let fills = matches!(p.content, Content::Generator { .. } | Content::Adjustment);
        let frame = R { x: 0.0, y: 0.0, w: fw, h: fh };
        // Generators and adjustment layers fill the frame unless their layout gave them a box.
        let full = fills && p.bx == frame;
        let boxed = fills && !full;
        // Animated params in the layer's own units, then converted.
        let mut tracks: BTreeMap<String, Vec<(f64, KeyValue, Interp)>> = BTreeMap::new();
        for (m, exit) in [(&l.enter, false), (&l.exit, true)] {
            if let Some(m) = m {
                for (param, keys) in preset_keys(&m.spec(), exit, len) {
                    tracks.entry(param).or_default().extend(keys);
                }
            }
        }
        for (param, keys) in &l.keys {
            let v: Vec<(f64, KeyValue, Interp)> = keys
                .iter()
                .map(|k| (k.t.resolve(len).clamp(0.0, len), k.v, k.ease.as_deref().and_then(ease).unwrap_or(Interp::Linear)))
                .collect();
            tracks.insert(param.clone(), v);
        }
        if l.roll {
            if let Some(b) = p.block {
                // From the block's top at the frame bottom to its bottom past the frame top.
                // Offsets are scaled by `_scale` later; these are absolute.
                let down = (fh - b.y) / self.k;
                let up = -(b.y + b.h) / self.k;
                tracks.insert("offset".into(), vec![(0.0, KeyValue::Pair([0.0, down]), Interp::Linear), (len, KeyValue::Pair([0.0, up]), Interp::Linear)]);
            }
        }
        for keys in tracks.values_mut() {
            keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        let mut transform: BTreeMap<String, Param> = BTreeMap::new();
        let num = |v: &KeyValue| match v {
            KeyValue::Num(x) => *x,
            KeyValue::Pair(p) => p[0],
        };
        let pair = |v: &KeyValue| match v {
            KeyValue::Pair(p) => *p,
            KeyValue::Num(x) => [*x, *x],
        };
        let mk = |keys: &[(f64, KeyValue, Interp)], f: &dyn Fn(&KeyValue) -> Value, rest: Value| -> Param {
            if keys.is_empty() {
                return Param::new(rest);
            }
            let mut out = Param::new(f(&keys[0].1));
            for (t, v, i) in keys {
                out.set_key(Time::from_secs(*t), f(v), *i);
            }
            out
        };
        // Position and pivot.
        let base_pos = if image { [(p.bx.x + p.bx.w / 2.0) / fw, (p.bx.y + p.bx.h / 2.0) / fh] } else { pivot };
        if !full {
            let anchor = if image {
                // Item frame is the picture itself: its pivot as a fraction of it.
                self.layout(l).pivot.or(l.pivot).unwrap_or([0.5, 0.5])
            } else {
                pivot
            };
            let pos_at = if image { [(p.bx.x + p.bx.w * anchor[0]) / fw, (p.bx.y + p.bx.h * anchor[1]) / fh] } else { base_pos };
            let off = tracks.get("offset").cloned().unwrap_or_default();
            let k = self.k;
            transform.insert(
                "position".into(),
                mk(&off, &|v| {
                    let d = pair(v);
                    Value::Vec2([pos_at[0] + d[0] * k / fw, pos_at[1] + d[1] * k / fh])
                }, Value::Vec2(pos_at)),
            );
            transform.insert("anchor".into(), Param::new(Value::Vec2(anchor)));
        }
        if image {
            transform.insert("fit".into(), Param::new(Value::Choice("fit".into())));
        }
        let bs = p.base_scale;
        for name in ["scale", "scale_x", "scale_y"] {
            let keys = tracks.get(name).cloned().unwrap_or_default();
            let base = if name == "scale" { bs } else { 100.0 };
            if !keys.is_empty() || base != 100.0 {
                transform.insert(name.into(), mk(&keys, &|v| Value::Float(num(v) * base / 100.0), Value::Float(base)));
            }
        }
        let rot = l.rotate;
        let rkeys = tracks.get("rotation").cloned().unwrap_or_default();
        if !rkeys.is_empty() || rot != 0.0 {
            transform.insert("rotation".into(), mk(&rkeys, &|v| Value::Float(rot + num(v)), Value::Float(rot)));
        }
        // Crops are in the layer's own box; the item frame is the whole canvas (except images).
        // 0 and 100 sit on the box grown to cover strokes and shadows, values between on the
        // box the eye sees (so 50 cuts a title through the middle of its capitals).
        let c = p.crop.norm();
        let v = p.visual.norm();
        for (name, lo, span, vlo, vspan, total) in [
            ("crop_left", c.x, c.w, v.x, v.w, fw),
            ("crop_right", fw - (c.x + c.w), c.w, fw - (v.x + v.w), v.w, fw),
            ("crop_top", c.y, c.h, v.y, v.h, fh),
            ("crop_bottom", fh - (c.y + c.h), c.h, fh - (v.y + v.h), v.h, fh),
        ] {
            let keys = tracks.get(name);
            if keys.is_none() && !boxed {
                continue;
            }
            let conv = |v: &KeyValue| {
                let pct = num(v).clamp(0.0, 100.0);
                if image || full {
                    return Value::Float(pct);
                }
                let edge = if pct <= 0.0 || pct >= 100.0 { lo.max(0.0) + span * pct / 100.0 } else { vlo + vspan * pct / 100.0 };
                Value::Float((edge / total * 100.0).clamp(0.0, 100.0))
            };
            let rest = conv(&KeyValue::Num(0.0));
            transform.insert(name.into(), mk(keys.map(|k| k.as_slice()).unwrap_or(&[]), &conv, rest));
        }
        let base_op = l.opacity.clamp(0.0, 100.0);
        let okeys = tracks.get("opacity").cloned().unwrap_or_default();
        let opacity = mk(&okeys, &|v| Value::Float((num(v) * base_op / 100.0).clamp(0.0, 100.0)), Value::Float(base_op));
        let n = p.bx.norm();
        let name = if l.name.is_empty() { format!("{}: {}", self.t.name, l.id) } else { l.name.clone() };
        ResolvedLayer {
            id: l.id.clone(),
            name,
            start,
            duration,
            content: p.content.clone(),
            transform,
            opacity,
            blend: l.blend.clone(),
            effects: l
                .effects
                .iter()
                .map(|e| EffectSpec { kind: e.kind.clone(), params: e.params.iter().map(|(k, v)| (k.clone(), subst_json(v, &self.vals))).collect() })
                .collect(),
            bounds: [n.x / fw, n.y / fh, (n.x + n.w) / fw, (n.y + n.h) / fh],
        }
    }
}

/// Layer ids in a `rel` ("name" or "name,role").
fn rel_ids(r: &str) -> impl Iterator<Item = &str> {
    r.split(',').map(str::trim).filter(|s| !s.is_empty())
}

fn subst_json(v: &serde_json::Value, vals: &BTreeMap<String, String>) -> serde_json::Value {
    match v {
        serde_json::Value::String(s) => serde_json::Value::String(substitute(s, vals)),
        v => v.clone(),
    }
}

/// A JSON param value as a `Value` of the descriptor default's kind.
pub fn json_value(v: &serde_json::Value, like: &Value, vals: &BTreeMap<String, String>) -> Option<Value> {
    use serde_json::Value as J;
    Some(match (like, v) {
        (Value::Float(_), J::Number(n)) => Value::Float(n.as_f64()?),
        (Value::Int(_), J::Number(n)) => Value::Int(n.as_f64()?.round() as i64),
        (Value::Bool(_), J::Bool(b)) => Value::Bool(*b),
        (Value::Color(_), J::String(s)) => Value::Color(parse_color(&substitute(s, vals))?),
        (Value::Vec2(_), J::Array(a)) if a.len() == 2 => Value::Vec2([a[0].as_f64()?, a[1].as_f64()?]),
        (Value::Text(_), J::String(s)) => Value::Text(substitute(s, vals)),
        (Value::Choice(_), J::String(s)) => Value::Choice(s.clone()),
        (Value::Path(_), J::String(s)) => Value::Path(substitute(s, vals)),
        _ => return None,
    })
}

/// Keys a motion preset makes, in layer units: (param, [(secs, value, ease into next)]).
/// Values are percent (opacity, scale, crop) or design-unit offsets.
fn preset_keys(m: &MotionSpec, exit: bool, len: f64) -> Vec<(String, Vec<(f64, KeyValue, Interp)>)> {
    use KeyValue::{Num, Pair};
    let p = m.preset.as_str();
    let dur = m.dur.unwrap_or(match (p, exit) {
        ("pop" | "punch", false) => 0.4,
        (_, false) => 0.55,
        (_, true) => 0.35,
    });
    let delay = m.delay.unwrap_or(0.0);
    let dist = m.dist.unwrap_or(48.0);
    let enter_ease = m.ease.as_deref().and_then(ease).unwrap_or_else(|| ease(if p == "pop" { "out_back" } else { "out_expo" }).unwrap());
    let exit_ease = m.ease.as_deref().and_then(ease).unwrap_or_else(|| ease("in_cubic").unwrap());
    let (t0, t1) = if exit {
        let b = (len - delay).clamp(0.0, len);
        ((b - dur).max(0.0), b)
    } else {
        let a = delay.clamp(0.0, len);
        (a, (a + dur).min(len))
    };
    // (param, hidden value, shown value)
    let mut moves: Vec<(&str, KeyValue, KeyValue, Option<Interp>)> = Vec::new();
    let slide = |dx: f64, dy: f64| (Pair([dx, dy]), Pair([0.0, 0.0]));
    match (p, exit) {
        ("fade", _) => moves.push(("opacity", Num(0.0), Num(100.0), None)),
        ("wipe_right", false) | ("wipe_left", true) => moves.push(("crop_right", Num(100.0), Num(0.0), None)),
        ("wipe_left", false) | ("wipe_right", true) => moves.push(("crop_left", Num(100.0), Num(0.0), None)),
        ("wipe_up", false) | ("wipe_down", true) => moves.push(("crop_top", Num(100.0), Num(0.0), None)),
        ("wipe_down", false) | ("wipe_up", true) => moves.push(("crop_bottom", Num(100.0), Num(0.0), None)),
        ("grow", _) => moves.push(("scale", Num(0.0), Num(100.0), None)),
        ("grow_x", _) => moves.push(("scale_x", Num(0.0), Num(100.0), None)),
        ("grow_y", _) => moves.push(("scale_y", Num(0.0), Num(100.0), None)),
        ("pop", false) => {
            moves.push(("scale", Num(55.0), Num(100.0), None));
            moves.push(("opacity", Num(0.0), Num(100.0), ease("out_cubic")));
        }
        ("pop", true) => {
            moves.push(("scale", Num(80.0), Num(100.0), None));
            moves.push(("opacity", Num(0.0), Num(100.0), None));
        }
        ("punch", _) => {
            moves.push(("scale", Num(if exit { 112.0 } else { 135.0 }), Num(100.0), ease(if exit { "in_cubic" } else { "out_quart" })));
            moves.push(("opacity", Num(0.0), Num(100.0), ease(if exit { "in_cubic" } else { "out_cubic" })));
        }
        ("slide_up" | "rise", _) => {
            let d = if p == "rise" { m.dist.unwrap_or(28.0) } else { dist };
            let (h, s) = if exit { slide(0.0, -d) } else { slide(0.0, d) };
            moves.push(("offset", h, s, None));
            moves.push(("opacity", Num(0.0), Num(100.0), ease(if exit { "in_cubic" } else { "out_cubic" })));
        }
        ("slide_down", _) => {
            let (h, s) = if exit { slide(0.0, dist) } else { slide(0.0, -dist) };
            moves.push(("offset", h, s, None));
            moves.push(("opacity", Num(0.0), Num(100.0), ease(if exit { "in_cubic" } else { "out_cubic" })));
        }
        ("slide_left", _) => {
            let (h, s) = if exit { slide(-dist, 0.0) } else { slide(dist, 0.0) };
            moves.push(("offset", h, s, None));
            moves.push(("opacity", Num(0.0), Num(100.0), ease(if exit { "in_cubic" } else { "out_cubic" })));
        }
        ("slide_right", _) => {
            let (h, s) = if exit { slide(dist, 0.0) } else { slide(-dist, 0.0) };
            moves.push(("offset", h, s, None));
            moves.push(("opacity", Num(0.0), Num(100.0), ease(if exit { "in_cubic" } else { "out_cubic" })));
        }
        _ => {}
    }
    moves
        .into_iter()
        .map(|(param, hidden, shown, e)| {
            let keys = if exit {
                vec![(t0, shown, e.unwrap_or(exit_ease)), (t1, hidden, Interp::Linear)]
            } else {
                // Opacity on pops and slides finishes early so the move reads as one.
                let t1b = if e.is_some() && param == "opacity" { t0 + (t1 - t0) * 0.6 } else { t1 };
                vec![(t0, hidden, e.unwrap_or(enter_ease)), (t1b, shown, Interp::Linear)]
            };
            (param.to_string(), keys)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_times_and_keys_parse_and_round_trip() {
        assert_eq!(Len::parse("100%+24"), Some(Len { pct: 100.0, px: 24.0 }));
        assert_eq!(Len::parse("50%"), Some(Len::pct(50.0)));
        assert_eq!(Len::parse("-12"), Some(Len::px(-12.0)));
        assert_eq!(Len::parse("100% - 8"), Some(Len { pct: 100.0, px: -8.0 }));
        assert_eq!(TimeRef::parse("end-0.5"), Some(TimeRef::before_end(0.5)));
        assert_eq!(TimeRef::before_end(0.5).resolve(4.0), 3.5);
        let k: KeySpec = serde_json::from_str(r#"["end-0.3", [0, 40], "in_cubic"]"#).unwrap();
        assert_eq!(k.t, TimeRef::before_end(0.3));
        assert_eq!(k.v, KeyValue::Pair([0.0, 40.0]));
        let back: KeySpec = serde_json::from_str(&serde_json::to_string(&k).unwrap()).unwrap();
        assert_eq!(back, k);
        let l: Len = serde_json::from_str(&serde_json::to_string(&Len { pct: 100.0, px: -8.0 }).unwrap()).unwrap();
        assert_eq!(l, Len { pct: 100.0, px: -8.0 });
    }

    #[test]
    fn substitution_and_colors() {
        let mut v = BTreeMap::new();
        v.insert("name".to_string(), "Ibi".to_string());
        v.insert("accent".to_string(), "#E25A28".to_string());
        assert_eq!(substitute("#{name} {nope} {", &v), "#Ibi {nope} {");
        assert_eq!(placeholders("{a} and {b_2} {"), vec!["a", "b_2"]);
        let c = parse_color(&substitute("{accent}@0.5", &v)).unwrap();
        assert!((c.a - 0.5).abs() < 1e-6 && (c.r - 226.0 / 255.0).abs() < 1e-6);
        assert!(parse_color("nope").is_none());
    }

    #[test]
    fn aspects() {
        assert_eq!(aspect_of(1920, 1080), "16:9");
        assert_eq!(aspect_of(1080, 1920), "9:16");
        assert_eq!(aspect_of(1080, 1080), "1:1");
        assert_eq!(aspect_of(1080, 1350), "4:5");
        assert_eq!(aspect_of(3840, 2160), "16:9");
    }

    fn sample() -> Template {
        Template::from_json(
            r##"{
            "id": "test-lower-third", "name": "Test", "duration": 5,
            "fields": [
                {"id": "name", "label": "Name", "type": "text", "default": "Baron Gartner"},
                {"id": "accent", "label": "Accent", "type": "color", "default": "#F2A93B"}
            ],
            "layers": [
                {"id": "plate", "type": "shape", "shape": {"kind": "rect", "fill": "{accent}"},
                 "layout": {"rel": "name", "anchor": "center", "size": ["100%+48", "100%+32"]},
                 "enter": "wipe_right", "exit": "fade"},
                {"id": "name", "type": "title", "text": "{name}", "in": 0.2,
                 "style": {"size": 64, "color": "#000000"},
                 "layout": {"anchor": "bottom_left", "at": [0, -40]},
                 "aspect": {"9:16": {"anchor": "bottom", "font_size": 80}}}
            ]}"##,
        )
        .unwrap()
    }

    fn cx<'a>(w: u32, h: u32, m: &'a dyn TextMeasure) -> ResolveCtx<'a> {
        ResolveCtx { width: w, height: h, duration: Time::from_secs(5.0), measure: m, image: &|_| None, span: &|_| None }
    }

    #[test]
    fn layout_follows_anchors_and_aspects() {
        let t = sample();
        let m = EstimateMeasure;
        let r = t.resolve(&BTreeMap::new(), &cx(1920, 1080, &m)).unwrap();
        assert_eq!(r.aspect, "16:9");
        let name = &r.layers[1];
        // Cap box bottom-left sits 40 units above the safe area's bottom-left corner.
        let b = name.bounds;
        assert!((b[0] * 1920.0 - 96.0).abs() < 1e-6, "{b:?}");
        assert!((b[3] * 1080.0 - (1080.0 - 64.0 - 40.0)).abs() < 1e-6, "{b:?}");
        // The plate hugs it with 24 and 16 of padding.
        let p = r.layers[0].bounds;
        assert!(((b[0] - p[0]) * 1920.0 - 24.0).abs() < 1e-6);
        assert!(((p[3] - b[3]) * 1080.0 - 16.0).abs() < 1e-6);
        assert_eq!(name.start, Time::from_secs(0.2));
        // On a reel the name is centered and bigger.
        let v = t.resolve(&BTreeMap::new(), &cx(1080, 1920, &m)).unwrap();
        let vb = v.layers[1].bounds;
        let mid = (64.0 + (1080.0 - 140.0)) / 2.0 / 1080.0;
        assert!(((vb[0] + vb[2]) / 2.0 - mid).abs() < 1e-9);
        let Content::Title(tt) = &v.layers[1].content else { panic!() };
        assert_eq!(tt.style.size, 80.0);
    }

    #[test]
    fn crops_and_offsets_turn_into_keys() {
        let t = sample();
        let m = EstimateMeasure;
        let mut vals = BTreeMap::new();
        vals.insert(FIELD_OFFSET.to_string(), "10,-20".to_string());
        let r = t.resolve(&vals, &cx(1920, 1080, &m)).unwrap();
        let plate = &r.layers[0];
        let crop = &plate.transform["crop_right"];
        assert_eq!(crop.keys.len(), 2);
        // Fully cropped at the start: the crop edge is at the plate's left (grown) edge.
        let x0 = plate.bounds[0];
        assert!((crop.keys[0].v.f() / 100.0 - (1.0 - (x0 - 2.0 / 1920.0))).abs() < 1e-6);
        assert_eq!(plate.opacity.keys.len(), 2);
        let base = t.resolve(&BTreeMap::new(), &cx(1920, 1080, &m)).unwrap();
        assert!(((r.layers[1].bounds[0] - base.layers[1].bounds[0]) * 1920.0 - 10.0).abs() < 1e-6);
        assert!(((r.layers[1].bounds[1] - base.layers[1].bounds[1]) * 1080.0 + 20.0).abs() < 1e-6);
    }

    #[test]
    fn blank_text_drops_dependents_and_bad_templates_fail() {
        let t = sample();
        let m = EstimateMeasure;
        let mut vals = BTreeMap::new();
        vals.insert("name".to_string(), "  ".to_string());
        let r = t.resolve(&vals, &cx(1080, 1080, &m)).unwrap();
        assert!(r.layers.is_empty());
        let bad = r##"{"id": "Bad Id", "name": "x", "duration": 0, "fields": [{"id":"c","label":"C","type":"color","default":"red"}],
            "layers": [{"id": "a", "type": "shape", "layout": {"rel": "b"}}, {"id": "a", "type": "title", "text": "{nope}"}]}"##;
        let e = Template::from_json(bad).unwrap_err();
        for want in ["lowercase", "duration", "isn't a color", "twice", "needs shape", "isn't a field", "rel b"] {
            assert!(e.contains(want), "missing {want:?} in:\n{e}");
        }
    }
}
