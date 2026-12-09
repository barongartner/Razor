//! IntelliCut-style cleanup: close the gaps in a sequence, split clips where the picture cuts
//! (a rendered video back into its shots), and trim each shot's head and tail to the speech
//! inside it.

use crate::ranges::{complement, normalize_ranges, source_range_to_timeline, source_to_timeline};
use razor_core::ops::smart::{ItemTrim, SmartEdit, SmartPlan};
use razor_core::{Item, ItemId, Sequence, Time, TimeRange, TrackId, Word};
use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}
fn d_min_gap() -> Time {
    Time::from_millis(1)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GapOptions {
    /// Tracks that must all be empty for a gap to count, and the tracks the ripple moves.
    /// Empty = every track (nothing gets cut, everything stays in sync).
    #[serde(default)]
    pub tracks: Vec<TrackId>,
    /// Gaps shorter than this stay.
    #[serde(default = "d_min_gap")]
    pub min_gap: Time,
    /// Also remove empty time before the first clip.
    #[serde(default = "yes")]
    pub leading: bool,
}

impl Default for GapOptions {
    fn default() -> Self {
        GapOptions { tracks: Vec::new(), min_gap: d_min_gap(), leading: true }
    }
}

/// Timeline ranges where none of the chosen tracks has anything.
pub fn find_gaps(seq: &Sequence, opts: &GapOptions) -> Vec<TimeRange> {
    let used: Vec<TimeRange> = seq
        .tracks()
        .filter(|t| opts.tracks.is_empty() || opts.tracks.contains(&t.id))
        .flat_map(|t| t.items.iter().map(|i| i.range()))
        .collect();
    let used = normalize_ranges(&used);
    let Some(end) = used.last().map(|r| r.end) else { return Vec::new() };
    complement(&used, TimeRange::new(Time::ZERO, end))
        .into_iter()
        .filter(|g| g.duration() >= opts.min_gap && (opts.leading || g.start > Time::ZERO))
        .collect()
}

/// Ripple the gaps out.
pub fn remove_gaps_plan(seq: &Sequence, opts: &GapOptions) -> SmartPlan {
    let gaps = find_gaps(seq, opts);
    let mut plan = SmartPlan::new("Remove gaps");
    if !gaps.is_empty() {
        plan.edits.push(SmartEdit::RippleDelete { ranges: gaps, tracks: opts.tracks.clone() });
    }
    plan
}

/// Timeline times to split `item` at, from scene cut times in its source. Keeps cuts at least
/// `min_shot` from the item's ends and from each other.
pub fn scene_splits(item: &Item, scenes: &[Time], min_shot: Time) -> Vec<Time> {
    let mut out: Vec<Time> = Vec::new();
    let mut ts: Vec<Time> = scenes.iter().filter_map(|s| source_to_timeline(item, *s)).collect();
    ts.sort();
    let mut last = item.start;
    for t in ts {
        if t - last >= min_shot && item.end() - t >= min_shot {
            out.push(t);
            last = t;
        }
    }
    out
}

/// Split `item` (and its linked partners) at its scene cuts.
pub fn scene_split_plan(item: &Item, scenes: &[Time], min_shot: Time) -> SmartPlan {
    let times = scene_splits(item, scenes, min_shot);
    let mut plan = SmartPlan::new("Split at scene cuts");
    if !times.is_empty() {
        plan.edits.push(SmartEdit::Split { items: vec![item.id], times, linked: true });
    }
    plan
}

fn d_pad() -> Time {
    Time::from_millis(250)
}
fn d_min_trim() -> Time {
    Time::from_millis(100)
}
fn d_min_keep() -> Time {
    Time::from_millis(500)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeechTrimOptions {
    /// Air kept before the first word and after the last.
    #[serde(default = "d_pad")]
    pub padding: Time,
    /// Trims smaller than this aren't made.
    #[serde(default = "d_min_trim")]
    pub min_trim: Time,
    /// Shots would never get shorter than this.
    #[serde(default = "d_min_keep")]
    pub min_keep: Time,
    /// Delete shots with no speech in them.
    #[serde(default)]
    pub remove_silent: bool,
    /// Close the space the trims leave on each clip's track.
    #[serde(default = "yes")]
    pub ripple: bool,
}

impl Default for SpeechTrimOptions {
    fn default() -> Self {
        SpeechTrimOptions { padding: d_pad(), min_trim: d_min_trim(), min_keep: d_min_keep(), remove_silent: false, ripple: true }
    }
}

/// Trims per item, plus the items with no words at all. `items` pairs each clip with the
/// transcript of its media (source time).
pub fn speech_trims(items: &[(&Item, &[Word])], opts: &SpeechTrimOptions) -> (Vec<ItemTrim>, Vec<ItemId>) {
    let mut trims = Vec::new();
    let mut silent = Vec::new();
    // The plan trims linked partners along with each item, so a shot handed over as both its
    // picture clip and its sound clip gets one trim, not one per clip (which cut twice as much
    // and ate the first and last words).
    let mut seen_links = Vec::new();
    let mut seen_items = Vec::new();
    for (it, words) in items {
        if seen_items.contains(&it.id) {
            continue;
        }
        seen_items.push(it.id);
        if let Some(l) = it.link {
            if seen_links.contains(&l) {
                continue;
            }
            seen_links.push(l);
        }
        let shown = |w: &Word| source_range_to_timeline(it, TimeRange::new(w.start, w.end.max(w.start + Time(1)))).is_some();
        let visible: Vec<&Word> = words.iter().filter(|w| shown(w)).collect();
        let (Some(first), Some(last)) = (visible.iter().map(|w| w.start).min(), visible.iter().map(|w| w.end).max()) else {
            silent.push(it.id);
            continue;
        };
        let Some(tl) = source_range_to_timeline(it, TimeRange::new(first - opts.padding, last + opts.padding)) else {
            continue;
        };
        let mut head = (tl.start - it.start).max(Time::ZERO);
        let mut tail = (tl.end - it.end()).min(Time::ZERO);
        if head < opts.min_trim {
            head = Time::ZERO;
        }
        if -tail < opts.min_trim {
            tail = Time::ZERO;
        }
        if it.duration - head + tail < opts.min_keep || (head == Time::ZERO && tail == Time::ZERO) {
            continue;
        }
        trims.push(ItemTrim { item: it.id, head, tail });
    }
    (trims, silent)
}

/// Trim every shot to its speech (and optionally drop the silent ones).
pub fn trim_to_speech_plan(items: &[(&Item, &[Word])], opts: &SpeechTrimOptions) -> SmartPlan {
    let (trims, silent) = speech_trims(items, opts);
    let mut plan = SmartPlan::new("Trim to speech");
    if !trims.is_empty() {
        plan.edits.push(SmartEdit::Trim { trims, ripple: opts.ripple, linked: true });
    }
    if opts.remove_silent && !silent.is_empty() {
        plan.edits.push(SmartEdit::Remove { items: silent, ripple: opts.ripple, linked: true });
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranges::tests::{media_item, r, s};
    use crate::testutil::*;
    use razor_core::Speed;
    use razor_core::ops::PlaceMode;

    #[test]
    fn finds_and_removes_gaps_in_sync() {
        let (mut p, seq, v1, a1) = project();
        let m = add_media(&mut p, 60.0, true, true);
        for (src, at) in [(0.0, 1.0), (10.0, 4.0), (20.0, 8.0)] {
            p.add_clip(seq, m, Some(r(src, src + 2.0)), s(at), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        }
        let gaps = find_gaps(p.sequence(seq).unwrap(), &GapOptions::default());
        assert_eq!(gaps, vec![r(0.0, 1.0), r(3.0, 4.0), r(6.0, 8.0)]);
        let no_lead = find_gaps(p.sequence(seq).unwrap(), &GapOptions { leading: false, ..Default::default() });
        assert_eq!(no_lead.len(), 2);
        let plan = remove_gaps_plan(p.sequence(seq).unwrap(), &GapOptions::default());
        let rep = apply(&mut p, seq, &plan);
        assert_eq!(rep.removed, s(4.0));
        let sq = p.sequence(seq).unwrap();
        assert_eq!(sq.duration(), s(6.0));
        for t in [&sq.video_tracks[0], &sq.audio_tracks[0]] {
            let starts: Vec<Time> = t.items.iter().map(|i| i.start).collect();
            assert_eq!(starts, vec![s(0.0), s(2.0), s(4.0)]);
        }
        assert!(find_gaps(sq, &GapOptions::default()).is_empty());
    }

    #[test]
    fn music_under_the_gaps() {
        let (mut p, seq, v1, a1) = project();
        let m = add_media(&mut p, 60.0, true, true);
        let song = add_media(&mut p, 60.0, false, true);
        let a2 = p.sequence(seq).unwrap().audio_tracks[1].id;
        p.add_clip(seq, m, Some(r(0.0, 2.0)), s(0.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, m, Some(r(5.0, 7.0)), s(5.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, song, None, s(0.0), None, Some(a2), PlaceMode::Overwrite).unwrap();
        // The song covers everything, so the whole sequence has no gap.
        assert!(find_gaps(p.sequence(seq).unwrap(), &GapOptions::default()).is_empty());
        // Just the dialogue tracks: the gap closes there and the song stays put.
        let opts = GapOptions { tracks: vec![v1, a1], ..Default::default() };
        let plan = remove_gaps_plan(p.sequence(seq).unwrap(), &opts);
        apply(&mut p, seq, &plan);
        let sq = p.sequence(seq).unwrap();
        assert_eq!(sq.video_tracks[0].items[1].start, s(2.0));
        assert_eq!(sq.audio_tracks[1].items[0].duration, s(60.0));
    }

    #[test]
    fn splits_at_scene_cuts() {
        let (mut p, seq, v1, a1) = project();
        let m = add_media(&mut p, 60.0, true, true);
        let ids = p.add_clip(seq, m, Some(r(10.0, 20.0)), s(0.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let it = p.sequence(seq).unwrap().item(ids[0]).unwrap().clone();
        let scenes = [s(9.0), s(12.0), s(12.1), s(15.0), s(19.95)];
        assert_eq!(scene_splits(&it, &scenes, s(0.5)), vec![s(2.0), s(5.0)]);
        let plan = scene_split_plan(&it, &scenes, s(0.5));
        let rep = apply(&mut p, seq, &plan);
        assert_eq!(rep.created.len(), 4);
        let sq = p.sequence(seq).unwrap();
        assert_eq!(sq.video_tracks[0].items.len(), 3);
        assert_eq!(sq.audio_tracks[0].items.len(), 3);
        assert_eq!(sq.video_tracks[0].items[2].source_in(), Some(s(15.0)));
        assert!(scene_split_plan(&it, &[], s(0.5)).is_empty());
    }

    #[test]
    fn trims_heads_and_tails_to_speech() {
        let (mut p, seq, v1, a1) = project();
        let m = add_media(&mut p, 60.0, true, true);
        let a = p.add_clip(seq, m, Some(r(0.0, 10.0)), s(0.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let b = p.add_clip(seq, m, Some(r(30.0, 34.0)), s(10.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let words = vec![
            Word { start: s(2.0), end: s(3.0), text: "hello".into() },
            Word { start: s(6.0), end: s(7.5), text: "there".into() },
        ];
        let sq = p.sequence(seq).unwrap();
        let (ia, ib) = (sq.item(a[0]).unwrap().clone(), sq.item(b[0]).unwrap().clone());
        let items: Vec<(&Item, &[Word])> = vec![(&ia, &words[..]), (&ib, &words[..])];
        let (trims, silent) = speech_trims(&items, &SpeechTrimOptions::default());
        assert_eq!(trims, vec![ItemTrim { item: a[0], head: s(1.75), tail: s(-2.25) }]);
        assert_eq!(silent, vec![b[0]]);
        let plan = trim_to_speech_plan(&items, &SpeechTrimOptions { remove_silent: true, ..Default::default() });
        apply(&mut p, seq, &plan);
        let sq = p.sequence(seq).unwrap();
        for t in [&sq.video_tracks[0], &sq.audio_tracks[0]] {
            assert_eq!(t.items.len(), 1);
            assert_eq!(t.items[0].start, s(0.0));
            assert_eq!(t.items[0].duration, s(6.0));
            assert_eq!(t.items[0].source_in(), Some(s(1.75)));
        }
    }

    #[test]
    fn speech_trims_through_speed_and_limits() {
        let words = vec![Word { start: s(2.0), end: s(3.0), text: "a".into() }, Word { start: s(6.0), end: s(7.5), text: "b".into() }];
        let fast = media_item(0.0, 5.0, 0.0, Speed { rate: 2.0, ..Speed::default() });
        let (trims, _) = speech_trims(&[(&fast, &words[..])], &SpeechTrimOptions::default());
        assert_eq!(trims, vec![ItemTrim { item: fast.id, head: s(0.875), tail: s(-1.125) }]);
        // Speech fills the clip: nothing to trim.
        let tight = media_item(0.0, 5.5, 1.9, Speed::default());
        let (trims, silent) = speech_trims(&[(&tight, &words[..])], &SpeechTrimOptions::default());
        assert!(trims.is_empty() && silent.is_empty());
        // Would leave less than min_keep: skipped.
        let tiny = vec![Word { start: s(5.0), end: s(5.05), text: "a".into() }];
        let it = media_item(0.0, 10.0, 0.0, Speed::default());
        let (trims, _) = speech_trims(&[(&it, &tiny[..])], &SpeechTrimOptions { padding: Time::ZERO, ..Default::default() });
        assert!(trims.is_empty());
    }
}
