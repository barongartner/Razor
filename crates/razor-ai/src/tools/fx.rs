//! Effects, keyframes, transitions and audio tools.

use super::edit::{partners, EdgeArg};
use super::media::timeline_words;
use super::*;

fn yes() -> bool {
    true
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddEffect {
    /// Item id.
    item: String,
    /// Registry id from list_effects, e.g. "razor.blur.gaussian".
    effect: String,
    /// Position in the effect stack (0 = first). Default: last.
    #[serde(default)]
    index: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveEffect {
    item: String,
    /// Effect id (e7) or registry id.
    effect: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetParam {
    item: String,
    /// Effect id (e7), registry id, or transform / opacity / volume / pan.
    effect: String,
    /// Parameter name from list_effects or get_item, e.g. "scale", "level", "radius".
    param: String,
    /// New value: number, true/false, "#rrggbb", [x, y], or a choice string.
    value: J,
    /// Timeline seconds of the keyframe to change, for keyframed parameters.
    #[serde(default)]
    at: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetKeyframe {
    item: String,
    /// Effect id (e7), registry id, or transform / opacity / volume / pan.
    effect: String,
    param: String,
    /// Timeline time of the keyframe, seconds (inside the item).
    at: f64,
    value: J,
    /// Easing into the next keyframe: linear (default), hold, ease_in, ease_out, ease_in_out, bezier.
    #[serde(default)]
    interp: Option<super::keys::EaseArg>,
    /// With interp bezier: CSS cubic-bezier control points [x1, y1, x2, y2].
    #[serde(default)]
    bezier: Option<[f64; 4]>,
}

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AlignArg {
    Center,
    Start,
    End,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddTransition {
    /// Item whose head or tail gets the transition.
    #[serde(default)]
    item: Option<String>,
    /// head or tail of item.
    #[serde(default)]
    edge: Option<EdgeArg>,
    /// Track name or id (instead of item).
    #[serde(default)]
    track: Option<String>,
    /// Timeline time of the cut (with track).
    #[serde(default)]
    at: Option<f64>,
    /// Registry id or short name, e.g. "cross_dissolve". Default per track kind.
    #[serde(default)]
    kind: Option<String>,
    /// Seconds. Default 0.5.
    #[serde(default)]
    duration: Option<f64>,
    /// center (default, straddles the cut), start (begins at the cut) or end (ends at it).
    #[serde(default)]
    align: Option<AlignArg>,
    /// Also crossfade linked audio at the same cut. Default true.
    #[serde(default = "yes")]
    audio: bool,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetVolume {
    /// Items (video items use their linked audio).
    items: Vec<String>,
    /// Level in dB, -96 to 15. 0 = as recorded.
    db: f64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Fade {
    items: Vec<String>,
    /// Fade-in length, seconds.
    #[serde(default)]
    fade_in: Option<f64>,
    /// Fade-out length, seconds.
    #[serde(default)]
    fade_out: Option<f64>,
    /// Include linked items (fade picture and sound together). Default true.
    #[serde(default = "yes")]
    linked: bool,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DetectArg {
    Auto,
    Transcript,
    Level,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DuckMusic {
    /// Music: item ids and/or track names, e.g. ["A2"].
    music: Vec<String>,
    /// Speech: item ids and/or track names. Default: every other audio item.
    #[serde(default)]
    speech: Option<Vec<String>>,
    /// How far to lower the music under speech, dB. Default -12.
    #[serde(default)]
    amount_db: Option<f64>,
    /// Seconds to ramp down before speech starts. Default 0.25.
    #[serde(default)]
    attack: Option<f64>,
    /// Seconds to ramp back up after speech ends. Default 0.6.
    #[serde(default)]
    release: Option<f64>,
    /// Pauses in speech shorter than this stay ducked, seconds. Default 1.2.
    #[serde(default)]
    min_gap: Option<f64>,
    /// Where the talking is: transcript words, level (the speech mixed alone, louder than threshold_db), or auto (transcripts, else level).
    #[serde(default)]
    detect: Option<DetectArg>,
    /// Level detection threshold, dBFS. Default -40.
    #[serde(default)]
    threshold_db: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

/// Find the effect `r` names on `item`, or (for kinds) on a linked partner that has it.
pub(crate) fn resolve_effect(p: &Project, seq: SequenceId, item: ItemId, r: &str) -> Result<(ItemId, EffectId, String), String> {
    let s = p.seq(seq).map_err(e2s)?;
    let it = s.item(item).ok_or_else(|| format!("no item {item}"))?;
    if let Ok(eid) = r.trim().parse::<EffectId>() {
        if r.trim().starts_with('e') || r.trim().chars().all(|c| c.is_ascii_digit()) {
            if let Some(e) = it.effects.iter().find(|e| e.id == eid) {
                return Ok((item, e.id, e.kind.clone()));
            }
            for q in partners(p, seq, item) {
                if let Some(e) = s.item(q).and_then(|x| x.effects.iter().find(|e| e.id == eid)) {
                    return Ok((q, e.id, e.kind.clone()));
                }
            }
            return Err(format!("{item} has no effect {r} (get_item lists them)"));
        }
    }
    let kind = effect_kind(r);
    if let Some(e) = it.effect(&kind) {
        return Ok((item, e.id, kind));
    }
    for q in partners(p, seq, item) {
        if let Some(e) = s.item(q).and_then(|x| x.effect(&kind)) {
            return Ok((q, e.id, kind));
        }
    }
    Err(format!("{item} has no {kind} effect (add_effect first, or check get_item)"))
}

/// Item-local time for a timeline time, clamped to the item.
pub(crate) fn local(p: &Project, seq: SequenceId, item: ItemId, t: f64) -> Result<Time, String> {
    let it = p.seq(seq).map_err(e2s)?.item(item).ok_or_else(|| format!("no item {item}"))?;
    let tl = at(p, seq, t)?;
    if tl < it.start || tl > it.end() {
        return Err(format!("{t:.3}s is outside {item} ({:.3}s to {:.3}s)", it.start.secs(), it.end().secs()));
    }
    Ok((tl - it.start).clamp(Time::ZERO, it.duration))
}

pub(crate) fn add_effect(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddEffect = parse("add_effect", args)?;
    let kind = effect_kind(&a.effect);
    let d = registry::get(&kind).ok_or_else(|| format!("no effect {kind} (list_effects shows the ids)"))?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        // Audio effects on a video item go to its linked audio.
        let mut target = id;
        if d.kind == registry::EffectKind::Audio {
            let s = p.seq(seq).map_err(e2s)?;
            if s.track_of(id).map(|t| t.kind == TrackKind::Video).unwrap_or(false) {
                target = partners(p, seq, id).into_iter().find(|q| s.track_of(*q).map(|t| t.kind == TrackKind::Audio).unwrap_or(false)).ok_or_else(|| format!("{id} has no linked audio for an audio effect"))?;
            }
        }
        let eid = p.add_effect(seq, target, &kind, a.index).map_err(e2s)?;
        Ok(Done::new(seq, format!("added {} to {target}", d.name)).touch([target]).with("effect", json!(eid.to_string())).with("params", read::effect_json(d)["params"].clone()))
    }))
}

pub(crate) fn remove_effect(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: RemoveEffect = parse("remove_effect", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let (target, eid, kind) = resolve_effect(p, seq, id, &a.effect)?;
        if INTRINSIC.contains(&kind.as_str()) {
            return Err(format!("{kind} is built into every item; set its parameters instead"));
        }
        p.remove_effect(seq, target, eid).map_err(e2s)?;
        Ok(Done::new(seq, format!("removed {kind} from {target}")).touch([target]))
    }))
}

pub(crate) fn set_param(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: SetParam = parse("set_param", args)?;
    let v = to_value(&a.value)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let (target, eid, kind) = resolve_effect(p, seq, id, &a.effect)?;
        let when = match a.at {
            Some(t) => Some(local(p, seq, target, t)?),
            None => None,
        };
        p.set_param(seq, target, eid, &a.param, v.clone(), when).map_err(e2s)?;
        let it = p.seq(seq).map_err(e2s)?.item(target).unwrap();
        let pr = it.effect_by_id(eid).and_then(|e| e.param(&a.param)).unwrap();
        let mut d = Done::new(seq, format!("{target} {}.{} = {}", kind.trim_start_matches("razor."), a.param, a.value)).touch([target]);
        if pr.animated() && when.is_none() {
            d = d.with("note", json!("this parameter is keyframed, so the static value is ignored; pass at to edit a keyframe or use set_keyframe"));
        }
        Ok(d.with("value", from_value(&pr.eval(when.unwrap_or(Time::ZERO)))))
    }))
}

trait EffectById {
    fn effect_by_id(&self, id: EffectId) -> Option<&EffectInstance>;
}
impl EffectById for Item {
    fn effect_by_id(&self, id: EffectId) -> Option<&EffectInstance> {
        self.effects.iter().find(|e| e.id == id)
    }
}

pub(crate) fn set_keyframe(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: SetKeyframe = parse("set_keyframe", args)?;
    let v = to_value(&a.value)?;
    if a.bezier.is_some() && a.interp != Some(super::keys::EaseArg::Bezier) {
        return Err("bezier goes with interp: \"bezier\"".into());
    }
    let interp = super::keys::easing(a.interp.unwrap_or(super::keys::EaseArg::Linear), a.bezier)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let (target, eid, kind) = resolve_effect(p, seq, id, &a.effect)?;
        let t = local(p, seq, target, a.at)?;
        p.set_keyframe(seq, target, eid, &a.param, t, v, interp).map_err(e2s)?;
        let n = p.seq(seq).map_err(e2s)?.item(target).and_then(|i| i.effect_by_id(eid)).and_then(|e| e.param(&a.param)).map(|x| x.keys.len()).unwrap_or(0);
        Ok(Done::new(seq, format!("keyframe {target} {}.{} at {:.2}s", kind.trim_start_matches("razor."), a.param, a.at)).touch([target]).with("keys_on_param", json!(n)))
    }))
}

pub(crate) fn add_transition(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddTransition = parse("add_transition", args)?;
    if a.item.is_some() != a.edge.is_some() && a.track.is_none() {
        return Err("give item and edge, or track and at".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let (seq, track, cut) = match (&a.item, a.edge, &a.track, a.at) {
            (Some(i), Some(e), _, _) => {
                let id = parse_item(i)?;
                let seq = seq_with_item(p, None, id)?;
                let s = p.seq(seq).map_err(e2s)?;
                let it = s.item(id).unwrap();
                (seq, s.track_of(id).unwrap().id, if e == EdgeArg::Head { it.start } else { it.end() })
            }
            (_, _, Some(t), Some(x)) => {
                let seq = seq_of(p, a.sequence.as_deref())?;
                (seq, track_ref(p, seq, t, false)?, at(p, seq, x)?)
            }
            _ => return Err("give item and edge, or track and at".into()),
        };
        let tkind = p.seq(seq).map_err(e2s)?.track(track).unwrap().kind;
        let kind = match &a.kind {
            Some(k) => effect_kind(k),
            None if tkind == TrackKind::Video => "razor.transition.cross_dissolve".into(),
            None => "razor.transition.audio_crossfade".into(),
        };
        let dur = length(p, seq, a.duration.unwrap_or(0.5))?;
        let align = match a.align.unwrap_or(AlignArg::Center) {
            AlignArg::Center => TransitionAlign::Center,
            AlignArg::Start => TransitionAlign::StartAtCut,
            AlignArg::End => TransitionAlign::EndAtCut,
        };
        let xid = p.add_transition(seq, track, cut, &kind, dur, align).map_err(e2s)?;
        let s = p.seq(seq).map_err(e2s)?;
        let edge_items: Vec<ItemId> = s.track(track).unwrap().items.iter().filter(|i| i.start == cut || i.end() == cut).map(|i| i.id).collect();
        let mut new = vec![json!(xid.to_string())];
        let mut touched = edge_items.clone();
        if a.audio && tkind == TrackKind::Video {
            let mut audio_tracks: Vec<TrackId> = Vec::new();
            for id in &edge_items {
                for q in partners(p, seq, *id) {
                    let s = p.seq(seq).map_err(e2s)?;
                    let (Some(t), Some(qi)) = (s.track_of(q), s.item(q)) else { continue };
                    if t.kind == TrackKind::Audio && (qi.start == cut || qi.end() == cut) && !audio_tracks.contains(&t.id) {
                        audio_tracks.push(t.id);
                        touched.push(q);
                    }
                }
            }
            for t in audio_tracks {
                if let Ok(x) = p.add_transition(seq, t, cut, "razor.transition.audio_crossfade", dur, align) {
                    new.push(json!(x.to_string()));
                }
            }
        }
        Ok(Done::new(seq, format!("{} at {:.2}s ({:.2}s)", kind.trim_start_matches("razor.transition."), cut.secs(), dur.secs())).touch(touched).with("new", J::Array(new)))
    }))
}

/// Video items resolve to their linked audio items for sound tools.
fn sound_items(p: &Project, seq: SequenceId, ids: &[ItemId]) -> Vec<ItemId> {
    let s = p.sequence(seq).unwrap();
    let mut out = Vec::new();
    for id in ids {
        let mut cands = vec![*id];
        cands.extend(partners(p, seq, *id));
        for c in cands {
            if s.item(c).and_then(|i| i.effect("razor.volume")).is_some() && !out.contains(&c) {
                out.push(c);
            }
        }
    }
    out
}

pub(crate) fn set_volume(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: SetVolume = parse("set_volume", args)?;
    if !(-96.0..=15.0).contains(&a.db) {
        return Err("db must be -96 to 15".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let ids: Vec<ItemId> = a.items.iter().map(|s| parse_item(s)).collect::<Result<_, _>>()?;
        let seq = seq_with_item(p, None, *ids.first().ok_or("no items given")?)?;
        let targets = sound_items(p, seq, &ids);
        if targets.is_empty() {
            return Err("none of those items has sound".into());
        }
        for t in &targets {
            p.update_item(seq, *t, |it| {
                if let Some(e) = it.effect_mut("razor.volume") {
                    if let Some(pr) = e.params.get_mut("level") {
                        if pr.animated() {
                            // Keep the shape (ducking, fades): move every key so the loudest one
                            // lands on the new level.
                            let top = pr.keys.iter().map(|k| k.v.f()).fold(f64::MIN, f64::max);
                            let d = a.db - top;
                            for k in &mut pr.keys {
                                k.v = Value::Float((k.v.f() + d).clamp(-96.0, 15.0));
                            }
                        }
                        pr.value = Value::Float(a.db);
                    }
                }
            })
            .map_err(e2s)?;
        }
        Ok(Done::new(seq, format!("volume {} dB on {} item(s)", r3(a.db), targets.len())).touch(targets))
    }))
}

pub(crate) fn fade(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Fade = parse("fade", args)?;
    let fin = a.fade_in.unwrap_or(0.0);
    let fout = a.fade_out.unwrap_or(0.0);
    if fin <= 0.0 && fout <= 0.0 {
        return Err("give fade_in and/or fade_out in seconds".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let ids: Vec<ItemId> = a.items.iter().map(|s| parse_item(s)).collect::<Result<_, _>>()?;
        let seq = seq_with_item(p, None, *ids.first().ok_or("no items given")?)?;
        let ids = if a.linked { p.expand_linked(seq, &ids) } else { ids };
        let frame = rate_of(p, seq).frame_duration();
        let mut touched = Vec::new();
        for id in &ids {
            let it = p.seq(seq).map_err(e2s)?.item(*id).ok_or_else(|| format!("no item {id}"))?.clone();
            let (kind, param, floor) = if it.effect("razor.opacity").is_some() {
                ("razor.opacity", "opacity", 0.0)
            } else if it.effect("razor.volume").is_some() {
                ("razor.volume", "level", -60.0)
            } else {
                continue;
            };
            let e = it.effect(kind).unwrap();
            let pr = e.param(param).unwrap();
            let last = (it.duration - frame).max(Time::ZERO);
            let din = if fin > 0.0 { length(p, seq, fin)? } else { Time::ZERO };
            let dout = if fout > 0.0 { length(p, seq, fout)? } else { Time::ZERO };
            if din + dout > it.duration {
                return Err(format!("{id} is only {:.2}s long; fades of {fin}s + {fout}s don't fit", it.duration.secs()));
            }
            let eid = e.id;
            if din > Time::ZERO {
                let full = pr.eval(din);
                p.set_keyframe(seq, *id, eid, param, Time::ZERO, Value::Float(floor), Interp::Linear).map_err(e2s)?;
                p.set_keyframe(seq, *id, eid, param, din, full, Interp::Linear).map_err(e2s)?;
            }
            if dout > Time::ZERO {
                let full = pr.eval(last - dout);
                p.set_keyframe(seq, *id, eid, param, last - dout, full, Interp::Linear).map_err(e2s)?;
                p.set_keyframe(seq, *id, eid, param, last, Value::Float(floor), Interp::Linear).map_err(e2s)?;
            }
            touched.push(*id);
        }
        if touched.is_empty() {
            return Err("none of those items has opacity or volume to fade".into());
        }
        Ok(Done::new(seq, format!("faded {} item(s) (in {fin}s, out {fout}s)", touched.len())).touch(touched))
    }))
}

/// Item ids from a mix of item ids and track names.
fn items_or_tracks(s: &Sequence, refs: &[String]) -> Result<Vec<ItemId>, String> {
    let mut out = Vec::new();
    for r in refs {
        if let Some(t) = track_lookup(s, r) {
            out.extend(s.track(t).unwrap().items.iter().map(|i| i.id));
        } else {
            let id = parse_item(r)?;
            if s.item(id).is_none() {
                return Err(format!("{r} is neither a track nor an item in {}", s.id));
            }
            out.push(id);
        }
    }
    Ok(out)
}

/// Talking regions on the timeline from the speech items' level: the sequence mixed with only
/// those items audible (what Audio > Auto Duck renders), then razor-audio's activity detector.
fn speech_by_level(ctx: &Ctx, p: &Arc<Project>, seq: SequenceId, speech: &[ItemId], threshold_db: f64) -> Result<Vec<TimeRange>, String> {
    let mut only = (**p).clone();
    let s = only.seq_mut(seq).map_err(e2s)?;
    let mut end = Time::ZERO;
    for t in s.audio_tracks.iter_mut() {
        t.solo = false;
        for it in t.items.iter_mut() {
            if speech.contains(&it.id) {
                end = end.max(it.end());
            } else {
                it.enabled = false;
            }
        }
    }
    s.master_effects.clear();
    s.master_volume_db = 0.0;
    if end <= Time::ZERO {
        return Err("no speech items to listen to".into());
    }
    let only = Arc::new(only);
    let range = TimeRange::new(Time::ZERO, end);
    let graph = razor_core::resolve_audio(&only, seq, range).ok_or("nothing in the speech items sounds")?;
    let provider = ctx.host.audio_provider(only.clone()).ok_or("this editor can't decode audio here, so speech can only come from transcripts")?;
    let samples = razor_audio::offline::render_offline(&graph, range, &*provider);
    Ok(razor_audio::duck::detect_activity(&samples, graph.sample_rate, graph.channels as usize, threshold_db, Time::from_millis(300), Time::from_millis(250)))
}

pub(crate) fn duck_music(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: DuckMusic = parse("duck_music", args)?;
    let amount = a.amount_db.unwrap_or(-12.0);
    if !(-60.0..=0.0).contains(&amount) {
        return Err("amount_db must be -60 to 0".into());
    }
    let threshold = a.threshold_db.unwrap_or(-40.0);
    if !(-90.0..=0.0).contains(&threshold) {
        return Err("threshold_db must be -90 to 0".into());
    }
    let defaults = razor_audio::DuckParams::default();
    let secs_or = |x: Option<f64>, d: Time, what: &str| -> Result<Time, String> {
        match x {
            Some(v) if !(0.0..=10.0).contains(&v) => Err(format!("{what} must be 0 to 10 seconds")),
            Some(v) => Ok(Time::from_secs(v)),
            None => Ok(d),
        }
    };
    let params = razor_audio::DuckParams {
        amount_db: amount,
        fade_down: secs_or(a.attack, defaults.fade_down, "attack")?,
        fade_up: secs_or(a.release, defaults.fade_up, "release")?,
        min_gap: secs_or(a.min_gap, defaults.min_gap, "min_gap")?,
    };
    // Work out the speech regions from a snapshot, outside the project lock.
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    let music_refs = items_or_tracks(s, &a.music)?;
    let music = sound_items(&p, seq, &music_refs);
    if music.is_empty() {
        return Err("no music items with sound found in music".into());
    }
    let music_links: Vec<LinkId> = music.iter().filter_map(|m| s.item(*m).and_then(|i| i.link)).collect();
    let not_music = |id: ItemId| !music.contains(&id) && !s.item(id).and_then(|i| i.link).map(|l| music_links.contains(&l)).unwrap_or(false);
    let only = match &a.speech {
        Some(refs) => Some(items_or_tracks(s, refs)?),
        None => None,
    };
    let detect = a.detect.unwrap_or(DetectArg::Auto);
    let mut regions: Vec<TimeRange> = Vec::new();
    let mut how = "transcripts";
    let mut notes = Vec::new();
    if detect != DetectArg::Level {
        let (words, n) = timeline_words(ctx, &p, s, only.as_deref())?;
        notes = n;
        regions = words.iter().filter(|w| not_music(w.item)).map(|w| TimeRange::new(Time::from_secs(w.start.max(0.0)), Time::from_secs(w.end.max(w.start)))).collect();
    }
    if regions.is_empty() && detect != DetectArg::Transcript {
        let speech: Vec<ItemId> = match &only {
            Some(ids) => sound_items(&p, seq, ids),
            None => s.audio_tracks.iter().flat_map(|t| t.items.iter()).map(|i| i.id).collect(),
        }
        .into_iter()
        .filter(|i| not_music(*i))
        .collect();
        match speech_by_level(ctx, &p, seq, &speech, threshold) {
            Ok(r) => {
                regions = r;
                how = "speech level";
            }
            Err(e) if detect == DetectArg::Level => return Err(e),
            Err(e) => notes.push(e),
        }
    }
    if regions.is_empty() {
        let mut m = "no speech found to duck under (needs transcripts, or speech louder than threshold_db)".to_string();
        if !notes.is_empty() {
            m.push_str(&format!(": {}", notes.join("; ")));
        }
        return Err(m);
    }
    let n_regions = razor_audio::duck::merge_regions(&regions, params.min_gap.max(params.fade_down + params.fade_up)).len();
    Ok(Box::new(move |p: &mut Project| {
        let s = p.seq(seq).map_err(e2s)?;
        let targets: Vec<razor_audio::DuckTarget> = music
            .iter()
            .filter_map(|id| s.item(*id))
            .map(|i| {
                let base = i.effect("razor.volume").and_then(|e| e.param("level")).map(|p| if p.animated() { p.keys.iter().map(|k| k.v.f()).fold(f64::MIN, f64::max) } else { p.value.f() }).unwrap_or(0.0);
                razor_audio::DuckTarget { item: i.id, start: i.start, duration: i.duration, base_db: base }
            })
            .collect();
        let ducks = razor_audio::auto_duck(&regions, &targets, &params);
        if ducks.is_empty() {
            return Err("the music items don't overlap any speech".into());
        }
        let mut touched = Vec::new();
        for d in &ducks {
            p.apply_volume_keys(seq, d.item, &d.keys, Some(d.span)).map_err(e2s)?;
            touched.push(d.item);
        }
        Ok(Done::new(seq, format!("ducked {} music item(s) by {} dB under {n_regions} speech stretch(es) found by {how}", touched.len(), r3(amount))).touch(touched).with("speech_regions", json!(n_regions)))
    }))
}
