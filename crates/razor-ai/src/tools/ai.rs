//! Footage search (razor-search), Auto Reframe (razor-reframe), AI masks (razor-segment) and
//! audio finishing: loudness normalization (razor-audio), Enhance Speech and Isolate Voice
//! (razor-enhance). The helper-backed parts go through `Ctx::services`.

use super::smart::sound_side;
use super::*;
use razor_core::matte::{MatteKind, MattePoint, MatteRefine};
use std::collections::HashMap;

// ---------------------------------------------------------------- search ----

/// razor-search's own schema for `search_footage`.
pub(crate) fn search_schema() -> Arc<Map<String, J>> {
    match razor_search::tool::schema() {
        J::Object(o) => Arc::new(o),
        _ => Arc::new(Map::new()),
    }
}

pub(crate) fn search_footage(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let p = ctx.host.project();
    ctx.services.search_footage(&p, &args).map(Reply::json)
}

// ---------------------------------------------------------------- reframe ----

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CameraArg {
    // Smooth pans after the subject.
    Follow,
    // Locked off; moves only when the subject leaves frame (talking heads).
    Tripod,
    // Follows the group of players with fast pans.
    Sports,
}

fn reframe_opts(m: Option<CameraArg>) -> razor_reframe::ReframeOptions {
    match m.unwrap_or(CameraArg::Follow) {
        CameraArg::Follow => razor_reframe::ReframeOptions::default(),
        CameraArg::Tripod => razor_reframe::ReframeOptions::talking_head(),
        CameraArg::Sports => razor_reframe::ReframeOptions::sports(),
    }
}

fn aspect(s: &str) -> Result<razor_reframe::Aspect, String> {
    razor_reframe::Aspect::parse(s).ok_or_else(|| format!("bad aspect {s:?}; use 9:16, 1:1, 4:5 or 16:9"))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReframeSequence {
    /// "9:16", "1:1", "4:5" or "16:9".
    aspect: String,
    /// follow (default), tripod (locked off, talking heads) or sports (the group, fast pans).
    #[serde(default)]
    mode: Option<CameraArg>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReframeClip {
    /// Video clip.
    item: String,
    /// Default: the canvas's. Another one changes the canvas.
    #[serde(default)]
    aspect: Option<String>,
    /// As in reframe_sequence.
    #[serde(default)]
    mode: Option<CameraArg>,
}

/// Media of the video clips on a sequence's video tracks.
fn video_media(s: &Sequence) -> Vec<MediaId> {
    let mut out = Vec::new();
    for it in s.video_tracks.iter().flat_map(|t| t.items.iter()) {
        if let ItemKind::Media { media, stream: Stream::Video, .. } = &it.kind
            && !out.contains(media)
        {
            out.push(*media);
        }
    }
    out
}

type Subjects = HashMap<MediaId, crate::services::Subject>;

fn record(p: &mut Project, found: &Subjects) {
    for (m, (_, path)) in found {
        if let Some(path) = path {
            razor_reframe::record_analysis(p, *m, path);
        }
    }
}

pub(crate) fn reframe_sequence(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: ReframeSequence = parse("reframe_sequence", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let asp = aspect(&a.aspect)?;
    let opts = reframe_opts(a.mode);
    // Detection runs on the helper, once per file; reframing itself is instant.
    let (found, errors) = crate::services::subjects(&*ctx.services, &p, video_media(p.seq(seq).map_err(e2s)?));
    Ok(Box::new(move |p: &mut Project| {
        record(p, &found);
        let r = razor_reframe::reframe_sequence(p, seq, asp, &opts, &|_, m| found.get(&m).map(|x| x.0.clone())).map_err(e2s)?;
        p.active_sequence = Some(r.sequence);
        let s = p.seq(r.sequence).map_err(e2s)?;
        let mut d = Done::new(r.sequence, format!("reframed to {} as {} ({}x{}): {} clips follow the subject, {} centered", asp.label(), s.name, s.settings.width, s.settings.height, r.reframed.len(), r.centered.len()))
            .touch(r.reframed.iter().map(|x| x.item))
            .with("sequence", json!(r.sequence.to_string()))
            .with("note", json!("the reframed copy is now the active sequence; the original is unchanged"));
        if !r.centered.is_empty() {
            d = d.with("centered", json!(r.centered.iter().take(12).map(|(i, why)| format!("{i}: {why}")).collect::<Vec<_>>()));
        }
        if !errors.is_empty() {
            d = d.with("detection_failed", json!(errors));
        }
        Ok(d)
    }))
}

pub(crate) fn reframe_clip(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: ReframeClip = parse("reframe_clip", args)?;
    let p = ctx.host.project();
    let item = parse_item(&a.item)?;
    let seq = seq_with_item(&p, None, item)?;
    let s = p.seq(seq).map_err(e2s)?;
    let it = s.item(item).ok_or("no item")?;
    let ItemKind::Media { media, stream: Stream::Video, .. } = &it.kind else { return Err(format!("{item} is not a video clip")) };
    let media = *media;
    let canvas = match a.aspect.as_deref() {
        Some(x) => {
            let asp = aspect(x)?;
            let (w, h) = asp.canvas(&s.settings);
            let cur = s.settings.width as f64 / s.settings.height.max(1) as f64;
            if (cur - asp.ratio()).abs() > 0.01 { Some((w, h)) } else { None }
        }
        None => None,
    };
    let opts = reframe_opts(a.mode);
    let (a0, path) = ctx.services.subject(&p, media)?;
    Ok(Box::new(move |p: &mut Project| {
        if let Some(path) = &path {
            razor_reframe::record_analysis(p, media, path);
        }
        if let Some((w, h)) = canvas {
            let s = p.seq_mut(seq).map_err(e2s)?;
            s.settings.width = w;
            s.settings.height = h;
        }
        let r = razor_reframe::reframe_item(p, seq, item, &a0, &opts).map_err(e2s)?;
        let mut d = Done::new(seq, format!("reframed {item}: {} shots, {} position keys", r.shots, r.position_keys))
            .touch([item])
            .with("coverage", json!(r3(r.coverage)))
            .with("max_error_px", json!(r3(r.max_error_px)));
        if let Some((w, h)) = canvas {
            d = d.with("canvas", json!([w, h]));
        }
        Ok(d)
    }))
}

// ---------------------------------------------------------------- masks ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MaskPerson {
    item: String,
    /// Effect the mask limits: an id on the clip (e7) or one to add ("razor.blur.gaussian"). Default opacity: a cutout.
    #[serde(default)]
    effect: Option<String>,
    /// Everything but the mask.
    #[serde(default)]
    invert: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MaskObject {
    /// Video clip.
    item: String,
    /// Timeline time of the frame the points are on.
    at: f64,
    /// On the object, [[x, y], ...], 0..1.
    points: Vec<[f64; 2]>,
    /// Points to leave out.
    #[serde(default)]
    exclude: Option<Vec<[f64; 2]>>,
    /// Box [x, y, w, h], 0..1.
    #[serde(default)]
    rect: Option<[f64; 4]>,
    /// As in mask_person.
    #[serde(default)]
    effect: Option<String>,
    #[serde(default)]
    invert: bool,
}

/// The picture side of an item.
fn video_side(s: &Sequence, item: ItemId) -> Result<ItemId, String> {
    let it = s.item(item).ok_or_else(|| format!("no item {item}"))?;
    if s.video_tracks.iter().any(|t| t.items.iter().any(|i| i.id == item)) {
        return Ok(item);
    }
    it.link.and_then(|l| s.video_tracks.iter().flat_map(|t| t.items.iter()).find(|i| i.link == Some(l)).map(|i| i.id)).ok_or_else(|| format!("{item} has no picture to mask"))
}

fn masked(ctx: &Ctx, item: &str, effect: Option<String>, invert: bool, kind: MatteKind, clicks: Option<(f64, Vec<MattePoint>, Option<[f64; 4]>)>) -> Result<Op, String> {
    let p = ctx.host.project();
    let item = parse_item(item)?;
    let seq = seq_with_item(&p, None, item)?;
    let s = p.seq(seq).map_err(e2s)?;
    let item = video_side(s, item)?;
    let it = s.item(item).expect("found");
    let clicks = match clicks {
        Some((t, pts, rect)) => {
            let local = at(&p, seq, t)? - it.start;
            if local < Time::ZERO || local >= it.duration {
                return Err(format!("at {t} is outside {item} ({:.2} to {:.2})", it.start.secs(), it.end().secs()));
            }
            Some((local, pts, rect))
        }
        None => None,
    };
    let refine = MatteRefine::suggested(kind);
    let req = razor_segment::SegmentRequest::for_item(&p, seq, item, kind, clicks, refine.clone()).map_err(|e| e.to_string())?;
    let prompt = req.prompt.clone();
    // Existing effect on the clip, or a kind to add.
    enum Target {
        Existing(EffectId),
        Add(String),
    }
    let target = match effect.as_deref().map(str::trim) {
        None | Some("") | Some("opacity") | Some("razor.opacity") => Target::Existing(it.effect("razor.opacity").map(|e| e.id).ok_or("the clip has no opacity effect")?),
        Some(e) if e.starts_with('e') && e[1..].chars().all(|c| c.is_ascii_digit()) => {
            let id: EffectId = e.parse().map_err(|_| format!("bad effect id {e}"))?;
            if !it.effects.iter().any(|x| x.id == id) {
                return Err(format!("{item} has no effect {e} (get_item lists them)"));
            }
            Target::Existing(id)
        }
        Some(k) => {
            let kind = effect_kind(k);
            match registry::get(&kind) {
                Some(d) if d.kind == registry::EffectKind::Video => Target::Add(kind),
                Some(_) => return Err(format!("{kind} is not a video effect")),
                None => return Err(format!("no effect {k} (list_effects)")),
            }
        }
    };
    // Runs on the render helper and blocks until the matte is back (or cached).
    let dir = ctx.services.segment(&p, req)?.to_string_lossy().into_owned();
    let what = if kind == MatteKind::Person { "person" } else { "object" };
    Ok(Box::new(move |p: &mut Project| {
        let (eid, shape) = match target {
            Target::Add(k) => p.add_matte_effect(seq, item, &k, &dir, prompt, refine, invert).map_err(e2s)?,
            Target::Existing(eid) => {
                let shape = p.add_matte_mask(seq, item, eid, &dir, prompt, refine, MaskMode::Add).map_err(e2s)?;
                if invert {
                    p.update_item(seq, item, |it| {
                        if let Some(sh) = it.effect_by_id_mut(eid).and_then(|e| e.mask.as_mut()).and_then(|m| m.shapes.get_mut(shape)) {
                            sh.invert = true;
                        }
                    })
                    .map_err(e2s)?;
                }
                (eid, shape)
            }
        };
        Ok(Done::new(seq, format!("{what} mask on {item}{}", if invert { " (inverted)" } else { "" })).touch([item]).with("effect", json!(eid.to_string())).with("shape", json!(shape)))
    }))
}

pub(crate) fn mask_person(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: MaskPerson = parse("mask_person", args)?;
    masked(ctx, &a.item, a.effect, a.invert, MatteKind::Person, None)
}

pub(crate) fn mask_object(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: MaskObject = parse("mask_object", args)?;
    if a.points.is_empty() && a.rect.is_none() {
        return Err("give points on the object or a rect around it".into());
    }
    let mut pts: Vec<MattePoint> = a.points.iter().map(|q| MattePoint { x: q[0].clamp(0.0, 1.0), y: q[1].clamp(0.0, 1.0), include: true }).collect();
    pts.extend(a.exclude.unwrap_or_default().iter().map(|q| MattePoint { x: q[0].clamp(0.0, 1.0), y: q[1].clamp(0.0, 1.0), include: false }));
    masked(ctx, &a.item, a.effect, a.invert, MatteKind::Object, Some((a.at, pts, a.rect)))
}

// ---------------------------------------------------------------- audio ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Normalize {
    /// Default -14 (social, YouTube); -16 podcasts, -23 broadcast.
    #[serde(default)]
    target_lufs: Option<f64>,
    /// Ceiling, dBTP. Default -1.
    #[serde(default)]
    true_peak: Option<f64>,
    /// Master limiter past the peak limit. Default true.
    #[serde(default)]
    limit: Option<bool>,
    #[serde(default)]
    sequence: Option<String>,
}

/// The master limiter normalize uses (an existing one, or a new one last in the chain) and its
/// input gain and ceiling, on `p`. Returns the limiter's effect id.
fn master_limiter(p: &mut Project, seq: SequenceId, input_db: f64, ceiling: f64) -> Result<EffectId, String> {
    use razor_core::ops::Bus;
    let have = p.seq(seq).map_err(e2s)?.master_effects.iter().find(|e| e.kind == "razor.audio.limiter").map(|e| e.id);
    let id = match have {
        Some(id) => id,
        None => p.add_bus_effect(seq, Bus::Master, "razor.audio.limiter", None).map_err(e2s)?,
    };
    p.set_bus_effect_enabled(seq, Bus::Master, id, true).map_err(e2s)?;
    p.set_bus_param(seq, Bus::Master, id, "input", Value::Float(input_db.clamp(0.0, 24.0)), None).map_err(e2s)?;
    p.set_bus_param(seq, Bus::Master, id, "ceiling", Value::Float(ceiling), None).map_err(e2s)?;
    Ok(id)
}

pub(crate) fn normalize_loudness(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Normalize = parse("normalize_loudness", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let target = a.target_lufs.unwrap_or(-14.0);
    if !(-40.0..=-5.0).contains(&target) {
        return Err("target_lufs must be -40 to -5".into());
    }
    let ceiling = a.true_peak.unwrap_or(-1.0).clamp(-9.0, 0.0);
    let s = p.seq(seq).map_err(e2s)?;
    let range = TimeRange::new(Time::ZERO, s.duration());
    if range.is_empty() {
        return Err("the sequence is empty".into());
    }
    let provider = ctx.host.audio_provider(p.clone()).ok_or("this editor can't measure audio here")?;
    let graph = razor_core::resolve_audio(&p, seq, range).ok_or("the sequence has no audio")?;
    let rep = razor_audio::loudness(&graph, range, &*provider);
    if !rep.integrated_lufs.is_finite() {
        return Err("the mix is silent; nothing to normalize".into());
    }
    let gain = razor_audio::normalize_gain_db(&rep, target, ceiling);
    let before = s.master_volume_db as f64;
    let after = (before + gain).clamp(-96.0, 24.0);
    let (lufs, peak) = (rep.integrated_lufs, rep.true_peak_db);
    // Held back by the peaks: the limiter sits before the master fader, so the fader goes to
    // 0 dB and the limiter's input gain does the lifting. Measured again with the limiter in
    // and corrected once, since limiting takes some loudness back.
    if lufs + gain < target - 0.5 && a.limit.unwrap_or(true) {
        let mut trial = (*p).clone();
        let mut input = target - (lufs - before);
        let mut reached = f64::NAN;
        for _ in 0..2 {
            master_limiter(&mut trial, seq, input, ceiling)?;
            trial.set_master_volume(seq, 0.0).map_err(e2s)?;
            let g = razor_core::resolve_audio(&trial, seq, range).ok_or("the sequence has no audio")?;
            reached = razor_audio::loudness(&g, range, &*provider).integrated_lufs;
            if !reached.is_finite() || (reached - target).abs() < 0.3 || input >= 24.0 {
                break;
            }
            input = (input + (target - reached)).clamp(0.0, 24.0);
        }
        return Ok(Box::new(move |p: &mut Project| {
            let id = master_limiter(p, seq, input, ceiling)?;
            p.set_master_volume(seq, 0.0).map_err(e2s)?;
            let mut d = Done::new(seq, format!("master limiter +{:.1} dB: {:.1} LUFS to {:.1}, peaks held at {ceiling} dBTP", input, lufs, reached))
                .with("measured_lufs", json!(r3(lufs)))
                .with("reached_lufs", json!(r3(reached)))
                .with("limiter", json!(id.to_string()))
                .with("limiter_input_db", json!(r3(input)));
            if reached < target - 1.0 {
                d = d.with("note", json!("still under target: the limiter is at its most; the mix is very dynamic"));
            }
            Ok(d)
        }));
    }
    Ok(Box::new(move |p: &mut Project| {
        p.set_master_volume(seq, after as f32).map_err(e2s)?;
        let mut d = Done::new(seq, format!("master {:+.1} dB: {:.1} LUFS to {:.1}", gain, lufs, lufs + gain))
            .with("measured_lufs", json!(r3(lufs)))
            .with("true_peak_db", json!(r3(peak)))
            .with("gain_db", json!(r3(gain)))
            .with("master_db", json!(r3(after)));
        if lufs + gain < target - 0.5 {
            d = d.with("note", json!(format!("held back by the {ceiling} dBTP peak ceiling (limit is off)")));
        }
        Ok(d)
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnhanceSpeech {
    items: Vec<String>,
    /// 0..100. Default 80.
    #[serde(default)]
    strength: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IsolateVoice {
    items: Vec<String>,
    /// Default 0.
    #[serde(default)]
    voice_db: Option<f64>,
    /// -96 removes it. Default -30.
    #[serde(default)]
    background_db: Option<f64>,
    /// fast (default) or best (cleaner, slower).
    #[serde(default)]
    quality: Option<String>,
}

/// Put (or reuse) an AI audio effect on each clip's sound and set its params, then queue the
/// helper render for what isn't cached yet.
fn ai_audio(ctx: &Ctx, refs: &[String], kind: &'static str, params: Vec<(&'static str, Value)>, label: &'static str) -> Result<Op, String> {
    let p = ctx.host.project();
    let first = parse_item(refs.first().ok_or("give at least one item")?)?;
    let seq = seq_with_item(&p, None, first)?;
    let s = p.seq(seq).map_err(e2s)?;
    let ids: Vec<ItemId> = refs.iter().map(|r| parse_item(r)).collect::<Result<_, _>>()?;
    for id in &ids {
        s.item(*id).ok_or_else(|| format!("no item {id} (call get_project)"))?;
    }
    let sound: Vec<ItemId> = sound_side(s, &ids).into_iter().filter(|i| s.audio_tracks.iter().any(|t| t.items.iter().any(|x| x.id == *i))).collect();
    if sound.is_empty() {
        return Err("none of those clips has sound".into());
    }
    let services = ctx.services.clone();
    Ok(Box::new(move |p: &mut Project| {
        for id in &sound {
            let existing = p.seq(seq).map_err(e2s)?.item(*id).and_then(|i| i.effect(kind)).map(|e| e.id);
            let eid = match existing {
                Some(e) => e,
                None => p.add_effect(seq, *id, kind, None).map_err(e2s)?,
            };
            for (name, v) in &params {
                p.set_param(seq, *id, eid, name, v.clone(), None).map_err(e2s)?;
            }
        }
        // Queue the helper render from the edited project (it returns at once).
        let queued = services.render_ai_audio(p).unwrap_or(0);
        let mut d = Done::new(seq, format!("{label} on {} clip(s)", sound.len())).touch(sound.iter().copied());
        d = d.with("render", json!(if queued > 0 { format!("{queued} render job(s) queued on the helper; the original plays until they finish") } else { "already rendered".to_string() }));
        Ok(d)
    }))
}

pub(crate) fn enhance_speech(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: EnhanceSpeech = parse("enhance_speech", args)?;
    let strength = a.strength.unwrap_or(80.0).clamp(0.0, 100.0);
    ai_audio(ctx, &a.items, "razor.audio.enhance_speech", vec![("strength", Value::Float(strength))], "Enhance Speech")
}

pub(crate) fn isolate_voice(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: IsolateVoice = parse("isolate_voice", args)?;
    let mut params = vec![("voice", Value::Float(a.voice_db.unwrap_or(0.0).clamp(-96.0, 12.0))), ("background", Value::Float(a.background_db.unwrap_or(-30.0).clamp(-96.0, 12.0)))];
    if let Some(q) = a.quality {
        if q != "fast" && q != "best" {
            return Err("quality is fast or best".into());
        }
        params.push(("quality", Value::Choice(q)));
    }
    ai_audio(ctx, &a.items, "razor.audio.isolate_voice", params, "Isolate Voice")
}

