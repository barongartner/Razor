//! Auditions (Final Cut): an item on the timeline with alternate takes. The item always holds
//! the active take, so the renderer, the audio engine, export and every other op see an
//! ordinary item; the other takes wait in `Sequence::auditions`. Switching swaps the item's
//! content with a waiting take in place (same id, start, link, group and track). Finalize
//! keeps the active take and throws the others away.
//!
//! A take keeps its own length. When it is switched in, it gets its own length or the room up
//! to the next item on the track, whichever is shorter, so switching never covers a neighbour.

use super::common::*;
use crate::ids::*;
use crate::media::Label;
use crate::project::{IdCounter, Project};
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::validate::Check;
use crate::{EditError, EditResult};
use serde::{Deserialize, Serialize};

/// A take waiting in an audition: everything about an item except where it sits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuditionTake {
    pub id: TakeId,
    pub name: String,
    /// The take's own length (it may be shortened to fit when it is switched in).
    pub duration: Time,
    pub kind: ItemKind,
    #[serde(default)]
    pub effects: Vec<EffectInstance>,
    #[serde(default)]
    pub label: Label,
    /// Markers in take-local time.
    #[serde(default)]
    pub markers: Vec<Marker>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Audition {
    /// The timeline item that shows the active take.
    pub item: ItemId,
    /// Id of the take the item shows now.
    pub active: TakeId,
    /// The waiting takes, in browse order.
    pub alternates: Vec<AuditionTake>,
}

/// One take as the UI and Claude see it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TakeInfo {
    pub id: TakeId,
    pub name: String,
    pub duration: Time,
    pub active: bool,
}

impl AuditionTake {
    /// The take's content with fresh effect, generator and marker ids.
    fn from_item(it: &Item, id: TakeId, ids: &IdCounter) -> AuditionTake {
        let mut kind = it.kind.clone();
        if let ItemKind::Generator(g) = &mut kind {
            g.id = ids.next();
        }
        AuditionTake {
            id,
            name: it.name.clone(),
            duration: it.duration,
            kind,
            effects: it.effects.iter().map(|e| EffectInstance { id: ids.next(), ..e.clone() }).collect(),
            label: it.label,
            markers: it.markers.iter().map(|m| Marker { id: ids.next(), ..m.clone() }).collect(),
        }
    }

    /// An item carrying this take's content (used for checks; no ids are allocated).
    fn as_item(&self, id: ItemId, start: Time) -> Item {
        Item {
            id,
            name: self.name.clone(),
            start,
            duration: self.duration,
            kind: self.kind.clone(),
            effects: self.effects.clone(),
            enabled: true,
            link: None,
            group: None,
            label: self.label,
            markers: self.markers.clone(),
        }
    }
}

impl Sequence {
    /// The audition on an item, if it has one.
    pub fn audition(&self, item: ItemId) -> Option<&Audition> {
        self.auditions.iter().find(|a| a.item == item && self.item(item).is_some())
    }
}

impl Project {
    /// The takes of an auditioned item: the active one first, then the waiting ones.
    pub fn audition_takes(&self, seq: SequenceId, item: ItemId) -> EditResult<Vec<TakeInfo>> {
        let s = self.seq(seq)?;
        let it = s.item(item).ok_or_else(|| not_found(item))?;
        let a = s.audition(item).ok_or_else(|| invalid(format!("{item} is not an audition")))?;
        let mut out = vec![TakeInfo { id: a.active, name: it.name.clone(), duration: it.duration, active: true }];
        out.extend(a.alternates.iter().map(|t| TakeInfo { id: t.id, name: t.name.clone(), duration: t.duration, active: false }));
        Ok(out)
    }

    /// Check a take may go on the item's track (kind and nesting) before it is stored.
    fn check_take(&self, seq: SequenceId, item: ItemId, take: &AuditionTake) -> EditResult<()> {
        let s = self.seq(seq)?;
        let t = s.track_of(item).ok_or_else(|| not_found(item))?;
        if t.locked {
            return Err(EditError::Locked);
        }
        if take.duration < super::MIN_DURATION {
            return Err(invalid("take too short"));
        }
        if !super::item_fits_track(&take.as_item(item, Time::ZERO), t.kind) {
            return Err(invalid("that take doesn't belong on this kind of track"));
        }
        if let ItemKind::Nested { sequence, .. } = &take.kind {
            if *sequence == seq || self.contains_sequence(*sequence, seq) {
                return Err(invalid("a sequence can't be put inside itself"));
            }
        }
        Ok(())
    }

    fn push_take(&mut self, seq: SequenceId, item: ItemId, take: AuditionTake) -> EditResult<TakeId> {
        self.check_take(seq, item, &take)?;
        let tid = take.id;
        let has = self.seq(seq)?.auditions.iter().any(|a| a.item == item);
        let first: Option<TakeId> = (!has).then(|| self.alloc());
        let s = self.seq_mut(seq)?;
        match s.auditions.iter_mut().find(|a| a.item == item) {
            Some(a) => a.alternates.push(take),
            None => s.auditions.push(Audition { item, active: first.unwrap(), alternates: vec![take] }),
        }
        Ok(tid)
    }

    /// Add another timeline item as a take of `item` (Final Cut "Add to Audition"). With
    /// `remove_source` the other item leaves the timeline.
    pub fn add_audition_take_from_item(&mut self, seq: SequenceId, item: ItemId, other: ItemId, remove_source: bool) -> EditResult<TakeId> {
        if item == other {
            return Err(invalid("an item can't be a take of itself"));
        }
        let s = self.seq(seq)?;
        s.item(item).ok_or_else(|| not_found(item))?;
        let src = s.item(other).ok_or_else(|| not_found(other))?.clone();
        let take = AuditionTake::from_item(&src, self.alloc(), self.ids());
        let id = self.push_take(seq, item, take)?;
        if remove_source {
            self.remove_items(seq, &[other], false)?;
        }
        Ok(id)
    }

    /// Add a piece of bin media as a take. `range` is source time (None: the whole file). The
    /// take uses the picture on a video track and the first sound stream on an audio track.
    pub fn add_audition_take_from_media(&mut self, seq: SequenceId, item: ItemId, media: crate::ids::MediaId, range: Option<TimeRange>) -> EditResult<TakeId> {
        let kind = self.seq(seq)?.track_of(item).ok_or_else(|| not_found(item))?.kind;
        let video = kind == TrackKind::Video;
        let (v, a) = self.make_clip(media, range, Time::ZERO, video, !video)?;
        let it = if video { v } else { a.into_iter().next() };
        let it = it.ok_or_else(|| invalid(format!("that file has no {}", if video { "picture" } else { "sound" })))?;
        let take = AuditionTake::from_item(&it, self.alloc(), self.ids());
        self.push_take(seq, item, take)
    }

    /// Copy the active take as a new waiting take (Final Cut "Duplicate as Audition"), to try
    /// other effects on the same shot.
    pub fn duplicate_audition_take(&mut self, seq: SequenceId, item: ItemId) -> EditResult<TakeId> {
        let src = self.seq(seq)?.item(item).ok_or_else(|| not_found(item))?.clone();
        let mut take = AuditionTake::from_item(&src, self.alloc(), self.ids());
        take.name = format!("{} Copy", src.name);
        self.push_take(seq, item, take)
    }

    /// Show another take in the item's place. The take that was showing waits in its spot.
    pub fn switch_audition_take(&mut self, seq: SequenceId, item: ItemId, take: TakeId) -> EditResult<()> {
        let s = self.seq(seq)?;
        let a = s.audition(item).ok_or_else(|| invalid(format!("{item} is not an audition")))?;
        if a.active == take {
            return Ok(());
        }
        let ti = a.alternates.iter().position(|t| t.id == take).ok_or_else(|| not_found(take))?;
        let new_take = a.alternates[ti].clone();
        self.check_take(seq, item, &new_take)?;
        let active = a.active;
        let s = self.seq_mut(seq)?;
        let (video, tix, ii) = super::timeline::locate(s, item).ok_or_else(|| not_found(item))?;
        let t = super::timeline::track_at(s, video, tix);
        let room = t.items.get(ii + 1).map(|n| n.start - t.items[ii].start).unwrap_or(Time::MAX);
        let it = &mut t.items[ii];
        let old_end = it.end();
        let waiting = AuditionTake {
            id: active,
            name: it.name.clone(),
            duration: it.duration,
            kind: it.kind.clone(),
            effects: std::mem::take(&mut it.effects),
            label: it.label,
            markers: std::mem::take(&mut it.markers),
        };
        it.name = new_take.name;
        it.duration = new_take.duration.min(room);
        it.kind = new_take.kind;
        it.effects = new_take.effects;
        it.label = new_take.label;
        it.markers = new_take.markers;
        it.markers.retain(|m| m.time < it.duration);
        let new_end = it.end();
        follow_edges(t, &[(old_end, new_end)]);
        let a = s.auditions.iter_mut().find(|a| a.item == item).unwrap();
        a.active = take;
        a.alternates[ti] = waiting;
        Ok(())
    }

    /// Step to the next (or previous) take in browse order, wrapping around. Returns the take
    /// now showing.
    pub fn cycle_audition_take(&mut self, seq: SequenceId, item: ItemId, forward: bool) -> EditResult<TakeId> {
        let takes = self.audition_takes(seq, item)?;
        let n = takes.len();
        if n < 2 {
            return Ok(takes[0].id);
        }
        // The waiting takes are a ring; the active one sits before the first of them.
        let next = if forward { takes[1].id } else { takes[n - 1].id };
        self.switch_audition_take(seq, item, next)?;
        if forward {
            // Keep browse order: the take just left goes to the back of the line.
            let s = self.seq_mut(seq)?;
            let a = s.auditions.iter_mut().find(|a| a.item == item).unwrap();
            let left = a.alternates.remove(0);
            a.alternates.push(left);
        } else {
            let s = self.seq_mut(seq)?;
            let a = s.auditions.iter_mut().find(|a| a.item == item).unwrap();
            let left = a.alternates.pop().unwrap();
            a.alternates.insert(0, left);
        }
        Ok(next)
    }

    /// Drop a waiting take. The last one going ends the audition.
    pub fn remove_audition_take(&mut self, seq: SequenceId, item: ItemId, take: TakeId) -> EditResult<()> {
        let s = self.seq(seq)?;
        let a = s.audition(item).ok_or_else(|| invalid(format!("{item} is not an audition")))?;
        if a.active == take {
            return Err(invalid("switch to another take before removing the one showing"));
        }
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let s = self.seq_mut(seq)?;
        let a = s.auditions.iter_mut().find(|a| a.item == item).unwrap();
        let n = a.alternates.len();
        a.alternates.retain(|t| t.id != take);
        if n == a.alternates.len() {
            return Err(not_found(take));
        }
        s.auditions.retain(|a| !a.alternates.is_empty());
        Ok(())
    }

    /// Keep the take showing and throw the others away (Final Cut "Finalize Audition").
    pub fn finalize_audition(&mut self, seq: SequenceId, item: ItemId) -> EditResult<()> {
        let s = self.seq(seq)?;
        s.audition(item).ok_or_else(|| invalid(format!("{item} is not an audition")))?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        self.seq_mut(seq)?.auditions.retain(|a| a.item != item);
        Ok(())
    }

    pub(crate) fn validate_auditions(&self, s: &Sequence, c: &mut Check) {
        let mut items = std::collections::HashSet::new();
        for a in &s.auditions {
            let an = format!("sequence {} audition on {}", s.name, a.item);
            if !items.insert(a.item) {
                c.err(format!("{an}: item has two auditions"));
            }
            c.id("take", a.active.0, &an);
            if a.alternates.is_empty() {
                c.err(format!("{an}: no waiting takes"));
            }
            let track = s.track_of(a.item).map(|t| t.kind);
            for t in &a.alternates {
                let tn = format!("{an} take {} ({})", t.id, t.name);
                c.id("take", t.id.0, &tn);
                for e in &t.effects {
                    c.id("effect", e.id.0, &tn);
                }
                if let ItemKind::Generator(g) = &t.kind {
                    c.id("effect", g.id.0, &tn);
                }
                for m in &t.markers {
                    c.id("marker", m.id.0, &tn);
                }
                if t.duration <= Time::ZERO {
                    c.err(format!("{tn}: no length"));
                }
                let as_item = t.as_item(a.item, Time::ZERO);
                // Stale entries (the item is gone) still need real sources and unique ids.
                let kind = track.unwrap_or(if matches!(t.kind, ItemKind::Media { stream: Stream::Audio { .. }, .. }) { TrackKind::Audio } else { TrackKind::Video });
                if track.is_some() && !super::item_fits_track(&as_item, kind) {
                    c.err(format!("{tn}: doesn't belong on a {kind:?} track"));
                }
                self.validate_item_refs(s, &as_item, kind, &tn, c);
            }
        }
    }
}

/// Copies of a sequence get their own auditions: take ids, effect ids and marker ids are fresh
/// and each audition follows its item to the copy. `items` maps old item ids to new ones.
pub(crate) fn copy_auditions(auds: &[Audition], items: &std::collections::HashMap<ItemId, ItemId>, ids: &IdCounter) -> Vec<Audition> {
    auds.iter()
        .filter_map(|a| {
            let item = *items.get(&a.item)?;
            let alternates = a
                .alternates
                .iter()
                .map(|t| {
                    let mut kind = t.kind.clone();
                    if let ItemKind::Generator(g) = &mut kind {
                        g.id = ids.next();
                    }
                    AuditionTake {
                        id: ids.next(),
                        kind,
                        effects: t.effects.iter().map(|e| EffectInstance { id: ids.next(), ..e.clone() }).collect(),
                        markers: t.markers.iter().map(|m| Marker { id: ids.next(), ..m.clone() }).collect(),
                        ..t.clone()
                    }
                })
                .collect();
            Some(Audition { item, active: ids.next(), alternates })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::ops::PlaceMode;
    use crate::testutil::*;

    /// Clip A (4 s) on V1 at 0 and a title at 10 s, plus media B (8 s) and C (2 s).
    fn setup() -> (Project, SequenceId, ItemId, MediaId, MediaId, TrackId) {
        let (mut p, seq, m) = project();
        let b = add_media(&mut p, "b", 8.0, true, 1);
        let cm = add_media(&mut p, "c", 2.0, true, 0);
        let (v, _) = tracks(&p, seq);
        let ids = p.add_clip(seq, m, Some(TimeRange::at(secs(1.0), secs(4.0))), Time::ZERO, Some(v[0]), None, PlaceMode::Overwrite).unwrap();
        p.add_text(seq, v[0], secs(6.0), secs(2.0), "next").unwrap();
        (p, seq, ids[0], b, cm, v[0])
    }

    fn media_of(p: &Project, seq: SequenceId, item: ItemId) -> MediaId {
        p.seq(seq).unwrap().item(item).unwrap().media().unwrap()
    }

    #[test]
    fn switch_in_place_and_back() {
        let (mut p, seq, a, b, _, v1) = setup();
        let orig = media_of(&p, seq, a);
        let tb = p.add_audition_take_from_media(seq, a, b, Some(TimeRange::at(secs(2.0), secs(3.0)))).unwrap();
        assert_valid(&p);
        let takes = p.audition_takes(seq, a).unwrap();
        assert_eq!(takes.len(), 2);
        assert!(takes[0].active);
        p.switch_audition_take(seq, a, tb).unwrap();
        assert_valid(&p);
        let it = p.seq(seq).unwrap().item(a).unwrap().clone();
        assert_eq!(it.media(), Some(b));
        assert_eq!(it.source_in(), Some(secs(2.0)));
        assert_eq!(it.duration, secs(3.0));
        assert_eq!(it.start, Time::ZERO);
        // Back to the first take: its own 4 s length returns.
        let first = p.audition_takes(seq, a).unwrap()[1].id;
        p.switch_audition_take(seq, a, first).unwrap();
        assert_valid(&p);
        assert_eq!(media_of(&p, seq, a), orig);
        assert_eq!(layout(&p, seq, v1)[0], (0.0, 4.0));
    }

    #[test]
    fn longer_take_stops_at_the_neighbour() {
        let (mut p, seq, a, b, _, v1) = setup();
        let tb = p.add_audition_take_from_media(seq, a, b, None).unwrap();
        p.switch_audition_take(seq, a, tb).unwrap();
        assert_valid(&p);
        assert_eq!(layout(&p, seq, v1), vec![(0.0, 6.0), (6.0, 2.0)]);
        // The waiting take keeps its own 4 s length; the take showing remembers 8 s.
        let takes = p.audition_takes(seq, a).unwrap();
        assert_eq!(takes[1].duration, secs(4.0));
    }

    #[test]
    fn take_from_item_removes_source_and_copies_effects() {
        let (mut p, seq, a, b, _, v1) = setup();
        let (vt, _) = tracks(&p, seq);
        let other = p.add_clip(seq, b, Some(TimeRange::at(Time::ZERO, secs(2.0))), secs(20.0), Some(vt[1]), None, PlaceMode::Overwrite).unwrap()[0];
        let blur = p.add_effect(seq, other, "razor.blur.gaussian", None).unwrap();
        let tk = p.add_audition_take_from_item(seq, a, other, true).unwrap();
        assert_valid(&p);
        assert!(p.seq(seq).unwrap().item(other).is_none());
        p.switch_audition_take(seq, a, tk).unwrap();
        assert_valid(&p);
        let it = p.seq(seq).unwrap().item(a).unwrap();
        assert!(it.effects.iter().any(|e| e.kind == "razor.blur.gaussian" && e.id != blur));
        assert_eq!(layout(&p, seq, v1)[0], (0.0, 2.0));
    }

    #[test]
    fn audio_take_on_audio_track_and_wrong_kinds_refused() {
        let (mut p, seq, m) = project();
        let music = add_media(&mut p, "music", 30.0, false, 1);
        let still_pic = add_media(&mut p, "pic", 5.0, true, 0);
        let (v, au) = tracks(&p, seq);
        let ids = p.add_clip(seq, m, None, Time::ZERO, Some(v[0]), Some(au[0]), PlaceMode::Overwrite).unwrap();
        let aud = ids[1];
        let t = p.add_audition_take_from_media(seq, aud, music, None).unwrap();
        p.switch_audition_take(seq, aud, t).unwrap();
        assert_valid(&p);
        assert_eq!(media_of(&p, seq, aud), music);
        assert!(p.add_audition_take_from_media(seq, aud, still_pic, None).is_err());
        // A title can't become a take of an audio item.
        let title = p.add_text(seq, v[1], Time::ZERO, secs(1.0), "x").unwrap();
        assert!(p.add_audition_take_from_item(seq, aud, title, false).is_err());
        assert_valid(&p);
    }

    #[test]
    fn duplicate_cycle_remove_finalize() {
        let (mut p, seq, a, b, cm, _) = setup();
        let t1 = p.add_audition_take_from_media(seq, a, b, None).unwrap();
        let t2 = p.add_audition_take_from_media(seq, a, cm, None).unwrap();
        let t3 = p.duplicate_audition_take(seq, a).unwrap();
        assert_valid(&p);
        let ids: Vec<TakeId> = p.audition_takes(seq, a).unwrap().iter().map(|t| t.id).collect();
        assert_eq!(&ids[1..], &[t1, t2, t3]);
        assert_eq!(p.cycle_audition_take(seq, a, true).unwrap(), t1);
        assert_eq!(p.cycle_audition_take(seq, a, true).unwrap(), t2);
        assert_eq!(media_of(&p, seq, a), cm);
        assert_eq!(p.cycle_audition_take(seq, a, false).unwrap(), t1);
        assert_valid(&p);
        assert!(p.remove_audition_take(seq, a, t1).is_err(), "can't remove the showing take");
        p.remove_audition_take(seq, a, t2).unwrap();
        assert_valid(&p);
        p.finalize_audition(seq, a).unwrap();
        assert_valid(&p);
        assert!(p.seq(seq).unwrap().audition(a).is_none());
        assert_eq!(media_of(&p, seq, a), b);
        assert!(p.switch_audition_take(seq, a, t3).is_err());
    }

    #[test]
    fn undo_locked_stale_and_copies() {
        let (mut p, seq, a, b, _, v1) = setup();
        let mut h = History::default();
        let tk = h.apply("take", &mut p, |p| p.add_audition_take_from_media(seq, a, b, None)).unwrap();
        let before = p.clone();
        h.apply("switch", &mut p, |p| p.switch_audition_take(seq, a, tk)).unwrap();
        h.undo(&mut p);
        let mut before = before;
        before.revision = p.revision;
        assert!(p == before, "undo gives the project back");
        p.update_track(seq, v1, |t| t.locked = true).unwrap();
        assert_eq!(p.switch_audition_take(seq, a, tk), Err(EditError::Locked));
        p.update_track(seq, v1, |t| t.locked = false).unwrap();
        // Copies of the sequence get their own audition.
        let copy = p.duplicate_sequence(seq, None).unwrap();
        assert_valid(&p);
        let ci = p.seq(copy).unwrap().video_tracks[0].items[0].id;
        let ct = p.audition_takes(copy, ci).unwrap();
        assert_eq!(ct.len(), 2);
        p.switch_audition_take(copy, ci, ct[1].id).unwrap();
        assert_valid(&p);
        // Deleting the item leaves a stale audition: still valid, ignored, pruned.
        p.remove_items(seq, &[a], false).unwrap();
        assert_valid(&p);
        assert!(p.seq(seq).unwrap().audition(a).is_none());
        p.prune_stale();
        assert!(p.seq(seq).unwrap().auditions.is_empty());
        // Removing a file a take uses drops that take.
        p.remove_media(&[b], true).unwrap();
        assert_valid(&p);
        assert!(p.seq(copy).unwrap().auditions.is_empty());
        let j = p.to_json();
        assert_eq!(Project::from_json(&j).unwrap(), p);
    }

    #[test]
    fn validate_catches_bad_takes() {
        let (mut p, seq, a, b, _, _) = setup();
        p.add_audition_take_from_media(seq, a, b, None).unwrap();
        let mut bad = p.clone();
        let dup = bad.seq(seq).unwrap().auditions[0].alternates[0].clone();
        bad.seq_mut(seq).unwrap().auditions[0].alternates.push(dup);
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("duplicate take")));
        let mut bad = p.clone();
        bad.seq_mut(seq).unwrap().auditions[0].alternates[0].kind =
            ItemKind::Media { media: MediaId(9999), source_in: Time::ZERO, speed: Speed::default(), stream: Stream::Video };
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("missing media")));
        let mut bad = p.clone();
        let dup = bad.seq(seq).unwrap().auditions[0].clone();
        bad.seq_mut(seq).unwrap().auditions.push(dup);
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("two auditions")));
    }
}
