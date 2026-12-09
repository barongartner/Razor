//! Things made in the bin rather than imported: new sequences (File > New > Sequence) and
//! adjustment layers (File > New > Adjustment Layer), plus dropping either onto a timeline.
//!
//! An adjustment layer in the bin is a definition (name and length). Each drop onto a track
//! makes an `ItemKind::Adjustment` item of that length; effects go on the timeline item, so
//! every use can carry its own look, as in Premiere.

use super::common::{invalid, not_found};
use crate::ids::*;
use crate::project::Project;
use super::MIN_DURATION;
use crate::time::{Time, TimeRange};
use crate::EditResult;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdjustmentLayerDef {
    pub id: BinItemId,
    pub name: String,
    /// Length of each use dropped on a track.
    pub duration: Time,
}

/// Default length of a new adjustment layer (Premiere uses the sequence length; five seconds
/// is easier to place and trims out to anything).
pub const ADJUSTMENT_LAYER_LENGTH: Time = Time(705_600_000 * 5);

impl Project {
    /// The first free "<base> N" name among the sequences.
    pub fn next_sequence_name(&self, base: &str) -> String {
        (1..).map(|n| format!("{base} {n}")).find(|n| !self.sequences.iter().any(|s| &s.name == n)).unwrap()
    }

    /// File > New > Sequence: an empty sequence (V1 V2 A1 A2) with the settings of `like`
    /// (the sequence being edited) or the project default. Named "Sequence N" when `name` is
    /// None.
    pub fn new_sequence(&mut self, name: Option<&str>, like: Option<SequenceId>) -> EditResult<SequenceId> {
        let settings = match like {
            Some(l) => self.seq(l)?.settings.clone(),
            None => self.settings.default_sequence.clone(),
        };
        let name = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => n.to_string(),
            None => self.next_sequence_name("Sequence"),
        };
        Ok(self.add_sequence(name, settings))
    }

    pub fn adjustment_layer_def(&self, id: BinItemId) -> Option<&AdjustmentLayerDef> {
        self.adjustment_layers.iter().find(|a| a.id == id)
    }

    /// File > New > Adjustment Layer: a new adjustment layer in the bin.
    pub fn new_adjustment_layer(&mut self, name: Option<&str>, duration: Time) -> EditResult<BinItemId> {
        if duration < MIN_DURATION {
            return Err(invalid("an adjustment layer needs a length"));
        }
        let name = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => n.to_string(),
            None if self.adjustment_layers.is_empty() => "Adjustment Layer".to_string(),
            None => (2..).map(|n| format!("Adjustment Layer {n}")).find(|n| !self.adjustment_layers.iter().any(|a| &a.name == n)).unwrap(),
        };
        let id = self.alloc();
        self.adjustment_layers.push(AdjustmentLayerDef { id, name, duration });
        Ok(id)
    }

    pub fn rename_adjustment_layer(&mut self, id: BinItemId, name: &str) -> EditResult<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid("a name can't be empty"));
        }
        let a = self.adjustment_layers.iter_mut().find(|a| a.id == id).ok_or_else(|| not_found(id))?;
        a.name = name.to_string();
        Ok(())
    }

    /// Take an adjustment layer out of the bin. Uses already on timelines stay.
    pub fn remove_adjustment_layer(&mut self, id: BinItemId) -> EditResult<()> {
        let n = self.adjustment_layers.len();
        self.adjustment_layers.retain(|a| a.id != id);
        if self.adjustment_layers.len() == n {
            return Err(not_found(id));
        }
        Ok(())
    }

    /// Drop a bin adjustment layer onto a video track at `at` (overwrites what's there).
    pub fn place_adjustment_layer(&mut self, seq: SequenceId, def: BinItemId, track: TrackId, at: Time) -> EditResult<ItemId> {
        let d = self.adjustment_layer_def(def).cloned().ok_or_else(|| not_found(def))?;
        let rate = self.seq(seq)?.settings.rate;
        let id = self.add_adjustment_layer(seq, track, at.round_frame(rate), d.duration.round_frame(rate))?;
        self.seq_mut(seq)?.item_mut(id).unwrap().name = d.name;
        Ok(id)
    }

    /// Drop a sequence from the bin onto a timeline: a nested clip of all of it, picture on
    /// `video` and sound on `audio` (each when the sequence has that and a track is given).
    pub fn place_sequence(&mut self, seq: SequenceId, inner: SequenceId, video: Option<TrackId>, audio: Option<TrackId>, at: Time, mode: super::PlaceMode) -> EditResult<Vec<ItemId>> {
        if inner == seq || self.contains_sequence(inner, seq) {
            return Err(invalid("a sequence can't be put inside itself"));
        }
        let rate = self.seq(seq)?.settings.rate;
        let len = self.seq(inner)?.duration();
        let (v, a) = self.make_nested_clip(inner, Some(TimeRange::new(Time::ZERO, len)), at.round_frame(rate), video.is_some(), audio.is_some())?;
        let mut parts = Vec::new();
        if let (Some(v), Some(t)) = (v, video) {
            parts.push((t, v));
        }
        if let (Some(a), Some(t)) = (a, audio) {
            parts.push((t, a));
        }
        if parts.is_empty() {
            return Err(invalid("that sequence is empty"));
        }
        self.place_items(seq, parts, mode)
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::*;

    #[test]
    fn new_sequences_get_free_names_and_the_current_settings() {
        let (mut p, seq, _) = project();
        let a = p.new_sequence(None, Some(seq)).unwrap();
        let b = p.new_sequence(None, Some(seq)).unwrap();
        assert_eq!(p.sequence(a).unwrap().name, "Sequence 2");
        assert_eq!(p.sequence(b).unwrap().name, "Sequence 3");
        assert_eq!(p.sequence(a).unwrap().settings, p.sequence(seq).unwrap().settings);
        assert_valid(&p);
    }

    #[test]
    fn adjustment_layers_drop_from_the_bin() {
        let (mut p, seq, _) = project();
        let def = p.new_adjustment_layer(None, secs(5.0)).unwrap();
        let (v, _) = tracks(&p, seq);
        let id = p.place_adjustment_layer(seq, def, v[1], secs(2.0)).unwrap();
        let it = p.sequence(seq).unwrap().item(id).unwrap();
        assert!(matches!(it.kind, ItemKind::Adjustment));
        assert_eq!((it.start, it.duration, it.name.as_str()), (secs(2.0), secs(5.0), "Adjustment Layer"));
        // A second one gets its own name; removing from the bin leaves timeline uses.
        let d2 = p.new_adjustment_layer(None, secs(5.0)).unwrap();
        assert_eq!(p.adjustment_layer_def(d2).unwrap().name, "Adjustment Layer 2");
        p.remove_adjustment_layer(def).unwrap();
        assert!(p.sequence(seq).unwrap().item(id).is_some());
        assert_valid(&p);
    }

    #[test]
    fn sequences_drop_as_nested_clips_but_not_into_themselves() {
        let (mut p, seq, m) = project();
        let inner = p.new_sequence(None, Some(seq)).unwrap();
        let (iv, ia) = tracks(&p, inner);
        p.add_clip(inner, m, None, Time::ZERO, Some(iv[0]), Some(ia[0]), PlaceMode::Overwrite).unwrap();
        let (v, a) = tracks(&p, seq);
        let ids = p.place_sequence(seq, inner, Some(v[0]), Some(a[0]), secs(1.0), PlaceMode::Overwrite).unwrap();
        assert_eq!(ids.len(), 2);
        let it = p.sequence(seq).unwrap().item(ids[0]).unwrap();
        assert!(matches!(it.kind, ItemKind::Nested { sequence, .. } if sequence == inner));
        assert_eq!(it.duration, secs(20.0));
        assert!(p.place_sequence(inner, inner, Some(iv[1]), None, Time::ZERO, PlaceMode::Overwrite).is_err());
        assert!(p.place_sequence(inner, seq, Some(iv[1]), None, Time::ZERO, PlaceMode::Overwrite).is_err());
        assert_valid(&p);
    }
}
