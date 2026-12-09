//! Timeline edits: split, overwrite, insert, remove, ripple, move, trim, roll, slip, slide,
//! rate stretch, speed, close gaps, and adding clips from the bin.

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

fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

/// Locate an item: (is_video, track index, item index).
fn locate(seq: &Sequence, id: ItemId) -> Option<(bool, usize, usize)> {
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

fn track_at(seq: &mut Sequence, video: bool, ti: usize) -> &mut Track {
    if video { &mut seq.video_tracks[ti] } else { &mut seq.audio_tracks[ti] }
}

fn shift_item_keys(item: &mut Item, d: Time) {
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
fn move_head(item: &mut Item, d: Time) {
    item.start += d;
    item.duration -= d;
    match &mut item.kind {
        ItemKind::Media { source_in, speed, .. } | ItemKind::Nested { source_in, speed, .. } => {
            if !speed.remap.is_empty() {
                for k in &mut speed.remap {
                    k.t -= d;
                }
            } else if !speed.reverse {
                *source_in += d.scale(speed.rate);
            }
        }
        ItemKind::Multicam { source_in, .. } => *source_in += d,
        _ => {}
    }
    shift_item_keys(item, -d);
}

/// Move the tail by `d`. Reversed clips show the end of their source range first, so their
/// source_in moves when the tail does.
fn move_tail(item: &mut Item, d: Time) {
    item.duration += d;
    if let ItemKind::Media { source_in, speed, .. } | ItemKind::Nested { source_in, speed, .. } = &mut item.kind {
        if speed.reverse && speed.remap.is_empty() {
            *source_in -= d.scale(speed.rate.abs());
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
            }
        }
        let id = item.id;
        let t = s.track_mut(track).unwrap();
        let pos = t.items.partition_point(|i| i.start < item.start);
        t.items.insert(pos, item);
        Ok(id)
    }

    /// Delete items. With `ripple`, later items on the same track slide left to close each gap.
    /// Pass linked ids too (`expand_linked`) to take a clip's audio with it.
    pub fn remove_items(&mut self, seq: SequenceId, ids_in: &[ItemId], ripple: bool) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        for t in s.tracks_mut() {
            let mut doomed: Vec<(Time, Time)> =
                t.items.iter().filter(|i| ids_in.contains(&i.id)).map(|i| (i.start, i.duration)).collect();
            if doomed.is_empty() {
                continue;
            }
            if t.locked {
                return Err(EditError::Locked);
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
        }
        Ok(())
    }

    /// Cut `range` out of the sequence and close the hole (extract). Applies to `tracks`, or
    /// to every unlocked track when empty, so sync is kept. Sequence markers inside go too.
    pub fn ripple_delete_range(&mut self, seq: SequenceId, range: TimeRange, tracks: &[TrackId]) -> EditResult<()> {
        if range.is_empty() {
            return Ok(());
        }
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let d = range.duration();
        for t in s.tracks_mut() {
            if t.locked || (!tracks.is_empty() && !tracks.contains(&t.id)) {
                continue;
            }
            clear_on_track(t, range, ids);
            shift_from(t, range.end, -d);
        }
        if tracks.is_empty() {
            s.markers.retain(|m| !range.contains(m.time));
            for m in &mut s.markers {
                if m.time >= range.end {
                    m.time -= d;
                }
            }
            for c in &mut s.captions {
                c.cues.retain(|q| !(q.start >= range.start && q.end <= range.end));
                for q in &mut c.cues {
                    if q.start >= range.end {
                        q.start -= d;
                        q.end -= d;
                        for w in &mut q.words {
                            w.start -= d;
                            w.end -= d;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Open a gap of `d` at `at` on `tracks` (all unlocked when empty).
    pub fn insert_gap(&mut self, seq: SequenceId, at: Time, d: Time, tracks: &[TrackId]) -> EditResult<()> {
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let mut relink = HashMap::new();
        for t in s.tracks_mut() {
            if t.locked || (!tracks.is_empty() && !tracks.contains(&t.id)) {
                continue;
            }
            split_on_track(t, at, ids, &mut relink);
            shift_from(t, at, d);
        }
        Ok(())
    }

    /// Move items by `delta` in time and `track_delta` tracks (positive = up for video, down
    /// for audio). Items keep their kind of track. Lands with overwrite or insert.
    pub fn move_items(&mut self, seq: SequenceId, items: &[ItemId], delta: Time, track_delta: i32, mode: PlaceMode) -> EditResult<()> {
        let s = self.seq(seq)?;
        let mut taken: Vec<(bool, usize, Item)> = Vec::new();
        for id in items {
            let (v, ti, ii) = locate(s, *id).ok_or_else(|| not_found(id))?;
            let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
            if t.locked {
                return Err(EditError::Locked);
            }
            taken.push((v, ti, t.items[ii].clone()));
        }
        let (nv, na) = (s.video_tracks.len() as i32, s.audio_tracks.len() as i32);
        let mut dest = Vec::new();
        for (v, ti, it) in &taken {
            let n = if *v { nv } else { na };
            let to = *ti as i32 + track_delta;
            if to < 0 || to >= n {
                return Err(EditError::Invalid("no track there".into()));
            }
            let tid = if *v { s.video_tracks[to as usize].id } else { s.audio_tracks[to as usize].id };
            let mut moved = it.clone();
            moved.start = (moved.start + delta).max(Time::ZERO);
            dest.push((tid, moved));
        }
        self.remove_items(seq, items, false)?;
        dest.sort_by_key(|(_, i)| i.start);
        for (tid, it) in dest {
            self.place_item(seq, tid, it, mode)?;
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
        let (head_room, tail_room) = if reversed { (src_after, src_before) } else { (src_before, src_after) };

        let mut d = delta;
        match (edge, mode) {
            (Edge::Head, TrimMode::Normal) => {
                let min = -(head_room.min(it.start - prev.map(|p| p.end()).unwrap_or(Time::ZERO)));
                d = d.clamp(min, it.duration - MIN_DURATION);
            }
            (Edge::Tail, TrimMode::Normal) => {
                let gap = next.map(|n| n.start - it.end()).unwrap_or(Time::MAX);
                d = d.clamp(-(it.duration - MIN_DURATION), tail_room.min(gap));
            }
            (Edge::Head, TrimMode::Ripple) => {
                d = d.clamp(-head_room, it.duration - MIN_DURATION);
            }
            (Edge::Tail, TrimMode::Ripple) => {
                d = d.clamp(-(it.duration - MIN_DURATION), tail_room);
            }
            (Edge::Tail, TrimMode::Roll) => {
                let n = next.filter(|n| n.start == it.end()).ok_or_else(|| EditError::Invalid("no adjacent item to roll with".into()))?;
                let n_head_room = head_room_of(self, n);
                d = d.clamp(-(it.duration - MIN_DURATION).min(n_head_room), tail_room.min(n.duration - MIN_DURATION));
            }
            (Edge::Head, TrimMode::Roll) => {
                let p = prev.filter(|p| p.end() == it.start).ok_or_else(|| EditError::Invalid("no adjacent item to roll with".into()))?;
                let p_tail_room = tail_room_of(self, p);
                d = d.clamp(-(head_room.min(p.duration - MIN_DURATION)), (it.duration - MIN_DURATION).min(p_tail_room));
            }
        }
        if d == Time::ZERO {
            return Ok(d);
        }
        let s = self.seq_mut(seq)?;
        let t = track_at(s, v, ti);
        match (edge, mode) {
            (Edge::Head, TrimMode::Normal) => move_head(&mut t.items[ii], d),
            (Edge::Tail, TrimMode::Normal) => move_tail(&mut t.items[ii], d),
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
            lo = lo.max(-(p.duration - MIN_DURATION));
            hi = hi.min(tail_room_of(self, p));
        } else if ii > 0 {
            lo = lo.max(-(it.start - t.items[ii - 1].end()));
        }
        if let Some(n) = next {
            hi = hi.min(n.duration - MIN_DURATION);
            lo = lo.max(-head_room_of(self, n));
        } else if let Some(n) = t.items.get(ii + 1) {
            hi = hi.min(n.start - it.end());
        }
        let d = delta.clamp(lo, hi);
        if d == Time::ZERO {
            return Ok(d);
        }
        let (has_prev, has_next) = (prev.is_some(), next.is_some());
        let s = self.seq_mut(seq)?;
        let t = track_at(s, v, ti);
        t.items[ii].start += d;
        if has_prev {
            move_tail(&mut t.items[ii - 1], d);
        }
        if has_next {
            move_head(&mut t.items[ii + 1], d);
        }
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
        let limit = t.items.get(ii + 1).map(|n| n.start - it.start).unwrap_or(Time::MAX);
        let nd = new_duration.clamp(MIN_DURATION, limit);
        let old = it.duration;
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
        let k = nd.0 as f64 / old.0 as f64;
        for e in &mut it.effects {
            for p in e.params.values_mut() {
                for key in &mut p.keys {
                    key.t = key.t.scale(k);
                }
            }
        }
        it.duration = nd;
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
        let span = it.source_span();
        let old_end = it.end();
        let mut nd = span.scale(1.0 / rate).max(MIN_DURATION);
        let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
        if t.locked {
            return Err(EditError::Locked);
        }
        if !ripple {
            if let Some(n) = t.items.get(ii + 1) {
                nd = nd.min(n.start - it.start);
            }
        }
        let s = self.seq_mut(seq)?;
        let t = track_at(s, v, ti);
        let it = &mut t.items[ii];
        if let ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. } = &mut it.kind {
            speed.rate = rate;
            speed.reverse = reverse;
            speed.remap.clear();
        }
        it.duration = nd;
        let new_end = it.end();
        if ripple && new_end != old_end {
            shift_from(t, old_end, new_end - old_end);
        }
        Ok(())
    }

    /// Insert a freeze frame of `duration` at `at` inside an item (splits it and holds the
    /// frame at `at`). Returns the freeze item's id.
    pub fn freeze_frame(&mut self, seq: SequenceId, id: ItemId, at: Time, duration: Time) -> EditResult<ItemId> {
        let s = self.seq(seq)?;
        let it = s.item(id).ok_or_else(|| not_found(id))?;
        let track = s.track_of(id).unwrap().id;
        let src = it.source_time(at - it.start).ok_or_else(|| EditError::Invalid("nothing to freeze".into()))?;
        let mut frozen = it.clone();
        frozen.id = self.alloc();
        frozen.start = at;
        frozen.duration = duration;
        frozen.link = None;
        frozen.markers.clear();
        for e in &mut frozen.effects {
            e.id = self.alloc();
        }
        if let ItemKind::Media { source_in, speed, .. } | ItemKind::Nested { source_in, speed, .. } = &mut frozen.kind {
            *source_in = src;
            *speed = Speed { rate: 0.0, ..Speed::default() };
        }
        self.split_track_at(seq, track, at)?;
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
        let r = range.unwrap_or(full);
        if r.duration() < MIN_DURATION {
            return Err(EditError::Invalid("range too short".into()));
        }
        let has_v = info.video.is_some() && want_video;
        let has_a = !info.audio.is_empty() && want_audio;
        let link: Option<LinkId> = (has_v && has_a).then(|| self.alloc());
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
        _ => Time::MAX,
    }
}

fn item_fits_track(item: &Item, kind: TrackKind) -> bool {
    match (&item.kind, kind) {
        (ItemKind::Media { stream: Stream::Video, .. }, TrackKind::Video) => true,
        (ItemKind::Media { stream: Stream::Audio { .. }, .. }, TrackKind::Audio) => true,
        (ItemKind::Media { .. }, _) => false,
        (ItemKind::Nested { .. }, _) | (ItemKind::Multicam { .. }, _) => true,
        (_, TrackKind::Video) => true,
        (_, TrackKind::Audio) => false,
    }
}

/// Split the item covering `at` on this track; returns the right piece id. `relink` maps an
/// old link id to the new link the right-hand pieces share.
fn split_on_track(t: &mut Track, at: Time, ids: &IdCounter, relink: &mut HashMap<LinkId, LinkId>) -> Option<ItemId> {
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

fn clear_on_track(t: &mut Track, range: TimeRange, ids: &IdCounter) {
    let mut relink = HashMap::new();
    split_on_track(t, range.start, ids, &mut relink);
    split_on_track(t, range.end, ids, &mut relink);
    t.items.retain(|i| !(i.start >= range.start && i.end() <= range.end));
    t.transitions.retain(|x| !(x.at > range.start && x.at < range.end));
}

/// Move every item (and transition) starting at or after `at` by `d`.
fn shift_from(t: &mut Track, at: Time, d: Time) {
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
