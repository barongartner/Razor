//! The Cut page's edits, each one undo step through `AppCtx::edit` on top of razor-core's cut
//! ops. Source edits take the clip in the viewer (its in and out marks, or all of it) and leave
//! the playhead at the end of what they put in, ready for the next shot.

use crate::ctx::AppCtx;
use crate::shell::keymap::Action;
use crate::timeline::edit;
use crate::timeline::icons::Icon;
use razor_core::ops::{CutEdit, EditSource, SourceMarks};
use razor_core::*;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CutAct {
    SmartInsert,
    Append,
    RippleOverwrite,
    CloseUp,
    PlaceOnTop,
    Blade,
    RippleDelete,
}

impl CutAct {
    /// The big buttons under the viewer, in order.
    pub const SOURCE: [CutAct; 5] = [CutAct::SmartInsert, CutAct::Append, CutAct::RippleOverwrite, CutAct::CloseUp, CutAct::PlaceOnTop];

    pub fn label(self) -> &'static str {
        match self {
            CutAct::SmartInsert => "Smart Insert",
            CutAct::Append => "Append",
            CutAct::RippleOverwrite => "Ripple Overwrite",
            CutAct::CloseUp => "Close Up",
            CutAct::PlaceOnTop => "Place on Top",
            CutAct::Blade => "Blade",
            CutAct::RippleDelete => "Ripple Delete",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            CutAct::SmartInsert => Icon::SmartInsert,
            CutAct::Append => Icon::Append,
            CutAct::RippleOverwrite => Icon::RippleOverwrite,
            CutAct::CloseUp => Icon::CloseUp,
            CutAct::PlaceOnTop => Icon::PlaceOnTop,
            CutAct::Blade => Icon::Razor,
            CutAct::RippleDelete => Icon::RippleDelete,
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            CutAct::SmartInsert => "Insert the source at the cut nearest the playhead",
            CutAct::Append => "Add the source to the end of the sequence",
            CutAct::RippleOverwrite => "Replace the shot under the playhead; the rest moves to fit",
            CutAct::CloseUp => "Punch in: a scaled copy of the shot on the track above",
            CutAct::PlaceOnTop => "Put the source on the first free track above, at the playhead",
            CutAct::Blade => "Cut the clips under the playhead",
            CutAct::RippleDelete => "Delete the selected clips (or the one under the playhead) and close the gap",
        }
    }

    pub fn action(self) -> Action {
        match self {
            CutAct::SmartInsert => Action::SmartInsert,
            CutAct::Append => Action::AppendEdit,
            CutAct::RippleOverwrite => Action::RippleOverwrite,
            CutAct::CloseUp => Action::CloseUp,
            CutAct::PlaceOnTop => Action::PlaceOnTop,
            CutAct::Blade => Action::SplitAtPlayhead,
            CutAct::RippleDelete => Action::RippleDelete,
        }
    }

    pub fn from_action(a: Action) -> Option<CutAct> {
        [CutAct::SmartInsert, CutAct::Append, CutAct::RippleOverwrite, CutAct::CloseUp, CutAct::PlaceOnTop].into_iter().find(|c| c.action() == a)
    }

    /// Needs a clip in the viewer.
    pub fn takes_source(self) -> bool {
        CutAct::SOURCE.contains(&self) && self != CutAct::CloseUp
    }
}

/// The viewer's clip as an edit source, with its marks.
pub fn source_marks(cx: &AppCtx) -> Option<SourceMarks> {
    let (m, i, o) = cx.source?;
    cx.project.media(m)?;
    Some(SourceMarks::new(EditSource::Media(m)).marks(i, o))
}

/// Run one Cut page edit. `close_up` is the punch-in scale in percent. Returns true when the
/// project changed.
pub fn run(cx: &mut AppCtx, act: CutAct, close_up: f64) -> bool {
    let seq = cx.seq;
    let ph = cx.playhead;
    let rate = cx.rate();
    let src = source_marks(cx);
    if act.takes_source() && src.is_none() {
        cx.status("Pick a clip in the media strip first");
        return false;
    }
    let land = |cx: &mut AppCtx, label: &str, e: Option<CutEdit>| -> bool {
        let Some(e) = e else { return false };
        cx.playhead = e.range.end;
        cx.selection.items = e.items;
        let msg = format!("{label} at {}", e.range.start.timecode(rate));
        cx.status(msg);
        true
    };
    match act {
        CutAct::SmartInsert => {
            let src = src.unwrap();
            let e = cx.edit("Smart Insert", |p| p.smart_insert_edit(seq, &src, ph));
            land(cx, "Smart insert", e)
        }
        CutAct::Append => {
            let src = src.unwrap();
            let e = cx.edit("Append", |p| {
                let start = p.seq(seq)?.duration();
                let items = p.append_edit(seq, &src)?;
                let end = items.iter().filter_map(|i| p.seq(seq).ok()?.item(*i).map(|x| x.end())).max().unwrap_or(start);
                Ok(CutEdit { items, range: TimeRange::new(start, end) })
            });
            land(cx, "Appended", e)
        }
        CutAct::RippleOverwrite => {
            let src = src.unwrap();
            let e = cx.edit("Ripple Overwrite", |p| p.ripple_overwrite_edit(seq, &src, ph));
            land(cx, "Ripple overwrite", e)
        }
        CutAct::PlaceOnTop => {
            let src = src.unwrap();
            let e = cx.edit("Place on Top", |p| p.place_on_top_edit(seq, &src, ph));
            land(cx, "Placed on top", e)
        }
        CutAct::CloseUp => {
            let s = cx.sequence();
            let range = match (s.mark_in, s.mark_out) {
                (Some(i), Some(o)) if o > i && i <= ph && ph < o => Some(TimeRange::new(i, o)),
                _ => None,
            };
            match cx.edit("Close Up", |p| p.close_up(seq, ph, range, close_up)) {
                Some(id) => {
                    cx.selection.items = vec![id];
                    cx.status(format!("Close up at {close_up:.0}%"));
                    true
                }
                None => false,
            }
        }
        CutAct::Blade => {
            let before = cx.project.revision;
            edit::split_at_playhead(cx, false);
            cx.project.revision != before
        }
        CutAct::RippleDelete => {
            let before = cx.project.revision;
            ripple_delete(cx);
            cx.project.revision != before
        }
    }
}

/// The main track: the video target (V1 when nothing is targeted).
fn spine(cx: &AppCtx) -> Option<TrackId> {
    edit::targeted(cx, TrackKind::Video).first().copied().or_else(|| cx.sequence().video_tracks.first().map(|t| t.id))
}

/// Ripple delete the selection; with nothing selected, the shot under the playhead on the main
/// track (with its sound), or the gap there. Shots on the main track come out of every
/// sync-locked track, so B-roll, titles and music stay over the right pictures; B-roll alone
/// closes up on its own track.
pub fn ripple_delete(cx: &mut AppCtx) {
    let seq = cx.seq;
    let spine = spine(cx);
    if cx.selection.items.is_empty() && cx.selection.transition.is_none() && cx.selection.marker.is_none() {
        let s = cx.sequence();
        let under = spine.and_then(|t| s.track(t)).and_then(|t| t.item_at(cx.playhead).map(|i| t.items[i].id));
        if let Some(id) = under {
            cx.selection.items = vec![id];
        }
    }
    let sel = cx.project.expand_linked(seq, &cx.selection.items);
    let on_spine = spine.map(|sp| sel.iter().any(|i| cx.sequence().track_of(*i).map(|t| t.id) == Some(sp))).unwrap_or(false);
    if !on_spine {
        edit::delete_selection(cx, true);
        return;
    }
    let start = sel.iter().filter_map(|i| cx.sequence().item(*i)).map(|i| i.start).min().unwrap_or(cx.playhead);
    if cx.edit("Ripple Delete", |p| p.extract_items(seq, &sel)).is_some() {
        cx.selection.items.clear();
        cx.playhead = start;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::ops::PlaceMode;

    fn s(v: f64) -> Time {
        Time::from_secs(v)
    }

    fn info(secs: f64) -> MediaInfo {
        MediaInfo {
            kind: MediaKind::Video,
            duration: s(secs),
            video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        }
    }

    /// V1/A1: shots of 4 and 6 s; a second file loaded in the viewer, marked 1..3 s.
    fn setup() -> AppCtx {
        let mut p = Project::new("t");
        let a = p.import_media("a.mp4", info(30.0), None).unwrap();
        let b = p.import_media("b.mp4", info(20.0), None).unwrap();
        let seq = p.active_sequence.unwrap();
        let (v1, a1) = {
            let q = p.sequence(seq).unwrap();
            (q.video_tracks[0].id, q.audio_tracks[0].id)
        };
        p.add_clip(seq, a, Some(TimeRange::at(s(0.0), s(4.0))), Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, a, Some(TimeRange::at(s(10.0), s(6.0))), s(4.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let mut cx = AppCtx::new(p);
        cx.source = Some((b, Some(s(1.0)), Some(s(3.0))));
        cx
    }

    fn v1(cx: &AppCtx) -> Vec<(f64, f64)> {
        cx.sequence().video_tracks[0].items.iter().map(|i| (i.start.secs(), i.duration.secs())).collect()
    }

    fn valid(cx: &AppCtx) {
        if let Err(e) = cx.project.validate() {
            panic!("invalid project:\n{}", e.join("\n"));
        }
    }

    #[test]
    fn source_edits_move_the_playhead_and_undo() {
        let mut cx = setup();
        cx.playhead = s(3.0);
        assert!(run(&mut cx, CutAct::SmartInsert, 150.0));
        valid(&cx);
        assert_eq!(v1(&cx), vec![(0.0, 4.0), (4.0, 2.0), (6.0, 6.0)]);
        assert_eq!(cx.playhead, s(6.0));
        assert_eq!(cx.selection.items.len(), 2);
        assert!(run(&mut cx, CutAct::Append, 150.0));
        valid(&cx);
        assert_eq!(v1(&cx).last(), Some(&(12.0, 2.0)));
        assert_eq!(cx.playhead, s(14.0));
        cx.playhead = s(5.0);
        assert!(run(&mut cx, CutAct::RippleOverwrite, 150.0));
        valid(&cx);
        assert_eq!(v1(&cx), vec![(0.0, 4.0), (4.0, 2.0), (6.0, 6.0), (12.0, 2.0)]);
        assert!(run(&mut cx, CutAct::PlaceOnTop, 150.0));
        valid(&cx);
        assert_eq!(cx.sequence().video_tracks[1].items.len(), 1);
        cx.playhead = s(7.0);
        assert!(run(&mut cx, CutAct::CloseUp, 150.0));
        valid(&cx);
        // Each edit is one undo step.
        for _ in 0..5 {
            assert!(cx.history.undo(&mut cx.project));
            valid(&cx);
        }
        assert_eq!(v1(&cx), vec![(0.0, 4.0), (4.0, 6.0)]);
    }

    #[test]
    fn blade_and_ripple_delete_under_playhead() {
        let mut cx = setup();
        cx.playhead = s(6.0);
        assert!(run(&mut cx, CutAct::Blade, 150.0));
        valid(&cx);
        assert_eq!(v1(&cx), vec![(0.0, 4.0), (4.0, 2.0), (6.0, 4.0)]);
        // Nothing selected: the shot under the playhead (with its sound) goes and the gap closes.
        cx.selection.items.clear();
        cx.playhead = s(5.0);
        assert!(run(&mut cx, CutAct::RippleDelete, 150.0));
        valid(&cx);
        assert_eq!(v1(&cx), vec![(0.0, 4.0), (4.0, 4.0)]);
        assert_eq!(cx.sequence().audio_tracks[0].items.len(), 2);
        assert_eq!(cx.playhead, s(4.0));
    }

    #[test]
    fn ripple_delete_keeps_broll_in_sync() {
        let mut cx = setup();
        let seq = cx.seq;
        let (b, v2) = (cx.source.unwrap().0, cx.sequence().video_tracks[1].id);
        // B-roll on V2 at 8..9, over the second shot (4..10).
        cx.edit("x", |p| p.add_clip(seq, b, Some(TimeRange::at(s(0.0), s(1.0))), s(8.0), Some(v2), None, PlaceMode::Overwrite));
        cx.playhead = s(1.0);
        assert!(run(&mut cx, CutAct::RippleDelete, 150.0));
        valid(&cx);
        assert_eq!(v1(&cx), vec![(0.0, 6.0)]);
        let v2_items: Vec<(f64, f64)> = cx.sequence().video_tracks[1].items.iter().map(|i| (i.start.secs(), i.duration.secs())).collect();
        assert_eq!(v2_items, vec![(4.0, 1.0)]);
        // B-roll alone: only its own track changes.
        cx.selection.items = vec![cx.sequence().video_tracks[1].items[0].id];
        assert!(run(&mut cx, CutAct::RippleDelete, 150.0));
        valid(&cx);
        assert_eq!(v1(&cx), vec![(0.0, 6.0)]);
        assert!(cx.sequence().video_tracks[1].items.is_empty());
    }

    #[test]
    fn source_edits_need_a_source() {
        let mut cx = setup();
        cx.source = None;
        assert!(!run(&mut cx, CutAct::SmartInsert, 150.0));
        assert_eq!(v1(&cx), vec![(0.0, 4.0), (4.0, 6.0)]);
    }
}
