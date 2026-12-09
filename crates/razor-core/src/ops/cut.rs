//! Cut page edits: the quick ones a stripped-down cutting page needs on top of the three-point
//! edits. Smart insert (at the cut nearest the playhead), ripple overwrite (the clip under the
//! playhead becomes the source and everything after moves by the difference), place on top (on
//! the first free track above), close up (a punched-in copy of the shot on the track above) and
//! swapping two clips on a track.
//!
//! Each one is built from the general ops (`place_items`, `remove_items`, `insert_gap`,
//! `ripple_delete_range`, `copy_items`, `paste_items`), so it keeps links, sync locks and
//! transitions the same way they do.

use super::common::*;
use super::items::Clipboard;
use super::edit3pt::{plan_three_point, EditPlan, FourPoint, SourceMarks};
use super::timeline::{locate, move_head, PlaceMode, MIN_DURATION};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::value::Value;
use crate::{EditError, EditResult};

/// What a cut page edit did: the new items and the sequence range they cover (the playhead
/// goes to `range.end` afterwards, ready for the next shot).
#[derive(Clone, Debug, PartialEq)]
pub struct CutEdit {
    pub items: Vec<ItemId>,
    pub range: TimeRange,
}

impl Project {
    /// Edit points on one track, or every track with `None`: zero plus every item start and
    /// end, sorted, without repeats.
    pub fn cut_points(&self, seq: SequenceId, track: Option<TrackId>) -> EditResult<Vec<Time>> {
        let s = self.seq(seq)?;
        let mut v = vec![Time::ZERO];
        for t in s.tracks().filter(|t| track.map(|id| id == t.id).unwrap_or(true)) {
            for it in &t.items {
                v.push(it.start);
                v.push(it.end());
            }
        }
        v.sort_unstable();
        v.dedup();
        Ok(v)
    }

    /// The edit point nearest `t` (on `track`, or every track). A tie goes to the earlier one.
    pub fn nearest_cut(&self, seq: SequenceId, t: Time, track: Option<TrackId>) -> EditResult<Time> {
        let pts = self.cut_points(seq, track)?;
        Ok(pts.into_iter().min_by_key(|p| ((*p - t).abs(), *p)).unwrap_or(Time::ZERO))
    }

    /// Smart insert: the source goes in at the edit point nearest the playhead on the video
    /// target track, never in the middle of a shot, and everything after it moves later.
    pub fn smart_insert_edit(&mut self, seq: SequenceId, src: &SourceMarks, playhead: Time) -> EditResult<CutEdit> {
        let (vt, ats) = self.edit_targets(seq)?;
        let track = vt.or_else(|| ats.first().copied());
        let at = self.nearest_cut(seq, playhead, track)?;
        let plan = self.cut_plan(seq, src, at)?;
        let items = self.edit_with_plan(seq, src, &plan, PlaceMode::Insert)?;
        Ok(CutEdit { items, range: plan.sequence })
    }

    /// Ripple overwrite: the clip under the playhead on the video target track (with its
    /// linked sound) is replaced by the source, which starts where that clip started. When the
    /// new shot is longer or shorter, the rest of the sequence moves to fit (on the clip's
    /// tracks and every sync-locked track), so nothing is covered and no gap is left.
    pub fn ripple_overwrite_edit(&mut self, seq: SequenceId, src: &SourceMarks, playhead: Time) -> EditResult<CutEdit> {
        let (vt, ats) = self.edit_targets(seq)?;
        let track = vt.or_else(|| ats.first().copied()).ok_or_else(|| invalid("no track to edit on"))?;
        let (old, group) = {
            let s = self.seq(seq)?;
            let t = s.track(track).ok_or_else(|| not_found(track))?;
            let i = t.item_at(playhead).ok_or_else(|| invalid("no clip under the playhead to replace"))?;
            let it = &t.items[i];
            (it.range(), self.expand_linked(seq, &[it.id]))
        };
        let plan = self.cut_plan(seq, src, old.start)?;
        let tracks = self.group_tracks(seq, &group)?;
        self.remove_items(seq, &group, false)?;
        let d = plan.sequence.duration() - old.duration();
        if d > Time::ZERO {
            self.insert_gap(seq, old.end, d, &tracks)?;
        } else if d < Time::ZERO {
            self.ripple_delete_range(seq, TimeRange::new(old.end + d, old.end), &tracks)?;
        }
        let items = self.edit_with_plan(seq, src, &plan, PlaceMode::Overwrite)?;
        Ok(CutEdit { items, range: plan.sequence })
    }

    /// Place on top: the source goes in at the playhead on the first video track above
    /// everything already there for its length (and its sound on the first free audio track
    /// below), adding tracks when the sequence runs out. Nothing underneath changes.
    pub fn place_on_top_edit(&mut self, seq: SequenceId, src: &SourceMarks, playhead: Time) -> EditResult<CutEdit> {
        let plan = self.cut_plan(seq, src, playhead)?;
        let (v, a) = self.source_parts(seq, src, &plan)?;
        let r = plan.sequence;
        // One part at a time, so each audio stream finds the track below the last one placed.
        let mut items = Vec::new();
        if let Some(vi) = v {
            let t = self.free_track_above(seq, TrackKind::Video, r)?;
            items.push(self.place_item(seq, t, vi, PlaceMode::Overwrite)?);
        }
        for ai in a {
            let t = self.free_track_above(seq, TrackKind::Audio, r)?;
            items.push(self.place_item(seq, t, ai, PlaceMode::Overwrite)?);
        }
        Ok(CutEdit { items, range: r })
    }

    /// Close up: a copy of the shot under `at` (the topmost visible video clip there) goes on
    /// the track above, punched in to `scale` percent. It covers `range` when given (clamped
    /// to the shot), otherwise from `at` to the end of the shot. Sound isn't copied. Returns
    /// the new clip.
    pub fn close_up(&mut self, seq: SequenceId, at: Time, range: Option<TimeRange>, scale: f64) -> EditResult<ItemId> {
        if !(scale > 0.0 && scale.is_finite()) {
            return Err(invalid("close up needs a positive scale"));
        }
        let (item, ti) = {
            let s = self.seq(seq)?;
            s.video_tracks
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, t)| !t.hidden)
                .find_map(|(ti, t)| t.item_at(at).map(|i| &t.items[i]).filter(|it| it.enabled && it.media().is_some()).map(|it| (it.clone(), ti)))
                .ok_or_else(|| invalid("no shot under the playhead to punch in on"))?
        };
        let r = match range {
            Some(r) => TimeRange::new(r.start.max(item.start), r.end.min(item.end())),
            None => TimeRange::new(at, item.end()),
        };
        if r.duration() < MIN_DURATION {
            return Err(invalid("the close up would be too short"));
        }
        let dest = self.free_video_index(seq, ti + 1, r)?;
        let mut copy = item;
        let head = r.start - copy.start;
        move_head(&mut copy, head);
        copy.duration = r.duration();
        copy.start = Time::ZERO;
        copy.link = None;
        copy.group = None;
        copy.name = format!("{} (Close Up)", copy.name);
        let clip = Clipboard { items: vec![(TrackKind::Video, dest, copy)], transitions: Vec::new(), span: r.duration() };
        let id = *self.paste_items(seq, &clip, r.start, PlaceMode::Overwrite)?.first().ok_or_else(|| invalid("close up wasn't placed"))?;
        let transform = self.seq(seq)?.item(id).and_then(|i| i.effect("razor.transform")).map(|e| e.id);
        match transform {
            Some(e) => self.set_param(seq, id, e, "scale", Value::Float(scale), None)?,
            None => {
                let e = self.add_effect(seq, id, "razor.transform", Some(0))?;
                self.set_param(seq, id, e, "scale", Value::Float(scale), None)?;
            }
        }
        Ok(id)
    }

    /// Swap two clips on the same track, with their linked sound: each takes the other's place
    /// and whatever sits between them on their tracks moves by the difference in length. The
    /// pair covers the same span before and after, so other tracks don't change at all. Linked
    /// parts have to line up with their clip. Returns the new ids of `a`'s and `b`'s copies.
    pub fn swap_items(&mut self, seq: SequenceId, a: ItemId, b: ItemId) -> EditResult<(Vec<ItemId>, Vec<ItemId>)> {
        if a == b {
            return Err(invalid("pick two different clips to swap"));
        }
        let (ra, rb) = {
            let s = self.seq(seq)?;
            let (va, ta, _) = locate(s, a).ok_or_else(|| not_found(a))?;
            let (vb, tb, _) = locate(s, b).ok_or_else(|| not_found(b))?;
            if va != vb || ta != tb {
                return Err(invalid("clips swap only along their own track"));
            }
            (s.item(a).unwrap().range(), s.item(b).unwrap().range())
        };
        // A is the earlier one.
        let (a, b, ra, rb) = if ra.start <= rb.start { (a, b, ra, rb) } else { (b, a, rb, ra) };
        let ga = self.expand_linked(seq, &[a]);
        let gb = self.expand_linked(seq, &[b]);
        if ga.iter().any(|i| gb.contains(i)) {
            return Err(invalid("linked clips can't be swapped with each other"));
        }
        {
            let s = self.seq(seq)?;
            for (g, r) in [(&ga, ra), (&gb, rb)] {
                if g.iter().filter_map(|i| s.item(*i)).any(|i| i.range() != r) {
                    return Err(invalid("a linked part doesn't line up with its clip; unlink or trim it first"));
                }
            }
        }
        let clip_a = self.copy_items(seq, &ga)?;
        let clip_b = self.copy_items(seq, &gb)?;
        let mut all = ga.clone();
        all.extend(gb.iter().copied());
        let tracks: Vec<TrackId> = {
            let s = self.seq(seq)?;
            if s.tracks().any(|t| t.locked && t.items.iter().any(|i| all.contains(&i.id))) {
                return Err(EditError::Locked);
            }
            s.tracks().filter(|t| t.items.iter().any(|i| all.contains(&i.id))).map(|t| t.id).collect()
        };
        self.remove_items(seq, &all, false)?;
        let (la, lb) = (ra.duration(), rb.duration());
        let mid = rb.start - ra.end;
        let d = lb - la;
        if d > Time::ZERO {
            // Room for the longer clip in A's hole, taken back out of B's.
            self.insert_gap(seq, ra.end, d, &tracks)?;
            self.ripple_delete_range(seq, TimeRange::new(rb.end, rb.end + d), &tracks)?;
        } else if d < Time::ZERO {
            self.ripple_delete_range(seq, TimeRange::new(ra.end + d, ra.end), &tracks)?;
            self.insert_gap(seq, rb.end + d, -d, &tracks)?;
        }
        let new_b = self.paste_items(seq, &clip_b, ra.start, PlaceMode::Overwrite)?;
        let new_a = self.paste_items(seq, &clip_a, ra.start + lb + mid, PlaceMode::Overwrite)?;
        Ok((new_a, new_b))
    }

    /// Ripple delete that keeps sync: the clips go and their time is taken out of their own
    /// tracks and every unlocked sync-locked track (what extract does with in and out marks), so
    /// everything after them moves left together. Anything else inside that time goes too (the
    /// B-roll over a deleted shot). Returns the total time removed.
    pub fn extract_items(&mut self, seq: SequenceId, items: &[ItemId]) -> EditResult<Time> {
        let (mut ranges, tracks) = {
            let s = self.seq(seq)?;
            let mut r: Vec<TimeRange> = items.iter().filter_map(|i| s.item(*i)).map(|i| i.range()).collect();
            if r.len() != items.len() {
                return Err(invalid("a clip to delete isn't in the sequence"));
            }
            r.sort_by_key(|x| x.start);
            (r, self.group_tracks(seq, items)?)
        };
        // Merge touching or overlapping ranges, then work from the end so earlier ones stay put.
        let mut merged: Vec<TimeRange> = Vec::new();
        for r in ranges.drain(..) {
            match merged.last_mut() {
                Some(m) if r.start <= m.end => m.end = m.end.max(r.end),
                _ => merged.push(r),
            }
        }
        self.remove_items(seq, items, false)?;
        let mut total = Time::ZERO;
        for r in merged.iter().rev() {
            self.ripple_delete_range(seq, *r, &tracks)?;
            total += r.duration();
        }
        Ok(total)
    }

    /// Where a cut page source edit lands: the source's marks (or all of it) starting at `at`.
    fn cut_plan(&self, seq: SequenceId, src: &SourceMarks, at: Time) -> EditResult<EditPlan> {
        let (bounds, _) = self.source_bounds(src.source)?;
        let plan = plan_three_point(bounds, src.mark_in, src.mark_out, Some(at), None, at, FourPoint::IgnoreSourceOut, self.default_still_duration())?;
        Ok(super::edit3pt::snap_plan(&plan, self.seq(seq)?.settings.rate))
    }

    /// The tracks a group of items sits on plus every unlocked sync-locked track: what a
    /// ripple has to move to keep the group's neighbours in sync. Fails on a locked track.
    fn group_tracks(&self, seq: SequenceId, items: &[ItemId]) -> EditResult<Vec<TrackId>> {
        let s = self.seq(seq)?;
        let mut v = Vec::new();
        for t in s.tracks() {
            let holds = t.items.iter().any(|i| items.contains(&i.id));
            if holds && t.locked {
                return Err(EditError::Locked);
            }
            if holds || (t.sync_lock && !t.locked) {
                v.push(t.id);
            }
        }
        Ok(v)
    }

    /// First track of `kind` above everything in `r` (video counts up from V1, audio down from
    /// A1) with nothing in `r`, adding one at the top or bottom when none is free.
    fn free_track_above(&mut self, seq: SequenceId, kind: TrackKind, r: TimeRange) -> EditResult<TrackId> {
        let i = {
            let s = self.seq(seq)?;
            let list = tracks_of(s, kind);
            let busy = |t: &Track| t.locked || t.items.iter().any(|it| it.start < r.end && it.end() > r.start);
            list.iter().rposition(busy).map(|i| i + 1).unwrap_or(0)
        };
        let has = tracks_of(self.seq(seq)?, kind).len() > i;
        if !has {
            self.add_track(seq, kind, None)?;
        }
        Ok(tracks_of(self.seq(seq)?, kind)[i].id)
    }

    /// Index of the first video track at or above `from` that's free and unlocked over `r`
    /// (the sequence's track count when none is: `paste_items` adds it).
    fn free_video_index(&self, seq: SequenceId, from: usize, r: TimeRange) -> EditResult<usize> {
        let s = self.seq(seq)?;
        let free = |t: &Track| !t.locked && !t.items.iter().any(|it| it.start < r.end && it.end() > r.start);
        Ok((from..s.video_tracks.len()).find(|i| free(&s.video_tracks[*i])).unwrap_or(s.video_tracks.len()))
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::*;
    use crate::testutil::*;
    use crate::*;

    /// V1/A1: three clips of 4, 6 and 3 s back to back (12 s of source from different
    /// places), plus a second media file to cut in.
    fn setup() -> (Project, SequenceId, MediaId, MediaId, Vec<ItemId>) {
        let (mut p, seq, m) = project();
        let b = add_media(&mut p, "broll", 30.0, true, 1);
        let (v, a) = tracks(&p, seq);
        let mut t = Time::ZERO;
        let mut ids = Vec::new();
        for (src, len) in [(0.0, 4.0), (5.0, 6.0), (12.0, 3.0)] {
            let got = p.add_clip(seq, m, Some(TimeRange::at(secs(src), secs(len))), t, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
            ids.push(got[0]);
            t += secs(len);
        }
        assert_valid(&p);
        (p, seq, m, b, ids)
    }

    fn ids_media(p: &Project, seq: SequenceId) -> MediaId {
        p.sequence(seq).unwrap().video_tracks[0].items[0].media().unwrap()
    }

    fn src(m: MediaId, i: f64, o: f64) -> SourceMarks {
        SourceMarks::new(EditSource::Media(m)).marks(Some(secs(i)), Some(secs(o)))
    }

    #[test]
    fn nearest_cut_picks_closest_edit() {
        let (p, seq, _, _, _) = setup();
        let (v, _) = tracks(&p, seq);
        assert_eq!(p.nearest_cut(seq, secs(1.0), Some(v[0])).unwrap(), secs(0.0));
        assert_eq!(p.nearest_cut(seq, secs(3.1), Some(v[0])).unwrap(), secs(4.0));
        assert_eq!(p.nearest_cut(seq, secs(8.0), Some(v[0])).unwrap(), secs(10.0));
        assert_eq!(p.nearest_cut(seq, secs(40.0), Some(v[0])).unwrap(), secs(13.0));
        // A tie goes to the earlier cut.
        assert_eq!(p.nearest_cut(seq, secs(7.0), Some(v[0])).unwrap(), secs(4.0));
    }

    #[test]
    fn smart_insert_lands_on_nearest_cut() {
        let (mut p, seq, _, b, _) = setup();
        let (v, a) = tracks(&p, seq);
        // Playhead mid-shot at 5 s: the nearest cut is 4 s, so nothing gets split.
        let e = p.smart_insert_edit(seq, &src(b, 2.0, 4.0), secs(5.0)).unwrap();
        assert_valid(&p);
        assert_eq!(e.range, TimeRange::new(secs(4.0), secs(6.0)));
        assert_eq!(e.items.len(), 2);
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 4.0), (4.0, 2.0), (6.0, 6.0), (12.0, 3.0)]);
        assert_eq!(layout(&p, seq, a[0]), layout(&p, seq, v[0]));
    }

    #[test]
    fn ripple_overwrite_longer_and_shorter() {
        let (mut p, seq, _, b, ids) = setup();
        let (v, a) = tracks(&p, seq);
        // Replace the 6 s middle shot with 8 s: the last shot moves 2 s later.
        let e = p.ripple_overwrite_edit(seq, &src(b, 0.0, 8.0), secs(6.0)).unwrap();
        assert_valid(&p);
        assert_eq!(e.range, TimeRange::new(secs(4.0), secs(12.0)));
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 4.0), (4.0, 8.0), (12.0, 3.0)]);
        assert_eq!(layout(&p, seq, a[0]), layout(&p, seq, v[0]));
        assert!(p.sequence(seq).unwrap().item(ids[1]).is_none());
        // Now a 1 s shot in place of the first: everything after closes up.
        p.ripple_overwrite_edit(seq, &src(b, 10.0, 11.0), secs(0.5)).unwrap();
        assert_valid(&p);
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 1.0), (1.0, 8.0), (9.0, 3.0)]);
        assert_eq!(layout(&p, seq, a[0]), layout(&p, seq, v[0]));
        // In a gap there's nothing to replace.
        assert!(p.ripple_overwrite_edit(seq, &src(b, 0.0, 1.0), secs(30.0)).is_err());
    }

    #[test]
    fn place_on_top_finds_free_tracks() {
        let (mut p, seq, _, b, _) = setup();
        let (v, a) = tracks(&p, seq);
        let e = p.place_on_top_edit(seq, &src(b, 0.0, 2.0), secs(3.0)).unwrap();
        assert_valid(&p);
        assert_eq!(e.range, TimeRange::new(secs(3.0), secs(5.0)));
        // V1 is untouched, the new shot is on V2 and its sound on A2.
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 4.0), (4.0, 6.0), (10.0, 3.0)]);
        assert_eq!(layout(&p, seq, v[1]), vec![(3.0, 2.0)]);
        assert_eq!(layout(&p, seq, a[1]), vec![(3.0, 2.0)]);
        // Again over the same spot: V2 and A2 are busy, so V3 and A3 are added.
        p.place_on_top_edit(seq, &src(b, 5.0, 6.0), secs(3.5)).unwrap();
        assert_valid(&p);
        let (v, a) = tracks(&p, seq);
        assert_eq!((v.len(), a.len()), (3, 3));
        assert_eq!(layout(&p, seq, v[2]), vec![(3.5, 1.0)]);
        assert_eq!(layout(&p, seq, a[2]), vec![(3.5, 1.0)]);
    }

    #[test]
    fn close_up_copies_and_scales() {
        let (mut p, seq, _, _, ids) = setup();
        let (v, a) = tracks(&p, seq);
        let id = p.close_up(seq, secs(6.0), None, 150.0).unwrap();
        assert_valid(&p);
        // From the playhead to the end of the 4..10 shot, on V2, no sound added.
        assert_eq!(layout(&p, seq, v[1]), vec![(6.0, 4.0)]);
        assert_eq!(layout(&p, seq, a[1]), vec![]);
        let s = p.sequence(seq).unwrap();
        let it = s.item(id).unwrap();
        let orig = s.item(ids[1]).unwrap();
        // Same picture: two seconds further into the source.
        assert_eq!(it.source_in(), orig.source_in().map(|t| t + secs(2.0)));
        assert_eq!(it.link, None);
        let scale = it.effect("razor.transform").and_then(|e| e.get("scale", Time::ZERO)).map(|v| v.f());
        assert_eq!(scale, Some(150.0));
        // A range limits it; a second close up stacks on V3.
        p.close_up(seq, secs(1.0), Some(TimeRange::new(secs(1.0), secs(2.0))), 200.0).unwrap();
        p.close_up(seq, secs(7.0), Some(TimeRange::new(secs(7.0), secs(8.0))), 200.0).unwrap();
        assert_valid(&p);
        let (v, _) = tracks(&p, seq);
        assert_eq!(layout(&p, seq, v[1]), vec![(1.0, 1.0), (6.0, 4.0)]);
        assert_eq!(layout(&p, seq, v[2]), vec![(7.0, 1.0)]);
        assert!(p.close_up(seq, secs(50.0), None, 150.0).is_err());
    }

    #[test]
    fn extract_keeps_other_tracks_in_sync() {
        let (mut p, seq, _, b, ids) = setup();
        let (v, a) = tracks(&p, seq);
        // B-roll on V2 over the middle shot and over the last one.
        p.add_clip(seq, b, Some(TimeRange::at(secs(0.0), secs(2.0))), secs(5.0), Some(v[1]), None, PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, b, Some(TimeRange::at(secs(5.0), secs(1.0))), secs(11.0), Some(v[1]), None, PlaceMode::Overwrite).unwrap();
        let group = p.expand_linked(seq, &[ids[1]]);
        let d = p.extract_items(seq, &group).unwrap();
        assert_valid(&p);
        assert_eq!(d, secs(6.0));
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 4.0), (4.0, 3.0)]);
        assert_eq!(layout(&p, seq, a[0]), layout(&p, seq, v[0]));
        // The B-roll over the deleted shot went with it; the later one stayed over its shot.
        assert_eq!(layout(&p, seq, v[1]), vec![(5.0, 1.0)]);
    }

    #[test]
    fn swap_neighbours_and_far_clips() {
        let (mut p, seq, _, _, ids) = setup();
        let (v, a) = tracks(&p, seq);
        let src_of = |p: &Project, t: f64| {
            let s = p.sequence(seq).unwrap();
            let tr = s.track(v[0]).unwrap();
            tr.items[tr.item_at(secs(t)).unwrap()].source_in().unwrap()
        };
        // Neighbours 4 s and 6 s: the 6 s shot now starts at 0.
        p.swap_items(seq, ids[0], ids[1]).unwrap();
        assert_valid(&p);
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 6.0), (6.0, 4.0), (10.0, 3.0)]);
        assert_eq!(layout(&p, seq, a[0]), layout(&p, seq, v[0]));
        assert_eq!(src_of(&p, 0.5), secs(5.0));
        assert_eq!(src_of(&p, 6.5), secs(0.0));
        // First (6 s) and last (3 s) with the 4 s shot between: it moves 3 s earlier.
        let first = p.sequence(seq).unwrap().track(v[0]).unwrap().items[0].id;
        let last = p.sequence(seq).unwrap().track(v[0]).unwrap().items[2].id;
        p.swap_items(seq, last, first).unwrap();
        assert_valid(&p);
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 3.0), (3.0, 4.0), (7.0, 6.0)]);
        assert_eq!(layout(&p, seq, a[0]), layout(&p, seq, v[0]));
        assert_eq!(src_of(&p, 0.5), secs(12.0));
        assert_eq!(src_of(&p, 3.5), secs(0.0));
        assert_eq!(src_of(&p, 7.5), secs(5.0));
        // Other tracks keep their clips exactly where they were.
        let first = p.sequence(seq).unwrap().track(v[0]).unwrap().items[0].id;
        let mid = p.sequence(seq).unwrap().track(v[0]).unwrap().items[1].id;
        let broll = p.add_clip(seq, ids_media(&p, seq), Some(TimeRange::at(secs(0.0), secs(2.0))), secs(2.0), Some(v[1]), None, PlaceMode::Overwrite).unwrap();
        p.swap_items(seq, first, mid).unwrap();
        assert_valid(&p);
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 4.0), (4.0, 3.0), (7.0, 6.0)]);
        assert_eq!(layout(&p, seq, v[1]), vec![(2.0, 2.0)]);
        assert!(p.sequence(seq).unwrap().item(broll[0]).is_some());
        // Across tracks, or a clip with its own sound, isn't a swap.
        let snd = p.sequence(seq).unwrap().track(a[0]).unwrap().items[0].id;
        assert!(p.swap_items(seq, first, snd).is_err());
    }
}
