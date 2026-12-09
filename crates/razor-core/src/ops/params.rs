//! Whole-parameter edits (value plus keyframes) for item effects, transitions and generators,
//! the master fader, and saved title styles. The inspector and the keyframe editor use the
//! whole-parameter form so a drag or a keyframe move is exactly one undo step.

use super::effects::check_value;
use crate::ids::*;
use crate::project::Project;
use crate::registry;
use crate::sequence::*;
use crate::value::Param;
use crate::{EditError, EditResult};

fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

/// Check every value in a param against the descriptor and put keys in time order.
fn checked(kind: &str, name: &str, mut param: Param) -> EditResult<Param> {
    param.value = check_value(kind, name, param.value)?;
    if !param.keys.is_empty() {
        if let Some(d) = registry::get(kind).and_then(|d| d.param_desc(name)) {
            if !d.keyframable {
                return Err(EditError::Invalid(format!("{name} can't be keyframed")));
            }
        }
    }
    for k in &mut param.keys {
        k.v = check_value(kind, name, std::mem::replace(&mut k.v, crate::value::Value::Bool(false)))?;
    }
    param.keys.sort_by_key(|k| k.t);
    param.keys.dedup_by_key(|k| k.t);
    Ok(param)
}

impl Project {
    /// Replace a parameter of an item's effect, keyframes included.
    pub fn set_param_full(&mut self, seq: SequenceId, item: ItemId, effect: EffectId, name: &str, param: Param) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let it = s.item_mut(item).ok_or_else(|| not_found(item))?;
        let e = it.effect_by_id_mut(effect).ok_or_else(|| not_found(effect))?;
        let p = checked(&e.kind, name, param)?;
        e.params.insert(name.to_string(), p);
        Ok(())
    }

    /// Replace a parameter of a transition.
    pub fn set_transition_param(&mut self, seq: SequenceId, id: TransitionId, name: &str, param: Param) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        let t = s.tracks_mut().find(|t| t.transitions.iter().any(|x| x.id == id)).ok_or_else(|| not_found(id))?;
        if t.locked {
            return Err(EditError::Locked);
        }
        let x = t.transitions.iter_mut().find(|x| x.id == id).unwrap();
        let p = checked(&x.kind, name, param)?;
        x.params.insert(name.to_string(), p);
        Ok(())
    }

    /// Replace a parameter of a generator item (color matte, gradient, bars, noise). Generator
    /// settings live in the item kind, not in its effect stack.
    pub fn set_generator_param(&mut self, seq: SequenceId, item: ItemId, name: &str, param: Param) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let it = s.item_mut(item).ok_or_else(|| not_found(item))?;
        let ItemKind::Generator(g) = &mut it.kind else {
            return Err(EditError::Invalid(format!("{item} is not a generator")));
        };
        let p = checked(&g.kind, name, param)?;
        g.params.insert(name.to_string(), p);
        Ok(())
    }

    /// Master bus fader in dB (-96 is silence).
    pub fn set_master_volume(&mut self, seq: SequenceId, db: f32) -> EditResult<()> {
        if !db.is_finite() {
            return Err(EditError::Invalid("volume must be a number".into()));
        }
        self.seq_mut(seq)?.master_volume_db = db.clamp(-96.0, 12.0);
        Ok(())
    }

    /// Save a title style under a name (replaces one with the same name).
    pub fn save_title_style(&mut self, name: &str, style: TextStyle) -> EditResult<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(EditError::Invalid("style needs a name".into()));
        }
        match self.title_styles.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = style,
            None => self.title_styles.push((name.to_string(), style)),
        }
        Ok(())
    }

    pub fn remove_title_style(&mut self, name: &str) -> EditResult<()> {
        let n = self.title_styles.len();
        self.title_styles.retain(|(s, _)| s != name);
        if n == self.title_styles.len() { Err(not_found(format!("style {name}"))) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use crate::time::Time;
    use crate::value::{Interp, Keyframe, Param, Value};
    use crate::*;

    fn title_item(p: &mut Project, seq: SequenceId) -> ItemId {
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        let it = Item {
            id: p.alloc(),
            name: "T".into(),
            start: Time::ZERO,
            duration: Time::from_secs(4.0),
            kind: ItemKind::Title(Title {
                text: "Hi".into(),
                style: TextStyle::default(),
                position: [0.5, 0.5],
                max_width: 1.0,
                anim_in: TextAnim::None,
                anim_out: TextAnim::None,
                anim_duration: Time::from_millis(400),
            }),
            effects: p.intrinsic_effects(true, false),
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        };
        p.place_item(seq, v1, it, ops::PlaceMode::Overwrite).unwrap()
    }

    #[test]
    fn full_param_is_checked_and_sorted() {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let id = title_item(&mut p, seq);
        let op = p.sequence(seq).unwrap().item(id).unwrap().effect("razor.opacity").unwrap().id;
        let param = Param {
            value: Value::Float(100.0),
            keys: vec![
                Keyframe { t: Time::from_secs(2.0), v: Value::Float(250.0), interp: Interp::Linear },
                Keyframe { t: Time::ZERO, v: Value::Float(0.0), interp: Interp::EaseOut },
            ],
        };
        p.set_param_full(seq, id, op, "opacity", param).unwrap();
        let got = p.sequence(seq).unwrap().item(id).unwrap().effect("razor.opacity").unwrap().param("opacity").unwrap().clone();
        assert_eq!(got.keys[0].t, Time::ZERO);
        assert_eq!(got.keys[1].v, Value::Float(100.0), "clamped to the descriptor max");
        // Choices can't be keyframed.
        let bad = Param { value: Value::Choice("add".into()), keys: vec![Keyframe { t: Time::ZERO, v: Value::Choice("add".into()), interp: Interp::Hold }] };
        assert!(p.set_param_full(seq, id, op, "blend", bad).is_err());
    }

    #[test]
    fn locked_track_refuses() {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let id = title_item(&mut p, seq);
        let op = p.sequence(seq).unwrap().item(id).unwrap().effect("razor.opacity").unwrap().id;
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        p.update_track(seq, v1, |t| t.locked = true).unwrap();
        assert_eq!(p.set_param_full(seq, id, op, "opacity", Param::new(Value::Float(5.0))), Err(EditError::Locked));
    }

    #[test]
    fn title_styles_save_and_replace() {
        let mut p = Project::new("t");
        p.save_title_style("Lower third", TextStyle::default()).unwrap();
        let mut s = TextStyle::default();
        s.size = 40.0;
        p.save_title_style("Lower third", s).unwrap();
        assert_eq!(p.title_styles.len(), 1);
        assert_eq!(p.title_styles[0].1.size, 40.0);
        p.remove_title_style("Lower third").unwrap();
        assert!(p.title_styles.is_empty());
    }
}
