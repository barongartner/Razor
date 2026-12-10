//! A fresh sequence takes its shape from the first video clip put on it, like Final Cut's
//! "set based on first video clip properties". A landscape clip on a new project's empty
//! Sequence 1 makes it 1920x1080 instead of letterboxing it into the 1080x1920 default.
//!
//! Only sequences with `shape_from_first_clip` set do this (the app sets it on a new project's
//! Sequence 1 and on File > New > Sequence when Preferences hold no sequence default). The
//! flag clears the moment a clip sets the shape or the settings are set by hand, so the first
//! clip decides once and an undo brings the flag back with the old settings.

use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Rate, Time};
use crate::EditResult;

/// Rates above this are slow-motion footage meant to play slowed down (an iPhone's 240 fps):
/// a sequence started with one runs at 30.
const MAX_SEQUENCE_FPS: f64 = 60.5;

impl Project {
    /// A new project whose Sequence 1 takes the first video clip's frame size and rate.
    pub fn new_blank(name: &str) -> Project {
        let mut p = Project::new(name);
        if let Some(s) = p.active_sequence.and_then(|id| p.sequences.iter_mut().find(|s| s.id == id)) {
            s.shape_from_first_clip = true;
        }
        p
    }

    /// Turn first-clip shaping on or off for a sequence.
    pub fn set_shape_from_first_clip(&mut self, seq: SequenceId, on: bool) -> EditResult<()> {
        self.seq_mut(seq)?.shape_from_first_clip = on;
        Ok(())
    }

    /// The settings `seq` would take if `media` were put on it now: Some only while the
    /// sequence is empty, shaping is on, and the media has a moving picture (stills and sound
    /// leave it alone).
    pub fn first_clip_settings(&self, seq: SequenceId, media: MediaId) -> Option<SequenceSettings> {
        let s = self.sequence(seq)?;
        if !s.shape_from_first_clip || s.items().next().is_some() {
            return None;
        }
        let m = self.media(media)?;
        if m.info.duration >= Time::MAX {
            return None;
        }
        let v = m.info.video.as_ref()?;
        let (w, h) = v.display_size();
        let even = |x: u32| (x / 2) * 2;
        let (width, height) = (even(w), even(h));
        if width < 16 || height < 16 || width > 16384 || height > 16384 {
            return None;
        }
        // Snapped to the standard rate it obviously is: game captures say 359/12 (29.917).
        let rate = Rate::from_f64(v.edit_rate().fps());
        let rate = if rate.fps() > MAX_SEQUENCE_FPS { Rate::FPS_30 } else { rate };
        Some(SequenceSettings { width, height, rate, ..s.settings.clone() })
    }

    /// Apply [`first_clip_settings`](Self::first_clip_settings) if there are any. Returns the
    /// new settings when the shape changed. Clears the flag whenever a picture clip arrives.
    pub fn shape_from_first_clip(&mut self, seq: SequenceId, media: MediaId) -> EditResult<Option<SequenceSettings>> {
        let Some(new) = self.first_clip_settings(seq, media) else { return Ok(None) };
        let s = self.seq_mut(seq)?;
        s.shape_from_first_clip = false;
        if s.settings == new {
            return Ok(None);
        }
        s.settings = new.clone();
        Ok(Some(new))
    }

    /// The media behind an edit source, when it is one (a subclip's parent).
    pub(crate) fn edit_source_media(&self, src: &super::EditSource) -> Option<MediaId> {
        match src {
            super::EditSource::Media(m) => Some(*m),
            super::EditSource::Subclip(id) => self.subclip(*id).map(|s| s.media),
            super::EditSource::Sequence(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::{EditSource, PlaceMode, SourceMarks};
    use crate::testutil::*;
    use crate::*;

    fn blank() -> (Project, SequenceId) {
        let p = Project::new_blank("t");
        let s = p.active_sequence.unwrap();
        (p, s)
    }

    fn set_video(p: &mut Project, m: MediaId, w: u32, h: u32, rot: i32, rate: Rate) {
        let v = p.media.iter_mut().find(|x| x.id == m).unwrap().info.video.as_mut().unwrap();
        v.width = w;
        v.height = h;
        v.rotation = rot;
        v.rate = rate;
    }

    #[test]
    fn a_landscape_first_clip_makes_the_sequence_wide() {
        let (mut p, seq) = blank();
        let m = add_media(&mut p, "wide", 10.0, true, 1);
        set_video(&mut p, m, 1920, 1080, 0, Rate::FPS_29_97);
        let (v, a) = tracks(&p, seq);
        p.add_clip(seq, m, None, Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!((s.settings.width, s.settings.height, s.settings.rate), (1920, 1080, Rate::FPS_29_97));
        assert!(!s.shape_from_first_clip);
        // The second clip, whatever its shape, leaves it alone.
        let n = add_media(&mut p, "tall", 10.0, true, 1);
        set_video(&mut p, n, 1080, 1920, 0, Rate::FPS_30);
        p.add_clip(seq, n, None, secs(10.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        assert_eq!(p.sequence(seq).unwrap().settings.width, 1920);
        assert_valid(&p);
    }

    #[test]
    fn a_rotated_phone_clip_stays_vertical_and_slow_mo_runs_at_30() {
        let (mut p, seq) = blank();
        let m = add_media(&mut p, "phone", 10.0, true, 1);
        // iPhone vertical: stored 1920x1080 with a 90 degree turn, shot at 240.
        set_video(&mut p, m, 1920, 1080, 90, Rate::new(240, 1));
        let (v, a) = tracks(&p, seq);
        p.add_clip(seq, m, None, Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Insert).unwrap();
        let s = &p.sequence(seq).unwrap().settings;
        assert_eq!((s.width, s.height, s.rate), (1080, 1920, Rate::FPS_30));
        // A game capture's odd rate lands on the standard one.
        let (mut p, seq) = blank();
        let m = add_media(&mut p, "game", 10.0, true, 0);
        set_video(&mut p, m, 1920, 1200, 0, Rate::new(359, 12));
        assert_eq!(p.first_clip_settings(seq, m).unwrap().rate, Rate::FPS_29_97);
    }

    #[test]
    fn sound_and_stills_dont_shape_it_and_plain_sequences_never_change() {
        let (mut p, seq) = blank();
        let song = add_media(&mut p, "song", 10.0, false, 1);
        let still = add_media(&mut p, "photo", f64::INFINITY, true, 0);
        let (v, a) = tracks(&p, seq);
        p.add_clip(seq, song, None, Time::ZERO, None, Some(a[0]), PlaceMode::Overwrite).unwrap();
        assert!(p.sequence(seq).unwrap().shape_from_first_clip, "sound alone leaves the flag");
        assert_eq!(p.first_clip_settings(seq, still), None, "not empty any more");
        let (mut q, qs) = blank();
        let still = add_media(&mut q, "photo", f64::INFINITY, true, 0);
        let (qv, _) = tracks(&q, qs);
        q.add_clip(qs, still, None, Time::ZERO, Some(qv[0]), None, PlaceMode::Overwrite).unwrap();
        assert_eq!(q.sequence(qs).unwrap().settings, SequenceSettings::default());
        // Project::new (tests, tools, imports) keeps its settings whatever goes on it.
        let (mut r, rs, m) = project();
        let (rv, ra) = tracks(&r, rs);
        r.add_clip(rs, m, None, Time::ZERO, Some(rv[0]), Some(ra[0]), PlaceMode::Overwrite).unwrap();
        assert_eq!(r.sequence(rs).unwrap().settings, SequenceSettings::default());
        let _ = v;
    }

    #[test]
    fn settings_set_by_hand_win_and_undo_brings_the_flag_back() {
        let (mut p, seq) = blank();
        let m = add_media(&mut p, "wide", 10.0, true, 1);
        p.set_sequence_settings(seq, SequenceSettings { width: 1080, height: 1350, ..Default::default() }).unwrap();
        assert!(!p.sequence(seq).unwrap().shape_from_first_clip);
        assert_eq!(p.first_clip_settings(seq, m), None);

        let (mut p, seq) = blank();
        let m = add_media(&mut p, "wide", 10.0, true, 1);
        let mut h = History::default();
        let (v, a) = tracks(&p, seq);
        h.apply("Overwrite", &mut p, |p| p.add_clip(seq, m, None, Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite)).unwrap();
        assert_eq!(p.sequence(seq).unwrap().settings.width, 1920);
        assert!(h.undo(&mut p));
        let s = p.sequence(seq).unwrap();
        assert!(s.shape_from_first_clip);
        assert_eq!(s.settings, SequenceSettings::default());
    }

    #[test]
    fn three_point_edits_snap_on_the_new_rate() {
        let (mut p, seq) = blank();
        let m = add_media(&mut p, "wide", 10.0, true, 1);
        set_video(&mut p, m, 3840, 2160, 0, Rate::FPS_23_976);
        let src = SourceMarks { source: EditSource::Media(m), mark_in: Some(secs(1.0)), mark_out: Some(secs(3.0)), video: true, audio: true };
        let ids = p.overwrite_edit(seq, &src, Time::ZERO).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!((s.settings.width, s.settings.height, s.settings.rate), (3840, 2160, Rate::FPS_23_976));
        let it = s.item(ids[0]).unwrap();
        let f = Rate::FPS_23_976.frame_duration();
        assert_eq!(it.duration.0 % f.0, 0, "length is whole 23.976 frames");
        assert_valid(&p);
    }

    #[test]
    fn the_flag_round_trips_and_old_files_load_without_it() {
        let (p, seq) = blank();
        let json = serde_json::to_string(&p).unwrap();
        let back: Project = serde_json::from_str(&json).unwrap();
        assert!(back.sequence(seq).unwrap().shape_from_first_clip);
        let (q, qs, _) = project();
        let json = serde_json::to_string(&q).unwrap();
        assert!(!json.contains("shape_from_first_clip"));
        let back: Project = serde_json::from_str(&json).unwrap();
        assert!(!back.sequence(qs).unwrap().shape_from_first_clip);
    }
}
