//! B-roll placement: cut away to footage of what's being talked about, on V2 over the A-roll.
//!
//! Each cue is a keyword or phrase with the footage that shows it (razor-search hits for the
//! keyword, or ranges picked by hand). Every time a cue is said in the transcript is a chance
//! for a cutaway: picture comes in `lead_in` before the word (J-cut style, so the shot is up
//! by the time the word lands, while the A-roll sound carries on), holds `hold` past the phrase,
//! and ends on a word end, ideally at a pause. Shots are `min_len` to `max_len` long, never
//! overlap what's already on the track, leave `min_gap` of A-roll between cutaways, and the
//! total stays under `max_coverage` of the talk so the speaker is still seen. The best footage
//! goes to the strongest moments first (best hit score, first mention of a keyword), each
//! footage range is used once, and a keyword is cut away at most `max_uses` times.

use crate::text::{norm, stem};
use razor_core::ops::PlaceMode;
use razor_core::ops::smart::{AssemblyClip, SmartEdit, SmartPlan};
use razor_core::{MediaId, Rate, Sequence, Time, TimeRange, TrackId, Word};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Footage that shows a keyword. Mirrors `razor_search::Hit` (media, range, best, score), so a
/// search result converts field for field.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrollCandidate {
    pub media: MediaId,
    /// Source range that shows it.
    pub range: TimeRange,
    /// The best moment inside `range` (the shot is built around it). Default: the middle.
    #[serde(default)]
    pub best: Option<Time>,
    /// 0..1, higher is better.
    #[serde(default)]
    pub score: f32,
}

/// A keyword or phrase and the footage for it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrollCue {
    pub keyword: String,
    pub candidates: Vec<BrollCandidate>,
}

fn d_min_len() -> Time {
    Time::from_secs(1.5)
}
fn d_max_len() -> Time {
    Time::from_secs(4.0)
}
fn d_hold() -> Time {
    Time::from_secs(1.2)
}
fn d_lead_in() -> Time {
    Time::from_millis(300)
}
fn d_min_gap() -> Time {
    Time::from_secs(1.0)
}
fn d_max_uses() -> usize {
    1
}
fn d_max_coverage() -> f32 {
    0.6
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrollOptions {
    /// Timeline span to place in. Default: everything the words cover.
    #[serde(default)]
    pub range: Option<TimeRange>,
    #[serde(default = "d_min_len")]
    pub min_len: Time,
    #[serde(default = "d_max_len")]
    pub max_len: Time,
    /// How long the shot stays up after the phrase ends.
    #[serde(default = "d_hold")]
    pub hold: Time,
    /// How long before the keyword the picture cuts in.
    #[serde(default = "d_lead_in")]
    pub lead_in: Time,
    /// A-roll left showing between two cutaways (and around items already on the track).
    #[serde(default = "d_min_gap")]
    pub min_gap: Time,
    /// Cutaways per keyword.
    #[serde(default = "d_max_uses")]
    pub max_uses: usize,
    /// Footage scoring below this is never used.
    #[serde(default)]
    pub min_score: f32,
    /// Most of the span B-roll may cover, 0..1 (existing items on the track count).
    #[serde(default = "d_max_coverage")]
    pub max_coverage: f32,
    /// Timeline ranges to keep clear (the speaker's intro, a title card).
    #[serde(default)]
    pub avoid: Vec<TimeRange>,
    /// Snap cuts to frames.
    #[serde(default)]
    pub rate: Option<Rate>,
}

impl Default for BrollOptions {
    fn default() -> Self {
        BrollOptions {
            range: None,
            min_len: d_min_len(),
            max_len: d_max_len(),
            hold: d_hold(),
            lead_in: d_lead_in(),
            min_gap: d_min_gap(),
            max_uses: d_max_uses(),
            min_score: 0.0,
            max_coverage: d_max_coverage(),
            avoid: Vec::new(),
            rate: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrollShot {
    /// Timeline span of the cutaway.
    pub at: TimeRange,
    pub media: MediaId,
    /// Source range shown.
    pub source: TimeRange,
    pub keyword: String,
    /// When the keyword is said (timeline).
    pub said: TimeRange,
    pub score: f32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrollMiss {
    /// The keyword is never said in the span.
    NotSaid,
    /// No footage long enough or scoring high enough.
    NoFootage,
    /// Said, but every mention collides with other shots, the avoid list or the coverage cap.
    NoRoom,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BrollPlan {
    /// In timeline order.
    pub shots: Vec<BrollShot>,
    /// Cues that got no shot, and why.
    pub unplaced: Vec<(String, BrollMiss)>,
}

impl BrollPlan {
    pub fn assembly(&self) -> Vec<AssemblyClip> {
        self.shots.iter().map(|s| AssemblyClip { media: s.media, source: s.source, at: s.at.start }).collect()
    }

    /// Picture only on `track` (V2), so the A-roll sound plays on under the cutaways.
    pub fn to_plan(&self, track: TrackId) -> SmartPlan {
        let mut p = SmartPlan::new("Place B-roll");
        if !self.shots.is_empty() {
            p.edits.push(SmartEdit::Assemble { video_track: Some(track), audio_track: None, clips: self.assembly(), mode: PlaceMode::Overwrite });
        }
        p
    }
}

/// Timeline ranges already taken on a track.
pub fn occupied(seq: &Sequence, track: TrackId) -> Vec<TimeRange> {
    seq.track(track).map(|t| t.items.iter().map(|i| TimeRange::new(i.start, i.end())).collect()).unwrap_or_default()
}

/// Every place a cue is said: (cue index, timeline range of the phrase).
fn mentions(words: &[&Word], cues: &[BrollCue]) -> Vec<(usize, TimeRange)> {
    let stems: Vec<String> = words.iter().map(|w| stem(&norm(&w.text))).collect();
    let mut by_first: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, s) in stems.iter().enumerate() {
        by_first.entry(s.as_str()).or_default().push(i);
    }
    let mut out = Vec::new();
    for (ci, cue) in cues.iter().enumerate() {
        let phrase: Vec<String> = cue.keyword.split_whitespace().map(|w| stem(&norm(w))).filter(|w| !w.is_empty()).collect();
        let Some(first) = phrase.first() else { continue };
        for &i in by_first.get(first.as_str()).map(|v| v.as_slice()).unwrap_or(&[]) {
            if i + phrase.len() <= stems.len() && phrase.iter().enumerate().all(|(k, p)| stems[i + k] == *p) {
                out.push((ci, TimeRange::new(words[i].start, words[i + phrase.len() - 1].end)));
            }
        }
    }
    out
}

/// Plan cutaways. `words` are the A-roll transcript in timeline time; `taken` is what's already
/// on the B-roll track (see [`occupied`]).
pub fn plan_broll(words: &[Word], cues: &[BrollCue], taken: &[TimeRange], opts: &BrollOptions) -> BrollPlan {
    let mut ws: Vec<&Word> = words.iter().filter(|w| w.end >= w.start).collect();
    ws.sort_by_key(|w| (w.start, w.end));
    let range = opts.range.unwrap_or_else(|| match (ws.first(), ws.last()) {
        (Some(_), Some(b)) => TimeRange::new(Time::ZERO, b.end),
        _ => TimeRange::new(Time::ZERO, Time::ZERO),
    });
    ws.retain(|w| w.start >= range.start && w.end <= range.end);
    let min_len = opts.min_len.max(Time::from_millis(100));
    let max_len = opts.max_len.max(min_len);
    let snap = |t: Time| match opts.rate {
        Some(r) => t.round_frame(r),
        None => t,
    };

    // Strongest moments first: best footage score, a bonus for the first mention.
    let found = mentions(&ws, cues);
    let top = |ci: usize| cues[ci].candidates.iter().filter(|c| c.score >= opts.min_score).map(|c| c.score).fold(f32::NEG_INFINITY, f32::max);
    let mut seen_first: HashMap<usize, Time> = HashMap::new();
    for (ci, r) in &found {
        let e = seen_first.entry(*ci).or_insert(r.start);
        *e = (*e).min(r.start);
    }
    let mut order: Vec<(f32, usize, TimeRange)> = found
        .iter()
        .filter(|(ci, _)| top(*ci).is_finite())
        .map(|(ci, r)| (top(*ci) + if seen_first[ci] == r.start { 0.2 } else { 0.0 }, *ci, *r))
        .collect();
    order.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.2.start.cmp(&b.2.start)).then(a.1.cmp(&b.1)));

    let mut blocked: Vec<TimeRange> = taken.iter().map(|r| TimeRange::new(r.start - opts.min_gap, r.end + opts.min_gap)).collect();
    blocked.extend(opts.avoid.iter().copied());
    let cap = Time::from_secs(range.duration().secs() * opts.max_coverage.clamp(0.0, 1.0) as f64);
    let mut covered: Time = crate::ranges::intersect(taken, &[range]).iter().fold(Time::ZERO, |a, r| a + r.duration());
    let mut uses = vec![0usize; cues.len()];
    let mut used_src: Vec<(MediaId, TimeRange)> = Vec::new();
    let mut no_room = vec![false; cues.len()];
    let mut shots = Vec::new();
    let ends: Vec<Time> = ws.iter().map(|w| w.end).collect();
    let pause_after = |i: usize| ws.get(i + 1).map(|n| n.start - ws[i].end).unwrap_or(Time::from_secs(1.0)).max(Time::ZERO);
    let clash = |s: Time, e: Time, blocked: &[TimeRange]| blocked.iter().filter(|b| b.start < e && b.end > s).copied().min_by_key(|b| b.start);

    for (score, ci, said) in order {
        if uses[ci] >= opts.max_uses {
            continue;
        }
        // Where the cut would go.
        let mut s = (said.start - opts.lead_in).max(range.start);
        let want_end = (said.end + opts.hold).clamp(s + min_len, s + max_len);
        // End on a word end near the wanted end, preferring one followed by a pause.
        let lo = ends.partition_point(|t| *t < s + min_len);
        let hi = ends.partition_point(|t| *t <= s + max_len);
        let mut e = (lo..hi)
            .min_by(|a, b| {
                let cost = |i: usize| (ends[i] - want_end).abs().secs() - 0.5 * pause_after(i).secs().min(1.0);
                cost(*a).total_cmp(&cost(*b)).then(a.cmp(b))
            })
            .map(|i| ends[i] + Time(pause_after(i).0 / 2).min(Time::from_millis(150)))
            .unwrap_or(want_end)
            .min(range.end);
        // Make room: shorten the tail, or start a little later (never after the word starts).
        let mut ok = false;
        for _ in 0..3 {
            match clash(s, e, &blocked) {
                None => {
                    ok = e - s >= min_len;
                    break;
                }
                Some(b) if b.start > s => e = b.start,
                Some(b) => {
                    if b.end > said.start + Time::from_millis(100) {
                        break;
                    }
                    s = b.end;
                    e = e.max(s + min_len).min(range.end);
                }
            }
        }
        if !ok || covered + (e - s) > cap {
            no_room[ci] = true;
            continue;
        }
        // Footage: best first, each source range once.
        let mut cands: Vec<&BrollCandidate> = cues[ci].candidates.iter().filter(|c| c.score >= opts.min_score && c.range.duration() >= min_len).collect();
        cands.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut placed = None;
        for c in cands {
            let len = (e - s).min(c.range.duration());
            if len < min_len {
                continue;
            }
            let anchor = c.best.unwrap_or(Time(c.range.start.0 + c.range.duration().0 / 2)).clamp(c.range.start, c.range.end);
            let st = snap((anchor - len.scale(0.4)).clamp(c.range.start, c.range.end - len)).max(c.range.start);
            let (s2, e2) = (snap(s), snap(s + len));
            let len2 = e2 - s2;
            if len2 < min_len || st + len2 > c.range.end + Time(1) {
                continue;
            }
            let src = TimeRange::new(st, st + len2);
            if used_src.iter().any(|(m, r)| *m == c.media && r.overlaps(src)) {
                continue;
            }
            placed = Some((c.media, src, TimeRange::new(s2, e2)));
            break;
        }
        let Some((media, source, at)) = placed else { continue };
        used_src.push((media, source));
        blocked.push(TimeRange::new(at.start - opts.min_gap, at.end + opts.min_gap));
        covered += at.duration();
        uses[ci] += 1;
        shots.push(BrollShot { at, media, source, keyword: cues[ci].keyword.clone(), said, score: score.min(1.0) });
    }
    shots.sort_by_key(|s| s.at.start);
    let said: Vec<bool> = (0..cues.len()).map(|ci| found.iter().any(|(c, _)| *c == ci)).collect();
    let unplaced = cues
        .iter()
        .enumerate()
        .filter(|(ci, _)| uses[*ci] == 0)
        .map(|(ci, c)| {
            let why = if !said[ci] {
                BrollMiss::NotSaid
            } else if no_room[ci] {
                BrollMiss::NoRoom
            } else {
                BrollMiss::NoFootage
            };
            (c.keyword.clone(), why)
        })
        .collect();
    BrollPlan { shots, unplaced }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: f64) -> Time {
        Time::from_secs(x)
    }
    fn r(a: f64, b: f64) -> TimeRange {
        TimeRange::new(s(a), s(b))
    }

    /// Words every 0.4 s from `text`, with a 0.6 s pause after each full stop.
    pub(crate) fn speech(text: &str) -> Vec<Word> {
        let mut out = Vec::new();
        let mut t = 0.0;
        for w in text.split_whitespace() {
            out.push(Word { start: s(t), end: s(t + 0.3), text: w.into() });
            t += 0.4;
            if w.ends_with('.') {
                t += 0.6;
            }
        }
        out
    }

    pub(crate) fn cue(k: &str, media: u64, len: f64, score: f32) -> BrollCue {
        BrollCue { keyword: k.into(), candidates: vec![BrollCandidate { media: MediaId(media), range: r(10.0, 10.0 + len), best: None, score }] }
    }

    const TALK: &str = "so this season we worked a lot on the power play. our goalie made huge saves every night. \
        the rink was packed for the final. after the game the goalies signed sticks for the fans in the lobby. \
        we also played a charity game downtown and the fans loved it.";

    fn said(words: &[Word], w: &str) -> Time {
        words.iter().find(|x| norm(&x.text) == w).unwrap().start
    }

    #[test]
    fn cuts_away_when_keywords_are_said() {
        let words = speech(TALK);
        let cues = vec![cue("power play", 1, 20.0, 0.9), cue("goalie", 2, 20.0, 0.8), cue("rink", 3, 20.0, 0.7), cue("zamboni", 4, 20.0, 0.9)];
        let p = plan_broll(&words, &cues, &[], &BrollOptions::default());
        assert_eq!(p.shots.len(), 3, "{p:#?}");
        let opts = BrollOptions::default();
        for sh in &p.shots {
            assert!(sh.at.duration() >= opts.min_len && sh.at.duration() <= opts.max_len, "{sh:?}");
            // J-cut style: up just before the word.
            assert_eq!(sh.at.start, (sh.said.start - opts.lead_in).max(Time::ZERO), "{sh:?}");
            assert_eq!(sh.source.duration(), sh.at.duration());
        }
        assert_eq!(p.shots[0].keyword, "power play");
        assert_eq!(p.shots[0].said.start, said(&words, "power"));
        // The first "goalie" comes too soon after the power play shot (min_gap), so the cutaway
        // waits for "goalies" later on; "rink" lands in between.
        assert_eq!(p.shots[1].keyword, "rink");
        assert_eq!(p.shots[2].said.start, said(&words, "goalies"));
        for w in p.shots.windows(2) {
            assert!(w[1].at.start - w[0].at.end >= opts.min_gap, "{w:?}");
        }
        assert_eq!(p.unplaced, vec![("zamboni".to_string(), BrollMiss::NotSaid)]);
        let plan = p.to_plan(TrackId(7));
        let SmartEdit::Assemble { video_track, audio_track, clips, .. } = &plan.edits[0] else { panic!() };
        assert_eq!((*video_track, *audio_track, clips.len()), (Some(TrackId(7)), None, 3));
    }

    #[test]
    fn respects_existing_items_and_avoid_ranges() {
        let words = speech(TALK);
        let cues = vec![cue("power play", 1, 20.0, 0.9), cue("goalie", 2, 20.0, 0.8)];
        let pp = said(&words, "power");
        // Something already on V2 right over "power play": the shot can't go there.
        let taken = vec![TimeRange::new(pp - s(1.0), pp + s(2.0))];
        let p = plan_broll(&words, &cues, &taken, &BrollOptions::default());
        assert!(p.shots.iter().all(|x| x.keyword != "power play"), "{p:#?}");
        assert!(p.unplaced.contains(&("power play".to_string(), BrollMiss::NoRoom)));
        for sh in &p.shots {
            for t in &taken {
                assert!(sh.at.start >= t.end + s(1.0) || sh.at.end + s(1.0) <= t.start, "{sh:?}");
            }
        }
        let g = said(&words, "goalie");
        let p = plan_broll(&words, &cues, &[], &BrollOptions { avoid: vec![TimeRange::new(g - s(0.5), g + s(1.0))], ..Default::default() });
        assert!(p.shots.iter().all(|x| x.keyword != "goalie" || x.said.start > g), "{p:#?}");
    }

    #[test]
    fn tail_shortens_to_fit_before_a_later_item() {
        let words = speech(TALK);
        let g = said(&words, "goalie");
        let taken = vec![TimeRange::new(g + s(3.0), g + s(8.0))];
        let p = plan_broll(&words, &[cue("goalie", 2, 20.0, 0.8)], &taken, &BrollOptions::default());
        assert_eq!(p.shots.len(), 1);
        assert!(p.shots[0].at.end <= g + s(2.0), "{:?}", p.shots[0]);
    }

    #[test]
    fn stems_uses_and_footage_limits() {
        let words = speech(TALK);
        // "goalie" also matches "goalies"; two uses allowed, two clips of footage.
        let mut c = cue("goalie", 2, 20.0, 0.8);
        c.candidates.push(BrollCandidate { media: MediaId(5), range: r(0.0, 6.0), best: Some(s(3.0)), score: 0.5 });
        let p = plan_broll(&words, &[c.clone()], &[], &BrollOptions { max_uses: 2, ..Default::default() });
        assert_eq!(p.shots.len(), 2, "{p:#?}");
        assert_eq!(p.shots[1].said.start, said(&words, "goalies"));
        // The first mention gets the best footage; the second can't reuse its source range.
        let (a, b) = (&p.shots[0], &p.shots[1]);
        assert!(a.media != b.media || !a.source.overlaps(b.source));
        // Footage shorter than min_len is never used.
        let short = cue("rink", 3, 1.0, 0.9);
        let p = plan_broll(&words, &[short], &[], &BrollOptions::default());
        assert_eq!(p.unplaced, vec![("rink".to_string(), BrollMiss::NoFootage)]);
        // min_score filters weak hits.
        let p = plan_broll(&words, &[cue("rink", 3, 20.0, 0.2)], &[], &BrollOptions { min_score: 0.3, ..Default::default() });
        assert!(p.shots.is_empty());
    }

    #[test]
    fn coverage_cap_and_frames() {
        let words = speech(TALK);
        let cues: Vec<BrollCue> = ["power", "goalie", "rink", "final", "game", "fans", "lobby", "charity"].iter().enumerate().map(|(i, k)| cue(k, i as u64 + 1, 20.0, 0.8)).collect();
        let full = plan_broll(&words, &cues, &[], &BrollOptions { min_gap: Time::ZERO, max_coverage: 1.0, ..Default::default() });
        let capped = plan_broll(&words, &cues, &[], &BrollOptions { min_gap: Time::ZERO, max_coverage: 0.3, rate: Some(Rate::FPS_24), ..Default::default() });
        let span = words.last().unwrap().end.secs();
        let cov = |p: &BrollPlan| p.shots.iter().map(|x| x.at.duration().secs()).sum::<f64>() / span;
        assert!(cov(&capped) <= 0.3 + 1e-6 && cov(&full) > cov(&capped), "{} {}", cov(&full), cov(&capped));
        for sh in &capped.shots {
            assert_eq!(sh.at.start, sh.at.start.round_frame(Rate::FPS_24));
            assert_eq!(sh.at.end, sh.at.end.round_frame(Rate::FPS_24));
        }
        // No overlaps ever.
        for w in full.shots.windows(2) {
            assert!(w[0].at.end <= w[1].at.start);
        }
    }

    #[test]
    fn an_hour_with_many_cues_is_fast() {
        let mut text = String::new();
        let vocab = ["puck", "goalie", "rink", "app", "launch", "coffee", "skates", "fans", "screen", "beans"];
        for i in 0..9000 {
            text += if i % 7 == 0 { vocab[i / 7 % vocab.len()] } else { "and" };
            text += if i % 20 == 19 { ". " } else { " " };
        }
        let words = speech(&text);
        let cues: Vec<BrollCue> = (0..200).map(|i| {
            let mut c = cue(vocab[i % vocab.len()], i as u64, 30.0, (i % 10) as f32 / 10.0);
            c.candidates.extend((0..20).map(|k| BrollCandidate { media: MediaId(1000 + k), range: r(k as f64 * 10.0, k as f64 * 10.0 + 8.0), best: None, score: 0.3 }));
            c
        }).collect();
        let t0 = std::time::Instant::now();
        let p = plan_broll(&words, &cues, &[], &BrollOptions { max_uses: 50, ..Default::default() });
        let took = t0.elapsed();
        eprintln!("b-roll, one hour, 200 cues: {took:?}, {} shots", p.shots.len());
        assert!(p.shots.len() > 100);
        assert!(took.as_secs_f64() < 0.5, "{took:?}");
    }
}
