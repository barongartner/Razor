//! Premiere's frame holds.
//!
//! - Add Frame Hold: from the playhead to the end of the clip shows the frame at the playhead.
//!   The clip is cut there and the right part holds; nothing moves.
//! - Insert Frame Hold Segment: a two second hold of the frame at the playhead goes in at the
//!   playhead and everything after it moves along (`freeze_frame` in `timeline.rs`).

use super::common::{invalid, not_found};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::Time;
use crate::EditResult;

/// Length of Insert Frame Hold Segment, like Premiere's.
pub const FRAME_HOLD_SEGMENT: Time = Time(705_600_000 * 2);

impl Project {
    /// Add Frame Hold: the part of `item` from `at` to its end holds the frame shown at `at`.
    /// Linked clips (the sound) are left alone, as in Premiere. Returns the holding item (the
    /// right part of the cut, or the whole item when `at` is its first frame).
    pub fn add_frame_hold(&mut self, seq: SequenceId, item: ItemId, at: Time) -> EditResult<ItemId> {
        let s = self.seq(seq)?;
        let it = s.item(item).ok_or_else(|| not_found(item))?;
        if it.speed().is_none() {
            return Err(invalid("only video, audio and nested clips can hold a frame"));
        }
        if at < it.start || at >= it.end() {
            return Err(invalid("put the playhead over the clip to hold"));
        }
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(crate::EditError::Locked);
        }
        let frame = s.settings.rate.frame_duration();
        let src = it.frame_source_time(at - it.start, frame).ok_or_else(|| invalid("nothing to hold"))?.max(Time::ZERO);
        let target = if at > it.start {
            *self.split_items(seq, &[item], at)?.first().ok_or_else(|| invalid("couldn't cut the clip at the playhead"))?
        } else {
            item
        };
        let s = self.seq_mut(seq)?;
        let held = s.item_mut(target).ok_or_else(|| not_found(target))?;
        // The held part is on its own now: its sound keeps playing.
        if target != item {
            held.link = None;
        }
        if let ItemKind::Media { source_in, speed, .. } | ItemKind::Nested { source_in, speed, .. } = &mut held.kind {
            *source_in = src;
            *speed = Speed { rate: 0.0, ..Speed::default() };
        }
        Ok(target)
    }

    /// Insert Frame Hold Segment: a `FRAME_HOLD_SEGMENT` hold of the frame at `at` goes in at
    /// `at`, and later material on this and sync-locked tracks moves along.
    pub fn insert_frame_hold_segment(&mut self, seq: SequenceId, item: ItemId, at: Time) -> EditResult<ItemId> {
        let rate = self.seq(seq)?.settings.rate;
        self.freeze_frame(seq, item, at, FRAME_HOLD_SEGMENT.round_frame(rate))
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::*;

    /// A 20 s clip with its sound on V1/A1 at 0. Returns (project, seq, video item, audio item).
    fn setup() -> (Project, SequenceId, ItemId, ItemId) {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let ids = p.add_clip(seq, m, None, Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        (p, seq, ids[0], ids[1])
    }

    #[test]
    fn add_frame_hold_holds_the_rest_of_the_clip() {
        let (mut p, seq, id, snd) = setup();
        let at = secs(4.0);
        let held = p.add_frame_hold(seq, id, at).unwrap();
        assert_valid(&p);
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.video_tracks[0].items.len(), 2);
        let h = s.item(held).unwrap();
        assert_eq!((h.start, h.end()), (at, secs(20.0)));
        assert_eq!(h.speed().unwrap().rate, 0.0);
        assert_eq!(h.source_in(), Some(at));
        assert!(h.link.is_none());
        // The left part still plays, the sound is untouched, nothing moved.
        assert_eq!(s.item(id).unwrap().speed().unwrap().rate, 1.0);
        assert_eq!(s.audio_tracks[0].items.len(), 1);
        assert_eq!(s.item(snd).unwrap().duration, secs(20.0));
        assert_eq!(s.duration(), secs(20.0));
    }

    #[test]
    fn hold_on_the_first_frame_holds_the_whole_clip() {
        let (mut p, seq, id, _) = setup();
        let held = p.add_frame_hold(seq, id, Time::ZERO).unwrap();
        assert_eq!(held, id);
        assert_eq!(p.sequence(seq).unwrap().item(id).unwrap().speed().unwrap().rate, 0.0);
    }

    #[test]
    fn insert_hold_segment_pushes_the_rest() {
        let (mut p, seq, id, _) = setup();
        let at = secs(4.0);
        let held = p.insert_frame_hold_segment(seq, id, at).unwrap();
        assert_valid(&p);
        let s = p.sequence(seq).unwrap();
        let h = s.item(held).unwrap();
        assert_eq!((h.start, h.duration), (at, secs(2.0)));
        assert_eq!(h.speed().unwrap().rate, 0.0);
        assert_eq!(s.duration(), secs(22.0));
    }

    #[test]
    fn hold_needs_the_playhead_on_the_clip() {
        let (mut p, seq, id, _) = setup();
        assert!(p.add_frame_hold(seq, id, secs(21.0)).is_err());
    }
}
