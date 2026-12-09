//! Text-based editing: cut the timeline by deleting words from a transcript, or by a list of
//! source ranges (silences, filler words). Each range is found in every clip of that media on
//! the timeline, at whatever speed it plays, snapped to frames, and ripple-deleted on the clip's
//! own track and its linked tracks (or on every sync-locked track). Cuts run latest first so
//! earlier ones never move. Captions and sequence markers are cut the same way.

use super::captions::speech_items;
use super::common::*;
use super::speed::local_ranges_for_source;
use super::timeline::{clear_on_track_linked, shift_from, Relink};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::EditResult;
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// Which tracks a text edit cuts.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RippleScope {
    /// The clip's own track and the tracks of the clips linked to it. Music and B-roll on other
    /// tracks don't move.
    #[default]
    Linked,
    /// Also every sync-locked track, so everything stays in sync (music gets cut too).
    SyncLocked,
}

/// Filler words `filler_word_ranges` looks for (compared without punctuation or case).
pub const FILLER_WORDS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "mm", "mhm"];

fn bare(w: &str) -> String {
    w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

/// Index ranges of filler words, with runs of them merged.
pub fn filler_word_ranges(words: &[Word]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (i, w) in words.iter().enumerate() {
        if !FILLER_WORDS.contains(&bare(&w.text).as_str()) {
            continue;
        }
        match out.last_mut() {
            Some(r) if r.end == i => r.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

/// Sort and merge overlapping or touching ranges; empty ones go.
pub fn merge_ranges(mut r: Vec<TimeRange>) -> Vec<TimeRange> {
    r.retain(|x| !x.is_empty());
    r.sort_by_key(|x| x.start);
    let mut out: Vec<TimeRange> = Vec::with_capacity(r.len());
    for x in r {
        match out.last_mut() {
            Some(l) if x.start <= l.end => l.end = l.end.max(x.end),
            _ => out.push(x),
        }
    }
    out
}

/// Source ranges for deleting word index ranges. Each runs from its first word's start to the
/// start of the next word kept, so the pause after the deleted words goes too and the pause
/// before them is what's left between the words either side.
pub fn word_ranges_to_source(words: &[Word], ranges: &[Range<usize>]) -> EditResult<Vec<TimeRange>> {
    let mut out = Vec::new();
    for r in ranges {
        if r.start >= r.end || r.end > words.len() {
            return Err(invalid(format!("word range {}..{} is outside the transcript ({} words)", r.start, r.end, words.len())));
        }
        let start = words[r.start].start;
        let end = if r.end < words.len() { words[r.end].start } else { words[r.end - 1].end };
        out.push(TimeRange::new(start, end.max(start)));
    }
    Ok(merge_ranges(out))
}

/// Silences between words at least `min_gap` long, as source ranges. With `media_len`, the
/// silence before the first word and after the last count too.
pub fn pauses_between_words(words: &[Word], min_gap: Time, media_len: Option<Time>) -> Vec<TimeRange> {
    let mut out = Vec::new();
    let Some(first) = words.first() else {
        return media_len.map(|l| vec![TimeRange::new(Time::ZERO, l)]).unwrap_or_default();
    };
    if media_len.is_some() && first.start >= min_gap {
        out.push(TimeRange::new(Time::ZERO, first.start));
    }
    for w in words.windows(2) {
        if w[1].start - w[0].end >= min_gap {
            out.push(TimeRange::new(w[0].end, w[1].start));
        }
    }
    let last = &words[words.len() - 1];
    if let Some(l) = media_len {
        if l - last.end >= min_gap {
            out.push(TimeRange::new(last.end, l));
        }
    }
    out
}

/// A timeline range to ripple-delete and the tracks it applies to.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TimelineCut {
    pub range: TimeRange,
    pub tracks: Vec<TrackId>,
}

impl Project {
    /// Where source ranges of `media` play on the timeline, snapped to frames, with the tracks a
    /// ripple there has to cut. Overlapping cuts are merged. Clips on locked tracks are skipped.
    pub fn timeline_cuts(&self, seq: SequenceId, media: MediaId, src: &[TimeRange], scope: RippleScope) -> EditResult<Vec<TimelineCut>> {
        let s = self.seq(seq)?;
        let rate = s.settings.rate;
        let sync: Vec<TrackId> = s.tracks().filter(|t| t.sync_lock && !t.locked).map(|t| t.id).collect();
        let mut cuts: Vec<TimelineCut> = Vec::new();
        for it in speech_items(s, media) {
            if s.track_of(it.id).map(|t| t.locked).unwrap_or(true) {
                continue;
            }
            let mut tracks: Vec<TrackId> = self
                .expand_linked(seq, &[it.id])
                .iter()
                .filter_map(|id| s.track_of(*id))
                .filter(|t| !t.locked)
                .map(|t| t.id)
                .collect();
            if scope == RippleScope::SyncLocked {
                tracks.extend(&sync);
            }
            tracks.sort();
            tracks.dedup();
            for r in src {
                for lr in local_ranges_for_source(it, *r) {
                    let a = (it.start + lr.start).round_frame(rate).max(it.start);
                    let b = (it.start + lr.end).round_frame(rate).min(it.end());
                    if b > a {
                        cuts.push(TimelineCut { range: TimeRange::new(a, b), tracks: tracks.clone() });
                    }
                }
            }
        }
        cuts.sort_by_key(|c| c.range.start);
        let mut out: Vec<TimelineCut> = Vec::with_capacity(cuts.len());
        for c in cuts {
            match out.last_mut() {
                Some(l) if c.range.start <= l.range.end => {
                    l.range.end = l.range.end.max(c.range.end);
                    l.tracks.extend(c.tracks);
                    l.tracks.sort();
                    l.tracks.dedup();
                }
                _ => out.push(c),
            }
        }
        Ok(out)
    }

    /// Ripple-delete source ranges of `media` (silences, filler, anything) wherever they play.
    /// `padding` keeps that much of each range at both ends (a breath around speech). Returns
    /// the timeline ranges removed, in timeline order, as they were before the cut.
    pub fn remove_ranges(&mut self, seq: SequenceId, media: MediaId, ranges: &[TimeRange], padding: Time, scope: RippleScope) -> EditResult<Vec<TimeRange>> {
        let shrunk: Vec<TimeRange> = ranges.iter().map(|r| TimeRange::new(r.start + padding, r.end - padding)).collect();
        let src = merge_ranges(shrunk);
        let cuts = self.timeline_cuts(seq, media, &src, scope)?;
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        for c in cuts.iter().rev() {
            let (mut em, mut sm) = (Relink::new(), Relink::new());
            let d = c.range.duration();
            for t in s.tracks_mut() {
                if t.locked || !c.tracks.contains(&t.id) {
                    continue;
                }
                clear_on_track_linked(t, c.range, ids, &mut em, &mut sm);
                shift_from(t, c.range.end, -d);
                tidy_transitions(t);
            }
            delete_extras(s, c.range);
        }
        Ok(cuts.into_iter().map(|c| c.range).collect())
    }

    /// Delete words from a clip's transcript (`words` in `media` source time, `ranges` as word
    /// index ranges) and ripple the timeline to match. Returns the timeline ranges removed.
    pub fn delete_words(&mut self, seq: SequenceId, media: MediaId, words: &[Word], ranges: &[Range<usize>], scope: RippleScope) -> EditResult<Vec<TimeRange>> {
        let src = word_ranges_to_source(words, ranges)?;
        self.remove_ranges(seq, media, &src, Time::ZERO, scope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{CueRules, PlaceMode};
    use crate::testutil::*;

    fn w(s: f64, e: f64, t: &str) -> Word {
        Word { start: secs(s), end: secs(e), text: t.into() }
    }

    fn talk() -> Vec<Word> {
        vec![
            w(1.0, 1.4, "So"),
            w(1.5, 1.8, "um,"),
            w(2.0, 2.4, "today"),
            w(2.5, 2.8, "we"),
            w(2.9, 3.3, "cut."),
            w(6.0, 6.4, "Uh"),
            w(6.5, 7.0, "right."),
        ]
    }

    #[test]
    fn helpers() {
        let ws = talk();
        assert_eq!(filler_word_ranges(&ws), vec![1..2, 5..6]);
        let src = word_ranges_to_source(&ws, &[1..2, 5..6]).unwrap();
        assert_eq!(src, vec![TimeRange::new(secs(1.5), secs(2.0)), TimeRange::new(secs(6.0), secs(6.5))]);
        assert!(word_ranges_to_source(&ws, &[3..9]).is_err());
        let p = pauses_between_words(&ws, secs(1.0), Some(secs(10.0)));
        assert_eq!(p, vec![TimeRange::new(secs(0.0), secs(1.0)), TimeRange::new(secs(3.3), secs(6.0)), TimeRange::new(secs(7.0), secs(10.0))]);
        assert_eq!(merge_ranges(vec![TimeRange::new(secs(2.0), secs(3.0)), TimeRange::new(secs(0.0), secs(2.0))]), vec![TimeRange::new(secs(0.0), secs(3.0))]);
    }

    #[test]
    fn delete_words_ripples_linked_tracks() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let music = add_media(&mut p, "music", 60.0, false, 1);
        p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(10.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, music, Some(TimeRange::new(secs(0.0), secs(12.0))), Time::ZERO, None, Some(a[1]), PlaceMode::Overwrite).unwrap();
        let ws = talk();
        let ct = p.captions_from_transcripts(seq, &[(m, &ws)], &CueRules::default(), "Auto").unwrap();
        let cut = p.delete_words(seq, m, &ws, &filler_word_ranges(&ws), RippleScope::Linked).unwrap();
        assert_eq!(cut, vec![TimeRange::new(secs(1.5), secs(2.0)), TimeRange::new(secs(6.0), secs(6.5))]);
        // Picture and its sound lost 1 s and stay in sync; the music didn't move.
        assert_eq!(layout(&p, seq, v[0]), layout(&p, seq, a[0]));
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 1.5), (1.5, 4.0), (5.5, 3.5)]);
        assert_eq!(layout(&p, seq, a[1]), vec![(0.0, 12.0)]);
        // The words after the first cut play 0.5 s earlier.
        let it = p.sequence(seq).unwrap().video_tracks[0].items[1].clone();
        assert_eq!(it.source_time(Time::ZERO), Some(secs(2.0)));
        // The captions lost the fillers too.
        let all: String = p.caption_track(seq, ct).unwrap().cues.iter().map(|c| c.text.replace('\n', " ") + " ").collect();
        assert!(!all.contains("um,") && !all.contains("Uh"), "{all}");
        assert!(all.contains("today"));
        assert_valid(&p);
    }

    #[test]
    fn sync_locked_scope_cuts_everything() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let music = add_media(&mut p, "music", 60.0, false, 1);
        p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(10.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, music, Some(TimeRange::new(secs(0.0), secs(12.0))), Time::ZERO, None, Some(a[1]), PlaceMode::Overwrite).unwrap();
        p.remove_ranges(seq, m, &[TimeRange::new(secs(3.0), secs(6.0))], secs(0.5), RippleScope::SyncLocked).unwrap();
        // 3.5..5.5 went from every track.
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 3.5), (3.5, 4.5)]);
        assert_eq!(layout(&p, seq, a[1]), vec![(0.0, 3.5), (3.5, 6.5)]);
        assert_valid(&p);
    }

    #[test]
    fn respects_speed_and_repeats() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        // The same file twice: source 0..10 at 2x (5 s long), then source 0..4 at normal speed.
        let first = p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(10.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        for id in &first {
            p.set_speed(seq, *id, 2.0, false, false).unwrap();
        }
        p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(4.0))), secs(5.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        // Source 2..3 plays at 1..1.5 and again at 7..8.
        let cut = p.remove_ranges(seq, m, &[TimeRange::new(secs(2.0), secs(3.0))], Time::ZERO, RippleScope::Linked).unwrap();
        assert_eq!(cut, vec![TimeRange::new(secs(1.0), secs(1.5)), TimeRange::new(secs(7.0), secs(8.0))]);
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 1.0), (1.0, 3.5), (4.5, 2.0), (6.5, 1.0)]);
        assert_eq!(layout(&p, seq, v[0]), layout(&p, seq, a[0]));
        assert_valid(&p);
    }
}
