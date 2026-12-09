//! Timeline compare and merge (Resolve's Compare Timelines): a structured diff of two
//! sequences, and merging chosen changes from one into the other.
//!
//! Tracks pair up by kind and number (V1 with V1, A2 with A2). On each pair, items match by id
//! first (two versions of the same sequence) and then by source: the same file and stream, the
//! same nested sequence, multicam, generator kind, or a title or shape, picking the closest
//! start and source in point. A pair only matches when the items share some timeline or some
//! source. What is left over was removed (only in A) or added (only in B).
//!
//! Merging applies B's side of the chosen changes to A: an added item is copied in (fresh ids,
//! overwriting what's under it, new tracks made when B has more), a removed one is deleted, and
//! a changed one takes B's timing and content while keeping its own id, link and group. Ids are
//! checked when merging, so a stale diff fails cleanly instead of guessing.

use super::common::*;
use super::timeline::{clear_on_track, locate, track_at};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::{EditError, EditResult};
use serde::{Deserialize, Serialize};

/// What differs between two matched items.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemField {
    /// Start on the timeline.
    Position,
    Length,
    /// Source in point.
    Source,
    Speed,
    /// Title text and style, shape, generator settings, multicam angle.
    Content,
    Effects,
    Name,
    Enabled,
    Label,
    Markers,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Change {
    /// `item` is in B only.
    ItemAdded { track: TrackKind, track_index: usize, item: ItemId },
    /// `item` is in A only.
    ItemRemoved { track: TrackKind, track_index: usize, item: ItemId },
    ItemChanged { track: TrackKind, track_index: usize, a: ItemId, b: ItemId, fields: Vec<ItemField> },
    /// `transition` is in B only.
    TransitionAdded { track: TrackKind, track_index: usize, transition: TransitionId },
    TransitionRemoved { track: TrackKind, track_index: usize, transition: TransitionId },
    /// Same point, different kind, length, alignment or settings.
    TransitionChanged { track: TrackKind, track_index: usize, a: TransitionId, b: TransitionId },
    MarkerAdded { marker: MarkerId },
    MarkerRemoved { marker: MarkerId },
    MarkerChanged { a: MarkerId, b: MarkerId },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SequenceChange {
    /// Position in `SequenceDiff::changes`; pass these to `merge_sequence_changes`.
    pub index: usize,
    pub change: Change,
    /// Where it happens on the timeline (B's time for additions, A's otherwise).
    pub at: Time,
    /// One line for the UI and for Claude.
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SequenceDiff {
    pub a: SequenceId,
    pub b: SequenceId,
    pub changes: Vec<SequenceChange>,
}

impl SequenceDiff {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

/// What a merge did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MergeReport {
    pub added: Vec<ItemId>,
    pub removed: Vec<ItemId>,
    pub changed: Vec<ItemId>,
    pub tracks_added: Vec<TrackId>,
    pub transitions: usize,
    pub markers: usize,
}

fn source_key(it: &Item) -> String {
    match &it.kind {
        ItemKind::Media { media, stream, .. } => format!("media {media} {stream:?}"),
        ItemKind::Nested { sequence, .. } => format!("nested {sequence}"),
        ItemKind::Multicam { multicam, .. } => format!("multicam {multicam}"),
        ItemKind::Title(_) => "title".into(),
        ItemKind::Shape(_) => "shape".into(),
        ItemKind::Generator(g) => format!("generator {}", g.kind),
        ItemKind::Adjustment => "adjustment".into(),
    }
}

/// The item's kind with ids and timing taken out, to compare content.
fn content(it: &Item) -> ItemKind {
    let mut k = it.kind.clone();
    match &mut k {
        ItemKind::Media { source_in, speed, .. } | ItemKind::Nested { source_in, speed, .. } => {
            *source_in = Time::ZERO;
            *speed = Speed::default();
        }
        ItemKind::Multicam { source_in, .. } => *source_in = Time::ZERO,
        ItemKind::Generator(g) => g.id = EffectId(0),
        _ => {}
    }
    k
}

fn effects_eq(a: &[EffectInstance], b: &[EffectInstance]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.kind == y.kind && x.enabled == y.enabled && x.params == y.params && x.mask == y.mask)
}

fn marker_eq(a: &Marker, b: &Marker) -> bool {
    a.time == b.time && a.duration == b.duration && a.name == b.name && a.note == b.note && a.color == b.color && a.kind == b.kind
}

fn markers_eq(a: &[Marker], b: &[Marker]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| marker_eq(x, y))
}

fn item_fields(a: &Item, b: &Item) -> Vec<ItemField> {
    let mut f = Vec::new();
    if a.start != b.start {
        f.push(ItemField::Position);
    }
    if a.duration != b.duration {
        f.push(ItemField::Length);
    }
    if a.source_in() != b.source_in() {
        f.push(ItemField::Source);
    }
    if a.speed() != b.speed() {
        f.push(ItemField::Speed);
    }
    if content(a) != content(b) {
        f.push(ItemField::Content);
    }
    if !effects_eq(&a.effects, &b.effects) {
        f.push(ItemField::Effects);
    }
    if a.name != b.name {
        f.push(ItemField::Name);
    }
    if a.enabled != b.enabled {
        f.push(ItemField::Enabled);
    }
    if a.label != b.label {
        f.push(ItemField::Label);
    }
    if !markers_eq(&a.markers, &b.markers) {
        f.push(ItemField::Markers);
    }
    f
}

fn source_range(it: &Item) -> Option<TimeRange> {
    let s = it.source_in()?;
    Some(TimeRange::at(s, it.source_span().max(Time(1))))
}

/// Pairs (index in a, index in b) of matched items on one track pair.
fn match_items(a: &[Item], b: &[Item]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let mut used_a = vec![false; a.len()];
    let mut used_b = vec![false; b.len()];
    for (i, x) in a.iter().enumerate() {
        if let Some(j) = b.iter().position(|y| y.id == x.id) {
            if !used_b[j] {
                pairs.push((i, j));
                used_a[i] = true;
                used_b[j] = true;
            }
        }
    }
    let mut cands: Vec<(i64, usize, usize)> = Vec::new();
    for (i, x) in a.iter().enumerate().filter(|(i, _)| !used_a[*i]) {
        for (j, y) in b.iter().enumerate().filter(|(j, _)| !used_b[*j]) {
            if source_key(x) != source_key(y) {
                continue;
            }
            let shares_time = x.range().overlaps(y.range());
            let shares_source = matches!((source_range(x), source_range(y)), (Some(p), Some(q)) if p.overlaps(q));
            if !shares_time && !shares_source {
                continue;
            }
            let d_src = match (x.source_in(), y.source_in()) {
                (Some(p), Some(q)) => (p - q).0.abs(),
                _ => 0,
            };
            cands.push(((x.start - y.start).0.abs().saturating_add(d_src), i, j));
        }
    }
    cands.sort();
    for (_, i, j) in cands {
        if !used_a[i] && !used_b[j] {
            used_a[i] = true;
            used_b[j] = true;
            pairs.push((i, j));
        }
    }
    pairs.sort();
    pairs
}

fn track_name(kind: TrackKind, i: usize) -> String {
    format!("{}{}", if kind == TrackKind::Video { "V" } else { "A" }, i + 1)
}

fn fields_text(f: &[ItemField]) -> String {
    f.iter().map(|x| format!("{x:?}").to_lowercase()).collect::<Vec<_>>().join(", ")
}

impl Project {
    /// Everything that differs between sequences `a` and `b`, in timeline order.
    pub fn compare_sequences(&self, a: SequenceId, b: SequenceId) -> EditResult<SequenceDiff> {
        let sa = self.seq(a)?;
        let sb = self.seq(b)?;
        let mut out: Vec<SequenceChange> = Vec::new();
        let mut push = |change: Change, at: Time, summary: String| out.push(SequenceChange { index: 0, change, at, summary });
        for kind in [TrackKind::Video, TrackKind::Audio] {
            let (ta, tb) = (tracks_of(sa, kind), tracks_of(sb, kind));
            let empty = Track::new(TrackId(0), kind, "");
            for ti in 0..ta.len().max(tb.len()) {
                let x = ta.get(ti).unwrap_or(&empty);
                let y = tb.get(ti).unwrap_or(&empty);
                let tn = track_name(kind, ti);
                let pairs = match_items(&x.items, &y.items);
                for (i, it) in x.items.iter().enumerate() {
                    if !pairs.iter().any(|p| p.0 == i) {
                        push(Change::ItemRemoved { track: kind, track_index: ti, item: it.id }, it.start, format!("{tn}: {} removed", it.name));
                    }
                }
                for (j, it) in y.items.iter().enumerate() {
                    if !pairs.iter().any(|p| p.1 == j) {
                        push(Change::ItemAdded { track: kind, track_index: ti, item: it.id }, it.start, format!("{tn}: {} added", it.name));
                    }
                }
                for &(i, j) in &pairs {
                    let (p, q) = (&x.items[i], &y.items[j]);
                    let fields = item_fields(p, q);
                    if !fields.is_empty() {
                        let summary = format!("{tn}: {} changed ({})", p.name, fields_text(&fields));
                        push(Change::ItemChanged { track: kind, track_index: ti, a: p.id, b: q.id, fields }, p.start, summary);
                    }
                }
                for xa in &x.transitions {
                    match y.transitions.iter().find(|xb| xb.at == xa.at) {
                        None => push(Change::TransitionRemoved { track: kind, track_index: ti, transition: xa.id }, xa.at, format!("{tn}: {} removed", xa.kind)),
                        Some(xb) => {
                            if xa.kind != xb.kind || xa.duration != xb.duration || xa.align != xb.align || xa.params != xb.params {
                                push(Change::TransitionChanged { track: kind, track_index: ti, a: xa.id, b: xb.id }, xa.at, format!("{tn}: transition changed to {}", xb.kind));
                            }
                        }
                    }
                }
                for xb in &y.transitions {
                    if !x.transitions.iter().any(|xa| xa.at == xb.at) {
                        push(Change::TransitionAdded { track: kind, track_index: ti, transition: xb.id }, xb.at, format!("{tn}: {} added", xb.kind));
                    }
                }
            }
        }
        // Markers: same id, else same time.
        let mut used = vec![false; sb.markers.len()];
        for ma in &sa.markers {
            let j = sb.markers.iter().position(|mb| mb.id == ma.id).or_else(|| sb.markers.iter().enumerate().position(|(j, mb)| !used[j] && mb.time == ma.time));
            match j {
                Some(j) if !used[j] => {
                    used[j] = true;
                    let mb = &sb.markers[j];
                    if !marker_eq(ma, mb) {
                        push(Change::MarkerChanged { a: ma.id, b: mb.id }, ma.time, format!("marker {} changed", ma.name));
                    }
                }
                _ => push(Change::MarkerRemoved { marker: ma.id }, ma.time, format!("marker {} removed", ma.name)),
            }
        }
        for (j, mb) in sb.markers.iter().enumerate() {
            if !used[j] {
                push(Change::MarkerAdded { marker: mb.id }, mb.time, format!("marker {} added", mb.name));
            }
        }
        out.sort_by_key(|c| c.at);
        for (i, c) in out.iter_mut().enumerate() {
            c.index = i;
        }
        Ok(SequenceDiff { a, b, changes: out })
    }

    /// The track of `kind` number `index` in `seq`, made (with any below it) when missing.
    fn track_for_merge(&mut self, seq: SequenceId, kind: TrackKind, index: usize, report: &mut MergeReport) -> EditResult<TrackId> {
        loop {
            let s = self.seq(seq)?;
            if let Some(t) = tracks_of(s, kind).get(index) {
                return Ok(t.id);
            }
            let id = self.add_track(seq, kind, None)?;
            report.tracks_added.push(id);
        }
    }

    /// Apply B's side of the chosen changes (by `SequenceChange::index`) to sequence A. Run it
    /// in a transaction: a failure part way leaves the rest to the rollback.
    pub fn merge_sequence_changes(&mut self, diff: &SequenceDiff, selected: &[usize]) -> EditResult<MergeReport> {
        let (a, b) = (diff.a, diff.b);
        if a == b {
            return Err(invalid("pick two different sequences"));
        }
        let mut chosen: Vec<&SequenceChange> = Vec::new();
        for i in selected {
            chosen.push(diff.changes.get(*i).ok_or_else(|| not_found(format!("change {i}")))?);
        }
        let sb = self.seq(b)?.clone();
        self.seq(a)?;
        let mut report = MergeReport::default();
        let rank = |c: &Change| match c {
            Change::ItemRemoved { .. } | Change::TransitionRemoved { .. } | Change::MarkerRemoved { .. } => 0,
            Change::ItemChanged { .. } => 1,
            Change::ItemAdded { .. } => 2,
            _ => 3,
        };
        chosen.sort_by_key(|c| (rank(&c.change), c.at));
        let mut fresh = Fresh::default();
        for c in chosen {
            match &c.change {
                Change::ItemRemoved { item, .. } => {
                    self.seq(a)?.item(*item).ok_or_else(|| not_found(item))?;
                    self.remove_items(a, &[*item], false)?;
                    report.removed.push(*item);
                }
                Change::ItemAdded { track, track_index, item } => {
                    let src = sb.item(*item).ok_or_else(|| not_found(item))?;
                    let t = self.track_for_merge(a, *track, *track_index, &mut report)?;
                    let copy = fresh.item(src, self.ids());
                    report.added.push(self.place_item(a, t, copy, super::PlaceMode::Overwrite)?);
                }
                Change::ItemChanged { a: ia, b: ib, .. } => {
                    let src = sb.item(*ib).ok_or_else(|| not_found(ib))?.clone();
                    self.merge_item(a, *ia, &src)?;
                    report.changed.push(*ia);
                }
                Change::TransitionRemoved { transition, .. } => {
                    self.remove_transition(a, *transition)?;
                    report.transitions += 1;
                }
                Change::TransitionAdded { track, track_index, transition } | Change::TransitionChanged { track, track_index, b: transition, .. } => {
                    let x = tracks_of(&sb, *track).get(*track_index).and_then(|t| t.transitions.iter().find(|x| x.id == *transition)).ok_or_else(|| not_found(transition))?.clone();
                    if let Change::TransitionChanged { a: old, .. } = &c.change {
                        self.remove_transition(a, *old)?;
                    }
                    let t = self.track_for_merge(a, *track, *track_index, &mut report)?;
                    let id = self.add_transition(a, t, x.at, &x.kind, x.duration, x.align)?;
                    let s = self.seq_mut(a)?;
                    if let Some(n) = s.tracks_mut().flat_map(|t| t.transitions.iter_mut()).find(|n| n.id == id) {
                        n.params = x.params.clone();
                    }
                    report.transitions += 1;
                }
                Change::MarkerRemoved { marker } => {
                    self.remove_marker(a, *marker)?;
                    report.markers += 1;
                }
                Change::MarkerAdded { marker } => {
                    let m = sb.markers.iter().find(|m| m.id == *marker).ok_or_else(|| not_found(marker))?.clone();
                    let id: MarkerId = self.alloc();
                    let s = self.seq_mut(a)?;
                    s.markers.push(Marker { id, ..m });
                    s.markers.sort_by_key(|m| m.time);
                    report.markers += 1;
                }
                Change::MarkerChanged { a: ma, b: mb } => {
                    let m = sb.markers.iter().find(|m| m.id == *mb).ok_or_else(|| not_found(mb))?.clone();
                    self.update_marker(a, *ma, |x| *x = Marker { id: x.id, ..m })?;
                    report.markers += 1;
                }
            }
        }
        Ok(report)
    }

    /// Item `id` in `seq` takes the timing and content of `src` (from the other sequence),
    /// keeping its id, link and group.
    fn merge_item(&mut self, seq: SequenceId, id: ItemId, src: &Item) -> EditResult<()> {
        if let ItemKind::Nested { sequence, .. } = &src.kind {
            if *sequence == seq || self.contains_sequence(*sequence, seq) {
                return Err(invalid("a sequence can't be put inside itself"));
            }
        }
        let fresh_effects: Vec<EffectId> = src.effects.iter().map(|_| self.alloc()).collect();
        let fresh_markers: Vec<MarkerId> = src.markers.iter().map(|_| self.alloc()).collect();
        let gen_id: EffectId = self.alloc();
        let ids = &self.next_id;
        let s = self.sequences.iter_mut().find(|s| s.id == seq).ok_or_else(|| not_found(seq))?;
        let (video, ti, ii) = locate(s, id).ok_or_else(|| not_found(id))?;
        let t = track_at(s, video, ti);
        if t.locked {
            return Err(EditError::Locked);
        }
        let old = t.items.remove(ii);
        let mut it = src.clone();
        it.id = old.id;
        it.link = old.link;
        it.group = old.group;
        for (e, n) in it.effects.iter_mut().zip(fresh_effects) {
            e.id = n;
        }
        for (m, n) in it.markers.iter_mut().zip(fresh_markers) {
            m.id = n;
        }
        if let ItemKind::Generator(g) = &mut it.kind {
            g.id = gen_id;
        }
        if !super::item_fits_track(&it, t.kind) {
            return Err(invalid("that item doesn't belong on this kind of track"));
        }
        clear_on_track(t, it.range(), ids);
        let (old_start, old_end, new_start, new_end) = (old.start, old.end(), it.start, it.end());
        let pos = t.items.partition_point(|i| i.start < it.start);
        t.items.insert(pos, it);
        follow_edges(t, &[(old_start, new_start), (old_end, new_end)]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::value::Value;

    /// A: clip 0..4 (source 0) and clip 4..8 (source 10) with sound, a title on V2, a marker.
    fn setup() -> (Project, SequenceId, MediaId) {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(4.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, m, Some(TimeRange::at(secs(10.0), secs(4.0))), secs(4.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        p.add_text(seq, v[1], secs(1.0), secs(2.0), "Hello").unwrap();
        p.add_marker(seq, secs(2.0), "beat", MarkerKind::Standard, crate::media::Label::None).unwrap();
        (p, seq, m)
    }

    fn kinds(d: &SequenceDiff) -> Vec<String> {
        d.changes
            .iter()
            .map(|c| match &c.change {
                Change::ItemChanged { fields, .. } => format!("changed {}", fields_text(fields)),
                other => format!("{other:?}").split_whitespace().next().unwrap().to_string(),
            })
            .collect()
    }

    #[test]
    fn identical_copies_have_no_changes() {
        let (mut p, seq, _) = setup();
        let copy = p.duplicate_sequence(seq, None).unwrap();
        assert!(p.compare_sequences(seq, copy).unwrap().is_empty());
        assert!(p.compare_sequences(seq, seq).unwrap().is_empty());
    }

    #[test]
    fn finds_moves_trims_effects_adds_and_removes() {
        let (mut p, seq, m) = setup();
        let b = p.duplicate_sequence(seq, Some("B")).unwrap();
        let s = p.seq(b).unwrap();
        let (bv, ba) = (s.video_tracks[0].items.clone(), s.audio_tracks[0].items.clone());
        let title = s.video_tracks[1].items[0].id;
        // Trim the first clip's tail by 1 s (picture only), retitle, blur the second clip, drop
        // the title, add a clip on a new V3, move the marker.
        p.trim(b, bv[0].id, crate::ops::Edge::Tail, secs(-1.0), crate::ops::TrimMode::Normal).unwrap();
        p.rename_item(b, bv[1].id, "Second").unwrap();
        p.add_effect(b, bv[1].id, "razor.blur.gaussian", None).unwrap();
        p.remove_items(b, &[title], false).unwrap();
        let v3 = p.add_track(b, TrackKind::Video, None).unwrap();
        p.add_clip(b, m, Some(TimeRange::at(Time::ZERO, secs(1.0))), secs(9.0), Some(v3), None, PlaceMode::Overwrite).unwrap();
        let mk = p.seq(b).unwrap().markers[0].id;
        p.update_marker(b, mk, |m| m.name = "drop".into()).unwrap();
        let d = p.compare_sequences(seq, b).unwrap();
        assert_eq!(
            kinds(&d),
            vec!["changed length", "ItemRemoved", "MarkerChanged", "changed effects, name", "ItemAdded"],
            "{:?}",
            d.changes.iter().map(|c| &c.summary).collect::<Vec<_>>()
        );
        assert!(d.changes.iter().all(|c| !c.summary.is_empty()));
        let _ = ba;
    }

    #[test]
    fn moved_clip_matches_by_source_not_as_add_and_remove() {
        let (mut p, seq, _) = setup();
        let b = p.duplicate_sequence(seq, Some("B")).unwrap();
        let first = p.seq(b).unwrap().video_tracks[0].items[0].id;
        let both = p.expand_linked(b, &[first]);
        p.move_items(b, &both, secs(20.0), 0, PlaceMode::Overwrite).unwrap();
        let d = p.compare_sequences(seq, b).unwrap();
        // Picture and sound both moved (linked); the title and marker are untouched.
        assert_eq!(kinds(&d), vec!["changed position", "changed position"]);
    }

    #[test]
    fn merge_all_makes_a_match_b() {
        let (mut p, seq, m) = setup();
        let b = p.duplicate_sequence(seq, Some("B")).unwrap();
        let s = p.seq(b).unwrap();
        let bv = s.video_tracks[0].items.clone();
        let title = s.video_tracks[1].items[0].id;
        p.trim(b, bv[0].id, crate::ops::Edge::Head, secs(0.5), crate::ops::TrimMode::Normal).unwrap();
        let blur = p.add_effect(b, bv[1].id, "razor.blur.gaussian", None).unwrap();
        p.set_param(b, bv[1].id, blur, "radius", Value::Float(33.0), None).unwrap();
        p.remove_items(b, &[title], false).unwrap();
        let v3 = p.add_track(b, TrackKind::Video, None).unwrap();
        p.add_clip(b, m, Some(TimeRange::at(Time::ZERO, secs(1.0))), secs(9.0), Some(v3), None, PlaceMode::Overwrite).unwrap();
        let (_, ba) = tracks(&p, b);
        p.add_transition(b, ba[0], secs(4.0), "razor.transition.audio_crossfade", secs(0.5), TransitionAlign::Center).unwrap();
        p.add_marker(b, secs(6.0), "new", MarkerKind::Chapter, crate::media::Label::Red).unwrap();
        let d = p.compare_sequences(seq, b).unwrap();
        assert!(!d.is_empty());
        let all: Vec<usize> = (0..d.changes.len()).collect();
        let mut h = History::default();
        let report = h.apply("merge", &mut p, |p| p.merge_sequence_changes(&d, &all)).unwrap();
        assert_valid(&p);
        assert_eq!(report.tracks_added.len(), 1);
        let after = p.compare_sequences(seq, b).unwrap();
        assert!(after.is_empty(), "{:#?}", after.changes);
        // Changed items kept their ids in A.
        assert!(report.changed.iter().all(|id| p.seq(seq).unwrap().item(*id).is_some()));
        // One undo takes the whole merge back.
        h.undo(&mut p);
        assert_eq!(p.compare_sequences(seq, b).unwrap().changes.len(), d.changes.len());
    }

    #[test]
    fn merge_some_and_stale_diffs() {
        let (mut p, seq, _) = setup();
        let b = p.duplicate_sequence(seq, Some("B")).unwrap();
        let bv = p.seq(b).unwrap().video_tracks[0].items.clone();
        p.rename_item(b, bv[0].id, "One").unwrap();
        p.rename_item(b, bv[1].id, "Two").unwrap();
        let d = p.compare_sequences(seq, b).unwrap();
        assert_eq!(d.changes.len(), 2);
        p.merge_sequence_changes(&d, &[1]).unwrap();
        assert_valid(&p);
        let names: Vec<String> = p.seq(seq).unwrap().video_tracks[0].items.iter().map(|i| i.name.clone()).collect();
        assert_eq!(names, vec!["clip", "Two"]);
        assert_eq!(p.compare_sequences(seq, b).unwrap().changes.len(), 1);
        // A diff whose item is gone fails without guessing, and nothing changes.
        let a0 = p.seq(seq).unwrap().video_tracks[0].items[0].id;
        p.remove_items(seq, &[a0], false).unwrap();
        let before = p.clone();
        let mut h = History::default();
        assert!(h.apply("merge", &mut p, |p| p.merge_sequence_changes(&d, &[0])).is_err());
        let mut before = before;
        before.revision = p.revision;
        assert!(p == before);
        assert!(p.merge_sequence_changes(&d, &[7]).is_err());
    }

    #[test]
    fn locked_tracks_refuse() {
        let (mut p, seq, _) = setup();
        let b = p.duplicate_sequence(seq, Some("B")).unwrap();
        let bv = p.seq(b).unwrap().video_tracks[0].items.clone();
        p.rename_item(b, bv[0].id, "One").unwrap();
        let d = p.compare_sequences(seq, b).unwrap();
        let (v, _) = tracks(&p, seq);
        p.update_track(seq, v[0], |t| t.locked = true).unwrap();
        assert_eq!(p.merge_sequence_changes(&d, &[0]), Err(EditError::Locked));
    }
}
