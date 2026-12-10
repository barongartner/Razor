//! Source-to-sequence editing the Premiere way: three-point and four-point edits from source
//! in/out marks plus the sequence's in/out marks (or the playhead), onto the targeted tracks.
//! Insert, overwrite, replace, fit to fill, append, lift and extract, and match frame.
//!
//! Targets: video goes on the lowest targeted video track and each audio stream on the next
//! targeted audio track (`Track::target`). With nothing targeted at all, video goes on V1 and
//! audio on A1, A2...

use super::common::*;
use super::timeline::{locate, PlaceMode, MIN_DURATION};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Rate, Time, TimeRange};
use crate::EditResult;
use serde::{Deserialize, Serialize};

/// What an edit takes footage from.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum EditSource {
    Media(MediaId),
    /// A whole sequence, cut in as a nested clip.
    Sequence(SequenceId),
    /// A bin subclip (edits can't reach outside its range).
    Subclip(SubclipId),
}

/// When all four marks are set and the source and sequence ranges differ in length, which one
/// gives way. Fit to fill changes the clip's speed instead.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FourPoint {
    #[default]
    IgnoreSourceOut,
    IgnoreSourceIn,
    IgnoreSequenceOut,
    IgnoreSequenceIn,
    FitToFill,
}

fn yes() -> bool {
    true
}

/// The source monitor's state for an edit: what, its marks (source time), and which of its
/// picture and sound to use.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SourceMarks {
    pub source: EditSource,
    #[serde(default)]
    pub mark_in: Option<Time>,
    #[serde(default)]
    pub mark_out: Option<Time>,
    #[serde(default = "yes")]
    pub video: bool,
    #[serde(default = "yes")]
    pub audio: bool,
}

impl SourceMarks {
    pub fn new(source: EditSource) -> SourceMarks {
        SourceMarks { source, mark_in: None, mark_out: None, video: true, audio: true }
    }
    pub fn marks(mut self, mark_in: Option<Time>, mark_out: Option<Time>) -> SourceMarks {
        self.mark_in = mark_in;
        self.mark_out = mark_out;
        self
    }
}

/// A resolved edit: which source range lands on which sequence range, at what speed.
#[derive(Copy, Clone, Debug, PartialEq, Serialize)]
pub struct EditPlan {
    pub source: TimeRange,
    pub sequence: TimeRange,
    /// 1.0 unless fit to fill changed it.
    pub speed: f64,
}

/// Work out a three- or four-point edit. `bounds` is the usable source range (the file, or a
/// subclip; `end` is `Time::MAX` for stills, which then last `still_len` unless the sequence
/// marks say otherwise). Missing marks follow Premiere: no source marks use the whole source, no
/// sequence marks use the playhead, a sequence out mark alone backtimes the edit.
#[allow(clippy::too_many_arguments)]
pub fn plan_three_point(
    bounds: TimeRange,
    src_in: Option<Time>,
    src_out: Option<Time>,
    seq_in: Option<Time>,
    seq_out: Option<Time>,
    playhead: Time,
    four: FourPoint,
    still_len: Time,
) -> EditResult<EditPlan> {
    let unlimited = bounds.end >= Time::MAX;
    let si = src_in.map(|t| t.max(bounds.start));
    let so = src_out.map(|t| t.min(bounds.end));
    let marked_source = || {
        let i = si.unwrap_or(bounds.start);
        let o = so.unwrap_or(if unlimited { i + still_len } else { bounds.end });
        (i, o)
    };
    let (src, seq, speed) = match (seq_in, seq_out) {
        (Some(qi), Some(qo)) => {
            if qo <= qi {
                return Err(invalid("the sequence out mark has to be after the in mark"));
            }
            let d = qo - qi;
            let q = TimeRange::new(qi, qo);
            match (si, so) {
                (Some(i), Some(o)) => match four {
                    FourPoint::FitToFill => {
                        if o <= i {
                            return Err(invalid("the source out mark has to be after the in mark"));
                        }
                        (TimeRange::new(i, o), q, (o - i).0 as f64 / d.0 as f64)
                    }
                    FourPoint::IgnoreSourceOut => (TimeRange::at(i, d), q, 1.0),
                    FourPoint::IgnoreSourceIn => (TimeRange::new(o - d, o), q, 1.0),
                    FourPoint::IgnoreSequenceOut => (TimeRange::new(i, o), TimeRange::at(qi, o - i), 1.0),
                    FourPoint::IgnoreSequenceIn => (TimeRange::new(i, o), TimeRange::new(qo - (o - i), qo), 1.0),
                },
                (None, Some(o)) => (TimeRange::new(o - d, o), q, 1.0),
                (i, None) => (TimeRange::at(i.unwrap_or(bounds.start), d), q, 1.0),
            }
        }
        (None, Some(qo)) => {
            let (i, o) = marked_source();
            let d = o - i;
            if qo - d < Time::ZERO {
                // Backtimed past the start of the sequence: drop the head that doesn't fit.
                (TimeRange::new(o - qo, o), TimeRange::new(Time::ZERO, qo), 1.0)
            } else {
                (TimeRange::new(i, o), TimeRange::new(qo - d, qo), 1.0)
            }
        }
        (qi, None) => {
            let (i, o) = marked_source();
            (TimeRange::new(i, o), TimeRange::at(qi.unwrap_or(playhead), o - i), 1.0)
        }
    };
    if src.duration() < MIN_DURATION || seq.duration() < MIN_DURATION {
        return Err(invalid("the edit is too short (check the marks)"));
    }
    if src.start < bounds.start {
        return Err(invalid("not enough media before the out mark"));
    }
    if src.end > bounds.end {
        return Err(invalid("not enough media after the in mark"));
    }
    if seq.start < Time::ZERO {
        return Err(invalid("the edit would start before the sequence does"));
    }
    if !(speed > 0.0 && speed.is_finite()) {
        return Err(invalid("fit to fill needs real lengths"));
    }
    Ok(EditPlan { source: src, sequence: seq, speed })
}

/// Put an edit on whole sequence frames. Source marks are on source frames, so a 25 fps clip
/// marked 0 to 6 s (out inclusive: 6.04 s) cut into a 30 fps sequence would end between frames
/// and push every later cut off the frame grid. The start rounds to the nearest frame and the
/// length rounds down to whole frames (never less than one), so the edit never needs media past
/// the out mark; at 1x the source range shortens to match, fit to fill keeps its source range
/// and adjusts the speed.
pub fn snap_plan(plan: &EditPlan, rate: Rate) -> EditPlan {
    let start = plan.sequence.start.round_frame(rate);
    let frames = plan.sequence.duration().frame(rate);
    let len = Time::from_frames(frames.max(1), rate);
    let sequence = TimeRange::at(start, len);
    if (plan.speed - 1.0).abs() < 1e-9 {
        EditPlan { source: TimeRange::at(plan.source.start, len), sequence, speed: 1.0 }
    } else {
        EditPlan { source: plan.source, sequence, speed: plan.source.duration().0 as f64 / len.0 as f64 }
    }
}

/// What match frame found under a clip.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MatchFrame {
    Media { media: MediaId, time: Time },
    /// Inside a nested sequence; match again inside it to go deeper.
    Sequence { sequence: SequenceId, time: Time },
    Multicam { multicam: MulticamId, angle: u32, media: MediaId, time: Time },
}

impl Project {
    /// Usable source range and name of an edit source.
    pub fn source_bounds(&self, src: EditSource) -> EditResult<(TimeRange, String)> {
        match src {
            EditSource::Media(m) => {
                let m = self.media(m).ok_or_else(|| not_found(m))?;
                Ok((TimeRange::new(Time::ZERO, m.info.duration), m.name.clone()))
            }
            EditSource::Sequence(sq) => {
                let s = self.seq(sq)?;
                let d = s.duration();
                if d <= Time::ZERO {
                    return Err(invalid(format!("sequence {} is empty", s.name)));
                }
                Ok((TimeRange::new(Time::ZERO, d), s.name.clone()))
            }
            EditSource::Subclip(id) => {
                let c = self.subclip(id).ok_or_else(|| not_found(id))?;
                Ok((c.range, c.name.clone()))
            }
        }
    }

    /// The clip parts an edit makes (picture item, sound items), laid on `plan`.
    pub(crate) fn source_parts(&self, seq: SequenceId, src: &SourceMarks, plan: &EditPlan) -> EditResult<(Option<Item>, Vec<Item>)> {
        let at = plan.sequence.start;
        let (mut v, mut a) = match src.source {
            EditSource::Media(m) => self.make_clip(m, Some(plan.source), at, src.video, src.audio)?,
            EditSource::Subclip(id) => {
                let c = self.subclip(id).ok_or_else(|| not_found(id))?;
                let (v, mut a) = self.make_clip(c.media, Some(plan.source), at, src.video, src.audio)?;
                let mut v = v;
                for it in v.iter_mut().chain(a.iter_mut()) {
                    it.name = c.name.clone();
                }
                (v, a)
            }
            EditSource::Sequence(sq) => {
                if sq == seq || self.contains_sequence(sq, seq) {
                    return Err(invalid("a sequence can't be cut into itself"));
                }
                let (v, a) = self.make_nested_clip(sq, Some(plan.source), at, src.video, src.audio)?;
                (v, a.into_iter().collect())
            }
        };
        if plan.speed != 1.0 {
            for it in v.iter_mut().chain(a.iter_mut()) {
                if let ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. } = &mut it.kind {
                    speed.rate = plan.speed;
                }
                it.duration = plan.sequence.duration();
            }
        }
        Ok((v, a))
    }

    /// Destination tracks from targeting: (video track, audio tracks in order).
    pub fn edit_targets(&self, seq: SequenceId) -> EditResult<(Option<TrackId>, Vec<TrackId>)> {
        let s = self.seq(seq)?;
        if !s.tracks().any(|t| t.target) {
            return Ok((s.video_tracks.first().map(|t| t.id), s.audio_tracks.iter().map(|t| t.id).collect()));
        }
        Ok((s.video_tracks.iter().find(|t| t.target).map(|t| t.id), s.audio_tracks.iter().filter(|t| t.target).map(|t| t.id).collect()))
    }

    /// Place several new items as one edit. Insert opens one gap the length of the whole group
    /// (on their tracks and every sync-locked track, moving sequence markers and captions) and
    /// drops them in, so linked parts stay in sync; overwrite lays each over what's there.
    pub fn place_items(&mut self, seq: SequenceId, parts: Vec<(TrackId, Item)>, mode: PlaceMode) -> EditResult<Vec<ItemId>> {
        if parts.is_empty() {
            return Ok(Vec::new());
        }
        {
            let s = self.seq(seq)?;
            for (t, _) in &parts {
                if s.track(*t).ok_or_else(|| not_found(t))?.locked {
                    return Err(crate::EditError::Locked);
                }
            }
        }
        if mode == PlaceMode::Insert {
            let lo = parts.iter().map(|(_, i)| i.start).min().unwrap().max(Time::ZERO);
            let hi = parts.iter().map(|(_, i)| i.end()).max().unwrap();
            let s = self.seq(seq)?;
            let mut tracks: Vec<TrackId> = parts.iter().map(|(t, _)| *t).collect();
            tracks.extend(s.tracks().filter(|t| t.sync_lock && !t.locked).map(|t| t.id));
            tracks.sort();
            tracks.dedup();
            self.insert_gap(seq, lo, hi - lo, &tracks)?;
            shift_extras(self.seq_mut(seq)?, lo, hi - lo);
        }
        let mut out = Vec::new();
        for (t, it) in parts {
            out.push(self.place_item(seq, t, it, PlaceMode::Overwrite)?);
        }
        Ok(out)
    }

    /// Three- or four-point edit onto the targeted tracks, using the sequence's in/out marks (or
    /// the playhead). Returns the new items.
    pub fn three_point_edit(&mut self, seq: SequenceId, src: &SourceMarks, playhead: Time, mode: PlaceMode, four: FourPoint) -> EditResult<Vec<ItemId>> {
        let (mark_in, mark_out) = {
            let s = self.seq(seq)?;
            (s.mark_in, s.mark_out)
        };
        let (bounds, _) = self.source_bounds(src.source)?;
        let plan = plan_three_point(bounds, src.mark_in, src.mark_out, mark_in, mark_out, playhead, four, self.default_still_duration())?;
        self.edit_with_plan(seq, src, &plan, mode)
    }

    pub(crate) fn edit_with_plan(&mut self, seq: SequenceId, src: &SourceMarks, plan: &EditPlan, mode: PlaceMode) -> EditResult<Vec<ItemId>> {
        // A fresh sequence takes the source's shape before the plan snaps to its rate.
        let video_target = self.edit_targets(seq)?.0.is_some();
        if let (true, true, Some(m)) = (src.video, video_target, self.edit_source_media(&src.source)) {
            self.shape_from_first_clip(seq, m)?;
        }
        let plan = &snap_plan(plan, self.seq(seq)?.settings.rate);
        let (v, a) = self.source_parts(seq, src, plan)?;
        let (vt, ats) = self.edit_targets(seq)?;
        let mut parts = Vec::new();
        if let (Some(vi), Some(t)) = (v, vt) {
            parts.push((t, vi));
        }
        for (ai, t) in a.into_iter().zip(ats) {
            parts.push((t, ai));
        }
        if parts.is_empty() {
            return Err(invalid("no targeted track takes this source (target a video or audio track)"));
        }
        self.place_items(seq, parts, mode)
    }

    /// Insert edit (Premiere `,`): later material moves to make room.
    pub fn insert_edit(&mut self, seq: SequenceId, src: &SourceMarks, playhead: Time) -> EditResult<Vec<ItemId>> {
        self.three_point_edit(seq, src, playhead, PlaceMode::Insert, FourPoint::IgnoreSourceOut)
    }

    /// Overwrite edit (Premiere `.`): lays the clip over whatever is there.
    pub fn overwrite_edit(&mut self, seq: SequenceId, src: &SourceMarks, playhead: Time) -> EditResult<Vec<ItemId>> {
        self.three_point_edit(seq, src, playhead, PlaceMode::Overwrite, FourPoint::IgnoreSourceOut)
    }

    /// Fit to fill: the source range (marks, or all of it) fills the sequence in/out range
    /// exactly by changing speed. Overwrites. Needs both sequence marks.
    pub fn fit_to_fill_edit(&mut self, seq: SequenceId, src: &SourceMarks) -> EditResult<Vec<ItemId>> {
        let (mark_in, mark_out) = {
            let s = self.seq(seq)?;
            (s.mark_in, s.mark_out)
        };
        if mark_in.is_none() || mark_out.is_none() {
            return Err(invalid("fit to fill needs sequence in and out marks"));
        }
        let (bounds, _) = self.source_bounds(src.source)?;
        if bounds.end >= Time::MAX && src.mark_out.is_none() {
            return Err(invalid("a still has no length to fit; just overwrite it"));
        }
        let si = Some(src.mark_in.unwrap_or(bounds.start));
        let so = Some(src.mark_out.unwrap_or(bounds.end));
        let plan = plan_three_point(bounds, si, so, mark_in, mark_out, Time::ZERO, FourPoint::FitToFill, self.default_still_duration())?;
        self.edit_with_plan(seq, src, &plan, PlaceMode::Overwrite)
    }

    /// Append at the end of the sequence (after the last clip on any track), ignoring sequence
    /// marks.
    pub fn append_edit(&mut self, seq: SequenceId, src: &SourceMarks) -> EditResult<Vec<ItemId>> {
        let end = self.seq(seq)?.duration();
        let (bounds, _) = self.source_bounds(src.source)?;
        let plan = plan_three_point(bounds, src.mark_in, src.mark_out, Some(end), None, end, FourPoint::IgnoreSourceOut, self.default_still_duration())?;
        self.edit_with_plan(seq, src, &plan, PlaceMode::Overwrite)
    }

    /// Replace edit: swap the footage under a clip (and its linked clips when `linked`) for the
    /// source, keeping timing, speed and effects. The source's in mark (or start) lines up with
    /// the clip's first frame. Linked parts the source has nothing for (sound from a silent
    /// file) are removed. Returns the clips replaced.
    pub fn replace_edit(&mut self, seq: SequenceId, item: ItemId, src: &SourceMarks, linked: bool) -> EditResult<Vec<ItemId>> {
        let (bounds, name) = self.source_bounds(src.source)?;
        let sin = src.mark_in.unwrap_or(bounds.start).max(bounds.start);
        let targets = if linked { self.expand_linked(seq, &[item]) } else { vec![item] };
        let (media, inner) = match src.source {
            EditSource::Media(m) => (Some(m), None),
            EditSource::Subclip(id) => (Some(self.subclip(id).unwrap().media), None),
            EditSource::Sequence(sq) => {
                if sq == seq || self.contains_sequence(sq, seq) {
                    return Err(invalid("a sequence can't be cut into itself"));
                }
                (None, Some(sq))
            }
        };
        let info = media.and_then(|m| self.media(m)).map(|m| m.info.clone());
        let mut updates: Vec<(ItemId, ItemKind)> = Vec::new();
        let mut doomed = Vec::new();
        let s = self.seq(seq)?;
        for id in targets {
            let (v, ti, ii) = locate(s, id).ok_or_else(|| not_found(id))?;
            let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
            if t.locked {
                return Err(crate::EditError::Locked);
            }
            let it = &t.items[ii];
            let speed = it.speed().cloned().unwrap_or_default();
            let probe = Item { kind: ItemKind::Media { media: MediaId(0), source_in: sin, speed: speed.clone(), stream: Stream::Video }, ..it.clone() };
            let span = probe.source_span();
            if bounds.end < Time::MAX && sin + span > bounds.end {
                return Err(invalid(format!("{name} is too short to cover this clip from that point")));
            }
            let kind = match (inner, &info) {
                (Some(sq), _) => Some(ItemKind::Nested { sequence: sq, source_in: sin, speed }),
                (None, Some(info)) => {
                    let stream = if v {
                        info.video.as_ref().map(|_| Stream::Video)
                    } else {
                        // Same stream position as before, or the first one.
                        let pos = match (&it.kind, it.media().and_then(|m| self.media(m))) {
                            (ItemKind::Media { stream: Stream::Audio { index }, .. }, Some(old)) => old.info.audio.iter().position(|a| a.stream_index == *index).unwrap_or(0),
                            _ => 0,
                        };
                        info.audio.get(pos).or(info.audio.first()).map(|a| Stream::Audio { index: a.stream_index })
                    };
                    stream.map(|stream| ItemKind::Media { media: media.unwrap(), source_in: sin, speed, stream })
                }
                (None, None) => None,
            };
            match kind {
                Some(k) => updates.push((id, k)),
                None if id == item => return Err(invalid(format!("{name} has nothing for this kind of track"))),
                None => doomed.push(id),
            }
        }
        let s = self.seq_mut(seq)?;
        let mut out = Vec::new();
        for (id, kind) in updates {
            let it = s.item_mut(id).unwrap();
            it.kind = kind;
            it.name = name.clone();
            out.push(id);
        }
        if !doomed.is_empty() {
            self.remove_items(seq, &doomed, false)?;
        }
        Ok(out)
    }

    fn marked_range(&self, seq: SequenceId) -> EditResult<TimeRange> {
        let s = self.seq(seq)?;
        match (s.mark_in, s.mark_out) {
            (Some(i), Some(o)) if o > i => Ok(TimeRange::new(i.max(Time::ZERO), o)),
            _ => Err(invalid("set sequence in and out marks first")),
        }
    }

    /// Lift (Premiere `;`): clear the marked range on the targeted tracks (every unlocked track
    /// when none are targeted), leaving a gap. Clears the marks. Returns the range.
    pub fn lift(&mut self, seq: SequenceId) -> EditResult<TimeRange> {
        let r = self.marked_range(seq)?;
        let s = self.seq(seq)?;
        let any_target = s.tracks().any(|t| t.target);
        let tracks: Vec<TrackId> = s.tracks().filter(|t| !t.locked && (!any_target || t.target)).map(|t| t.id).collect();
        for t in tracks {
            self.clear_range(seq, t, r)?;
        }
        let s = self.seq_mut(seq)?;
        s.mark_in = None;
        s.mark_out = None;
        Ok(r)
    }

    /// Extract (Premiere `'`): cut the marked range out and close the gap, on the targeted
    /// tracks and every sync-locked track (every unlocked track when none are targeted), so
    /// sync holds. Markers and captions move with it. Clears the marks. Returns the range.
    pub fn extract(&mut self, seq: SequenceId) -> EditResult<TimeRange> {
        let r = self.marked_range(seq)?;
        let s = self.seq(seq)?;
        let any_target = s.tracks().any(|t| t.target);
        if any_target {
            let tracks: Vec<TrackId> = s.tracks().filter(|t| !t.locked && (t.target || t.sync_lock)).map(|t| t.id).collect();
            self.ripple_delete_range(seq, r, &tracks)?;
            delete_extras(self.seq_mut(seq)?, r);
        } else {
            self.ripple_delete_range(seq, r, &[])?;
        }
        let s = self.seq_mut(seq)?;
        s.mark_in = None;
        s.mark_out = None;
        Ok(r)
    }

    /// Match frame: the source frame a clip shows at item-local time `local`.
    pub fn match_frame(&self, seq: SequenceId, item: ItemId, local: Time) -> EditResult<MatchFrame> {
        let s = self.seq(seq)?;
        let it = s.item(item).ok_or_else(|| not_found(item))?;
        let audio = s.track_of(item).map(|t| t.kind == TrackKind::Audio).unwrap_or(false);
        // Picture clips match the frame the viewer draws there (a reversed clip shows the low
        // end of each frame, see `Item::frame_source_time`); sound matches the instant.
        let frame = if audio { Time::ZERO } else { s.settings.rate.frame_duration() };
        let time = it.frame_source_time(local, frame).ok_or_else(|| invalid("titles, shapes and generators have no source"))?;
        Ok(match &it.kind {
            ItemKind::Media { media, .. } => MatchFrame::Media { media: *media, time },
            ItemKind::Nested { sequence, .. } => MatchFrame::Sequence { sequence: *sequence, time },
            ItemKind::Multicam { multicam, angle, audio_angle, .. } => {
                let use_angle = if audio { audio_angle.unwrap_or(*angle) } else { *angle };
                let mc = self.multicam(*multicam).ok_or_else(|| not_found(multicam))?;
                let a = mc.angles.get(use_angle as usize).ok_or_else(|| invalid("no such angle"))?;
                MatchFrame::Multicam { multicam: *multicam, angle: use_angle, media: a.media, time: time + a.offset }
            }
            _ => unreachable!(),
        })
    }

    /// Match frame at sequence time `t`: on `track`, or the topmost enabled clip with a source
    /// (video tracks from the top, then audio).
    pub fn match_frame_at(&self, seq: SequenceId, t: Time, track: Option<TrackId>) -> EditResult<(ItemId, MatchFrame)> {
        let s = self.seq(seq)?;
        let has_source = |i: &&Item| i.enabled && i.source_in().is_some();
        let found = match track {
            Some(tid) => {
                let tr = s.track(tid).ok_or_else(|| not_found(tid))?;
                tr.item_at(t).map(|i| &tr.items[i]).filter(has_source)
            }
            None => s
                .video_tracks
                .iter()
                .rev()
                .chain(s.audio_tracks.iter())
                .filter(|tr| !tr.hidden)
                .find_map(|tr| tr.item_at(t).map(|i| &tr.items[i]).filter(has_source)),
        };
        let it = found.ok_or_else(|| invalid("no clip with a source there"))?;
        Ok((it.id, self.match_frame(seq, it.id, t - it.start)?))
    }

    /// Follow match frame down through nested sequences to the file frame at sequence time `t`.
    pub fn match_frame_deep(&self, seq: SequenceId, t: Time) -> Option<(MediaId, Time)> {
        let (mut seq, mut t) = (seq, t);
        for _ in 0..8 {
            match self.match_frame_at(seq, t, None).ok()?.1 {
                MatchFrame::Media { media, time } | MatchFrame::Multicam { media, time, .. } => return Some((media, time)),
                MatchFrame::Sequence { sequence, time } => {
                    seq = sequence;
                    t = time;
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    fn plan(si: Option<f64>, so: Option<f64>, qi: Option<f64>, qo: Option<f64>, four: FourPoint) -> EditResult<EditPlan> {
        plan_three_point(TimeRange::new(Time::ZERO, secs(20.0)), si.map(secs), so.map(secs), qi.map(secs), qo.map(secs), secs(7.0), four, secs(5.0))
    }

    #[test]
    fn edits_land_on_sequence_frames() {
        // A 25 fps clip marked 0 to 6 s, out inclusive (151 frames = 6.04 s), into 30 fps.
        let p = EditPlan { source: TimeRange::new(Time::ZERO, Time::from_frames(151, Rate::FPS_25)), sequence: TimeRange::at(secs(9.0), Time::from_frames(151, Rate::FPS_25)), speed: 1.0 };
        let s = snap_plan(&p, Rate::FPS_30);
        assert_eq!(s.sequence.start, secs(9.0));
        assert_eq!(s.sequence.duration(), Time::from_frames(181, Rate::FPS_30));
        assert_eq!(s.sequence.end, s.sequence.end.round_frame(Rate::FPS_30));
        assert_eq!(s.source.duration(), s.sequence.duration());
        assert!(s.source.end <= p.source.end);
        // An off-frame start rounds to the nearest frame; whole frames stay as they are.
        let p = EditPlan { source: TimeRange::new(Time::ZERO, secs(2.0)), sequence: TimeRange::at(Time::from_frames(453, Rate::FPS_30) + Time(5), secs(2.0)), speed: 1.0 };
        let s = snap_plan(&p, Rate::FPS_30);
        assert_eq!(s.sequence, TimeRange::at(Time::from_frames(453, Rate::FPS_30), secs(2.0)));
        assert_eq!(s.source, p.source);
        // Fit to fill keeps the source range and adjusts the speed.
        let p = EditPlan { source: TimeRange::new(Time::ZERO, secs(4.0)), sequence: TimeRange::at(Time::ZERO, Time::from_frames(151, Rate::FPS_25)), speed: 4.0 / 6.04 };
        let s = snap_plan(&p, Rate::FPS_30);
        assert_eq!(s.source, p.source);
        assert!((s.speed - 4.0 / s.sequence.duration().secs()).abs() < 1e-9);
    }

    #[test]
    fn three_point_rules() {
        let r = |a: f64, b: f64| TimeRange::new(secs(a), secs(b));
        // Source in/out + sequence in.
        let p = plan(Some(2.0), Some(5.0), Some(10.0), None, FourPoint::default()).unwrap();
        assert_eq!((p.source, p.sequence), (r(2.0, 5.0), r(10.0, 13.0)));
        // Source in/out, no sequence marks: the playhead.
        let p = plan(Some(2.0), Some(5.0), None, None, FourPoint::default()).unwrap();
        assert_eq!(p.sequence, r(7.0, 10.0));
        // Sequence out only: backtimed.
        let p = plan(Some(2.0), Some(5.0), None, Some(10.0), FourPoint::default()).unwrap();
        assert_eq!(p.sequence, r(7.0, 10.0));
        // Backtimed past zero drops the head.
        let p = plan(Some(2.0), Some(5.0), None, Some(1.0), FourPoint::default()).unwrap();
        assert_eq!((p.source, p.sequence), (r(4.0, 5.0), r(0.0, 1.0)));
        // Source in + sequence in/out.
        let p = plan(Some(3.0), None, Some(1.0), Some(3.0), FourPoint::default()).unwrap();
        assert_eq!(p.source, r(3.0, 5.0));
        // Source out + sequence in/out: backtimed source.
        let p = plan(None, Some(8.0), Some(1.0), Some(3.0), FourPoint::default()).unwrap();
        assert_eq!(p.source, r(6.0, 8.0));
        // Four points.
        let p = plan(Some(2.0), Some(6.0), Some(10.0), Some(12.0), FourPoint::FitToFill).unwrap();
        assert_eq!((p.source, p.sequence, p.speed), (r(2.0, 6.0), r(10.0, 12.0), 2.0));
        let p = plan(Some(2.0), Some(6.0), Some(10.0), Some(12.0), FourPoint::IgnoreSourceIn).unwrap();
        assert_eq!(p.source, r(4.0, 6.0));
        let p = plan(Some(2.0), Some(6.0), Some(10.0), Some(12.0), FourPoint::IgnoreSequenceOut).unwrap();
        assert_eq!(p.sequence, r(10.0, 14.0));
        let p = plan(Some(2.0), Some(6.0), Some(10.0), Some(12.0), FourPoint::IgnoreSequenceIn).unwrap();
        assert_eq!(p.sequence, r(8.0, 12.0));
        // Not enough media.
        assert!(plan(Some(19.0), None, Some(0.0), Some(5.0), FourPoint::default()).is_err());
        assert!(plan(None, Some(1.0), Some(0.0), Some(5.0), FourPoint::default()).is_err());
        // Stills last the default length.
        let p = plan_three_point(TimeRange::new(Time::ZERO, Time::MAX), None, None, None, None, secs(1.0), FourPoint::default(), secs(5.0)).unwrap();
        assert_eq!(p.sequence, r(1.0, 6.0));
    }

    #[test]
    fn insert_overwrite_targets_and_sync() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(10.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let src = SourceMarks::new(EditSource::Media(m)).marks(Some(secs(12.0)), Some(secs(14.0)));
        // Nothing targeted: V1 and A1. Insert at the playhead pushes both tracks 2 s.
        let ids = p.insert_edit(seq, &src, secs(4.0)).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 4.0), (4.0, 2.0), (6.0, 6.0)]);
        assert_eq!(layout(&p, seq, a[0]), layout(&p, seq, v[0]));
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.item(ids[0]).unwrap().link, s.item(ids[1]).unwrap().link);
        // Target only V2: overwrite puts the picture there and no sound.
        p.update_track(seq, v[1], |t| t.target = true).unwrap();
        let ids = p.overwrite_edit(seq, &src, secs(1.0)).unwrap();
        assert_eq!(ids.len(), 1);
        assert_eq!(layout(&p, seq, v[1]), vec![(1.0, 2.0)]);
        assert_eq!(p.sequence(seq).unwrap().track_of(ids[0]).unwrap().id, v[1]);
        assert_valid(&p);
    }

    #[test]
    fn fit_to_fill_append_lift_extract() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(10.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        p.seq_mut(seq).unwrap().mark_in = Some(secs(2.0));
        p.seq_mut(seq).unwrap().mark_out = Some(secs(4.0));
        let src = SourceMarks::new(EditSource::Media(m)).marks(Some(secs(10.0)), Some(secs(16.0)));
        let ids = p.fit_to_fill_edit(seq, &src).unwrap();
        let it = p.sequence(seq).unwrap().item(ids[0]).unwrap().clone();
        assert_eq!((it.start, it.duration, it.speed().unwrap().rate), (secs(2.0), secs(2.0), 3.0));
        assert_eq!(it.source_time(secs(2.0)), Some(secs(16.0)));
        let ids = p.append_edit(seq, &SourceMarks::new(EditSource::Media(m)).marks(None, Some(secs(1.0)))).unwrap();
        assert_eq!(p.sequence(seq).unwrap().item(ids[0]).unwrap().start, secs(10.0));
        // Lift leaves a gap; extract closes it.
        p.seq_mut(seq).unwrap().mark_in = Some(secs(1.0));
        p.seq_mut(seq).unwrap().mark_out = Some(secs(3.0));
        p.lift(seq).unwrap();
        assert_eq!(layout(&p, seq, v[0])[..2], [(0.0, 1.0), (3.0, 1.0)]);
        assert!(p.lift(seq).is_err(), "marks were cleared");
        p.seq_mut(seq).unwrap().mark_in = Some(secs(1.0));
        p.seq_mut(seq).unwrap().mark_out = Some(secs(3.0));
        p.extract(seq).unwrap();
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 1.0), (1.0, 1.0), (2.0, 6.0), (8.0, 1.0)]);
        assert_eq!(layout(&p, seq, a[0]), layout(&p, seq, v[0]));
        assert_valid(&p);
    }

    #[test]
    fn replace_and_match_frame() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let other = add_media(&mut p, "other", 30.0, true, 1);
        let still = add_media(&mut p, "still", f64::INFINITY, true, 0);
        let ids = p.add_clip(seq, m, Some(TimeRange::new(secs(2.0), secs(6.0))), secs(1.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let (_, mf) = p.match_frame_at(seq, secs(2.0), None).unwrap();
        assert_eq!(mf, MatchFrame::Media { media: m, time: secs(3.0) });
        let done = p.replace_edit(seq, ids[0], &SourceMarks::new(EditSource::Media(other)).marks(Some(secs(20.0)), None), true).unwrap();
        assert_eq!(done.len(), 2);
        assert_eq!(p.match_frame(seq, ids[1], secs(1.0)).unwrap(), MatchFrame::Media { media: other, time: secs(21.0) });
        assert_eq!(layout(&p, seq, v[0]), vec![(1.0, 4.0)]);
        // Not enough media after 28 s for a 4 s clip.
        assert!(p.replace_edit(seq, ids[0], &SourceMarks::new(EditSource::Media(other)).marks(Some(secs(28.0)), None), true).is_err());
        // A still has no sound: the linked sound clip goes.
        p.replace_edit(seq, ids[0], &SourceMarks::new(EditSource::Media(still)), true).unwrap();
        assert!(p.sequence(seq).unwrap().item(ids[1]).is_none());
        assert_valid(&p);
    }
}
