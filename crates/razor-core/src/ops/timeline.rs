//! Timeline edits: split, overwrite, insert, remove, ripple, move, trim, roll, slip, slide,
//! rate stretch, speed, close gaps, and adding clips from the bin.

use super::common::*;
use crate::ids::*;
use crate::project::{IdCounter, Project};
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::{EditError, EditResult};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaceMode {
    /// Replace whatever is underneath.
    Overwrite,
    /// Push everything after the insert point later (sync-locked tracks move too).
    Insert,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrimMode {
    /// Only this item changes; stops at neighbours.
    Normal,
    /// Later items on the track move to close or open the gap.
    Ripple,
    /// The cut between this item and its neighbour moves; both change.
    Roll,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Head,
    Tail,
}

/// Shortest item an edit may leave behind.
pub const MIN_DURATION: Time = Time(1_000_000);

/// Locate an item: (is_video, track index, item index).
pub(crate) fn locate(seq: &Sequence, id: ItemId) -> Option<(bool, usize, usize)> {
    for (ti, t) in seq.video_tracks.iter().enumerate() {
        if let Some(ii) = t.index_of(id) {
            return Some((true, ti, ii));
        }
    }
    for (ti, t) in seq.audio_tracks.iter().enumerate() {
        if let Some(ii) = t.index_of(id) {
            return Some((false, ti, ii));
        }
    }
    None
}

pub(crate) fn track_at(seq: &mut Sequence, video: bool, ti: usize) -> &mut Track {
    if video { &mut seq.video_tracks[ti] } else { &mut seq.audio_tracks[ti] }
}

pub(crate) fn shift_item_keys(item: &mut Item, d: Time) {
    for e in &mut item.effects {
        for p in e.params.values_mut() {
            p.shift_keys(d);
        }
    }
    for m in &mut item.markers {
        m.time += d;
    }
}

/// Move the item's head by `d` (positive = later) keeping the picture under every remaining
/// frame the same: source_in advances with it and keyframes stay on the same content.
pub(crate) fn move_head(item: &mut Item, d: Time) {
    item.start += d;
    item.duration -= d;
    match &mut item.kind {
        ItemKind::Media { source_in, speed, .. } | ItemKind::Nested { source_in, speed, .. } => {
            if !speed.remap.is_empty() {
                for k in &mut speed.remap {
                    k.t -= d;
                }
            } else if !speed.reverse {
                // Never before the start of the source. Real media is stopped by its handles
                // before this; a still has no handles to stop at (any frame of it is the same
                // picture), so growing one earlier used to push its in point below zero.
                *source_in = (*source_in + d.scale(speed.rate)).max(Time::ZERO);
            }
        }
        ItemKind::Multicam { source_in, .. } => *source_in += d,
        _ => {}
    }
    shift_item_keys(item, -d);
}

/// Move the tail by `d`. Reversed clips show the end of their source range first, so their
/// source_in moves when the tail does.
pub(crate) fn move_tail(item: &mut Item, d: Time) {
    item.duration += d;
    if let ItemKind::Media { source_in, speed, .. } | ItemKind::Nested { source_in, speed, .. } = &mut item.kind {
        if speed.reverse && speed.remap.is_empty() {
            *source_in = (*source_in - d.scale(speed.rate.abs())).max(Time::ZERO);
        }
    }
}

/// Split `item` at absolute time `at` (strictly inside it). `item` becomes the left half and
/// the right half is returned with fresh ids.
pub fn split_item(item: &mut Item, at: Time, ids: &IdCounter) -> Item {
    let local = at - item.start;
    let mut right = item.clone();
    right.id = ids.next();
    move_head(&mut right, local);
    for e in &mut right.effects {
        e.id = ids.next();
    }
    if let ItemKind::Generator(g) = &mut right.kind {
        g.id = ids.next();
    }
    right.markers.retain(|m| m.time >= Time::ZERO);
    for m in &mut right.markers {
        m.id = ids.next();
    }
    let cut = item.duration - local;
    move_tail(item, -cut);
    item.markers.retain(|m| m.time < local);
    right
}

impl Project {
    fn source_len(&self, kind: &ItemKind) -> Time {
        self.source_duration(kind)
    }

    /// Split the item covering `at` on one track. Returns the right piece's id (None when `at`
    /// is on a cut or empty space).
    pub fn split_track_at(&mut self, seq: SequenceId, track: TrackId, at: Time) -> EditResult<Option<ItemId>> {
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let t = s.track_mut(track).ok_or_else(|| not_found(track))?;
        if t.locked {
            return Err(EditError::Locked);
        }
        Ok(split_on_track(t, at, ids, &mut HashMap::new()))
    }

    /// Razor across tracks (all unlocked tracks when `tracks` is empty). Linked pieces stay
    /// linked to each other on each side of the cut. Returns the new right-hand pieces.
    pub fn split_at(&mut self, seq: SequenceId, tracks: &[TrackId], at: Time) -> EditResult<Vec<ItemId>> {
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let mut relink = HashMap::new();
        let mut out = Vec::new();
        for t in s.tracks_mut() {
            if t.locked || (!tracks.is_empty() && !tracks.contains(&t.id)) {
                continue;
            }
            if let Some(id) = split_on_track(t, at, ids, &mut relink) {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Split specific items (and only them) at `at`.
    pub fn split_items(&mut self, seq: SequenceId, items: &[ItemId], at: Time) -> EditResult<Vec<ItemId>> {
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let mut relink = HashMap::new();
        let mut out = Vec::new();
        for t in s.tracks_mut() {
            if t.locked {
                continue;
            }
            if let Some(i) = t.item_at(at) {
                if items.contains(&t.items[i].id) {
                    if let Some(id) = split_on_track(t, at, ids, &mut relink) {
                        out.push(id);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Remove everything inside `range` on a track, cutting items that cross its edges.
    /// Nothing moves (this is what overwrite and lift do).
    pub fn clear_range(&mut self, seq: SequenceId, track: TrackId, range: TimeRange) -> EditResult<()> {
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let t = s.track_mut(track).ok_or_else(|| not_found(track))?;
        if t.locked {
            return Err(EditError::Locked);
        }
        clear_on_track(t, range, ids);
        Ok(())
    }

    /// Put an item on a track. Overwrite replaces what's underneath; insert pushes later
    /// material (on this track and every sync-locked track) to make room.
    pub fn place_item(&mut self, seq: SequenceId, track: TrackId, mut item: Item, mode: PlaceMode) -> EditResult<ItemId> {
        if item.duration < MIN_DURATION {
            return Err(EditError::Invalid("item too short".into()));
        }
        // A sequence can't hold itself, however it gets there (pasting a nested clip of this
        // sequence copied from another one, a plan, a tool call).
        if let ItemKind::Nested { sequence, .. } = &item.kind {
            if *sequence == seq || self.contains_sequence(*sequence, seq) {
                return Err(EditError::Invalid("a sequence can't be put inside itself".into()));
            }
        }
        // Every other way a picture clip reaches an empty, fresh sequence (paste, plans, tool
        // calls) shapes it too. add_clip and three-point edits do this earlier, before they
        // snap anything to the sequence's rate.
        if let ItemKind::Media { media, stream: Stream::Video, .. } = &item.kind {
            let media = *media;
            if self.seq(seq)?.track(track).map(|t| t.kind == TrackKind::Video).unwrap_or(false) {
                self.shape_from_first_clip(seq, media)?;
            }
        }
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let kind_ok = {
            let t = s.track(track).ok_or_else(|| not_found(track))?;
            if t.locked {
                return Err(EditError::Locked);
            }
            item_fits_track(&item, t.kind)
        };
        if !kind_ok {
            return Err(EditError::Invalid("item kind doesn't belong on this track type".into()));
        }
        if item.start < Time::ZERO {
            item.start = Time::ZERO;
        }
        match mode {
            PlaceMode::Overwrite => {
                let t = s.track_mut(track).unwrap();
                clear_on_track(t, item.range(), ids);
            }
            PlaceMode::Insert => {
                let at = item.start;
                let d = item.duration;
                let mut relink = HashMap::new();
                for t in s.tracks_mut() {
                    if t.locked || !(t.id == track || t.sync_lock) {
                        continue;
                    }
                    split_on_track(t, at, ids, &mut relink);
                    shift_from(t, at, d);
                }
                shift_extras(s, at, d);
            }
        }
        let id = item.id;
        let t = s.track_mut(track).unwrap();
        let pos = t.items.partition_point(|i| i.start < item.start);
        t.items.insert(pos, item);
        tidy_transitions(t);
        Ok(id)
    }

    /// Delete items. With `ripple`, later items on the same track slide left to close each gap.
    /// Pass linked ids too (`expand_linked`) to take a clip's audio with it.
    pub fn remove_items(&mut self, seq: SequenceId, ids_in: &[ItemId], ripple: bool) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        if s.tracks().any(|t| t.locked && t.items.iter().any(|i| ids_in.contains(&i.id))) {
            return Err(EditError::Locked);
        }
        for t in s.tracks_mut() {
            let mut doomed: Vec<(Time, Time)> =
                t.items.iter().filter(|i| ids_in.contains(&i.id)).map(|i| (i.start, i.duration)).collect();
            if doomed.is_empty() {
                continue;
            }
            t.items.retain(|i| !ids_in.contains(&i.id));
            // Transitions touching a removed item go with it.
            let ranges: Vec<TimeRange> = doomed.iter().map(|&(s0, d)| TimeRange::at(s0, d)).collect();
            t.transitions.retain(|x| !ranges.iter().any(|r| x.at >= r.start && x.at <= r.end));
            if ripple {
                doomed.sort_by_key(|d| std::cmp::Reverse(d.0));
                for (start, dur) in doomed {
                    shift_from(t, start + dur, -dur);
                }
            }
            tidy_transitions(t);
        }
        Ok(())
    }

    /// Cut `range` out of the sequence and close the hole (extract). Applies to `tracks`, or
    /// to every unlocked track when empty, so sync is kept. Sequence markers inside go too.
    pub fn ripple_delete_range(&mut self, seq: SequenceId, range: TimeRange, tracks: &[TrackId]) -> EditResult<()> {
        let range = TimeRange::new(range.start.max(Time::ZERO), range.end);
        if range.is_empty() {
            return Ok(());
        }
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let d = range.duration();
        let (mut end_map, mut start_map) = (Relink::new(), Relink::new());
        for t in s.tracks_mut() {
            if t.locked || (!tracks.is_empty() && !tracks.contains(&t.id)) {
                continue;
            }
            clear_on_track_linked(t, range, ids, &mut end_map, &mut start_map);
            shift_from(t, range.end, -d);
            tidy_transitions(t);
        }
        if tracks.is_empty() {
            delete_extras(s, range);
        }
        Ok(())
    }

    /// Open a gap of `d` at `at` on `tracks` (all unlocked when empty). With every track,
    /// sequence markers and captions after `at` move too.
    pub fn insert_gap(&mut self, seq: SequenceId, at: Time, d: Time, tracks: &[TrackId]) -> EditResult<()> {
        if d == Time::ZERO {
            return Ok(());
        }
        if d < Time::ZERO || at < Time::ZERO {
            return Err(invalid("a gap needs a positive length at a positive time"));
        }
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let mut relink = HashMap::new();
        for t in s.tracks_mut() {
            if t.locked || (!tracks.is_empty() && !tracks.contains(&t.id)) {
                continue;
            }
            split_on_track(t, at, ids, &mut relink);
            shift_from(t, at, d);
            tidy_transitions(t);
        }
        if tracks.is_empty() {
            shift_extras(s, at, d);
        }
        Ok(())
    }

    /// Move items by `delta` in time and `track_delta` tracks (positive = up for video, down
    /// for audio). Items keep their kind of track. Lands with overwrite or insert.
    /// Insert mode opens one gap the length of the whole selection at its new position (on the
    /// destination tracks and every sync-locked track), then drops the items into it, so linked
    /// items stay in sync. The selection stops at time zero as a block.
    pub fn move_items(&mut self, seq: SequenceId, items: &[ItemId], delta: Time, track_delta: i32, mode: PlaceMode) -> EditResult<()> {
        let s = self.seq(seq)?;
        let mut taken: Vec<(bool, usize, Item)> = Vec::new();
        for id in items {
            if taken.iter().any(|(_, _, i)| i.id == *id) {
                continue;
            }
            let (v, ti, ii) = locate(s, *id).ok_or_else(|| not_found(id))?;
            let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
            if t.locked {
                return Err(EditError::Locked);
            }
            taken.push((v, ti, t.items[ii].clone()));
        }
        let Some(earliest) = taken.iter().map(|(_, _, i)| i.start).min() else { return Ok(()) };
        let delta = delta.max(-earliest);
        let (nv, na) = (s.video_tracks.len() as i32, s.audio_tracks.len() as i32);
        let mut dest = Vec::new();
        for (v, ti, it) in &taken {
            let n = if *v { nv } else { na };
            let to = *ti as i32 + track_delta;
            if to < 0 || to >= n {
                return Err(EditError::Invalid("no track there".into()));
            }
            let t = if *v { &s.video_tracks[to as usize] } else { &s.audio_tracks[to as usize] };
            if t.locked {
                return Err(EditError::Locked);
            }
            let mut moved = it.clone();
            moved.start += delta;
            dest.push((t.id, moved));
        }
        let sync_tracks: Vec<TrackId> = s.tracks().filter(|t| t.sync_lock && !t.locked).map(|t| t.id).collect();
        self.remove_items(seq, items, false)?;
        dest.sort_by_key(|(_, i)| i.start);
        if mode == PlaceMode::Insert {
            let lo = dest.iter().map(|(_, i)| i.start).min().unwrap();
            let hi = dest.iter().map(|(_, i)| i.end()).max().unwrap();
            let mut tracks: Vec<TrackId> = dest.iter().map(|(t, _)| *t).collect();
            tracks.extend(sync_tracks);
            tracks.sort();
            tracks.dedup();
            self.insert_gap(seq, lo, hi - lo, &tracks)?;
        }
        for (tid, it) in dest {
            self.place_item(seq, tid, it, PlaceMode::Overwrite)?;
        }
        Ok(())
    }

    /// Trim an item's head or tail by `delta` (positive = later). Returns the delta actually
    /// applied after clamping to neighbours and to the source media.
    pub fn trim(&mut self, seq: SequenceId, id: ItemId, edge: Edge, delta: Time, mode: TrimMode) -> EditResult<Time> {
        let s = self.seq(seq)?;
        let (v, ti, ii) = locate(s, id).ok_or_else(|| not_found(id))?;
        let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
        if t.locked {
            return Err(EditError::Locked);
        }
        let it = &t.items[ii];
        let src_len = self.source_len(&it.kind);
        let prev = (ii > 0).then(|| &t.items[ii - 1]);
        let next = t.items.get(ii + 1);
        let rate = it.speed().map(|sp| sp.rate.abs()).unwrap_or(1.0).max(1e-9);
        let has_source = it.source_in().is_some() && it.speed().map(|s| s.remap.is_empty()).unwrap_or(true);

        // How far each edge may move. `room_*` limits come from the media itself.
        let (src_before, src_after) = if has_source && src_len < Time::MAX {
            let sin = it.source_in().unwrap();
            let used = it.source_span();
            (sin.scale(1.0 / rate), (src_len - sin - used).max(Time::ZERO).scale(1.0 / rate))
        } else {
            (Time::MAX, Time::MAX)
        };
        let reversed = it.speed().map(|s| s.reverse).unwrap_or(false);
        // Extending the head (negative delta) needs earlier source; reversed clips swap ends.
        let (head_room, mut tail_room) = if reversed { (src_after, src_before) } else { (src_before, src_after) };
        if it.speed().map(|s| !s.remap.is_empty()).unwrap_or(false) {
            // A ramped clip's tail plays on at the speed it ended on until the media runs out.
            tail_room = tail_room_of(self, it);
        }

        let mut d = delta;
        match (edge, mode) {
            (Edge::Head, TrimMode::Normal) => {
                let min = -(head_room.min(it.start - prev.map(|p| p.end()).unwrap_or(Time::ZERO)));
                d = d.clamp(min, shrink_room(it));
            }
            (Edge::Tail, TrimMode::Normal) => {
                let gap = next.map(|n| n.start - it.end()).unwrap_or(Time::MAX);
                d = d.clamp(-shrink_room(it), tail_room.min(gap));
            }
            (Edge::Head, TrimMode::Ripple) => {
                d = d.clamp(-head_room, shrink_room(it));
            }
            (Edge::Tail, TrimMode::Ripple) => {
                d = d.clamp(-shrink_room(it), tail_room);
            }
            (Edge::Tail, TrimMode::Roll) => {
                let n = next.filter(|n| n.start == it.end()).ok_or_else(|| EditError::Invalid("no adjacent item to roll with".into()))?;
                let n_head_room = head_room_of(self, n);
                d = d.clamp(-shrink_room(it).min(n_head_room), tail_room.min(shrink_room(n)));
            }
            (Edge::Head, TrimMode::Roll) => {
                let p = prev.filter(|p| p.end() == it.start).ok_or_else(|| EditError::Invalid("no adjacent item to roll with".into()))?;
                let p_tail_room = tail_room_of(self, p);
                d = d.clamp(-(head_room.min(shrink_room(p))), shrink_room(it).min(p_tail_room));
            }
        }
        if d == Time::ZERO {
            return Ok(d);
        }
        let s = self.seq_mut(seq)?;
        let t = track_at(s, v, ti);
        let (old_start, old_end) = (t.items[ii].start, t.items[ii].end());
        match (edge, mode) {
            (Edge::Head, TrimMode::Normal) => {
                move_head(&mut t.items[ii], d);
                follow_edges(t, &[(old_start, old_start + d)]);
            }
            (Edge::Tail, TrimMode::Normal) => {
                move_tail(&mut t.items[ii], d);
                follow_edges(t, &[(old_end, old_end + d)]);
            }
            (Edge::Head, TrimMode::Ripple) => {
                // The head moves but the item stays put; everything after shifts left by d.
                let end_before = t.items[ii].end();
                move_head(&mut t.items[ii], d);
                t.items[ii].start -= d;
                shift_from(t, end_before, -d);
            }
            (Edge::Tail, TrimMode::Ripple) => {
                let end_before = t.items[ii].end();
                move_tail(&mut t.items[ii], d);
                shift_from(t, end_before, d);
                // shift_from moved nothing before end_before, and the item itself starts earlier.
            }
            (Edge::Tail, TrimMode::Roll) => {
                move_tail(&mut t.items[ii], d);
                move_head(&mut t.items[ii + 1], d);
                for x in &mut t.transitions {
                    if x.at == t.items[ii].end() - d {
                        x.at += d;
                    }
                }
            }
            (Edge::Head, TrimMode::Roll) => {
                move_head(&mut t.items[ii], d);
                move_tail(&mut t.items[ii - 1], d);
                for x in &mut t.transitions {
                    if x.at == t.items[ii].start - d {
                        x.at += d;
                    }
                }
            }
        }
        tidy_transitions(t);
        Ok(d)
    }

    /// Change which part of the source the item shows without moving it.
    pub fn slip(&mut self, seq: SequenceId, id: ItemId, delta: Time) -> EditResult<Time> {
        let s = self.seq(seq)?;
        let it = s.item(id).ok_or_else(|| not_found(id))?;
        if s.track_of(id).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let Some(sin) = it.source_in() else { return Ok(Time::ZERO) };
        let len = self.source_len(&it.kind);
        let span = it.source_span();
        let hi = if len >= Time::MAX { Time::MAX } else { (len - span).max(Time::ZERO) };
        let new = (sin + delta).clamp(Time::ZERO, hi);
        let s = self.seq_mut(seq)?;
        *s.item_mut(id).unwrap().source_in_mut().unwrap() = new;
        Ok(new - sin)
    }

    /// Move an item between its neighbours: the one before gets longer or shorter, the one
    /// after gets shorter or longer, the total length stays the same.
    pub fn slide(&mut self, seq: SequenceId, id: ItemId, delta: Time) -> EditResult<Time> {
        let s = self.seq(seq)?;
        let (v, ti, ii) = locate(s, id).ok_or_else(|| not_found(id))?;
        let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
        if t.locked {
            return Err(EditError::Locked);
        }
        let it = &t.items[ii];
        let prev = (ii > 0).then(|| &t.items[ii - 1]).filter(|p| p.end() == it.start);
        let next = t.items.get(ii + 1).filter(|n| n.start == it.end());
        let mut lo = -(it.start - (ii > 0).then(|| t.items[ii - 1].start).unwrap_or(Time::ZERO));
        let mut hi = Time::MAX;
        if let Some(p) = prev {
            lo = lo.max(-shrink_room(p));
            hi = hi.min(tail_room_of(self, p));
        } else if ii > 0 {
            lo = lo.max(-(it.start - t.items[ii - 1].end()));
        }
        if let Some(n) = next {
            hi = hi.min(shrink_room(n));
            lo = lo.max(-head_room_of(self, n));
        } else if let Some(n) = t.items.get(ii + 1) {
            hi = hi.min(n.start - it.end());
        }
        let d = delta.clamp(lo, hi);
        if d == Time::ZERO {
            return Ok(d);
        }
        let (has_prev, has_next) = (prev.is_some(), next.is_some());
        let (old_start, old_end) = (it.start, it.end());
        let s = self.seq_mut(seq)?;
        let t = track_at(s, v, ti);
        t.items[ii].start += d;
        if has_prev {
            move_tail(&mut t.items[ii - 1], d);
        }
        if has_next {
            move_head(&mut t.items[ii + 1], d);
        }
        // The cuts on both sides moved, so their transitions go with them.
        follow_edges(t, &[(old_start, old_start + d), (old_end, old_end + d)]);
        Ok(d)
    }

    /// Rate stretch: change the duration by changing speed, keeping the same source range.
    pub fn rate_stretch(&mut self, seq: SequenceId, id: ItemId, new_duration: Time) -> EditResult<()> {
        let s = self.seq(seq)?;
        let t = s.track_of(id).ok_or_else(|| not_found(id))?;
        if t.locked {
            return Err(EditError::Locked);
        }
        let ii = t.index_of(id).unwrap();
        let it = &t.items[ii];
        if matches!(it.kind, ItemKind::Multicam { .. }) {
            return Err(invalid("multicam clips play at normal speed; flatten it first"));
        }
        let limit = t.items.get(ii + 1).map(|n| n.start - it.start).unwrap_or(Time::MAX);
        let nd = new_duration.clamp(MIN_DURATION, limit);
        let old = it.duration;
        let old_end = it.end();
        let (v, ti, _) = locate(s, id).unwrap();
        let s = self.seq_mut(seq)?;
        let it = s.item_mut(id).unwrap();
        match &mut it.kind {
            ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. } => {
                if !speed.remap.is_empty() {
                    let k = nd.0 as f64 / old.0 as f64;
                    for r in &mut speed.remap {
                        r.t = r.t.scale(k);
                    }
                } else {
                    speed.rate *= old.0 as f64 / nd.0 as f64;
                }
            }
            _ => {}
        }
        scale_item_keys(it, nd.0 as f64 / old.0 as f64);
        it.duration = nd;
        let new_end = it.end();
        follow_edges(track_at(s, v, ti), &[(old_end, new_end)]);
        Ok(())
    }

    /// Set speed (1.0 = normal) and optionally reverse. The item's length changes to keep the
    /// same source range; with `ripple`, later items move to make room, otherwise the item is
    /// cut short where the next one starts.
    pub fn set_speed(&mut self, seq: SequenceId, id: ItemId, rate: f64, reverse: bool, ripple: bool) -> EditResult<()> {
        if !(rate > 0.0) {
            return Err(EditError::Invalid("speed must be above 0 (use freeze_frame to hold a frame)".into()));
        }
        let s = self.seq(seq)?;
        let (v, ti, ii) = locate(s, id).ok_or_else(|| not_found(id))?;
        let it = s.item(id).unwrap();
        if it.speed().is_none() {
            return Err(invalid("only media and nested clips have a speed"));
        }
        let span = it.source_span();
        let old_end = it.end();
        let old_dur = it.duration;
        let sp = it.speed().unwrap();
        // Where the source range it shows starts. A time remapped clip can start anywhere
        // from its in point, so the plain speed has to pick up from there, not from source_in.
        let mut new_in = it.source_in().unwrap();
        if !sp.remap.is_empty() {
            let (o0, o1) = (sp.map(Time::ZERO, Time::ZERO, old_dur), sp.map(Time::ZERO, old_dur, old_dur));
            new_in = (new_in + o0.min(o1)).max(Time::ZERO);
        }
        let full = if span > Time::ZERO {
            span.scale(1.0 / rate).max(MIN_DURATION)
        } else {
            // A freeze frame (or a remap that holds one frame) shows no span of source: it
            // keeps its length and plays on from the held frame, as far as the media goes.
            let len = self.source_len(&it.kind);
            let room = if len < Time::MAX { (len - new_in).max(Time::ZERO).scale(1.0 / rate) } else { Time::MAX };
            old_dur.min(room).max(MIN_DURATION)
        };
        let mut nd = full;
        let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
        if t.locked {
            return Err(EditError::Locked);
        }
        if !ripple {
            if let Some(n) = t.items.get(ii + 1) {
                nd = nd.min(n.start - it.start);
            }
        }
        if reverse && nd < full {
            // Cut short by the next clip: a reversed clip still opens on the end of its range
            // and loses the part it would have played last (the start of the range).
            new_in += (full - nd).scale(rate);
        }
        let s = self.seq_mut(seq)?;
        let t = track_at(s, v, ti);
        let it = &mut t.items[ii];
        if let ItemKind::Media { speed, source_in, .. } | ItemKind::Nested { speed, source_in, .. } = &mut it.kind {
            speed.rate = rate;
            speed.reverse = reverse;
            speed.remap.clear();
            *source_in = new_in;
        }
        // Keyframes stay on the same content, like a rate stretch.
        scale_item_keys(it, nd.0 as f64 / old_dur.0 as f64);
        it.duration = nd;
        let new_end = it.end();
        if ripple && new_end != old_end {
            shift_from(t, old_end, new_end - old_end);
        }
        follow_edges(t, &[(old_end, new_end)]);
        Ok(())
    }

    /// Insert a freeze frame of `duration` at `at` inside an item (splits it and holds the
    /// frame at `at`). Returns the freeze item's id.
    pub fn freeze_frame(&mut self, seq: SequenceId, id: ItemId, at: Time, duration: Time) -> EditResult<ItemId> {
        let s = self.seq(seq)?;
        let it = s.item(id).ok_or_else(|| not_found(id))?;
        let track = s.track_of(id).unwrap().id;
        if !it.range().contains(at) {
            return Err(invalid("the freeze point has to be inside the clip"));
        }
        if it.speed().is_none() {
            return Err(invalid("only media and nested clips can freeze a frame"));
        }
        if duration < MIN_DURATION {
            return Err(invalid("freeze too short"));
        }
        if s.track(track).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        // The frame on screen at `at` (a reversed clip shows the low end of each frame).
        let frame = s.settings.rate.frame_duration();
        let src = it.frame_source_time(at - it.start, frame).ok_or_else(|| EditError::Invalid("nothing to freeze".into()))?.max(Time::ZERO);
        let mut frozen = it.clone();
        frozen.id = self.alloc();
        frozen.start = at;
        frozen.duration = duration;
        frozen.link = None;
        frozen.group = None;
        frozen.markers.clear();
        for e in &mut frozen.effects {
            e.id = self.alloc();
            // Animation holds where it was at the freeze point.
            for p in e.params.values_mut() {
                if p.animated() {
                    p.value = p.eval(at - it.start);
                    p.keys.clear();
                }
            }
        }
        if let ItemKind::Media { source_in, speed, .. } | ItemKind::Nested { source_in, speed, .. } = &mut frozen.kind {
            *source_in = src;
            *speed = Speed { rate: 0.0, ..Speed::default() };
        }
        // The insert cuts this track and every sync-locked track at `at` in one go, so the
        // pieces after the freeze (picture and its sound) stay linked to each other. Cutting
        // this track on its own first gave its right half a link nothing else shared.
        self.place_item(seq, track, frozen, PlaceMode::Insert)
    }

    /// Slide every item on the track left so there are no gaps.
    pub fn close_gaps(&mut self, seq: SequenceId, track: TrackId) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        let t = s.track_mut(track).ok_or_else(|| not_found(track))?;
        if t.locked {
            return Err(EditError::Locked);
        }
        let mut cursor = Time::ZERO;
        let mut moves = Vec::new();
        for it in &mut t.items {
            if it.start > cursor {
                moves.push((it.start, cursor - it.start));
                it.start = cursor;
            }
            cursor = it.end();
        }
        for x in &mut t.transitions {
            if let Some(&(_, d)) = moves.iter().rev().find(|(at, _)| x.at >= *at) {
                x.at += d;
            }
        }
        tidy_transitions(t);
        Ok(())
    }

    /// Build a clip from bin media: a video item and/or linked audio items (one per audio
    /// stream, up to the tracks given). `range` is in source time; None uses the whole file.
    /// Returns the new items without placing them.
    pub fn make_clip(
        &self,
        media: MediaId,
        range: Option<TimeRange>,
        at: Time,
        want_video: bool,
        want_audio: bool,
    ) -> EditResult<(Option<Item>, Vec<Item>)> {
        let m = self.media(media).ok_or_else(|| not_found(media))?;
        let info = &m.info;
        let full = if info.duration >= Time::MAX {
            TimeRange::at(Time::ZERO, self.default_still_duration())
        } else {
            TimeRange::at(Time::ZERO, info.duration)
        };
        let mut r = range.unwrap_or(full);
        // Ranges never reach outside the file (stills last as long as asked).
        r.start = r.start.max(Time::ZERO);
        if info.duration < Time::MAX {
            r.end = r.end.min(info.duration);
        }
        if r.duration() < MIN_DURATION {
            return Err(EditError::Invalid("range too short".into()));
        }
        let has_v = info.video.is_some() && want_video;
        let has_a = !info.audio.is_empty() && want_audio;
        let parts = has_v as usize + if has_a { info.audio.len() } else { 0 };
        let link: Option<LinkId> = (parts > 1).then(|| self.alloc());
        let video = has_v.then(|| Item {
            id: self.alloc(),
            name: m.name.clone(),
            start: at,
            duration: r.duration(),
            kind: ItemKind::Media { media, source_in: r.start, speed: Speed::default(), stream: Stream::Video },
            effects: self.intrinsic_effects(true, false),
            enabled: true,
            link,
            group: None,
            label: m.label,
            markers: Vec::new(),
        });
        let audio = if has_a {
            info.audio
                .iter()
                .map(|a| Item {
                    id: self.alloc(),
                    name: m.name.clone(),
                    start: at,
                    duration: r.duration(),
                    kind: ItemKind::Media {
                        media,
                        source_in: r.start,
                        speed: Speed::default(),
                        stream: Stream::Audio { index: a.stream_index },
                    },
                    effects: self.intrinsic_effects(false, true),
                    enabled: true,
                    link,
                    group: None,
                    label: m.label,
                    markers: Vec::new(),
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok((video, audio))
    }

    /// Add bin media to the timeline: video on `video_track`, audio on `audio_track` (and the
    /// tracks below it for extra streams). Returns all new item ids.
    pub fn add_clip(
        &mut self,
        seq: SequenceId,
        media: MediaId,
        range: Option<TimeRange>,
        at: Time,
        video_track: Option<TrackId>,
        audio_track: Option<TrackId>,
        mode: PlaceMode,
    ) -> EditResult<Vec<ItemId>> {
        if video_track.is_some() {
            self.shape_from_first_clip(seq, media)?;
        }
        let (v, a) = self.make_clip(media, range, at, video_track.is_some(), audio_track.is_some())?;
        let mut out = Vec::new();
        // Insert mode shifts everything once: do the first placement as insert, the linked
        // partners as overwrite into the space it opened.
        let mut first = true;
        let pick = |first: &mut bool| {
            if mode == PlaceMode::Insert && *first {
                *first = false;
                PlaceMode::Insert
            } else {
                PlaceMode::Overwrite
            }
        };
        if let (Some(vi), Some(vt)) = (v, video_track) {
            let m = pick(&mut first);
            out.push(self.place_item(seq, vt, vi, m)?);
        }
        if let Some(at_track) = audio_track {
            let s = self.seq(seq)?;
            let start = s.audio_tracks.iter().position(|t| t.id == at_track).ok_or_else(|| not_found(at_track))?;
            let tracks: Vec<TrackId> = s.audio_tracks[start..].iter().map(|t| t.id).collect();
            for (ai, tid) in a.into_iter().zip(tracks) {
                let m = pick(&mut first);
                out.push(self.place_item(seq, tid, ai, m)?);
            }
        }
        Ok(out)
    }
}

fn head_room_of(p: &Project, it: &Item) -> Time {
    let len = p.source_duration(&it.kind);
    match (it.source_in(), it.speed()) {
        (Some(sin), Some(sp)) if sp.remap.is_empty() && len < Time::MAX => {
            let rate = sp.rate.abs().max(1e-9);
            if sp.reverse {
                (len - sin - it.source_span()).max(Time::ZERO).scale(1.0 / rate)
            } else {
                sin.scale(1.0 / rate)
            }
        }
        // Multicam clips have no speed but do have a start and an end.
        (Some(sin), None) if len < Time::MAX => sin.max(Time::ZERO),
        _ => Time::MAX,
    }
}

fn tail_room_of(p: &Project, it: &Item) -> Time {
    let len = p.source_duration(&it.kind);
    match (it.source_in(), it.speed()) {
        (Some(sin), Some(sp)) if sp.remap.is_empty() && len < Time::MAX => {
            let rate = sp.rate.abs().max(1e-9);
            if sp.reverse {
                sin.scale(1.0 / rate)
            } else {
                (len - sin - it.source_span()).max(Time::ZERO).scale(1.0 / rate)
            }
        }
        (Some(sin), None) if len < Time::MAX => (len - sin - it.duration).max(Time::ZERO),
        // Time remapped: past the last key the clip plays on at the speed it ended on, so it
        // can extend until that runs out of media (a hold can extend without limit).
        (Some(sin), Some(sp)) if !sp.remap.is_empty() && len < Time::MAX => {
            let r = sp.remap_end_rate();
            let end = sp.map(sin, it.duration, it.duration);
            if r > 0.0 {
                (len - end).max(Time::ZERO).scale(1.0 / r)
            } else if r < 0.0 {
                end.max(Time::ZERO).scale(1.0 / -r)
            } else {
                Time::MAX
            }
        }
        _ => Time::MAX,
    }
}

impl Project {
    /// Media handles of an item in sequence time: how far its head could extend earlier and
    /// its tail later before running out of source media. `Time::MAX` where there's no limit
    /// (stills, titles, generators, adjustment items, remapped speed).
    pub fn handles(&self, it: &Item) -> (Time, Time) {
        (head_room_of(self, it), tail_room_of(self, it))
    }
}

/// How much an item may shrink before it hits `MIN_DURATION` (never negative, so a clamp range
/// stays the right way round even for tiny pieces).
fn shrink_room(it: &Item) -> Time {
    (it.duration - MIN_DURATION).max(Time::ZERO)
}

/// Scale an item's keyframes and markers (its length changed with speed).
pub(crate) fn scale_item_keys(item: &mut Item, k: f64) {
    for e in &mut item.effects {
        for p in e.params.values_mut() {
            for key in &mut p.keys {
                key.t = key.t.scale(k);
            }
        }
    }
    for m in &mut item.markers {
        m.time = m.time.scale(k);
    }
}

/// Whether an item may sit on a track of this kind.
pub fn item_fits_track(item: &Item, kind: TrackKind) -> bool {
    match (&item.kind, kind) {
        (ItemKind::Media { stream: Stream::Video, .. }, TrackKind::Video) => true,
        (ItemKind::Media { stream: Stream::Audio { .. }, .. }, TrackKind::Audio) => true,
        (ItemKind::Media { .. }, _) => false,
        (ItemKind::Nested { .. }, _) | (ItemKind::Multicam { .. }, _) => true,
        (_, TrackKind::Video) => true,
        (_, TrackKind::Audio) => false,
    }
}

/// Old link to new link for the right-hand pieces of one cut. Share one across tracks for the
/// same cut so the pieces stay linked to each other.
pub(crate) type Relink = HashMap<LinkId, LinkId>;

/// Split the item covering `at` on this track; returns the right piece id. `relink` maps an
/// old link id to the new link the right-hand pieces share.
pub(crate) fn split_on_track(t: &mut Track, at: Time, ids: &IdCounter, relink: &mut Relink) -> Option<ItemId> {
    let i = t.item_at(at)?;
    if t.items[i].start == at {
        return None;
    }
    let mut right = split_item(&mut t.items[i], at, ids);
    if let Some(l) = right.link {
        right.link = Some(*relink.entry(l).or_insert_with(|| ids.next()));
    }
    let id = right.id;
    t.items.insert(i + 1, right);
    Some(id)
}

/// Remove everything inside `range` on one track. Pass the same two maps for every track of one
/// edit: the far edge is cut first, so the pieces left after the range stay linked across tracks.
pub(crate) fn clear_on_track_linked(t: &mut Track, range: TimeRange, ids: &IdCounter, end_map: &mut Relink, start_map: &mut Relink) {
    split_on_track(t, range.end, ids, end_map);
    split_on_track(t, range.start, ids, start_map);
    t.items.retain(|i| !(i.start >= range.start && i.end() <= range.end));
    t.transitions.retain(|x| !(x.at > range.start && x.at < range.end));
    tidy_transitions(t);
}

pub(crate) fn clear_on_track(t: &mut Track, range: TimeRange, ids: &IdCounter) {
    clear_on_track_linked(t, range, ids, &mut HashMap::new(), &mut HashMap::new());
}

/// Move every item (and transition) starting at or after `at` by `d`.
pub(crate) fn shift_from(t: &mut Track, at: Time, d: Time) {
    for i in &mut t.items {
        if i.start >= at {
            i.start += d;
        }
    }
    for x in &mut t.transitions {
        if x.at >= at {
            x.at += d;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::*;

    fn secs(s: f64) -> Time {
        Time::from_secs(s)
    }

    fn project_with_media(len: f64) -> (Project, SequenceId, MediaId) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: "x.mp4".into(),
            name: "x".into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Video,
                duration: secs(len),
                video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }),
                audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
                container: "mp4".into(),
                creation_time: None,
                timecode: None,
                file_size: 0,
            },
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        });
        (p, seq, id)
    }

    fn v1a1(p: &Project, seq: SequenceId) -> (TrackId, TrackId) {
        let s = p.sequence(seq).unwrap();
        (s.video_tracks[0].id, s.audio_tracks[0].id)
    }

    #[test]
    fn add_split_ripple() {
        let (mut p, seq, m) = project_with_media(10.0);
        let (v1, a1) = v1a1(&p, seq);
        let ids = p.add_clip(seq, m, Some(TimeRange::at(secs(2.0), secs(4.0))), secs(0.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        assert_eq!(ids.len(), 2);
        let right = p.split_at(seq, &[], secs(1.0)).unwrap();
        assert_eq!(right.len(), 2);
        let s = p.sequence(seq).unwrap();
        let r = s.item(right[0]).unwrap();
        assert_eq!(r.source_in(), Some(secs(3.0)));
        assert_eq!(r.start, secs(1.0));
        // Right pieces are linked to each other, not to the left pieces.
        let rl = s.item(right[1]).unwrap().link;
        assert_eq!(r.link, rl);
        assert_ne!(r.link, s.item(ids[0]).unwrap().link);
        // Ripple delete the left pair; right pair moves to 0.
        let left = p.expand_linked(seq, &[ids[0]]);
        p.remove_items(seq, &left, true).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.item(right[0]).unwrap().start, Time::ZERO);
        assert_eq!(s.duration(), secs(3.0));
    }

    #[test]
    fn overwrite_and_insert() {
        let (mut p, seq, m) = project_with_media(10.0);
        let (v1, _) = v1a1(&p, seq);
        p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(6.0))), Time::ZERO, Some(v1), None, PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(2.0))), secs(2.0), Some(v1), None, PlaceMode::Overwrite).unwrap();
        assert_eq!(p.sequence(seq).unwrap().video_tracks[0].items.len(), 3);
        assert_eq!(p.sequence(seq).unwrap().duration(), secs(6.0));
        p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(1.0))), secs(1.0), Some(v1), None, PlaceMode::Insert).unwrap();
        assert_eq!(p.sequence(seq).unwrap().duration(), secs(7.0));
        assert_eq!(p.sequence(seq).unwrap().video_tracks[0].items.len(), 5);
    }

    #[test]
    fn trims_clamp_to_media() {
        let (mut p, seq, m) = project_with_media(10.0);
        let (v1, _) = v1a1(&p, seq);
        let ids = p.add_clip(seq, m, Some(TimeRange::at(secs(1.0), secs(4.0))), secs(5.0), Some(v1), None, PlaceMode::Overwrite).unwrap();
        // Head can extend only 1s (source starts at 1s).
        let d = p.trim(seq, ids[0], Edge::Head, secs(-3.0), TrimMode::Normal).unwrap();
        assert_eq!(d, secs(-1.0));
        // Tail can extend to the end of the 10s file: source now 0..5, 5s left.
        let d = p.trim(seq, ids[0], Edge::Tail, secs(20.0), TrimMode::Normal).unwrap();
        assert_eq!(d, secs(5.0));
        let it = p.sequence(seq).unwrap().item(ids[0]).unwrap().clone();
        assert_eq!(it.source_in(), Some(Time::ZERO));
        assert_eq!(it.duration, secs(10.0));
    }

    #[test]
    fn roll_and_slide() {
        let (mut p, seq, m) = project_with_media(30.0);
        let (v1, _) = v1a1(&p, seq);
        let a = p.add_clip(seq, m, Some(TimeRange::at(secs(5.0), secs(5.0))), Time::ZERO, Some(v1), None, PlaceMode::Overwrite).unwrap()[0];
        let b = p.add_clip(seq, m, Some(TimeRange::at(secs(5.0), secs(5.0))), secs(5.0), Some(v1), None, PlaceMode::Overwrite).unwrap()[0];
        let c = p.add_clip(seq, m, Some(TimeRange::at(secs(5.0), secs(5.0))), secs(10.0), Some(v1), None, PlaceMode::Overwrite).unwrap()[0];
        assert_eq!(p.trim(seq, a, Edge::Tail, secs(1.0), TrimMode::Roll).unwrap(), secs(1.0));
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.item(b).unwrap().start, secs(6.0));
        assert_eq!(s.item(b).unwrap().source_in(), Some(secs(6.0)));
        assert_eq!(p.slide(seq, b, secs(-0.5)).unwrap(), secs(-0.5));
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.item(a).unwrap().duration, secs(5.5));
        assert_eq!(s.item(c).unwrap().start, secs(9.5));
        assert_eq!(s.duration(), secs(15.0));
    }

    #[test]
    fn undo_restores() {
        let (mut p, seq, m) = project_with_media(10.0);
        let (v1, a1) = v1a1(&p, seq);
        let mut h = crate::History::default();
        h.apply("add", &mut p, |p| p.add_clip(seq, m, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite)).unwrap();
        assert_eq!(p.sequence(seq).unwrap().items().count(), 2);
        assert!(h.undo(&mut p));
        assert_eq!(p.sequence(seq).unwrap().items().count(), 0);
        assert!(h.redo(&mut p));
        assert_eq!(p.sequence(seq).unwrap().items().count(), 2);
    }
}
