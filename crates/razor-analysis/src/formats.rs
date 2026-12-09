//! Result file formats. Every analysis writes one JSON file into the project cache and its path
//! goes into `MediaItem.analysis[kind].path` (proxies go into `MediaItem.proxy`). Other crates
//! read these files through the types here, never by hand-parsing JSON.
//!
//! Shared rules for every format:
//! - Times are `f64` seconds of **media time**: 0 is the start of the file as Razor plays it
//!   (container start time already subtracted). Convert with [`secs`] / [`time`], or the
//!   `*_time` helpers on each type, which return `razor_core::Time`.
//! - Spatial values are in the **upright display orientation** (iPhone rotation already
//!   applied), normalized 0..1 unless a field says pixels.
//! - Every file carries `version` (currently [`FORMAT_VERSION`]); readers reject newer majors.
//!
//! | Kind | File | Type |
//! |---|---|---|
//! | Transcript | `transcript.json` | [`Transcript`] |
//! | Silences | `silences.json` | [`Silences`] |
//! | Scenes | `scenes.json` | [`Scenes`] |
//! | Beats | `beats.json` | [`Beats`] |
//! | Loudness | `loudness.json` | [`Loudness`] |
//! | Stabilize | `stabilize.json` | `Vec<`[`StabFrame`]`>` (a bare array, razor-fx reads it) |
//! | ColorStats | `color_stats.json` | [`ColorStats`] |
//! | Subject | `subject.json` | [`SubjectTrack`] |
//! | Optical flow | `flow/<range>.mp4` | see [`FlowRender`] |
//! | Proxy | `proxy.mp4` | see `crate::proxy::ProxySpec` |

use razor_core::{Marker, MarkerKind, Time, TimeRange, Word};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const FORMAT_VERSION: u32 = 1;

pub fn time(secs: f64) -> Time {
    Time::from_secs(secs)
}
pub fn secs(t: Time) -> f64 {
    t.secs()
}

fn v1() -> u32 {
    FORMAT_VERSION
}

/// Read any format from disk.
pub fn load<T: serde::de::DeserializeOwned>(path: impl AsRef<Path>) -> anyhow::Result<T> {
    let path = path.as_ref();
    let s = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    serde_json::from_str(&s).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

/// Write any format atomically (temp file, then rename), creating the folder.
pub fn save<T: Serialize>(path: impl AsRef<Path>, value: &T) -> anyhow::Result<()> {
    let path = path.as_ref();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(value)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Transcript

/// `transcript.json`: faster-whisper output with word timestamps.
///
/// ```json
/// {"version":1,"model":"small.en","language":"en","language_prob":1.0,"duration":61.2,
///  "segments":[{"start":0.0,"end":4.1,"text":"Hello there.","no_speech_prob":0.01,
///    "words":[{"start":0.0,"end":0.42,"text":"Hello","prob":0.98}, ...]}]}
/// ```
///
/// Word `text` has the leading space Whisper emits trimmed off; punctuation stays attached
/// ("there."). `prob` is Whisper's word probability, 0..1.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    #[serde(default = "v1")]
    pub version: u32,
    pub model: String,
    pub language: String,
    #[serde(default)]
    pub language_prob: f32,
    /// Seconds of audio transcribed.
    pub duration: f64,
    pub segments: Vec<Segment>,
    /// Seconds the helper spent (model load excluded), for the speed log.
    #[serde(default)]
    pub elapsed: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default)]
    pub no_speech_prob: f32,
    #[serde(default)]
    pub avg_logprob: f32,
    pub words: Vec<TranscriptWord>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default)]
    pub prob: f32,
}

impl TranscriptWord {
    pub fn range(&self) -> TimeRange {
        TimeRange::new(time(self.start), time(self.end))
    }
    pub fn to_core(&self) -> Word {
        Word { start: time(self.start), end: time(self.end), text: self.text.clone() }
    }
}

impl Transcript {
    pub fn words(&self) -> impl Iterator<Item = &TranscriptWord> {
        self.segments.iter().flat_map(|s| s.words.iter())
    }
    /// Every word as a `razor_core::Word` (for caption cues and text-based editing).
    pub fn to_core_words(&self) -> Vec<Word> {
        self.words().map(|w| w.to_core()).collect()
    }
    /// Words overlapping a media-time range.
    pub fn words_in(&self, range: TimeRange) -> Vec<&TranscriptWord> {
        self.words().filter(|w| w.range().overlaps(range) || (w.start == w.end && range.contains(time(w.start)))).collect()
    }
    /// Plain text of the words overlapping a range, joined with spaces.
    pub fn text_in(&self, range: TimeRange) -> String {
        self.words_in(range).iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
    }
    pub fn text(&self) -> String {
        self.segments.iter().map(|s| s.text.trim()).collect::<Vec<_>>().join(" ")
    }
    /// Speech ranges: each segment's span (merged when they touch).
    pub fn speech_ranges(&self) -> Vec<TimeRange> {
        let mut out: Vec<TimeRange> = Vec::new();
        for s in &self.segments {
            let r = TimeRange::new(time(s.start), time(s.end));
            match out.last_mut() {
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ => out.push(r),
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Silences

/// `silences.json`: quiet stretches found with an RMS gate.
///
/// `levels` is the RMS level curve (dBFS, one value per `level_step` seconds, -120 for digital
/// silence) so a different threshold can be applied instantly with [`Silences::detect`]
/// without decoding the audio again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Silences {
    #[serde(default = "v1")]
    pub version: u32,
    /// The threshold `ranges` were found with, dBFS RMS.
    pub threshold_db: f32,
    /// Shortest gap counted as silence, seconds.
    pub min_duration: f64,
    /// 10th and 90th percentile of `levels`: room noise and speech level. The default
    /// threshold sits between them.
    pub noise_floor_db: f32,
    pub speech_level_db: f32,
    pub ranges: Vec<SilenceRange>,
    pub level_step: f64,
    pub levels: Vec<f32>,
    /// Media duration in seconds.
    pub duration: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SilenceRange {
    pub start: f64,
    pub end: f64,
    /// Mean level inside the range, dBFS.
    pub level_db: f32,
}

impl SilenceRange {
    pub fn range(&self) -> TimeRange {
        TimeRange::new(time(self.start), time(self.end))
    }
}

impl Silences {
    pub fn ranges_time(&self) -> Vec<TimeRange> {
        self.ranges.iter().map(|r| r.range()).collect()
    }
    /// The non-silent parts of the media (what "cut the dead air" keeps), each grown by `pad`
    /// seconds into the silence on both sides so breaths and word tails survive.
    pub fn sound_ranges(&self, pad: f64) -> Vec<TimeRange> {
        let mut out = Vec::new();
        let mut cur = 0.0;
        for r in &self.ranges {
            if r.start > cur {
                out.push((cur, r.start));
            }
            cur = r.end;
        }
        if self.duration > cur {
            out.push((cur, self.duration));
        }
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (a, b) in out {
            let (a, b) = ((a - pad).max(0.0), (b + pad).min(self.duration));
            match merged.last_mut() {
                Some(l) if a <= l.1 => l.1 = l.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        merged.into_iter().map(|(a, b)| TimeRange::new(time(a), time(b))).collect()
    }
    /// Re-run the gate on the stored level curve with another threshold and minimum length.
    pub fn detect(&self, threshold_db: f32, min_duration: f64) -> Vec<SilenceRange> {
        gate_levels(&self.levels, self.level_step, threshold_db, min_duration, self.duration)
    }
}

/// Find runs of `levels` below `threshold_db` lasting at least `min_duration` seconds.
pub fn gate_levels(levels: &[f32], step: f64, threshold_db: f32, min_duration: f64, duration: f64) -> Vec<SilenceRange> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < levels.len() {
        if levels[i] >= threshold_db {
            i += 1;
            continue;
        }
        let s = i;
        let mut sum = 0.0f64;
        while i < levels.len() && levels[i] < threshold_db {
            sum += levels[i] as f64;
            i += 1;
        }
        let start = s as f64 * step;
        let end = (i as f64 * step).min(duration.max(start));
        if end - start >= min_duration - 1e-9 {
            out.push(SilenceRange { start, end, level_db: (sum / (i - s) as f64) as f32 });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Scenes

/// `scenes.json`: hard cuts from ffmpeg's `scdet` (score 0..100 per frame, how different the
/// frame is from the one before it). `cuts` are the frames whose score passed `threshold`;
/// `candidates` keeps every frame scoring at least `CANDIDATE_MIN` so the sensitivity can be
/// changed later with [`Scenes::cuts_at`] without re-running the helper.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Scenes {
    #[serde(default = "v1")]
    pub version: u32,
    pub threshold: f32,
    pub cuts: Vec<SceneCut>,
    pub candidates: Vec<SceneCut>,
    pub duration: f64,
    /// Frames scored (all of them).
    #[serde(default)]
    pub frames: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SceneCut {
    /// Time of the first frame of the new shot.
    pub t: f64,
    pub score: f32,
}

impl Scenes {
    pub const CANDIDATE_MIN: f32 = 3.0;
    pub fn cut_times(&self) -> Vec<Time> {
        self.cuts.iter().map(|c| time(c.t)).collect()
    }
    /// Cuts at another threshold, at least `min_gap` seconds apart (the stronger cut wins).
    pub fn cuts_at(&self, threshold: f32, min_gap: f64) -> Vec<SceneCut> {
        pick_cuts(&self.candidates, threshold, min_gap)
    }
    /// The shots between cuts, covering the whole media.
    pub fn shots(&self) -> Vec<TimeRange> {
        let mut edges = vec![0.0];
        edges.extend(self.cuts.iter().map(|c| c.t).filter(|&t| t > 0.0 && t < self.duration));
        edges.push(self.duration);
        edges.windows(2).filter(|w| w[1] > w[0]).map(|w| TimeRange::new(time(w[0]), time(w[1]))).collect()
    }
}

/// Keep candidates scoring at least `threshold`; inside any `min_gap` window keep the best.
pub fn pick_cuts(cands: &[SceneCut], threshold: f32, min_gap: f64) -> Vec<SceneCut> {
    let mut out: Vec<SceneCut> = Vec::new();
    for c in cands.iter().filter(|c| c.score >= threshold) {
        match out.last_mut() {
            Some(last) if c.t - last.t < min_gap => {
                if c.score > last.score {
                    *last = c.clone();
                }
            }
            _ => out.push(c.clone()),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Beats

/// `beats.json`: tempo and beat grid.
///
/// `beats` are beat times; `downbeats` the subset guessed to be bar starts (assuming
/// `beats_per_bar`, which is 4 unless detection says 3). `onsets` are note/hit onsets, useful
/// for cutting on hits that aren't on the grid. `confidence` 0..1: below ~0.3 the music has no
/// steady pulse and the grid should not be trusted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Beats {
    #[serde(default = "v1")]
    pub version: u32,
    pub bpm: f64,
    pub confidence: f32,
    pub beats_per_bar: u32,
    pub beats: Vec<f64>,
    pub downbeats: Vec<f64>,
    pub onsets: Vec<f64>,
    pub duration: f64,
}

impl Beats {
    pub fn beat_times(&self) -> Vec<Time> {
        self.beats.iter().map(|&b| time(b)).collect()
    }
    /// Beat markers in media time (downbeats named "1", the rest by position in the bar).
    /// Ids come from `alloc` (pass `|| project.alloc()`).
    pub fn markers(&self, mut alloc: impl FnMut() -> razor_core::MarkerId) -> Vec<Marker> {
        let mut bar_pos = 0u32;
        let mut di = 0;
        self.beats
            .iter()
            .map(|&b| {
                while di < self.downbeats.len() && self.downbeats[di] < b - 1e-6 {
                    di += 1;
                }
                if di < self.downbeats.len() && (self.downbeats[di] - b).abs() < 1e-6 {
                    bar_pos = 0;
                }
                let name = (bar_pos + 1).to_string();
                bar_pos = (bar_pos + 1) % self.beats_per_bar.max(1);
                Marker {
                    id: alloc(),
                    time: time(b),
                    duration: Time::ZERO,
                    name,
                    note: String::new(),
                    color: razor_core::Label::None,
                    kind: MarkerKind::Beat,
                }
            })
            .collect()
    }
    /// Nearest beat to `t` (snap a cut to the music).
    pub fn nearest(&self, t: Time) -> Option<Time> {
        let s = t.secs();
        let i = self.beats.partition_point(|&b| b < s);
        let mut best: Option<f64> = None;
        for j in [i.wrapping_sub(1), i] {
            if let Some(&b) = self.beats.get(j) {
                if best.map(|x| (x - s).abs() > (b - s).abs()).unwrap_or(true) {
                    best = Some(b);
                }
            }
        }
        best.map(time)
    }
}

// ---------------------------------------------------------------------------------------------
// Loudness

/// `loudness.json`: EBU R128 / ITU-R BS.1770-4 measurement.
///
/// Loudness values are LUFS, floored at -120 for silence (JSON has no -infinity).
/// `short_term` is the 3 s short-term loudness sampled every `step` seconds; value `i` covers
/// the 3 s ending at `(i + 1) * step`. `momentary` is the same for the 400 ms window.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Loudness {
    #[serde(default = "v1")]
    pub version: u32,
    pub integrated: f64,
    /// Loudness range, LU (EBU Tech 3342).
    pub range: f64,
    pub sample_peak_db: f64,
    /// 4x oversampled true peak, dBTP.
    pub true_peak_db: f64,
    pub max_momentary: f64,
    pub max_short_term: f64,
    pub step: f64,
    pub short_term: Vec<f32>,
    pub momentary: Vec<f32>,
    pub duration: f64,
}

pub const LUFS_FLOOR: f64 = -120.0;

impl Loudness {
    /// Gain in dB that brings the integrated loudness to `target` LUFS (e.g. -14 for social),
    /// limited so the true peak stays under `ceiling` dBTP.
    pub fn normalize_gain(&self, target: f64, ceiling: f64) -> f64 {
        if self.integrated <= LUFS_FLOOR + 1.0 {
            return 0.0;
        }
        let g = target - self.integrated;
        g.min(ceiling - self.true_peak_db)
    }
    /// Short-term loudness at media time `t` (the window ending nearest `t`).
    pub fn short_term_at(&self, t: Time) -> f64 {
        if self.short_term.is_empty() || self.step <= 0.0 {
            return LUFS_FLOOR;
        }
        let i = ((t.secs() / self.step).round() as i64 - 1).clamp(0, self.short_term.len() as i64 - 1);
        self.short_term[i as usize] as f64
    }
}

// ---------------------------------------------------------------------------------------------
// Stabilization

/// One entry of `stabilize.json`, which is a bare JSON array of these (one per source frame):
///
/// `[{"t": 0.0, "dx": -3.2, "dy": 1.5, "angle": 0.12, "zoom": 1.06}, ...]`
///
/// It is the **correction** to apply to the source frame shown at media time `t` to cancel the
/// camera shake, in upright display pixels of the original media (not the proxy):
/// 1. translate the picture by (`dx`, `dy`) pixels (+x right, +y down),
/// 2. rotate it by `angle` degrees clockwise about the frame center,
/// 3. scale it by `zoom` about the frame center (>= 1, hides the moving borders).
///
/// Between entries, interpolate linearly (or take the nearest frame). Use
/// [`StabFrame::sample`] to look one up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StabFrame {
    pub t: f64,
    pub dx: f64,
    pub dy: f64,
    pub angle: f64,
    pub zoom: f64,
}

impl StabFrame {
    /// Correction at media time `t`, linearly interpolated. Identity when the list is empty.
    pub fn sample(frames: &[StabFrame], t: f64) -> StabFrame {
        let ident = StabFrame { t, dx: 0.0, dy: 0.0, angle: 0.0, zoom: 1.0 };
        let Some(first) = frames.first() else { return ident };
        if t <= first.t {
            return StabFrame { t, ..*first };
        }
        let last = frames[frames.len() - 1];
        if t >= last.t {
            return StabFrame { t, ..last };
        }
        let i = frames.partition_point(|f| f.t <= t) - 1;
        let (a, b) = (frames[i], frames[i + 1]);
        let k = ((t - a.t) / (b.t - a.t).max(1e-9)).clamp(0.0, 1.0);
        StabFrame {
            t,
            dx: a.dx + (b.dx - a.dx) * k,
            dy: a.dy + (b.dy - a.dy) * k,
            angle: a.angle + (b.angle - a.angle) * k,
            zoom: a.zoom + (b.zoom - a.zoom) * k,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Color stats

/// `color_stats.json`: CIE Lab statistics (D65, L 0..100, a/b roughly -128..127) from a few
/// low-res frames spread over the media. Match color moves a clip's per-channel mean and
/// standard deviation onto a reference clip's (Reinhard transfer).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ColorStats {
    #[serde(default = "v1")]
    pub version: u32,
    /// L, a, b.
    pub mean: [f32; 3],
    pub std: [f32; 3],
    /// Stats of each sampled frame.
    pub frames: Vec<FrameColor>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameColor {
    pub t: f64,
    pub mean: [f32; 3],
    pub std: [f32; 3],
}

// ---------------------------------------------------------------------------------------------
// Subject (auto reframe)

/// `subject.json`: where the subject is, for auto reframe. Boxes are sampled `rate` times a
/// second, normalized 0..1 in the upright frame (`x`, `y` top-left, `w`, `h` size), already
/// smoothed over time so a crop can follow them directly. `score` 0..1 is how sure the
/// detector is; below ~0.2 keep the previous framing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SubjectTrack {
    #[serde(default = "v1")]
    pub version: u32,
    /// What found the boxes: "saliency" (spectral residual + motion) for now.
    pub method: String,
    pub rate: f64,
    /// Upright size of the analysed frames (pixels), for aspect math.
    pub width: u32,
    pub height: u32,
    pub boxes: Vec<SubjectBox>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SubjectBox {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub score: f32,
}

impl SubjectBox {
    pub fn center(&self) -> [f64; 2] {
        [self.x + self.w / 2.0, self.y + self.h / 2.0]
    }
}

impl SubjectTrack {
    /// Subject box at media time `t`, linearly interpolated.
    pub fn at(&self, t: f64) -> Option<SubjectBox> {
        let b = &self.boxes;
        if b.is_empty() {
            return None;
        }
        if t <= b[0].t {
            return Some(b[0]);
        }
        if t >= b[b.len() - 1].t {
            return Some(b[b.len() - 1]);
        }
        let i = b.partition_point(|x| x.t <= t) - 1;
        let (p, q) = (b[i], b[i + 1]);
        let k = (t - p.t) / (q.t - p.t).max(1e-9);
        let l = |a: f64, c: f64| a + (c - a) * k;
        Some(SubjectBox { t, x: l(p.x, q.x), y: l(p.y, q.y), w: l(p.w, q.w), h: l(p.h, q.h), score: p.score + (q.score - p.score) * k as f32 })
    }
    /// Horizontal center (0..1) a crop of width `crop_w` (fraction of frame width) should sit
    /// at, at time `t`, clamped so the crop stays inside the frame. 0.5 when nothing is known.
    pub fn crop_center_x(&self, t: f64, crop_w: f64) -> f64 {
        let c = self.at(t).filter(|b| b.score >= 0.2).map(|b| b.center()[0]).unwrap_or(0.5);
        let half = (crop_w / 2.0).min(0.5);
        c.clamp(half, 1.0 - half)
    }
}

// ---------------------------------------------------------------------------------------------
// Optical flow pre-render

/// A motion-interpolated render of part of a clip, made on the helper with ffmpeg
/// `minterpolate`, for items whose `Speed.frame_blend` is `OpticalFlow`.
///
/// How the engine uses it: the file covers source (media) time `range` and has frames at
/// `fps`. For a source time `s` inside `range`, decode the file at `s - range.start` (frame
/// `round((s - range.start) * fps)`). Its pixels replace the original's for that item; outside
/// `range`, or while the render isn't done, play the original with `FrameBlend::Blend`.
/// `fps` is the sequence rate divided by the clip's speed (30 fps at 25% speed needs 120), so
/// every timeline frame lands on a real rendered frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlowRender {
    pub range: TimeRange,
    pub fps: razor_core::Rate,
    pub path: String,
    pub width: u32,
    pub height: u32,
}

impl FlowRender {
    /// Time inside the rendered file for source time `s`, or None outside the render.
    pub fn file_time(&self, s: Time) -> Option<Time> {
        self.range.contains(s).then(|| s - self.range.start)
    }
    /// Frame index inside the rendered file for source time `s`.
    pub fn file_frame(&self, s: Time) -> Option<i64> {
        self.file_time(s).map(|t| t.frame_round(self.fps))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_finds_runs() {
        let levels = [-20.0, -60.0, -60.0, -60.0, -20.0, -60.0, -20.0];
        let r = gate_levels(&levels, 0.1, -40.0, 0.25, 0.7);
        assert_eq!(r.len(), 1);
        assert!((r[0].start - 0.1).abs() < 1e-9 && (r[0].end - 0.4).abs() < 1e-9);
        assert_eq!(r[0].level_db, -60.0);
    }

    #[test]
    fn sound_ranges_pad_and_merge() {
        let s = Silences {
            ranges: vec![
                SilenceRange { start: 1.0, end: 2.0, level_db: -60.0 },
                SilenceRange { start: 2.1, end: 3.0, level_db: -60.0 },
            ],
            duration: 4.0,
            ..Default::default()
        };
        let r = s.sound_ranges(0.1);
        assert_eq!(r.len(), 3);
        assert_eq!(r[0], TimeRange::new(time(0.0), time(1.1)));
        assert_eq!(r[1], TimeRange::new(time(1.9), time(2.2)));
        assert_eq!(r[2], TimeRange::new(time(2.9), time(4.0)));
    }

    #[test]
    fn cuts_keep_strongest_in_gap() {
        let c = vec![
            SceneCut { t: 1.0, score: 20.0 },
            SceneCut { t: 1.1, score: 40.0 },
            SceneCut { t: 5.0, score: 9.0 },
            SceneCut { t: 6.0, score: 30.0 },
        ];
        let r = pick_cuts(&c, 10.0, 0.5);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].t, 1.1);
        assert_eq!(r[1].t, 6.0);
    }

    #[test]
    fn stab_sample_interpolates() {
        let f = [
            StabFrame { t: 0.0, dx: 0.0, dy: 0.0, angle: 0.0, zoom: 1.0 },
            StabFrame { t: 1.0, dx: 10.0, dy: -2.0, angle: 1.0, zoom: 1.2 },
        ];
        let s = StabFrame::sample(&f, 0.5);
        assert!((s.dx - 5.0).abs() < 1e-9 && (s.dy + 1.0).abs() < 1e-9 && (s.zoom - 1.1).abs() < 1e-9);
        assert_eq!(StabFrame::sample(&[], 3.0).zoom, 1.0);
    }

    #[test]
    fn beat_markers_count_bars() {
        let b = Beats {
            bpm: 120.0,
            beats_per_bar: 4,
            beats: (0..8).map(|i| i as f64 * 0.5).collect(),
            downbeats: vec![0.0, 2.0],
            ..Default::default()
        };
        let mut n = 0u64;
        let m = b.markers(|| {
            n += 1;
            razor_core::MarkerId(n)
        });
        let names: Vec<&str> = m.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["1", "2", "3", "4", "1", "2", "3", "4"]);
        assert_eq!(b.nearest(time(1.2)), Some(time(1.0)));
    }

    #[test]
    fn flow_frame_lookup() {
        let f = FlowRender {
            range: TimeRange::new(time(2.0), time(4.0)),
            fps: razor_core::Rate::new(120, 1),
            path: String::new(),
            width: 0,
            height: 0,
        };
        assert_eq!(f.file_frame(time(2.5)), Some(60));
        assert_eq!(f.file_frame(time(5.0)), None);
    }

    #[test]
    fn transcript_roundtrip_and_words() {
        let t = Transcript {
            model: "base.en".into(),
            language: "en".into(),
            duration: 3.0,
            segments: vec![Segment {
                start: 0.0,
                end: 2.0,
                text: " Hello there.".into(),
                words: vec![
                    TranscriptWord { start: 0.1, end: 0.5, text: "Hello".into(), prob: 0.9 },
                    TranscriptWord { start: 0.6, end: 1.0, text: "there.".into(), prob: 0.8 },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let s = serde_json::to_string(&t).unwrap();
        let back: Transcript = serde_json::from_str(&s).unwrap();
        assert_eq!(back, t);
        let w = t.to_core_words();
        assert_eq!(w[1].start, Time::from_secs(0.6));
        assert_eq!(t.text_in(TimeRange::new(time(0.55), time(2.0))), "there.");
    }
}
