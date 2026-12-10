//! Nested sequences (compound clips). Nesting moves the selected clips (and their linked clips)
//! into a new sequence with the same settings and puts one nested clip per track kind in their
//! place, linked: the picture on the lowest video track the selection used, the sound on the
//! lowest audio track. Unnesting (break apart) does the reverse.

use super::common::*;
use super::timeline::{locate, move_head, move_tail, PlaceMode, MIN_DURATION};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::EditResult;
use serde::Serialize;
use std::collections::{BTreeSet, HashSet};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NestResult {
    pub sequence: SequenceId,
    /// The nested clips that replaced the selection (picture first).
    pub items: Vec<ItemId>,
}

impl Project {
    /// Nested clip parts for a sequence: (picture item, sound item), linked. `range` is time
    /// in that sequence (all of it when None). Sound only when the sequence has sound in it.
    pub fn make_nested_clip(&self, inner: SequenceId, range: Option<TimeRange>, at: Time, want_video: bool, want_audio: bool) -> EditResult<(Option<Item>, Option<Item>)> {
        let s = self.seq(inner)?;
        let full = TimeRange::new(Time::ZERO, s.duration());
        let r = range.unwrap_or(full);
        let r = TimeRange::new(r.start.max(Time::ZERO), r.end.min(full.end));
        if r.duration() < MIN_DURATION {
            return Err(invalid(format!("sequence {} has nothing in that range", s.name)));
        }
        let has_v = want_video && s.video_tracks.iter().any(|t| !t.items.is_empty());
        let has_a = want_audio && s.audio_tracks.iter().any(|t| !t.items.is_empty());
        let link: Option<LinkId> = (has_v && has_a).then(|| self.alloc());
        let mk = |video: bool| Item {
            id: self.alloc(),
            name: s.name.clone(),
            start: at,
            duration: r.duration(),
            kind: ItemKind::Nested { sequence: inner, source_in: r.start, speed: Speed::default() },
            effects: self.intrinsic_effects(video, !video),
            enabled: true,
            link,
            group: None,
            label: Default::default(),
            markers: Vec::new(),
        };
        Ok((has_v.then(|| mk(true)), has_a.then(|| mk(false))))
    }

    /// Nest clips into a new sequence named `name`. Linked clips come along. The selection's
    /// span becomes the nested sequence (starting at zero), transitions between nested clips
    /// go inside, and transitions on the outer edges stay on the nested clip. Fails when an
    /// unselected clip sits inside the span on every track the nested clip could go on.
    pub fn nest_items(&mut self, seq: SequenceId, items: &[ItemId], name: &str) -> EditResult<NestResult> {
        if items.is_empty() {
            return Err(invalid("nothing selected to nest"));
        }
        let sel: HashSet<ItemId> = self.expand_linked(seq, items).into_iter().collect();
        let s = self.seq(seq)?;
        let mut used_v = BTreeSet::new();
        let mut used_a = BTreeSet::new();
        let (mut lo, mut hi) = (Time::MAX, Time::ZERO);
        for id in &sel {
            let (v, ti, ii) = locate(s, *id).ok_or_else(|| not_found(id))?;
            let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
            if t.locked {
                return Err(crate::EditError::Locked);
            }
            if v { used_v.insert(ti) } else { used_a.insert(ti) };
            lo = lo.min(t.items[ii].start);
            hi = hi.max(t.items[ii].end());
        }
        let span = TimeRange::new(lo, hi);
        let free = |t: &Track| !t.locked && !t.items.iter().any(|i| !sel.contains(&i.id) && i.range().overlaps(span));
        let pick = |tracks: &Vec<Track>, used: &BTreeSet<usize>| -> Option<usize> {
            if used.is_empty() {
                return None;
            }
            used.iter().copied().find(|&i| free(&tracks[i])).or_else(|| (0..tracks.len()).find(|&i| free(&tracks[i])))
        };
        let v_place = pick(&s.video_tracks, &used_v);
        let a_place = pick(&s.audio_tracks, &used_a);
        if (!used_v.is_empty() && v_place.is_none()) || (!used_a.is_empty() && a_place.is_none()) {
            return Err(invalid("other clips sit inside the nest's span on every track; select them too or make room"));
        }
        let settings = s.settings.clone();
        // Inner tracks count from the lowest track the selection used (V2 and V3 become V1, V2).
        let (v_min, a_min) = (used_v.first().copied().unwrap_or(0), used_a.first().copied().unwrap_or(0));
        let nv = used_v.last().map(|m| m - v_min + 1).unwrap_or(1);
        let na = used_a.last().map(|m| m - a_min + 1).unwrap_or(1);
        let rel = |k: TrackKind, ti: usize| if k == TrackKind::Video { ti - v_min } else { ti - a_min };

        // Pull the clips and the transitions that belong inside.
        let mut moved: Vec<(TrackKind, usize, Item)> = Vec::new();
        let mut inside: Vec<(TrackKind, usize, Transition)> = Vec::new();
        // Transitions on the span's outer edges, put back once the nested clip is there.
        let mut edges: Vec<(TrackKind, Transition)> = Vec::new();
        let place_idx = |k: TrackKind| if k == TrackKind::Video { v_place } else { a_place };
        let s = self.seq_mut(seq)?;
        for kind in [TrackKind::Video, TrackKind::Audio] {
            for (ti, t) in tracks_of_mut(s, kind).iter_mut().enumerate() {
                if !t.items.iter().any(|i| sel.contains(&i.id)) {
                    continue;
                }
                let items = &t.items;
                let mut keep = Vec::new();
                for x in t.transitions.drain(..) {
                    let touch: Vec<&Item> = items.iter().filter(|i| i.start == x.at || i.end() == x.at).collect();
                    let n_sel = touch.iter().filter(|i| sel.contains(&i.id)).count();
                    if n_sel == 0 {
                        keep.push(x);
                    } else if n_sel == touch.len() && !(touch.len() == 1 && (x.at == span.start || x.at == span.end)) {
                        inside.push((kind, rel(kind, ti), x));
                    } else if place_idx(kind) == Some(ti) && (x.at == span.start || x.at == span.end) {
                        // On the nested clip's edge: stays outside.
                        edges.push((kind, x));
                    }
                }
                t.transitions = keep;
                let (out, stay): (Vec<Item>, Vec<Item>) = t.items.drain(..).partition(|i| sel.contains(&i.id));
                t.items = stay;
                for it in out {
                    moved.push((kind, rel(kind, ti), it));
                }
            }
        }

        // Build the nested sequence.
        let inner: SequenceId = self.alloc();
        let mut vt: Vec<Track> = (0..nv).map(|i| Track::new(self.alloc(), TrackKind::Video, format!("V{}", i + 1))).collect();
        let mut at: Vec<Track> = (0..na).map(|i| Track::new(self.alloc(), TrackKind::Audio, format!("A{}", i + 1))).collect();
        for (kind, ti, mut it) in moved {
            it.start -= span.start;
            let list = if kind == TrackKind::Video { &mut vt } else { &mut at };
            list[ti].items.push(it);
        }
        for (kind, ti, mut x) in inside {
            x.at -= span.start;
            let list = if kind == TrackKind::Video { &mut vt } else { &mut at };
            list[ti].transitions.push(x);
        }
        for t in vt.iter_mut().chain(at.iter_mut()) {
            t.sort();
            tidy_transitions(t);
        }
        let has_v = vt.iter().any(|t| !t.items.is_empty());
        let has_a = at.iter().any(|t| !t.items.is_empty());
        self.sequences.push(Sequence {
            id: inner,
            name: if name.is_empty() { "Nested Sequence".into() } else { name.to_string() },
            settings,
            video_tracks: vt,
            audio_tracks: at,
            markers: Vec::new(),
            captions: Vec::new(),
            mark_in: None,
            mark_out: None,
            master_effects: Vec::new(),
            master_volume_db: 0.0,
            auditions: Vec::new(),
            track_folders: Vec::new(),
            item_roles: Vec::new(),
            shape_from_first_clip: false,
        });

        // The nested clips go where the selection was.
        let (v, a) = self.make_nested_clip(inner, None, span.start, has_v, has_a)?;
        let mut out = Vec::new();
        let s = self.seq(seq)?;
        let mut parts = Vec::new();
        if let (Some(v), Some(i)) = (v, v_place) {
            parts.push((s.video_tracks[i].id, v));
        }
        if let (Some(a), Some(i)) = (a, a_place) {
            parts.push((s.audio_tracks[i].id, a));
        }
        for (t, it) in parts {
            out.push(self.place_item(seq, t, it, PlaceMode::Overwrite)?);
        }
        let s = self.seq_mut(seq)?;
        for (kind, x) in edges {
            let idx = if kind == TrackKind::Video { v_place } else { a_place };
            if let Some(t) = idx.and_then(|i| tracks_of_mut(s, kind).get_mut(i)) {
                t.transitions.push(x);
                tidy_transitions(t);
            }
        }
        Ok(NestResult { sequence: inner, items: out })
    }

    /// Break a nested clip apart: its contents (the part the clip shows) go back onto the
    /// timeline in its place, picture tracks from the clip's video track up and sound tracks
    /// from its audio track down, with linked nested clips of the same sequence unnested
    /// together. Tracks are added when the ones there are busy. The nested clip's own effects
    /// are dropped; its speed must be normal. The nested sequence stays in the project.
    /// Returns the new clips.
    pub fn unnest(&mut self, seq: SequenceId, item: ItemId) -> EditResult<Vec<ItemId>> {
        let s = self.seq(seq)?;
        let it = s.item(item).ok_or_else(|| not_found(item))?;
        let ItemKind::Nested { sequence: inner, .. } = it.kind else {
            return Err(invalid("not a nested clip"));
        };
        let partners: Vec<ItemId> = self
            .expand_linked(seq, &[item])
            .into_iter()
            .filter(|id| matches!(s.item(*id).map(|i| &i.kind), Some(ItemKind::Nested { sequence, .. }) if *sequence == inner))
            .collect();
        for id in &partners {
            let p = s.item(*id).unwrap();
            if !p.speed().map(|sp| sp.is_normal()).unwrap_or(true) {
                return Err(invalid("reset the nested clip's speed before breaking it apart"));
            }
            if s.track_of(*id).unwrap().locked {
                return Err(crate::EditError::Locked);
            }
        }
        let inner_seq = self.seq(inner)?.clone();
        let mut fresh = Fresh::default();
        let mut out = Vec::new();
        for id in partners {
            let s = self.seq(seq)?;
            let (v, base, _) = locate(s, id).unwrap();
            let kind = if v { TrackKind::Video } else { TrackKind::Audio };
            let p = s.item(id).unwrap().clone();
            let window = TimeRange::at(p.source_in().unwrap(), p.duration);
            let offset = p.start - window.start;
            self.remove_items(seq, &[id], false)?;
            for (i, t) in tracks_of(&inner_seq, kind).iter().enumerate() {
                // The part of this track the clip shows, with fresh ids, in outer time.
                let mut pieces = Vec::new();
                for ii in t.items.iter().filter(|x| x.range().overlaps(window)) {
                    let mut c = fresh.item(ii, self.ids());
                    let (head, tail) = (window.start - c.start, c.end() - window.end);
                    if head > Time::ZERO {
                        move_head(&mut c, head);
                    }
                    if tail > Time::ZERO {
                        move_tail(&mut c, -tail);
                    }
                    c.start += offset;
                    pieces.push(c);
                }
                if pieces.is_empty() {
                    continue;
                }
                let trans: Vec<Transition> = t
                    .transitions
                    .iter()
                    .filter(|x| x.at >= window.start && x.at <= window.end)
                    .map(|x| Transition { at: x.at + offset, ..fresh.transition(x, self.ids()) })
                    .collect();
                let range = TimeRange::at(p.start, p.duration);
                let dest = self.unnest_track(seq, kind, base + i, range)?;
                let s = self.seq_mut(seq)?;
                let tr = s.track_mut(dest).unwrap();
                for c in pieces {
                    out.push(c.id);
                    let pos = tr.items.partition_point(|x| x.start < c.start);
                    tr.items.insert(pos, c);
                }
                tr.transitions.extend(trans);
                tidy_transitions(tr);
            }
        }
        Ok(out)
    }

    /// Track of `kind` at `index` if it exists, is unlocked and is free over `range`; otherwise
    /// a new track inserted at that index.
    fn unnest_track(&mut self, seq: SequenceId, kind: TrackKind, index: usize, range: TimeRange) -> EditResult<TrackId> {
        let s = self.seq(seq)?;
        if let Some(t) = tracks_of(s, kind).get(index) {
            if !t.locked && !t.items.iter().any(|i| i.range().overlaps(range)) {
                return Ok(t.id);
            }
        }
        self.add_track(seq, kind, Some(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{resolve_frame, LayerSource};
    use crate::ops::{Edge, TrimMode};
    use crate::testutil::*;

    #[test]
    fn nest_and_unnest_round_trip() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let c1 = p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(4.0))), secs(2.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let c2 = p.add_clip(seq, m, Some(TimeRange::new(secs(8.0), secs(11.0))), secs(6.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let title = p.add_clip(seq, m, Some(TimeRange::new(secs(15.0), secs(16.0))), secs(3.0), Some(v[1]), None, PlaceMode::Overwrite).unwrap();
        let outside = p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(2.0))), secs(12.0), Some(v[0]), None, PlaceMode::Overwrite).unwrap();
        p.add_transition(seq, v[0], secs(6.0), "razor.transition.cross_dissolve", secs(0.5), TransitionAlign::Center).unwrap();
        p.add_transition(seq, v[0], secs(2.0), "razor.transition.cross_dissolve", secs(0.5), TransitionAlign::StartAtCut).unwrap();
        let before = resolve_frame(&p, seq, secs(3.5)).unwrap();

        // Selecting the pictures brings their sound.
        let r = p.nest_items(seq, &[c1[0], c2[0], title[0]], "Nest").unwrap();
        assert_eq!(r.items.len(), 2);
        assert_valid(&p);
        assert_eq!(layout(&p, seq, v[0]), vec![(2.0, 7.0), (12.0, 2.0)]);
        assert_eq!(layout(&p, seq, a[0]), vec![(2.0, 7.0)]);
        assert!(p.sequence(seq).unwrap().video_tracks[1].items.is_empty());
        let inner = p.sequence(r.sequence).unwrap();
        assert_eq!(inner.duration(), secs(7.0));
        assert_eq!(inner.video_tracks.len(), 2);
        // The cut between the two nested clips took its dissolve inside; the head fade stayed out.
        assert_eq!(inner.video_tracks[0].transitions.len(), 1);
        assert_eq!(inner.video_tracks[0].transitions[0].at, secs(4.0));
        assert_eq!(p.sequence(seq).unwrap().video_tracks[0].transitions[0].at, secs(2.0));
        // Same picture as before, through the nest.
        let g = resolve_frame(&p, seq, secs(3.5)).unwrap();
        let LayerSource::Nested { graph } = &g.layers[0].source else { panic!("{:?}", g.layers[0]) };
        assert_eq!(graph.layers.len(), before.layers.len());
        assert_eq!(graph.layers[0].source, before.layers[0].source);
        // A nest can be nested again.
        let r2 = p.nest_items(seq, &[outside[0], r.items[0]], "Outer").unwrap();
        assert!(p.contains_sequence(r2.sequence, r.sequence));
        assert_valid(&p);
    }

    #[test]
    fn nest_refuses_when_blocked() {
        let (mut p, seq, m) = project();
        let (v, _) = tracks(&p, seq);
        let clip = |p: &mut Project, t: TrackId, at: f64| p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(2.0))), secs(at), Some(t), None, PlaceMode::Overwrite).unwrap()[0];
        let a = clip(&mut p, v[0], 0.0);
        clip(&mut p, v[0], 2.0);
        let c = clip(&mut p, v[0], 4.0);
        clip(&mut p, v[1], 3.0);
        let before = p.clone();
        assert!(p.nest_items(seq, &[a, c], "Blocked").is_err());
        assert_eq!(p, before);
    }

    #[test]
    fn unnest_restores_layout() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let c1 = p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(4.0))), secs(2.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let c2 = p.add_clip(seq, m, Some(TimeRange::new(secs(8.0), secs(11.0))), secs(6.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let top = p.add_clip(seq, m, Some(TimeRange::new(secs(15.0), secs(16.0))), secs(3.0), Some(v[1]), None, PlaceMode::Overwrite).unwrap();
        let v0 = layout(&p, seq, v[0]);
        let v1 = layout(&p, seq, v[1]);
        let a0 = layout(&p, seq, a[0]);
        let r = p.nest_items(seq, &[c1[0], c2[1], top[0]], "Nest").unwrap();
        let new = p.unnest(seq, r.items[0]).unwrap();
        assert_eq!(new.len(), 5);
        assert_eq!(layout(&p, seq, v[0]), v0);
        assert_eq!(layout(&p, seq, v[1]), v1);
        assert_eq!(layout(&p, seq, a[0]), a0);
        // Pieces kept their links across picture and sound.
        let s = p.sequence(seq).unwrap();
        let (pv, pa) = (&s.video_tracks[0].items[0], &s.audio_tracks[0].items[0]);
        assert!(pv.link.is_some() && pv.link == pa.link);
        assert_eq!(pv.source_in(), Some(secs(0.0)));
        assert_valid(&p);
    }

    #[test]
    fn unnest_trimmed_clip_and_busy_tracks() {
        let (mut p, seq, m) = project();
        let (v, _) = tracks(&p, seq);
        p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(4.0))), Time::ZERO, Some(v[0]), None, PlaceMode::Overwrite).unwrap();
        let c = p.add_clip(seq, m, Some(TimeRange::new(secs(4.0), secs(8.0))), secs(4.0), Some(v[1]), None, PlaceMode::Overwrite).unwrap();
        let r = p.nest_items(seq, &[c[0]], "Top").unwrap();
        // Trim the nested clip to 1..3 s of the nest, then put something where its contents go.
        p.trim(seq, r.items[0], Edge::Head, secs(1.0), TrimMode::Normal).unwrap();
        p.trim(seq, r.items[0], Edge::Tail, secs(-1.0), TrimMode::Normal).unwrap();
        assert_eq!(layout(&p, seq, v[1]), vec![(5.0, 2.0)]);
        let new = p.unnest(seq, r.items[0]).unwrap();
        let s = p.sequence(seq).unwrap();
        let it = s.item(new[0]).unwrap();
        assert_eq!((it.start, it.duration, it.source_in()), (secs(5.0), secs(2.0), Some(secs(5.0))));
        assert_eq!(s.track_of(new[0]).unwrap().id, v[1]);
        assert_valid(&p);
    }
}
