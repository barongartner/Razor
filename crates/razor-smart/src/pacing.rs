//! Pacing: how fast the cutting is, where it drags, and a plan to tighten it.
//!
//! `analyze_pacing` reads the shots on a picture track (through edits that just continue the
//! same take count as one shot) and reports a shots-per-minute curve over a sliding window,
//! average shot length per section (chapters, or fixed blocks), and flags long shots: at least
//! `long_factor` times the median and never under `long_abs`. With a motion curve, each shot also gets
//! a 0..1 motion level (scaled across the shots, 10th to 90th percentile) and static shots are
//! marked.
//!
//! `tighten` then trims shots toward a target average length. It water-fills: every shot is
//! cut down toward one common cap, and static shots get a lower cap than busy ones, so the
//! longest, stillest shots lose the most. A shot never drops below `min_keep` or loses more than
//! `max_fraction`, and with a transcript only the silence at the trimmed end goes, never a word.
//! The trims are one ripple delete across every track, so sync holds.

use crate::signal::{Envelope, Norm};
use razor_core::ops::smart::{SmartEdit, SmartPlan};
use razor_core::{Item, ItemId, ItemKind, Rate, Sequence, Time, TimeRange, TrackId, Word};
use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}
fn d_window() -> Time {
    Time::from_secs(30.0)
}
fn d_hop() -> Time {
    Time::from_secs(5.0)
}
fn d_section() -> Time {
    Time::from_secs(60.0)
}
fn d_long_abs() -> Time {
    Time::from_secs(8.0)
}
fn d_long_factor() -> f32 {
    2.5
}
fn d_static() -> f32 {
    0.35
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PacingOptions {
    /// Width of the sliding window for the shots-per-minute curve.
    #[serde(default = "d_window")]
    pub window: Time,
    /// Curve sample spacing.
    #[serde(default = "d_hop")]
    pub hop: Time,
    /// Sections to report (chapters). Empty: blocks of `section_len`.
    #[serde(default)]
    pub sections: Vec<TimeRange>,
    #[serde(default = "d_section")]
    pub section_len: Time,
    /// Shots under this are never flagged long.
    #[serde(default = "d_long_abs")]
    pub long_abs: Time,
    /// A shot this many times the median length (and at least `long_abs`) is flagged.
    #[serde(default = "d_long_factor")]
    pub long_factor: f32,
    /// Motion level (0..1) under which a shot counts as static.
    #[serde(default = "d_static")]
    pub static_below: f32,
    /// Treat a through edit (the same take continuing) as no cut.
    #[serde(default = "yes")]
    pub merge_through_edits: bool,
}

impl Default for PacingOptions {
    fn default() -> Self {
        PacingOptions {
            window: d_window(),
            hop: d_hop(),
            sections: Vec::new(),
            section_len: d_section(),
            long_abs: d_long_abs(),
            long_factor: d_long_factor(),
            static_below: d_static(),
            merge_through_edits: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaceShot {
    /// The items making up the shot (more than one across through edits).
    pub items: Vec<ItemId>,
    pub range: TimeRange,
    /// 0..1 across the shots; None without a motion curve.
    pub motion: Option<f32>,
    pub is_static: bool,
    pub long: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PacePoint {
    pub t: Time,
    pub shots_per_minute: f32,
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaceSection {
    pub range: TimeRange,
    /// Shots whose middle falls in the section.
    pub shots: usize,
    pub avg_len: Time,
    pub shots_per_minute: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PacingReport {
    pub shots: Vec<PaceShot>,
    pub curve: Vec<PacePoint>,
    pub sections: Vec<PaceSection>,
    pub average: Time,
    pub median: Time,
    pub shots_per_minute: f32,
    /// Indices into `shots`, longest first.
    pub long_shots: Vec<usize>,
}

fn continues(a: &Item, b: &Item) -> bool {
    match (&a.kind, &b.kind) {
        (ItemKind::Media { media: m1, source_in: s1, speed: p1, stream: st1 }, ItemKind::Media { media: m2, source_in: s2, speed: p2, stream: st2 }) => {
            let plain = |p: &razor_core::Speed| !p.reverse && p.remap.is_empty() && (p.rate - 1.0).abs() < 1e-9;
            m1 == m2 && st1 == st2 && plain(p1) && plain(p2) && b.start == a.end() && (*s1 + a.duration - *s2).abs() <= Time::from_millis(1)
        }
        _ => false,
    }
}

fn per_minute(n: usize, d: Time) -> f32 {
    if d > Time::ZERO { (n as f64 / (d.secs() / 60.0)) as f32 } else { 0.0 }
}

/// Read the pacing of the picture track `track`. `motion` is on timeline time.
pub fn analyze_pacing(seq: &Sequence, track: TrackId, motion: Option<&Envelope>, opts: &PacingOptions) -> PacingReport {
    let Some(t) = seq.track(track) else { return PacingReport::default() };
    let mut shots: Vec<PaceShot> = Vec::new();
    let mut prev: Option<&Item> = None;
    for it in t.items.iter().filter(|i| i.enabled) {
        match (shots.last_mut(), prev) {
            (Some(s), Some(p)) if opts.merge_through_edits && continues(p, it) => {
                s.items.push(it.id);
                s.range.end = it.end();
            }
            _ => shots.push(PaceShot { items: vec![it.id], range: TimeRange::new(it.start, it.end()), motion: None, is_static: false, long: false }),
        }
        prev = Some(it);
    }
    if shots.is_empty() {
        return PacingReport::default();
    }
    let mut lens: Vec<Time> = shots.iter().map(|s| s.range.duration()).collect();
    let total: Time = lens.iter().fold(Time::ZERO, |a, b| a + *b);
    let average = Time(total.0 / shots.len() as i64);
    lens.sort();
    let median = lens[lens.len() / 2];
    let span = TimeRange::new(shots[0].range.start, shots.last().unwrap().range.end);

    if let Some(env) = motion.filter(|e| !e.is_empty()) {
        let raw: Vec<f32> = shots.iter().map(|s| env.mean(s.range)).collect();
        let n = Norm::percentiles(&raw, 10.0, 90.0);
        for (s, r) in shots.iter_mut().zip(raw) {
            let m = n.apply(r).clamp(0.0, 1.0);
            s.motion = Some(m);
            s.is_static = m < opts.static_below;
        }
    }
    let long_cut = opts.long_abs.max(median.scale(opts.long_factor as f64)).max(Time::from_millis(1));
    let mut long_shots: Vec<usize> = Vec::new();
    for (i, s) in shots.iter_mut().enumerate() {
        if s.range.duration() >= long_cut {
            s.long = true;
            long_shots.push(i);
        }
    }
    long_shots.sort_by(|a, b| shots[*b].range.duration().cmp(&shots[*a].range.duration()).then(a.cmp(b)));

    // Shots per minute: shot starts inside a window centred on each sample.
    let starts: Vec<Time> = shots.iter().map(|s| s.range.start).collect();
    let hop = opts.hop.max(Time::from_millis(100));
    let half = Time(opts.window.max(hop).0 / 2);
    let mut curve = Vec::new();
    let mut x = span.start;
    while x <= span.end {
        let (a, b) = ((x - half).max(span.start), (x + half).min(span.end));
        let n = starts.partition_point(|t| *t < b) - starts.partition_point(|t| *t < a);
        curve.push(PacePoint { t: x, shots_per_minute: per_minute(n, b - a) });
        x += hop;
    }
    // Sections.
    let ranges: Vec<TimeRange> = if opts.sections.is_empty() {
        let step = opts.section_len.max(Time::from_secs(1.0));
        let mut v = Vec::new();
        let mut a = span.start;
        while a < span.end {
            v.push(TimeRange::new(a, (a + step).min(span.end)));
            a += step;
        }
        v
    } else {
        opts.sections.clone()
    };
    let sections = ranges
        .iter()
        .map(|r| {
            let inside: Vec<&PaceShot> = shots.iter().filter(|s| r.contains(Time(s.range.start.0 + s.range.duration().0 / 2))).collect();
            let sum = inside.iter().fold(Time::ZERO, |a, s| a + s.range.duration());
            let avg = if inside.is_empty() { Time::ZERO } else { Time(sum.0 / inside.len() as i64) };
            PaceSection { range: *r, shots: inside.len(), avg_len: avg, shots_per_minute: per_minute(inside.len(), r.duration()) }
        })
        .collect();
    let spm = per_minute(shots.len(), span.duration());
    PacingReport { shots, curve, sections, average, median, shots_per_minute: spm, long_shots }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrimEnd {
    #[default]
    Tail,
    Head,
    Both,
}

fn d_min_keep() -> Time {
    Time::from_secs(1.5)
}
fn d_max_fraction() -> f32 {
    0.5
}
fn d_static_weight() -> f32 {
    1.0
}
fn d_pad() -> Time {
    Time::from_millis(150)
}
fn d_min_trim() -> Time {
    Time::from_millis(100)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TightenOptions {
    /// Average shot length to aim for.
    pub target_avg: Time,
    /// No shot gets shorter than this.
    #[serde(default = "d_min_keep")]
    pub min_keep: Time,
    /// Most of a shot that may go, 0..1.
    #[serde(default = "d_max_fraction")]
    pub max_fraction: f32,
    #[serde(default)]
    pub from: TrimEnd,
    /// How much harder static shots are cut: a static shot's cap is divided by
    /// 1 + static_weight * (1 - motion).
    #[serde(default = "d_static_weight")]
    pub static_weight: f32,
    /// Transcript in timeline time: only silence at the trimmed end may go.
    #[serde(default)]
    pub words: Vec<Word>,
    /// Room kept after the last word (or before the first).
    #[serde(default = "d_pad")]
    pub pad: Time,
    /// Trims shorter than this are dropped.
    #[serde(default = "d_min_trim")]
    pub min_trim: Time,
    #[serde(default)]
    pub rate: Option<Rate>,
}

impl TightenOptions {
    pub fn new(target_avg: Time) -> TightenOptions {
        TightenOptions {
            target_avg,
            min_keep: d_min_keep(),
            max_fraction: d_max_fraction(),
            from: TrimEnd::Tail,
            static_weight: d_static_weight(),
            words: Vec::new(),
            pad: d_pad(),
            min_trim: d_min_trim(),
            rate: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShotTrim {
    /// Index into the report's shots.
    pub shot: usize,
    /// Timeline ranges removed (one, or two with `TrimEnd::Both`), before any ripple.
    pub cut: Vec<TimeRange>,
    pub amount: Time,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TightenPlan {
    pub trims: Vec<ShotTrim>,
    pub avg_before: Time,
    pub avg_after: Time,
    pub removed: Time,
}

impl TightenPlan {
    /// One ripple delete. `tracks` empty = every unlocked track.
    pub fn to_plan(&self, tracks: Vec<TrackId>) -> SmartPlan {
        let ranges: Vec<TimeRange> = self.trims.iter().flat_map(|t| t.cut.iter().copied()).collect();
        let mut p = SmartPlan::new("Tighten pacing");
        if !ranges.is_empty() {
            p.edits.push(SmartEdit::RippleDelete { ranges, tracks });
        }
        p
    }
}

/// Plan trims that bring the average shot length down to `opts.target_avg`.
pub fn tighten(report: &PacingReport, opts: &TightenOptions) -> TightenPlan {
    let n = report.shots.len();
    let mut plan = TightenPlan { avg_before: report.average, avg_after: report.average, ..Default::default() };
    if n == 0 {
        return plan;
    }
    let total: Time = report.shots.iter().fold(Time::ZERO, |a, s| a + s.range.duration());
    let excess = total - Time(opts.target_avg.0.saturating_mul(n as i64));
    if excess <= Time::ZERO {
        return plan;
    }
    let mut words: Vec<&Word> = opts.words.iter().collect();
    words.sort_by_key(|w| w.start);
    // How much each shot may lose, and how hard it's pushed.
    let room: Vec<f64> = report
        .shots
        .iter()
        .map(|s| {
            let len = s.range.duration();
            let mut m = (len - opts.min_keep).min(len.scale(opts.max_fraction.clamp(0.0, 1.0) as f64)).max(Time::ZERO);
            if !words.is_empty() {
                let lo = words.partition_point(|w| w.end <= s.range.start);
                let inside: Vec<&&Word> = words[lo..].iter().take_while(|w| w.start < s.range.end).collect();
                if let (Some(first), Some(last)) = (inside.first(), inside.last()) {
                    let tail = (s.range.end - (last.end + opts.pad)).max(Time::ZERO);
                    let head = ((first.start - opts.pad) - s.range.start).max(Time::ZERO);
                    let free = match opts.from {
                        TrimEnd::Tail => tail,
                        TrimEnd::Head => head,
                        TrimEnd::Both => Time(tail.min(head).0 * 2),
                    };
                    m = m.min(free);
                }
            }
            m.secs()
        })
        .collect();
    let k: Vec<f64> = report.shots.iter().map(|s| 1.0 + opts.static_weight.max(0.0) as f64 * (1.0 - s.motion.unwrap_or(1.0) as f64)).collect();
    let len: Vec<f64> = report.shots.iter().map(|s| s.range.duration().secs()).collect();
    let trim_at = |cap: f64, i: usize| (len[i] - cap / k[i]).clamp(0.0, room[i]);
    let want = excess.secs();
    let sum_at = |cap: f64| (0..n).map(|i| trim_at(cap, i)).sum::<f64>();
    let (mut lo, mut hi) = (0.0f64, len.iter().zip(&k).map(|(l, k)| l * k).fold(0.0, f64::max));
    if sum_at(lo) > want {
        for _ in 0..60 {
            let mid = 0.5 * (lo + hi);
            if sum_at(mid) > want { lo = mid } else { hi = mid }
        }
    } else {
        hi = lo;
    }
    let mut removed = Time::ZERO;
    for (i, s) in report.shots.iter().enumerate() {
        let mut amt = Time::from_secs(trim_at(hi, i));
        if let Some(r) = opts.rate {
            amt = amt.floor_frame(r);
        }
        if amt < opts.min_trim.max(Time(1)) {
            continue;
        }
        let r = s.range;
        let cut = match opts.from {
            TrimEnd::Tail => vec![TimeRange::new(r.end - amt, r.end)],
            TrimEnd::Head => vec![TimeRange::new(r.start, r.start + amt)],
            TrimEnd::Both => {
                let mut h = Time(amt.0 / 2);
                if let Some(rt) = opts.rate {
                    h = h.floor_frame(rt);
                }
                let t = amt - h;
                [TimeRange::new(r.start, r.start + h), TimeRange::new(r.end - t, r.end)].into_iter().filter(|x| !x.is_empty()).collect()
            }
        };
        removed += amt;
        plan.trims.push(ShotTrim { shot: i, cut, amount: amt });
    }
    plan.removed = removed;
    plan.avg_after = Time((total - removed).0 / n as i64);
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::*;

    fn s(x: f64) -> Time {
        Time::from_secs(x)
    }

    fn item(id: u64, media: u64, start: f64, dur: f64, src: f64) -> Item {
        Item {
            id: ItemId(id),
            name: format!("i{id}"),
            start: s(start),
            duration: s(dur),
            kind: ItemKind::Media { media: MediaId(media), source_in: s(src), speed: Speed::default(), stream: Stream::Video },
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        }
    }

    /// Shots of the given lengths back to back, each from its own media.
    pub(crate) fn seq_of(lens: &[f64]) -> (Sequence, TrackId) {
        let p = Project::new("pace");
        let mut sq = p.sequence(p.active_sequence.unwrap()).unwrap().clone();
        let mut t = 0.0;
        sq.video_tracks[0].items = lens
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let it = item(i as u64 + 1, i as u64 + 1, t, *l, 5.0);
                t += l;
                it
            })
            .collect();
        let v = sq.video_tracks[0].id;
        (sq, v)
    }

    #[test]
    fn report_curve_sections_and_long_shots() {
        // 60 s of 2 s shots, then 60 s of 10 s shots.
        let mut lens = vec![2.0; 30];
        lens.extend([10.0; 6]);
        let (sq, v) = seq_of(&lens);
        let r = analyze_pacing(&sq, v, None, &PacingOptions::default());
        assert_eq!(r.shots.len(), 36);
        assert_eq!(r.median, s(2.0));
        assert!((r.shots_per_minute - 18.0).abs() < 0.01, "{}", r.shots_per_minute);
        assert_eq!(r.sections.len(), 2);
        assert_eq!((r.sections[0].shots, r.sections[0].avg_len), (30, s(2.0)));
        assert_eq!((r.sections[1].shots, r.sections[1].avg_len), (6, s(10.0)));
        assert!((r.sections[0].shots_per_minute - 30.0).abs() < 0.01);
        // Fast at the start, slow at the end.
        let first = r.curve.first().unwrap().shots_per_minute;
        let last = r.curve.last().unwrap().shots_per_minute;
        assert!(first > 25.0 && last < 10.0, "{first} {last}");
        // Long: every 10 s shot (5x the median and over 8 s).
        assert_eq!(r.long_shots.len(), 6);
        assert!(r.long_shots.iter().all(|i| *i >= 30));
    }

    #[test]
    fn through_edits_merge() {
        let (mut sq, v) = seq_of(&[4.0, 4.0]);
        // Make item 2 continue item 1's take.
        sq.video_tracks[0].items[1] = item(2, 1, 4.0, 4.0, 9.0);
        let r = analyze_pacing(&sq, v, None, &PacingOptions::default());
        assert_eq!(r.shots.len(), 1);
        assert_eq!(r.shots[0].items, vec![ItemId(1), ItemId(2)]);
        let r = analyze_pacing(&sq, v, None, &PacingOptions { merge_through_edits: false, ..Default::default() });
        assert_eq!(r.shots.len(), 2);
    }

    #[test]
    fn motion_marks_static_shots() {
        let (sq, v) = seq_of(&[5.0, 5.0, 5.0, 5.0]);
        // Shot 2 (10..15) barely moves.
        let env = Envelope::from_fn(TimeRange::new(s(0.0), s(20.0)), Time::from_millis(100), |t| if t >= s(10.0) && t < s(15.0) { 0.05 } else { 1.0 + t.secs() as f32 * 0.01 });
        let r = analyze_pacing(&sq, v, Some(&env), &PacingOptions::default());
        let st: Vec<bool> = r.shots.iter().map(|x| x.is_static).collect();
        assert_eq!(st, vec![false, false, true, false]);
    }

    #[test]
    fn tighten_hits_the_target_and_hits_static_shots_hardest() {
        let (sq, v) = seq_of(&[3.0, 12.0, 3.0, 12.0, 3.0, 3.0]);
        let env = Envelope::from_fn(TimeRange::new(s(0.0), s(36.0)), Time::from_millis(100), |t| if t >= s(18.0) && t < s(30.0) { 0.0 } else { 1.0 });
        let r = analyze_pacing(&sq, v, Some(&env), &PacingOptions::default());
        assert!(r.shots[3].is_static && !r.shots[1].is_static);
        let plan = tighten(&r, &TightenOptions::new(s(5.0)));
        assert_eq!(plan.avg_before, s(6.0));
        assert!((plan.avg_after - s(5.0)).abs() < Time::from_millis(2), "{}", plan.avg_after);
        let amt = |i: usize| plan.trims.iter().find(|t| t.shot == i).map(|t| t.amount).unwrap_or(Time::ZERO);
        // Only the long shots lose time, the static one more.
        assert!(amt(3) > amt(1) && amt(1) >= Time::ZERO, "{:?}", plan.trims);
        assert_eq!(amt(0) + amt(2) + amt(4) + amt(5), Time::ZERO);
        // Tail trims end on the shot's end.
        for t in &plan.trims {
            assert_eq!(t.cut[0].end, r.shots[t.shot].range.end);
        }
        let p = plan.to_plan(vec![]);
        assert!(matches!(&p.edits[0], SmartEdit::RippleDelete { ranges, .. } if ranges.len() == plan.trims.len()));
    }

    #[test]
    fn tighten_limits_words_and_frames() {
        let (sq, v) = seq_of(&[20.0, 2.0]);
        let r = analyze_pacing(&sq, v, None, &PacingOptions::default());
        // Asking for 1 s shots: capped by min_keep, max_fraction.
        let plan = tighten(&r, &TightenOptions::new(s(1.0)));
        assert_eq!(plan.trims.len(), 2);
        assert_eq!(plan.trims[0].amount, s(10.0));
        assert_eq!(plan.trims[1].amount, s(0.5));
        // Speech until 15 s: only 15.15..20 can go.
        let mut o = TightenOptions::new(s(1.0));
        o.words = vec![Word { start: s(1.0), end: s(15.0), text: "talk".into() }];
        o.rate = Some(Rate::FPS_24);
        let plan = tighten(&r, &o);
        let a = plan.trims[0].amount;
        assert!(a <= s(4.85) && a > s(4.7), "{a}");
        assert_eq!(a, a.floor_frame(Rate::FPS_24));
        // Both ends.
        o.from = TrimEnd::Both;
        o.words = vec![Word { start: s(4.0), end: s(15.0), text: "talk".into() }];
        let plan = tighten(&r, &o);
        assert_eq!(plan.trims[0].cut.len(), 2);
        assert!(plan.trims[0].cut[0].end <= s(3.85));
        // Already tight: nothing.
        assert!(tighten(&r, &TightenOptions::new(s(30.0))).trims.is_empty());
    }

    #[test]
    fn an_hour_of_shots_is_fast() {
        let lens: Vec<f64> = (0..1500).map(|i| 1.0 + (i * 7 % 11) as f64 * 0.4).collect();
        let (sq, v) = seq_of(&lens);
        let end: f64 = lens.iter().sum();
        let env = Envelope::from_fn(TimeRange::new(s(0.0), s(end)), Time::from_millis(100), |t| (t.secs() * 0.37).sin() as f32);
        let t0 = std::time::Instant::now();
        let r = analyze_pacing(&sq, v, Some(&env), &PacingOptions::default());
        let p = tighten(&r, &TightenOptions::new(r.average.scale(0.85)));
        let took = t0.elapsed();
        eprintln!("pacing, {} shots: {took:?}", r.shots.len());
        assert!(!p.trims.is_empty());
        assert!(took.as_secs_f64() < 0.2, "{took:?}");
    }
}
