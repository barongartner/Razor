//! Audio edits: volume keyframes from auto-ducking, master volume (normalize), and effects on
//! track and master buses (the mixer page). Owned by the audio agent.

use crate::ids::*;
use crate::project::Project;
use crate::registry::{self, EffectKind};
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::value::{Interp, Param, Value};
use crate::{EditError, EditResult};

/// A track's effect rack or the sequence master bus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Bus {
    Track(TrackId),
    Master,
}

fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

impl Project {
    fn bus_effects(&mut self, seq: SequenceId, bus: Bus) -> EditResult<&mut Vec<EffectInstance>> {
        let s = self.seq_mut(seq)?;
        match bus {
            Bus::Master => Ok(&mut s.master_effects),
            Bus::Track(id) => {
                let t = s.track_mut(id).ok_or_else(|| not_found(id))?;
                if t.kind != TrackKind::Audio {
                    return Err(EditError::Invalid("bus effects go on audio tracks".into()));
                }
                if t.locked {
                    return Err(EditError::Locked);
                }
                Ok(&mut t.effects)
            }
        }
    }

    /// Put volume keyframes (item-local time, dB, linear) on an item's `razor.volume` level,
    /// replacing any keys inside `span` (item-local; None = the keys' own first to last).
    /// Adds the volume effect if the item lacks it. This is how auto-duck results land.
    pub fn apply_volume_keys(&mut self, seq: SequenceId, item: ItemId, keys: &[(Time, f64)], span: Option<TimeRange>) -> EditResult<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let fresh = self.new_effect("razor.volume").ok_or_else(|| not_found("razor.volume"))?;
        let s = self.seq_mut(seq)?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let it = s.item_mut(item).ok_or_else(|| not_found(item))?;
        if !matches!(it.kind, ItemKind::Media { stream: Stream::Audio { .. }, .. } | ItemKind::Nested { .. } | ItemKind::Multicam { .. }) {
            return Err(EditError::Invalid("volume keyframes go on audio clips".into()));
        }
        let dur = it.duration;
        if it.effect("razor.volume").is_none() {
            it.effects.insert(0, fresh);
        }
        let e = it.effect_mut("razor.volume").unwrap();
        let p = e.params.entry("level".into()).or_insert_with(|| Param::new(Value::Float(0.0)));
        let lo = span.map(|r| r.start).unwrap_or(keys[0].0).clamp(Time::ZERO, dur);
        let hi = span.map(|r| r.end).unwrap_or(keys[keys.len() - 1].0).clamp(Time::ZERO, dur);
        p.keys.retain(|k| k.t < lo || k.t > hi);
        for &(t, db) in keys {
            p.set_key(t.clamp(Time::ZERO, dur), Value::Float(db.clamp(-96.0, 15.0)), Interp::Linear);
        }
        Ok(())
    }

    /// Master bus volume in dB (normalize applies its gain here).
    pub fn set_master_volume(&mut self, seq: SequenceId, db: f32) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        s.master_volume_db = db.clamp(-96.0, 24.0);
        Ok(())
    }

    /// Track fader and pan (-1 left .. 1 right). None leaves a value as it is.
    pub fn set_track_mix(&mut self, seq: SequenceId, track: TrackId, volume_db: Option<f32>, pan: Option<f32>) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        let t = s.track_mut(track).ok_or_else(|| not_found(track))?;
        if t.kind != TrackKind::Audio {
            return Err(EditError::Invalid("not an audio track".into()));
        }
        if let Some(v) = volume_db {
            t.volume_db = v.clamp(-96.0, 12.0);
        }
        if let Some(p) = pan {
            t.pan = p.clamp(-1.0, 1.0);
        }
        Ok(())
    }

    /// Add an audio effect to a track or the master bus (end of the rack, or at `index`).
    pub fn add_bus_effect(&mut self, seq: SequenceId, bus: Bus, kind: &str, index: Option<usize>) -> EditResult<EffectId> {
        let d = registry::get(kind).ok_or_else(|| not_found(format!("effect {kind}")))?;
        if d.kind != EffectKind::Audio {
            return Err(EditError::Invalid(format!("{kind} is not an audio effect")));
        }
        let e = d.instantiate(self.alloc());
        let id = e.id;
        let list = self.bus_effects(seq, bus)?;
        let i = index.unwrap_or(list.len()).min(list.len());
        list.insert(i, e);
        Ok(id)
    }

    pub fn remove_bus_effect(&mut self, seq: SequenceId, bus: Bus, effect: EffectId) -> EditResult<()> {
        let list = self.bus_effects(seq, bus)?;
        let n = list.len();
        list.retain(|e| e.id != effect);
        if n == list.len() { Err(not_found(effect)) } else { Ok(()) }
    }

    pub fn set_bus_effect_enabled(&mut self, seq: SequenceId, bus: Bus, effect: EffectId, on: bool) -> EditResult<()> {
        let list = self.bus_effects(seq, bus)?;
        list.iter_mut().find(|e| e.id == effect).ok_or_else(|| not_found(effect))?.enabled = on;
        Ok(())
    }

    /// Set a bus effect parameter (static value, or the keyframe at `at` when animated; `at`
    /// is sequence time for bus effects). Numbers are clamped to the descriptor's range.
    pub fn set_bus_param(&mut self, seq: SequenceId, bus: Bus, effect: EffectId, name: &str, value: Value, at: Option<Time>) -> EditResult<()> {
        let list = self.bus_effects(seq, bus)?;
        let e = list.iter_mut().find(|e| e.id == effect).ok_or_else(|| not_found(effect))?;
        let d = registry::get(&e.kind).ok_or_else(|| not_found(&e.kind))?;
        let pd = d.param_desc(name).ok_or_else(|| not_found(format!("{} has no parameter {name}", e.kind)))?;
        let v = match (&pd.default, value) {
            (Value::Float(_), v) => {
                let x = v.as_f64().ok_or_else(|| EditError::Invalid(format!("{name} needs a number")))?;
                Value::Float(if pd.min < pd.max { x.clamp(pd.min, pd.max) } else { x })
            }
            (Value::Bool(_), v) => Value::Bool(v.as_bool()),
            (Value::Choice(_), Value::Choice(s) | Value::Text(s)) => {
                if !pd.choices.contains(&s.as_str()) {
                    return Err(EditError::Invalid(format!("{name} must be one of {:?}", pd.choices)));
                }
                Value::Choice(s)
            }
            (d, v) => return Err(EditError::Invalid(format!("{name}: expected {d:?}-style value, got {v:?}"))),
        };
        let p = e.params.entry(name.to_string()).or_insert_with(|| Param::new(v.clone()));
        p.set(at, v);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::*;

    fn project_with_audio_clip() -> (Project, SequenceId, ItemId, TrackId) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: "song.wav".into(),
            name: "song".into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Audio,
                duration: Time::from_secs(60.0),
                video: None,
                audio: vec![AudioInfo { stream_index: 0, sample_rate: 48000, channels: 2, codec: "pcm".into() }],
                container: "wav".into(),
                creation_time: None,
                timecode: None,
                file_size: 0,
            },
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        });
        let a1 = p.sequence(seq).unwrap().audio_tracks[0].id;
        let ids = p.add_clip(seq, id, None, Time::ZERO, None, Some(a1), crate::ops::PlaceMode::Overwrite).unwrap();
        (p, seq, ids[0], a1)
    }

    #[test]
    fn volume_keys_replace_inside_span() {
        let (mut p, seq, item, _) = project_with_audio_clip();
        let s = |x: f64| Time::from_secs(x);
        p.apply_volume_keys(seq, item, &[(s(1.0), 0.0), (s(1.25), -12.0), (s(5.0), -12.0), (s(5.5), 0.0)], None).unwrap();
        p.apply_volume_keys(seq, item, &[(s(2.0), 0.0), (s(2.5), -18.0)], Some(TimeRange::new(s(2.0), s(5.0)))).unwrap();
        let it = p.sequence(seq).unwrap().item(item).unwrap();
        let keys: Vec<(f64, f64)> = it.effect("razor.volume").unwrap().params["level"].keys.iter().map(|k| (k.t.secs(), k.v.f())).collect();
        assert_eq!(keys, vec![(1.0, 0.0), (1.25, -12.0), (2.0, 0.0), (2.5, -18.0), (5.5, 0.0)]);
    }

    #[test]
    fn bus_effects_and_mix() {
        let (mut p, seq, _, a1) = project_with_audio_clip();
        let e = p.add_bus_effect(seq, Bus::Master, "razor.audio.limiter", None).unwrap();
        p.set_bus_param(seq, Bus::Master, e, "ceiling", Value::Float(-50.0), None).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.master_effects[0].params["ceiling"].value, Value::Float(-24.0));
        assert!(p.add_bus_effect(seq, Bus::Master, "razor.transform", None).is_err());
        let c = p.add_bus_effect(seq, Bus::Track(a1), "razor.audio.compressor", None).unwrap();
        p.set_bus_effect_enabled(seq, Bus::Track(a1), c, false).unwrap();
        p.set_track_mix(seq, a1, Some(-6.0), Some(-0.5)).unwrap();
        p.set_master_volume(seq, 3.5).unwrap();
        let s = p.sequence(seq).unwrap();
        assert!(!s.audio_tracks[0].effects[0].enabled);
        assert_eq!((s.audio_tracks[0].volume_db, s.audio_tracks[0].pan, s.master_volume_db), (-6.0, -0.5, 3.5));
        p.remove_bus_effect(seq, Bus::Track(a1), c).unwrap();
        assert!(p.sequence(seq).unwrap().audio_tracks[0].effects.is_empty());
    }
}
