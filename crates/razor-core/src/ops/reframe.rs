//! Auto Reframe: store a computed camera path on an item's transform, and copy a sequence onto
//! a new canvas (Auto Reframe Sequence). The path itself is worked out by `razor-reframe`;
//! these ops only write it into the model, so a reframe undoes like any other edit.
//!
//! How the keys are read (the renderer's `razor.transform` contract, with `fit = fill`, anchor
//! at the center, rotation 0): media of upright size (sw, sh) is scaled by
//! `max(cw / sw, ch / sh) * scale / 100` to cover a (cw, ch) canvas, and `position` is where the
//! item's center lands in normalized canvas coordinates. A reframe that wants source point
//! (u, v) (normalized, 0..1) in the middle of the canvas writes
//! `position = (0.5 + (0.5 - u) * W / cw, 0.5 + (0.5 - v) * H / ch)`, W and H being the scaled
//! media size in canvas pixels.

use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::Time;
use crate::value::{Keyframe, Param, Value};
use crate::{EditError, EditResult};
use std::collections::HashMap;

fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

/// Sort, clamp to the item and drop keys at the same time (the last one wins).
fn clean_keys(mut keys: Vec<Keyframe>, duration: Time) -> Vec<Keyframe> {
    for k in &mut keys {
        k.t = k.t.clamp(Time::ZERO, duration);
    }
    keys.sort_by_key(|k| k.t);
    let mut out: Vec<Keyframe> = Vec::with_capacity(keys.len());
    for k in keys {
        match out.last_mut() {
            Some(l) if l.t == k.t => *l = k,
            _ => out.push(k),
        }
    }
    out
}

/// A param holding `keys`, or a static value when there are fewer than two of them.
fn keyed_param(keys: Vec<Keyframe>, fallback: Value) -> Param {
    match keys.len() {
        0 => Param::new(fallback),
        1 => Param::new(keys[0].v.clone()),
        _ => Param { value: keys[0].v.clone(), keys },
    }
}

impl Project {
    /// Write a reframe onto an item: `fit = fill`, anchor at the center, and the given
    /// `position` keys (Vec2, normalized canvas coordinates) and `scale` keys (Float, percent),
    /// both in item-local time. Replaces any position or scale animation the item had. Fewer
    /// than two keys make the param static (no keys: centered, 100%). Rotation, crop, flips and
    /// opacity are left alone. Adds the intrinsic transform if the item has none.
    pub fn set_reframe_keys(&mut self, seq: SequenceId, item: ItemId, position: Vec<Keyframe>, scale: Vec<Keyframe>) -> EditResult<()> {
        for k in &position {
            if !matches!(k.v, Value::Vec2(_)) {
                return Err(EditError::Invalid("reframe position keys must be Vec2".into()));
            }
        }
        for k in &scale {
            if !matches!(k.v, Value::Float(_)) {
                return Err(EditError::Invalid("reframe scale keys must be Float".into()));
            }
        }
        let scale: Vec<Keyframe> =
            scale.into_iter().map(|k| Keyframe { v: Value::Float(k.v.f().clamp(0.0, 10000.0)), ..k }).collect();
        let fresh = self.new_effect("razor.transform");
        let s = self.seq_mut(seq)?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let it = s.item_mut(item).ok_or_else(|| not_found(item))?;
        match &it.kind {
            ItemKind::Media { stream: Stream::Audio { .. }, .. } => {
                return Err(EditError::Invalid("can't reframe an audio clip".into()));
            }
            ItemKind::Media { .. } | ItemKind::Nested { .. } | ItemKind::Multicam { .. } => {}
            _ => return Err(EditError::Invalid("only video, nested and multicam clips can be reframed".into())),
        }
        let dur = it.duration;
        if it.effect("razor.transform").is_none() {
            let e = fresh.ok_or_else(|| not_found("effect razor.transform"))?;
            it.effects.insert(0, e);
        }
        let tr = it.effect_mut("razor.transform").expect("transform present");
        tr.params.insert("fit".into(), Param::new(Value::Choice("fill".into())));
        tr.params.insert("anchor".into(), Param::new(Value::Vec2([0.5, 0.5])));
        tr.params.insert("position".into(), keyed_param(clean_keys(position, dur), Value::Vec2([0.5, 0.5])));
        tr.params.insert("scale".into(), keyed_param(clean_keys(scale, dur), Value::Float(100.0)));
        Ok(())
    }

    /// Copy a sequence onto a new canvas (Auto Reframe Sequence makes the copy, then reframes
    /// every clip in it). Everything gets fresh ids; links and groups stay linked and grouped
    /// within the copy. Returns the new sequence and an (old item, new item) map.
    pub fn copy_sequence_for_reframe(
        &mut self,
        seq: SequenceId,
        name: impl Into<String>,
        settings: SequenceSettings,
    ) -> EditResult<(SequenceId, Vec<(ItemId, ItemId)>)> {
        let src = self.seq(seq)?.clone();
        let mut copy = src.clone();
        let ids = self.ids();
        let mut links: HashMap<LinkId, LinkId> = HashMap::new();
        let mut groups: HashMap<GroupId, GroupId> = HashMap::new();
        let mut map = Vec::new();
        copy.id = ids.next();
        copy.name = name.into();
        copy.settings = settings;
        let fresh_effects = |v: &mut Vec<EffectInstance>| {
            for e in v.iter_mut() {
                e.id = ids.next();
            }
        };
        for t in copy.video_tracks.iter_mut().chain(copy.audio_tracks.iter_mut()) {
            t.id = ids.next();
            fresh_effects(&mut t.effects);
            for x in &mut t.transitions {
                x.id = ids.next();
            }
            for it in &mut t.items {
                let old = it.id;
                it.id = ids.next();
                map.push((old, it.id));
                it.link = it.link.map(|l| *links.entry(l).or_insert_with(|| ids.next()));
                it.group = it.group.map(|g| *groups.entry(g).or_insert_with(|| ids.next()));
                fresh_effects(&mut it.effects);
                if let ItemKind::Generator(e) = &mut it.kind {
                    e.id = ids.next();
                }
                for m in &mut it.markers {
                    m.id = ids.next();
                }
            }
        }
        for m in &mut copy.markers {
            m.id = ids.next();
        }
        for c in &mut copy.captions {
            c.id = ids.next();
            for q in &mut c.cues {
                q.id = ids.next();
            }
        }
        fresh_effects(&mut copy.master_effects);
        super::extras::copy_sequence_extras(&src, &mut copy, ids);
        let id = copy.id;
        self.sequences.push(copy);
        Ok((id, map))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::*;
    use crate::ops::PlaceMode;
    use crate::time::TimeRange;
    use crate::value::Interp;

    fn setup() -> (Project, SequenceId, ItemId, ItemId) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let m: MediaId = p.alloc();
        p.media.push(MediaItem {
            id: m,
            path: "wide.mp4".into(),
            name: "wide".into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Video,
                duration: Time::from_secs(10.0),
                video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }),
                audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
                container: "mp4".into(),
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
        let s = p.sequence(seq).unwrap();
        let (v1, a1) = (s.video_tracks[0].id, s.audio_tracks[0].id);
        let ids = p
            .add_clip(seq, m, Some(TimeRange::at(Time::ZERO, Time::from_secs(4.0))), Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite)
            .unwrap();
        (p, seq, ids[0], ids[1])
    }

    fn key(t: f64, v: Value) -> Keyframe {
        Keyframe { t: Time::from_secs(t), v, interp: Interp::Linear }
    }

    #[test]
    fn writes_fill_and_keys() {
        let (mut p, seq, v, a) = setup();
        let pos = vec![key(0.0, Value::Vec2([1.0, 0.5])), key(2.0, Value::Vec2([0.2, 0.5])), key(9.0, Value::Vec2([0.0, 0.5]))];
        p.set_reframe_keys(seq, v, pos, vec![key(1.0, Value::Float(120.0))]).unwrap();
        let it = p.sequence(seq).unwrap().item(v).unwrap();
        let tr = it.effect("razor.transform").unwrap();
        assert_eq!(tr.param("fit").unwrap().value, Value::Choice("fill".into()));
        let pp = tr.param("position").unwrap();
        assert_eq!(pp.keys.len(), 3);
        // The key past the end was clamped onto the item's last instant.
        assert_eq!(pp.keys[2].t, it.duration);
        assert!((pp.eval(Time::from_secs(1.0)).as_vec2()[0] - 0.6).abs() < 1e-9);
        // A single scale key becomes a static value.
        let sp = tr.param("scale").unwrap();
        assert!(sp.keys.is_empty());
        assert_eq!(sp.value, Value::Float(120.0));
        // Audio can't be reframed, wrong value kinds are refused.
        assert!(p.set_reframe_keys(seq, a, vec![], vec![]).is_err());
        assert!(p.set_reframe_keys(seq, v, vec![key(0.0, Value::Float(1.0))], vec![]).is_err());
    }

    #[test]
    fn copy_gets_fresh_ids_and_keeps_links() {
        let (mut p, seq, v, a) = setup();
        let settings = SequenceSettings { width: 1080, height: 1920, ..p.sequence(seq).unwrap().settings.clone() };
        let (s2, map) = p.copy_sequence_for_reframe(seq, "Sequence 1 (9:16)", settings).unwrap();
        assert_eq!(map.len(), 2);
        let old = p.sequence(seq).unwrap();
        let new = p.sequence(s2).unwrap();
        assert_eq!(new.settings.height, 1920);
        let nv = new.item(map.iter().find(|m| m.0 == v).unwrap().1).unwrap();
        let na = new.item(map.iter().find(|m| m.0 == a).unwrap().1).unwrap();
        assert!(nv.link.is_some());
        assert_eq!(nv.link, na.link);
        assert_ne!(nv.link, old.item(v).unwrap().link);
        assert_ne!(nv.effects[0].id, old.item(v).unwrap().effects[0].id);
        assert_ne!(new.video_tracks[0].id, old.video_tracks[0].id);
        // Editing the copy leaves the original alone.
        p.set_reframe_keys(s2, nv.id, vec![], vec![]).unwrap();
        let orig = p.sequence(seq).unwrap().item(v).unwrap().effect("razor.transform").unwrap();
        assert_eq!(orig.param("fit").unwrap().value, Value::Choice("fit".into()));
    }
}
