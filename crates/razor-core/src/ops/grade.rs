//! Measured grades: Auto Color and Match Color (razor-color solves the values from decoded
//! frames) write them into a clip's color effects here, so the whole correction is plain
//! effect params the inspector shows and the user can edit.

use super::common::not_found;
use super::effects::check_value;
use crate::ids::*;
use crate::project::Project;
use crate::registry;
use crate::value::{Param, Value};
use crate::{EditError, EditResult};

/// Where `set_effect_values` puts an effect the item doesn't have yet.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GradeSlot<'a> {
    /// Before the item's first `razor.color.*` effect (end of the stack when it has none), so
    /// it sees the same picture the values were measured on.
    FirstColor,
    /// Right after the first effect of this kind (end of the stack when there is none).
    After(&'a str),
}

impl Project {
    /// Find the first `kind` effect on `item` (adding one at `slot` when there is none) and set
    /// `params` on it as static values: keyframes on those params are dropped, other params are
    /// left as they are. The effect is switched on. Returns its id.
    pub fn set_effect_values(&mut self, seq: SequenceId, item: ItemId, kind: &str, params: &[(&str, Value)], slot: GradeSlot) -> EditResult<EffectId> {
        let checked = params.iter().map(|(n, v)| check_value(kind, n, v.clone()).map(|v| (*n, v))).collect::<EditResult<Vec<_>>>()?;
        let it = self.sequence(seq).ok_or_else(|| not_found(seq))?.item(item).ok_or_else(|| not_found(item))?;
        let id = match it.effect(kind) {
            Some(e) => e.id,
            None => {
                let at = match slot {
                    GradeSlot::FirstColor => it.effects.iter().position(|e| e.kind.starts_with("razor.color.")),
                    GradeSlot::After(k) => it.effects.iter().position(|e| e.kind == k).map(|i| i + 1),
                };
                self.add_effect(seq, item, kind, at)?
            }
        };
        let s = self.seq_mut(seq)?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let e = s.item_mut(item).and_then(|i| i.effect_by_id_mut(id)).ok_or_else(|| not_found(id))?;
        e.enabled = true;
        for (n, v) in checked {
            e.params.insert(n.to_string(), Param::new(v));
        }
        Ok(id)
    }

    /// Remove every `kind` effect from `item`. Returns how many went.
    pub fn remove_effects_of_kind(&mut self, seq: SequenceId, item: ItemId, kind: &str) -> EditResult<usize> {
        if registry::get(kind).is_none() {
            return Err(not_found(format!("effect {kind}")));
        }
        let s = self.seq_mut(seq)?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let it = s.item_mut(item).ok_or_else(|| not_found(item))?;
        let n = it.effects.len();
        it.effects.retain(|e| e.kind != kind);
        Ok(n - it.effects.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::*;

    #[test]
    fn values_land_on_one_effect_in_one_undo_step() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let it = p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(4.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap()[0];
        let lut = p.add_effect(seq, it, "razor.color.lut", None).unwrap();
        let mut h = History::default();
        let before_grade = p.clone();
        h.begin("Auto Color", &p);
        let id = p.set_effect_values(seq, it, "razor.color.basic", &[("temperature", Value::Float(-30.0)), ("exposure", Value::Float(0.5))], GradeSlot::FirstColor).unwrap();
        let m = p.set_effect_values(seq, it, "razor.color.match", &[("amount", Value::Float(50.0))], GradeSlot::After("razor.color.basic")).unwrap();
        assert!(h.commit(&mut p));
        let item = p.sequence(seq).unwrap().item(it).unwrap();
        let kinds: Vec<&str> = item.effects.iter().map(|e| e.kind.as_str()).filter(|k| k.starts_with("razor.color.")).collect();
        assert_eq!(kinds, ["razor.color.basic", "razor.color.match", "razor.color.lut"]);
        let e = item.effect("razor.color.basic").unwrap();
        assert_eq!(e.id, id);
        assert_eq!(e.params["temperature"].value, Value::Float(-30.0));
        assert!(item.effects.iter().any(|e| e.id == lut) && item.effects.iter().any(|e| e.id == m));
        // Running it again updates the same effect, and keyframes on a set param go.
        p.seq_mut(seq).unwrap().item_mut(it).unwrap().effect_mut("razor.color.basic").unwrap().params.get_mut("exposure").unwrap().set_key(crate::Time::ZERO, Value::Float(1.0), Default::default());
        assert_eq!(p.set_effect_values(seq, it, "razor.color.basic", &[("exposure", Value::Float(0.25))], GradeSlot::FirstColor).unwrap(), id);
        let e = p.sequence(seq).unwrap().item(it).unwrap().effect("razor.color.basic").unwrap().clone();
        assert!(!e.params["exposure"].animated());
        assert_eq!(e.params["temperature"].value, Value::Float(-30.0));
        // Bad values are refused before anything changes.
        let before = p.clone();
        assert!(p.set_effect_values(seq, it, "razor.color.basic", &[("nope", Value::Float(1.0))], GradeSlot::FirstColor).is_err());
        assert_eq!(p, before);
        assert_eq!(p.remove_effects_of_kind(seq, it, "razor.color.match").unwrap(), 1);
        assert_eq!(p.remove_effects_of_kind(seq, it, "razor.color.match").unwrap(), 0);
        // One undo takes the whole Auto Color step back.
        let mut q = before_grade.clone();
        let mut h2 = History::default();
        h2.apply("Auto Color", &mut q, |p| {
            p.set_effect_values(seq, it, "razor.color.basic", &[("tint", Value::Float(12.0))], GradeSlot::FirstColor)?;
            p.set_effect_values(seq, it, "razor.color.match", &[("amount", Value::Float(40.0))], GradeSlot::After("razor.color.basic")).map(|_| ())
        })
        .unwrap();
        assert!(h2.undo(&mut q));
        assert!(q.sequence(seq).unwrap().item(it).unwrap().effect("razor.color.basic").is_none());
        assert!(q.sequence(seq).unwrap().item(it).unwrap().effect("razor.color.match").is_none());
    }
}
