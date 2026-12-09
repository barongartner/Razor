//! Scene edit detection: split a clip at the shot changes analysis found in its file (scene cut
//! times are source time), so a rendered video comes back apart into its shots. Works at any
//! speed and through time remapping.

use super::common::*;
use super::speed::local_times_for_source;
use crate::ids::*;
use crate::media::Label;
use crate::project::Project;
use crate::sequence::MarkerKind;
use crate::time::Time;
use crate::EditResult;

impl Project {
    /// Timeline times, on frames and strictly inside the clip, where these source times play.
    pub fn scene_cut_times(&self, seq: SequenceId, item: ItemId, cuts: &[Time]) -> EditResult<Vec<Time>> {
        let s = self.seq(seq)?;
        let rate = s.settings.rate;
        let it = s.item(item).ok_or_else(|| not_found(item))?;
        if it.source_in().is_none() {
            return Err(invalid("only clips from a file or sequence have scenes"));
        }
        let mut out = Vec::new();
        for c in cuts {
            for l in local_times_for_source(it, *c) {
                let t = (it.start + l).round_frame(rate);
                if t > it.start && t < it.end() {
                    out.push(t);
                }
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Split a clip at every scene cut (source times), with its linked clips when `linked`.
    /// Returns the new pieces' ids.
    pub fn split_at_source_times(&mut self, seq: SequenceId, item: ItemId, cuts: &[Time], linked: bool) -> EditResult<Vec<ItemId>> {
        let times = self.scene_cut_times(seq, item, cuts)?;
        if self.seq(seq)?.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(crate::EditError::Locked);
        }
        let mut family = if linked { self.expand_linked(seq, &[item]) } else { vec![item] };
        let mut out = Vec::new();
        for t in times {
            let new = self.split_items(seq, &family, t)?;
            family.extend(&new);
            out.extend(new);
        }
        Ok(out)
    }

    /// Put a sequence marker on every scene cut inside the clip (to look over before splitting).
    pub fn mark_scene_cuts(&mut self, seq: SequenceId, item: ItemId, cuts: &[Time]) -> EditResult<Vec<crate::ids::MarkerId>> {
        let times = self.scene_cut_times(seq, item, cuts)?;
        times.into_iter().map(|t| self.add_marker(seq, t, "Scene", MarkerKind::Standard, Label::Cyan)).collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::*;

    #[test]
    fn splits_at_shots_through_speed() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let ids = p.add_clip(seq, m, Some(TimeRange::new(secs(2.0), secs(14.0))), secs(1.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        // Shots change at 1 s (before the clip), 4 s, 9.5 s and 16 s (after it).
        let cuts = [secs(1.0), secs(4.0), secs(9.5), secs(16.0)];
        assert_eq!(p.scene_cut_times(seq, ids[0], &cuts).unwrap(), vec![secs(3.0), secs(8.5)]);
        let new = p.split_at_source_times(seq, ids[0], &cuts, true).unwrap();
        assert_eq!(new.len(), 4);
        assert_eq!(layout(&p, seq, v[0]), vec![(1.0, 2.0), (3.0, 5.5), (8.5, 4.5)]);
        assert_eq!(layout(&p, seq, a[0]), layout(&p, seq, v[0]));
        // Each piece starts on its shot.
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.video_tracks[0].items[1].source_in(), Some(secs(4.0)));
        assert_eq!(s.video_tracks[0].items[2].source_in(), Some(secs(9.5)));
        assert_valid(&p);

        // At 2x the same shots land at half the distance.
        let (mut p, seq, m) = project();
        let (v, _) = tracks(&p, seq);
        let id = p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(12.0))), Time::ZERO, Some(v[0]), None, PlaceMode::Overwrite).unwrap()[0];
        p.set_speed(seq, id, 2.0, false, true).unwrap();
        assert_eq!(p.scene_cut_times(seq, id, &[secs(4.0), secs(9.0)]).unwrap(), vec![secs(2.0), secs(4.5)]);
        let marks = p.mark_scene_cuts(seq, id, &[secs(4.0)]).unwrap();
        assert_eq!(p.sequence(seq).unwrap().markers.iter().find(|k| k.id == marks[0]).unwrap().time, secs(2.0));
    }
}
