//! Smart silence and filler cutting: which source ranges to take out of a talking clip so the
//! dead air and the ums go, the pauses that are left stay short and natural, and no word is
//! ever cut in half.
//!
//! Inputs are in the media's source time: silences from silence detection (any order, may
//! overlap) and the word-level transcript. The plan's `remove` ranges are source time too;
//! `CutPlan::to_plan` maps them through a timeline item into one ripple delete.

use crate::ranges::{complement, normalize_ranges, source_ranges_to_timeline, subtract, total};
use razor_core::ops::smart::{SmartEdit, SmartPlan};
use razor_core::{Item, Time, TimeRange, TrackId, Word};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Fillers cut wherever they are.
pub const STRONG_FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "mm", "mhm"];
/// Words that are fillers only when set off by a pause or a comma ("like," "so," "you know").
pub const WEAK_FILLERS: &[&str] = &["like", "so", "basically", "you know", "i mean", "actually", "literally"];

fn yes() -> bool {
    true
}
fn d_min_silence() -> Time {
    Time::from_millis(400)
}
fn d_pad() -> Time {
    Time::from_millis(120)
}
fn d_weak_pause() -> Time {
    Time::from_millis(200)
}
fn d_min_cut() -> Time {
    Time::from_millis(80)
}
fn d_min_keep() -> Time {
    Time::from_millis(250)
}
fn d_reach() -> Time {
    Time::from_millis(600)
}
fn strong() -> Vec<String> {
    STRONG_FILLERS.iter().map(|s| s.to_string()).collect()
}
fn weak() -> Vec<String> {
    WEAK_FILLERS.iter().map(|s| s.to_string()).collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CutOptions {
    #[serde(default = "yes")]
    pub cut_silences: bool,
    /// Pauses shorter than this stay as they are.
    #[serde(default = "d_min_silence")]
    pub min_silence: Time,
    /// Air kept next to speech on each side of a cut, so a shortened pause is about twice
    /// this (a short breath).
    #[serde(default = "d_pad")]
    pub padding: Time,
    #[serde(default = "yes")]
    pub cut_fillers: bool,
    /// Always fillers. Lowercase; may be several words ("you know").
    #[serde(default = "strong")]
    pub fillers: Vec<String>,
    /// Fillers only when set off by a pause of `weak_pause` or a comma, or said twice in a
    /// row.
    #[serde(default = "weak")]
    pub weak_fillers: Vec<String>,
    #[serde(default = "d_weak_pause")]
    pub weak_pause: Time,
    /// How far past a filler a cut may reach into non-silent sound around it.
    #[serde(default = "d_reach")]
    pub filler_reach: Time,
    /// Cuts shorter than this aren't worth making.
    #[serde(default = "d_min_cut")]
    pub min_cut: Time,
    /// Wordless scraps shorter than this left between two cuts go too.
    #[serde(default = "d_min_keep")]
    pub min_keep: Time,
    /// Only look inside this source range (the part the clip uses). None = everything.
    #[serde(default)]
    pub range: Option<TimeRange>,
    /// With no silences given, treat gaps between words of at least `min_silence` as silence.
    #[serde(default = "yes")]
    pub word_gaps_as_silence: bool,
}

impl Default for CutOptions {
    fn default() -> Self {
        CutOptions {
            cut_silences: true,
            min_silence: d_min_silence(),
            padding: d_pad(),
            cut_fillers: true,
            fillers: strong(),
            weak_fillers: weak(),
            weak_pause: d_weak_pause(),
            filler_reach: d_reach(),
            min_cut: d_min_cut(),
            min_keep: d_min_keep(),
            range: None,
            word_gaps_as_silence: true,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutReason {
    Silence,
    Filler,
    /// A filler and the silence around it.
    Both,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Removal {
    /// Source time.
    pub range: TimeRange,
    pub reason: CutReason,
    /// Filler words inside, as said.
    #[serde(default)]
    pub fillers: Vec<String>,
}

/// The preview line: "Cuts 41 places, saves 1:12 (23 silences, 18 fillers)".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CutSummary {
    pub original: Time,
    pub removed: Time,
    pub result: Time,
    pub cuts: usize,
    pub silences: usize,
    pub fillers: usize,
    /// How many of each filler went.
    pub filler_counts: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CutPlan {
    /// Ranges to take out, source time, sorted and apart.
    pub remove: Vec<Removal>,
    /// What stays, source time.
    pub keep: Vec<TimeRange>,
    pub summary: CutSummary,
}

impl CutPlan {
    /// Timeline ranges these cuts cover through `item` (merged; parts the item doesn't show
    /// are dropped).
    pub fn timeline_ranges(&self, item: &Item) -> Vec<TimeRange> {
        let src: Vec<TimeRange> = self.remove.iter().map(|r| r.range).collect();
        source_ranges_to_timeline(item, &src)
    }

    /// One ripple delete through `item`. `tracks`: the item's track and its linked partners'
    /// tracks to keep the rest of the sequence in place, or empty for every unlocked track.
    pub fn to_plan(&self, item: &Item, tracks: Vec<TrackId>) -> SmartPlan {
        let ranges = self.timeline_ranges(item);
        let mut plan = SmartPlan::new(if self.summary.fillers > 0 { "Cut silences and fillers" } else { "Cut silences" });
        if !ranges.is_empty() {
            plan.edits.push(SmartEdit::RippleDelete { ranges, tracks });
        }
        plan
    }
}

/// Lowercase with surrounding punctuation stripped ("Um," to "um"); inner apostrophes stay.
pub fn normalize_word(s: &str) -> String {
    s.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').trim_matches('\'').to_lowercase()
}

fn ends_with_comma(s: &str) -> bool {
    let t = s.trim_end();
    t.ends_with(',') || t.ends_with("...") || t.ends_with('-')
}

/// Which words are fillers: (first word index, word count, text) for each filler hit.
pub fn find_fillers(words: &[Word], opts: &CutOptions) -> Vec<(usize, usize, String)> {
    let norm: Vec<String> = words.iter().map(|w| normalize_word(&w.text)).collect();
    let split = |list: &[String]| -> Vec<Vec<String>> {
        let mut v: Vec<Vec<String>> = list.iter().map(|f| f.split_whitespace().map(normalize_word).collect()).filter(|p: &Vec<String>| !p.is_empty()).collect();
        // Longest phrases first so "you know" wins over a lone "you".
        v.sort_by(|a, b| b.len().cmp(&a.len()));
        v
    };
    let strong = split(&opts.fillers);
    let weak = split(&opts.weak_fillers);
    let matches = |i: usize, p: &[String]| i + p.len() <= norm.len() && p.iter().enumerate().all(|(k, w)| norm[i + k] == *w);
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        if let Some(p) = strong.iter().find(|p| matches(i, p)) {
            out.push((i, p.len(), p.join(" ")));
            i += p.len();
            continue;
        }
        if let Some(p) = weak.iter().find(|p| matches(i, p)) {
            let n = p.len();
            let last = i + n - 1;
            // No neighbour is no evidence: a weak filler at either end of the transcript needs
            // a comma or a pause on its other side ("So many people" isn't a filler).
            let gap_before = if i == 0 { Time::ZERO } else { words[i].start - words[i - 1].end };
            let gap_after = if last + 1 >= words.len() { Time::ZERO } else { words[last + 1].start - words[last].end };
            let comma = ends_with_comma(&words[last].text) || (i > 0 && ends_with_comma(&words[i - 1].text));
            let repeated = matches(last + 1, p) || (i >= n && matches(i - n, p));
            let isolated = gap_before >= opts.weak_pause || gap_after >= opts.weak_pause;
            if comma || repeated || isolated {
                out.push((i, n, p.join(" ")));
                i += n;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Plan the cuts. Deterministic and linear-ish in the number of words and silences
/// (an hour of speech plans in a few milliseconds).
pub fn plan_cuts(silences: &[TimeRange], words: &[Word], opts: &CutOptions) -> CutPlan {
    let mut words: Vec<Word> = words.iter().filter(|w| w.end >= w.start).cloned().collect();
    words.sort_by_key(|w| (w.start, w.end));
    let range = opts.range.unwrap_or_else(|| {
        let end = words.iter().map(|w| w.end).chain(silences.iter().map(|s| s.end)).max().unwrap_or(Time::ZERO);
        TimeRange::new(Time::ZERO, end)
    });
    if range.is_empty() {
        return CutPlan::default();
    }
    words.retain(|w| w.end > range.start && w.start < range.end);
    let pad = opts.padding.max(Time::ZERO);

    let filler_hits = if opts.cut_fillers { find_fillers(&words, opts) } else { Vec::new() };
    let mut is_filler = vec![false; words.len()];
    for (i, n, _) in &filler_hits {
        for k in *i..*i + *n {
            is_filler[k] = true;
        }
    }
    let kept: Vec<TimeRange> = words.iter().zip(&is_filler).filter(|(_, f)| !**f).map(|(w, _)| TimeRange::new(w.start, w.end)).collect();
    let kept_padded: Vec<TimeRange> = kept.iter().map(|r| TimeRange::new(r.start - pad, r.end + pad)).collect();

    // Silences: detected ones, or the gaps between words.
    let mut quiet: Vec<TimeRange> = normalize_ranges(silences);
    if quiet.is_empty() && opts.word_gaps_as_silence && !words.is_empty() {
        let spoken: Vec<TimeRange> = words.iter().map(|w| TimeRange::new(w.start, w.end)).collect();
        quiet = complement(&spoken, range);
    }
    quiet.retain(|r| r.duration() >= opts.min_silence);
    let quiet_clipped: Vec<TimeRange> = quiet.iter().filter_map(|r| r.intersect(range)).collect();

    // Silence cuts: each long silence minus the padded speech around it. Padding only applies
    // on sides that touch speech, so a clip's leading and trailing dead air goes entirely.
    let silence_cuts: Vec<TimeRange> = if opts.cut_silences { subtract(&quiet_clipped, &kept_padded) } else { Vec::new() };

    // Filler cuts: from the end of the kept word before to the start of the kept word after,
    // keeping padding, reaching at most `filler_reach` into sound that isn't silence.
    let mut filler_cuts: Vec<(TimeRange, String)> = Vec::new();
    let mut h = 0;
    while h < filler_hits.len() {
        // Merge runs of back-to-back fillers ("um, uh, like").
        let (i0, n0, _) = &filler_hits[h];
        let mut j_end = *i0 + *n0;
        let mut texts = vec![words[*i0..j_end].iter().map(|w| w.text.trim().to_string()).collect::<Vec<_>>().join(" ")];
        let mut hh = h + 1;
        while hh < filler_hits.len() && filler_hits[hh].0 == j_end {
            let (i, n, _) = &filler_hits[hh];
            texts.push(words[*i..*i + *n].iter().map(|w| w.text.trim().to_string()).collect::<Vec<_>>().join(" "));
            j_end = *i + *n;
            hh += 1;
        }
        let f_start = words[*i0].start;
        let f_end = words[j_end - 1].end;
        let prev_end = if *i0 > 0 { Some(words[*i0 - 1].end) } else { None };
        let next_start = words.get(j_end).map(|w| w.start);
        let lo = match prev_end {
            Some(p) => (p + pad).min(f_start).max(p).max(f_start - opts.filler_reach),
            None => range.start.max(f_start - opts.filler_reach),
        };
        let hi = match next_start {
            Some(n) => (n - pad).max(f_end).min(n).min(f_end + opts.filler_reach),
            None => range.end.min(f_end + opts.filler_reach),
        };
        if hi > lo {
            filler_cuts.push((TimeRange::new(lo, hi), texts.join(" ")));
        }
        h = hh;
    }
    let filler_ranges: Vec<TimeRange> = subtract(&filler_cuts.iter().map(|f| f.0).collect::<Vec<_>>(), &kept);

    // Union, then sweep away wordless scraps between cuts and cuts too small to matter.
    let mut all: Vec<TimeRange> = silence_cuts.clone();
    all.extend(filler_ranges.iter().copied());
    let mut merged = normalize_ranges(&all);
    let speech = normalize_ranges(&kept);
    let has_speech = |g: TimeRange| {
        let i = speech.partition_point(|k| k.end <= g.start);
        speech.get(i).is_some_and(|k| k.start < g.end)
    };
    let mut swept: Vec<TimeRange> = Vec::with_capacity(merged.len());
    for r in merged.drain(..) {
        if let Some(last) = swept.last_mut() {
            let gap = TimeRange::new(last.end, r.start);
            if gap.duration() < opts.min_keep && !has_speech(gap) {
                last.end = r.end;
                continue;
            }
        }
        swept.push(r);
    }
    swept.retain(|r| r.duration() >= opts.min_cut);
    let swept: Vec<TimeRange> = swept.iter().filter_map(|r| r.intersect(range)).collect();

    // Label each cut and count.
    let mut summary = CutSummary { original: range.duration(), ..Default::default() };
    let mut remove = Vec::with_capacity(swept.len());
    for r in &swept {
        let has_sil = silence_cuts.iter().any(|s| s.overlaps(*r));
        let fills: Vec<String> = filler_cuts.iter().filter(|(f, _)| f.overlaps(*r)).map(|(_, t)| t.clone()).collect();
        let reason = match (has_sil, !fills.is_empty()) {
            (true, true) => CutReason::Both,
            (false, true) => CutReason::Filler,
            _ => CutReason::Silence,
        };
        if has_sil {
            summary.silences += 1;
        }
        remove.push(Removal { range: *r, reason, fillers: fills });
    }
    for (i, n, text) in &filler_hits {
        let span = TimeRange::new(words[*i].start, words[*i + *n - 1].end.max(words[*i].start + Time(1)));
        if swept.iter().any(|r| r.overlaps(span)) {
            summary.fillers += 1;
            *summary.filler_counts.entry(text.clone()).or_default() += 1;
        }
    }
    summary.cuts = remove.len();
    summary.removed = total(&swept);
    summary.result = summary.original - summary.removed;
    let keep = complement(&swept, range);
    CutPlan { remove, keep, summary }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranges::tests::{media_item, r, s};
    use razor_core::Speed;

    fn w(text: &str, a: f64, b: f64) -> Word {
        Word { start: s(a), end: s(b), text: text.into() }
    }

    fn no_word_cut(plan: &CutPlan, words: &[Word], fillers: &[&str]) {
        for wd in words {
            if fillers.contains(&normalize_word(&wd.text).as_str()) {
                continue;
            }
            let span = TimeRange::new(wd.start, wd.end);
            for rm in &plan.remove {
                assert!(!rm.range.overlaps(span), "{:?} cuts into {:?}", rm.range, wd);
            }
        }
    }

    #[test]
    fn shortens_long_silences_with_padding() {
        let words = [w("hello", 0.0, 0.5), w("there", 0.6, 1.0), w("friend", 3.0, 3.5)];
        let sil = [r(1.0, 3.0), r(0.5, 0.6), r(3.5, 5.0)];
        let p = plan_cuts(&sil, &words, &CutOptions { range: Some(r(0.0, 5.0)), ..Default::default() });
        // 1.0..3.0 keeps 0.12 each side; the trailing 3.5..5.0 keeps 0.12 after "friend" only.
        // The 0.1 s gap is under min_silence and stays.
        let got: Vec<TimeRange> = p.remove.iter().map(|x| x.range).collect();
        assert_eq!(got, vec![r(1.12, 2.88), r(3.62, 5.0)]);
        assert_eq!(p.remove[0].reason, CutReason::Silence);
        assert_eq!(p.summary.silences, 2);
        assert_eq!(p.summary.original, s(5.0));
        assert_eq!(p.summary.cuts, 2);
        assert_eq!(p.summary.removed + p.summary.result, s(5.0));
        no_word_cut(&p, &words, &[]);
    }

    #[test]
    fn trailing_and_leading_dead_air_goes() {
        let words = [w("one", 2.0, 2.5), w("two", 2.6, 3.0)];
        let p = plan_cuts(&[], &words, &CutOptions { range: Some(r(0.0, 6.0)), ..Default::default() });
        assert_eq!(p.remove.iter().map(|x| x.range).collect::<Vec<_>>(), vec![r(0.0, 1.88), r(3.12, 6.0)]);
        assert_eq!(p.keep, vec![r(1.88, 3.12)]);
    }

    #[test]
    fn overlapping_silences_and_detector_slop() {
        // Silence detection overlaps the words a little and reports overlapping ranges.
        let words = [w("a", 0.0, 1.0), w("b", 2.0, 3.0), w("c", 4.5, 5.0)];
        let sil = [r(0.9, 2.1), r(1.5, 1.8), r(2.9, 4.6), r(3.5, 4.0)];
        let p = plan_cuts(&sil, &words, &CutOptions::default());
        let got: Vec<TimeRange> = p.remove.iter().map(|x| x.range).collect();
        assert_eq!(got, vec![r(1.12, 1.88), r(3.12, 4.38)]);
        no_word_cut(&p, &words, &[]);
    }

    #[test]
    fn cuts_strong_fillers_with_their_pauses() {
        let words = [w("So", 0.0, 0.3), w("I", 0.35, 0.45), w("um,", 0.6, 0.9), w("think", 1.0, 1.3), w("uh", 1.35, 1.5), w("yes.", 1.55, 1.9)];
        let p = plan_cuts(&[], &words, &CutOptions { range: Some(r(0.0, 1.9)), ..Default::default() });
        no_word_cut(&p, &words, &["um", "uh"]);
        // "um" goes from 0.57 (after "I" plus padding) to its own end at 0.9: only 0.1 s sits
        // before "think", so that side's padding shrinks rather than leave part of the "um".
        assert!(p.remove.iter().any(|x| x.range == r(0.57, 0.9)), "{:?}", p.remove);
        assert_eq!(p.summary.fillers, 2);
        assert_eq!(p.summary.filler_counts.get("um"), Some(&1));
        assert_eq!(p.summary.filler_counts.get("uh"), Some(&1));
        // "So" at the start runs straight into "I" (0.05 s): not a filler here.
        assert!(!p.summary.filler_counts.contains_key("so"));
        // The "uh" sits tight between words: the whole word still goes, nothing else does.
        assert!(p.remove.iter().any(|x| x.range == r(1.35, 1.5)), "{:?}", p.remove);
    }

    #[test]
    fn weak_fillers_need_a_pause_comma_or_repeat() {
        let words = [
            w("I", 0.0, 0.1),
            w("like", 0.15, 0.4),
            w("pizza.", 0.45, 0.9),
            w("It's,", 1.0, 1.2),
            w("like,", 1.25, 1.5),
            w("good.", 1.55, 1.9),
            w("You", 3.0, 3.1),
            w("know", 3.15, 3.4),
            w("what", 3.7, 3.9),
            w("like", 4.0, 4.2),
            w("like", 4.25, 4.5),
            w("that", 4.55, 4.9),
        ];
        let hits = find_fillers(&words, &CutOptions::default());
        let at: Vec<(usize, String)> = hits.iter().map(|h| (h.0, h.2.clone())).collect();
        assert_eq!(at, vec![(4, "like".into()), (6, "you know".into()), (9, "like".into()), (10, "like".into())]);
    }

    #[test]
    fn back_to_back_fillers_merge_into_one_cut() {
        let words = [w("well", 0.0, 0.4), w("um", 0.6, 0.8), w("uh", 0.85, 1.0), w("okay", 1.3, 1.7)];
        let p = plan_cuts(&[], &words, &CutOptions { range: Some(r(0.0, 1.7)), ..Default::default() });
        assert_eq!(p.remove.len(), 1);
        assert_eq!(p.remove[0].range, r(0.52, 1.18));
        assert_eq!(p.remove[0].fillers, vec!["um uh".to_string()]);
        assert_eq!(p.summary.fillers, 2);
    }

    #[test]
    fn fillers_off_and_silences_off() {
        let words = [w("a", 0.0, 0.3), w("um", 0.5, 0.7), w("b", 2.0, 2.3)];
        let only_sil = plan_cuts(&[], &words, &CutOptions { cut_fillers: false, ..Default::default() });
        assert_eq!(only_sil.summary.fillers, 0);
        assert_eq!(only_sil.remove.iter().map(|x| x.range).collect::<Vec<_>>(), vec![r(0.82, 1.88)]);
        let only_fill = plan_cuts(&[], &words, &CutOptions { cut_silences: false, ..Default::default() });
        assert_eq!(only_fill.summary.silences, 0);
        assert_eq!(only_fill.remove.len(), 1);
        assert_eq!(only_fill.remove[0].reason, CutReason::Filler);
        // The cut reaches at most 0.6 s past the filler into sound that wasn't cut as silence,
        // so it stops at 1.3, well before "b".
        assert_eq!(only_fill.remove[0].range, r(0.42, 1.3));
    }

    #[test]
    fn empty_and_tiny_inputs() {
        assert_eq!(plan_cuts(&[], &[], &CutOptions::default()), CutPlan::default());
        // A silence shorter than min_silence: nothing.
        let p = plan_cuts(&[r(1.0, 1.3)], &[w("a", 0.0, 1.0), w("b", 1.3, 2.0)], &CutOptions::default());
        assert!(p.remove.is_empty());
        assert_eq!(p.keep, vec![r(0.0, 2.0)]);
        // Silence only, no words: the whole range is silence.
        let p = plan_cuts(&[r(0.0, 10.0)], &[], &CutOptions { range: Some(r(2.0, 8.0)), ..Default::default() });
        assert_eq!(p.remove.len(), 1);
        assert_eq!(p.remove[0].range, r(2.0, 8.0));
        assert_eq!(p.summary.result, Time::ZERO);
    }

    #[test]
    fn sweeps_wordless_scraps() {
        // Two silences 0.2 s apart with no word between: one cut.
        let words = [w("a", 0.0, 1.0), w("b", 4.0, 5.0)];
        let p = plan_cuts(&[r(1.0, 2.0), r(2.2, 4.0)], &words, &CutOptions::default());
        assert_eq!(p.remove.iter().map(|x| x.range).collect::<Vec<_>>(), vec![r(1.12, 3.88)]);
    }

    #[test]
    fn maps_through_the_timeline_item() {
        let words = [w("a", 10.0, 11.0), w("b", 13.0, 14.0)];
        let p = plan_cuts(&[], &words, &CutOptions { range: Some(r(10.0, 14.0)), ..Default::default() });
        // Item shows source 10..14 at timeline 100..102 (double speed).
        let it = media_item(100.0, 2.0, 10.0, Speed { rate: 2.0, ..Speed::default() });
        let tl = p.timeline_ranges(&it);
        assert_eq!(tl, vec![r(100.56, 101.44)]);
        let plan = p.to_plan(&it, vec![]);
        assert_eq!(plan.edits.len(), 1);
    }

    #[test]
    fn an_hour_of_speech_is_fast() {
        // 3 words a second with a long pause every 10 s, plus an "um" every 7 s.
        let mut words = Vec::new();
        let mut sil = Vec::new();
        let mut t = 0.0;
        let mut n = 0;
        while t < 3600.0 {
            let text = if n % 21 == 20 { "um" } else { "word" };
            words.push(w(text, t, t + 0.25));
            t += 0.33;
            n += 1;
            if n % 30 == 0 {
                sil.push(r(t, t + 1.5));
                t += 1.5;
            }
        }
        let t0 = std::time::Instant::now();
        let p = plan_cuts(&sil, &words, &CutOptions::default());
        let took = t0.elapsed();
        eprintln!("silence, one hour: {took:?}");
        assert!(p.summary.silences > 300);
        assert!(p.summary.fillers > 400);
        assert!(took.as_secs_f64() < 2.0, "{took:?}");
        no_word_cut(&p, &words, &["um"]);
    }
}
