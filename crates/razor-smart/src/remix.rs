//! Remix: retime a song to a target length by cutting whole bars out (or repeating them) and
//! crossfading each join on the downbeat, the way Premiere's Remix does.
//!
//! The song is a row of bars. A remix plays the pickup and the first bars (the intro), jumps
//! between bar starts a few times, and finishes with the last bars and the tail (the ending).
//! A dynamic program over (bar, bars played so far, jumps used) picks the jumps that fit the
//! target best for the lowest join cost, where a join costs more when:
//! - the bars around the jump sound different (loudness contour per beat, plus per-beat timbre
//!   or chroma vectors when the analysis has them),
//! - either end sits off the phrase grid (every `phrase_bars` bars, lined up with novelty peaks
//!   when there's a novelty curve),
//! - neither end sits on a section change (novelty), and
//! - there are more jumps.
//!
//! Without a beat grid it falls back to intro plus ending joined by a long crossfade.

use crate::grid::BeatGrid;
use crate::signal::{Envelope, Norm};
use razor_core::ops::PlaceMode;
use razor_core::ops::smart::{Segment, SmartEdit, SmartPlan};
use razor_core::{Item, MediaId, Time, TimeRange, TrackId};
use serde::{Deserialize, Serialize};

const W_JUMP: f32 = 0.75;
const W_DUR: f32 = 6.0;
const MAX_CANDIDATES: usize = 160;
const MAX_UNITS: usize = 256;

/// What the remix knows about the song. Times are the song's source time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Music {
    /// Length of the song.
    pub duration: Time,
    #[serde(default)]
    pub grid: BeatGrid,
    /// Loudness in dB.
    #[serde(default)]
    pub loudness: Option<Envelope>,
    /// How much the sound is changing; peaks at section changes.
    #[serde(default)]
    pub novelty: Option<Envelope>,
    /// One timbre or chroma vector per beat, in the order of `grid.beats` after sorting.
    #[serde(default)]
    pub beat_features: Vec<Vec<f32>>,
}

fn d_intro() -> u32 {
    4
}
fn d_min_seg() -> u32 {
    2
}
fn d_jumps() -> u32 {
    3
}
fn d_xf() -> f64 {
    0.5
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemixOptions {
    /// Length to hit.
    pub target: Time,
    /// Bars from the start that always play (shrinks for short targets).
    #[serde(default = "d_intro")]
    pub intro_bars: u32,
    /// Bars before the tail that always play.
    #[serde(default = "d_intro")]
    pub outro_bars: u32,
    /// Shortest piece between two jumps.
    #[serde(default = "d_min_seg")]
    pub min_segment_bars: u32,
    /// Phrase length in bars; jumps prefer phrase starts. 0 or 1 = no phrase grid.
    #[serde(default = "d_intro")]
    pub phrase_bars: u32,
    /// Most jumps a remix may make (capped at 8).
    #[serde(default = "d_jumps")]
    pub max_jumps: u32,
    /// Crossfade length in beats (kept between 10 ms and 1 s).
    #[serde(default = "d_xf")]
    pub crossfade_beats: f64,
}

impl RemixOptions {
    pub fn new(target: Time) -> RemixOptions {
        RemixOptions {
            target,
            intro_bars: 4,
            outro_bars: 4,
            min_segment_bars: 2,
            phrase_bars: 4,
            max_jumps: 3,
            crossfade_beats: 0.5,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemixMethod {
    /// The song already fits (within half a bar): played whole.
    Whole,
    /// Cut on bars.
    Bars,
    /// No usable beat grid (or a target under two bars): intro and ending joined by a long
    /// crossfade, or just the ending for very short targets.
    Fallback,
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemixJump {
    /// Song time where playback leaves.
    pub from: Time,
    /// Song time where it lands.
    pub to: Time,
    /// Join cost (lower sounds smoother).
    pub cost: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemixPlan {
    /// Song pieces in play order.
    pub segments: Vec<Segment>,
    pub jumps: Vec<RemixJump>,
    /// Length of the remix.
    pub duration: Time,
    pub target: Time,
    /// `duration - target`: positive when the remix runs long.
    pub error: Time,
    pub method: RemixMethod,
}

impl RemixPlan {
    fn from_segments(segments: Vec<Segment>, jumps: Vec<RemixJump>, target: Time, method: RemixMethod) -> RemixPlan {
        let duration = segments.iter().fold(Time::ZERO, |a, s| a + s.source.duration());
        RemixPlan { segments, jumps, duration, target, error: duration - target, method }
    }

    /// Lay the remix on `track` from `at`.
    pub fn to_plan(&self, track: TrackId, media: MediaId, at: Time) -> SmartPlan {
        SmartPlan::new("Remix").with(SmartEdit::PlaceSegments { track, media, at, segments: self.segments.clone(), mode: PlaceMode::Overwrite })
    }

    /// Replace a song already on the timeline with the remix, starting where it started.
    /// None when the item isn't a media clip.
    pub fn to_plan_replacing(&self, item: &Item, track: TrackId) -> Option<SmartPlan> {
        let media = item.media()?;
        Some(
            SmartPlan::new("Remix")
                .with(SmartEdit::Remove { items: vec![item.id], ripple: false, linked: false })
                .with(SmartEdit::PlaceSegments { track, media, at: item.start, segments: self.segments.clone(), mode: PlaceMode::Overwrite }),
        )
    }
}

/// Retime `music` to `opts.target`. Deterministic; a few milliseconds for a normal song and
/// bounded for hour-long mixes (candidate bars and length units are thinned past 160 bars).
pub fn remix(music: &Music, opts: &RemixOptions) -> RemixPlan {
    let dur = music.duration;
    let target = opts.target;
    if dur <= Time::ZERO || target <= Time::ZERO {
        return RemixPlan::from_segments(Vec::new(), Vec::new(), target, RemixMethod::Fallback);
    }
    let bars = music.grid.bars(dur);
    let beat = music.grid.beat_len();
    let (Some(beat), true) = (beat, bars.len() >= 3) else {
        return fallback(dur, target);
    };
    let mut spans: Vec<i64> = bars.windows(2).map(|w| (w[1] - w[0]).0).collect();
    spans.sort();
    let bar_len = Time(spans[spans.len() / 2].max(1));
    if (target - dur).abs() <= Time(bar_len.0 / 2) {
        return whole(dur, target);
    }
    let nb = bars.len() - 1;
    let pickup = bars[0];
    let tail = dur - bars[nb];
    let t_bars = (target - pickup - tail).secs() / bar_len.secs();
    if t_bars < 2.0 {
        return fallback(dur, target);
    }
    let lengthen = target > dur;

    // Intro, outro and segment minimums, shrunk to fit short targets and short songs.
    let avail = (t_bars.round() as usize).max(2);
    let mut intro = opts.intro_bars.max(1) as usize;
    let mut outro = opts.outro_bars.max(1) as usize;
    if intro + outro > avail {
        intro = (avail / 2).max(1);
        outro = (avail - intro).max(1);
    }
    intro = intro.min(nb);
    outro = outro.min(nb);
    let min_seg = (opts.min_segment_bars.max(1) as usize).min(intro).min(outro).max(1);

    let feats = BarFeatures::new(music, &bars, dur, beat);
    let phrase = opts.phrase_bars.max(1) as usize;
    let phase = feats.phrase_phase(phrase, nb);
    let pen = |k: usize| -> f32 {
        if phrase <= 1 {
            return 0.0;
        }
        let off = (k + phrase - phase % phrase) % phrase;
        if off == 0 {
            0.0
        } else if phrase % 2 == 0 && off % (phrase / 2) == 0 {
            0.4
        } else {
            1.0
        }
    };

    // Candidate bar starts: all of them for a song, a phrase-aligned subset for long mixes.
    let cands: Vec<usize> = if nb + 1 <= MAX_CANDIDATES {
        (0..=nb).collect()
    } else {
        let mut step = nb.div_ceil(MAX_CANDIDATES - 2);
        step = step.div_ceil(phrase) * phrase;
        let mut v: Vec<usize> = (0..=nb).filter(|k| (k + step - phase % step) % step == 0).collect();
        v.push(0);
        v.push(nb);
        v.sort();
        v.dedup();
        v
    };
    let kn = cands.len();
    let last = kn - 1;

    // Length is counted in units of `g` bars so the table stays small on long mixes.
    let max_bars = t_bars.ceil() as usize + 1;
    let g = (max_bars + 1).div_ceil(MAX_UNITS).max(1);
    let mq = max_bars.div_ceil(g) + 1;
    let units = |len: usize| (len + g / 2) / g;

    let mut cost = vec![0.0f32; kn * kn];
    for b in 0..kn {
        for c in 0..kn {
            if b != c {
                cost[b * kn + c] = W_JUMP + feats.join(cands[b], cands[c]) + pen(cands[b]) + pen(cands[c]);
            }
        }
    }

    let jmax = opts.max_jumps.min(8) as usize;
    let size = (jmax + 1) * kn * mq;
    let idx = |j: usize, c: usize, m: usize| (j * kn + c) * mq + m;
    let inf = f32::INFINITY;
    // a: just finished a segment at candidate c. l: just landed at c after a jump.
    let mut a = vec![inf; size];
    let mut pa = vec![u32::MAX; size];
    let mut l = vec![inf; size];
    let mut pl = vec![u32::MAX; size];
    for e in 0..kn {
        let len = cands[e];
        if len >= intro {
            let u = units(len);
            if u < mq {
                a[idx(0, e, u)] = 0.0;
            }
        }
    }
    let need_after = min_seg.min(outro);
    let mut from: Vec<(usize, f32)> = Vec::with_capacity(kn);
    for j in 1..=jmax {
        for m in 0..mq {
            // Only a few bars are reachable with exactly m bars played: jump from those.
            from.clear();
            from.extend((0..last).filter_map(|b| {
                let v = a[idx(j - 1, b, m)];
                v.is_finite().then_some((b, v))
            }));
            if from.is_empty() {
                continue;
            }
            for c in 0..kn {
                if cands[c] + need_after > nb {
                    continue;
                }
                let (mut best, mut arg) = (inf, u32::MAX);
                for &(b, v) in &from {
                    if b == c || (!lengthen && cands[c] <= cands[b]) {
                        continue;
                    }
                    let x = v + cost[b * kn + c];
                    if x < best {
                        best = x;
                        arg = b as u32;
                    }
                }
                l[idx(j, c, m)] = best;
                pl[idx(j, c, m)] = arg;
            }
        }
        for c in 0..kn {
            for m in 0..mq {
                let v = l[idx(j, c, m)];
                if !v.is_finite() {
                    continue;
                }
                for e in c + 1..kn {
                    let len = cands[e] - cands[c];
                    let need = if e == last { outro } else { min_seg };
                    if len < need {
                        continue;
                    }
                    let m2 = m + units(len);
                    if m2 >= mq {
                        break;
                    }
                    let i2 = idx(j, e, m2);
                    if v < a[i2] {
                        a[i2] = v;
                        pa[i2] = (c * mq + m) as u32;
                    }
                }
            }
        }
    }

    // Song time of a segment's ends: the first segment starts at 0 (with the pickup), the last
    // runs to the end. A later segment landing on bar 0 starts on its downbeat: replaying the
    // pickup there would push every bar after the join off the beat.
    let seg_time = |first: bool, s: usize, e: usize| -> TimeRange {
        let a = if first { Time::ZERO } else { bars[s] };
        let b = if e == nb { dur } else { bars[e] };
        TimeRange::new(a, b)
    };
    let mut best: Option<(f32, Vec<(usize, usize)>, Vec<(usize, usize)>)> = None;
    for j in 0..=jmax {
        for m in 0..mq {
            let v = a[idx(j, last, m)];
            if !v.is_finite() {
                continue;
            }
            let mut segs = Vec::new();
            let mut jumps = Vec::new();
            let (mut jj, mut e, mut mm) = (j, last, m);
            loop {
                if jj == 0 {
                    segs.push((0, e));
                    break;
                }
                let p = pa[idx(jj, e, mm)] as usize;
                let (c, mprev) = (p / mq, p % mq);
                segs.push((c, e));
                let b = pl[idx(jj, c, mprev)] as usize;
                jumps.push((b, c));
                jj -= 1;
                e = b;
                mm = mprev;
            }
            segs.reverse();
            jumps.reverse();
            let real = segs.iter().enumerate().fold(Time::ZERO, |acc, (i, &(s, e))| acc + seg_time(i == 0, cands[s], cands[e]).duration());
            let err = (real - target).secs() / bar_len.secs();
            let score = v + W_DUR * (err * err) as f32;
            if best.as_ref().map(|b| score < b.0).unwrap_or(true) {
                best = Some((score, segs, jumps));
            }
        }
    }
    let Some((_, segs, jumps)) = best else {
        return fallback(dur, target);
    };
    let xf = if opts.crossfade_beats > 0.0 {
        beat.scale(opts.crossfade_beats).clamp(Time::from_millis(10), Time::from_millis(1000))
    } else {
        Time::ZERO
    };
    let segments: Vec<Segment> = segs
        .iter()
        .enumerate()
        .map(|(i, &(s, e))| Segment { source: seg_time(i == 0, cands[s], cands[e]), crossfade_in: if i == 0 { Time::ZERO } else { xf } })
        .collect();
    let jumps: Vec<RemixJump> = jumps
        .iter()
        .map(|&(b, c)| RemixJump { from: bars[cands[b]], to: bars[cands[c]], cost: cost[b * kn + c] })
        .collect();
    RemixPlan::from_segments(segments, jumps, target, RemixMethod::Bars)
}

fn whole(dur: Time, target: Time) -> RemixPlan {
    let seg = Segment { source: TimeRange::new(Time::ZERO, dur), crossfade_in: Time::ZERO };
    RemixPlan::from_segments(vec![seg], Vec::new(), target, RemixMethod::Whole)
}

/// No grid: whole song if it already fits, the ending alone for targets under 4 s, else the
/// first and last halves of the target joined by a crossfade of up to 2 s.
fn fallback(dur: Time, target: Time) -> RemixPlan {
    if target >= dur {
        return whole(dur, target);
    }
    if target < Time::from_secs(4.0) {
        let seg = Segment { source: TimeRange::new(dur - target, dur), crossfade_in: Time::ZERO };
        return RemixPlan::from_segments(vec![seg], Vec::new(), target, RemixMethod::Fallback);
    }
    let h = Time(target.0 / 2);
    let xf = Time::from_secs(2.0).min(Time(target.0 / 4));
    let a = Segment { source: TimeRange::new(Time::ZERO, h), crossfade_in: Time::ZERO };
    let b = Segment { source: TimeRange::new(dur - (target - h), dur), crossfade_in: xf };
    let jump = RemixJump { from: h, to: dur - (target - h), cost: 0.0 };
    RemixPlan::from_segments(vec![a, b], vec![jump], target, RemixMethod::Fallback)
}

/// Per-bar sound descriptions used to price joins.
struct BarFeatures {
    /// Loudness per beat of each bar, scaled 0..1.
    contour: Vec<Vec<f32>>,
    /// Mean timbre vector per bar, unit length.
    timbre: Vec<Vec<f32>>,
    /// Novelty at each bar start, scaled 0..1 (empty without a novelty curve).
    novelty: Vec<f32>,
}

impl BarFeatures {
    fn new(music: &Music, bars: &[Time], dur: Time, beat: Time) -> BarFeatures {
        let nb = bars.len() - 1;
        let bpb = music.grid.beats_per_bar.max(1) as i64;
        let mut contour = Vec::new();
        if let Some(e) = music.loudness.as_ref().filter(|e| !e.is_empty()) {
            let norm = Norm::percentiles(&e.values, 10.0, 95.0);
            for k in 0..nb {
                let (a, b) = (bars[k], bars[k + 1]);
                contour.push(
                    (0..bpb)
                        .map(|q| {
                            let s = Time(a.0 + (b.0 - a.0) * q / bpb);
                            let t = Time(a.0 + (b.0 - a.0) * (q + 1) / bpb);
                            norm.apply(e.mean(TimeRange::new(s, t)))
                        })
                        .collect(),
                );
            }
        }
        let mut timbre = Vec::new();
        let beats = music.grid.clean_beats(dur);
        if !music.beat_features.is_empty() && music.beat_features.len() == beats.len() {
            let dim = music.beat_features[0].len();
            for k in 0..nb {
                let i0 = beats.partition_point(|t| *t < bars[k]);
                let i1 = beats.partition_point(|t| *t < bars[k + 1]);
                let mut v = vec![0.0f32; dim];
                for f in &music.beat_features[i0..i1.max(i0)] {
                    for (x, y) in v.iter_mut().zip(f) {
                        *x += *y;
                    }
                }
                let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                if n > 0.0 {
                    v.iter_mut().for_each(|x| *x /= n);
                }
                timbre.push(v);
            }
        }
        let mut novelty = Vec::new();
        if let Some(e) = music.novelty.as_ref().filter(|e| !e.is_empty()) {
            let norm = Norm::percentiles(&e.values, 10.0, 95.0);
            let half = Time(beat.0 / 2);
            novelty = bars.iter().map(|t| norm.apply(e.max(TimeRange::new(*t - half, *t + half)))).collect();
        }
        BarFeatures { contour, timbre, novelty }
    }

    /// How different two bars sound, 0 (same) and up.
    fn dist(&self, x: usize, y: usize) -> f32 {
        let mut d = 0.0;
        if let (Some(a), Some(b)) = (self.contour.get(x), self.contour.get(y)) {
            d += a.iter().zip(b).map(|(p, q)| (p - q).abs()).sum::<f32>() / a.len().max(1) as f32;
        }
        if let (Some(a), Some(b)) = (self.timbre.get(x), self.timbre.get(y)) {
            let dot: f32 = a.iter().zip(b).map(|(p, q)| p * q).sum();
            d += (1.0 - dot) * 0.5;
        }
        d
    }

    /// Cost of leaving at bar start `b` and landing at bar start `c`: the bars on either side
    /// should stand in for each other, and the bar heard before the jump should flow into the
    /// bar heard after it.
    fn join(&self, b: usize, c: usize) -> f32 {
        let nb = self.contour.len().max(self.timbre.len());
        let mut sum = 0.0;
        let mut w = 0.0;
        if b >= 1 && c >= 1 {
            sum += self.dist(b - 1, c - 1);
            w += 1.0;
        }
        if b < nb && c < nb {
            sum += self.dist(b, c);
            w += 1.0;
        }
        if b >= 1 && c < nb {
            sum += 2.0 * self.dist(b - 1, c);
            w += 2.0;
        }
        let mut cost = if w > 0.0 { sum / w } else { 0.0 };
        if !self.novelty.is_empty() {
            let nv = |k: usize| self.novelty.get(k).copied().unwrap_or(0.0);
            cost += 0.25 * ((1.0 - nv(b)) + (1.0 - nv(c)));
        }
        cost
    }

    /// Which bar offset starts phrases: the one whose bar starts carry the most novelty.
    fn phrase_phase(&self, phrase: usize, nb: usize) -> usize {
        if phrase <= 1 || self.novelty.is_empty() {
            return 0;
        }
        let mut best = (0, f32::NEG_INFINITY);
        for p in 0..phrase {
            let s: f32 = (p..=nb).step_by(phrase).map(|k| self.novelty.get(k).copied().unwrap_or(0.0)).sum();
            if s > best.1 + 1e-6 {
                best = (p, s);
            }
        }
        best.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranges::tests::s;

    /// Steady 120 bpm song: 2 s bars, beats every 0.5 s.
    fn song(bars: usize) -> Music {
        let dur = s(bars as f64 * 2.0);
        Music { duration: dur, grid: BeatGrid::steady(120.0, Time::ZERO, dur, 4), ..Default::default() }
    }

    /// Loudness that holds `levels[k]` dB through bar k.
    fn loudness(levels: &[f32]) -> Envelope {
        let dur = s(levels.len() as f64 * 2.0);
        Envelope::from_fn(TimeRange::new(Time::ZERO, dur), Time::from_millis(100), |t| levels[((t.secs() / 2.0) as usize).min(levels.len() - 1)])
    }

    fn check_shape(p: &RemixPlan, dur: Time) {
        assert!(!p.segments.is_empty());
        assert_eq!(p.segments[0].source.start, Time::ZERO, "keeps the intro");
        assert_eq!(p.segments.last().unwrap().source.end, dur, "keeps the ending");
        assert_eq!(p.segments.len(), p.jumps.len() + 1);
        let total = p.segments.iter().fold(Time::ZERO, |a, s| a + s.source.duration());
        assert_eq!(total, p.duration);
        for sg in &p.segments {
            assert!(sg.source.start >= Time::ZERO && sg.source.end <= dur && !sg.source.is_empty());
        }
    }

    #[test]
    fn shortens_to_whole_bars() {
        // 88 whole bars plus a one-bar tail (the last downbeat). 34 s = 16 bars + tail, so
        // one jump of 72 bars can sit on phrase starts at both ends.
        let m = song(89);
        let p = remix(&m, &RemixOptions::new(s(34.0)));
        assert_eq!(p.method, RemixMethod::Bars);
        check_shape(&p, m.duration);
        assert_eq!(p.duration, s(34.0));
        assert_eq!(p.error, Time::ZERO);
        // Every join is on a bar and the intro and outro are at least 4 bars.
        for sg in &p.segments {
            assert_eq!(sg.source.start.0 % s(2.0).0, 0);
        }
        assert!(p.segments[0].source.duration() >= s(8.0));
        assert!(p.segments.last().unwrap().source.duration() >= s(8.0));
        assert_eq!(p.segments[1].crossfade_in, s(0.25));
        // On a flat song the cheapest remix is one jump on phrase starts.
        assert_eq!(p.jumps.len(), 1);
        assert_eq!(p.jumps[0].from.0 % s(8.0).0, 0);
        assert_eq!(p.jumps[0].to.0 % s(8.0).0, 0);
    }

    #[test]
    fn odd_target_rounds_to_nearest_bar() {
        let m = song(60);
        let p = remix(&m, &RemixOptions::new(s(41.3)));
        check_shape(&p, m.duration);
        assert!(p.error.abs() <= s(1.0), "{}", p.error);
        assert_eq!(p.duration, s(42.0));
    }

    #[test]
    fn picks_the_join_that_sounds_alike() {
        // 96 bars of scattered levels; bars 66..=69 copy bars 18..=21. Cutting 48 bars with
        // one jump should leave at bar 20 and land at bar 68.
        let mut levels = Vec::new();
        let mut x: u32 = 12345;
        for _ in 0..96 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            levels.push(-30.0 + ((x >> 16) % 2400) as f32 / 100.0);
        }
        let twin = [-20.0, -12.0, -12.5, -25.0];
        for i in 0..4 {
            levels[18 + i] = twin[i];
            levels[66 + i] = twin[i];
        }
        let mut m = song(96);
        m.loudness = Some(loudness(&levels));
        let p = remix(&m, &RemixOptions::new(s(96.0)));
        check_shape(&p, m.duration);
        assert_eq!(p.duration, s(96.0));
        assert_eq!(p.jumps.len(), 1, "{:?}", p.jumps);
        assert_eq!((p.jumps[0].from, p.jumps[0].to), (s(40.0), s(136.0)));
    }

    #[test]
    fn timbre_vectors_steer_the_join() {
        // Twelve-bar sections alternating between two timbres. Cutting 16 bars with one jump:
        // most phrase-aligned jumps land in the other timbre; the chosen one must land in the
        // timbre it leaves and flow on from the bar heard before it.
        let mut m = song(48);
        let beats = m.grid.clean_beats(m.duration);
        let sec = |t: Time| ((t.secs() / 2.0 + 1e-9) as usize / 12) % 2;
        m.beat_features = beats.iter().map(|t| if sec(*t) == 0 { vec![1.0, 0.0] } else { vec![0.0, 1.0] }).collect();
        let p = remix(&m, &RemixOptions { max_jumps: 1, ..RemixOptions::new(s(64.0)) });
        check_shape(&p, m.duration);
        assert_eq!(p.duration, s(64.0));
        let j = p.jumps[0];
        assert_eq!(sec(j.from), sec(j.to), "{j:?}");
        assert_eq!(sec(j.from - s(2.0)), sec(j.to), "{j:?}");
        assert_eq!(j.from.0 % s(8.0).0, 0, "{j:?}");
    }

    #[test]
    fn lengthens_by_repeating() {
        let m = song(32);
        let p = remix(&m, &RemixOptions::new(s(120.0)));
        assert_eq!(p.method, RemixMethod::Bars);
        check_shape(&p, m.duration);
        assert_eq!(p.duration, s(120.0));
        assert!(p.segments.windows(2).any(|w| w[1].source.start < w[0].source.end), "repeats something");
    }

    #[test]
    fn a_jump_back_to_the_first_bar_lands_on_its_downbeat_not_the_pickup() {
        // A one-beat pickup before the first downbeat. Repeating from bar 0 must land on bar
        // 0's downbeat; replaying the pickup mid-song knocks every bar after the join off the
        // beat.
        let mut checked = 0;
        for bars in [6usize, 8, 10, 12] {
            for target in [40.0, 50.0, 60.0, 75.0, 90.0] {
                let dur = s(0.5 + bars as f64 * 2.0);
                let m = Music { duration: dur, grid: BeatGrid::steady(120.0, s(0.5), dur, 4), ..Default::default() };
                let p = remix(&m, &RemixOptions::new(s(target)));
                if p.method != RemixMethod::Bars {
                    continue;
                }
                for (k, j) in p.jumps.iter().enumerate() {
                    checked += 1;
                    assert_eq!(p.segments[k + 1].source.start, j.to, "bars {bars} target {target}: {:?}", p.segments);
                }
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn already_fits_plays_whole() {
        let m = song(30);
        let p = remix(&m, &RemixOptions::new(s(60.5)));
        assert_eq!(p.method, RemixMethod::Whole);
        assert_eq!(p.segments.len(), 1);
        assert_eq!(p.error, s(-0.5));
    }

    #[test]
    fn no_beats_falls_back() {
        let m = Music { duration: s(180.0), ..Default::default() };
        let p = remix(&m, &RemixOptions::new(s(30.0)));
        assert_eq!(p.method, RemixMethod::Fallback);
        assert_eq!(p.segments.len(), 2);
        assert_eq!(p.duration, s(30.0));
        assert_eq!(p.segments[1].source.end, s(180.0));
        assert_eq!(p.segments[1].crossfade_in, s(2.0));
        // Tiny target: just the ending.
        let p = remix(&m, &RemixOptions::new(s(2.0)));
        assert_eq!(p.segments, vec![Segment { source: TimeRange::new(s(178.0), s(180.0)), crossfade_in: Time::ZERO }]);
        // Target past the end with no grid: the whole song.
        let p = remix(&m, &RemixOptions::new(s(200.0)));
        assert_eq!(p.method, RemixMethod::Whole);
        // Nothing to work with.
        let p = remix(&Music::default(), &RemixOptions::new(s(10.0)));
        assert!(p.segments.is_empty());
    }

    #[test]
    fn short_target_on_a_grid() {
        // 3 bars of target out of 40: still keeps start and end.
        let m = song(40);
        let p = remix(&m, &RemixOptions::new(s(6.0)));
        check_shape(&p, m.duration);
        assert_eq!(p.duration, s(6.0));
        // Under two bars goes to the fallback.
        let p = remix(&m, &RemixOptions::new(s(3.0)));
        assert_eq!(p.method, RemixMethod::Fallback);
        assert_eq!(p.duration, s(3.0));
    }

    #[test]
    fn hour_long_mix_stays_bounded() {
        let m = song(1800);
        let t0 = std::time::Instant::now();
        let p = remix(&m, &RemixOptions::new(s(1800.0)));
        let took = t0.elapsed();
        eprintln!("remix, one hour: {took:?}");
        check_shape(&p, m.duration);
        assert!(p.error.abs() <= s(16.0), "{}", p.error);
        assert!(took.as_secs_f64() < 5.0, "{took:?}");
    }

    #[test]
    fn plan_replaces_the_song() {
        let m = song(60);
        let p = remix(&m, &RemixOptions::new(s(30.0)));
        let plan = p.to_plan(TrackId(5), MediaId(7), s(1.0));
        assert_eq!(plan.edits.len(), 1);
        let j = serde_json::to_string(&p).unwrap();
        let back: RemixPlan = serde_json::from_str(&j).unwrap();
        assert_eq!(back, p);
    }
}
