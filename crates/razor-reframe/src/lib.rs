//! Auto Reframe (Premiere's Auto Reframe, Resolve's Smart Reframe, Final Cut's Smart Conform):
//! turn wide footage into a 9:16, 1:1 or 4:5 clip whose crop follows the subject.
//!
//! The work splits in two:
//!
//! 1. **Detection** (`job`, `helper/reframe/detect.py`): runs once per media file on the render
//!    helper. A YOLO pose model finds people (with a head point) a few times a second, a
//!    saliency map covers shots with nobody in them, and a cheap per-frame score finds scene
//!    cuts. The result is a [`SubjectAnalysis`] JSON in the cache. It doesn't depend on the
//!    target aspect, so one detection serves every reframe of that file.
//! 2. **Reframe** (pure Rust, instant): [`track`] links boxes into tracks, [`subject`] picks what
//!    to follow (main person, a picked track, or the group for sports), [`path`] solves a smooth
//!    camera path (dead zone, max pan speed, easing, holds, resets at cuts), [`keys`] turns it
//!    into a few eased keyframes, and [`apply`] writes them onto the clip's `razor.transform`
//!    through the `set_reframe_keys` op, or reframes a whole sequence into a copy on a new
//!    canvas.

pub mod analysis;
pub mod apply;
pub mod job;
pub mod keys;
pub mod path;
pub mod subject;
pub mod track;

pub use analysis::*;
pub use apply::*;
pub use job::*;
pub use path::{CameraPath, CameraSample};

use razor_core::{SequenceSettings, Time};
use serde::{Deserialize, Serialize};

/// Target shape. `w:h`, e.g. 9:16.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aspect {
    pub w: u32,
    pub h: u32,
}

impl Aspect {
    pub const VERTICAL: Aspect = Aspect { w: 9, h: 16 };
    pub const SQUARE: Aspect = Aspect { w: 1, h: 1 };
    pub const PORTRAIT: Aspect = Aspect { w: 4, h: 5 };
    pub const WIDE: Aspect = Aspect { w: 16, h: 9 };

    pub fn ratio(self) -> f64 {
        self.w as f64 / self.h.max(1) as f64
    }
    /// "9:16", "1:1", "4:5", "16:9" (also "9x16", "vertical", "square", "portrait", "wide").
    pub fn parse(s: &str) -> Option<Aspect> {
        match s.trim().to_ascii_lowercase().as_str() {
            "vertical" | "reel" | "story" => return Some(Aspect::VERTICAL),
            "square" => return Some(Aspect::SQUARE),
            "portrait" => return Some(Aspect::PORTRAIT),
            "wide" | "landscape" => return Some(Aspect::WIDE),
            _ => {}
        }
        let (a, b) = s.split_once([':', 'x', '/'])?;
        let (w, h) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        (w > 0 && h > 0).then_some(Aspect { w, h })
    }
    /// Canvas for this aspect that keeps the short side of `from` (1920x1080 to 9:16 gives
    /// 1080x1920, to 4:5 gives 1080x1350). Sizes are even, and the long side stays within the
    /// largest frame a sequence may have (the short side shrinks to keep the shape).
    pub fn canvas(self, from: &SequenceSettings) -> (u32, u32) {
        const MAX_SIDE: f64 = 16384.0;
        let short = from.width.min(from.height).clamp(2, MAX_SIDE as u32);
        // Between standard sizes (a 1920x1200 game capture), step down to the standard one, so
        // a 9:16 copy is 1080x1920 as the apps expect, not 1200x2134.
        let short = [4320, 2160, 1440, 1080, 720].into_iter().find(|s| short >= *s).unwrap_or(short) as f64;
        let r = self.ratio();
        // A zero side (only possible through serde) has no shape: keep the short side square.
        let r = if r.is_finite() && r > 0.0 { r } else { 1.0 };
        let (mut w, mut h) = if r <= 1.0 { (short, short / r) } else { (short * r, short) };
        let long = w.max(h);
        if long > MAX_SIDE {
            w *= MAX_SIDE / long;
            h *= MAX_SIDE / long;
        }
        let even = |v: f64| (v / 2.0).round().clamp(1.0, MAX_SIDE / 2.0) as u32 * 2;
        (even(w), even(h))
    }
    pub fn label(self) -> String {
        format!("{}:{}", self.w, self.h)
    }
}

/// How the virtual camera moves.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraMode {
    /// Smooth pans that keep the subject inside a dead zone around the center. Sports, walking.
    #[default]
    Follow,
    /// Holds perfectly still until the subject leaves the safe zone, then makes one eased move
    /// and holds again. Talking heads, interviews.
    Tripod,
}

/// What the camera follows.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum SubjectPick {
    /// Group when a shot has a crowd of people (hockey), the main person otherwise.
    #[default]
    Auto,
    /// The person who is in the shot the longest, biggest and closest to the middle.
    Main,
    /// Whoever is biggest right now (switches only when someone is clearly bigger).
    Largest,
    /// Whoever is closest to the middle of the frame.
    Central,
    /// As many people as fit: the densest cluster of players.
    Group,
    /// One track from the analysis, picked by the user (see `track::summarize`).
    Track(u32),
}

/// Optional zoom toward the subject (off by default: a 1080p source cropped to 9:16 is
/// already upscaled).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Zoom {
    /// Subject height as a fraction of the crop height (0.6 for a talking head's person box).
    pub fill: f64,
    /// Never zoom past this factor (1.5 = 150% scale).
    pub max: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReframeOptions {
    pub mode: CameraMode,
    pub subject: SubjectPick,
    /// Follow: width of the zone around the crop center the subject may drift in before the
    /// camera moves, as a fraction of the crop (0.2 = the middle 20%).
    pub dead_zone: f64,
    /// Tripod: the subject may roam the middle `safe_zone` of the crop before the camera moves.
    pub safe_zone: f64,
    /// Fastest pan, in crop widths per second.
    pub max_speed: f64,
    /// Seconds each move takes to speed up and slow down.
    pub ease: f64,
    /// Seconds of smoothing on the detector's jitter.
    pub smooth: f64,
    #[serde(default)]
    pub zoom: Option<Zoom>,
    /// Extra scene cuts in source time (from the Scenes analysis). The camera jumps at a cut
    /// instead of panning across it.
    #[serde(default)]
    pub cuts: Vec<Time>,
    /// Also use the cuts the detector found.
    pub detected_cuts: bool,
    /// Keyframes may differ from the solved path by this many canvas pixels.
    pub tolerance_px: f64,
}

impl Default for ReframeOptions {
    fn default() -> Self {
        ReframeOptions {
            mode: CameraMode::Follow,
            subject: SubjectPick::Auto,
            dead_zone: 0.2,
            safe_zone: 0.6,
            max_speed: 1.2,
            ease: 0.6,
            smooth: 0.3,
            zoom: None,
            cuts: Vec::new(),
            detected_cuts: true,
            tolerance_px: 1.5,
        }
    }
}

impl ReframeOptions {
    /// Hockey and other fast sports: follow the group of players, quicker pans, tight zone.
    pub fn sports() -> Self {
        ReframeOptions { subject: SubjectPick::Group, dead_zone: 0.12, max_speed: 2.0, ease: 0.45, smooth: 0.35, ..Default::default() }
    }
    /// Talking heads and interviews: a locked-off camera that only moves when it has to.
    pub fn talking_head() -> Self {
        ReframeOptions { mode: CameraMode::Tripod, subject: SubjectPick::Main, safe_zone: 0.5, max_speed: 0.8, ease: 0.8, ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_canvas() {
        let hd = SequenceSettings { width: 1920, height: 1080, ..Default::default() };
        assert_eq!(Aspect::VERTICAL.canvas(&hd), (1080, 1920));
        assert_eq!(Aspect::SQUARE.canvas(&hd), (1080, 1080));
        assert_eq!(Aspect::PORTRAIT.canvas(&hd), (1080, 1350));
        let v = SequenceSettings { width: 1080, height: 1920, ..Default::default() };
        assert_eq!(Aspect::WIDE.canvas(&v), (1920, 1080));
        // A 1920x1200 game capture and a 4:5 post step down to standard sizes; 4K stays 4K.
        let game = SequenceSettings { width: 1920, height: 1200, ..Default::default() };
        assert_eq!(Aspect::VERTICAL.canvas(&game), (1080, 1920));
        let post = SequenceSettings { width: 1080, height: 1350, ..Default::default() };
        assert_eq!(Aspect::VERTICAL.canvas(&post), (1080, 1920));
        let uhd = SequenceSettings { width: 3840, height: 2160, ..Default::default() };
        assert_eq!(Aspect::VERTICAL.canvas(&uhd), (2160, 3840));
        let small = SequenceSettings { width: 640, height: 360, ..Default::default() };
        assert_eq!(Aspect::VERTICAL.canvas(&small), (360, 640));
        assert_eq!(Aspect::parse("9:16"), Some(Aspect::VERTICAL));
        assert_eq!(Aspect::parse("4x5"), Some(Aspect::PORTRAIT));
        assert_eq!(Aspect::parse("square"), Some(Aspect::SQUARE));
        assert_eq!(Aspect::parse("0:5"), None);
    }

    #[test]
    fn extreme_aspects_give_a_usable_canvas() {
        // "1:100000000" parses (Claude or a user can type it), and serde takes a zero side.
        let hd = SequenceSettings { width: 1920, height: 1080, ..Default::default() };
        let tall = Aspect::parse("1:100000000").unwrap();
        for a in [tall, Aspect { w: 100_000_000, h: 1 }, Aspect { w: 0, h: 5 }, Aspect { w: 5, h: 0 }, Aspect { w: u32::MAX, h: 1 }] {
            let (w, h) = a.canvas(&hd);
            assert!((2..=16384).contains(&w) && (2..=16384).contains(&h), "{a:?} gave {w}x{h}");
            assert!(w % 2 == 0 && h % 2 == 0);
        }
        // A long side past the limit is capped, keeping the shape as far as it can.
        let (w, h) = Aspect { w: 1, h: 30 }.canvas(&hd);
        assert_eq!(h, 16384);
        assert!(w < 1080 && w >= 2);
    }
}
