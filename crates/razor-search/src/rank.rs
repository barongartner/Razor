//! Scoring, grouping and merging. Pure functions over plain data so they test without a model.
//!
//! Visual score: for a frame embedding `v`, query `q` and background prompts `b_j`,
//! `p = sigmoid(L * v.q - logsumexp_j(L * v.b_j))` with `L` the model's logit scale. That's the
//! probability the query describes the frame better than every generic caption together, so 0.5
//! means "clearly about this" whatever the query, and scores mean the same across queries.
//!
//! Frames above the threshold group into time ranges: each sample covers the span halfway to its
//! neighbours (never across a shot cut), and consecutive matching samples merge.
//!
//! Spoken matches come from `transcript::search_words`. A visual range and a spoken match that
//! overlap in the same media merge into one `Why::Both` hit scored `1 - (1-v)(1-s)`.

use crate::store::{ShotSpan, dot};
use razor_core::{MediaId, Time, TimeRange};
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// It's on screen.
    Visual,
    /// Someone says it.
    Said,
    /// Both, in the same stretch.
    Both,
}

impl Why {
    pub fn as_str(self) -> &'static str {
        match self {
            Why::Visual => "visual",
            Why::Said => "said",
            Why::Both => "both",
        }
    }
}

/// One search result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub media: MediaId,
    /// Media name as the bin shows it.
    pub name: String,
    /// Where in the media (source time).
    pub range: TimeRange,
    /// The single best moment: the frame to show as the result thumbnail and where to park the
    /// playhead.
    pub best: Time,
    /// 0..1, the list is sorted by it.
    pub score: f32,
    pub why: Why,
    /// The visual part of the score, when there is one.
    #[serde(default)]
    pub visual: Option<f32>,
    /// The transcript part of the score, when there is one.
    #[serde(default)]
    pub said: Option<f32>,
    /// What's said around a transcript match.
    #[serde(default)]
    pub text: Option<String>,
    /// Shot-type tags of the best frame.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Search tuning. Defaults were set on the test set in the crate docs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchOpts {
    /// Max results.
    pub k: usize,
    /// Visual probability a frame needs to count.
    pub min_visual: f32,
    /// When no frame anywhere reaches `min_visual`, the best ones down to this still come back
    /// as weak matches (their low score says so). Set it to `min_visual` to turn that off.
    #[serde(default = "default_min_weak")]
    pub min_weak: f32,
    /// An end-square view can raise a frame's score to at most this many times the whole
    /// frame's own score (see [`frame_score`]).
    #[serde(default = "default_view_lift")]
    pub view_lift: f32,
    /// A frame also needs at least this fraction of the best visual probability in the library,
    /// so a strong match elsewhere hides weak ones instead of listing everything.
    pub relative: f32,
    /// Spoken-match score needed.
    pub min_said: f32,
    /// Include visual / spoken results.
    pub visual: bool,
    pub said: bool,
    /// Only keep hits whose best frame has all of these tags.
    #[serde(default)]
    pub require_tags: Vec<String>,
    /// Shortest range a hit gets, seconds (grown around `best`).
    pub min_len: f64,
}

fn default_min_weak() -> f32 {
    0.2
}
fn default_view_lift() -> f32 {
    2.5
}

/// A frame's score from its views: the whole frame's probability, raised by the best end-square
/// view but never past `lift` times the whole frame's own evidence. Squares see small things and
/// split screens at full resolution, but a lone square of grass or sky also "matches" odd
/// queries against the generic captions; tested on real clips: a concert crowd in the top half
/// of a split screen goes 0.35 -> 0.88, a Fortnite square that "was" a goalie save stays 0.14.
pub fn frame_score(full: f32, best_view: f32, lift: f32) -> f32 {
    full.max(best_view.min(full * lift))
}

impl Default for SearchOpts {
    fn default() -> Self {
        SearchOpts {
            k: 20,
            min_visual: 0.5,
            min_weak: default_min_weak(),
            view_lift: default_view_lift(),
            relative: 0.5,
            min_said: 0.5,
            visual: true,
            said: true,
            require_tags: Vec::new(),
            min_len: 1.0,
        }
    }
}

/// Calibrates raw cosines against the background prompts.
pub struct VisualScorer<'a> {
    pub q: &'a [f32],
    pub background: Vec<&'a [f32]>,
    pub logit_scale: f32,
}

impl VisualScorer<'_> {
    /// (raw cosine, calibrated probability)
    pub fn score(&self, v: &[f32]) -> (f32, f32) {
        let c = dot(v, self.q);
        let l = self.logit_scale;
        if self.background.is_empty() {
            // No calibration prompts: a fixed logistic around a typical CLIP match cosine.
            return (c, sigmoid((c - 0.22) * l));
        }
        let bg: Vec<f32> = self.background.iter().map(|b| l * dot(v, b)).collect();
        let m = bg.iter().copied().fold(f32::MIN, f32::max);
        let lse = m + bg.iter().map(|x| (x - m).exp()).sum::<f32>().ln();
        (c, sigmoid(l * c - lse))
    }
}

pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// A run of matching samples in one media.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub start: f64,
    pub end: f64,
    /// Sample index of the best frame.
    pub best: usize,
    pub score: f32,
}

/// Group matching samples into time ranges. `times` sorted ascending, `shot[i]` indexes `shots`.
/// `duration` <= 0 or non-finite means a still image.
pub fn visual_runs(times: &[f64], shot: &[u32], shots: &[ShotSpan], duration: f64, scores: &[f32], threshold: f32) -> Vec<Run> {
    let n = times.len();
    let still = !(duration.is_finite() && duration > 0.0);
    let dur = if still { 0.0 } else { duration };
    let span = |i: usize| -> (f64, f64) {
        if still {
            return (0.0, 0.0);
        }
        let sh = shots.get(shot.get(i).copied().unwrap_or(0) as usize).copied().unwrap_or(ShotSpan { start: 0.0, end: dur });
        let same = |j: usize| shot.get(j) == shot.get(i);
        let lo = if i > 0 && same(i - 1) { (times[i - 1] + times[i]) / 2.0 } else { sh.start };
        let hi = if i + 1 < n && same(i + 1) { (times[i] + times[i + 1]) / 2.0 } else { sh.end };
        (lo.max(0.0), hi.min(dur).max(lo))
    };
    let mut out: Vec<Run> = Vec::new();
    let mut open: Option<Run> = None;
    for i in 0..n {
        if scores[i] >= threshold {
            let (a, b) = span(i);
            match open.as_mut() {
                Some(r) => {
                    r.end = r.end.max(b);
                    if scores[i] > r.score {
                        r.score = scores[i];
                        r.best = i;
                    }
                }
                None => open = Some(Run { start: a, end: b, best: i, score: scores[i] }),
            }
        } else if let Some(r) = open.take() {
            out.push(r);
        }
    }
    out.extend(open);
    out
}

/// Grow a range to at least `min_len` around `center`, inside `[0, duration]`.
pub fn widen(start: f64, end: f64, center: f64, min_len: f64, duration: f64) -> (f64, f64) {
    if !(duration.is_finite() && duration > 0.0) {
        return (start, end);
    }
    // Padded spoken matches can poke past either end of the media.
    let (start, end) = (start.clamp(0.0, duration), end.clamp(0.0, duration));
    if end - start >= min_len {
        return (start, end);
    }
    let half = min_len / 2.0;
    let mut a = (center - half).max(0.0);
    let mut b = a + min_len;
    if b > duration {
        b = duration;
        a = (b - min_len).max(0.0);
    }
    (a.min(start), b.max(end))
}

/// Merge visual and spoken hits: overlapping (or within `slack` seconds) visual + said hits in
/// the same media become one `Both` hit. Then sort by score and keep `k`.
pub fn merge(mut visual: Vec<Hit>, said: Vec<Hit>, k: usize, slack: Time) -> Vec<Hit> {
    let mut out: Vec<Hit> = Vec::new();
    for s in said {
        let near = |v: &Hit| v.media == s.media && v.range.start <= s.range.end + slack && s.range.start <= v.range.end + slack;
        if let Some(i) = visual.iter().position(near) {
            let v = visual.remove(i);
            let (vs, ss) = (v.visual.unwrap_or(v.score), s.said.unwrap_or(s.score));
            out.push(Hit {
                media: v.media,
                name: v.name,
                range: TimeRange::new(v.range.start.min(s.range.start), v.range.end.max(s.range.end)),
                best: s.best,
                score: 1.0 - (1.0 - vs) * (1.0 - ss),
                why: Why::Both,
                visual: Some(vs),
                said: Some(ss),
                text: s.text,
                tags: v.tags,
            });
        } else {
            out.push(s);
        }
    }
    out.extend(visual);
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.media.cmp(&b.media)).then(a.range.start.cmp(&b.range.start)));
    out.truncate(k);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(m: u64, a: f64, b: f64, score: f32, why: Why) -> Hit {
        Hit {
            media: MediaId(m),
            name: format!("m{m}"),
            range: TimeRange::new(Time::from_secs(a), Time::from_secs(b)),
            best: Time::from_secs(a),
            score,
            why,
            visual: (why == Why::Visual).then_some(score),
            said: (why == Why::Said).then_some(score),
            text: (why == Why::Said).then(|| "words".to_string()),
            tags: vec![],
        }
    }

    #[test]
    fn runs_merge_consecutive_and_respect_shots() {
        let times = [1.0, 3.0, 5.0, 7.0, 9.0];
        let shot = [0, 0, 0, 1, 1];
        let shots = [ShotSpan { start: 0.0, end: 6.0 }, ShotSpan { start: 6.0, end: 10.0 }];
        let scores = [0.9, 0.8, 0.1, 0.7, 0.2];
        let r = visual_runs(&times, &shot, &shots, 10.0, &scores, 0.5);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].start, r[0].end, r[0].best), (0.0, 4.0, 0));
        // Sample at 7.0 is first in its shot, so its range starts at the cut, not at 6.0 midpoint.
        assert_eq!((r[1].start, r[1].end, r[1].best), (6.0, 8.0, 3));
        assert!(visual_runs(&times, &shot, &shots, 10.0, &scores, 0.95).is_empty());
        // Still image.
        let r = visual_runs(&[0.0], &[0], &[], f64::INFINITY, &[0.9], 0.5);
        assert_eq!((r[0].start, r[0].end), (0.0, 0.0));
    }

    #[test]
    fn views_lift_but_only_with_support() {
        assert!((frame_score(0.352, 0.898, 2.5) - 0.88).abs() < 1e-6);
        assert!((frame_score(0.054, 0.627, 2.5) - 0.135).abs() < 1e-6);
        assert_eq!(frame_score(0.9, 0.2, 2.5), 0.9);
        assert_eq!(frame_score(0.3, 0.9, 1.0), 0.3);
    }

    #[test]
    fn widen_keeps_inside_media() {
        assert_eq!(widen(2.0, 2.2, 2.1, 1.0, 10.0), (1.6, 2.6));
        assert_eq!(widen(0.0, 0.2, 0.1, 1.0, 10.0), (0.0, 1.0));
        assert_eq!(widen(9.9, 10.0, 9.95, 1.0, 10.0), (9.0, 10.0));
        assert_eq!(widen(1.0, 5.0, 3.0, 1.0, 10.0), (1.0, 5.0));
        // A spoken match pads its last word by 0.15 s, which can run past the media's end; the
        // hit's range must still be media that exists.
        assert_eq!(widen(5.5, 6.15, 5.8, 1.0, 6.0), (5.0, 6.0));
        assert_eq!(widen(3.0, 6.15, 4.5, 1.0, 6.0), (3.0, 6.0));
        // Media shorter than min_len: the whole media.
        assert_eq!(widen(0.1, 0.2, 0.15, 1.0, 0.5), (0.0, 0.5));
    }

    #[test]
    fn scorer_calibrates_against_background() {
        let q = [1.0, 0.0, 0.0];
        let bg = [0.0, 1.0, 0.0];
        let s = VisualScorer { q: &q, background: vec![&bg], logit_scale: 100.0 };
        let (c, p) = s.score(&[0.8, 0.6, 0.0]);
        assert!((c - 0.8).abs() < 1e-6 && p > 0.99);
        let (_, p) = s.score(&[0.6, 0.8, 0.0]);
        assert!(p < 0.01);
        let (_, p) = s.score(&[0.6, 0.6, 0.529]);
        assert!((p - 0.5).abs() < 0.01);
    }

    #[test]
    fn merge_combines_overlaps_and_ranks() {
        let visual = vec![hit(1, 10.0, 14.0, 0.7, Why::Visual), hit(2, 0.0, 2.0, 0.9, Why::Visual), hit(3, 5.0, 6.0, 0.55, Why::Visual)];
        let said = vec![hit(1, 13.5, 15.0, 0.85, Why::Said), hit(3, 40.0, 41.0, 0.6, Why::Said)];
        let out = merge(visual, said, 10, Time::from_secs(1.0));
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].why, Why::Both);
        assert_eq!(out[0].media, MediaId(1));
        assert!((out[0].score - (1.0 - 0.3 * 0.15)).abs() < 1e-6);
        assert_eq!(out[0].range, TimeRange::new(Time::from_secs(10.0), Time::from_secs(15.0)));
        assert_eq!(out[0].text.as_deref(), Some("words"));
        assert_eq!(out[1].media, MediaId(2));
        // Media 3's spoken hit is far from its visual hit: two separate results.
        assert_eq!(out.iter().filter(|h| h.media == MediaId(3)).count(), 2);
        assert!(out.windows(2).all(|w| w[0].score >= w[1].score));
        assert_eq!(merge(vec![hit(1, 0.0, 1.0, 0.5, Why::Visual)], vec![], 0, Time::ZERO).len(), 0);
    }
}
