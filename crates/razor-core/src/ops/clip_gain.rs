//! Clip gain (Premiere's Audio Gain, Resolve's clip volume in the inspector): a plain
//! `razor.audio.gain` near the head of the clip's stack, before volume keyframes and effects,
//! so Normalize can set it without touching the mix moves made with the volume line.

use super::common::*;
use crate::*;

pub const CLIP_GAIN_EFFECT: &str = "razor.audio.gain";

impl Project {
    /// The clip gain in dB (0 when the clip has none).
    pub fn clip_gain_db(&self, seq: SequenceId, item: ItemId) -> Option<f64> {
        let it = self.sequence(seq)?.item(item)?;
        Some(it.effect(CLIP_GAIN_EFFECT).and_then(|e| e.params.get("gain")).and_then(|p| p.value.as_f64()).unwrap_or(0.0))
    }

    /// Set each clip's gain (dB, clamped to the parameter's -96..24). The gain effect goes
    /// right after the channel mapping (or first). Returns how many clips changed.
    pub fn set_clip_gain(&mut self, seq: SequenceId, gains: &[(ItemId, f64)]) -> EditResult<usize> {
        for (id, db) in gains {
            let s = self.seq(seq)?;
            let it = s.item(*id).ok_or_else(|| not_found(*id))?;
            if s.track_of(*id).map(|t| t.kind != TrackKind::Audio).unwrap_or(true) {
                return Err(EditError::Invalid(format!("{} is not on an audio track", it.name)));
            }
            if !db.is_finite() {
                return Err(EditError::Invalid("gain must be a number".into()));
            }
            let have = it.effect(CLIP_GAIN_EFFECT).map(|e| e.id);
            let at = usize::from(it.effects.first().map(|e| e.kind == crate::ops::CHANNELS_EFFECT).unwrap_or(false));
            let e = match have {
                Some(e) => e,
                None => self.add_effect(seq, *id, CLIP_GAIN_EFFECT, Some(at))?,
            };
            let v = (db.clamp(-96.0, 24.0) * 100.0).round() / 100.0;
            self.set_param_full(seq, *id, e, "gain", Param::new(Value::Float(v)))?;
        }
        Ok(gains.len())
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::*;

    #[test]
    fn clip_gain_sits_before_volume_and_replaces() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let ids = p.add_clip(seq, m, None, Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let snd = ids[1];
        assert_eq!(p.clip_gain_db(seq, snd), Some(0.0));
        let mut h = History::default();
        h.apply("Normalize", &mut p, |p| p.set_clip_gain(seq, &[(snd, 6.234)])).unwrap();
        assert_eq!(p.clip_gain_db(seq, snd), Some(6.23));
        let it = p.sequence(seq).unwrap().item(snd).unwrap();
        assert_eq!(it.effects[0].kind, "razor.audio.gain");
        p.set_audio_channels(seq, &[snd], "left").unwrap();
        p.set_clip_gain(seq, &[(snd, 40.0)]).unwrap();
        assert_eq!(p.clip_gain_db(seq, snd), Some(24.0), "clamped");
        assert_eq!(p.sequence(seq).unwrap().item(snd).unwrap().effects.iter().filter(|e| e.kind == "razor.audio.gain").count(), 1);
        assert!(p.set_clip_gain(seq, &[(ids[0], 1.0)]).is_err(), "picture has no clip gain");
        assert_valid(&p);
        // The first step undoes as a whole (the later ones ran outside History).
        assert!(h.undo(&mut p));
        assert_eq!(p.clip_gain_db(seq, snd), Some(0.0));
    }
}
