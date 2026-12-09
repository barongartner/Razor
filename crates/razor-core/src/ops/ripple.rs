//! Ripple trims that keep a cut in sync: the clip, its linked partners and the captions and
//! markers after the edit all move together, and a caption across the trimmed edge is trimmed
//! with the picture.

use super::common::*;
use super::timeline::{Edge, TrimMode};
use crate::ids::*;
use crate::project::Project;
use crate::time::{Time, TimeRange};
use crate::EditResult;

impl Project {
    /// Ripple-trim `items[0]` at `edge` by `delta` (positive = later) and every other item in
    /// `items` (its linked partners) by the same amount, whatever their own edges: an L or J cut
    /// keeps its offset, and everything after the edit moves by the same amount on every track
    /// that holds one of them. Sequence markers and captions after the edit move with the
    /// picture, and captions are trimmed the way the clip was: shortening a clip cuts the same
    /// span out of a cue across it (a cue that ended with the old shot ends with the new one),
    /// lengthening it moves later cues on. Returns the delta applied to the first item.
    pub fn ripple_trim_linked(&mut self, seq: SequenceId, items: &[ItemId], edge: Edge, delta: Time) -> EditResult<Time> {
        let Some(&main) = items.first() else { return Ok(Time::ZERO) };
        let (old_start, old_end) = {
            let it = self.seq(seq)?.item(main).ok_or_else(|| not_found(main))?;
            (it.start, it.end())
        };
        let d = self.trim(seq, main, edge, delta, TrimMode::Ripple)?;
        if d == Time::ZERO {
            return Ok(d);
        }
        for id in &items[1..] {
            self.trim(seq, *id, edge, d, TrimMode::Ripple)?;
        }
        let s = self.seq_mut(seq)?;
        match edge {
            // Tail shorter: the clip's last -d of picture is gone, so is that span of captions.
            Edge::Tail if d < Time::ZERO => trim_extras(s, TimeRange::new(old_end + d, old_end)),
            Edge::Tail => shift_extras(s, old_end, d),
            // Head later: the clip's first d of picture is gone and the rest moves back.
            Edge::Head if d > Time::ZERO => trim_extras(s, TimeRange::new(old_start, old_start + d)),
            Edge::Head => shift_extras(s, old_start, -d),
        }
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    use crate::ops::PlaceMode;
    use crate::sequence::MarkerKind;

    /// Place the source range `src` (seconds) at `at` on V1 and A1 as separate items; returns
    /// (video, audio). `a_at` and `a_src` let the sound start elsewhere (an L or J cut).
    fn clip(p: &mut Project, seq: SequenceId, m: MediaId, at: f64, src: (f64, f64), a_at: f64, a_src: (f64, f64)) -> (ItemId, ItemId) {
        let (vt, at_) = tracks(p, seq);
        let (v, _) = p.make_clip(m, Some(TimeRange::new(secs(src.0), secs(src.1))), secs(at), true, false).unwrap();
        let (_, a) = p.make_clip(m, Some(TimeRange::new(secs(a_src.0), secs(a_src.1))), secs(a_at), false, true).unwrap();
        let vi = p.place_item(seq, vt[0], v.unwrap(), PlaceMode::Overwrite).unwrap();
        let ai = p.place_item(seq, at_[0], a.into_iter().next().unwrap(), PlaceMode::Overwrite).unwrap();
        p.link_items(seq, &[vi, ai]).unwrap();
        (vi, ai)
    }

    #[test]
    fn ripple_keeps_an_l_cut_and_its_captions_in_sync() {
        let (mut p, seq, m) = project();
        // a: picture 0..6, its sound runs on to 6.5 (an L cut); b: picture 6..12, sound 6.5..12.
        let (a, aa) = clip(&mut p, seq, m, 0.0, (2.0, 8.0), 0.0, (2.0, 8.5));
        let (b, ba) = clip(&mut p, seq, m, 6.0, (10.0, 16.0), 6.5, (10.5, 16.0));
        let ct = p.add_caption_track(seq, "caps", "en").unwrap();
        p.add_cue(seq, ct, secs(8.0), secs(9.0), "after").unwrap();
        let d = p.ripple_trim_linked(seq, &[a, aa], Edge::Tail, secs(-1.0)).unwrap();
        assert_eq!(d, secs(-1.0));
        let s = p.seq(seq).unwrap();
        assert_eq!(s.item(a).unwrap().end(), secs(5.0));
        assert_eq!(s.item(b).unwrap().start, secs(5.0));
        assert_eq!(s.item(aa).unwrap().end(), secs(5.5));
        assert_eq!(s.item(ba).unwrap().start, secs(5.5));
        // b's picture and sound still line up with their media.
        let (vb, ab) = (s.item(b).unwrap(), s.item(ba).unwrap());
        assert_eq!(vb.start - vb.source_in().unwrap(), ab.start - ab.source_in().unwrap());
        assert_eq!(s.captions[0].cues[0].start, secs(7.0));

        // Head ripple on b, whose sound starts later than its picture (a J cut the other way).
        let d = p.ripple_trim_linked(seq, &[b, ba], Edge::Head, secs(0.5)).unwrap();
        assert_eq!(d, secs(0.5));
        let s = p.seq(seq).unwrap();
        let (vb, ab) = (s.item(b).unwrap(), s.item(ba).unwrap());
        assert_eq!(vb.start - vb.source_in().unwrap(), ab.start - ab.source_in().unwrap());
        assert_valid(&p);
    }

    #[test]
    fn ripple_trims_captions_across_the_edit_like_the_clip() {
        let (mut p, seq, m) = project();
        let (a, aa) = clip(&mut p, seq, m, 0.0, (2.0, 8.0), 0.0, (2.0, 8.0));
        let (b, ba) = clip(&mut p, seq, m, 6.0, (10.0, 16.0), 6.0, (10.0, 16.0));
        // One cue ends with shot a, one sits inside shot b, and (on a second track) one runs
        // across the cut.
        let c1 = p.add_caption_track(seq, "caps", "en").unwrap();
        let c2 = p.add_caption_track(seq, "names", "en").unwrap();
        p.add_cue(seq, c1, secs(4.0), secs(6.0), "end of a").unwrap();
        p.add_cue(seq, c1, secs(8.0), secs(9.0), "in b").unwrap();
        p.add_cue(seq, c2, secs(5.5), secs(6.5), "across").unwrap();
        p.add_marker(seq, secs(5.5), "inside the trim", MarkerKind::default(), Default::default()).unwrap();
        let cues = |p: &Project, i: usize| -> Vec<(Time, Time)> { p.seq(seq).unwrap().captions[i].cues.iter().map(|q| (q.start, q.end)).collect() };

        // Shorten a by 1 s: the cue that ended with a now ends with it at 5 s, not over b.
        assert_eq!(p.ripple_trim_linked(seq, &[a, aa], Edge::Tail, secs(-1.0)).unwrap(), secs(-1.0));
        assert_eq!(p.seq(seq).unwrap().item(b).unwrap().start, secs(5.0));
        assert_eq!(cues(&p, 0), vec![(secs(4.0), secs(5.0)), (secs(7.0), secs(8.0))]);
        assert_eq!(cues(&p, 1), vec![(secs(5.0), secs(5.5))]);
        assert_eq!(p.seq(seq).unwrap().markers[0].time, secs(5.0));

        // Head trim on b (now 5..11) by 1 s: the first second of b and its captions go.
        assert_eq!(p.ripple_trim_linked(seq, &[b, ba], Edge::Head, secs(1.0)).unwrap(), secs(1.0));
        assert_eq!(cues(&p, 0), vec![(secs(4.0), secs(5.0)), (secs(6.0), secs(7.0))]);
        assert!(cues(&p, 1).is_empty());

        // Lengthen b's head back by 1 s: later cues move on, the one ending at the cut stays.
        assert_eq!(p.ripple_trim_linked(seq, &[b, ba], Edge::Head, secs(-1.0)).unwrap(), secs(-1.0));
        assert_eq!(cues(&p, 0), vec![(secs(4.0), secs(5.0)), (secs(7.0), secs(8.0))]);
        assert_valid(&p);
    }
}
