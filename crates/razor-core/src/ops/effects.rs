//! Effects, parameters, keyframes, transitions, markers and tracks.

use crate::ids::*;
use crate::project::Project;
use crate::registry;
use crate::sequence::*;
use crate::time::Time;
use crate::value::{Interp, Param, Value};
use crate::{EditError, EditResult};

fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

impl Project {
    fn item_for_edit(&mut self, seq: SequenceId, item: ItemId) -> EditResult<&mut Item> {
        let s = self.seq_mut(seq)?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        s.item_mut(item).ok_or_else(|| not_found(item))
    }

    /// Add an effect from the registry to an item (end of the stack, or at `index`).
    pub fn add_effect(&mut self, seq: SequenceId, item: ItemId, kind: &str, index: Option<usize>) -> EditResult<EffectId> {
        let d = registry::get(kind).ok_or_else(|| not_found(format!("effect {kind}")))?;
        if !matches!(d.kind, registry::EffectKind::Video | registry::EffectKind::Audio) {
            return Err(EditError::Invalid(format!("{kind} is not a clip effect")));
        }
        let e = d.instantiate(self.alloc());
        let id = e.id;
        let it = self.item_for_edit(seq, item)?;
        let i = index.unwrap_or(it.effects.len()).min(it.effects.len());
        it.effects.insert(i, e);
        Ok(id)
    }

    pub fn remove_effect(&mut self, seq: SequenceId, item: ItemId, effect: EffectId) -> EditResult<()> {
        let it = self.item_for_edit(seq, item)?;
        let n = it.effects.len();
        it.effects.retain(|e| e.id != effect);
        if n == it.effects.len() { Err(not_found(effect)) } else { Ok(()) }
    }

    pub fn move_effect(&mut self, seq: SequenceId, item: ItemId, effect: EffectId, to: usize) -> EditResult<()> {
        let it = self.item_for_edit(seq, item)?;
        let from = it.effects.iter().position(|e| e.id == effect).ok_or_else(|| not_found(effect))?;
        let e = it.effects.remove(from);
        let to = to.min(it.effects.len());
        it.effects.insert(to, e);
        Ok(())
    }

    pub fn set_effect_enabled(&mut self, seq: SequenceId, item: ItemId, effect: EffectId, on: bool) -> EditResult<()> {
        let it = self.item_for_edit(seq, item)?;
        it.effect_by_id_mut(effect).ok_or_else(|| not_found(effect))?.enabled = on;
        Ok(())
    }

    /// Set a parameter. With `at` (item-local time) on an animated param, sets the keyframe
    /// there; otherwise sets the static value. Values are checked against the descriptor.
    pub fn set_param(&mut self, seq: SequenceId, item: ItemId, effect: EffectId, name: &str, value: Value, at: Option<Time>) -> EditResult<()> {
        let it = self.item_for_edit(seq, item)?;
        let e = it.effect_by_id_mut(effect).ok_or_else(|| not_found(effect))?;
        let v = check_value(&e.kind, name, value)?;
        let p = e.params.entry(name.to_string()).or_insert_with(|| Param::new(v.clone()));
        p.set(at, v);
        Ok(())
    }

    /// Add or replace a keyframe at item-local time `at`. The first keyframe turns animation on.
    pub fn set_keyframe(&mut self, seq: SequenceId, item: ItemId, effect: EffectId, name: &str, at: Time, value: Value, interp: Interp) -> EditResult<()> {
        let it = self.item_for_edit(seq, item)?;
        let dur = it.duration;
        let e = it.effect_by_id_mut(effect).ok_or_else(|| not_found(effect))?;
        let v = check_value(&e.kind, name, value)?;
        if let Some(d) = registry::get(&e.kind).and_then(|d| d.param_desc(name)) {
            if !d.keyframable {
                return Err(EditError::Invalid(format!("{name} can't be keyframed")));
            }
        }
        let p = e.params.get_mut(name).ok_or_else(|| not_found(format!("param {name}")))?;
        p.set_key(at.clamp(Time::ZERO, dur), v, interp);
        Ok(())
    }

    pub fn remove_keyframe(&mut self, seq: SequenceId, item: ItemId, effect: EffectId, name: &str, at: Time) -> EditResult<()> {
        let it = self.item_for_edit(seq, item)?;
        let e = it.effect_by_id_mut(effect).ok_or_else(|| not_found(effect))?;
        let p = e.params.get_mut(name).ok_or_else(|| not_found(format!("param {name}")))?;
        if !p.remove_key(at) {
            return Err(not_found("keyframe"));
        }
        Ok(())
    }

    /// Turn animation off, keeping the value at `at` as the static value.
    pub fn clear_keyframes(&mut self, seq: SequenceId, item: ItemId, effect: EffectId, name: &str, keep_at: Time) -> EditResult<()> {
        let it = self.item_for_edit(seq, item)?;
        let e = it.effect_by_id_mut(effect).ok_or_else(|| not_found(effect))?;
        let p = e.params.get_mut(name).ok_or_else(|| not_found(format!("param {name}")))?;
        p.value = p.eval(keep_at);
        p.keys.clear();
        Ok(())
    }

    /// Copy every effect (and its values) from one item onto others (Paste Attributes). Each
    /// target takes the effects that belong on its kind of track: picture effects for video
    /// tracks, sound effects for audio tracks. A target keeps its own effects of the other kind.
    pub fn paste_attributes(&mut self, seq: SequenceId, from: ItemId, to: &[ItemId]) -> EditResult<()> {
        let src = self.seq(seq)?.item(from).ok_or_else(|| not_found(from))?.effects.clone();
        let is_audio = |kind: &str| registry::get(kind).map(|d| d.kind == registry::EffectKind::Audio).unwrap_or(false);
        for &t in to {
            let track_kind = self.seq(seq)?.track_of(t).ok_or_else(|| not_found(t))?.kind;
            let want_audio = track_kind == TrackKind::Audio;
            let fresh: Vec<EffectInstance> = src
                .iter()
                .filter(|e| is_audio(&e.kind) == want_audio)
                .map(|e| EffectInstance { id: self.alloc(), ..e.clone() })
                .collect();
            let it = self.item_for_edit(seq, t)?;
            let kept: Vec<EffectInstance> = it.effects.drain(..).filter(|e| is_audio(&e.kind) != want_audio).collect();
            it.effects = fresh;
            it.effects.extend(kept);
        }
        Ok(())
    }

    /// Put a transition on a track at a cut (or an item's head/tail for a fade from or to black).
    pub fn add_transition(&mut self, seq: SequenceId, track: TrackId, at: Time, kind: &str, duration: Time, align: TransitionAlign) -> EditResult<TransitionId> {
        let d = registry::get(kind).ok_or_else(|| not_found(format!("transition {kind}")))?;
        if duration <= Time::ZERO {
            return Err(EditError::Invalid("a transition needs a length".into()));
        }
        let id: TransitionId = self.alloc();
        let s = self.seq_mut(seq)?;
        let t = s.track_mut(track).ok_or_else(|| not_found(track))?;
        if t.locked {
            return Err(EditError::Locked);
        }
        let ok_kind = match t.kind {
            TrackKind::Video => d.kind == registry::EffectKind::Transition,
            TrackKind::Audio => d.kind == registry::EffectKind::AudioTransition,
        };
        if !ok_kind {
            return Err(EditError::Invalid(format!("{kind} doesn't go on this kind of track")));
        }
        let on_edge = t.items.iter().any(|i| i.start == at || i.end() == at);
        if !on_edge {
            return Err(EditError::Invalid("transitions sit on a cut or a clip's head or tail".into()));
        }
        t.transitions.retain(|x| x.at != at);
        t.transitions.push(Transition { id, kind: kind.to_string(), at, duration, align, params: d.defaults() });
        t.sort();
        Ok(id)
    }

    pub fn remove_transition(&mut self, seq: SequenceId, id: TransitionId) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        for t in s.tracks_mut() {
            let n = t.transitions.len();
            t.transitions.retain(|x| x.id != id);
            if n != t.transitions.len() {
                return Ok(());
            }
        }
        Err(not_found(id))
    }

    pub fn set_transition(&mut self, seq: SequenceId, id: TransitionId, duration: Option<Time>, align: Option<TransitionAlign>, kind: Option<&str>) -> EditResult<()> {
        if duration.map(|d| d <= Time::ZERO).unwrap_or(false) {
            return Err(EditError::Invalid("a transition needs a length".into()));
        }
        let defaults = match kind {
            Some(k) => Some(registry::get(k).ok_or_else(|| not_found(format!("transition {k}")))?.defaults()),
            None => None,
        };
        let s = self.seq_mut(seq)?;
        let x = s.tracks_mut().flat_map(|t| t.transitions.iter_mut()).find(|x| x.id == id).ok_or_else(|| not_found(id))?;
        if let Some(d) = duration {
            x.duration = d;
        }
        if let Some(a) = align {
            x.align = a;
        }
        if let (Some(k), Some(p)) = (kind, defaults) {
            x.kind = k.to_string();
            x.params = p;
        }
        Ok(())
    }

    pub fn add_marker(&mut self, seq: SequenceId, time: Time, name: &str, kind: MarkerKind, color: crate::media::Label) -> EditResult<MarkerId> {
        let id: MarkerId = self.alloc();
        let s = self.seq_mut(seq)?;
        s.markers.push(Marker { id, time, duration: Time::ZERO, name: name.into(), note: String::new(), color, kind });
        s.markers.sort_by_key(|m| m.time);
        Ok(id)
    }

    pub fn update_marker(&mut self, seq: SequenceId, id: MarkerId, f: impl FnOnce(&mut Marker)) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        let m = s.markers.iter_mut().find(|m| m.id == id).ok_or_else(|| not_found(id))?;
        f(m);
        s.markers.sort_by_key(|m| m.time);
        Ok(())
    }

    pub fn remove_marker(&mut self, seq: SequenceId, id: MarkerId) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        let n = s.markers.len();
        s.markers.retain(|m| m.id != id);
        if n == s.markers.len() { Err(not_found(id)) } else { Ok(()) }
    }

    /// Add a track. Video tracks stack upward (index 0 = V1), audio downward (0 = A1).
    pub fn add_track(&mut self, seq: SequenceId, kind: TrackKind, index: Option<usize>) -> EditResult<TrackId> {
        let id: TrackId = self.alloc();
        let s = self.seq_mut(seq)?;
        let list = match kind {
            TrackKind::Video => &mut s.video_tracks,
            TrackKind::Audio => &mut s.audio_tracks,
        };
        let i = index.unwrap_or(list.len()).min(list.len());
        list.insert(i, Track::new(id, kind, ""));
        for (n, t) in list.iter_mut().enumerate() {
            let auto = t.name.is_empty() || is_auto_name(&t.name);
            if auto {
                t.name = format!("{}{}", if kind == TrackKind::Video { "V" } else { "A" }, n + 1);
            }
        }
        Ok(id)
    }

    pub fn remove_track(&mut self, seq: SequenceId, track: TrackId) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        let before = s.video_tracks.len() + s.audio_tracks.len();
        s.video_tracks.retain(|t| t.id != track);
        s.audio_tracks.retain(|t| t.id != track);
        if before == s.video_tracks.len() + s.audio_tracks.len() {
            return Err(not_found(track));
        }
        for f in &mut s.track_folders {
            f.tracks.retain(|t| *t != track);
        }
        for (list, p) in [(&mut s.video_tracks, "V"), (&mut s.audio_tracks, "A")] {
            for (n, t) in list.iter_mut().enumerate() {
                if is_auto_name(&t.name) {
                    t.name = format!("{p}{}", n + 1);
                }
            }
        }
        Ok(())
    }

    pub fn update_track(&mut self, seq: SequenceId, track: TrackId, f: impl FnOnce(&mut Track)) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        let t = s.track_mut(track).ok_or_else(|| not_found(track))?;
        f(t);
        Ok(())
    }

    /// Change an item's non-timing fields. The change is checked on a copy first, so a refused
    /// change leaves the project as it was.
    pub fn update_item(&mut self, seq: SequenceId, item: ItemId, f: impl FnOnce(&mut Item)) -> EditResult<()> {
        let track_kind = self.seq(seq)?.track_of(item).ok_or_else(|| not_found(item))?.kind;
        let it = self.item_for_edit(seq, item)?;
        let mut copy = it.clone();
        f(&mut copy);
        if copy.start != it.start || copy.duration != it.duration {
            return Err(EditError::Invalid("use move/trim ops to change timing".into()));
        }
        if copy.id != it.id {
            return Err(EditError::Invalid("an item's id can't change".into()));
        }
        if !crate::ops::item_fits_track(&copy, track_kind) {
            return Err(EditError::Invalid("that kind of item doesn't belong on this track".into()));
        }
        *it = copy;
        Ok(())
    }

    /// Link items so they move, trim and delete together. Linked items sit on different tracks.
    pub fn link_items(&mut self, seq: SequenceId, items: &[ItemId]) -> EditResult<LinkId> {
        {
            let s = self.seq(seq)?;
            let mut tracks = Vec::new();
            for id in items {
                let t = s.track_of(*id).ok_or_else(|| not_found(id))?.id;
                if tracks.contains(&t) {
                    return Err(EditError::Invalid("linked items have to be on different tracks".into()));
                }
                tracks.push(t);
            }
        }
        let l: LinkId = self.alloc();
        let s = self.seq_mut(seq)?;
        for id in items {
            s.item_mut(*id).ok_or_else(|| not_found(id))?.link = Some(l);
        }
        Ok(l)
    }

    pub fn unlink_items(&mut self, seq: SequenceId, items: &[ItemId]) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        for id in items {
            s.item_mut(*id).ok_or_else(|| not_found(id))?.link = None;
        }
        Ok(())
    }
}

fn is_auto_name(n: &str) -> bool {
    let mut c = n.chars();
    matches!(c.next(), Some('V') | Some('A')) && c.as_str().parse::<u32>().is_ok()
}

/// Coerce and range-check a value against the registry descriptor.
pub(crate) fn check_value(kind: &str, name: &str, v: Value) -> EditResult<Value> {
    let Some(d) = registry::get(kind) else { return Ok(v) };
    let Some(pd) = d.param_desc(name) else {
        return Err(EditError::NotFound(format!("{kind} has no parameter {name}")));
    };
    let clamp = |x: f64| if pd.min < pd.max { x.clamp(pd.min, pd.max) } else { x };
    Ok(match (&pd.default, v) {
        (Value::Float(_), v) => Value::Float(clamp(v.as_f64().ok_or_else(|| EditError::Invalid(format!("{name} needs a number")))?)),
        (Value::Int(_), v) => Value::Int(clamp(v.as_f64().ok_or_else(|| EditError::Invalid(format!("{name} needs a number")))?).round() as i64),
        (Value::Bool(_), v) => Value::Bool(v.as_bool()),
        (Value::Choice(_), Value::Choice(s) | Value::Text(s)) => {
            if !pd.choices.contains(&s.as_str()) {
                return Err(EditError::Invalid(format!("{name} must be one of {:?}", pd.choices)));
            }
            Value::Choice(s)
        }
        (Value::Vec2(_), Value::Vec2(a)) => Value::Vec2(a),
        (Value::Color(_), Value::Color(c)) => Value::Color(c),
        (Value::Color(_), Value::Text(s)) => Value::Color(crate::value::Rgba::hex(&s).ok_or_else(|| EditError::Invalid("bad color".into()))?),
        (Value::Curve(_), Value::Curve(c)) => Value::Curve(c),
        (Value::Path(_), Value::Path(s) | Value::Text(s)) => Value::Path(s),
        (Value::Text(_), Value::Text(s)) => Value::Text(s),
        (Value::Points(_), Value::Points(p)) => Value::Points(p),
        (d, v) => return Err(EditError::Invalid(format!("{name}: expected {:?}-style value, got {:?}", d, v))),
    })
}
