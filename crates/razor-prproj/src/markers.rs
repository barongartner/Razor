//! Markers. A `Markers` object lists `<Marker><First>guid</First><Second ObjectRef/></Marker>`
//! pairs; each `Marker` object holds a JSON blob:
//! `{"DVAMarker":{"mName":..,"mComment":..,"mStartTime":{"ticks":N},"mDuration":{"ticks":N},
//! "mType":"Comment|Chapter|Segmentation|WebLink","mLocation":url,"mCuePointList":[{"mValue":
//! "{\"color\":packed}"}]}}`. The color is a packed 0xAABBGGRR from an eight-entry palette;
//! a marker with no stored color uses its type's default (Comment green, Chapter red,
//! Segmentation magenta, WebLink orange).

use crate::graph::Graph;
use crate::xml::El;
use razor_core::{Label, MarkerKind};
use serde_json::Value as J;

#[derive(Clone, Debug, PartialEq)]
pub struct PMarker {
    pub name: String,
    pub comment: String,
    pub start: i64,
    pub duration: i64,
    pub kind: String,
    pub url: String,
    pub color: Label,
}

impl PMarker {
    pub fn razor_kind(&self) -> MarkerKind {
        match self.kind.as_str() {
            "Chapter" => MarkerKind::Chapter,
            _ => MarkerKind::Standard,
        }
    }
    /// The note Razor shows: the comment, plus the link of a web link marker.
    pub fn note(&self) -> String {
        match (self.comment.is_empty(), self.url.is_empty()) {
            (_, true) => self.comment.clone(),
            (true, false) => self.url.clone(),
            (false, false) => format!("{}\n{}", self.comment, self.url),
        }
    }
}

/// Premiere's marker palette (packed 0xAABBGGRR) to Razor labels.
fn palette(packed: u64) -> Option<Label> {
    Some(match packed {
        4281828977 => Label::Green,
        4281740498 => Label::Red,
        4289825711 => Label::Pink, // magenta
        4280578025 => Label::Orange,
        4281049552 => Label::Yellow,
        4294967295 => Label::Gray, // white: Razor has no white label
        4294741314 => Label::Blue,
        4292277273 => Label::Cyan,
        _ => return None,
    })
}

/// Nearest Razor label for any packed color (custom colors from newer versions).
fn nearest(packed: u64) -> Label {
    let r = (packed & 0xff) as f64;
    let g = ((packed >> 8) & 0xff) as f64;
    let b = ((packed >> 16) & 0xff) as f64;
    crate::labels::nearest_rgb(r, g, b)
}

fn default_color(kind: &str) -> Label {
    match kind {
        "Chapter" => Label::Red,
        "Segmentation" => Label::Pink,
        "WebLink" => Label::Orange,
        _ => Label::Green,
    }
}

fn ticks(v: Option<&J>) -> i64 {
    let Some(v) = v else { return 0 };
    let t = v.get("ticks").unwrap_or(v);
    match t {
        J::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        J::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// Parse one `DVAMarker` blob.
pub fn parse_blob(json: &str) -> Option<PMarker> {
    let v: J = serde_json::from_str(json).ok()?;
    let m = v.get("DVAMarker").unwrap_or(&v);
    let s = |k: &str| m.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let kind = s("mType");
    let mut color = None;
    if let Some(list) = m.get("mCuePointList").and_then(|l| l.as_array()) {
        for cue in list {
            let Some(raw) = cue.get("mValue").and_then(|x| x.as_str()) else { continue };
            let Ok(val) = serde_json::from_str::<J>(raw) else { continue };
            if let Some(c) = val.get("color").and_then(|c| c.as_u64()) {
                color = Some(palette(c).unwrap_or_else(|| nearest(c)));
            }
        }
    }
    Some(PMarker {
        name: s("mName"),
        comment: s("mComment"),
        start: ticks(m.get("mStartTime")),
        duration: ticks(m.get("mDuration")).max(0),
        color: color.unwrap_or_else(|| default_color(&kind)),
        kind: if kind.is_empty() { "Comment".into() } else { kind },
        url: s("mLocation"),
    })
}

/// Markers of an owner (sequence or clip) through `MarkerOwner/Markers`. Also returns the
/// key of the `Markers` object, so shared collections are read once.
pub fn of_owner<'a>(g: &Graph<'a>, owner: El<'a>) -> (Option<&'a str>, Vec<PMarker>) {
    let Some(r) = owner.path("MarkerOwner/Markers") else { return (None, Vec::new()) };
    let key = Graph::ref_key(r);
    let Some(coll) = g.deref(r) else { return (key, Vec::new()) };
    (key, of_collection(g, coll))
}

pub fn of_collection<'a>(g: &Graph<'a>, coll: El<'a>) -> Vec<PMarker> {
    let mut out = Vec::new();
    let Some(list) = coll.child("Markers") else { return out };
    for pair in list.children_named("Marker") {
        let Some(m) = pair.child("Second").and_then(|s| g.deref(s)) else { continue };
        if let Some(pm) = m.child_text("DVAMarker").and_then(parse_blob) {
            out.push(pm);
        }
    }
    out.sort_by_key(|m| m.start);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_marker_blobs() {
        let m = parse_blob(r#"{"DVAMarker":{"mComment":"with end","mCuePointList":[{"mKey":"keywordExtDVAv1_x","mValue":"{\"color\":4281740498}"}],"mDuration":{"ticks":254016000000},"mMarkerID":"f49","mName":"comment","mStartTime":{"ticks":127008000000},"mType":"Comment"}}"#).unwrap();
        assert_eq!(m.name, "comment");
        assert_eq!(m.comment, "with end");
        assert_eq!(m.start, 127_008_000_000);
        assert_eq!(m.duration, 254_016_000_000);
        assert_eq!(m.color, Label::Red);
        assert_eq!(m.razor_kind(), MarkerKind::Standard);

        let c = parse_blob(r#"{"DVAMarker":{"mMarkerID":"a","mName":"chapter","mStartTime":{"ticks":"254016000000"},"mType":"Chapter"}}"#).unwrap();
        assert_eq!(c.start, 254_016_000_000);
        assert_eq!(c.color, Label::Red);
        assert_eq!(c.razor_kind(), MarkerKind::Chapter);

        let w = parse_blob(r#"{"DVAMarker":{"mLocation":"https://example.com","mName":"web","mStartTime":{"ticks":0},"mType":"WebLink","mCuePointList":[{"mValue":"{\"color\":4294741314}"}]}}"#).unwrap();
        assert_eq!(w.color, Label::Blue);
        assert_eq!(w.note(), "https://example.com");
        assert_eq!(parse_blob(r#"{"DVAMarker":{"mType":"Comment"}}"#).unwrap().color, Label::Green);
    }
}
