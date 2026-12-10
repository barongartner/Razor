//! Sequences: canvas presets, settings, rename, duplicate, remove, the active sequence and the
//! sequence in/out marks.

use super::common::*;
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::Time;
use crate::EditResult;
use serde::{Deserialize, Serialize};

/// Canvas shapes for social and web video.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Canvas {
    /// 9:16 reels, TikTok, Shorts.
    Vertical,
    /// 16:9 YouTube.
    Wide,
    /// 1:1.
    Square,
    /// 4:5 Instagram feed.
    Portrait,
}

impl Canvas {
    /// Pixel size with `short` pixels on the short side (1080 gives 1080x1920 for vertical).
    /// Sizes are even, as encoders need.
    pub fn size(self, short: u32) -> (u32, u32) {
        let even = |x: f64| ((x / 2.0).round() as u32) * 2;
        let s = short as f64;
        match self {
            Canvas::Vertical => (even(s), even(s * 16.0 / 9.0)),
            Canvas::Wide => (even(s * 16.0 / 9.0), even(s)),
            Canvas::Square => (even(s), even(s)),
            Canvas::Portrait => (even(s), even(s * 5.0 / 4.0)),
        }
    }
}

impl Project {
    /// Change a sequence's frame size, rate, sample rate, channels or background.
    pub fn set_sequence_settings(&mut self, seq: SequenceId, settings: SequenceSettings) -> EditResult<()> {
        if settings.width < 2 || settings.height < 2 || settings.width > 16384 || settings.height > 16384 {
            return Err(invalid("frame size out of range"));
        }
        if settings.rate.num == 0 || settings.rate.den == 0 || settings.sample_rate == 0 || settings.channels == 0 {
            return Err(invalid("rate, sample rate and channels must be above zero"));
        }
        let s = self.seq_mut(seq)?;
        s.settings = settings;
        // Settings chosen by hand (or by a tool) win over the first clip's shape.
        s.shape_from_first_clip = false;
        Ok(())
    }

    /// Reshape the canvas keeping the short side's resolution (a 1080p wide sequence becomes
    /// 1080x1920 vertical).
    pub fn set_canvas(&mut self, seq: SequenceId, canvas: Canvas) -> EditResult<()> {
        let s = self.seq(seq)?;
        let short = s.settings.width.min(s.settings.height);
        let (width, height) = canvas.size(short);
        let settings = SequenceSettings { width, height, ..s.settings.clone() };
        self.set_sequence_settings(seq, settings)
    }

    pub fn rename_sequence(&mut self, seq: SequenceId, name: &str) -> EditResult<()> {
        self.seq_mut(seq)?.name = name.to_string();
        Ok(())
    }

    pub fn set_active_sequence(&mut self, seq: SequenceId) -> EditResult<()> {
        self.seq(seq)?;
        self.active_sequence = Some(seq);
        Ok(())
    }

    /// Clips in other sequences that nest this one: (sequence, item).
    pub fn sequence_usage(&self, seq: SequenceId) -> Vec<(SequenceId, ItemId)> {
        let mut out = Vec::new();
        for s in &self.sequences {
            for it in s.items() {
                if matches!(it.kind, ItemKind::Nested { sequence, .. } if sequence == seq) {
                    out.push((s.id, it.id));
                }
            }
        }
        out
    }

    /// Copy a sequence with everything in it (fresh ids throughout).
    pub fn duplicate_sequence(&mut self, seq: SequenceId, name: Option<&str>) -> EditResult<SequenceId> {
        let src = self.seq(seq)?.clone();
        let ids = &self.next_id;
        let mut fresh = Fresh::default();
        let mut copy_track = |t: &Track| -> Track {
            let mut n = t.clone();
            n.id = ids.next();
            n.items = t.items.iter().map(|i| fresh.item(i, ids)).collect();
            n.transitions = t.transitions.iter().map(|x| fresh.transition(x, ids)).collect();
            for e in &mut n.effects {
                e.id = ids.next();
            }
            n
        };
        let video_tracks: Vec<Track> = src.video_tracks.iter().map(&mut copy_track).collect();
        let audio_tracks: Vec<Track> = src.audio_tracks.iter().map(&mut copy_track).collect();
        let mut copy = Sequence { id: ids.next(), name: name.map(String::from).unwrap_or_else(|| format!("{} Copy", src.name)), video_tracks, audio_tracks, ..src.clone() };
        for m in &mut copy.markers {
            m.id = ids.next();
        }
        for e in &mut copy.master_effects {
            e.id = ids.next();
        }
        for c in &mut copy.captions {
            c.id = ids.next();
            for q in &mut c.cues {
                q.id = ids.next();
            }
        }
        super::extras::copy_sequence_extras(&src, &mut copy, ids);
        let id = copy.id;
        self.sequences.push(copy);
        Ok(id)
    }

    /// Delete a sequence. Refused while another sequence nests it, or when it's the last one.
    pub fn remove_sequence(&mut self, seq: SequenceId) -> EditResult<()> {
        self.seq(seq)?;
        if self.sequences.len() == 1 {
            return Err(invalid("a project keeps at least one sequence"));
        }
        if !self.sequence_usage(seq).is_empty() {
            return Err(invalid("another sequence uses this one as a nested clip"));
        }
        self.sequences.retain(|s| s.id != seq);
        self.forget_sequence(seq);
        if self.active_sequence == Some(seq) {
            self.active_sequence = self.sequences.first().map(|s| s.id);
        }
        Ok(())
    }

    /// Set or clear the sequence in and out marks.
    pub fn set_marks(&mut self, seq: SequenceId, mark_in: Option<Time>, mark_out: Option<Time>) -> EditResult<()> {
        if let (Some(i), Some(o)) = (mark_in, mark_out) {
            if o < i {
                return Err(invalid("the out mark has to be after the in mark"));
            }
        }
        if mark_in.map(|t| t < Time::ZERO).unwrap_or(false) || mark_out.map(|t| t < Time::ZERO).unwrap_or(false) {
            return Err(invalid("marks can't be before zero"));
        }
        let s = self.seq_mut(seq)?;
        s.mark_in = mark_in;
        s.mark_out = mark_out;
        Ok(())
    }

    /// Mark a clip (Premiere `X`): in and out marks on its first and last frame.
    pub fn mark_item(&mut self, seq: SequenceId, item: ItemId) -> EditResult<()> {
        let r = self.seq(seq)?.item(item).ok_or_else(|| not_found(item))?.range();
        self.set_marks(seq, Some(r.start), Some(r.end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::TimeRange;

    #[test]
    fn canvas_sizes() {
        assert_eq!(Canvas::Vertical.size(1080), (1080, 1920));
        assert_eq!(Canvas::Wide.size(1080), (1920, 1080));
        assert_eq!(Canvas::Portrait.size(1080), (1080, 1350));
        assert_eq!(Canvas::Square.size(720), (720, 720));
        let (mut p, seq, _) = project();
        p.set_canvas(seq, Canvas::Wide).unwrap();
        assert_eq!((p.sequence(seq).unwrap().settings.width, p.sequence(seq).unwrap().settings.height), (1920, 1080));
    }

    #[test]
    fn duplicate_remove_marks() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let ids = p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(4.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        p.add_transition(seq, v[0], secs(4.0), "razor.transition.cross_dissolve", secs(1.0), TransitionAlign::EndAtCut).unwrap();
        let ct = p.add_caption_track(seq, "Subs", "en").unwrap();
        p.add_cue(seq, ct, secs(0.0), secs(1.0), "hi").unwrap();
        let dup = p.duplicate_sequence(seq, None).unwrap();
        assert_eq!(p.sequence(dup).unwrap().name, "Sequence 1 Copy");
        assert_eq!(p.sequence(dup).unwrap().items().count(), 2);
        assert_valid(&p);
        // Nest the copy somewhere: now it can't be removed.
        let r = p.nest_items(seq, &[ids[0]], "N").unwrap();
        assert!(p.remove_sequence(r.sequence).is_err());
        p.set_active_sequence(dup).unwrap();
        p.remove_sequence(dup).unwrap();
        assert_eq!(p.active_sequence, Some(seq));
        assert!(p.set_marks(seq, Some(secs(3.0)), Some(secs(1.0))).is_err());
        p.mark_item(seq, r.items[0]).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!((s.mark_in, s.mark_out), (Some(secs(0.0)), Some(secs(4.0))));
        assert_valid(&p);
    }
}
