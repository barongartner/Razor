//! Clip > Scale to Frame Size and Set to Frame Size (Premiere's names) for media whose picture
//! size differs from the sequence's.
//!
//! - Scale to Frame Size is a switch on `razor.transform`'s `fit`: on sizes the picture to the
//!   frame before scale applies (`fit`), off shows it at its native pixel size (`none`).
//! - Set to Frame Size keeps native size (`fit` = `none`) and sets the Scale parameter to the
//!   percentage that fits the whole picture in the frame, so it stays a plain, keyframable
//!   number (a 4K clip in an HD sequence gets 50%).

use super::common::*;
use crate::*;

impl Project {
    /// Picture size of a media item on the timeline, upright, in square pixels. None for
    /// items without their own picture (titles, generators, sound).
    pub fn item_picture_size(&self, seq: SequenceId, item: ItemId) -> Option<(u32, u32)> {
        let it = self.sequence(seq)?.item(item)?;
        match &it.kind {
            ItemKind::Media { media, stream: Stream::Video, .. } => self.media(*media)?.info.display_size(),
            _ => None,
        }
    }

    /// True when `item`'s picture is a different size from the sequence frame.
    pub fn item_differs_from_frame(&self, seq: SequenceId, item: ItemId) -> bool {
        let Some(s) = self.sequence(seq) else { return false };
        self.item_picture_size(seq, item).map(|wh| wh != (s.settings.width, s.settings.height)).unwrap_or(false)
    }

    /// Scale to Frame Size on (`fit`) or off (native size). Items without a picture are
    /// skipped; returns how many changed.
    pub fn scale_to_frame_size(&mut self, seq: SequenceId, items: &[ItemId], on: bool) -> EditResult<usize> {
        let fit = if on { "fit" } else { "none" };
        let mut n = 0;
        for id in items {
            if self.item_picture_size(seq, *id).is_none() {
                continue;
            }
            let xf = self.transform_of(seq, *id)?;
            self.set_param(seq, *id, xf, "fit", Value::Choice(fit.into()), None)?;
            n += 1;
        }
        if n == 0 {
            return Err(EditError::Invalid("no selected clip has a picture to scale".into()));
        }
        Ok(n)
    }

    /// Set to Frame Size: native size, with Scale set so the whole picture fits the frame.
    /// Returns the scale (percent) given to each changed item.
    pub fn set_to_frame_size(&mut self, seq: SequenceId, items: &[ItemId]) -> EditResult<Vec<(ItemId, f64)>> {
        let (fw, fh) = {
            let s = self.seq(seq)?;
            (s.settings.width as f64, s.settings.height as f64)
        };
        let mut out = Vec::new();
        for id in items {
            let Some((w, h)) = self.item_picture_size(seq, *id) else { continue };
            if w == 0 || h == 0 {
                continue;
            }
            let pct = ((fw / w as f64).min(fh / h as f64) * 100.0 * 1000.0).round() / 1000.0;
            let xf = self.transform_of(seq, *id)?;
            self.set_param(seq, *id, xf, "fit", Value::Choice("none".into()), None)?;
            // A plain value: keyframes on Scale would override it, so the new size replaces them.
            let it = self.seq_mut(seq)?.item_mut(*id).ok_or_else(|| not_found(*id))?;
            let e = it.effect_by_id_mut(xf).ok_or_else(|| not_found(xf))?;
            e.params.insert("scale".into(), Param::new(Value::Float(pct)));
            for k in ["scale_x", "scale_y"] {
                e.params.insert(k.into(), Param::new(Value::Float(100.0)));
            }
            out.push((*id, pct));
        }
        if out.is_empty() {
            return Err(EditError::Invalid("no selected clip has a picture to size".into()));
        }
        Ok(out)
    }

    /// The item's `razor.transform`, added when missing.
    fn transform_of(&mut self, seq: SequenceId, item: ItemId) -> EditResult<EffectId> {
        let have = self.seq(seq)?.item(item).ok_or_else(|| not_found(item))?.effect("razor.transform").map(|e| e.id);
        match have {
            Some(id) => Ok(id),
            None => self.add_effect(seq, item, "razor.transform", Some(0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::*;

    /// A 1920x1080 clip in a 1080x1920 sequence. Returns (project, seq, video item).
    fn setup() -> (Project, SequenceId, ItemId) {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let ids = p.add_clip(seq, m, None, Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        (p, seq, ids[0])
    }

    fn fit(p: &Project, seq: SequenceId, id: ItemId) -> String {
        match &p.sequence(seq).unwrap().item(id).unwrap().effect("razor.transform").unwrap().params["fit"].value {
            Value::Choice(s) => s.clone(),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn set_to_frame_size_fits_the_picture_at_native_size() {
        let (mut p, seq, id) = setup();
        assert!(p.item_differs_from_frame(seq, id));
        let mut h = History::default();
        let r = h.apply("Set to Frame Size", &mut p, |p| p.set_to_frame_size(seq, &[id])).unwrap();
        assert_eq!(r, vec![(id, 56.25)], "1920 wide into 1080 wide");
        assert_valid(&p);
        assert_eq!(fit(&p, seq, id), "none");
        let e = p.sequence(seq).unwrap().item(id).unwrap().effect("razor.transform").unwrap();
        assert_eq!(e.params["scale"].value, Value::Float(56.25));
        assert!(h.undo(&mut p));
        assert_eq!(fit(&p, seq, id), "fit");
        assert_eq!(p.sequence(seq).unwrap().item(id).unwrap().effect("razor.transform").unwrap().params["scale"].value, Value::Float(100.0));
    }

    #[test]
    fn scale_to_frame_size_switches_fit() {
        let (mut p, seq, id) = setup();
        assert_eq!(p.scale_to_frame_size(seq, &[id], false).unwrap(), 1);
        assert_eq!(fit(&p, seq, id), "none");
        p.scale_to_frame_size(seq, &[id], true).unwrap();
        assert_eq!(fit(&p, seq, id), "fit");
        assert_valid(&p);
        // Sound only: nothing to scale.
        let snd = p.sequence(seq).unwrap().audio_tracks[0].items[0].id;
        assert!(p.scale_to_frame_size(seq, &[snd], true).is_err());
        assert!(!p.item_differs_from_frame(seq, snd));
    }
}
