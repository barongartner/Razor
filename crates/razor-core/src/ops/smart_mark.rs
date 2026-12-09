//! Smart plan steps that annotate rather than cut: sequence markers (auto chapters) and clip
//! effects with preset parameters (shot matching). Applied through `SmartEdit::AddMarkers` and
//! `SmartEdit::AddEffects`.

use crate::ids::*;
use crate::media::Label;
use crate::project::Project;
use crate::sequence::*;
use crate::time::Time;
use crate::value::Value;
use crate::{EditError, EditResult};
use serde::{Deserialize, Serialize};

/// A sequence marker a plan adds (a chapter, a todo).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanMarker {
    /// Timeline time.
    pub time: Time,
    /// Length for range markers (a chapter's span); zero for a point.
    #[serde(default)]
    pub duration: Time,
    pub name: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub kind: MarkerKind,
    #[serde(default)]
    pub color: Label,
}

/// An effect a plan adds to an item, with parameter values to set on it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanEffect {
    pub item: ItemId,
    /// Registry id, e.g. "razor.color.match".
    pub kind: String,
    /// Static parameter values, checked against the descriptor.
    #[serde(default)]
    pub params: Vec<(String, Value)>,
    /// Remove effects of the same kind from the item first, so running a tool twice replaces
    /// its effect instead of stacking a second one.
    #[serde(default)]
    pub replace: bool,
}

impl Project {
    /// Add sequence markers. With `replace`, existing markers of any kind the new ones use are
    /// removed first (re-running auto chapters replaces the old chapters). Returns the new ids.
    pub fn smart_add_markers(&mut self, seq: SequenceId, markers: &[PlanMarker], replace: bool) -> EditResult<Vec<MarkerId>> {
        if replace {
            let kinds: Vec<MarkerKind> = markers.iter().map(|m| m.kind).collect();
            self.seq_mut(seq)?.markers.retain(|m| !kinds.contains(&m.kind));
        }
        let mut ids = Vec::new();
        for m in markers {
            if m.time < Time::ZERO || m.duration < Time::ZERO {
                return Err(EditError::Invalid(format!("marker {} at {} is before zero or has a negative length", m.name, m.time)));
            }
            let id = self.add_marker(seq, m.time, &m.name, m.kind, m.color)?;
            let (d, note) = (m.duration, m.note.clone());
            self.update_marker(seq, id, |x| {
                x.duration = d;
                x.note = note;
            })?;
            ids.push(id);
        }
        Ok(ids)
    }

    /// Add effects with their parameter values. Returns the items changed.
    pub fn smart_add_effects(&mut self, seq: SequenceId, effects: &[PlanEffect]) -> EditResult<Vec<ItemId>> {
        let mut touched = Vec::new();
        for e in effects {
            if e.replace {
                let old: Vec<EffectId> = self
                    .seq(seq)?
                    .item(e.item)
                    .ok_or_else(|| EditError::NotFound(e.item.to_string()))?
                    .effects
                    .iter()
                    .filter(|x| x.kind == e.kind)
                    .map(|x| x.id)
                    .collect();
                for id in old {
                    self.remove_effect(seq, e.item, id)?;
                }
            }
            let id = self.add_effect(seq, e.item, &e.kind, None)?;
            for (name, v) in &e.params {
                self.set_param(seq, e.item, id, name, v.clone(), None)?;
            }
            if !touched.contains(&e.item) {
                touched.push(e.item);
            }
        }
        Ok(touched)
    }
}
