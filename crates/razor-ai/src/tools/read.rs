//! Read tools: project overview, items, media, effects, and `look`.

use super::*;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetProject {
    /// Sequence id (e.g. "s1"). Default: the active sequence.
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetItem {
    /// Item id, e.g. "c12".
    item: String,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListMedia {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaInfo {
    /// Media id, e.g. "m3".
    media: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LookArgs {
    /// Timeline times in seconds, 1 to 8 of them.
    times: Vec<f64>,
    /// Frame width in pixels, 64 to 768. Default 480.
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KindFilter {
    Video,
    Audio,
    Transition,
    AudioTransition,
    Generator,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListEffects {
    /// Only this kind: video (clip effects), audio, transition, audio_transition or generator.
    #[serde(default)]
    kind: Option<KindFilter>,
    /// Only effects whose id, name or description contains this word.
    #[serde(default)]
    search: Option<String>,
}

fn kind_name(k: registry::EffectKind) -> &'static str {
    match k {
        registry::EffectKind::Video => "video",
        registry::EffectKind::Audio => "audio",
        registry::EffectKind::Transition => "transition",
        registry::EffectKind::AudioTransition => "audio_transition",
        registry::EffectKind::Generator => "generator",
    }
}

/// Intrinsic parameters that differ from their defaults (or are keyframed), as name: value.
fn changed_params(it: &Item) -> Map<String, J> {
    let mut out = Map::new();
    for e in &it.effects {
        if !INTRINSIC.contains(&e.kind.as_str()) {
            continue;
        }
        let Some(d) = registry::get(&e.kind) else { continue };
        for (name, p) in &e.params {
            if p.animated() {
                out.insert(name.clone(), json!(format!("keyframed ({} keys)", p.keys.len())));
            } else if d.param_desc(name).map(|pd| pd.default != p.value).unwrap_or(false) {
                out.insert(name.clone(), from_value(&p.value));
            }
        }
        if !e.enabled {
            out.insert(format!("{}_enabled", e.kind.trim_start_matches("razor.")), json!(false));
        }
    }
    out
}

pub(crate) fn item_brief(p: &Project, it: &Item) -> J {
    let mut o = Map::new();
    o.insert("id".into(), json!(it.id.to_string()));
    o.insert("name".into(), json!(it.name));
    o.insert("start".into(), json!(secs(it.start)));
    o.insert("end".into(), json!(secs(it.end())));
    match &it.kind {
        ItemKind::Media { media, source_in, speed, .. } => {
            o.insert("media".into(), json!(media.to_string()));
            o.insert("source".into(), json!([secs(*source_in), secs(*source_in + it.source_span())]));
            if speed.rate == 0.0 {
                o.insert("freeze".into(), json!(true));
            } else if speed.rate != 1.0 {
                o.insert("speed".into(), json!(r3(speed.rate)));
            }
            if speed.reverse {
                o.insert("reverse".into(), json!(true));
            }
            if !speed.remap.is_empty() {
                o.insert("time_remap".into(), json!(speed.remap.len()));
            }
            if p.media(*media).map(|m| m.offline).unwrap_or(false) {
                o.insert("offline".into(), json!(true));
            }
        }
        ItemKind::Nested { sequence, source_in, speed } => {
            o.insert("nested".into(), json!(sequence.to_string()));
            o.insert("source".into(), json!([secs(*source_in), secs(*source_in + it.source_span())]));
            if speed.rate != 1.0 {
                o.insert("speed".into(), json!(r3(speed.rate)));
            }
        }
        ItemKind::Multicam { multicam, angle, .. } => {
            o.insert("multicam".into(), json!(multicam.to_string()));
            o.insert("angle".into(), json!(angle));
        }
        ItemKind::Title(t) => {
            let text: String = t.text.chars().take(80).collect();
            o.insert("title".into(), json!(text));
        }
        ItemKind::Shape(s) => {
            let k = match s.kind {
                ShapeKind::Rect { .. } => "rect",
                ShapeKind::Ellipse => "ellipse",
                ShapeKind::Line => "line",
            };
            o.insert("shape".into(), json!(k));
        }
        ItemKind::Generator(g) => {
            o.insert("generator".into(), json!(g.kind));
        }
        ItemKind::Adjustment => {
            o.insert("adjustment".into(), json!(true));
        }
    }
    if let Some(l) = it.link {
        o.insert("link".into(), json!(l.to_string()));
    }
    if !it.enabled {
        o.insert("disabled".into(), json!(true));
    }
    let fx: Vec<J> = it.effects.iter().filter(|e| !INTRINSIC.contains(&e.kind.as_str())).map(|e| json!(format!("{} {}{}", e.id, e.kind, if e.enabled { "" } else { " (off)" }))).collect();
    if !fx.is_empty() {
        o.insert("effects".into(), J::Array(fx));
    }
    let set = changed_params(it);
    if !set.is_empty() {
        o.insert("set".into(), J::Object(set));
    }
    if !it.markers.is_empty() {
        o.insert("markers".into(), json!(it.markers.len()));
    }
    J::Object(o)
}

fn track_json(p: &Project, t: &Track) -> J {
    let mut o = Map::new();
    o.insert("id".into(), json!(t.id.to_string()));
    o.insert("name".into(), json!(t.name));
    o.insert("kind".into(), json!(if t.kind == TrackKind::Video { "video" } else { "audio" }));
    for (k, v) in [("locked", t.locked), ("muted", t.muted), ("solo", t.solo), ("hidden", t.hidden)] {
        if v {
            o.insert(k.into(), json!(true));
        }
    }
    if t.volume_db != 0.0 {
        o.insert("volume_db".into(), json!(r3(t.volume_db as f64)));
    }
    if !t.effects.is_empty() {
        o.insert("effects".into(), json!(t.effects.iter().map(|e| format!("{} {}", e.id, e.kind)).collect::<Vec<_>>()));
    }
    o.insert("items".into(), J::Array(t.items.iter().map(|i| item_brief(p, i)).collect()));
    if !t.transitions.is_empty() {
        o.insert(
            "transitions".into(),
            J::Array(t.transitions.iter().map(|x| json!({"id": x.id.to_string(), "kind": x.kind, "at": secs(x.at), "duration": secs(x.duration)})).collect()),
        );
    }
    J::Object(o)
}

pub(crate) fn get_project(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: GetProject = parse("get_project", args)?;
    let p = ctx.host.project();
    let sid = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(sid).map_err(e2s)?;
    let st = &s.settings;
    let mut o = Map::new();
    o.insert("project".into(), json!(p.name));
    o.insert(
        "sequence".into(),
        json!({
            "id": sid.to_string(), "name": s.name, "width": st.width, "height": st.height,
            "fps": r3(st.rate.fps()), "duration": secs(s.duration()), "active": p.active_sequence == Some(sid),
        }),
    );
    if p.sequences.len() > 1 {
        o.insert(
            "other_sequences".into(),
            J::Array(p.sequences.iter().filter(|q| q.id != sid).map(|q| json!({"id": q.id.to_string(), "name": q.name, "duration": secs(q.duration())})).collect()),
        );
    }
    let mut tracks: Vec<J> = s.video_tracks.iter().rev().map(|t| track_json(&p, t)).collect();
    tracks.extend(s.audio_tracks.iter().map(|t| track_json(&p, t)));
    o.insert("tracks".into(), J::Array(tracks));
    if !s.track_folders.is_empty() {
        let name = |t: &TrackId| s.track(*t).map(|t| t.name.clone()).unwrap_or_else(|| t.to_string());
        let v: Vec<J> = s
            .track_folders
            .iter()
            .map(|f| {
                json!({"id": f.id.to_string(), "name": f.name, "kind": if f.kind == razor_core::ops::TrackFolderKind::Group { "group" } else { "folder" },
                    "tracks": f.tracks.iter().map(name).collect::<Vec<_>>(), "parent": f.parent.map(|x| x.to_string()), "collapsed": f.collapsed})
            })
            .collect();
        o.insert("track_folders".into(), J::Array(v));
    }
    if !s.markers.is_empty() {
        o.insert(
            "markers".into(),
            J::Array(
                s.markers
                    .iter()
                    .map(|m| {
                        let mut x = json!({"id": m.id.to_string(), "at": secs(m.time)});
                        if !m.name.is_empty() {
                            x["name"] = json!(m.name);
                        }
                        if m.kind != MarkerKind::Standard {
                            x["kind"] = json!(format!("{:?}", m.kind).to_lowercase());
                        }
                        if m.duration > Time::ZERO {
                            x["duration"] = json!(secs(m.duration));
                        }
                        x
                    })
                    .collect(),
            ),
        );
    }
    if !s.captions.is_empty() {
        o.insert(
            "captions".into(),
            J::Array(s.captions.iter().map(|c| json!({"id": c.id.to_string(), "name": c.name, "cues": c.cues.len(), "look": format!("{:?}", c.look).to_lowercase(), "burn_in": c.burn_in})).collect()),
        );
    }
    if s.mark_in.is_some() || s.mark_out.is_some() {
        o.insert("in_out".into(), json!([s.mark_in.map(secs), s.mark_out.map(secs)]));
    }
    o.insert("media_in_bin".into(), json!(p.media.len()));
    o.insert("note".into(), json!("tracks list top video track first; times in seconds"));
    Ok(Reply::json(J::Object(o)))
}

fn param_json(name: &str, p: &Param, item_start: Time) -> J {
    if p.animated() {
        json!({
            "name": name,
            "keys": p.keys.iter().map(|k| json!([secs(item_start + k.t), from_value(&k.v), format!("{:?}", k.interp).to_lowercase()])).collect::<Vec<_>>(),
        })
    } else {
        json!({"name": name, "value": from_value(&p.value)})
    }
}

pub(crate) fn get_item(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: GetItem = parse("get_item", args)?;
    let p = ctx.host.project();
    let id = parse_item(&a.item)?;
    let sid = seq_with_item(&p, a.sequence.as_deref(), id)?;
    let s = p.seq(sid).map_err(e2s)?;
    let it = s.item(id).ok_or_else(|| format!("no item {id}"))?;
    let t = s.track_of(id).unwrap();
    let mut o = match item_brief(&p, it) {
        J::Object(o) => o,
        _ => unreachable!(),
    };
    o.remove("set");
    o.insert("sequence".into(), json!(sid.to_string()));
    o.insert("track".into(), json!(t.name));
    o.insert("duration".into(), json!(secs(it.duration)));
    o.insert(
        "effects".into(),
        J::Array(
            it.effects
                .iter()
                .map(|e| {
                    json!({
                        "id": e.id.to_string(), "kind": e.kind, "enabled": e.enabled,
                        "params": e.params.iter().map(|(n, pr)| param_json(n, pr, it.start)).collect::<Vec<_>>(),
                    })
                })
                .collect(),
        ),
    );
    match &it.kind {
        ItemKind::Title(ti) => {
            o.insert("title".into(), title_json(ti));
        }
        ItemKind::Shape(sh) => {
            o.insert(
                "shape".into(),
                json!({"kind": format!("{:?}", sh.kind).to_lowercase(), "rect": sh.rect, "fill": sh.fill.map(hex), "stroke": sh.stroke.map(|(c, w)| json!([hex(c), w]))}),
            );
        }
        _ => {}
    }
    if let Some(l) = it.link {
        let partners: Vec<J> = s.items().filter(|x| x.link == Some(l) && x.id != id).map(|x| json!(x.id.to_string())).collect();
        o.insert("linked".into(), J::Array(partners));
    }
    let edges: Vec<J> = t
        .transitions
        .iter()
        .filter(|x| x.at == it.start || x.at == it.end())
        .map(|x| json!({"id": x.id.to_string(), "kind": x.kind, "edge": if x.at == it.start { "head" } else { "tail" }, "duration": secs(x.duration)}))
        .collect();
    if !edges.is_empty() {
        o.insert("transitions".into(), J::Array(edges));
    }
    if !it.markers.is_empty() {
        o.insert("markers".into(), J::Array(it.markers.iter().map(|m| json!({"id": m.id.to_string(), "at": secs(it.start + m.time), "name": m.name})).collect()));
    }
    Ok(Reply::json(J::Object(o)))
}

pub(crate) fn title_json(t: &Title) -> J {
    let st = &t.style;
    json!({
        "text": t.text, "font": st.font, "size": st.size, "weight": st.weight, "italic": st.italic,
        "color": hex(st.color), "stroke": st.stroke.map(|(c, w)| json!([hex(c), w])),
        "background": st.background.map(|(c, pad)| json!([hex(c), pad])), "shadow": st.shadow.is_some(),
        "align": format!("{:?}", st.align).to_lowercase(), "uppercase": st.uppercase,
        "position": t.position, "max_width": t.max_width,
        "anim_in": format!("{:?}", t.anim_in).to_lowercase(), "anim_out": format!("{:?}", t.anim_out).to_lowercase(),
    })
}

fn analysis_status(m: &MediaItem) -> Map<String, J> {
    let mut o = Map::new();
    for (k, e) in &m.analysis {
        if matches!(k, AnalysisKind::Waveform | AnalysisKind::Thumbnails) {
            continue;
        }
        let name = serde_json::to_value(k).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        let st = match e.status {
            JobStatus::Done => "ready",
            JobStatus::Pending => "queued",
            JobStatus::Running => "running",
            JobStatus::Failed => "failed",
        };
        o.insert(name, json!(st));
    }
    o
}

pub(crate) fn list_media(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let _: ListMedia = parse("list_media", args)?;
    let p = ctx.host.project();
    let mut out = Vec::with_capacity(p.media.len());
    for m in &p.media {
        let mut o = Map::new();
        o.insert("id".into(), json!(m.id.to_string()));
        o.insert("name".into(), json!(m.name));
        o.insert("kind".into(), json!(format!("{:?}", m.info.kind).to_lowercase()));
        if m.info.duration < Time::MAX {
            o.insert("duration".into(), json!(secs(m.info.duration)));
        }
        if let Some((w, h)) = m.info.display_size() {
            o.insert("size".into(), json!([w, h]));
        }
        if let Some(v) = &m.info.video {
            if m.info.kind == MediaKind::Video {
                o.insert("fps".into(), json!(r3(v.rate.fps())));
            }
        }
        if let Some(a) = m.info.audio.first() {
            o.insert("audio_channels".into(), json!(a.channels));
        }
        let an = analysis_status(m);
        if !an.is_empty() {
            o.insert("analysis".into(), J::Object(an));
        }
        let used = p.sequences.iter().flat_map(|s| s.items()).filter(|i| i.media() == Some(m.id)).count();
        o.insert("used".into(), json!(used));
        if m.offline {
            o.insert("offline".into(), json!(true));
        }
        if m.rating != Rating::None {
            o.insert("rating".into(), json!(format!("{:?}", m.rating).to_lowercase()));
        }
        if !m.notes.is_empty() {
            o.insert("notes".into(), json!(m.notes));
        }
        out.push(J::Object(o));
    }
    let mut r = json!({"media": out});
    if !p.adjustment_layers.is_empty() {
        r["adjustment_layers"] = J::Array(p.adjustment_layers.iter().map(|a| json!({"id": a.id.to_string(), "name": a.name, "duration": r3(a.duration.secs())})).collect());
    }
    Ok(Reply::json(r))
}

pub(crate) fn media_info(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: MediaInfo = parse("media_info", args)?;
    let p = ctx.host.project();
    let id = parse_media(&p, &a.media)?;
    let m = p.media(id).unwrap();
    let i = &m.info;
    let mut o = json!({
        "id": m.id.to_string(), "name": m.name, "path": m.path, "kind": format!("{:?}", i.kind).to_lowercase(),
        "container": i.container, "file_size_mb": r3(i.file_size as f64 / 1_048_576.0),
    });
    if i.duration < Time::MAX {
        o["duration"] = json!(secs(i.duration));
    }
    if let Some(v) = &i.video {
        o["video"] = json!({
            "codec": v.codec, "coded_size": [v.width, v.height], "display_size": i.display_size(), "rotation": v.rotation,
            "fps": r3(v.rate.fps()), "pix_fmt": v.pix_fmt, "bit_depth": v.bit_depth, "alpha": v.has_alpha,
            "color": format!("{}/{}/{}", v.color_primaries, v.color_transfer, v.color_matrix),
        });
    }
    if !i.audio.is_empty() {
        o["audio"] = J::Array(i.audio.iter().map(|a| json!({"stream": a.stream_index, "codec": a.codec, "rate": a.sample_rate, "channels": a.channels})).collect());
    }
    if let Some(c) = &i.creation_time {
        o["created"] = json!(c);
    }
    if let Some(px) = &m.proxy {
        o["proxy"] = json!({"size": [px.width, px.height], "status": format!("{:?}", px.status).to_lowercase()});
    }
    let an: Map<String, J> = m
        .analysis
        .iter()
        .map(|(k, e)| {
            let name = serde_json::to_value(k).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            (name, json!({"status": format!("{:?}", e.status).to_lowercase(), "error": e.error}))
        })
        .collect();
    o["analysis"] = J::Object(an);
    if !m.markers.is_empty() {
        o["markers"] = J::Array(m.markers.iter().map(|k| json!({"at_source": secs(k.time), "name": k.name})).collect());
    }
    if m.offline {
        o["offline"] = json!(true);
    }
    if !m.notes.is_empty() {
        o["notes"] = json!(m.notes);
    }
    Ok(Reply::json(o))
}

pub(crate) fn effect_json(d: &registry::EffectDescriptor) -> J {
    let params: Vec<J> = d
        .params
        .iter()
        .map(|pd| {
            let mut o = Map::new();
            o.insert("name".into(), json!(pd.name));
            o.insert("type".into(), json!(value_type(&pd.default)));
            o.insert("default".into(), from_value(&pd.default));
            if pd.min < pd.max && matches!(pd.default, Value::Float(_) | Value::Int(_)) {
                o.insert("range".into(), json!([pd.min, pd.max]));
            }
            if !pd.unit.is_empty() {
                o.insert("unit".into(), json!(pd.unit));
            }
            if !pd.choices.is_empty() {
                o.insert("choices".into(), json!(pd.choices));
            }
            if !pd.keyframable {
                o.insert("keyframes".into(), json!(false));
            }
            if !pd.help.is_empty() {
                o.insert("help".into(), json!(pd.help));
            }
            J::Object(o)
        })
        .collect();
    let mut o = json!({"id": d.id, "name": d.name, "kind": kind_name(d.kind), "about": d.description, "params": params});
    if d.needs_analysis {
        o["needs_analysis"] = json!(true);
    }
    o
}

pub(crate) fn list_effects(_ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: ListEffects = parse("list_effects", args)?;
    let want = a.kind.map(|k| match k {
        KindFilter::Video => registry::EffectKind::Video,
        KindFilter::Audio => registry::EffectKind::Audio,
        KindFilter::Transition => registry::EffectKind::Transition,
        KindFilter::AudioTransition => registry::EffectKind::AudioTransition,
        KindFilter::Generator => registry::EffectKind::Generator,
    });
    let q = a.search.map(|s| s.to_lowercase());
    let list: Vec<J> = registry::all()
        .iter()
        .filter(|d| want.map(|k| d.kind == k).unwrap_or(true))
        .filter(|d| q.as_ref().map(|q| d.id.contains(q.as_str()) || d.name.to_lowercase().contains(q.as_str()) || d.description.to_lowercase().contains(q.as_str())).unwrap_or(true))
        .map(effect_json)
        .collect();
    Ok(Reply::json(json!({"effects": list})))
}

pub(crate) fn look(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: LookArgs = parse("look", args)?;
    if a.times.is_empty() || a.times.len() > 8 {
        return Err("look takes 1 to 8 times".into());
    }
    let width = a.width.unwrap_or(480);
    if !(64..=768).contains(&width) {
        return Err("width must be 64 to 768 pixels".into());
    }
    let p = ctx.host.project();
    let sid = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(sid).map_err(e2s)?;
    let dur = s.duration();
    let last = (dur - s.settings.rate.frame_duration()).max(Time::ZERO);
    let times: Vec<Time> = a.times.iter().map(|t| at(&p, sid, *t).map(|x| x.min(last))).collect::<Result<_, _>>()?;
    let frames = ctx.host.render_frames(sid, &times, width)?;
    let mut blocks = Vec::with_capacity(frames.len() + 1);
    let shown: Vec<String> = frames.iter().map(|f| format!("{:.3}s", f.time.secs())).collect();
    blocks.push(Block::Text(format!(
        "{} frame(s) of {} ({}x{} canvas, {} px wide) at {}",
        frames.len(),
        s.name,
        s.settings.width,
        s.settings.height,
        width,
        shown.join(", ")
    )));
    for f in frames {
        blocks.push(Block::Image { mime: f.mime, data: f.data });
    }
    Ok(Reply { blocks })
}
