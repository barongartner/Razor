//! Timeline commands behind the shortcuts, menus and context menus. Each one is a single undo
//! step through `AppCtx::edit`, so they behave the same from any entry point.

use crate::ctx::AppCtx;
use razor_core::ops::{PlaceMode, TrimMode};
use razor_core::*;

pub const VIDEO_TRANSITION: &str = "razor.transition.cross_dissolve";
pub const AUDIO_TRANSITION: &str = "razor.transition.audio_crossfade";

/// Targeted, unlocked tracks of a kind. Nothing targeted means track 1 (Premiere targets V1 and
/// A1 by default).
pub fn targeted(cx: &AppCtx, kind: TrackKind) -> Vec<TrackId> {
    let s = cx.sequence();
    let list = if kind == TrackKind::Video { &s.video_tracks } else { &s.audio_tracks };
    let t: Vec<TrackId> = list.iter().filter(|t| t.target && !t.locked).map(|t| t.id).collect();
    if !t.is_empty() || list.iter().any(|t| t.target) {
        return t;
    }
    list.first().filter(|t| !t.locked).map(|t| vec![t.id]).unwrap_or_default()
}

fn all_targeted(cx: &AppCtx) -> Vec<TrackId> {
    let mut v = targeted(cx, TrackKind::Video);
    v.extend(targeted(cx, TrackKind::Audio));
    v
}

/// Item starts and ends on `tracks` (every track when empty), plus 0, sorted and unique.
pub fn edit_points(seq: &Sequence, tracks: &[TrackId], out: &mut Vec<Time>) {
    out.clear();
    out.push(Time::ZERO);
    for t in seq.tracks() {
        if !tracks.is_empty() && !tracks.contains(&t.id) {
            continue;
        }
        for it in &t.items {
            out.push(it.start);
            out.push(it.end());
        }
    }
    out.sort_unstable();
    out.dedup();
}

pub fn prev_edit(cx: &AppCtx) -> Option<Time> {
    let mut pts = Vec::new();
    edit_points(cx.sequence(), &all_targeted(cx), &mut pts);
    pts.into_iter().rev().find(|t| *t < cx.playhead)
}

pub fn next_edit(cx: &AppCtx) -> Option<Time> {
    let mut pts = Vec::new();
    edit_points(cx.sequence(), &all_targeted(cx), &mut pts);
    pts.into_iter().find(|t| *t > cx.playhead)
}

/// Move a clipboard's tracks so its lowest video track lands on `video` and its lowest audio
/// track on `audio` (paste onto the targeted tracks).
pub fn retarget(clip: &mut ops::Clipboard, video: usize, audio: usize) {
    for (kind, base) in [(TrackKind::Video, video), (TrackKind::Audio, audio)] {
        let Some(low) = clip.items.iter().filter(|c| c.0 == kind).map(|c| c.1).min() else { continue };
        let d = base as i64 - low as i64;
        for c in clip.items.iter_mut().filter(|c| c.0 == kind) {
            c.1 = (c.1 as i64 + d).max(0) as usize;
        }
        for x in clip.transitions.iter_mut().filter(|x| x.0 == kind) {
            x.1 = (x.1 as i64 + d).max(0) as usize;
        }
    }
}

/// Shift every copied track by `d` (up for video, down for audio), as an Alt-drag to another
/// track does. Fails when a clip would land below track 1.
pub fn shift_tracks(clip: &mut ops::Clipboard, d: i32) -> EditResult<()> {
    if clip.items.iter().any(|c| (c.1 as i64 + d as i64) < 0) {
        return Err(EditError::Invalid("no track there".into()));
    }
    for c in clip.items.iter_mut() {
        c.1 = (c.1 as i64 + d as i64) as usize;
    }
    for x in clip.transitions.iter_mut() {
        x.1 = (x.1 as i64 + d as i64) as usize;
    }
    Ok(())
}

pub fn select_all(cx: &mut AppCtx) {
    cx.selection.items = cx.sequence().items().map(|i| i.id).collect();
}

/// Ctrl+K: split the selected clips at the playhead, or the targeted tracks when nothing is
/// selected. `all` (Ctrl+Shift+K) splits every unlocked track.
pub fn split_at_playhead(cx: &mut AppCtx, all: bool) {
    let (seq, at) = (cx.seq, cx.playhead);
    let sel = cx.selection.items.clone();
    let tracks = all_targeted(cx);
    let r = if all {
        cx.edit("Add Edit to All Tracks", |p| p.split_at(seq, &[], at))
    } else if !sel.is_empty() {
        let ids = cx.project.expand_linked(seq, &sel);
        cx.edit("Add Edit", |p| p.split_items(seq, &ids, at))
    } else {
        cx.edit("Add Edit", |p| p.split_at(seq, &tracks, at))
    };
    if let Some(v) = r {
        if v.is_empty() {
            cx.status("Nothing under the playhead to cut");
        }
    }
}

/// Delete: removes the selected clips (or the selected marker or transition). With `ripple`,
/// later clips on each track slide left to close the hole.
pub fn delete_selection(cx: &mut AppCtx, ripple: bool) {
    let seq = cx.seq;
    if !cx.selection.items.is_empty() {
        let ids = cx.selection.items.clone();
        let label = if ripple { "Ripple Delete" } else { "Clear" };
        if cx.edit(label, |p| p.remove_items(seq, &ids, ripple)).is_some() {
            cx.selection.items.clear();
        }
    } else if let Some((t, q)) = cx.selection.cue.take() {
        cx.edit("Delete Caption", |p| crate::panels::captions::remove_cue(p.seq_mut(seq)?.captions.iter_mut().find(|c| c.id == t).ok_or_else(|| EditError::NotFound(t.to_string()))?, q));
    } else if let Some(x) = cx.selection.transition.take() {
        cx.edit("Delete Transition", |p| p.remove_transition(seq, x));
    } else if let Some(m) = cx.selection.marker.take() {
        cx.edit("Delete Marker", |p| p.remove_marker(seq, m));
    } else if ripple {
        // Ripple delete a gap under the playhead on the targeted tracks.
        ripple_delete_gap(cx);
    }
}

/// Shift+Delete with nothing selected and the playhead in a gap: close that gap.
fn ripple_delete_gap(cx: &mut AppCtx) {
    let (seq, t) = (cx.seq, cx.playhead);
    let tracks = all_targeted(cx);
    let s = cx.sequence();
    let mut lo = Time::ZERO;
    let mut hi = Time::MAX;
    let mut covered = false;
    for tr in s.tracks().filter(|tr| tracks.contains(&tr.id)) {
        covered |= tr.item_at(t).is_some();
        for it in &tr.items {
            if it.end() <= t {
                lo = lo.max(it.end());
            }
            if it.start > t {
                hi = hi.min(it.start);
            }
        }
    }
    if covered {
        cx.status("The playhead isn't in a gap");
        return;
    }
    if hi == Time::MAX {
        cx.status("No gap under the playhead");
        return;
    }
    let range = TimeRange::new(lo, hi);
    cx.edit("Ripple Delete Gap", |p| p.ripple_delete_range(seq, range, &tracks));
}

/// Lift (;) clears in to out on the targeted tracks; Extract (') cuts it out and closes up.
pub fn lift_extract(cx: &mut AppCtx, extract: bool) {
    let s = cx.sequence();
    let (Some(i), Some(o)) = (s.mark_in, s.mark_out) else {
        cx.status("Set an in and an out first");
        return;
    };
    let seq = cx.seq;
    let range = TimeRange::new(i, o);
    let tracks = all_targeted(cx);
    if extract {
        let synced: Vec<TrackId> = cx.sequence().tracks().filter(|t| !t.locked && (t.sync_lock || tracks.contains(&t.id))).map(|t| t.id).collect();
        cx.edit("Extract", |p| p.ripple_delete_range(seq, range, &synced));
        cx.playhead = i;
    } else {
        cx.edit("Lift", |p| {
            for t in &tracks {
                p.clear_range(seq, *t, range)?;
            }
            Ok(())
        });
    }
}

/// Q / W: cut from the previous edit to the playhead (or from the playhead to the next edit)
/// out of every sync-locked track and close up.
pub fn ripple_trim_to_playhead(cx: &mut AppCtx, next: bool) {
    let seq = cx.seq;
    let t = cx.playhead;
    let (range, label) = if next {
        let Some(n) = next_edit(cx) else { return };
        (TimeRange::new(t, n), "Ripple Trim Next Edit")
    } else {
        let Some(p) = prev_edit(cx) else { return };
        (TimeRange::new(p, t), "Ripple Trim Previous Edit")
    };
    if range.is_empty() {
        return;
    }
    let tracks: Vec<TrackId> = cx.sequence().tracks().filter(|tr| !tr.locked && tr.sync_lock).map(|tr| tr.id).collect();
    if cx.edit(label, |p| p.ripple_delete_range(seq, range, &tracks)).is_some() && !next {
        cx.playhead = range.start;
    }
}

/// , and . : the source monitor's clip, in to out, into the targeted tracks at the sequence in
/// mark (or the playhead). Three-point editing: with both sequence marks set, their length wins
/// (a source out is ignored, as in Premiere's "ignore source out" four-point choice, and a source
/// with only an out is backtimed from it); with only a sequence out, the clip is backtimed to end
/// there. The playhead moves to the end of the new clip.
pub fn edit_source(cx: &mut AppCtx, overwrite: bool) {
    let Some((media, sin, sout)) = cx.source else {
        cx.status("Open a clip in the Source monitor first");
        return;
    };
    let Some(m) = cx.project.media(media) else { return };
    let still = m.info.duration >= Time::MAX;
    let (seq_in, seq_out) = (cx.sequence().mark_in, cx.sequence().mark_out);
    let seq_len = match (seq_in, seq_out) {
        (Some(i), Some(o)) if o > i => Some(o - i),
        _ => None,
    };
    let (start, end) = match (sin, sout, seq_len) {
        (None, Some(o), Some(d)) => ((o - d).max(Time::ZERO), o),
        (_, _, Some(d)) => {
            let st = sin.unwrap_or(Time::ZERO);
            let end = if still { st + d } else { (st + d).min(m.info.duration) };
            (st, end)
        }
        _ => {
            let st = sin.unwrap_or(Time::ZERO);
            let end = match sout {
                Some(o) => o,
                None if still => st + cx.project.default_still_duration(),
                None => m.info.duration,
            };
            (st, end)
        }
    };
    if end <= start {
        cx.status("Source out is before its in");
        return;
    }
    let seq = cx.seq;
    let at = match (seq_in, seq_out) {
        (Some(i), _) => i,
        (None, Some(o)) => (o - (end - start)).max(Time::ZERO),
        (None, None) => cx.playhead,
    };
    // Whole sequence frames, as the Cut page and three-point edits do (razor-core snap_plan):
    // the start on the nearest frame, the length down to whole frames, the source shortened to
    // match. Marks on a 240 fps clip in a 30 fps sequence otherwise end between frames and push
    // every later cut off the grid.
    let rate = cx.rate();
    let at = at.round_frame(rate);
    let len = Time::from_frames((end - start).frame(rate).max(1), rate);
    let v = targeted(cx, TrackKind::Video).first().copied();
    let a = targeted(cx, TrackKind::Audio).first().copied();
    let mode = if overwrite { PlaceMode::Overwrite } else { PlaceMode::Insert };
    let range = TimeRange::at(start, len);
    let label = if overwrite { "Overwrite" } else { "Insert" };
    if let Some(ids) = cx.edit(label, |p| p.add_clip(seq, media, Some(range), at, v, a, mode)) {
        if ids.is_empty() {
            cx.status("No targeted track takes this clip");
        } else {
            cx.playhead = at + range.duration();
            cx.selection.items = ids;
        }
    }
}

/// Ctrl+D (video) and Ctrl+Shift+D (audio): the default transition on the selected clips'
/// ends, or on the edit nearest the playhead on each targeted track.
pub fn default_transition(cx: &mut AppCtx, audio: bool) {
    let seq = cx.seq;
    let kind = if audio { TrackKind::Audio } else { TrackKind::Video };
    let rate = cx.rate();
    let want = Time::from_frames(rate.nominal_fps() as i64, rate);
    let s = cx.sequence();
    let mut spots: Vec<(TrackId, Time, Time, TransitionAlign)> = Vec::new();
    let place = |t: &Track, at: Time, spots: &mut Vec<(TrackId, Time, Time, TransitionAlign)>| {
        if t.transitions.iter().any(|x| x.at == at) || spots.iter().any(|s| s.0 == t.id && s.1 == at) {
            return;
        }
        let before = t.items.iter().find(|i| i.end() == at);
        let after = t.items.iter().find(|i| i.start == at);
        let (align, room) = match (before, after) {
            (Some(b), Some(a)) => (TransitionAlign::Center, b.duration.min(a.duration)),
            (None, Some(a)) => (TransitionAlign::StartAtCut, a.duration),
            (Some(b), None) => (TransitionAlign::EndAtCut, b.duration),
            (None, None) => return,
        };
        spots.push((t.id, at, want.min(room), align));
    };
    let tracks: Vec<&Track> = if audio { s.audio_tracks.iter().collect() } else { s.video_tracks.iter().collect() };
    let selected: Vec<ItemId> = cx.selection.items.clone();
    if !selected.is_empty() {
        for t in tracks.iter().filter(|t| !t.locked) {
            for it in t.items.iter().filter(|i| selected.contains(&i.id)) {
                place(t, it.start, &mut spots);
                place(t, it.end(), &mut spots);
            }
        }
    } else {
        let targets = targeted(cx, kind);
        for t in tracks.iter().filter(|t| targets.contains(&t.id)) {
            let near = t.items.iter().flat_map(|i| [i.start, i.end()]).min_by_key(|e| (*e - cx.playhead).abs());
            if let Some(at) = near {
                place(t, at, &mut spots);
            }
        }
    }
    if spots.is_empty() {
        cx.status("No edit point for a transition");
        return;
    }
    let id = if audio { AUDIO_TRANSITION } else { VIDEO_TRANSITION };
    let label = if audio { "Apply Audio Transition" } else { "Apply Video Transition" };
    cx.edit(label, |p| {
        for (track, at, d, align) in &spots {
            p.add_transition(seq, *track, *at, id, *d, *align)?;
        }
        Ok(())
    });
}

/// Alt+Left / Alt+Right: move the selected clips by whole frames.
pub fn nudge(cx: &mut AppCtx, frames: i64) {
    if cx.selection.items.is_empty() {
        return;
    }
    let seq = cx.seq;
    let d = Time::from_frames(frames, cx.rate());
    let ids = cx.selection.items.clone();
    let earliest = cx.sequence().items().filter(|i| ids.contains(&i.id)).map(|i| i.start).min().unwrap_or(Time::ZERO);
    let d = if earliest + d < Time::ZERO { -earliest } else { d };
    if d == Time::ZERO {
        return;
    }
    cx.edit("Nudge", |p| p.move_items(seq, &ids, d, 0, PlaceMode::Overwrite));
}

pub fn copy(cx: &mut AppCtx) -> bool {
    if cx.selection.items.is_empty() {
        return false;
    }
    match cx.project.copy_items(cx.seq, &cx.selection.items) {
        Ok(c) => {
            let n = c.items.len();
            cx.clipboard = c;
            cx.attributes_from = cx.selection.items.first().copied();
            cx.status(format!("Copied {n} clip{}", if n == 1 { "" } else { "s" }));
            true
        }
        Err(e) => {
            cx.status(format!("Copy: {e}"));
            false
        }
    }
}

pub fn cut(cx: &mut AppCtx) {
    if copy(cx) {
        let seq = cx.seq;
        let ids = cx.selection.items.clone();
        cx.edit("Cut", |p| p.remove_items(seq, &ids, false));
        cx.selection.items.clear();
        cx.attributes_from = None;
    }
}

/// Ctrl+V / Ctrl+Shift+V: paste at the playhead on the lowest targeted tracks.
pub fn paste(cx: &mut AppCtx, insert: bool) {
    if cx.clipboard.items.is_empty() {
        cx.status("Nothing to paste");
        return;
    }
    let seq = cx.seq;
    let s = cx.sequence();
    let lowest = |kind: TrackKind| {
        let list = if kind == TrackKind::Video { &s.video_tracks } else { &s.audio_tracks };
        list.iter().position(|t| t.target).unwrap_or(0)
    };
    let (vb, ab) = (lowest(TrackKind::Video), lowest(TrackKind::Audio));
    let mut clip = cx.clipboard.clone();
    retarget(&mut clip, vb, ab);
    let at = cx.playhead;
    let mode = if insert { PlaceMode::Insert } else { PlaceMode::Overwrite };
    if let Some(ids) = cx.edit(if insert { "Paste Insert" } else { "Paste" }, |p| p.paste_items(seq, &clip, at, mode)) {
        cx.selection.items = ids;
        cx.playhead = at + clip.span;
    }
}

pub fn paste_attributes(cx: &mut AppCtx) {
    let Some(from) = cx.attributes_from else {
        cx.status("Copy a clip first");
        return;
    };
    let to: Vec<ItemId> = cx.selection.items.iter().copied().filter(|i| *i != from).collect();
    if to.is_empty() {
        cx.status("Select the clips to paste attributes onto");
        return;
    }
    let seq = cx.seq;
    cx.edit("Paste Attributes", |p| p.paste_attributes(seq, from, &to));
}

/// Copies of the selection placed right after it on the same tracks.
pub fn duplicate(cx: &mut AppCtx) {
    let ids = cx.selection.items.clone();
    if ids.is_empty() {
        return;
    }
    let seq = cx.seq;
    let s = cx.sequence();
    let (lo, hi) = s.items().filter(|i| ids.contains(&i.id)).fold((Time::MAX, Time::ZERO), |(a, b), i| (a.min(i.start), b.max(i.end())));
    let _ = lo;
    if let Some(new) = cx.edit("Duplicate", |p| p.duplicate_items(seq, &ids, hi, PlaceMode::Overwrite)) {
        cx.selection.items = new;
    }
}

pub fn toggle_enable(cx: &mut AppCtx) {
    let ids = cx.selection.items.clone();
    if ids.is_empty() {
        return;
    }
    let seq = cx.seq;
    let any_on = cx.sequence().items().any(|i| ids.contains(&i.id) && i.enabled);
    cx.edit(if any_on { "Disable" } else { "Enable" }, |p| {
        for id in &ids {
            p.update_item(seq, *id, |i| i.enabled = !any_on)?;
        }
        Ok(())
    });
}

pub fn link_unlink(cx: &mut AppCtx) {
    let ids = cx.selection.items.clone();
    if ids.is_empty() {
        return;
    }
    let seq = cx.seq;
    let links: Vec<Option<LinkId>> = cx.sequence().items().filter(|i| ids.contains(&i.id)).map(|i| i.link).collect();
    let all_same = links.first().map(|l| l.is_some() && links.iter().all(|x| x == l)).unwrap_or(false);
    if all_same {
        let all = cx.project.expand_linked(seq, &ids);
        cx.edit("Unlink", |p| p.unlink_items(seq, &all));
    } else if ids.len() > 1 {
        cx.edit("Link", |p| p.link_items(seq, &ids).map(|_| ()));
    } else {
        cx.status("Select a video and an audio clip to link");
    }
}

/// Marks after setting the in to `t`: an out at or before it is dropped.
pub fn with_in(s: &Sequence, t: Time) -> (Option<Time>, Option<Time>) {
    (Some(t), s.mark_out.filter(|o| *o > t))
}

/// Marks after setting the out to `t`: an in at or after it is dropped.
pub fn with_out(s: &Sequence, t: Time) -> (Option<Time>, Option<Time>) {
    (s.mark_in.filter(|i| *i < t), Some(t))
}

pub fn mark_in(cx: &mut AppCtx) {
    let seq = cx.seq;
    let (i, o) = with_in(cx.sequence(), cx.playhead);
    cx.edit("Mark In", |p| p.set_marks(seq, i, o));
}

pub fn mark_out(cx: &mut AppCtx) {
    let seq = cx.seq;
    // The out mark includes the frame under the playhead.
    let t = cx.playhead + cx.rate().frame_duration();
    let (i, o) = with_out(cx.sequence(), t);
    cx.edit("Mark Out", |p| p.set_marks(seq, i, o));
}

pub fn clear_in_out(cx: &mut AppCtx) {
    let seq = cx.seq;
    cx.edit("Clear In and Out", |p| p.set_marks(seq, None, None));
}

/// X: in and out around the clip under the playhead on the targeted tracks (or the selection).
pub fn mark_clip(cx: &mut AppCtx) {
    let s = cx.sequence();
    let sel = &cx.selection.items;
    let range = if !sel.is_empty() {
        s.items().filter(|i| sel.contains(&i.id)).fold(None, |r: Option<TimeRange>, i| {
            Some(r.map(|r| TimeRange::new(r.start.min(i.start), r.end.max(i.end()))).unwrap_or(i.range()))
        })
    } else {
        let tracks = all_targeted(cx);
        s.tracks().filter(|t| tracks.contains(&t.id)).find_map(|t| t.item_at(cx.playhead).map(|i| t.items[i].range()))
    };
    let Some(r) = range else {
        cx.status("No clip under the playhead");
        return;
    };
    let seq = cx.seq;
    cx.edit("Mark Clip", |p| p.set_marks(seq, Some(r.start), Some(r.end)));
}

pub fn add_marker(cx: &mut AppCtx) {
    let (seq, t) = (cx.seq, cx.playhead);
    if let Some(id) = cx.edit("Add Marker", |p| p.add_marker(seq, t, "", MarkerKind::Standard, Label::None)) {
        cx.selection.marker = Some(id);
    }
}

pub fn clear_marker_at_playhead(cx: &mut AppCtx) {
    let seq = cx.seq;
    let rate = cx.rate();
    let f = cx.playhead.frame(rate);
    let ids: Vec<MarkerId> = cx.sequence().markers.iter().filter(|m| m.time.frame(rate) == f).map(|m| m.id).collect();
    if ids.is_empty() {
        return;
    }
    cx.edit("Clear Marker", |p| {
        for id in &ids {
            p.remove_marker(seq, *id)?;
        }
        Ok(())
    });
}

pub fn marker_seek(cx: &AppCtx, forward: bool) -> Option<Time> {
    let m = &cx.sequence().markers;
    if forward { m.iter().map(|m| m.time).find(|t| *t > cx.playhead) } else { m.iter().rev().map(|m| m.time).find(|t| *t < cx.playhead) }
}

pub fn close_gaps(cx: &mut AppCtx) {
    let seq = cx.seq;
    let tracks = all_targeted(cx);
    cx.edit("Close Gaps", |p| {
        for t in &tracks {
            p.close_gaps(seq, *t)?;
        }
        Ok(())
    });
}

/// A title at the playhead on the lowest video track that is free there (a new track if none).
pub fn add_title_at_playhead(cx: &mut AppCtx) {
    let seq = cx.seq;
    let at = cx.playhead;
    let d = Time::from_secs(5.0);
    let r = TimeRange::at(at, d);
    let free = cx.sequence().video_tracks.iter().find(|t| !t.locked && !t.items.iter().any(|i| i.range().overlaps(r))).map(|t| t.id);
    let id = cx.edit("New Title", |p| {
        let track = match free {
            Some(t) => t,
            None => p.add_track(seq, TrackKind::Video, None)?,
        };
        p.add_text(seq, track, at, d, "Title")
    });
    if let Some(id) = id {
        cx.selection.items = vec![id];
    }
}

/// Speed / Duration dialog result.
pub fn set_speed(cx: &mut AppCtx, items: &[ItemId], percent: f64, reverse: bool, ripple: bool) {
    let seq = cx.seq;
    let rate = (percent / 100.0).max(0.01);
    cx.edit("Speed / Duration", |p| {
        for id in items {
            let speedable = p.seq(seq)?.item(*id).map(|i| i.speed().is_some()).unwrap_or(false);
            if speedable {
                p.set_speed(seq, *id, rate, reverse, ripple)?;
            }
        }
        Ok(())
    });
}

/// Speed ramp shapes the Speed / Duration dialog offers (razor-core `set_speed_ramp`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum Ramp {
    #[default]
    None,
    /// Full speed, ease into slow motion, hold it, ease back out: the hockey goal shot.
    SlowMiddle,
    /// Full speed, then ease into slow motion to the end.
    IntoSlow,
    /// Slow motion first, then ease up to full speed.
    OutOfSlow,
}

impl Ramp {
    pub const ALL: [Ramp; 4] = [Ramp::None, Ramp::SlowMiddle, Ramp::IntoSlow, Ramp::OutOfSlow];
    pub fn label(self) -> &'static str {
        match self {
            Ramp::None => "None (constant speed)",
            Ramp::SlowMiddle => "Slow motion in the middle",
            Ramp::IntoSlow => "Ease into slow motion",
            Ramp::OutOfSlow => "Ease out of slow motion",
        }
    }
    /// Ramp points over a clip `dur` long, slow motion at `slow` percent.
    pub fn points(self, slow: f64, dur: Time) -> Vec<ops::RampPoint> {
        let at = |f: f64| Time::from_secs(dur.secs() * f);
        let e = Interp::EaseInOut;
        match self {
            Ramp::None => vec![(Time::ZERO, 100.0, Interp::Hold)],
            Ramp::SlowMiddle => vec![(Time::ZERO, 100.0, Interp::Hold), (at(0.15), 100.0, e), (at(0.35), slow, Interp::Hold), (at(0.65), slow, e), (at(0.85), 100.0, Interp::Hold)],
            Ramp::IntoSlow => vec![(Time::ZERO, 100.0, Interp::Hold), (at(0.3), 100.0, e), (at(0.6), slow, Interp::Hold)],
            Ramp::OutOfSlow => vec![(Time::ZERO, slow, Interp::Hold), (at(0.4), slow, e), (at(0.7), 100.0, Interp::Hold)],
        }
    }
}

/// The slow motion speed that plays every frame of high frame rate footage: 240 fps in a 30 fps
/// sequence is 12.5%. Footage near the sequence rate gets 25%.
pub fn natural_slow(media_fps: Option<f64>, seq_fps: f64) -> f64 {
    match media_fps {
        Some(m) if m > seq_fps * 1.5 && seq_fps > 0.0 => (seq_fps / m * 100.0 * 10.0).round() / 10.0,
        _ => 25.0,
    }
}

/// Speed / Duration dialog with a ramp: one undo step for every selected clip.
pub fn set_ramp(cx: &mut AppCtx, items: &[ItemId], ramp: Ramp, slow: f64) {
    let seq = cx.seq;
    cx.edit("Speed Ramp", |p| {
        for id in items {
            let Some(it) = p.seq(seq)?.item(*id) else { continue };
            if it.speed().is_none() {
                continue;
            }
            let pts = ramp.points(slow.clamp(1.0, 100.0), it.duration);
            p.set_speed_ramp(seq, *id, &pts)?;
        }
        Ok(())
    });
}

/// Trim one edge of an item in place, for the Ripple and Roll keyboard trims and tests.
pub fn trim(cx: &mut AppCtx, item: ItemId, edge: ops::Edge, delta: Time, mode: TrimMode) -> Option<Time> {
    let seq = cx.seq;
    cx.edit("Trim", |p| p.trim(seq, item, edge, delta, mode))
}

/// Put a live drag's preview back to `base` before the next one is applied. Every live edit
/// (trim, ripple, roll, slip, slide, rate stretch) only changes the tracks holding the dragged
/// items, so only those tracks are copied back: a few hundred items instead of the whole
/// sequence on every mouse move (about 10 ms a frame on an 1882 item timeline). Anything that
/// doesn't line up with `base` track for track gets the whole sequence back.
pub fn restore_live(s: &mut Sequence, base: &Sequence, items: &[ItemId]) {
    let same_shape = s.video_tracks.len() == base.video_tracks.len()
        && s.audio_tracks.len() == base.audio_tracks.len()
        && s.video_tracks.iter().chain(s.audio_tracks.iter()).zip(base.video_tracks.iter().chain(base.audio_tracks.iter())).all(|(a, b)| a.id == b.id);
    if !same_shape {
        s.clone_from(base);
        return;
    }
    // Ripples move sequence markers and captions too.
    s.markers.clone_from(&base.markers);
    s.captions.clone_from(&base.captions);
    let cur = s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut());
    let old = base.video_tracks.iter().chain(base.audio_tracks.iter());
    for (t, b) in cur.zip(old) {
        if t.items.len() != b.items.len() || b.items.iter().any(|i| items.contains(&i.id)) {
            t.clone_from(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Restoring only the dragged items' tracks gives back exactly the sequence before the
    /// preview, for every kind of live edit, with an untouched track and a sync-locked one.
    #[test]
    fn restore_live_matches_a_whole_copy() {
        let (mut c, ids, m) = cx();
        let seq = c.seq;
        let v2 = c.project.add_track(seq, TrackKind::Video, None).unwrap();
        c.project.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, s(5.0))), s(1.0), Some(v2), None, PlaceMode::Overwrite).unwrap();
        let base = c.sequence().clone();
        let edits: Vec<Box<dyn Fn(&mut Project)>> = vec![
            Box::new(|p| {
                let _ = p.trim(seq, ids[0], ops::Edge::Tail, s(-1.0), TrimMode::Ripple);
                let _ = p.trim(seq, ids[1], ops::Edge::Tail, s(-1.0), TrimMode::Ripple);
            }),
            Box::new(|p| {
                let _ = p.trim(seq, ids[2], ops::Edge::Head, s(1.0), TrimMode::Ripple);
            }),
            Box::new(|p| {
                let _ = p.trim(seq, ids[0], ops::Edge::Tail, s(1.0), TrimMode::Roll);
            }),
            Box::new(|p| {
                let _ = p.trim(seq, ids[2], ops::Edge::Tail, s(-2.0), TrimMode::Normal);
            }),
            Box::new(|p| {
                let _ = p.slip(seq, ids[2], s(1.0));
            }),
            Box::new(|p| {
                let _ = p.slide(seq, ids[2], s(1.0));
            }),
            Box::new(|p| {
                let _ = p.rate_stretch(seq, ids[0], s(3.0));
                let _ = p.move_items(seq, &[ids[0], ids[1]], s(0.5), 0, PlaceMode::Overwrite);
            }),
        ];
        for (n, e) in edits.iter().enumerate() {
            e(&mut c.project);
            assert_ne!(*c.sequence(), base, "edit {n} changed nothing");
            restore_live(c.project.sequence_mut(seq).unwrap(), &base, &ids);
            assert_eq!(*c.sequence(), base, "edit {n}");
        }
    }

    fn s(v: f64) -> Time {
        Time::from_secs(v)
    }

    /// V1: clip 0..4, clip 4..10. A1: linked audio for both.
    fn cx() -> (AppCtx, Vec<ItemId>, MediaId) {
        let mut p = Project::new("t");
        let info = MediaInfo {
            kind: MediaKind::Video,
            duration: s(60.0),
            video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        };
        let m = p.import_media("x.mp4", info, None).unwrap();
        let seq = p.active_sequence.unwrap();
        let (v1, a1) = {
            let sq = p.sequence(seq).unwrap();
            (sq.video_tracks[0].id, sq.audio_tracks[0].id)
        };
        let mut ids = p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, s(4.0))), Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        ids.extend(p.add_clip(seq, m, Some(TimeRange::at(s(10.0), s(6.0))), s(4.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap());
        (AppCtx::new(p), ids, m)
    }

    #[test]
    fn edit_point_navigation() {
        let (mut c, _, _) = cx();
        c.playhead = s(2.0);
        assert_eq!(next_edit(&c), Some(s(4.0)));
        assert_eq!(prev_edit(&c), Some(Time::ZERO));
        c.playhead = s(10.0);
        assert_eq!(next_edit(&c), None);
    }

    #[test]
    fn split_and_undo() {
        let (mut c, _, _) = cx();
        c.playhead = s(2.0);
        split_at_playhead(&mut c, false);
        assert_eq!(c.sequence().video_tracks[0].items.len(), 3);
        assert_eq!(c.sequence().audio_tracks[0].items.len(), 3);
        assert_eq!(c.history.undo_label(), Some("Add Edit"));
        c.history.undo(&mut c.project);
        assert_eq!(c.sequence().video_tracks[0].items.len(), 2);
    }

    #[test]
    fn ripple_delete_selected() {
        let (mut c, ids, _) = cx();
        c.selection.items = vec![ids[0], ids[1]];
        delete_selection(&mut c, true);
        let sq = c.sequence();
        assert_eq!(sq.video_tracks[0].items[0].start, Time::ZERO);
        assert_eq!(sq.duration(), s(6.0));
        assert!(c.selection.items.is_empty());
    }

    #[test]
    fn q_and_w_ripple_trim() {
        let (mut c, _, _) = cx();
        c.playhead = s(5.0);
        ripple_trim_to_playhead(&mut c, false);
        assert_eq!(c.playhead, s(4.0));
        assert_eq!(c.sequence().duration(), s(9.0));
        c.playhead = s(7.0);
        ripple_trim_to_playhead(&mut c, true);
        assert_eq!(c.sequence().duration(), s(7.0));
    }

    #[test]
    fn source_overwrite_and_insert() {
        let (mut c, _, m) = cx();
        c.source = Some((m, Some(s(1.0)), Some(s(3.0))));
        c.playhead = s(1.0);
        edit_source(&mut c, true);
        assert_eq!(c.playhead, s(3.0));
        assert_eq!(c.sequence().duration(), s(10.0));
        c.playhead = Time::ZERO;
        edit_source(&mut c, false);
        assert_eq!(c.sequence().duration(), s(12.0));
        // Linked pair inserted on V1 and A1.
        assert_eq!(c.selection.items.len(), 2);
    }

    #[test]
    fn three_point_edits_follow_sequence_marks() {
        // Sequence in and out, source in only: the clip fills the marked range.
        let (mut c, _, m) = cx();
        let seq = c.seq;
        c.project.set_marks(seq, Some(s(2.0)), Some(s(3.5))).unwrap();
        c.source = Some((m, Some(s(20.0)), None));
        edit_source(&mut c, true);
        let it = c.sequence().video_tracks[0].items.iter().find(|i| i.start == s(2.0)).unwrap();
        assert_eq!((it.duration, it.source_in()), (s(1.5), Some(s(20.0))));
        assert_eq!(c.playhead, s(3.5));
        // Four marks: the sequence range wins over the source out.
        let (mut c, _, m) = cx();
        c.project.set_marks(seq, Some(s(2.0)), Some(s(3.0))).unwrap();
        c.source = Some((m, Some(s(20.0)), Some(s(25.0))));
        edit_source(&mut c, true);
        assert_eq!(c.sequence().video_tracks[0].items.iter().find(|i| i.start == s(2.0)).unwrap().duration, s(1.0));
        // Source out only with sequence marks: backtimed from the source out.
        let (mut c, _, m) = cx();
        c.project.set_marks(seq, Some(s(2.0)), Some(s(3.0))).unwrap();
        c.source = Some((m, None, Some(s(25.0))));
        edit_source(&mut c, true);
        assert_eq!(c.sequence().video_tracks[0].items.iter().find(|i| i.start == s(2.0)).unwrap().source_in(), Some(s(24.0)));
        // Sequence out only: the clip ends at it.
        let (mut c, _, m) = cx();
        c.project.set_marks(seq, None, Some(s(8.0))).unwrap();
        c.source = Some((m, Some(s(20.0)), Some(s(22.0))));
        edit_source(&mut c, true);
        assert!(c.sequence().video_tracks[0].items.iter().any(|i| i.start == s(6.0) && i.end() == s(8.0)));
    }

    #[test]
    fn transitions_on_cut_and_head() {
        let (mut c, _, _) = cx();
        c.playhead = s(3.9);
        default_transition(&mut c, false);
        let t = &c.sequence().video_tracks[0].transitions;
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].at, s(4.0));
        assert_eq!(t[0].align, TransitionAlign::Center);
        c.playhead = Time::ZERO;
        default_transition(&mut c, false);
        let t = &c.sequence().video_tracks[0].transitions;
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].align, TransitionAlign::StartAtCut);
        default_transition(&mut c, true);
        assert_eq!(c.sequence().audio_tracks[0].transitions.len(), 1);
    }

    #[test]
    fn copy_paste_and_attributes() {
        let (mut c, ids, _) = cx();
        c.selection.items = vec![ids[0], ids[1]];
        assert!(copy(&mut c));
        c.playhead = s(20.0);
        paste(&mut c, false);
        assert_eq!(c.playhead, s(24.0));
        assert_eq!(c.sequence().video_tracks[0].items.len(), 3);
        // Paste attributes copies the effect stack (fresh ids).
        let seq = c.seq;
        let blur_target = ids[2];
        c.edit("fx", |p| p.add_effect(seq, ids[0], "razor.opacity", None).map(|_| ()));
        c.attributes_from = Some(ids[0]);
        c.selection.items = vec![blur_target];
        paste_attributes(&mut c);
        let n = c.sequence().item(blur_target).unwrap().effects.len();
        assert_eq!(n, c.sequence().item(ids[0]).unwrap().effects.len());
    }

    #[test]
    fn marks_and_lift_extract() {
        let (mut c, _, _) = cx();
        c.playhead = s(1.0);
        mark_in(&mut c);
        c.playhead = s(2.0) - c.rate().frame_duration();
        mark_out(&mut c);
        assert_eq!(c.sequence().mark_out, Some(s(2.0)));
        lift_extract(&mut c, false);
        assert_eq!(c.sequence().duration(), s(10.0));
        assert_eq!(c.sequence().video_tracks[0].items.len(), 3);
        lift_extract(&mut c, true);
        assert_eq!(c.sequence().duration(), s(9.0));
    }

    #[test]
    fn nudge_and_toggle() {
        let (mut c, ids, _) = cx();
        c.selection.items = vec![ids[2]];
        nudge(&mut c, 30);
        assert_eq!(c.sequence().item(ids[2]).unwrap().start, s(5.0));
        toggle_enable(&mut c);
        assert!(!c.sequence().item(ids[2]).unwrap().enabled);
        link_unlink(&mut c);
        assert!(c.sequence().item(ids[2]).unwrap().link.is_none());
    }

    #[test]
    fn titles_find_free_track() {
        let (mut c, _, _) = cx();
        c.playhead = s(1.0);
        add_title_at_playhead(&mut c);
        let id = c.selection.items[0];
        assert_eq!(c.sequence().track_of(id).unwrap().id, c.sequence().video_tracks[1].id);
        add_title_at_playhead(&mut c);
        assert_eq!(c.sequence().video_tracks.len(), 3);
    }

    #[test]
    fn speed_dialog_ripples() {
        let (mut c, ids, _) = cx();
        set_speed(&mut c, &[ids[0]], 50.0, false, true);
        assert_eq!(c.sequence().item(ids[0]).unwrap().duration, s(8.0));
        assert_eq!(c.sequence().item(ids[2]).unwrap().start, s(8.0));
    }

    #[test]
    fn source_edits_land_on_sequence_frames() {
        let (mut c, _, m) = cx();
        let fps240 = Rate::new(240, 1);
        // Marks on 240 fps frames: 0.9375 s to 3.854 s (2.917 s, 87.5 sequence frames).
        c.source = Some((m, Some(Time::from_frames(225, fps240)), Some(Time::from_frames(925, fps240))));
        c.playhead = s(2.0);
        edit_source(&mut c, true);
        let rate = c.rate();
        let id = c.selection.items[0];
        let it = c.sequence().item(id).unwrap();
        assert_eq!(it.start, s(2.0));
        assert_eq!(it.end(), it.end().round_frame(rate), "ends on a frame");
        assert_eq!(it.duration, Time::from_frames(87, rate));
        assert_eq!(c.playhead, it.end());
        // An off-frame playhead rounds to the nearest frame.
        c.playhead = s(20.0) + Time(7);
        edit_source(&mut c, false);
        let it = c.sequence().item(c.selection.items[0]).unwrap();
        assert_eq!(it.start, s(20.0));
    }

    #[test]
    fn ramp_presets_keep_the_clip_and_slow_the_middle() {
        assert_eq!(natural_slow(Some(240.0), 30.0), 12.5);
        assert_eq!(natural_slow(Some(120.0), 30.0), 25.0);
        assert_eq!(natural_slow(Some(30.0), 30.0), 25.0);
        assert_eq!(natural_slow(None, 30.0), 25.0);
        let (mut c, ids, _) = cx();
        let (start, dur) = { let it = c.sequence().item(ids[2]).unwrap(); (it.start, it.duration) };
        set_ramp(&mut c, &[ids[2]], Ramp::SlowMiddle, 25.0);
        assert_eq!(c.history.undo_label(), Some("Speed Ramp"));
        let it = c.sequence().item(ids[2]).unwrap();
        assert_eq!((it.start, it.duration), (start, dur), "the clip keeps its place and length");
        let sp = it.speed().unwrap();
        assert!(!sp.remap.is_empty());
        // Full speed at the head, a quarter speed in the middle: the middle second covers a
        // quarter second of source, the first second a whole one.
        let src = |t: f64| sp.map(Time::ZERO, s(t), dur).secs();
        assert!((src(0.5) - 0.5).abs() < 0.02, "{}", src(0.5));
        let mid = dur.secs() / 2.0;
        assert!(((src(mid + 0.5) - src(mid - 0.5)) - 0.25).abs() < 0.02);
        for r in Ramp::ALL {
            let pts = r.points(12.5, s(4.0));
            assert!(pts.windows(2).all(|w| w[0].0 < w[1].0), "{r:?}");
        }
    }
}
