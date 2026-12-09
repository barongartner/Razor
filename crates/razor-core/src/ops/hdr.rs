//! Color management ops: the per-clip HDR override and the sequence's tone mapping settings.
//! The math that uses them is `razor-colorspace`.

use super::common::*;
use crate::color_mgmt::*;
use crate::ids::*;
use crate::project::Project;
use crate::EditResult;

impl Project {
    /// Color overrides for a media item (defaults when it has none).
    pub fn media_color(&self, media: MediaId) -> MediaColor {
        self.settings.media_color.get(&media).cloned().unwrap_or_default()
    }

    /// How these clips come into SDR when they're HDR. `Auto` follows the sequence.
    pub fn set_media_hdr_mode(&mut self, ids: &[MediaId], mode: HdrMode) -> EditResult<()> {
        for id in ids {
            if self.media(*id).is_none() {
                return Err(not_found(id));
            }
        }
        for id in ids {
            let mut c = self.media_color(*id);
            c.hdr_mode = mode;
            if c.is_default() {
                self.settings.media_color.remove(id);
            } else {
                self.settings.media_color.insert(*id, c);
            }
        }
        Ok(())
    }

    /// Tone mapper, HDR exposure and reference white for a sequence.
    pub fn set_sequence_color(&mut self, seq: SequenceId, color: SequenceColor) -> EditResult<()> {
        if !color.hdr_exposure.is_finite() || color.hdr_exposure.abs() > 8.0 {
            return Err(invalid("HDR exposure must be within 8 stops"));
        }
        if !color.hdr_reference_white.is_finite() || !(50.0..=1000.0).contains(&color.hdr_reference_white) {
            return Err(invalid("HDR reference white must be 50 to 1000 nits"));
        }
        self.seq_mut(seq)?.settings.color = color;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    #[test]
    fn hdr_mode_round_trip() {
        let (mut p, seq, m) = project();
        assert_eq!(p.media_color(m).hdr_mode, HdrMode::Auto);
        p.set_media_hdr_mode(&[m], HdrMode::Clip).unwrap();
        assert_eq!(p.media_color(m).hdr_mode, HdrMode::Clip);
        assert!(p.set_media_hdr_mode(&[MediaId(9999)], HdrMode::Clip).is_err());

        let color = SequenceColor { tone_mapper: ToneMapper::Hable, hdr_exposure: 0.5, ..Default::default() };
        p.set_sequence_color(seq, color.clone()).unwrap();
        assert!(p.set_sequence_color(seq, SequenceColor { hdr_reference_white: 0.0, ..Default::default() }).is_err());

        let json = serde_json::to_string(&p).unwrap();
        let back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(back.media_color(m).hdr_mode, HdrMode::Clip);
        assert_eq!(back.sequence(seq).unwrap().settings.color, color);
        assert!(back.validate().is_ok());

        // Back to Auto drops the entry, so untouched projects stay byte-identical.
        p.set_media_hdr_mode(&[m], HdrMode::Auto).unwrap();
        assert!(p.settings.media_color.is_empty());
        assert!(!serde_json::to_string(&p.settings).unwrap().contains("media_color"));
    }

    #[test]
    fn old_files_load_with_defaults() {
        let (p, seq, _) = project();
        let mut v: serde_json::Value = serde_json::to_value(&p).unwrap();
        for s in v["sequences"].as_array_mut().unwrap() {
            s["settings"].as_object_mut().unwrap().remove("color");
        }
        let back: Project = serde_json::from_value(v).unwrap();
        assert_eq!(back.sequence(seq).unwrap().settings.color, SequenceColor::default());
        assert_eq!(back.sequence(seq).unwrap().settings.color.hdr_reference_white, 203.0);
    }
}
