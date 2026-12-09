//! Auto chapters: split a talk into topics and name each one.
//!
//! TextTiling on the transcript: words become content terms (stopwords out, light stemming),
//! grouped into blocks of `block` words. At every block boundary the terms in the `window`
//! blocks before and after are compared (cosine of term counts). Where the talk changes topic
//! that similarity dips; each dip's depth (how far it falls below the nearest peaks on either
//! side) is the evidence for a boundary. The boundary then slides to the best word gap within
//! a block, preferring a long pause and a scene cut, which add to its score. The strongest
//! boundaries win, at least `min_len` apart (or exactly `count` chapters when asked), and long
//! chapters can be split further down to `max_len`.
//!
//! Each chapter is named from its key terms: words and two-word phrases said often in it and
//! seldom in the others (term frequency times inverse chapter frequency).
//!
//! Everything is linear in the number of words: an hour of speech chapters in about a
//! millisecond.

use crate::text::{Vocab, content_terms};
use razor_core::ops::smart::{PlanMarker, SmartEdit, SmartPlan};
use razor_core::{Label, MarkerKind, Rate, Time, TimeRange, Word};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

fn d_min_len() -> Time {
    Time::from_secs(30.0)
}
fn d_block() -> usize {
    20
}
fn d_window() -> usize {
    3
}
fn d_pause_weight() -> f32 {
    0.35
}
fn d_scene_weight() -> f32 {
    0.25
}
fn d_scene_reach() -> Time {
    Time::from_secs(1.5)
}
fn d_cutoff() -> f32 {
    0.5
}
fn d_min_score() -> f32 {
    0.5
}
fn d_max_count() -> usize {
    30
}
fn d_name_terms() -> usize {
    2
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChapterOptions {
    /// Timeline span to chapter. Default: zero to the end of the last word.
    #[serde(default)]
    pub range: Option<TimeRange>,
    /// Shortest chapter (YouTube needs 10 s; topics rarely last under 30).
    #[serde(default = "d_min_len")]
    pub min_len: Time,
    /// Split chapters longer than this at their best inner boundary.
    #[serde(default)]
    pub max_len: Option<Time>,
    /// Exactly this many chapters when the talk is long enough. None: as many as the evidence
    /// supports (see `cutoff`), up to `max_count`.
    #[serde(default)]
    pub count: Option<usize>,
    #[serde(default = "d_max_count")]
    pub max_count: usize,
    /// Words per block.
    #[serde(default = "d_block")]
    pub block: usize,
    /// Blocks compared on each side of a boundary.
    #[serde(default = "d_window")]
    pub window: usize,
    /// Score added for a pause of 1.5 s or more at the boundary (scaled below that).
    #[serde(default = "d_pause_weight")]
    pub pause_weight: f32,
    /// Score added when a scene cut sits at the boundary.
    #[serde(default = "d_scene_weight")]
    pub scene_weight: f32,
    /// How far from the word gap a scene cut still counts.
    #[serde(default = "d_scene_reach")]
    pub scene_reach: Time,
    /// Without `count`, a boundary needs a score above mean + cutoff * std of all candidates.
    #[serde(default = "d_cutoff")]
    pub cutoff: f32,
    /// Without `count`, a boundary also needs at least this score. A clear topic change scores
    /// about 1 (its similarity dips from near 1 to near 0); wording drift inside one topic stays
    /// under 0.4.
    #[serde(default = "d_min_score")]
    pub min_score: f32,
    /// Terms in a chapter name.
    #[serde(default = "d_name_terms")]
    pub name_terms: usize,
    /// Snap chapter starts to frames.
    #[serde(default)]
    pub rate: Option<Rate>,
}

impl Default for ChapterOptions {
    fn default() -> Self {
        ChapterOptions {
            range: None,
            min_len: d_min_len(),
            max_len: None,
            count: None,
            max_count: d_max_count(),
            block: d_block(),
            window: d_window(),
            pause_weight: d_pause_weight(),
            scene_weight: d_scene_weight(),
            scene_reach: d_scene_reach(),
            cutoff: d_cutoff(),
            min_score: d_min_score(),
            name_terms: d_name_terms(),
            rate: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    /// Timeline span.
    pub range: TimeRange,
    pub title: String,
    /// Key terms, strongest first (surface forms as said).
    pub terms: Vec<String>,
    /// Boundary score at this chapter's start (0 for the first).
    pub strength: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChapterPlan {
    pub chapters: Vec<Chapter>,
}

impl ChapterPlan {
    /// One chapter marker per chapter, spanning it, with its key terms in the note.
    pub fn markers(&self) -> Vec<PlanMarker> {
        self.chapters
            .iter()
            .map(|c| PlanMarker {
                time: c.range.start,
                duration: c.range.duration(),
                name: c.title.clone(),
                note: c.terms.join(", "),
                kind: MarkerKind::Chapter,
                color: Label::Blue,
            })
            .collect()
    }

    /// Chapter markers, replacing any chapter markers already on the sequence.
    pub fn to_plan(&self) -> SmartPlan {
        let mut p = SmartPlan::new("Auto chapters");
        if !self.chapters.is_empty() {
            p.edits.push(SmartEdit::AddMarkers { markers: self.markers(), replace: true });
        }
        p
    }

    /// Chapter list for a YouTube description ("0:00 Intro", one per line).
    pub fn youtube(&self) -> String {
        let hours = self.chapters.last().map(|c| c.range.end >= Time::from_secs(3600.0)).unwrap_or(false);
        let mut s = String::new();
        for c in &self.chapters {
            let t = c.range.start.max(Time::ZERO).secs().floor() as i64;
            let (h, m, sec) = (t / 3600, (t / 60) % 60, t % 60);
            if hours {
                s += &format!("{h}:{m:02}:{sec:02} {}\n", c.title);
            } else {
                s += &format!("{}:{sec:02} {}\n", t / 60, c.title);
            }
        }
        s
    }
}

/// A boundary candidate: the first word of the new chapter and its score.
#[derive(Copy, Clone, Debug)]
struct Cand {
    word: usize,
    time: Time,
    score: f32,
}

/// Split the talk in `words` (timeline time) into chapters. `scene_cuts` are timeline times.
pub fn auto_chapters(words: &[Word], scene_cuts: &[Time], opts: &ChapterOptions) -> ChapterPlan {
    let mut ws: Vec<&Word> = words.iter().filter(|w| w.end >= w.start).collect();
    ws.sort_by_key(|w| (w.start, w.end));
    let range = opts.range.unwrap_or_else(|| TimeRange::new(Time::ZERO, ws.last().map(|w| w.end).unwrap_or(Time::ZERO)));
    ws.retain(|w| w.start >= range.start && w.start < range.end);
    if range.is_empty() {
        return ChapterPlan::default();
    }
    let mut scenes: Vec<Time> = scene_cuts.iter().copied().filter(|t| range.contains(*t)).collect();
    scenes.sort();

    let mut vocab = Vocab::default();
    let terms = content_terms(ws.iter().map(|w| w.text.as_str()), &mut vocab);
    let block = opts.block.max(4);
    let k = opts.window.max(1);
    let n = ws.len();
    let cands = if n >= 2 * block { candidates(&ws, &terms, vocab.len(), &scenes, block, k, range, opts) } else { Vec::new() };

    // Pick boundaries.
    let min_len = opts.min_len.max(Time(1));
    let fits = |t: Time, chosen: &[Time]| t - range.start >= min_len && range.end - t >= min_len && chosen.iter().all(|c| (t - *c).abs() >= min_len);
    let mut order: Vec<Cand> = cands.clone();
    order.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.time.cmp(&b.time)));
    let want = match opts.count {
        Some(c) => c.saturating_sub(1),
        None => opts.max_count.saturating_sub(1),
    };
    let threshold = if opts.count.is_some() || cands.is_empty() {
        f32::NEG_INFINITY
    } else {
        let m = cands.iter().map(|c| c.score).sum::<f32>() / cands.len() as f32;
        let var = cands.iter().map(|c| (c.score - m).powi(2)).sum::<f32>() / cands.len() as f32;
        (m + opts.cutoff * var.sqrt()).max(opts.min_score)
    };
    let mut chosen: Vec<Time> = Vec::new();
    let mut strength: HashMap<Time, f32> = HashMap::new();
    for c in &order {
        if chosen.len() >= want {
            break;
        }
        if c.score <= threshold {
            break;
        }
        if fits(c.time, &chosen) {
            chosen.push(c.time);
            strength.insert(c.time, c.score);
        }
    }
    // Split chapters still too long at their best inner candidate.
    if let Some(max_len) = opts.max_len {
        loop {
            let mut edges = chosen.clone();
            edges.push(range.start);
            edges.push(range.end);
            edges.sort();
            let long = edges.windows(2).find(|w| w[1] - w[0] > max_len.max(min_len + min_len)).map(|w| (w[0], w[1]));
            let Some((a, b)) = long else { break };
            let best = order.iter().find(|c| c.time > a && c.time < b && fits(c.time, &chosen));
            match best {
                Some(c) => {
                    chosen.push(c.time);
                    strength.insert(c.time, c.score);
                }
                None => {
                    // Nothing to split at: mark it so the loop moves on.
                    let mid = Time(a.0 + (b.0 - a.0) / 2);
                    let near = ws.iter().map(|w| w.start).filter(|t| *t > a && *t < b).min_by_key(|t| (*t - mid).abs());
                    match near.filter(|t| fits(*t, &chosen)) {
                        Some(t) => {
                            chosen.push(t);
                            strength.insert(t, 0.0);
                        }
                        None => break,
                    }
                }
            }
        }
    }
    chosen.sort();
    let mut edges = vec![range.start];
    edges.extend(chosen.iter().copied());
    edges.push(range.end);
    let mut chapters: Vec<Chapter> = edges
        .windows(2)
        .map(|w| Chapter { range: TimeRange::new(w[0], w[1]), title: String::new(), terms: Vec::new(), strength: strength.get(&w[0]).copied().unwrap_or(0.0) })
        .collect();
    name_chapters(&mut chapters, &ws, &terms, &vocab, opts.name_terms.max(1));
    ChapterPlan { chapters }
}

/// Score every block boundary and slide it to the best word gap nearby.
#[allow(clippy::too_many_arguments)]
fn candidates(ws: &[&Word], terms: &[Option<u32>], nv: usize, scenes: &[Time], block: usize, k: usize, range: TimeRange, opts: &ChapterOptions) -> Vec<Cand> {
    let n = ws.len();
    let nb = n.div_ceil(block);
    let block_terms = |b: usize| terms[b * block..((b + 1) * block).min(n)].iter().flatten().copied();
    // Sliding windows of term counts with running sums of squares.
    let mut left = vec![0f32; nv];
    let mut right = vec![0f32; nv];
    let (mut l2, mut r2) = (0f32, 0f32);
    let add = |v: &mut [f32], s: &mut f32, t: u32, d: f32| {
        let c = &mut v[t as usize];
        *s += 2.0 * *c * d + 1.0;
        *c += d;
    };
    for b in 0..k.min(nb) {
        for t in block_terms(b) {
            add(&mut right, &mut r2, t, 1.0);
        }
    }
    let mut stamp = vec![usize::MAX; nv];
    let mut cohesion = Vec::with_capacity(nb);
    for g in 1..nb {
        // Gap g sits before block g: left = [g-k, g), right = [g, g+k).
        for t in block_terms(g - 1) {
            add(&mut left, &mut l2, t, 1.0);
            add(&mut right, &mut r2, t, -1.0);
        }
        if g > k {
            for t in block_terms(g - 1 - k) {
                add(&mut left, &mut l2, t, -1.0);
            }
        }
        if g + k - 1 < nb {
            for t in block_terms(g + k - 1) {
                add(&mut right, &mut r2, t, 1.0);
            }
        }
        let mut dot = 0f32;
        for b in g..(g + k).min(nb) {
            for t in block_terms(b) {
                if stamp[t as usize] != g {
                    stamp[t as usize] = g;
                    dot += left[t as usize] * right[t as usize];
                }
            }
        }
        let den = (l2.max(0.0) * r2.max(0.0)).sqrt();
        cohesion.push(if den > 0.0 { dot / den } else { 0.0 });
    }
    // Light smoothing, then depth below the peaks either side.
    let m = cohesion.len();
    let sm: Vec<f32> = (0..m)
        .map(|i| {
            let a = i.saturating_sub(1);
            let b = (i + 2).min(m);
            cohesion[a..b].iter().sum::<f32>() / (b - a) as f32
        })
        .collect();
    let mut out = Vec::with_capacity(m);
    for i in 0..m {
        let mut lp = sm[i];
        let mut j = i;
        while j > 0 && sm[j - 1] >= lp {
            j -= 1;
            lp = sm[j];
        }
        let mut rp = sm[i];
        let mut j = i;
        while j + 1 < m && sm[j + 1] >= rp {
            j += 1;
            rp = sm[j];
        }
        let depth = (lp - sm[i]) + (rp - sm[i]);
        // Best word gap within a block of the block boundary (the dip can sit a block off the
        // real change; neighbours that settle on the same gap merge below).
        let center = (i + 1) * block;
        let half = block;
        let lo = center.saturating_sub(half).max(1);
        let hi = (center + half).min(n - 1);
        let mut best: Option<(f32, usize, Time)> = None;
        for w in lo..=hi {
            let (prev, next) = (ws[w - 1], ws[w]);
            let pause = (next.start - prev.end).max(Time::ZERO);
            let mut bonus = opts.pause_weight * (pause.secs() / 1.5).min(1.0) as f32;
            let (a, b) = (prev.end - opts.scene_reach, next.start + opts.scene_reach);
            let lo_i = scenes.partition_point(|t| *t < a);
            let scene = scenes.get(lo_i).copied().filter(|t| *t <= b);
            if scene.is_some() {
                bonus += opts.scene_weight;
            }
            let at = match scene {
                Some(t) => t.min(next.start).max(prev.end.min(next.start)),
                None => next.start - Time(pause.0 / 2).min(Time::from_millis(500)),
            };
            let dist = center.abs_diff(w);
            let better = match best {
                None => true,
                Some((bb, bw, _)) => bonus > bb + 1e-6 || ((bonus - bb).abs() <= 1e-6 && dist < center.abs_diff(bw)),
            };
            if better {
                best = Some((bonus, w, at));
            }
        }
        if let Some((bonus, w, at)) = best {
            let at = match opts.rate {
                Some(r) => at.round_frame(r),
                None => at,
            };
            if at > range.start && at < range.end {
                out.push(Cand { word: w, time: at, score: depth + bonus });
            }
        }
    }
    // Neighbouring block boundaries can land on the same word gap: keep the best.
    out.sort_by(|a, b| a.word.cmp(&b.word).then(b.score.total_cmp(&a.score)));
    out.dedup_by_key(|c| c.word);
    out
}

/// Title each chapter from its most distinctive terms and two-word phrases.
fn name_chapters(chapters: &mut [Chapter], ws: &[&Word], terms: &[Option<u32>], vocab: &Vocab, n_terms: usize) {
    let nc = chapters.len();
    if nc == 0 {
        return;
    }
    // Term (or bigram) counts per chapter. Key: (a, b) with b = u32::MAX for single terms.
    let mut tf: Vec<HashMap<(u32, u32), u32>> = vec![HashMap::new(); nc];
    let mut first: Vec<HashMap<(u32, u32), usize>> = vec![HashMap::new(); nc];
    let mut ci = 0;
    for (i, w) in ws.iter().enumerate() {
        while ci + 1 < nc && w.start >= chapters[ci + 1].range.start {
            ci += 1;
        }
        let Some(a) = terms[i] else { continue };
        for key in [(a, u32::MAX)].into_iter().chain(terms.get(i + 1).copied().flatten().filter(|b| *b != a).map(|b| (a, b))) {
            *tf[ci].entry(key).or_insert(0) += 1;
            first[ci].entry(key).or_insert(i);
        }
    }
    let mut df: HashMap<(u32, u32), u32> = HashMap::new();
    for m in &tf {
        for k in m.keys() {
            *df.entry(*k).or_insert(0) += 1;
        }
    }
    let surface = |k: (u32, u32)| -> String {
        if k.1 == u32::MAX { vocab.surface(k.0).to_string() } else { format!("{} {}", vocab.surface(k.0), vocab.surface(k.1)) }
    };
    let mut used_titles: HashMap<String, u32> = HashMap::new();
    for (c, ch) in chapters.iter_mut().enumerate() {
        let idf = |k: &(u32, u32)| ((1.0 + nc as f32) / df[k] as f32).ln() + 0.5;
        let mut scored: Vec<((u32, u32), f32)> = tf[c]
            .iter()
            .filter(|(k, n)| **n >= 2 || k.1 == u32::MAX)
            .map(|(k, n)| {
                let s = *n as f32 * idf(k);
                // A phrase said twice beats its words said twice each.
                (*k, if k.1 == u32::MAX { s } else { s * 1.6 })
            })
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(first[c][&a.0].cmp(&first[c][&b.0])));
        let mut picked: Vec<(u32, u32)> = Vec::new();
        for (k, _) in &scored {
            if picked.len() >= n_terms {
                break;
            }
            let overlaps = |p: &(u32, u32)| {
                let a = [p.0, p.1];
                let b = [k.0, k.1];
                a.iter().any(|x| *x != u32::MAX && b.contains(x))
            };
            if picked.iter().any(overlaps) {
                continue;
            }
            picked.push(*k);
        }
        ch.terms = picked.iter().map(|k| surface(*k)).collect();
        let mut title = match ch.terms.len() {
            0 => format!("Part {}", c + 1),
            1 => ch.terms[0].clone(),
            2 => format!("{} and {}", ch.terms[0], ch.terms[1]),
            _ => {
                let (last, rest) = ch.terms.split_last().unwrap();
                format!("{}, and {}", rest.join(", "), last)
            }
        };
        if let Some(f) = title.get(..1) {
            title = f.to_uppercase() + &title[1..];
        }
        let n = used_titles.entry(title.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            title = format!("{title}, part {n}");
        }
        ch.title = title;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: f64) -> Time {
        Time::from_secs(x)
    }

    /// A talk: each topic is (seconds, vocabulary). Words at 3 a second cycle through the topic's
    /// vocabulary mixed with shared filler; `pause` seconds of silence between topics.
    pub(crate) fn talk(topics: &[(f64, &[&str])], pause: f64) -> (Vec<Word>, Vec<Time>) {
        let common = ["the", "and", "we", "really", "so", "it", "was", "great", "people", "stuff"];
        let mut words = Vec::new();
        let mut starts = Vec::new();
        let mut t = 0.0;
        let mut seed = 7u64;
        for (ti, (len, vocab)) in topics.iter().enumerate() {
            if ti > 0 {
                t += pause;
            }
            starts.push(s(t));
            let end = t + len;
            let mut i = 0;
            while t < end {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let r = (seed >> 33) as usize;
                let text = if r.is_multiple_of(3) { vocab[r / 3 % vocab.len()] } else { common[r % common.len()] };
                words.push(Word { start: s(t), end: s(t + 0.25), text: text.to_string() });
                t += 0.33;
                i += 1;
                // Short breaths inside a topic.
                if i % 25 == 0 {
                    t += 0.4;
                }
            }
        }
        (words, starts)
    }

    pub(crate) const HOCKEY: &[&str] = &["goalie", "puck", "skates", "power play", "faceoff", "rink", "goalie", "puck"];
    pub(crate) const APP: &[&str] = &["app", "launch", "download", "users", "screen", "onboarding", "app", "launch"];
    pub(crate) const COFFEE: &[&str] = &["coffee", "espresso", "beans", "grinder", "roast", "milk", "coffee", "espresso"];

    #[test]
    fn finds_topic_changes_and_names_them() {
        let (words, starts) = talk(&[(120.0, HOCKEY), (100.0, APP), (110.0, COFFEE)], 1.2);
        let plan = auto_chapters(&words, &[], &ChapterOptions::default());
        let ch = &plan.chapters;
        assert_eq!(ch.len(), 3, "{ch:#?}");
        assert_eq!(ch[0].range.start, Time::ZERO);
        for (c, want) in ch.iter().zip(&starts).skip(1) {
            assert!((c.range.start - *want).abs() < s(1.5), "{} vs {}", c.range.start, want);
        }
        assert!(ch[0].title.to_lowercase().contains("goalie") || ch[0].title.to_lowercase().contains("puck"), "{}", ch[0].title);
        assert!(ch[1].title.to_lowercase().contains("app") || ch[1].title.to_lowercase().contains("launch"), "{}", ch[1].title);
        assert!(ch[2].title.to_lowercase().contains("coffee") || ch[2].title.to_lowercase().contains("espresso"), "{}", ch[2].title);
        // Chapters tile the range.
        for w in ch.windows(2) {
            assert_eq!(w[0].range.end, w[1].range.start);
        }
        assert_eq!(ch.last().unwrap().range.end, words.last().unwrap().end);
        let yt = plan.youtube();
        assert!(yt.starts_with("0:00 "), "{yt}");
        assert_eq!(yt.lines().count(), 3);
    }

    #[test]
    fn scene_cut_pulls_the_boundary() {
        // No pauses at all; a scene cut marks the change.
        let (words, starts) = talk(&[(90.0, HOCKEY), (90.0, COFFEE)], 0.0);
        let cut = starts[1] + s(0.4);
        let plan = auto_chapters(&words, &[cut], &ChapterOptions::default());
        assert_eq!(plan.chapters.len(), 2, "{:#?}", plan.chapters);
        let b = plan.chapters[1].range.start;
        assert!((b - starts[1]).abs() <= s(3.5), "{b} vs {}", starts[1]);
    }

    #[test]
    fn exact_count_and_min_len() {
        let (words, _) = talk(&[(60.0, HOCKEY), (60.0, APP), (60.0, COFFEE), (60.0, HOCKEY)], 1.0);
        let two = auto_chapters(&words, &[], &ChapterOptions { count: Some(2), ..Default::default() });
        assert_eq!(two.chapters.len(), 2);
        let four = auto_chapters(&words, &[], &ChapterOptions { count: Some(4), ..Default::default() });
        assert_eq!(four.chapters.len(), 4);
        // The repeated topic gets a distinct title.
        let titles: Vec<&str> = four.chapters.iter().map(|c| c.title.as_str()).collect();
        let mut uniq = titles.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), 4, "{titles:?}");
        let long = auto_chapters(&words, &[], &ChapterOptions { min_len: s(100.0), ..Default::default() });
        for c in &long.chapters {
            assert!(c.range.duration() >= s(100.0), "{c:?}");
        }
    }

    #[test]
    fn max_len_splits_a_monologue() {
        let (words, _) = talk(&[(400.0, HOCKEY)], 0.0);
        let p = auto_chapters(&words, &[], &ChapterOptions { max_len: Some(s(120.0)), ..Default::default() });
        assert!(p.chapters.len() >= 4, "{:#?}", p.chapters.iter().map(|c| c.range).collect::<Vec<_>>());
        for c in &p.chapters {
            assert!(c.range.duration() <= s(120.0) + s(1.0), "{c:?}");
            assert!(c.range.duration() >= s(30.0), "{c:?}");
        }
        // Without max_len a single topic stays one chapter.
        let one = auto_chapters(&words, &[], &ChapterOptions::default());
        assert!(one.chapters.len() <= 2, "{:?}", one.chapters);
    }

    #[test]
    fn tiny_and_empty_inputs() {
        assert!(auto_chapters(&[], &[], &ChapterOptions::default()).chapters.is_empty());
        let few: Vec<Word> = (0..5).map(|i| Word { start: s(i as f64), end: s(i as f64 + 0.5), text: "goalie".into() }).collect();
        let p = auto_chapters(&few, &[], &ChapterOptions::default());
        assert_eq!(p.chapters.len(), 1);
        assert_eq!(p.chapters[0].title, "Goalie");
        let p = auto_chapters(&few, &[], &ChapterOptions { range: Some(TimeRange::new(s(0.0), s(60.0))), ..Default::default() });
        assert_eq!(p.chapters[0].range.end, s(60.0));
        // Stopwords only: a numbered part.
        let fill: Vec<Word> = (0..50).map(|i| Word { start: s(i as f64), end: s(i as f64 + 0.5), text: "the".into() }).collect();
        assert_eq!(auto_chapters(&fill, &[], &ChapterOptions::default()).chapters[0].title, "Part 1");
    }

    #[test]
    fn plan_and_snapping() {
        let (words, _) = talk(&[(80.0, HOCKEY), (80.0, APP)], 1.0);
        let p = auto_chapters(&words, &[], &ChapterOptions { rate: Some(Rate::FPS_30), ..Default::default() });
        for c in &p.chapters {
            assert_eq!(c.range.start, c.range.start.round_frame(Rate::FPS_30));
        }
        let plan = p.to_plan();
        let SmartEdit::AddMarkers { markers, replace } = &plan.edits[0] else { panic!() };
        assert!(*replace);
        assert_eq!(markers.len(), p.chapters.len());
        assert!(markers.iter().all(|m| m.kind == MarkerKind::Chapter));
    }

    #[test]
    fn an_hour_is_fast() {
        let topics: Vec<(f64, &[&str])> = (0..30).map(|i| (120.0, [HOCKEY, APP, COFFEE][i % 3])).collect();
        let (words, starts) = talk(&topics, 1.0);
        let t0 = std::time::Instant::now();
        let p = auto_chapters(&words, &[], &ChapterOptions { max_count: 40, ..Default::default() });
        let took = t0.elapsed();
        eprintln!("chapters, one hour ({} words): {took:?}", words.len());
        assert!(took.as_secs_f64() < 0.5, "{took:?}");
        let hits = starts.iter().skip(1).filter(|s0| p.chapters.iter().any(|c| (c.range.start - **s0).abs() < s(2.0))).count();
        assert!(hits >= 28 && p.chapters.len() <= 32, "found {hits} of 29 topic changes in {} chapters", p.chapters.len());
        assert!(p.youtube().starts_with("0:00:00 "));
    }
}
