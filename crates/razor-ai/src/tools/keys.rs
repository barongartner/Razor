//! Keyframe editing beyond set_keyframe (remove, clear, move, change easing, any effect or a
//! transition's parameter), audio clip fades (the audio transitions the timeline's fade handles
//! make) and volume keyframes (the op auto-duck writes with).

use super::fx::{local, resolve_effect};
use super::*;

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KeyAction {
    Remove,
    Clear,
    Move,
    Ease,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EaseArg {
    Linear,
    Hold,
    EaseIn,
    EaseOut,
    EaseInOut,
    Bezier,
}

/// Easing from a name and, for bezier, CSS-style control points.
pub(crate) fn easing(e: EaseArg, bezier: Option<[f64; 4]>) -> Result<Interp, String> {
    Ok(match e {
        EaseArg::Linear => Interp::Linear,
        EaseArg::Hold => Interp::Hold,
        EaseArg::EaseIn => Interp::EaseIn,
        EaseArg::EaseOut => Interp::EaseOut,
        EaseArg::EaseInOut => Interp::EaseInOut,
        EaseArg::Bezier => {
            let [x1, y1, x2, y2] = bezier.ok_or("bezier easing needs bezier: [x1, y1, x2, y2]")?;
            if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) || !y1.is_finite() || !y2.is_finite() || y1.abs() > 4.0 || y2.abs() > 4.0 {
                return Err("bezier x values must be 0..1 and y values -4..4".into());
            }
            Interp::Bezier { x1, y1, x2, y2 }
        }
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditKeyframes {
    /// Item id, or a transition id (x9) for a transition's parameter.
    item: String,
    /// Effect id (e7), registry id or transform/opacity/volume/pan. Not for transitions.
    #[serde(default)]
    effect: Option<String>,
    /// Parameter name.
    param: String,
    /// remove the key at `at`; clear all keys (keeps the value at `at`, default item start); move the key at `at` to `to`; ease: set the easing of the key at `at` (all keys when at is left out).
    action: KeyAction,
    /// Timeline seconds of the key.
    #[serde(default)]
    at: Option<f64>,
    /// move: new timeline seconds.
    #[serde(default)]
    to: Option<f64>,
    /// ease: linear, hold, ease_in, ease_out, ease_in_out or bezier.
    #[serde(default)]
    ease: Option<EaseArg>,
    /// bezier control points [x1, y1, x2, y2] (CSS cubic-bezier).
    #[serde(default)]
    bezier: Option<[f64; 4]>,
}

/// Apply the action to a parameter's keys. `loc` maps timeline seconds to the param's local
/// time and `span` is its length.
fn edit_param(mut pr: Param, a: &EditKeyframes, loc: &dyn Fn(f64) -> Result<Time, String>, interp: Option<Interp>) -> Result<(Param, String), String> {
    if a.action != KeyAction::Clear && !pr.animated() {
        return Err(format!("{} has no keyframes (set_keyframe adds them)", a.param));
    }
    let find = |pr: &Param, t: Time| -> Result<usize, String> {
        pr.keys.iter().position(|k| k.t == t).ok_or_else(|| {
            let list: Vec<String> = pr.keys.iter().map(|k| format!("{:.3}", k.t.secs())).collect();
            format!("no keyframe there; keys are at local seconds [{}] (get_item shows timeline times)", list.join(", "))
        })
    };
    let msg = match a.action {
        KeyAction::Remove => {
            let t = loc(a.at.ok_or("remove needs at")?)?;
            let i = find(&pr, t)?;
            pr.keys.remove(i);
            "removed a keyframe".to_string()
        }
        KeyAction::Clear => {
            if !pr.animated() {
                return Err(format!("{} has no keyframes to clear", a.param));
            }
            let keep = match a.at {
                Some(x) => loc(x)?,
                None => Time::ZERO,
            };
            pr.value = pr.eval(keep);
            pr.keys.clear();
            format!("cleared keyframes, {} stays at its value there", a.param)
        }
        KeyAction::Move => {
            let from = loc(a.at.ok_or("move needs at")?)?;
            let to = loc(a.to.ok_or("move needs to")?)?;
            let i = find(&pr, from)?;
            if from != to && pr.keys.iter().any(|k| k.t == to) {
                return Err("there's already a keyframe at to; remove it first".into());
            }
            pr.keys[i].t = to;
            pr.keys.sort_by_key(|k| k.t);
            format!("moved a keyframe by {:+.2}s", (to - from).secs())
        }
        KeyAction::Ease => {
            let interp = interp.ok_or("ease needs ease")?;
            match a.at {
                Some(x) => {
                    let i = find(&pr, loc(x)?)?;
                    pr.keys[i].interp = interp;
                    "set easing on one keyframe".to_string()
                }
                None => {
                    for k in &mut pr.keys {
                        k.interp = interp;
                    }
                    format!("set easing on {} keyframes", pr.keys.len())
                }
            }
        }
    };
    Ok((pr, msg))
}

pub(crate) fn edit_keyframes(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: EditKeyframes = parse("edit_keyframes", args)?;
    let interp = match a.ease {
        Some(e) => Some(easing(e, a.bezier)?),
        None if a.bezier.is_some() => return Err("bezier goes with ease: \"bezier\"".into()),
        None => None,
    };
    if a.action == KeyAction::Ease && interp.is_none() {
        return Err("ease needs ease (linear, hold, ease_in, ease_out, ease_in_out or bezier)".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        // A transition's parameter.
        if a.item.trim().starts_with('x') {
            if a.effect.is_some() {
                return Err("a transition has its parameters directly; leave effect out".into());
            }
            let xid: TransitionId = a.item.trim().parse().map_err(|_| format!("bad transition id {}", a.item))?;
            let (seq, x) = p.sequences.iter().find_map(|s| s.tracks().flat_map(|t| t.transitions.iter()).find(|x| x.id == xid).map(|x| (s.id, x.clone()))).ok_or_else(|| format!("no transition {xid}"))?;
            let pr = x.params.get(&a.param).cloned().ok_or_else(|| format!("{xid} has no parameter {}", a.param))?;
            let start = x.range().start;
            let rate = rate_of(p, seq);
            let dur = x.duration;
            let loc = move |s: f64| -> Result<Time, String> {
                let t = Time::from_secs(s.max(0.0)).round_frame(rate);
                if t < start || t > start + dur {
                    return Err(format!("{s:.3}s is outside {xid}"));
                }
                Ok(t - start)
            };
            let (pr, msg) = edit_param(pr, &a, &loc, interp)?;
            p.set_transition_param(seq, xid, &a.param, pr).map_err(e2s)?;
            return Ok(Done::new(seq, format!("{xid} {}: {msg}", a.param)));
        }
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let eff = a.effect.as_deref().ok_or("give effect (or an x id for a transition)")?;
        let (target, eid, kind) = resolve_effect(p, seq, id, eff)?;
        let pr = p.seq(seq).map_err(e2s)?.item(target).and_then(|i| i.effects.iter().find(|e| e.id == eid)).and_then(|e| e.params.get(&a.param)).cloned().ok_or_else(|| format!("{kind} has no parameter {} (list_effects shows them)", a.param))?;
        let snap = p.clone();
        let loc = move |s: f64| local(&snap, seq, target, s);
        let (pr, msg) = edit_param(pr, &a, &loc, interp)?;
        let n = pr.keys.len();
        p.set_param_full(seq, target, eid, &a.param, pr).map_err(e2s)?;
        Ok(Done::new(seq, format!("{target} {}.{}: {msg}", kind.trim_start_matches("razor."), a.param)).touch([target]).with("keys_on_param", json!(n)))
    }))
}

// ---------------------------------------------------------------- audio fades ----

const FADE_KIND: &str = "razor.transition.audio_crossfade";

/// The fade transition on a clip's head or tail: an audio transition on that edge with no clip
/// butted against it (the timeline's fade handles).
fn fade_on(track: &Track, item: &Item, head: bool) -> Option<TransitionId> {
    let edge = if head { item.start } else { item.end() };
    if track.items.iter().any(|o| o.id != item.id && if head { o.end() == edge } else { o.start == edge }) {
        return None;
    }
    track.transitions.iter().find(|x| x.at == edge && registry::get(&x.kind).map(|d| d.kind == registry::EffectKind::AudioTransition).unwrap_or(false)).map(|x| x.id)
}

/// Set one fade like the timeline's handle: zero removes it.
fn set_fade(p: &mut Project, seq: SequenceId, item: ItemId, head: bool, d: Time) -> Result<(), String> {
    let s = p.seq(seq).map_err(e2s)?;
    let track = s.track_of(item).ok_or_else(|| format!("no item {item}"))?;
    let it = s.item(item).unwrap();
    let edge = if head { it.start } else { it.end() };
    if track.items.iter().any(|o| o.id != item && if head { o.end() == edge } else { o.start == edge }) {
        return Err(format!("a clip is butted against the {} of {item}: use add_transition for a crossfade there", if head { "head" } else { "tail" }));
    }
    let other = fade_on(track, it, !head).and_then(|x| track.transitions.iter().find(|t| t.id == x)).map(|t| t.duration).unwrap_or(Time::ZERO);
    let d = d.clamp(Time::ZERO, (it.duration - other).max(Time::ZERO));
    let (tid, existing) = (track.id, fade_on(track, it, head));
    match (existing, d > Time::ZERO) {
        (Some(x), true) => p.set_transition(seq, x, Some(d), None, None).map_err(e2s),
        (Some(x), false) => p.remove_transition(seq, x).map_err(e2s),
        (None, true) => {
            let align = if head { TransitionAlign::StartAtCut } else { TransitionAlign::EndAtCut };
            p.add_transition(seq, tid, edge, FADE_KIND, d, align).map(|_| ()).map_err(e2s)
        }
        (None, false) => Ok(()),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AudioFade {
    /// Audio items (a video item means its linked sound).
    items: Vec<String>,
    /// Fade-in seconds; 0 removes it.
    #[serde(default)]
    fade_in: Option<f64>,
    /// Fade-out seconds; 0 removes it.
    #[serde(default)]
    fade_out: Option<f64>,
}

pub(crate) fn audio_fade(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AudioFade = parse("audio_fade", args)?;
    if a.fade_in.is_none() && a.fade_out.is_none() {
        return Err("give fade_in and/or fade_out seconds (0 removes a fade)".into());
    }
    for x in [a.fade_in, a.fade_out].into_iter().flatten() {
        if !(0.0..=600.0).contains(&x) {
            return Err("fades must be 0 to 600 seconds".into());
        }
    }
    if a.items.is_empty() {
        return Err("give the items".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let ids = super::edit::ids_of(&a.items)?;
        let seq = super::edit::seq_for_items(p, &ids)?;
        let mut targets = Vec::new();
        {
            let s = p.seq(seq).map_err(e2s)?;
            for id in &ids {
                let mut cands = vec![*id];
                cands.extend(super::edit::partners(p, seq, *id));
                for c in cands {
                    if s.track_of(c).map(|t| t.kind == TrackKind::Audio).unwrap_or(false) && !targets.contains(&c) {
                        targets.push(c);
                    }
                }
            }
        }
        if targets.is_empty() {
            return Err("none of those items has sound".into());
        }
        let mut notes = Vec::new();
        for t in &targets {
            let dur = super::edit::item_ref(p, seq, *t)?.duration;
            if let (Some(i), Some(o)) = (a.fade_in, a.fade_out) {
                if i + o > dur.secs() + 1e-6 {
                    return Err(format!("{t} is only {:.2}s long; fades of {i}s + {o}s don't fit", dur.secs()));
                }
            }
            if let Some(x) = a.fade_out {
                set_fade(p, seq, *t, false, if x > 0.0 { length(p, seq, x)? } else { Time::ZERO })?;
            }
            if let Some(x) = a.fade_in {
                set_fade(p, seq, *t, true, if x > 0.0 { length(p, seq, x)? } else { Time::ZERO })?;
            }
            let s = p.seq(seq).map_err(e2s)?;
            let tr = s.track_of(*t).unwrap();
            let it = s.item(*t).unwrap();
            let len = |head| fade_on(tr, it, head).and_then(|x| tr.transitions.iter().find(|y| y.id == x)).map(|y| secs(y.duration)).unwrap_or(0.0);
            notes.push(json!({"item": t.to_string(), "fade_in": len(true), "fade_out": len(false)}));
        }
        Ok(Done::new(seq, format!("audio fades on {} item(s)", targets.len())).touch(targets).with("fades", J::Array(notes)))
    }))
}

// ---------------------------------------------------------------- volume keyframes ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VolumeKeys {
    /// Audio item (a video item means its linked sound).
    item: String,
    /// [[timeline seconds, dB], ...], linear between keys. dB -96..15.
    keys: Vec<[f64; 2]>,
    /// Replace existing volume keys only between the first and last key (default) or all of them.
    #[serde(default)]
    replace_all: bool,
}

pub(crate) fn volume_keyframes(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: VolumeKeys = parse("volume_keyframes", args)?;
    if a.keys.is_empty() {
        return Err("give at least one key [seconds, dB]".into());
    }
    for [t, db] in &a.keys {
        if !t.is_finite() || !(-96.0..=15.0).contains(db) {
            return Err(format!("key [{t}, {db}]: dB must be -96 to 15"));
        }
    }
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let target = {
            let s = p.seq(seq).map_err(e2s)?;
            if s.track_of(id).map(|t| t.kind == TrackKind::Audio).unwrap_or(false) {
                id
            } else {
                super::edit::partners(p, seq, id).into_iter().find(|q| s.track_of(*q).map(|t| t.kind == TrackKind::Audio).unwrap_or(false)).ok_or_else(|| format!("{id} has no sound"))?
            }
        };
        let mut keys = Vec::with_capacity(a.keys.len());
        for [t, db] in &a.keys {
            keys.push((local(p, seq, target, *t)?, *db));
        }
        keys.sort_by_key(|k| k.0);
        keys.dedup_by_key(|k| k.0);
        let span = if a.replace_all { Some(TimeRange::new(Time::ZERO, super::edit::item_ref(p, seq, target)?.duration)) } else { None };
        p.apply_volume_keys(seq, target, &keys, span).map_err(e2s)?;
        let n = super::edit::item_ref(p, seq, target)?.effect("razor.volume").and_then(|e| e.param("level")).map(|x| x.keys.len()).unwrap_or(0);
        Ok(Done::new(seq, format!("{} volume key(s) on {target}", keys.len())).touch([target]).with("keys_on_volume", json!(n)))
    }))
}
