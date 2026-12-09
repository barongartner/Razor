//! AI masks: person matting and object masks from clicks (Resolve's Magic Mask, Premiere's
//! Object Masking, Final Cut's Magnetic Mask). The model runs on the render helper
//! (`razor-segment`); the project keeps what was asked for (`MattePrompt`) and how the result
//! was cleaned up (`MatteRefine`) next to the finished matte's folder on a `MaskShape`, so a
//! mask can be re-run with new clicks or re-refined without guessing.
//!
//! The matte itself is a folder in the project cache: `manifest.json` plus one 8-bit gray PNG
//! per source frame (`1.png`, `2.png`, ...), upright (rotation applied), covering the whole
//! picture. `razor_segment::matte` documents and reads it.

use crate::ids::MediaId;
use crate::time::{Time, TimeRange};
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatteKind {
    /// Every person in the shot (Robust Video Matting). No clicks needed.
    #[default]
    Person,
    /// One thing picked with clicks or a box on one frame, tracked through the range (MobileSAM).
    Object,
}

/// A click on the frame, in normalized upright frame coordinates (0,0 top left, 1,1 bottom right).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MattePoint {
    pub x: f64,
    pub y: f64,
    /// True adds the area under the click, false takes it away.
    #[serde(default = "yes")]
    pub include: bool,
}

fn yes() -> bool {
    true
}

/// What an AI mask was made from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MattePrompt {
    pub kind: MatteKind,
    pub media: MediaId,
    /// Source (media) time range the matte covers.
    pub source: TimeRange,
    /// Object masks: source time of the frame the clicks were made on.
    #[serde(default)]
    pub frame: Time,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<MattePoint>,
    /// Object masks: a box `[x, y, w, h]`, normalized upright frame coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<[f64; 4]>,
}

impl MattePrompt {
    pub fn person(media: MediaId, source: TimeRange) -> MattePrompt {
        MattePrompt { kind: MatteKind::Person, media, source, frame: source.start, points: Vec::new(), rect: None }
    }
    pub fn object(media: MediaId, source: TimeRange, frame: Time, points: Vec<MattePoint>, rect: Option<[f64; 4]>) -> MattePrompt {
        MattePrompt { kind: MatteKind::Object, media, source, frame, points, rect }
    }
    /// An object prompt needs an include click or a box on a frame inside the range.
    pub fn is_valid(&self) -> bool {
        if self.source.is_empty() {
            return false;
        }
        match self.kind {
            MatteKind::Person => true,
            MatteKind::Object => {
                let inside = |v: f64| (0.0..=1.0).contains(&v);
                let pts_ok = self.points.iter().all(|p| inside(p.x) && inside(p.y));
                let has = self.points.iter().any(|p| p.include) || self.rect.map(|r| r[2] > 0.0 && r[3] > 0.0).unwrap_or(false);
                pts_ok && has && self.frame >= self.source.start && self.frame < self.source.end
            }
        }
    }
}

/// Clean-up baked into the matte files. Pixel sizes are on a 1080p frame (short side) and scale
/// with the matte. The mask shape's own `feather`, `expansion` and `invert` still apply live on
/// top of this in the compositor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatteRefine {
    /// Temporal smoothing 0..1: averages small frame-to-frame changes (flicker) while leaving
    /// real motion alone. 0 is off.
    #[serde(default)]
    pub temporal: f64,
    /// Edge smoothing radius in pixels: pulls the matte edge onto edges in the picture
    /// (guided filter). 0 is off.
    #[serde(default)]
    pub smooth: f64,
    /// Levels: matte values at or below this become 0 (clean up a see-through background).
    #[serde(default)]
    pub clip_black: f64,
    /// Levels: matte values at or above this become 1 (fill holes in the subject).
    #[serde(default = "one")]
    pub clip_white: f64,
    /// Grow (positive) or shrink (negative) the matte, pixels.
    #[serde(default)]
    pub grow: f64,
    /// Soften the edge, pixels.
    #[serde(default)]
    pub feather: f64,
    #[serde(default)]
    pub invert: bool,
}

fn one() -> f64 {
    1.0
}

impl Default for MatteRefine {
    fn default() -> Self {
        MatteRefine { temporal: 0.0, smooth: 0.0, clip_black: 0.0, clip_white: 1.0, grow: 0.0, feather: 0.0, invert: false }
    }
}

impl MatteRefine {
    /// Leaves the model's matte exactly as it came out.
    pub fn is_identity(&self) -> bool {
        *self == MatteRefine::default()
    }
    /// Starting point the UI and the Ask AI tools use for a new mask of this kind.
    pub fn suggested(kind: MatteKind) -> MatteRefine {
        match kind {
            // RVM's matte is already soft and detailed (hair); only calm the flicker.
            MatteKind::Person => MatteRefine { temporal: 0.5, ..MatteRefine::default() },
            // SAM edges come from a 256 px mask: snap them to the picture and steady them.
            MatteKind::Object => MatteRefine { temporal: 0.5, smooth: 4.0, ..MatteRefine::default() },
        }
    }
    /// Clamp every value into its range (used by ops before storing).
    pub fn clamped(&self) -> MatteRefine {
        let lo = self.clip_black.clamp(0.0, 0.99);
        MatteRefine {
            temporal: self.temporal.clamp(0.0, 1.0),
            smooth: self.smooth.clamp(0.0, 30.0),
            clip_black: lo,
            clip_white: self.clip_white.clamp(lo + 0.01, 1.0),
            grow: self.grow.clamp(-50.0, 50.0),
            feather: self.feather.clamp(0.0, 100.0),
            invert: self.invert,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refine_defaults_are_identity() {
        let r: MatteRefine = serde_json::from_str("{}").unwrap();
        assert!(r.is_identity());
        assert!(!MatteRefine::suggested(MatteKind::Object).is_identity());
        let c = MatteRefine { clip_black: 0.8, clip_white: 0.2, temporal: 3.0, ..MatteRefine::default() }.clamped();
        assert!(c.clip_white > c.clip_black && c.temporal == 1.0);
    }

    #[test]
    fn prompt_validity() {
        let r = TimeRange::new(Time::from_secs(1.0), Time::from_secs(3.0));
        assert!(MattePrompt::person(MediaId(1), r).is_valid());
        let click = MattePoint { x: 0.5, y: 0.5, include: true };
        assert!(MattePrompt::object(MediaId(1), r, Time::from_secs(2.0), vec![click], None).is_valid());
        // Only a negative click: nothing to pick.
        let neg = MattePoint { include: false, ..click };
        assert!(!MattePrompt::object(MediaId(1), r, Time::from_secs(2.0), vec![neg], None).is_valid());
        // Clicked frame outside the range.
        assert!(!MattePrompt::object(MediaId(1), r, Time::from_secs(5.0), vec![click], None).is_valid());
        // A box alone is fine.
        assert!(MattePrompt::object(MediaId(1), r, Time::from_secs(1.0), vec![], Some([0.1, 0.1, 0.2, 0.2])).is_valid());
    }
}
