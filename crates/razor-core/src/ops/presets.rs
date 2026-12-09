//! Effect presets (Premiere's Save Preset, Final Cut's effect presets): an item's effect stack,
//! or some of its effects, saved under a name in the project and applied to other items.
//!
//! A preset belongs to one domain, picture or sound, taken from the track the item sat on.
//! Applying it to an item on the other kind of track is refused. Applied effects get fresh ids.
//! Intrinsic effects (transform, opacity, volume, pan) are never doubled: their values replace
//! the target's own. Keyframes are in item-local time; `KeyframeFit` says how they land on a
//! target of a different length (from the head, from the tail, or stretched to fit).

use super::common::*;
use crate::ids::*;
use crate::project::Project;
use crate::registry::{self, Category, EffectKind};
use crate::sequence::*;
use crate::time::Time;
use crate::validate::Check;
use crate::value::Param;
use crate::{EditError, EditResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetDomain {
    Video,
    Audio,
}

impl PresetDomain {
    fn of_track(kind: TrackKind) -> PresetDomain {
        match kind {
            TrackKind::Video => PresetDomain::Video,
            TrackKind::Audio => PresetDomain::Audio,
        }
    }
    fn effect_kind(self) -> EffectKind {
        match self {
            PresetDomain::Video => EffectKind::Video,
            PresetDomain::Audio => EffectKind::Audio,
        }
    }
}

/// An effect as stored in a preset: everything but an id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresetEffect {
    pub kind: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub params: BTreeMap<String, Param>,
    #[serde(default)]
    pub mask: Option<Mask>,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectPreset {
    pub id: PresetId,
    pub name: String,
    pub domain: PresetDomain,
    pub effects: Vec<PresetEffect>,
    /// Length of the item it was saved from; keyframes are scaled against it.
    pub source_duration: Time,
}

/// Where a preset's keyframes land on an item of a different length.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyframeFit {
    /// Same distance from the item's head (Premiere "Anchor to In Point").
    #[default]
    AnchorIn,
    /// Same distance from the item's tail (Premiere "Anchor to Out Point").
    AnchorOut,
    /// Stretched or squeezed by the length ratio (Premiere "Scale").
    Scale,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetApply {
    /// Add the preset's effects after the item's own.
    #[default]
    Append,
    /// Take off the item's own effects of the preset's domain (intrinsics stay) first.
    Replace,
}

fn is_intrinsic(kind: &str) -> bool {
    registry::get(kind).map(|d| d.category == Category::Intrinsic).unwrap_or(false)
}

fn domain_of(kind: &str) -> Option<EffectKind> {
    registry::get(kind).map(|d| d.kind)
}

/// Move one param's keys for a target `dur` long, saved from an item `src` long.
fn fit_keys(p: &mut Param, fit: KeyframeFit, src: Time, dur: Time) {
    for k in &mut p.keys {
        k.t = match fit {
            KeyframeFit::AnchorIn => k.t,
            KeyframeFit::AnchorOut => k.t + (dur - src),
            KeyframeFit::Scale => Time((k.t.0 as f64 * dur.0 as f64 / src.0.max(1) as f64).round() as i64),
        };
    }
    p.keys.dedup_by_key(|k| k.t);
}

impl Project {
    pub fn effect_preset(&self, id: PresetId) -> Option<&EffectPreset> {
        self.effect_presets.iter().find(|p| p.id == id)
    }
    pub fn find_effect_preset(&self, name: &str) -> Option<&EffectPreset> {
        self.effect_presets.iter().find(|p| p.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Save an item's effects as a preset. `effects` picks some (one effect for a single-effect
    /// preset); None takes the whole stack of the item's domain. Intrinsics come along only when
    /// `include_intrinsic` (or when picked by id). Saving under a name that exists replaces that
    /// preset and keeps its id.
    pub fn save_effect_preset(&mut self, seq: SequenceId, item: ItemId, name: &str, effects: Option<&[EffectId]>, include_intrinsic: bool) -> EditResult<PresetId> {
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid("a preset needs a name"));
        }
        let s = self.seq(seq)?;
        let domain = PresetDomain::of_track(s.track_of(item).ok_or_else(|| not_found(item))?.kind);
        let it = s.item(item).unwrap();
        let picked: Vec<&EffectInstance> = match effects {
            Some(ids) => {
                let mut v = Vec::new();
                for id in ids {
                    let e = it.effects.iter().find(|e| e.id == *id).ok_or_else(|| not_found(id))?;
                    if domain_of(&e.kind) != Some(domain.effect_kind()) {
                        return Err(invalid(format!("{} isn't a {domain:?} effect", e.kind)));
                    }
                    v.push(e);
                }
                v
            }
            None => it
                .effects
                .iter()
                .filter(|e| domain_of(&e.kind) == Some(domain.effect_kind()) && (include_intrinsic || !is_intrinsic(&e.kind)))
                .collect(),
        };
        if picked.is_empty() {
            return Err(invalid("no effects to save"));
        }
        let effects: Vec<PresetEffect> =
            picked.iter().map(|e| PresetEffect { kind: e.kind.clone(), enabled: e.enabled, params: e.params.clone(), mask: e.mask.clone() }).collect();
        let source_duration = it.duration;
        if let Some(p) = self.effect_presets.iter_mut().find(|p| p.name.eq_ignore_ascii_case(name)) {
            p.domain = domain;
            p.effects = effects;
            p.source_duration = source_duration;
            return Ok(p.id);
        }
        let id: PresetId = self.alloc();
        self.effect_presets.push(EffectPreset { id, name: name.to_string(), domain, effects, source_duration });
        Ok(id)
    }

    /// Apply a preset to items. Every item must sit on a track of the preset's domain. Returns
    /// the ids of the effects added (intrinsics updated in place are not listed).
    pub fn apply_effect_preset(&mut self, seq: SequenceId, items: &[ItemId], preset: PresetId, mode: PresetApply, fit: KeyframeFit) -> EditResult<Vec<EffectId>> {
        let p = self.effect_preset(preset).ok_or_else(|| not_found(preset))?.clone();
        {
            let s = self.seq(seq)?;
            for id in items {
                let t = s.track_of(*id).ok_or_else(|| not_found(id))?;
                if t.locked {
                    return Err(EditError::Locked);
                }
                if PresetDomain::of_track(t.kind) != p.domain {
                    let what = if p.domain == PresetDomain::Audio { "a sound preset on a picture item" } else { "a picture preset on a sound item" };
                    return Err(invalid(format!("can't put {what} ({})", p.name)));
                }
            }
        }
        let want = p.domain.effect_kind();
        let mut added = Vec::new();
        for id in items {
            let dur = self.seq(seq)?.item(*id).unwrap().duration;
            let fresh: Vec<EffectId> = p.effects.iter().map(|_| self.alloc()).collect();
            let it = self.seq_mut(seq)?.item_mut(*id).unwrap();
            if mode == PresetApply::Replace {
                it.effects.retain(|e| is_intrinsic(&e.kind) || domain_of(&e.kind) != Some(want));
            }
            for (pe, eid) in p.effects.iter().zip(fresh) {
                let mut params = pe.params.clone();
                for prm in params.values_mut() {
                    fit_keys(prm, fit, p.source_duration, dur);
                }
                if is_intrinsic(&pe.kind) {
                    if let Some(e) = it.effects.iter_mut().find(|e| e.kind == pe.kind) {
                        e.params = params;
                        e.enabled = pe.enabled;
                        e.mask = pe.mask.clone();
                        continue;
                    }
                    // An item missing an intrinsic gets it at the front, where intrinsics live.
                    let n = it.effects.iter().take_while(|e| is_intrinsic(&e.kind)).count();
                    it.effects.insert(n, EffectInstance { id: eid, kind: pe.kind.clone(), enabled: pe.enabled, params, mask: pe.mask.clone() });
                } else {
                    it.effects.push(EffectInstance { id: eid, kind: pe.kind.clone(), enabled: pe.enabled, params, mask: pe.mask.clone() });
                }
                added.push(eid);
            }
        }
        Ok(added)
    }

    pub fn rename_effect_preset(&mut self, preset: PresetId, name: &str) -> EditResult<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid("a preset needs a name"));
        }
        if self.effect_presets.iter().any(|p| p.id != preset && p.name.eq_ignore_ascii_case(name)) {
            return Err(invalid(format!("there is already a preset called {name}")));
        }
        self.effect_presets.iter_mut().find(|p| p.id == preset).ok_or_else(|| not_found(preset))?.name = name.to_string();
        Ok(())
    }

    pub fn remove_effect_preset(&mut self, preset: PresetId) -> EditResult<()> {
        let n = self.effect_presets.len();
        self.effect_presets.retain(|p| p.id != preset);
        if n == self.effect_presets.len() { Err(not_found(preset)) } else { Ok(()) }
    }

    pub(crate) fn validate_presets(&self, c: &mut Check) {
        for (i, p) in self.effect_presets.iter().enumerate() {
            let pn = format!("effect preset {} ({})", p.id, p.name);
            c.id("preset", p.id.0, &pn);
            if p.name.trim().is_empty() {
                c.err(format!("{pn} has no name"));
            }
            if self.effect_presets[..i].iter().any(|o| o.name.eq_ignore_ascii_case(&p.name)) {
                c.err(format!("{pn}: two presets have that name"));
            }
            if p.effects.is_empty() {
                c.err(format!("{pn} has no effects"));
            }
            if p.source_duration <= Time::ZERO {
                c.err(format!("{pn} has no source length"));
            }
            for e in &p.effects {
                match registry::get(&e.kind) {
                    None => c.err(format!("{pn}: {} isn't a registered effect", e.kind)),
                    Some(d) if d.kind != p.domain.effect_kind() => c.err(format!("{pn}: {} isn't a {:?} effect", e.kind, p.domain)),
                    _ => {}
                }
                for (name, prm) in &e.params {
                    if prm.keys.windows(2).any(|w| w[1].t <= w[0].t) {
                        c.err(format!("{pn}: {}.{name} keyframes out of order", e.kind));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::time::TimeRange;
    use crate::value::{Interp, Value};

    /// Video and audio of a 4 s clip at 0, and a 2 s clip with sound at 10 s.
    fn setup() -> (Project, SequenceId, [ItemId; 4]) {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let x = p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(4.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let y = p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(2.0))), secs(10.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        (p, seq, [x[0], x[1], y[0], y[1]])
    }

    fn effect<'a>(p: &'a Project, seq: SequenceId, item: ItemId, kind: &str) -> &'a EffectInstance {
        p.seq(seq).unwrap().item(item).unwrap().effect(kind).unwrap()
    }

    #[test]
    fn save_stack_apply_with_fresh_ids_and_scaled_keys() {
        let (mut p, seq, [v1, _, v2, _]) = setup();
        let blur = p.add_effect(seq, v1, "razor.blur.gaussian", None).unwrap();
        p.set_keyframe(seq, v1, blur, "radius", Time::ZERO, Value::Float(0.0), Interp::Linear).unwrap();
        p.set_keyframe(seq, v1, blur, "radius", secs(4.0), Value::Float(40.0), Interp::Linear).unwrap();
        let op = effect(&p, seq, v1, "razor.opacity").id;
        p.set_param(seq, v1, op, "opacity", Value::Float(50.0), None).unwrap();
        let pr = p.save_effect_preset(seq, v1, "Dreamy", None, true).unwrap();
        assert_valid(&p);
        let saved = p.effect_preset(pr).unwrap();
        assert_eq!(saved.domain, PresetDomain::Video);
        assert_eq!(saved.effects.len(), 3, "transform, opacity, blur");
        let before_ids: Vec<EffectId> = p.seq(seq).unwrap().item(v2).unwrap().effects.iter().map(|e| e.id).collect();
        let added = p.apply_effect_preset(seq, &[v2], pr, PresetApply::Append, KeyframeFit::Scale).unwrap();
        assert_valid(&p);
        assert_eq!(added.len(), 1, "intrinsics are updated in place, only the blur is new");
        let it = p.seq(seq).unwrap().item(v2).unwrap();
        assert_eq!(it.effects.len(), 3);
        assert_eq!(it.effects[0].id, before_ids[0]);
        assert_eq!(effect(&p, seq, v2, "razor.opacity").get("opacity", Time::ZERO), Some(Value::Float(50.0)));
        let b = effect(&p, seq, v2, "razor.blur.gaussian");
        assert_ne!(b.id, blur);
        // Saved from a 4 s item, scaled onto a 2 s one: the last key moves to 2 s.
        assert_eq!(b.params["radius"].keys.iter().map(|k| k.t).collect::<Vec<_>>(), vec![Time::ZERO, secs(2.0)]);
    }

    #[test]
    fn keyframe_fit_modes() {
        let (mut p, seq, [v1, _, v2, _]) = setup();
        let blur = p.add_effect(seq, v1, "razor.blur.gaussian", None).unwrap();
        p.set_keyframe(seq, v1, blur, "radius", secs(3.0), Value::Float(0.0), Interp::Linear).unwrap();
        p.set_keyframe(seq, v1, blur, "radius", secs(4.0), Value::Float(40.0), Interp::Linear).unwrap();
        let pr = p.save_effect_preset(seq, v1, "Out blur", Some(&[blur]), false).unwrap();
        let keys = |p: &Project| -> Vec<Time> {
            let it = p.seq(seq).unwrap().item(v2).unwrap();
            it.effects.iter().rev().find(|e| e.kind == "razor.blur.gaussian").unwrap().params["radius"].keys.iter().map(|k| k.t).collect()
        };
        p.apply_effect_preset(seq, &[v2], pr, PresetApply::Append, KeyframeFit::AnchorOut).unwrap();
        assert_eq!(keys(&p), vec![secs(1.0), secs(2.0)]);
        p.apply_effect_preset(seq, &[v2], pr, PresetApply::Replace, KeyframeFit::AnchorIn).unwrap();
        assert_eq!(keys(&p), vec![secs(3.0), secs(4.0)]);
        // Replace left one blur, not two.
        assert_eq!(p.seq(seq).unwrap().item(v2).unwrap().effects.iter().filter(|e| e.kind == "razor.blur.gaussian").count(), 1);
        assert_valid(&p);
    }

    #[test]
    fn audio_and_video_are_kept_apart() {
        let (mut p, seq, [v1, a1, v2, a2]) = setup();
        let comp = p.add_effect(seq, a1, "razor.audio.compressor", None).unwrap();
        let ap = p.save_effect_preset(seq, a1, "Voice", None, false).unwrap();
        assert_eq!(p.effect_preset(ap).unwrap().domain, PresetDomain::Audio);
        assert_eq!(p.effect_preset(ap).unwrap().effects.len(), 1);
        let err = p.apply_effect_preset(seq, &[v2], ap, PresetApply::Append, KeyframeFit::AnchorIn).unwrap_err();
        assert!(matches!(err, EditError::Invalid(ref m) if m.contains("sound preset")), "{err:?}");
        // Partly valid targets apply to none.
        assert!(p.apply_effect_preset(seq, &[a2, v2], ap, PresetApply::Append, KeyframeFit::AnchorIn).is_err());
        p.apply_effect_preset(seq, &[a2], ap, PresetApply::Append, KeyframeFit::AnchorIn).unwrap();
        assert!(effect(&p, seq, a2, "razor.audio.compressor").id != comp);
        // Picking an effect of the other domain is refused; no effects at all too.
        assert!(p.save_effect_preset(seq, v1, "x", Some(&[comp]), false).is_err());
        assert!(p.save_effect_preset(seq, v1, "x", None, false).is_err());
        assert_valid(&p);
    }

    #[test]
    fn names_rename_remove_and_validate() {
        let (mut p, seq, [v1, _, v2, _]) = setup();
        p.add_effect(seq, v1, "razor.blur.gaussian", None).unwrap();
        let a = p.save_effect_preset(seq, v1, "Look", None, false).unwrap();
        p.add_effect(seq, v1, "razor.blur.gaussian", None).unwrap();
        // Same name (any case) replaces and keeps the id.
        assert_eq!(p.save_effect_preset(seq, v1, "look", None, false).unwrap(), a);
        assert_eq!(p.effect_preset(a).unwrap().effects.len(), 2);
        p.add_effect(seq, v2, "razor.blur.gaussian", None).unwrap();
        let b = p.save_effect_preset(seq, v2, "Other", None, false).unwrap();
        assert!(p.rename_effect_preset(b, "LOOK").is_err());
        p.rename_effect_preset(b, "Soft").unwrap();
        assert_eq!(p.find_effect_preset("soft").unwrap().id, b);
        assert_valid(&p);
        let mut bad = p.clone();
        bad.effect_presets[1].name = "look".into();
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("two presets")));
        let mut bad = p.clone();
        bad.effect_presets[0].effects[0].kind = "razor.audio.compressor".into();
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("isn't a Video effect")));
        p.remove_effect_preset(a).unwrap();
        assert!(p.remove_effect_preset(a).is_err());
        assert_valid(&p);
        let j = p.to_json();
        assert_eq!(Project::from_json(&j).unwrap(), p);
    }
}
