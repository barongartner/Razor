//! The subject analysis file `helper/reframe/detect.py` writes: people (with a head point) and
//! a saliency point a few times a second, plus the scene cuts it found. Times are flicks in
//! source time; boxes are normalized 0..1 to the upright (rotation applied) frame.
//!
//! The project points at it through `MediaItem::analysis[AnalysisKind::Subject]`.

use razor_core::{AnalysisKind, MediaId, Project, Time};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const ANALYSIS_VERSION: u32 = 1;

/// One person the detector found. `x, y` is the top-left corner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersonBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub conf: f64,
    /// Middle of the visible nose, eyes and ears, when the pose model saw them.
    #[serde(default)]
    pub head: Option<[f64; 2]>,
}

impl PersonBox {
    pub fn cx(&self) -> f64 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f64 {
        self.y + self.h / 2.0
    }
    pub fn area(&self) -> f64 {
        self.w * self.h
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubjectFrame {
    pub t: Time,
    #[serde(default)]
    pub boxes: Vec<PersonBox>,
    /// Saliency (spectral residual plus motion): `[x, y, w, h, strength]`, x and y the center.
    #[serde(default)]
    pub sal: Option<[f64; 5]>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetectStats {
    pub frames_decoded: u64,
    pub frames_detected: u64,
    pub detect_ms_mean: f64,
    pub detect_ms_p95: f64,
    pub decode_s: f64,
    pub wall_s: f64,
    /// Seconds of footage analysed per second of wall time.
    pub realtime_x: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubjectAnalysis {
    pub version: u32,
    /// The analysed file (the main PC path once fetched).
    pub media: String,
    /// Upright size of the source.
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    #[serde(default)]
    pub decode_fps: f64,
    pub sample_fps: f64,
    /// Analysed source range.
    pub start: Time,
    pub end: Time,
    pub detector: String,
    pub frames: Vec<SubjectFrame>,
    #[serde(default)]
    pub cuts: Vec<Time>,
    #[serde(default)]
    pub stats: DetectStats,
}

impl SubjectAnalysis {
    pub fn from_json(s: &str) -> Result<SubjectAnalysis, String> {
        let mut a: SubjectAnalysis = serde_json::from_str(s).map_err(|e| format!("bad subject analysis: {e}"))?;
        if a.version > ANALYSIS_VERSION {
            return Err(format!("subject analysis version {} is newer than this build ({ANALYSIS_VERSION})", a.version));
        }
        a.frames.sort_by_key(|f| f.t);
        a.cuts.sort();
        Ok(a)
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("analysis serializes")
    }
    pub fn load(path: &Path) -> Result<SubjectAnalysis, String> {
        let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        SubjectAnalysis::from_json(&s)
    }
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, self.to_json())?;
        std::fs::rename(&tmp, path)
    }
    /// Width over height of the source.
    pub fn aspect(&self) -> f64 {
        self.width as f64 / self.height.max(1) as f64
    }
    /// Share of sampled frames with at least one person.
    pub fn person_coverage(&self) -> f64 {
        if self.frames.is_empty() {
            return 0.0;
        }
        self.frames.iter().filter(|f| !f.boxes.is_empty()).count() as f64 / self.frames.len() as f64
    }
}

/// The subject analysis a project has for this media, if it's done and readable.
pub fn analysis_for(p: &Project, media: MediaId) -> Option<SubjectAnalysis> {
    let path = p.media(media)?.analysis_done(AnalysisKind::Subject)?;
    SubjectAnalysis::load(Path::new(path)).ok()
}

#[cfg(test)]
pub(crate) mod testing {
    //! Synthetic analyses for the unit tests.
    use super::*;

    pub fn analysis(width: u32, height: u32, frames: Vec<SubjectFrame>) -> SubjectAnalysis {
        let start = frames.first().map(|f| f.t).unwrap_or(Time::ZERO);
        let end = frames.last().map(|f| f.t).unwrap_or(Time::ZERO);
        SubjectAnalysis {
            version: 1,
            media: "synthetic".into(),
            width,
            height,
            fps: 30.0,
            decode_fps: 30.0,
            sample_fps: 5.0,
            start,
            end,
            detector: "synthetic".into(),
            frames,
            cuts: vec![],
            stats: DetectStats::default(),
        }
    }

    /// A person of normalized size (w, h) centered at (cx, cy).
    pub fn person(cx: f64, cy: f64, w: f64, h: f64) -> PersonBox {
        PersonBox { x: cx - w / 2.0, y: cy - h / 2.0, w, h, conf: 0.9, head: Some([cx, cy - h * 0.4]) }
    }

    /// Frames at `fps` for `secs` seconds; `f(t)` gives the boxes at time t (seconds).
    pub fn track_frames(secs: f64, fps: f64, f: impl Fn(f64) -> Vec<PersonBox>) -> Vec<SubjectFrame> {
        let n = (secs * fps).round() as usize;
        (0..=n)
            .map(|i| {
                let t = i as f64 / fps;
                SubjectFrame { t: Time::from_secs(t), boxes: f(t), sal: None }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_detector_output() {
        let j = r#"{"version":1,"media":"m.mp4","width":1920,"height":1080,"fps":29.97,"decode_fps":29.97,
            "sample_fps":5.0,"start":0,"end":705600000,"detector":"yolo26n-pose 640x360",
            "frames":[{"t":141120000,"boxes":[{"x":0.1,"y":0.2,"w":0.1,"h":0.5,"conf":0.8,"head":[0.15,0.25]}],"sal":[0.5,0.5,0.2,0.2,3.0]},
                      {"t":0,"boxes":[],"sal":null}],
            "cuts":[352800000],"stats":{"detect_ms_mean":95.0}}"#;
        let a = SubjectAnalysis::from_json(j).unwrap();
        assert_eq!(a.frames[0].t, Time::ZERO, "frames are sorted");
        assert_eq!(a.frames[1].boxes[0].head, Some([0.15, 0.25]));
        assert!((a.frames[1].boxes[0].cx() - 0.15).abs() < 1e-12);
        assert_eq!(a.cuts, vec![Time::from_secs(0.5)]);
        assert_eq!(a.stats.detect_ms_mean, 95.0);
        assert_eq!(a.person_coverage(), 0.5);
        let back = SubjectAnalysis::from_json(&a.to_json()).unwrap();
        assert_eq!(back, a);
    }
}
