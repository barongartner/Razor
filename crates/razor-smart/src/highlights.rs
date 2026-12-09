//! Highlights picker: "make a 30 second reel from the best bits".
//!
//! Every source (a clip, or a long recording) gets a score curve from whatever it has:
//! loudness peaks, crowd energy, motion, scene-cut density, transcript keywords, markers,
//! favorite ranges and its rating. Each signal is scaled across all sources together (10th to
//! 99.9th percentile) so a quiet clip's loudest second doesn't rank with a stadium roar. Peaks of
//! the smoothed score become candidate moments, each a window that holds the peak about
//! `pre_roll` of the way in (the build-up first, a beat of payoff after). The best windows
//! are picked greedily without overlap, then stretched or squeezed (or the weakest dropped) so
//! the reel lands exactly on the target. Edges never fall inside a word, and a window that
//! starts just before a scene cut starts on the cut instead.

use crate::signal::{Envelope, Norm, moving_average, peaks};
use crate::silence::normalize_word;
use razor_core::ops::PlaceMode;
use razor_core::ops::smart::{AssemblyClip, SmartEdit, SmartPlan};
use razor_core::{MediaId, Rate, Rating, Time, TimeRange, TrackId, Word};
use serde::{Deserialize, Serialize};

/// One thing to pick moments from. All times are the media's source time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HighlightSource {
    pub media: MediaId,
    /// The part on offer.
    pub range: TimeRange,
    /// Story position (recording start offset, or where it sits on the timeline). Chronological
    /// reels sort by this, then by source time.
    #[serde(default)]
    pub order: Time,
    /// dB.
    #[serde(default)]
    pub loudness: Option<Envelope>,
    #[serde(default)]
    pub crowd: Option<Envelope>,
    #[serde(default)]
    pub motion: Option<Envelope>,
    /// Scene cut times.
    #[serde(default)]
    pub scenes: Vec<Time>,
    #[serde(default)]
    pub words: Vec<Word>,
    #[serde(default)]
    pub markers: Vec<Time>,
    #[serde(default)]
    pub favorites: Vec<TimeRange>,
    /// Never picked.
    #[serde(default)]
    pub rejects: Vec<TimeRange>,
    #[serde(default)]
    pub rating: Rating,
}

impl HighlightSource {
    pub fn new(media: MediaId, range: TimeRange) -> HighlightSource {
        HighlightSource {
            media,
            range,
            order: Time::ZERO,
            loudness: None,
            crowd: None,
            motion: None,
            scenes: Vec::new(),
            words: Vec::new(),
            markers: Vec::new(),
            favorites: Vec::new(),
            rejects: Vec::new(),
            rating: Rating::None,
        }
    }
}

/// How much each signal counts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HighlightWeights {
    pub loudness: f32,
    pub crowd: f32,
    pub motion: f32,
    pub scenes: f32,
    pub keywords: f32,
    pub markers: f32,
    pub favorites: f32,
    /// Bonus for a whole source rated Favorite.
    pub rating: f32,
}

impl Default for HighlightWeights {
    fn default() -> Self {
        HighlightWeights { loudness: 1.0, crowd: 1.5, motion: 0.75, scenes: 0.5, keywords: 1.5, markers: 1.0, favorites: 2.0, rating: 0.5 }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HighlightOrder {
    /// In story order.
    #[default]
    Chronological,
    /// Best first.
    ByScore,
    /// The single best moment first (the hook), the rest in story order.
    HookFirst,
}

fn d_target() -> Time {
    Time::from_secs(30.0)
}
fn d_min() -> Time {
    Time::from_millis(1500)
}
fn d_max() -> Time {
    Time::from_secs(5.0)
}
fn d_hop() -> Time {
    Time::from_millis(100)
}
fn d_sep() -> Time {
    Time::from_secs(3.0)
}
fn d_pre() -> f64 {
    0.6
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HighlightOptions {
    #[serde(default = "d_target")]
    pub target: Time,
    #[serde(default = "d_min")]
    pub min_len: Time,
    #[serde(default = "d_max")]
    pub max_len: Time,
    /// Words that make a moment (lowercase; phrases allowed).
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub weights: HighlightWeights,
    #[serde(default)]
    pub order: HighlightOrder,
    #[serde(default = "d_hop")]
    pub hop: Time,
    /// Picks from the same source stay at least this far apart.
    #[serde(default = "d_sep")]
    pub min_separation: Time,
    /// Where the peak sits inside a pick, 0..1.
    #[serde(default = "d_pre")]
    pub pre_roll: f64,
    /// Snap lengths and starts to whole frames of this rate (the sequence's).
    #[serde(default)]
    pub rate: Option<Rate>,
}

impl Default for HighlightOptions {
    fn default() -> Self {
        HighlightOptions {
            target: d_target(),
            min_len: d_min(),
            max_len: d_max(),
            keywords: Vec::new(),
            weights: HighlightWeights::default(),
            order: HighlightOrder::Chronological,
            hop: d_hop(),
            min_separation: d_sep(),
            pre_roll: d_pre(),
            rate: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Highlight {
    /// Index into the sources.
    pub source: usize,
    pub media: MediaId,
    /// Source time used.
    pub range: TimeRange,
    /// Mean score over the pick.
    pub score: f32,
    /// What made it ("crowd", "loud", "keyword: goal", "marker", "favorite"...).
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HighlightPlan {
    /// In reel order.
    pub picks: Vec<Highlight>,
    pub duration: Time,
    pub target: Time,
}

impl HighlightPlan {
    /// Picks laid back to back from `at`.
    pub fn assembly(&self, at: Time) -> Vec<AssemblyClip> {
        let mut t = at;
        self.picks
            .iter()
            .map(|p| {
                let c = AssemblyClip { media: p.media, source: p.range, at: t };
                t += p.range.duration();
                c
            })
            .collect()
    }

    pub fn to_plan(&self, at: Time, video_track: Option<TrackId>, audio_track: Option<TrackId>) -> SmartPlan {
        SmartPlan::new("Highlights reel").with(SmartEdit::Assemble { video_track, audio_track, clips: self.assembly(at), mode: PlaceMode::Overwrite })
    }
}

/// Per-source score curves.
struct Scored {
    t0: Time,
    total: Vec<f32>,
    smooth: Vec<f32>,
    parts: Vec<(&'static str, Vec<f32>)>,
    allowed: Vec<bool>,
    keyword_hits: Vec<(TimeRange, String)>,
}

#[derive(Clone, Debug)]
struct Pick {
    src: usize,
    peak: Time,
    start: Time,
    len: Time,
    score: f32,
    /// Window it may grow inside.
    lo: Time,
    hi: Time,
}

/// Pick the reel. Deterministic; an hour of footage at 100 ms takes milliseconds.
pub fn pick_highlights(sources: &[HighlightSource], opts: &HighlightOptions) -> HighlightPlan {
    let hop = opts.hop.max(Time::from_millis(10));
    let min_len = opts.min_len.max(Time::from_millis(100));
    let max_len = opts.max_len.max(min_len);
    let unit = opts.rate.map(|r| r.frame_duration()).filter(|u| u.0 > 0).unwrap_or(Time(1));
    let target = Time((opts.target.0 + unit.0 / 2) / unit.0 * unit.0);
    let w = &opts.weights;
    if target <= Time::ZERO {
        return HighlightPlan { target, ..Default::default() };
    }

    // Sample every signal on each source's grid.
    let grids: Vec<(Time, usize)> = sources
        .iter()
        .map(|s| {
            let n = if s.range.is_empty() || s.rating == Rating::Reject { 0 } else { ((s.range.duration().0 + hop.0 - 1) / hop.0) as usize };
            (s.range.start, n)
        })
        .collect();
    let sample = |e: &Option<Envelope>, i: usize| -> Option<Vec<f32>> {
        let e = e.as_ref().filter(|e| !e.is_empty())?;
        let (t0, n) = grids[i];
        Some((0..n).map(|k| e.mean(TimeRange::at(t0 + Time(hop.0 * k as i64), hop))).collect())
    };
    let raw_loud: Vec<Option<Vec<f32>>> = (0..sources.len()).map(|i| sample(&sources[i].loudness, i)).collect();
    let raw_crowd: Vec<Option<Vec<f32>>> = (0..sources.len()).map(|i| sample(&sources[i].crowd, i)).collect();
    let raw_motion: Vec<Option<Vec<f32>>> = (0..sources.len()).map(|i| sample(&sources[i].motion, i)).collect();
    let norm_of = |raw: &[Option<Vec<f32>>]| -> Option<Norm> {
        let all: Vec<f32> = raw.iter().flatten().flatten().copied().collect();
        if all.is_empty() {
            return None;
        }
        // Peaks are rare, so the top of the scale is the 99.9th percentile: only the biggest
        // moments saturate, and a moderate cheer stays smaller than a roar.
        let n = Norm::percentiles(&all, 10.0, 99.9);
        (n.hi - n.lo > 1e-6).then_some(n)
    };
    let (n_loud, n_crowd, n_motion) = (norm_of(&raw_loud), norm_of(&raw_crowd), norm_of(&raw_motion));
    let keywords: Vec<Vec<String>> = opts.keywords.iter().map(|k| k.split_whitespace().map(normalize_word).collect::<Vec<_>>()).filter(|k| !k.is_empty()).collect();

    let scored: Vec<Scored> = sources
        .iter()
        .enumerate()
        .map(|(si, s)| {
            let (t0, n) = grids[si];
            let t_of = |k: usize| t0 + Time(hop.0 * k as i64);
            let k_of = |t: Time| (((t - t0).0.div_euclid(hop.0)).clamp(0, n as i64)) as usize;
            let mut parts: Vec<(&'static str, Vec<f32>)> = Vec::new();
            for (name, raw, norm, wt) in [("loud", &raw_loud[si], n_loud, w.loudness), ("crowd", &raw_crowd[si], n_crowd, w.crowd), ("motion", &raw_motion[si], n_motion, w.motion)] {
                if let (Some(v), Some(nm)) = (raw, norm) {
                    parts.push((name, v.iter().map(|x| wt * nm.apply(*x)).collect()));
                }
            }
            let bump = |ranges: &[TimeRange], wt: f32| -> Vec<f32> {
                let mut v = vec![0.0f32; n];
                for r in ranges {
                    for x in &mut v[k_of(r.start)..k_of(r.end).max(k_of(r.start))] {
                        *x = wt;
                    }
                }
                v
            };
            if !s.scenes.is_empty() && n > 0 {
                // Cuts within 2 s either side, three or more counting as full.
                let mut sc = s.scenes.clone();
                sc.sort();
                let two = Time::from_secs(2.0);
                let v: Vec<f32> = (0..n)
                    .map(|k| {
                        let t = t_of(k);
                        let c = sc.partition_point(|x| *x < t + two) - sc.partition_point(|x| *x < t - two);
                        w.scenes * (c as f32 / 3.0).min(1.0)
                    })
                    .collect();
                parts.push(("busy", v));
            }
            let mut keyword_hits = Vec::new();
            if !keywords.is_empty() && !s.words.is_empty() {
                let mut words = s.words.clone();
                words.sort_by_key(|w| w.start);
                let norm: Vec<String> = words.iter().map(|w| normalize_word(&w.text)).collect();
                let mut ranges = Vec::new();
                for i in 0..words.len() {
                    for k in &keywords {
                        if i + k.len() <= norm.len() && k.iter().enumerate().all(|(j, x)| norm[i + j] == *x) {
                            let end = words[i + k.len() - 1].end;
                            ranges.push(TimeRange::new(words[i].start - Time::from_millis(1500), end + Time::from_millis(1000)));
                            keyword_hits.push((TimeRange::new(words[i].start, end), k.join(" ")));
                        }
                    }
                }
                parts.push(("keyword", bump(&ranges, w.keywords)));
            }
            if !s.markers.is_empty() {
                let r: Vec<TimeRange> = s.markers.iter().map(|m| TimeRange::new(*m - Time::from_millis(1500), *m + Time::from_millis(1500))).collect();
                parts.push(("marker", bump(&r, w.markers)));
            }
            if !s.favorites.is_empty() {
                parts.push(("favorite", bump(&s.favorites, w.favorites)));
            }
            if s.rating == Rating::Favorite && n > 0 {
                parts.push(("rated favorite", vec![w.rating; n]));
            }
            let mut total = vec![0.0f32; n];
            for (_, v) in &parts {
                for (a, b) in total.iter_mut().zip(v) {
                    *a += *b;
                }
            }
            let mut allowed = vec![true; n];
            for r in &s.rejects {
                for x in &mut allowed[k_of(r.start)..k_of(r.end).max(k_of(r.start))] {
                    *x = false;
                }
            }
            let one_sec = ((Time::from_secs(1.0).0 / hop.0).max(1)) as usize;
            let mut smooth = moving_average(&total, one_sec);
            for (x, ok) in smooth.iter_mut().zip(&allowed) {
                if !ok {
                    *x = f32::NEG_INFINITY;
                }
            }
            Scored { t0, total, smooth, parts, allowed, keyword_hits }
        })
        .collect();

    // Candidate windows around peaks.
    let sep_k = ((opts.min_separation.0 / hop.0).max(1)) as usize;
    let pre = opts.pre_roll.clamp(0.0, 1.0);
    let mut cands: Vec<Pick> = Vec::new();
    for (si, sc) in scored.iter().enumerate() {
        let n = sc.total.len();
        if n == 0 {
            continue;
        }
        let t_of = |k: usize| sc.t0 + Time(hop.0 * k as i64);
        let src_range = sources[si].range;
        // Each sample's reject-free stretch [run_lo, run_hi), worked out once.
        let mut run_lo = vec![0usize; n];
        let mut run_hi = vec![n; n];
        for k in 1..n {
            run_lo[k] = if sc.allowed[k - 1] && sc.allowed[k] { run_lo[k - 1] } else { k };
        }
        for k in (0..n.saturating_sub(1)).rev() {
            run_hi[k] = if sc.allowed[k + 1] && sc.allowed[k] { run_hi[k + 1] } else { k + 1 };
        }
        for p in peaks(&sc.smooth, sep_k) {
            let pv = sc.smooth[p];
            if !pv.is_finite() || pv <= 0.0 {
                continue;
            }
            // Allowed stretch around the peak (no rejects).
            let (a, b) = (run_lo[p], run_hi[p]);
            let lo = t_of(a).max(src_range.start);
            let hi = t_of(b).min(src_range.end);
            if hi - lo < min_len {
                continue;
            }
            // How wide the moment is: where the smoothed score stays over half the peak.
            let reach = ((max_len.0 / hop.0) as usize).max(1);
            let mut ra = p;
            while ra > a && p - ra < reach && sc.smooth[ra - 1] >= 0.5 * pv {
                ra -= 1;
            }
            let mut rb = p + 1;
            while rb < b && rb - p < reach && sc.smooth[rb] >= 0.5 * pv {
                rb += 1;
            }
            let len = (t_of(rb) - t_of(ra)).clamp(min_len, max_len).min(hi - lo);
            let peak = t_of(p) + Time(hop.0 / 2);
            let start = (peak - len.scale(pre)).clamp(lo, hi - len);
            cands.push(Pick { src: si, peak, start, len, score: 0.0, lo, hi });
        }
    }
    for c in &mut cands {
        c.score = mean_score(&scored[c.src], c.start, c.len, hop);
    }
    cands.sort_by(|x, y| y.score.total_cmp(&x.score).then(x.src.cmp(&y.src)).then(x.start.cmp(&y.start)));

    // Greedy: best first, apart from each other, until the target is covered.
    let mut picks: Vec<Pick> = Vec::new();
    let mut total = Time::ZERO;
    for c in cands {
        if total >= target {
            break;
        }
        let clash = picks.iter().any(|p| p.src == c.src && c.start < p.start + p.len + opts.min_separation && p.start < c.start + c.len + opts.min_separation);
        if clash {
            continue;
        }
        total += c.len;
        picks.push(c);
    }
    if picks.is_empty() {
        return HighlightPlan { target, ..Default::default() };
    }
    // Room to grow: up to halfway to the next pick from the same source.
    let snapshot = picks.clone();
    for p in &mut picks {
        for q in snapshot.iter().filter(|q| q.src == p.src && q.start != p.start) {
            if q.start >= p.start {
                p.hi = p.hi.min(Time((p.start.0 + p.len.0 + q.start.0) / 2));
            } else {
                p.lo = p.lo.max(Time((q.start.0 + q.len.0 + p.start.0) / 2));
            }
        }
    }

    fit(&mut picks, target, min_len, max_len, unit, pre);
    for p in &mut picks {
        snap_edges(p, &sources[p.src], unit);
        p.score = mean_score(&scored[p.src], p.start, p.len, hop);
    }

    match opts.order {
        HighlightOrder::Chronological => picks.sort_by_key(|p| (sources[p.src].order, p.src, p.start)),
        HighlightOrder::ByScore => picks.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.src.cmp(&b.src)).then(a.start.cmp(&b.start))),
        HighlightOrder::HookFirst => {
            picks.sort_by_key(|p| (sources[p.src].order, p.src, p.start));
            if let Some(best) = (0..picks.len()).max_by(|a, b| picks[*a].score.total_cmp(&picks[*b].score).then(b.cmp(a))) {
                let hook = picks.remove(best);
                picks.insert(0, hook);
            }
        }
    }
    let out: Vec<Highlight> = picks
        .iter()
        .map(|p| {
            let sc = &scored[p.src];
            let range = TimeRange::at(p.start, p.len);
            let mut reasons: Vec<String> = Vec::new();
            for (name, v) in &sc.parts {
                let m = mean_of(v, sc.t0, p.start, p.len, hop);
                let full = match *name {
                    "loud" => w.loudness,
                    "crowd" => w.crowd,
                    "motion" => w.motion,
                    "busy" => w.scenes,
                    "keyword" => w.keywords,
                    "marker" => w.markers,
                    "favorite" => w.favorites,
                    _ => w.rating,
                };
                if full > 0.0 && m >= 0.5 * full && *name != "keyword" {
                    reasons.push(name.to_string());
                }
            }
            for (span, k) in &sc.keyword_hits {
                let said = format!("keyword: {k}");
                if range.overlaps(*span) && !reasons.contains(&said) {
                    reasons.push(said);
                }
            }
            Highlight { source: p.src, media: sources[p.src].media, range, score: p.score, reasons }
        })
        .collect();
    let duration = out.iter().fold(Time::ZERO, |a, h| a + h.range.duration());
    HighlightPlan { picks: out, duration, target }
}

fn mean_of(v: &[f32], t0: Time, start: Time, len: Time, hop: Time) -> f32 {
    let a = (((start - t0).0 / hop.0).max(0) as usize).min(v.len());
    let b = ((((start + len - t0).0 + hop.0 - 1) / hop.0).max(0) as usize).min(v.len()).max(a);
    if b == a {
        return v.get(a.min(v.len().saturating_sub(1))).copied().unwrap_or(0.0);
    }
    v[a..b].iter().sum::<f32>() / (b - a) as f32
}

fn mean_score(sc: &Scored, start: Time, len: Time, hop: Time) -> f32 {
    mean_of(&sc.total, sc.t0, start, len, hop)
}

/// Make the lengths add up to `target` exactly (in whole `unit`s): squeeze every pick toward
/// `min_len` (dropping the weakest when that's not enough), or stretch toward `max_len` and the
/// room each has.
fn fit(picks: &mut Vec<Pick>, target: Time, min_len: Time, max_len: Time, unit: Time, pre: f64) {
    let u = unit.0.max(1);
    let units = |t: Time| t.0 / u;
    for p in picks.iter_mut() {
        p.len = Time(units(p.len).max(1) * u);
    }
    let tgt = units(target);
    loop {
        let total: i64 = picks.iter().map(|p| units(p.len)).sum();
        if total == tgt || picks.is_empty() {
            break;
        }
        let min_u = (min_len.0 + u - 1) / u;
        let max_u = |p: &Pick| units(max_len.max(p.len).min(p.hi - p.lo)).max(units(p.len));
        if total > tgt {
            let cap: i64 = picks.iter().map(|p| (units(p.len) - min_u).max(0)).sum();
            let excess = total - tgt;
            if cap < excess {
                if picks.len() == 1 {
                    picks[0].len = Time(tgt.max(1) * u);
                    break;
                }
                let weakest = (0..picks.len()).min_by(|a, b| picks[*a].score.total_cmp(&picks[*b].score).then(b.cmp(a))).unwrap();
                picks.remove(weakest);
                continue;
            }
            distribute(picks, excess, |p| (units(p.len) - min_u).max(0), -1, u);
        } else {
            let deficit = tgt - total;
            let room: i64 = picks.iter().map(|p| max_u(p) - units(p.len)).sum();
            distribute(picks, deficit.min(room), |p| max_u(p) - units(p.len), 1, u);
            break;
        }
    }
    for p in picks.iter_mut() {
        let lo_u = (p.lo.0 + u - 1) / u;
        let hi_u = p.hi.0 / u;
        let want = (p.peak - p.len.scale(pre)).0.div_euclid(u);
        let s = want.clamp(lo_u, (hi_u - units(p.len)).max(lo_u));
        p.start = Time(s * u);
    }
}

/// Spread `amount` units over the picks in proportion to `cap`, in `sign` direction; the
/// rounding remainder goes one unit at a time to the picks with the most capacity left.
fn distribute(picks: &mut [Pick], amount: i64, cap: impl Fn(&Pick) -> i64, sign: i64, u: i64) {
    if amount <= 0 {
        return;
    }
    let caps: Vec<i64> = picks.iter().map(&cap).collect();
    let total: i64 = caps.iter().sum();
    if total <= 0 {
        return;
    }
    let mut given = vec![0i64; picks.len()];
    for i in 0..picks.len() {
        given[i] = ((amount as i128 * caps[i] as i128) / total as i128) as i64;
    }
    let mut left = amount - given.iter().sum::<i64>();
    while left > 0 {
        let i = (0..picks.len()).filter(|i| given[*i] < caps[*i]).max_by_key(|i| (caps[*i] - given[*i], std::cmp::Reverse(*i)));
        let Some(i) = i else { break };
        given[i] += 1;
        left -= 1;
    }
    for (p, g) in picks.iter_mut().zip(given) {
        p.len = Time(p.len.0 + sign * g * u);
    }
}

/// Slide a pick (same length) so neither edge sits inside a word, and so it doesn't open on
/// a sliver of the shot before a scene cut. A word an edge lands in is taken in whole when
/// that's possible (the word may be the very thing that made the moment); dropping it is the
/// fallback.
fn snap_edges(p: &mut Pick, s: &HighlightSource, unit: Time) {
    let u = unit.0.max(1);
    let inside = |t: Time| s.words.iter().any(|w| t > w.start && t < w.end);
    let half = Time::from_millis(500);
    let reach = Time::from_millis(800);
    // A scene cut just after the start: start on it.
    if let Some(c) = s.scenes.iter().copied().filter(|c| *c > p.start && *c - p.start <= half).min() {
        if c + p.len <= p.hi {
            p.start = c;
        }
    }
    let end = p.start + p.len;
    if !inside(p.start) && !inside(end) {
        return;
    }
    // (preference, shift): 0 takes in a word an edge cuts, 1 drops it, 2 is any other word
    // edge (for when the first shift lands the other edge in a word).
    let mut shifts: Vec<(u8, Time)> = Vec::new();
    for w in &s.words {
        if end > w.start && end < w.end {
            shifts.push((0, w.end - end));
            shifts.push((1, w.start - end));
        }
        if p.start > w.start && p.start < w.end {
            shifts.push((0, w.start - p.start));
            shifts.push((1, w.end - p.start));
        }
        for edge in [w.start, w.end] {
            shifts.push((2, edge - p.start));
            shifts.push((2, edge - end));
        }
    }
    shifts.retain(|(_, d)| d.abs() <= reach);
    shifts.sort_by_key(|(k, d)| (*k, d.abs(), *d));
    for (_, d) in shifts {
        let st = Time((p.start + d).0.div_euclid(u) * u);
        if st < p.lo || st + p.len > p.hi {
            continue;
        }
        if !inside(st) && !inside(st + p.len) {
            p.start = st;
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranges::tests::{r, s};

    /// Crowd noise with bumps (centre seconds, height dB over a -40 dB bed).
    fn crowd(len: f64, bumps: &[(f64, f32)]) -> Envelope {
        Envelope::from_fn(r(0.0, len), Time::from_millis(100), |t| {
            let x = t.secs();
            let mut v = -40.0;
            for &(c, h) in bumps {
                let d = ((x - c) / 1.5) as f32;
                v += h * (-d * d).exp();
            }
            v
        })
    }

    fn game() -> HighlightSource {
        let mut g = HighlightSource::new(MediaId(1), r(0.0, 600.0));
        g.crowd = Some(crowd(600.0, &[(100.0, 30.0), (250.0, 18.0), (400.0, 30.0), (520.0, 8.0)]));
        g.words = vec![Word { start: s(401.0), end: s(401.6), text: "GOAL!".into() }];
        g.markers = vec![s(250.0)];
        g.favorites = vec![r(300.0, 305.0)];
        g.rejects = vec![r(95.0, 110.0)];
        g
    }

    fn opts(target: f64) -> HighlightOptions {
        HighlightOptions { target: s(target), min_len: s(2.0), max_len: s(4.0), keywords: vec!["goal".into()], ..Default::default() }
    }

    fn check(p: &HighlightPlan, srcs: &[HighlightSource]) {
        for h in &p.picks {
            let src = &srcs[h.source];
            assert!(src.range.start <= h.range.start && h.range.end <= src.range.end, "{h:?}");
            assert!(!src.rejects.iter().any(|x| x.overlaps(h.range)), "{h:?} hits a reject");
            for w in &src.words {
                for e in [h.range.start, h.range.end] {
                    assert!(!(e > w.start && e < w.end), "{h:?} cuts into {w:?}");
                }
            }
        }
        for (i, a) in p.picks.iter().enumerate() {
            for b in &p.picks[i + 1..] {
                assert!(a.source != b.source || !a.range.overlaps(b.range), "{a:?} overlaps {b:?}");
            }
        }
        assert_eq!(p.duration, p.picks.iter().fold(Time::ZERO, |x, h| x + h.range.duration()));
    }

    #[test]
    fn picks_the_best_bits_to_the_exact_length() {
        let srcs = [game()];
        let p = pick_highlights(&srcs, &opts(12.0));
        check(&p, &srcs);
        assert_eq!(p.duration, s(12.0));
        let hit = |t: f64| p.picks.iter().any(|h| h.range.contains(s(t)));
        assert!(hit(400.0), "the goal");
        assert!(hit(250.0), "marked moment");
        assert!(hit(301.0), "favorite");
        assert!(!hit(100.0), "rejected");
        // Story order.
        assert!(p.picks.windows(2).all(|w| w[0].range.start < w[1].range.start));
        let goal = p.picks.iter().find(|h| h.range.contains(s(400.0))).unwrap();
        assert!(goal.reasons.iter().any(|x| x == "keyword: goal"), "{:#?}", p.picks);
        assert!(goal.reasons.iter().any(|x| x == "crowd"), "{:?}", goal.reasons);
        // The roar peaks at 400: the pick opens on the build-up before it and takes in the
        // whole "GOAL!" (401.0 to 401.6) rather than cutting it.
        assert!(goal.range.start <= s(399.0), "{goal:?}");
        assert!(goal.range.end >= s(401.6), "{goal:?}");
    }

    #[test]
    fn orders_by_score_or_hook() {
        let srcs = [game()];
        let by = pick_highlights(&srcs, &HighlightOptions { order: HighlightOrder::ByScore, ..opts(12.0) });
        assert!(by.picks.windows(2).all(|w| w[0].score >= w[1].score));
        assert!(by.picks[0].range.contains(s(400.0)), "{:#?}", by.picks);
        let hook = pick_highlights(&srcs, &HighlightOptions { order: HighlightOrder::HookFirst, ..opts(12.0) });
        assert!(hook.picks[0].range.contains(s(400.0)));
        assert!(hook.picks[1..].windows(2).all(|w| w[0].range.start < w[1].range.start));
    }

    #[test]
    fn squeezes_or_drops_to_fit_and_snaps_frames() {
        let srcs = [game()];
        let rate = Rate::FPS_30;
        let p = pick_highlights(&srcs, &HighlightOptions { rate: Some(rate), ..opts(5.0) });
        check(&p, &srcs);
        assert_eq!(p.duration, s(5.0));
        for h in &p.picks {
            assert!(h.range.duration() >= s(2.0));
            assert_eq!(h.range.duration().0 % rate.frame_duration().0, 0);
            assert_eq!(h.range.start.0 % rate.frame_duration().0, 0);
        }
        // An odd target rounds to whole frames.
        let p = pick_highlights(&srcs, &HighlightOptions { rate: Some(rate), ..opts(7.01) });
        assert_eq!(p.duration, s(7.0));
    }

    #[test]
    fn many_sources_and_not_enough_material() {
        let mut a = HighlightSource::new(MediaId(1), r(0.0, 3.0));
        a.loudness = Some(crowd(3.0, &[(1.5, 20.0)]));
        a.order = s(100.0);
        let mut b = HighlightSource::new(MediaId(2), r(10.0, 14.0));
        b.loudness = Some(Envelope::from_fn(r(10.0, 14.0), Time::from_millis(100), |t| if t > s(12.0) { -10.0 } else { -40.0 }));
        b.rating = Rating::Favorite;
        let mut rejected = HighlightSource::new(MediaId(3), r(0.0, 30.0));
        rejected.loudness = Some(crowd(30.0, &[(15.0, 40.0)]));
        rejected.rating = Rating::Reject;
        let srcs = [a, b, rejected];
        let p = pick_highlights(&srcs, &opts(30.0));
        check(&p, &srcs);
        assert!(p.picks.iter().all(|h| h.source != 2));
        assert_eq!(p.picks.len(), 2);
        // Only 7 s of material on offer, each pick capped at 4 s.
        assert!(p.duration <= s(7.0) && p.duration >= s(6.0), "{}", p.duration);
        // Chronological by `order`: b (order 0) before a (order 100).
        assert_eq!(p.picks[0].source, 1);
    }

    #[test]
    fn edges_avoid_words_and_scene_slivers() {
        let mut g = HighlightSource::new(MediaId(1), r(0.0, 60.0));
        g.loudness = Some(crowd(60.0, &[(30.0, 30.0)]));
        // Words packed around the moment, and a scene cut 0.3 s after where the pick starts.
        g.words = (0..40).map(|i| Word { start: s(20.0 + i as f64 * 0.5), end: s(20.4 + i as f64 * 0.5), text: "w".into() }).collect();
        g.scenes = vec![s(27.9)];
        let srcs = [g];
        let p = pick_highlights(&srcs, &HighlightOptions { target: s(4.0), min_len: s(4.0), max_len: s(4.0), ..Default::default() });
        check(&p, &srcs);
        assert_eq!(p.picks.len(), 1);
        assert_eq!(p.duration, s(4.0));
    }

    #[test]
    fn empty_inputs() {
        assert!(pick_highlights(&[], &opts(30.0)).picks.is_empty());
        let flat = HighlightSource::new(MediaId(1), r(0.0, 60.0));
        assert!(pick_highlights(&[flat], &opts(30.0)).picks.is_empty(), "no signals, nothing stands out");
        assert!(pick_highlights(&[game()], &opts(0.0)).picks.is_empty());
    }

    #[test]
    fn an_hour_of_footage_is_fast() {
        let mut g = HighlightSource::new(MediaId(1), r(0.0, 3600.0));
        let bumps: Vec<(f64, f32)> = (0..120).map(|i| (15.0 + i as f64 * 30.0, 5.0 + (i * 37 % 25) as f32)).collect();
        g.crowd = Some(crowd(3600.0, &bumps));
        g.loudness = g.crowd.clone();
        g.scenes = (0..1200).map(|i| s(i as f64 * 3.0)).collect();
        let srcs = [g];
        let t0 = std::time::Instant::now();
        let p = pick_highlights(&srcs, &opts(60.0));
        let took = t0.elapsed();
        eprintln!("highlights, one hour: {took:?}");
        check(&p, &srcs);
        assert_eq!(p.duration, s(60.0));
        assert!(took.as_secs_f64() < 3.0, "{took:?}");
    }

    #[test]
    fn plan_lays_picks_back_to_back() {
        let srcs = [game()];
        let p = pick_highlights(&srcs, &opts(12.0));
        let a = p.assembly(s(5.0));
        assert_eq!(a[0].at, s(5.0));
        for w in a.windows(2) {
            assert_eq!(w[0].at + w[0].source.duration(), w[1].at);
        }
        assert_eq!(p.to_plan(s(0.0), Some(TrackId(1)), None).edits.len(), 1);
    }
}
