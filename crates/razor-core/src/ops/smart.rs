//! Smart editing plans and the ops that apply them.
//!
//! razor-smart's algorithms (music remix, cut to the beat, silence and filler cutting,
//! multicam SmartSwitch, cleanup, highlights) are pure functions that return a `SmartPlan`:
//! plain data the UI and the Ask AI tools can show before anything changes. `apply_smart_plan`
//! then makes every edit in it. Wrap the call in one `History` transaction so one undo takes the
//! whole plan back; on an error the transaction rolls back whatever was half applied.
//!
//! Times in a plan are timeline times unless a field says otherwise (`Segment::source`,
//! `AssemblyClip::source` and `AngleSwitch::at` are source or multicam times).

use crate::ids::*;
use crate::ops::{Edge, MIN_DURATION, PlaceMode, TrimMode};
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::{EditError, EditResult};
use serde::{Deserialize, Serialize};

pub use super::smart_mark::{PlanEffect, PlanMarker};

/// Transition used between remix segments on audio tracks.
pub const SMART_AUDIO_CROSSFADE: &str = "razor.transition.audio_crossfade";
/// Transition used between segments on video tracks.
pub const SMART_VIDEO_DISSOLVE: &str = "razor.transition.cross_dissolve";

/// One piece of a source laid end to end with the others (a remix of a song).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    /// Source time range of the media.
    pub source: TimeRange,
    /// Length of the crossfade from the previous segment into this one, centred on the join.
    /// Ignored on the first segment.
    #[serde(default)]
    pub crossfade_in: Time,
}

/// A clip to cut into the timeline (montage shots, highlight picks).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssemblyClip {
    pub media: MediaId,
    /// Source time range used.
    pub source: TimeRange,
    /// Timeline start.
    pub at: Time,
}

/// Move the cut at `at` on a track to `to` with a roll edit (both sides change, nothing else
/// moves).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CutMove {
    pub track: TrackId,
    pub at: Time,
    pub to: Time,
}

/// Trim an item's ends. `head` moves the head (positive = later, shorter), `tail` moves the tail
/// (negative = earlier, shorter).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemTrim {
    pub item: ItemId,
    #[serde(default)]
    pub head: Time,
    #[serde(default)]
    pub tail: Time,
}

/// Show `angle` from multicam time `at` on.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AngleSwitch {
    /// Multicam time (the item's source time).
    pub at: Time,
    pub angle: u32,
}

fn overwrite() -> PlaceMode {
    PlaceMode::Overwrite
}
fn yes() -> bool {
    true
}

/// One step of a plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SmartEdit {
    /// Cut these timeline ranges out and close each hole (extract). `tracks` empty = every
    /// unlocked track, so sync holds.
    RippleDelete {
        ranges: Vec<TimeRange>,
        #[serde(default)]
        tracks: Vec<TrackId>,
    },
    /// Lay `segments` of one media end to end on `track` from `at`, with a crossfade on each
    /// join that has one (audio crossfade on audio tracks, cross dissolve on video tracks).
    PlaceSegments {
        track: TrackId,
        media: MediaId,
        at: Time,
        segments: Vec<Segment>,
        #[serde(default = "overwrite")]
        mode: PlaceMode,
    },
    /// Cut clips into the timeline: picture on `video_track`, sound on `audio_track` (linked).
    Assemble {
        #[serde(default)]
        video_track: Option<TrackId>,
        #[serde(default)]
        audio_track: Option<TrackId>,
        clips: Vec<AssemblyClip>,
        #[serde(default = "overwrite")]
        mode: PlaceMode,
    },
    /// Roll cuts to new times. With `linked`, the sound (and anything else) linked to either side
    /// of a cut moves with it by the same amount; without, only the cut on `track` moves and the
    /// sound stays (an L or J cut).
    MoveCuts {
        moves: Vec<CutMove>,
        #[serde(default = "yes")]
        linked: bool,
    },
    /// Split `items` at each timeline time inside them.
    Split {
        items: Vec<ItemId>,
        times: Vec<Time>,
        #[serde(default = "yes")]
        linked: bool,
    },
    /// Trim item ends. `ripple` closes the space on the item's track; `linked` trims the
    /// linked partners by the same amounts.
    Trim {
        trims: Vec<ItemTrim>,
        #[serde(default)]
        ripple: bool,
        #[serde(default = "yes")]
        linked: bool,
    },
    /// Cut a multicam item into pieces showing the given angles.
    SwitchAngles { item: ItemId, switches: Vec<AngleSwitch> },
    /// Delete items (a remix replacing the original song, silent shots). `ripple` closes each
    /// gap on the item's own track; `linked` takes the linked partners too.
    Remove {
        items: Vec<ItemId>,
        #[serde(default)]
        ripple: bool,
        #[serde(default = "yes")]
        linked: bool,
    },
    /// Add sequence markers (auto chapters). `replace` drops existing markers of the kinds
    /// being added first.
    AddMarkers {
        markers: Vec<PlanMarker>,
        #[serde(default)]
        replace: bool,
    },
    /// Add clip effects with parameter values (Match Color from shot matching).
    AddEffects { effects: Vec<PlanEffect> },
}

/// A whole smart edit: what the UI previews and one undo step takes back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SmartPlan {
    /// Undo label, e.g. "Remove silences".
    pub label: String,
    pub edits: Vec<SmartEdit>,
}

impl SmartPlan {
    pub fn new(label: impl Into<String>) -> SmartPlan {
        SmartPlan { label: label.into(), edits: Vec::new() }
    }
    pub fn with(mut self, e: SmartEdit) -> SmartPlan {
        self.edits.push(e);
        self
    }
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }
}

/// What a plan did, so the timeline can light up the clips it touched.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SmartReport {
    /// Items the plan made (placed clips, pieces from splits).
    pub created: Vec<ItemId>,
    /// Existing items it changed.
    pub touched: Vec<ItemId>,
    /// Timeline time taken out by ripple deletes.
    pub removed: Time,
    /// Places where the project clamped a request (media handles, neighbours), one line each.
    pub notes: Vec<String>,
    /// Sequence markers the plan added.
    #[serde(default)]
    pub markers: Vec<MarkerId>,
}

impl SmartReport {
    fn touch(&mut self, id: ItemId) {
        if !self.touched.contains(&id) && !self.created.contains(&id) {
            self.touched.push(id);
        }
    }
}

fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

/// Sort, drop empties and merge overlapping or touching ranges.
pub fn normalize_ranges(ranges: &[TimeRange]) -> Vec<TimeRange> {
    let mut v: Vec<TimeRange> = ranges.iter().copied().filter(|r| !r.is_empty()).collect();
    v.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<TimeRange> = Vec::with_capacity(v.len());
    for r in v {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

impl Project {
    /// Apply every edit in `plan`, in order. Call inside one `History` transaction.
    pub fn apply_smart_plan(&mut self, seq: SequenceId, plan: &SmartPlan) -> EditResult<SmartReport> {
        self.seq(seq)?;
        let mut report = SmartReport::default();
        for e in &plan.edits {
            self.apply_smart_edit(seq, e, &mut report)?;
        }
        Ok(report)
    }

    /// Apply one plan step, adding what it did to `report`.
    pub fn apply_smart_edit(&mut self, seq: SequenceId, edit: &SmartEdit, report: &mut SmartReport) -> EditResult<()> {
        match edit {
            SmartEdit::RippleDelete { ranges, tracks } => {
                report.removed += self.smart_ripple_delete(seq, ranges, tracks)?;
            }
            SmartEdit::PlaceSegments { track, media, at, segments, mode } => {
                let (ids, notes) = self.smart_place_segments(seq, *track, *media, *at, segments, *mode)?;
                report.created.extend(ids);
                report.notes.extend(notes);
            }
            SmartEdit::Assemble { video_track, audio_track, clips, mode } => {
                let (ids, notes) = self.smart_assemble(seq, *video_track, *audio_track, clips, *mode)?;
                report.created.extend(ids);
                report.notes.extend(notes);
            }
            SmartEdit::MoveCuts { moves, linked } => {
                let (touched, notes) = self.smart_move_cuts(seq, moves, *linked)?;
                for id in touched {
                    report.touch(id);
                }
                report.notes.extend(notes);
            }
            SmartEdit::Split { items, times, linked } => {
                let made = self.smart_split(seq, items, times, *linked)?;
                for id in items {
                    report.touch(*id);
                }
                report.created.extend(made);
            }
            SmartEdit::Trim { trims, ripple, linked } => {
                let (touched, notes) = self.smart_trim(seq, trims, *ripple, *linked)?;
                for id in touched {
                    report.touch(id);
                }
                report.notes.extend(notes);
            }
            SmartEdit::SwitchAngles { item, switches } => {
                let made = self.smart_switch_angles(seq, *item, switches)?;
                report.touch(*item);
                report.created.extend(made);
            }
            SmartEdit::Remove { items, ripple, linked } => {
                let s = self.seq(seq)?;
                for id in items {
                    s.item(*id).ok_or_else(|| not_found(id))?;
                }
                let ids = if *linked { self.expand_linked(seq, items) } else { items.clone() };
                self.remove_items(seq, &ids, *ripple)?;
                report.touched.retain(|t| !ids.contains(t));
                report.created.retain(|t| !ids.contains(t));
            }
            SmartEdit::AddMarkers { markers, replace } => {
                report.markers.extend(self.smart_add_markers(seq, markers, *replace)?);
            }
            SmartEdit::AddEffects { effects } => {
                for id in self.smart_add_effects(seq, effects)? {
                    report.touch(id);
                }
            }
        }
        Ok(())
    }

    /// Ripple delete many timeline ranges at once (latest first, so earlier ranges keep their
    /// times). Returns the total time removed.
    pub fn smart_ripple_delete(&mut self, seq: SequenceId, ranges: &[TimeRange], tracks: &[TrackId]) -> EditResult<Time> {
        let s = self.seq(seq)?;
        for t in tracks {
            s.track(*t).ok_or_else(|| not_found(t))?;
        }
        let merged = normalize_ranges(ranges);
        let mut total = Time::ZERO;
        for r in merged.iter().rev() {
            let r = TimeRange::new(r.start.max(Time::ZERO), r.end);
            if r.is_empty() {
                continue;
            }
            self.ripple_delete_range(seq, r, tracks)?;
            total += r.duration();
        }
        Ok(total)
    }

    /// Lay segments of one media end to end on a track. Crossfades are clamped to the media
    /// handles each side of the join and to half of each segment. Returns the new item ids and
    /// a note for each clamped crossfade.
    pub fn smart_place_segments(
        &mut self,
        seq: SequenceId,
        track: TrackId,
        media: MediaId,
        at: Time,
        segments: &[Segment],
        mode: PlaceMode,
    ) -> EditResult<(Vec<ItemId>, Vec<String>)> {
        let kind = self.seq(seq)?.track(track).ok_or_else(|| not_found(track))?.kind;
        let media_len = self.media(media).ok_or_else(|| not_found(media))?.info.duration;
        let audio = kind == TrackKind::Audio;
        let mut ids = Vec::new();
        let mut notes = Vec::new();
        let mut t = at.max(Time::ZERO);
        let mut prev: Option<Segment> = None;
        for seg in segments {
            if seg.source.duration() < MIN_DURATION {
                return Err(EditError::Invalid(format!("segment {} to {} is too short", seg.source.start, seg.source.end)));
            }
            if seg.source.start < Time::ZERO || (media_len < Time::MAX && seg.source.end > media_len) {
                return Err(EditError::Invalid(format!("segment {} to {} is outside the media", seg.source.start, seg.source.end)));
            }
            let (v, a) = self.make_clip(media, Some(seg.source), t, !audio, audio)?;
            let mut item = if audio { a.into_iter().next() } else { v }
                .ok_or_else(|| EditError::Invalid(format!("media has no {} stream", if audio { "audio" } else { "video" })))?;
            item.link = None;
            let id = self.place_item(seq, track, item, mode)?;
            if let Some(p) = prev {
                if seg.crossfade_in > Time::ZERO {
                    let after = if media_len < Time::MAX { media_len - p.source.end } else { Time::MAX };
                    let before = seg.source.start;
                    let half = Time(seg.crossfade_in.0 / 2)
                        .min(after)
                        .min(before)
                        .min(Time(p.source.duration().0 / 2))
                        .min(Time(seg.source.duration().0 / 2));
                    let d = Time(half.0 * 2);
                    if d < seg.crossfade_in {
                        notes.push(format!("crossfade at {} shortened to {} (not enough media each side)", t, d));
                    }
                    if d > Time::ZERO {
                        let kind = if audio { SMART_AUDIO_CROSSFADE } else { SMART_VIDEO_DISSOLVE };
                        self.add_transition(seq, track, t, kind, d, TransitionAlign::Center)?;
                    }
                }
            }
            ids.push(id);
            t += seg.source.duration();
            prev = Some(*seg);
        }
        Ok((ids, notes))
    }

    /// Cut clips into the timeline. Returns every new item id (picture and sound).
    pub fn smart_assemble(
        &mut self,
        seq: SequenceId,
        video_track: Option<TrackId>,
        audio_track: Option<TrackId>,
        clips: &[AssemblyClip],
        mode: PlaceMode,
    ) -> EditResult<(Vec<ItemId>, Vec<String>)> {
        if video_track.is_none() && audio_track.is_none() {
            return Err(EditError::Invalid("assemble needs a video or an audio track".into()));
        }
        let mut ids = Vec::new();
        let mut notes = Vec::new();
        for c in clips {
            let made = self.add_clip(seq, c.media, Some(c.source), c.at, video_track, audio_track, mode)?;
            if made.is_empty() {
                notes.push(format!("{} has nothing for the target tracks", c.media));
            }
            ids.extend(made);
        }
        Ok((ids, notes))
    }

    /// Roll cuts. Returns the items that changed and a note for each cut that couldn't move all
    /// the way (not enough media).
    pub fn smart_move_cuts(&mut self, seq: SequenceId, moves: &[CutMove], linked: bool) -> EditResult<(Vec<ItemId>, Vec<String>)> {
        let mut touched = Vec::new();
        let mut notes = Vec::new();
        for m in moves {
            let want = m.to - m.at;
            if want == Time::ZERO {
                continue;
            }
            let s = self.seq(seq)?;
            let t = s.track(m.track).ok_or_else(|| not_found(m.track))?;
            let left = t.items.iter().find(|i| i.end() == m.at).map(|i| (i.id, i.link));
            let right = t.items.iter().find(|i| i.start == m.at).map(|i| (i.id, i.link));
            let (Some((l, l_link)), Some((r, r_link))) = (left, right) else {
                return Err(EditError::Invalid(format!("no cut at {} on {}", m.at, m.track)));
            };
            // The sound (or other picture) linked to each side of the cut goes to the same new
            // time, wherever its edge was: the shot changes picture and sound on the beat. Where
            // both sides' partners meet, that edit rolls; where only one side has one (a still,
            // a gap, sound shorter than the picture), its edge trims. Rolls and trims never slide
            // media against the timeline, so a partner that runs short stays in sync.
            let mut partners: Vec<(ItemId, Edge, TrimMode, Time)> = Vec::new();
            if linked {
                for ot in s.tracks().filter(|x| x.id != m.track && !x.locked) {
                    let find = |link: Option<LinkId>| link.and_then(|k| ot.items.iter().find(|i| i.link == Some(k)));
                    match (find(l_link), find(r_link)) {
                        (Some(pl), Some(pr)) if pl.id != pr.id && pl.end() == pr.start => partners.push((pl.id, Edge::Tail, TrimMode::Roll, pl.end())),
                        (Some(pl), Some(pr)) if pl.id == pr.id => {}
                        (pl, pr) => {
                            if let Some(pl) = pl {
                                partners.push((pl.id, Edge::Tail, TrimMode::Normal, pl.end()));
                            }
                            if let Some(pr) = pr {
                                partners.push((pr.id, Edge::Head, TrimMode::Normal, pr.start));
                            }
                        }
                    }
                }
                // Shrinking edges first, so a growing one finds the room they leave.
                partners.sort_by_key(|(_, e, _, at)| {
                    let grows = match e {
                        Edge::Tail => m.to > *at,
                        Edge::Head => m.to < *at,
                    };
                    grows as u8
                });
            }
            let d = self.trim(seq, l, Edge::Tail, want, TrimMode::Roll)?;
            if d != want {
                notes.push(format!("cut at {} moved {} instead of {}", m.at, d, want));
            }
            let cut = m.at + d;
            let mut moved = d != Time::ZERO;
            for (p, e, mode, at) in &partners {
                let got = self.trim(seq, *p, *e, cut - *at, *mode)?;
                moved |= got != Time::ZERO;
                if got != cut - *at {
                    notes.push(format!("linked cut at {} reached {} instead of {}", at, *at + got, cut));
                }
            }
            // A caption that started or ended on the cut (it belongs to one shot) follows it,
            // like the sound, unless that would run it into its neighbour.
            if linked && d != Time::ZERO {
                for c in &mut self.seq_mut(seq)?.captions {
                    let n = c.cues.len();
                    for i in 0..n {
                        let (prev_end, next_start) = (i.checked_sub(1).map(|j| c.cues[j].end), c.cues.get(i + 1).map(|q| q.start));
                        let q = &mut c.cues[i];
                        if q.end == m.at && cut > q.start && next_start.is_none_or(|ns| cut <= ns || ns == m.at) {
                            q.end = cut;
                        } else if q.start == m.at && cut < q.end && prev_end.is_none_or(|pe| cut >= pe || pe == m.at) {
                            q.start = cut;
                        }
                    }
                }
            }
            if moved {
                touched.push(l);
                touched.push(r);
                let s = self.seq(seq)?;
                for (p, e, mode, _) in &partners {
                    touched.push(*p);
                    if *mode == TrimMode::Roll
                        && *e == Edge::Tail
                        && let Some(t) = s.track_of(*p)
                        && let Some(it) = s.item(*p)
                        && let Some(n) = t.items.iter().find(|i| i.start == it.end())
                    {
                        touched.push(n.id);
                    }
                }
            }
        }
        touched.sort();
        touched.dedup();
        Ok((touched, notes))
    }

    /// Split items at each time strictly inside them. Returns the new right-hand pieces.
    pub fn smart_split(&mut self, seq: SequenceId, items: &[ItemId], times: &[Time], linked: bool) -> EditResult<Vec<ItemId>> {
        {
            let s = self.seq(seq)?;
            for id in items {
                s.item(*id).ok_or_else(|| not_found(id))?;
            }
        }
        let ids = if linked { self.expand_linked(seq, items) } else { items.to_vec() };
        let mut ts: Vec<Time> = times.to_vec();
        ts.sort();
        ts.dedup();
        let mut made = Vec::new();
        // Latest first: the original ids keep the left pieces, so every later split still finds
        // its item under the original id.
        for &t in ts.iter().rev() {
            made.extend(self.split_items(seq, &ids, t)?);
        }
        Ok(made)
    }

    /// Trim item ends. Linked partners get the same trim so picture and sound stay together.
    pub fn smart_trim(&mut self, seq: SequenceId, trims: &[ItemTrim], ripple: bool, linked: bool) -> EditResult<(Vec<ItemId>, Vec<String>)> {
        let mode = if ripple { TrimMode::Ripple } else { TrimMode::Normal };
        let mut touched = Vec::new();
        let mut notes = Vec::new();
        for tr in trims {
            self.seq(seq)?.item(tr.item).ok_or_else(|| not_found(tr.item))?;
            let group = if linked { self.expand_linked(seq, &[tr.item]) } else { vec![tr.item] };
            for (edge, want) in [(Edge::Head, tr.head), (Edge::Tail, tr.tail)] {
                if want == Time::ZERO {
                    continue;
                }
                let mut d = want;
                let mut done: Vec<ItemId> = Vec::new();
                for id in &group {
                    let got = self.trim(seq, *id, edge, d, mode)?;
                    if got != d {
                        let fix = got - d;
                        for q in &done {
                            self.trim(seq, *q, edge, fix, mode)?;
                        }
                        d = got;
                    }
                    done.push(*id);
                }
                if d != want {
                    notes.push(format!("{} {:?} trimmed {} instead of {}", tr.item, edge, d, want));
                }
                if d != Time::ZERO {
                    touched.extend(group.iter().copied());
                }
            }
        }
        touched.sort();
        touched.dedup();
        Ok((touched, notes))
    }

    /// Cut a multicam item at each switch and set the angle of every piece. Switches at or
    /// before the item's start set its first angle; switches past its end are ignored.
    /// Returns the new pieces.
    pub fn smart_switch_angles(&mut self, seq: SequenceId, item: ItemId, switches: &[AngleSwitch]) -> EditResult<Vec<ItemId>> {
        let s = self.seq(seq)?;
        let it = s.item(item).ok_or_else(|| not_found(item))?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let ItemKind::Multicam { multicam, source_in, angle: first_angle, .. } = it.kind else {
            return Err(EditError::Invalid(format!("{item} is not a multicam clip")));
        };
        let angles = self.multicam(multicam).map(|m| m.angles.len() as u32);
        let (start, end) = (it.start, it.end());
        let mut sw: Vec<AngleSwitch> = switches.to_vec();
        sw.sort_by_key(|a| a.at);
        if let Some(n) = angles {
            if let Some(bad) = sw.iter().find(|a| a.angle >= n) {
                return Err(EditError::Invalid(format!("angle {} doesn't exist (multicam has {n})", bad.angle)));
            }
        }
        // Timeline cut points with the angle that starts there.
        let mut angle0 = first_angle;
        let mut cuts: Vec<(Time, u32)> = Vec::new();
        for a in &sw {
            let t = start + (a.at - source_in);
            if t <= start {
                angle0 = a.angle;
            } else if t < end {
                let cur = cuts.last().map(|c| c.1).unwrap_or(angle0);
                if a.angle != cur {
                    cuts.push((t, a.angle));
                }
            }
        }
        // No piece may come out shorter than MIN_DURATION. A cut too close to the one before
        // (or to the item's head) hands its angle to that earlier piece; a cut too close to
        // the tail is dropped.
        let mut kept: Vec<(Time, u32)> = Vec::new();
        let mut last = start;
        for c in cuts {
            if c.0 - last < MIN_DURATION {
                match kept.last_mut() {
                    Some(k) => k.1 = c.1,
                    None => angle0 = c.1,
                }
                continue;
            }
            if end - c.0 < MIN_DURATION {
                break;
            }
            kept.push(c);
            last = c.0;
        }
        // Merging can leave neighbours showing the same angle: those cuts do nothing.
        let mut prev = angle0;
        kept.retain(|c| {
            let keep = c.1 != prev;
            prev = c.1;
            keep
        });
        let set_angle = |p: &mut Project, id: ItemId, a: u32| {
            p.update_item(seq, id, |it| {
                if let ItemKind::Multicam { angle, .. } = &mut it.kind {
                    *angle = a;
                }
            })
        };
        set_angle(self, item, angle0)?;
        let mut made = Vec::new();
        for &(t, a) in kept.iter().rev() {
            let right = self.split_items(seq, &[item], t)?;
            for r in right {
                set_angle(self, r, a)?;
                made.push(r);
            }
        }
        made.reverse();
        Ok(made)
    }

    /// Everything wrong with a sequence's structure, one line each (empty when it's sound):
    /// items out of order or overlapping, too short, on the wrong kind of track, reading past
    /// their media, transitions off any cut, multicam angles that don't exist.
    pub fn smart_check(&self, seq: SequenceId) -> Vec<String> {
        let mut errs = Vec::new();
        let Some(s) = self.sequence(seq) else {
            return vec![format!("no sequence {seq}")];
        };
        for t in s.tracks() {
            for (i, it) in t.items.iter().enumerate() {
                if it.start < Time::ZERO {
                    errs.push(format!("{}: {} starts before 0", t.name, it.id));
                }
                if it.duration < MIN_DURATION {
                    errs.push(format!("{}: {} is {} long", t.name, it.id, it.duration));
                }
                if let Some(n) = t.items.get(i + 1) {
                    if n.start < it.end() {
                        errs.push(format!("{}: {} overlaps {}", t.name, it.id, n.id));
                    }
                }
                let ok_kind = match (&it.kind, t.kind) {
                    (ItemKind::Media { stream: Stream::Video, .. }, TrackKind::Audio) => false,
                    (ItemKind::Media { stream: Stream::Audio { .. }, .. }, TrackKind::Video) => false,
                    (ItemKind::Title(_) | ItemKind::Shape(_) | ItemKind::Generator(_) | ItemKind::Adjustment, TrackKind::Audio) => false,
                    _ => true,
                };
                if !ok_kind {
                    errs.push(format!("{}: {} is on the wrong kind of track", t.name, it.id));
                }
                if let Some(sin) = it.source_in() {
                    let len = self.source_duration(&it.kind);
                    let normal = it.speed().map(|sp| sp.remap.is_empty()).unwrap_or(true);
                    if sin < Time::ZERO {
                        errs.push(format!("{}: {} reads before its source", t.name, it.id));
                    } else if normal && len < Time::MAX && sin + it.source_span() > len + Time(1000) {
                        errs.push(format!("{}: {} reads past the end of its source", t.name, it.id));
                    }
                }
                if let ItemKind::Multicam { multicam, angle, .. } = &it.kind {
                    if let Some(mc) = self.multicam(*multicam) {
                        if *angle as usize >= mc.angles.len() {
                            errs.push(format!("{}: {} shows missing angle {angle}", t.name, it.id));
                        }
                    }
                }
            }
            for x in &t.transitions {
                if !t.items.iter().any(|i| i.start == x.at || i.end() == x.at) {
                    errs.push(format!("{}: transition {} is not on a cut", t.name, x.id));
                }
            }
        }
        errs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::History;
    use crate::media::*;

    fn secs(s: f64) -> Time {
        Time::from_secs(s)
    }

    fn add_media(p: &mut Project, len: f64, video: bool, audio: bool) -> MediaId {
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: format!("{id}.mp4"),
            name: format!("{id}"),
            bin: None,
            info: MediaInfo {
                kind: if video { MediaKind::Video } else { MediaKind::Audio },
                duration: secs(len),
                video: video.then(|| VideoInfo { width: 1920, height: 1080, ..Default::default() }),
                audio: if audio { vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }] } else { vec![] },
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
        id
    }

    fn setup() -> (Project, SequenceId, TrackId, TrackId) {
        let p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let s = p.sequence(seq).unwrap();
        let (v1, a1) = (s.video_tracks[0].id, s.audio_tracks[0].id);
        (p, seq, v1, a1)
    }

    fn assert_sound(p: &Project, seq: SequenceId) {
        let errs = p.smart_check(seq);
        assert!(errs.is_empty(), "{errs:?}");
    }

    #[test]
    fn ripple_delete_many_ranges_latest_first() {
        let (mut p, seq, v1, a1) = setup();
        let m = add_media(&mut p, 20.0, true, true);
        p.add_clip(seq, m, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let ranges = [
            TimeRange::new(secs(10.0), secs(12.0)),
            TimeRange::new(secs(2.0), secs(3.0)),
            TimeRange::new(secs(2.5), secs(4.0)),
            TimeRange::new(secs(15.0), secs(15.0)),
        ];
        let mut h = History::default();
        let plan = SmartPlan::new("cut").with(SmartEdit::RippleDelete { ranges: ranges.to_vec(), tracks: vec![] });
        let r = h.apply("cut", &mut p, |p| p.apply_smart_plan(seq, &plan)).unwrap();
        assert_eq!(r.removed, secs(4.0));
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.duration(), secs(16.0));
        // V1: 0-2, then source 4-10 at 2-8, then source 12-20 at 8-16.
        let v = &s.video_tracks[0].items;
        assert_eq!(v.len(), 3);
        assert_eq!(v[1].start, secs(2.0));
        assert_eq!(v[1].source_in(), Some(secs(4.0)));
        assert_eq!(v[2].start, secs(8.0));
        assert_eq!(v[2].source_in(), Some(secs(12.0)));
        assert_eq!(s.audio_tracks[0].items.len(), 3);
        assert_sound(&p, seq);
        assert!(h.undo(&mut p));
        assert_eq!(p.sequence(seq).unwrap().duration(), secs(20.0));
    }

    #[test]
    fn place_segments_with_crossfades() {
        let (mut p, seq, _, a1) = setup();
        let song = add_media(&mut p, 60.0, false, true);
        let segs = [
            Segment { source: TimeRange::new(Time::ZERO, secs(8.0)), crossfade_in: Time::ZERO },
            Segment { source: TimeRange::new(secs(40.0), secs(60.0)), crossfade_in: secs(0.5) },
        ];
        let (ids, notes) = p.smart_place_segments(seq, a1, song, secs(1.0), &segs, PlaceMode::Overwrite).unwrap();
        assert_eq!(ids.len(), 2);
        assert!(notes.is_empty(), "{notes:?}");
        let s = p.sequence(seq).unwrap();
        let t = &s.audio_tracks[0];
        assert_eq!(t.items[1].start, secs(9.0));
        assert_eq!(t.items[1].source_in(), Some(secs(40.0)));
        assert_eq!(t.transitions.len(), 1);
        assert_eq!(t.transitions[0].at, secs(9.0));
        assert_eq!(t.transitions[0].duration, secs(0.5));
        assert_eq!(t.transitions[0].kind, SMART_AUDIO_CROSSFADE);
        assert_sound(&p, seq);
    }

    #[test]
    fn crossfade_clamps_to_handles() {
        let (mut p, seq, _, a1) = setup();
        let song = add_media(&mut p, 30.0, false, true);
        // Second segment starts 0.1 s into the file: only 0.1 s of handle before it.
        let segs = [
            Segment { source: TimeRange::new(secs(20.0), secs(25.0)), crossfade_in: Time::ZERO },
            Segment { source: TimeRange::new(secs(0.1), secs(5.0)), crossfade_in: secs(1.0) },
        ];
        let (_, notes) = p.smart_place_segments(seq, a1, song, Time::ZERO, &segs, PlaceMode::Overwrite).unwrap();
        assert_eq!(notes.len(), 1);
        let t = &p.sequence(seq).unwrap().audio_tracks[0];
        assert_eq!(t.transitions[0].duration, secs(0.2));
        // A segment past the media end is refused.
        let bad = [Segment { source: TimeRange::new(secs(29.0), secs(31.0)), crossfade_in: Time::ZERO }];
        assert!(p.smart_place_segments(seq, a1, song, secs(40.0), &bad, PlaceMode::Overwrite).is_err());
    }

    #[test]
    fn assemble_and_move_linked_cuts() {
        let (mut p, seq, v1, a1) = setup();
        let m = add_media(&mut p, 30.0, true, true);
        let clips = [
            AssemblyClip { media: m, source: TimeRange::new(secs(5.0), secs(9.0)), at: Time::ZERO },
            AssemblyClip { media: m, source: TimeRange::new(secs(15.0), secs(19.0)), at: secs(4.0) },
        ];
        let (ids, _) = p.smart_assemble(seq, Some(v1), Some(a1), &clips, PlaceMode::Overwrite).unwrap();
        assert_eq!(ids.len(), 4);
        let plan = SmartPlan::new("snap").with(SmartEdit::MoveCuts { moves: vec![CutMove { track: v1, at: secs(4.0), to: secs(3.5) }], linked: true });
        let r = p.apply_smart_plan(seq, &plan).unwrap();
        assert!(r.notes.is_empty(), "{:?}", r.notes);
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.video_tracks[0].items[1].start, secs(3.5));
        assert_eq!(s.audio_tracks[0].items[1].start, secs(3.5));
        assert_eq!(s.audio_tracks[0].items[1].source_in(), Some(secs(14.5)));
        assert_eq!(r.touched.len(), 4);
        assert_sound(&p, seq);
    }

    /// Picture `src` at `at` on V1 and its sound `a_src` at `a_at` on A1, linked.
    fn split_clip(p: &mut Project, seq: SequenceId, m: MediaId, at: f64, src: (f64, f64), a_at: f64, a_src: (f64, f64)) -> (ItemId, ItemId) {
        let s = p.sequence(seq).unwrap();
        let (v1, a1) = (s.video_tracks[0].id, s.audio_tracks[0].id);
        let (v, _) = p.make_clip(m, Some(TimeRange::new(secs(src.0), secs(src.1))), secs(at), true, false).unwrap();
        let (_, a) = p.make_clip(m, Some(TimeRange::new(secs(a_src.0), secs(a_src.1))), secs(a_at), false, true).unwrap();
        let vi = p.place_item(seq, v1, v.unwrap(), PlaceMode::Overwrite).unwrap();
        let ai = p.place_item(seq, a1, a.into_iter().next().unwrap(), PlaceMode::Overwrite).unwrap();
        p.link_items(seq, &[vi, ai]).unwrap();
        (vi, ai)
    }

    /// Picture and sound of a clip still play the same moment of the media.
    fn in_sync(p: &Project, seq: SequenceId, v: ItemId, a: ItemId) -> bool {
        let s = p.sequence(seq).unwrap();
        let (v, a) = (s.item(v).unwrap(), s.item(a).unwrap());
        v.start - v.source_in().unwrap() == a.start - a.source_in().unwrap()
    }

    #[test]
    fn moved_cuts_take_the_sound_whatever_its_edge() {
        let mv = |at: f64, to: f64, track: TrackId| SmartPlan::new("snap").with(SmartEdit::MoveCuts { moves: vec![CutMove { track, at: secs(at), to: secs(to) }], linked: true });

        // Sound a little shorter than its picture (a phone clip): a's sound ends at 3.8, b's
        // starts with its picture at 4. Both sound edges land on the new cut.
        let (mut p, seq, v1, _) = setup();
        let m = add_media(&mut p, 30.0, true, true);
        let (a, aa) = split_clip(&mut p, seq, m, 0.0, (2.0, 6.0), 0.0, (2.0, 5.8));
        let (b, ba) = split_clip(&mut p, seq, m, 4.0, (10.0, 14.0), 4.0, (10.0, 14.0));
        let r = p.apply_smart_plan(seq, &mv(4.0, 3.5, v1)).unwrap();
        assert!(r.notes.is_empty(), "{:?}", r.notes);
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.item(aa).unwrap().end(), secs(3.5));
        assert_eq!(s.item(ba).unwrap().start, secs(3.5));
        assert!(in_sync(&p, seq, a, aa) && in_sync(&p, seq, b, ba));

        // A split edit left by an earlier picture-only snap (a's sound runs 0.5 s under b): the
        // sound cut lands on the beat with the picture.
        let (mut p, seq, v1, _) = setup();
        let m = add_media(&mut p, 30.0, true, true);
        let (a, aa) = split_clip(&mut p, seq, m, 0.0, (2.0, 6.0), 0.0, (2.0, 6.5));
        let (b, ba) = split_clip(&mut p, seq, m, 4.0, (10.0, 14.0), 4.5, (10.5, 14.0));
        p.apply_smart_plan(seq, &mv(4.0, 3.5, v1)).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!((s.item(a).unwrap().end(), s.item(aa).unwrap().end(), s.item(ba).unwrap().start), (secs(3.5), secs(3.5), secs(3.5)));
        assert!(in_sync(&p, seq, a, aa) && in_sync(&p, seq, b, ba));

        // A still after the clip has no sound: a's sound grows into the gap under the still.
        let (mut p, seq, v1, _) = setup();
        let m = add_media(&mut p, 30.0, true, true);
        let still = add_media(&mut p, 30.0, true, false);
        let (a, aa) = split_clip(&mut p, seq, m, 0.0, (2.0, 6.0), 0.0, (2.0, 6.0));
        p.add_clip(seq, still, Some(TimeRange::new(secs(0.0), secs(4.0))), secs(4.0), Some(v1), None, PlaceMode::Overwrite).unwrap();
        p.apply_smart_plan(seq, &mv(4.0, 4.5, v1)).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!((s.item(a).unwrap().end(), s.item(aa).unwrap().end()), (secs(4.5), secs(4.5)));
        assert!(in_sync(&p, seq, a, aa));
        assert_sound(&p, seq);

        // A caption that ended with shot a follows the cut; one that started with b too.
        let (mut p, seq, v1, _) = setup();
        let m = add_media(&mut p, 30.0, true, true);
        split_clip(&mut p, seq, m, 0.0, (2.0, 6.0), 0.0, (2.0, 6.0));
        split_clip(&mut p, seq, m, 4.0, (10.0, 14.0), 4.0, (10.0, 14.0));
        let ct = p.add_caption_track(seq, "caps", "en").unwrap();
        p.add_cue(seq, ct, secs(2.0), secs(4.0), "end of a").unwrap();
        p.add_cue(seq, ct, secs(4.0), secs(5.0), "start of b").unwrap();
        p.apply_smart_plan(seq, &mv(4.0, 3.5, v1)).unwrap();
        let cues: Vec<(Time, Time)> = p.sequence(seq).unwrap().captions[0].cues.iter().map(|q| (q.start, q.end)).collect();
        assert_eq!(cues, vec![(secs(2.0), secs(3.5)), (secs(3.5), secs(5.0))]);

        // Picture only: the sound stays where it was.
        let (mut p, seq, v1, _) = setup();
        let m = add_media(&mut p, 30.0, true, true);
        let (_, aa) = split_clip(&mut p, seq, m, 0.0, (2.0, 6.0), 0.0, (2.0, 6.0));
        let (b, ba) = split_clip(&mut p, seq, m, 4.0, (10.0, 14.0), 4.0, (10.0, 14.0));
        let plan = SmartPlan::new("snap").with(SmartEdit::MoveCuts { moves: vec![CutMove { track: v1, at: secs(4.0), to: secs(3.5) }], linked: false });
        p.apply_smart_plan(seq, &plan).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!((s.item(b).unwrap().start, s.item(aa).unwrap().end(), s.item(ba).unwrap().start), (secs(3.5), secs(4.0), secs(4.0)));
    }

    #[test]
    fn move_cut_clamps_to_media() {
        let (mut p, seq, v1, _) = setup();
        let m = add_media(&mut p, 10.0, true, false);
        // Second clip starts at source 0: no room to roll the cut earlier.
        let clips = [
            AssemblyClip { media: m, source: TimeRange::new(secs(0.0), secs(4.0)), at: Time::ZERO },
            AssemblyClip { media: m, source: TimeRange::new(secs(0.0), secs(4.0)), at: secs(4.0) },
        ];
        p.smart_assemble(seq, Some(v1), None, &clips, PlaceMode::Overwrite).unwrap();
        let (_, notes) = p.smart_move_cuts(seq, &[CutMove { track: v1, at: secs(4.0), to: secs(3.0) }], true).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(p.sequence(seq).unwrap().video_tracks[0].items[1].start, secs(4.0));
        assert!(p.smart_move_cuts(seq, &[CutMove { track: v1, at: secs(2.0), to: secs(3.0) }], true).is_err());
    }

    #[test]
    fn split_and_trim_linked() {
        let (mut p, seq, v1, a1) = setup();
        let m = add_media(&mut p, 30.0, true, true);
        let ids = p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(12.0))), Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let made = p.smart_split(seq, &[ids[0]], &[secs(8.0), secs(4.0), secs(4.0), secs(20.0)], true).unwrap();
        assert_eq!(made.len(), 4);
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.video_tracks[0].items.len(), 3);
        assert_eq!(s.audio_tracks[0].items.len(), 3);
        let mid = s.video_tracks[0].items[1].id;
        let (_, notes) = p
            .smart_trim(seq, &[ItemTrim { item: mid, head: secs(1.0), tail: secs(-1.0) }], true, true)
            .unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        let s = p.sequence(seq).unwrap();
        for t in [&s.video_tracks[0], &s.audio_tracks[0]] {
            assert_eq!(t.items[1].start, secs(4.0));
            assert_eq!(t.items[1].duration, secs(2.0));
            assert_eq!(t.items[1].source_in(), Some(secs(5.0)));
            assert_eq!(t.items[2].start, secs(6.0));
        }
        assert_sound(&p, seq);
    }

    #[test]
    fn switch_angles_on_multicam() {
        let (mut p, seq, v1, _) = setup();
        let ms: Vec<MediaId> = (0..3).map(|_| add_media(&mut p, 120.0, true, true)).collect();
        let mc: MulticamId = p.alloc();
        p.multicams.push(Multicam {
            id: mc,
            name: "mc".into(),
            angles: ms.iter().enumerate().map(|(i, m)| Angle { name: format!("cam {i}"), media: *m, offset: Time::ZERO }).collect(),
            duration: secs(120.0),
        });
        let item = Item {
            id: p.alloc(),
            name: "mc".into(),
            start: secs(10.0),
            duration: secs(30.0),
            kind: ItemKind::Multicam { multicam: mc, source_in: secs(5.0), angle: 0, audio_angle: Some(0) },
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        };
        let id = p.place_item(seq, v1, item, PlaceMode::Overwrite).unwrap();
        let sw = [
            AngleSwitch { at: secs(0.0), angle: 2 },
            AngleSwitch { at: secs(10.0), angle: 1 },
            AngleSwitch { at: secs(12.0), angle: 1 },
            AngleSwitch { at: secs(20.0), angle: 0 },
            AngleSwitch { at: secs(90.0), angle: 2 },
        ];
        let made = p.smart_switch_angles(seq, id, &sw).unwrap();
        assert_eq!(made.len(), 2);
        let s = p.sequence(seq).unwrap();
        let items = &s.video_tracks[0].items;
        let got: Vec<(f64, u32)> = items
            .iter()
            .map(|i| (i.start.secs(), if let ItemKind::Multicam { angle, .. } = i.kind { angle } else { 99 }))
            .collect();
        assert_eq!(got, vec![(10.0, 2), (15.0, 1), (25.0, 0)]);
        assert_eq!(items[1].source_in(), Some(secs(10.0)));
        assert_sound(&p, seq);
        assert!(p.smart_switch_angles(seq, id, &[AngleSwitch { at: secs(6.0), angle: 7 }]).is_err());
    }

    #[test]
    fn plan_roundtrips_through_json() {
        let plan = SmartPlan::new("x")
            .with(SmartEdit::RippleDelete { ranges: vec![TimeRange::new(Time(1), Time(5))], tracks: vec![] })
            .with(SmartEdit::SwitchAngles { item: ItemId(4), switches: vec![AngleSwitch { at: Time(3), angle: 1 }] });
        let j = serde_json::to_string(&plan).unwrap();
        assert!(j.contains("\"type\":\"ripple_delete\""));
        let back: SmartPlan = serde_json::from_str(&j).unwrap();
        assert_eq!(back, plan);
        // Defaults fill in.
        let e: SmartEdit = serde_json::from_str(r#"{"type":"trim","trims":[{"item":3,"head":100}]}"#).unwrap();
        assert_eq!(e, SmartEdit::Trim { trims: vec![ItemTrim { item: ItemId(3), head: Time(100), tail: Time::ZERO }], ripple: false, linked: true });
    }

    #[test]
    fn check_finds_broken_structure() {
        let (mut p, seq, v1, a1) = setup();
        let m = add_media(&mut p, 10.0, true, true);
        p.add_clip(seq, m, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        assert_sound(&p, seq);
        let s = p.sequence_mut(seq).unwrap();
        let mut dup = s.video_tracks[0].items[0].clone();
        dup.start = secs(5.0);
        *dup.source_in_mut().unwrap() = secs(5.0);
        s.video_tracks[0].items.push(dup);
        let errs = p.smart_check(seq);
        assert!(errs.iter().any(|e| e.contains("overlaps")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("past the end")), "{errs:?}");
    }

    #[test]
    fn markers_and_effects_steps() {
        let (mut p, seq, v1, a1) = setup();
        let m = add_media(&mut p, 10.0, true, true);
        let ids = p.add_clip(seq, m, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        p.add_marker(seq, secs(1.0), "old chapter", MarkerKind::Chapter, Label::None).unwrap();
        p.add_marker(seq, secs(2.0), "keep me", MarkerKind::Todo, Label::None).unwrap();
        let ch = |t: f64, n: &str| PlanMarker { time: secs(t), duration: secs(2.0), name: n.into(), note: "k".into(), kind: MarkerKind::Chapter, color: Label::Blue };
        let fx = PlanEffect { item: ids[0], kind: "razor.color.match".into(), params: vec![("ref_l".into(), crate::Value::Float(0.6))], replace: true };
        let plan = SmartPlan::new("x")
            .with(SmartEdit::AddMarkers { markers: vec![ch(0.0, "Intro"), ch(5.0, "Ice")], replace: true })
            .with(SmartEdit::AddEffects { effects: vec![fx.clone()] })
            .with(SmartEdit::AddEffects { effects: vec![fx] });
        let j = serde_json::to_string(&plan).unwrap();
        assert_eq!(serde_json::from_str::<SmartPlan>(&j).unwrap(), plan);
        let mut h = History::default();
        let rep = h.apply("x", &mut p, |p| p.apply_smart_plan(seq, &plan)).unwrap();
        assert_eq!(rep.markers.len(), 2);
        assert_eq!(rep.touched, vec![ids[0]]);
        let s = p.sequence(seq).unwrap();
        let names: Vec<&str> = s.markers.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["Intro", "keep me", "Ice"]);
        assert_eq!(s.markers[0].duration, secs(2.0));
        let it = s.item(ids[0]).unwrap();
        assert_eq!(it.effects.iter().filter(|e| e.kind == "razor.color.match").count(), 1);
        p.validate().unwrap();
        assert!(h.undo(&mut p));
        assert_eq!(p.sequence(seq).unwrap().markers.len(), 2);
        let bad = SmartPlan::new("b").with(SmartEdit::AddEffects { effects: vec![PlanEffect { item: ids[0], kind: "razor.nope".into(), params: vec![], replace: false }] });
        assert!(h.apply("b", &mut p, |p| p.apply_smart_plan(seq, &bad)).is_err());
    }
}
