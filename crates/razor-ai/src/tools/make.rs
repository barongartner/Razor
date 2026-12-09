//! Motion graphics templates (razor-templates), generated voiceovers (razor-voice), caption
//! restyling and timeline export (razor-interchange).

use super::text::{LookArg, look_preset, make_cues};
use super::*;
use crate::tools::media::TlWord;
use std::collections::BTreeMap;
use std::path::PathBuf;

// ---------------------------------------------------------------- templates ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTemplates {
    /// Words to match (name, shelf, tags), e.g. "lower third". Default: all.
    #[serde(default)]
    query: Option<String>,
    /// One template id: full details of its fields.
    #[serde(default)]
    id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddTemplate {
    /// Template id from list_templates.
    template: String,
    /// Timeline start, seconds.
    at: f64,
    /// Seconds. Default: the template's own length.
    #[serde(default)]
    duration: Option<f64>,
    /// Field values by field id, e.g. {"name": "Jane Doe"}. Unset fields keep defaults.
    #[serde(default)]
    fields: Option<Map<String, J>>,
    /// Lowest video track for its layers, e.g. "V2". Default: above whatever is there.
    #[serde(default)]
    base_track: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateTemplate {
    /// Any item of the template instance.
    item: String,
    /// Field values to change by field id (also "_scale" percent, "_offset" "dx,dy").
    fields: Map<String, J>,
}

fn field_values(m: &Map<String, J>) -> razor_templates::Fields {
    m.iter()
        .map(|(k, v)| {
            let s = match v {
                J::String(s) => s.clone(),
                J::Null => String::new(),
                other => other.to_string(),
            };
            (k.clone(), s)
        })
        .collect::<BTreeMap<_, _>>()
}

fn field_line(t: &razor_templates::Template) -> String {
    t.fields
        .iter()
        .map(|f| {
            let kind = serde_json::to_value(f.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            let d: String = f.default.chars().take(24).collect();
            if kind == "text" { format!("{}={d:?}", f.id) } else { format!("{}({kind})={d:?}", f.id) }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn first_sentence(s: &str) -> String {
    let end = s.find(". ").map(|i| i + 1).unwrap_or(s.len());
    s[..end].chars().take(110).collect()
}

pub(crate) fn list_templates(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: ListTemplates = parse("list_templates", args)?;
    let p = ctx.host.project();
    if let Some(id) = a.id.as_deref() {
        let t = p.template_def(id).or_else(|| razor_templates::get(id)).ok_or_else(|| format!("no template {id} (call list_templates)"))?;
        return Ok(Reply::json(razor_templates::summary(t)));
    }
    let found = match a.query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        Some(q) => razor_templates::search(q),
        None => razor_templates::library().iter().collect(),
    };
    if found.is_empty() {
        return Ok(Reply::text("no templates match; call list_templates without a query for all of them"));
    }
    let mut lines = vec!["id | shelf | seconds | what | fields (id=default)".to_string()];
    for t in found {
        lines.push(format!("{} | {} | {} | {} | {}", t.id, t.category, r3(t.duration), first_sentence(&t.description), field_line(t)));
    }
    Ok(Reply::text(lines.join("\n")))
}

/// "V2" (or a track id) to a 0-based video track index.
fn video_index(s: &Sequence, r: &str) -> Result<usize, String> {
    if let Some(i) = s.video_tracks.iter().position(|t| t.name.eq_ignore_ascii_case(r.trim()) || t.id.to_string() == r.trim()) {
        return Ok(i);
    }
    let u = r.trim().to_ascii_uppercase();
    match u.strip_prefix('V').and_then(|n| n.parse::<usize>().ok()) {
        Some(n) if (1..=16).contains(&n) => Ok(n - 1),
        _ => Err(format!("base_track {r} is not a video track (V1, V2...)")),
    }
}

pub(crate) fn add_template(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddTemplate = parse("add_template", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let t = p.template_def(&a.template).or_else(|| razor_templates::get(&a.template)).cloned().ok_or_else(|| format!("no template {} (call list_templates)", a.template))?;
    let start = at(&p, seq, a.at)?;
    let dur = a.duration.map(|d| length(&p, seq, d)).transpose()?;
    let fields = a.fields.as_ref().map(field_values).unwrap_or_default();
    let base = a.base_track.as_deref().map(|b| video_index(p.seq(seq).map_err(e2s)?, b)).transpose()?;
    Ok(Box::new(move |p: &mut Project| {
        let placed = razor_templates::add(p, seq, &t, start, dur, &fields, base).map_err(e2s)?;
        let ids: Vec<ItemId> = placed.items.iter().map(|(_, i)| *i).collect();
        let inst = ids.first().and_then(|i| p.template_instance(seq, *i));
        let mut d = Done::new(seq, format!("template {} at {:.2}s", t.name, start.secs())).touch(ids);
        if let Some(i) = inst {
            d = d.with("fields", json!(i.fields)).with("end", json!(secs(i.end)));
        }
        Ok(d)
    }))
}

pub(crate) fn update_template(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: UpdateTemplate = parse("update_template", args)?;
    let p = ctx.host.project();
    let item = parse_item(&a.item)?;
    let seq = seq_with_item(&p, None, item)?;
    if p.template_instance(seq, item).is_none() {
        return Err(format!("{item} is not part of a template; add one with add_template"));
    }
    let fields = field_values(&a.fields);
    Ok(Box::new(move |p: &mut Project| {
        razor_templates::update(p, seq, item, &fields).map_err(e2s)?;
        let inst = p.template_instance(seq, item).ok_or("the template instance went away")?;
        let ids: Vec<ItemId> = inst.items.iter().map(|(_, i)| *i).collect();
        Ok(Done::new(seq, format!("template {} updated", inst.template)).touch(ids).with("fields", json!(inst.fields)))
    }))
}

// ---------------------------------------------------------------- voiceover ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListVoices {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Voiceover {
    /// The script. [pause 0.5] adds a pause; *word* stresses a word.
    text: String,
    /// Voice id or name from list_voices. Default "Heart".
    #[serde(default)]
    voice: Option<String>,
    /// Speaking rate, 0.5 to 2. Default 1.
    #[serde(default)]
    rate: Option<f64>,
    /// Timeline start, seconds.
    at: f64,
    /// Audio track. Default: first free one (added if all are busy).
    #[serde(default)]
    track: Option<String>,
    /// Also caption it with this look: subtitle, highlight or word_pop.
    #[serde(default)]
    captions: Option<LookArg>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn list_voices(_ctx: &Ctx, args: J) -> Result<Reply, String> {
    let _: ListVoices = parse("list_voices", args)?;
    let lines: Vec<String> = razor_voice::voices::all().iter().map(|v| format!("{} | {} | {} | {} | {}", v.name, v.id, v.kind(), v.grade, v.blurb)).collect();
    Ok(Reply::text(format!("name | id | kind | grade | sound\n{}", lines.join("\n"))))
}

pub(crate) fn generate_voiceover(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Voiceover = parse("generate_voiceover", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let voice = match a.voice.as_deref() {
        Some(v) => razor_voice::voices::find(v).ok_or_else(|| format!("no voice {v} (call list_voices)"))?,
        None => razor_voice::voices::default_voice(),
    };
    let rate = a.rate.unwrap_or(1.0);
    if !(0.5..=2.0).contains(&rate) {
        return Err("rate must be 0.5 to 2".into());
    }
    if a.text.trim().is_empty() {
        return Err("text is empty".into());
    }
    let start = at(&p, seq, a.at)?;
    let track = match &a.track {
        Some(t) => Some(track_lookup(p.seq(seq).map_err(e2s)?, t).ok_or_else(|| format!("no track {t}"))?),
        None => None,
    };
    let req = razor_voice::VoiceRequest::new(a.text.clone(), voice.id, rate as f32);
    // Runs on the render helper and blocks until the clip is back (or comes from the cache).
    let vo = ctx.services.voiceover(&p, &req)?;
    let vertical = p.seq(seq).map(|s| s.settings.height > s.settings.width).unwrap_or(false);
    let captions = a.captions;
    Ok(Box::new(move |p: &mut Project| {
        let mut opts = razor_core::ops::VoiceoverOptions::at(start);
        opts.track = track;
        if let Some(look) = captions {
            opts.captions = Some(if look == LookArg::Subtitle { razor_core::ops::CueRules::subtitles() } else { razor_core::ops::CueRules::social() });
        }
        let placed = vo.place(p, seq, &opts).map_err(e2s)?;
        let mut d = Done::new(seq, format!("voiceover \"{}\" ({:.1}s, {})", vo.text.chars().take(40).collect::<String>(), vo.duration.secs(), vo.voice))
            .touch(placed.items.iter().copied())
            .with("media", json!(placed.media.to_string()))
            .with("duration", json!(secs(vo.duration)))
            .with("words", json!(vo.words.len()));
        if let (Some(ct), Some(look)) = (placed.captions, captions) {
            let pre = look_preset(look, vertical);
            if look == LookArg::WordPop {
                // One word per cue.
                let words: Vec<Word> = p.caption_track(seq, ct).map_err(e2s)?.cues.iter().flat_map(|c| c.words.clone()).collect();
                let tl: Vec<TlWord> = words.iter().map(|w| TlWord { start: w.start.secs(), end: w.end.secs(), text: w.text.clone(), item: ItemId(0) }).collect();
                recue(p, seq, ct, &tl, pre.max_words, pre.max_chars)?;
            }
            p.set_caption_style(seq, ct, pre.style).map_err(e2s)?;
            p.set_caption_look(seq, ct, look.core(), pre.highlight).map_err(e2s)?;
            p.update_caption_track(seq, ct, |t| t.position = pre.position).map_err(e2s)?;
            d = d.with("caption_track", json!(ct.to_string()));
        }
        Ok(d)
    }))
}

/// Replace a caption track's cues with new ones built from `words` (timeline seconds).
fn recue(p: &mut Project, seq: SequenceId, track: CaptionTrackId, words: &[TlWord], max_words: usize, max_chars: usize) -> Result<usize, String> {
    let rate = rate_of(p, seq);
    let snap = |x: f64| Time::from_secs(x.max(0.0)).round_frame(rate);
    let cues = make_cues(words, max_words, max_chars);
    let mut list = Vec::with_capacity(cues.len());
    for (s0, e0, ws) in &cues {
        let st = snap(*s0);
        list.push(Cue {
            id: p.alloc(),
            start: st,
            end: snap(*e0).max(st + rate.frame_duration()),
            text: ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "),
            words: ws.iter().map(|w| Word { start: Time::from_secs(w.start), end: Time::from_secs(w.end), text: w.text.clone() }).collect(),
        });
    }
    let n = list.len();
    p.update_caption_track(seq, track, |t| t.cues = list).map_err(e2s)?;
    Ok(n)
}

// ---------------------------------------------------------------- captions ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestyleCaptions {
    /// Caption track id (ct6) or name. Default: every caption track.
    #[serde(default)]
    track: Option<String>,
    /// New look; resets style to its preset and re-splits cues (word_pop: one word each).
    #[serde(default)]
    look: Option<LookArg>,
    /// Text size, px at 1080.
    #[serde(default)]
    size: Option<f64>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    highlight_color: Option<String>,
    #[serde(default)]
    font: Option<String>,
    #[serde(default)]
    uppercase: Option<bool>,
    /// Block center [x, y], 0..1.
    #[serde(default)]
    position: Option<[f64; 2]>,
    /// Draw into the picture (true) or sidecar only.
    #[serde(default)]
    burn_in: Option<bool>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn restyle_captions(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: RestyleCaptions = parse("restyle_captions", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    let tracks: Vec<CaptionTrackId> = match &a.track {
        Some(r) => vec![s.captions.iter().find(|c| c.id.to_string() == r.trim() || c.name.eq_ignore_ascii_case(r.trim())).map(|c| c.id).ok_or_else(|| format!("no caption track {r}"))?],
        None => s.captions.iter().map(|c| c.id).collect(),
    };
    if tracks.is_empty() {
        return Err("this sequence has no captions; make them with add_captions".into());
    }
    let vertical = s.settings.height > s.settings.width;
    let color_v = a.color.as_deref().map(color).transpose()?;
    let hl = a.highlight_color.as_deref().map(color).transpose()?;
    Ok(Box::new(move |p: &mut Project| {
        let mut recued = 0;
        for &ct in &tracks {
            let cur = p.caption_track(seq, ct).map_err(e2s)?.clone();
            let mut style = cur.style.clone();
            let mut look = cur.look;
            let mut highlight = cur.highlight;
            if let Some(l) = a.look {
                let pre = look_preset(l, vertical);
                style = pre.style;
                look = l.core();
                highlight = pre.highlight;
                let words: Vec<TlWord> = cur.cues.iter().flat_map(|c| c.words.iter()).map(|w| TlWord { start: w.start.secs(), end: w.end.secs(), text: w.text.clone(), item: ItemId(0) }).collect();
                if !words.is_empty() {
                    recued += recue(p, seq, ct, &words, pre.max_words, pre.max_chars)?;
                }
            }
            if let Some(v) = a.size {
                style.size = v.clamp(4.0, 400.0);
            }
            if let Some(c) = color_v {
                style.color = c;
            }
            if let Some(f) = &a.font {
                style.font = f.clone();
            }
            if let Some(u) = a.uppercase {
                style.uppercase = u;
            }
            if hl.is_some() {
                highlight = hl;
            }
            p.set_caption_style(seq, ct, style).map_err(e2s)?;
            p.set_caption_look(seq, ct, look, highlight).map_err(e2s)?;
            p.update_caption_track(seq, ct, |t| {
                if let Some(pos) = a.position {
                    t.position = [pos[0].clamp(0.0, 1.0), pos[1].clamp(0.0, 1.0)];
                }
                if let Some(b) = a.burn_in {
                    t.burn_in = b;
                }
            })
            .map_err(e2s)?;
        }
        let mut d = Done::new(seq, format!("restyled {} caption track(s)", tracks.len())).with("tracks", json!(tracks.iter().map(|t| t.to_string()).collect::<Vec<_>>()));
        if recued > 0 {
            d = d.with("cues", json!(recued));
        }
        Ok(d)
    }))
}

// ---------------------------------------------------------------- export ----

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExportFormat {
    Fcpxml,
    Edl,
    Otio,
    Xmeml,
    Srt,
    Vtt,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportTimeline {
    /// fcpxml (Final Cut), edl (CMX 3600), otio, xmeml (Premiere XML), srt or vtt (captions).
    format: ExportFormat,
    /// File to write. Default: <project cache>/Exports/<sequence>.<ext>.
    #[serde(default)]
    path: Option<String>,
    /// srt/vtt: caption track id or name. Default: the first.
    #[serde(default)]
    track: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

fn safe_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' }).collect();
    let n = n.trim().to_string();
    if n.is_empty() { "Sequence".into() } else { n }
}

pub(crate) fn export_timeline(ctx: &Ctx, args: J) -> Result<Reply, String> {
    use razor_interchange::{Format, captions};
    let a: ExportTimeline = parse("export_timeline", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    let (text, ext, warnings, note) = match a.format {
        ExportFormat::Srt | ExportFormat::Vtt => {
            let ct = match &a.track {
                Some(r) => s.captions.iter().find(|c| c.id.to_string() == r.trim() || c.name.eq_ignore_ascii_case(r.trim())).ok_or_else(|| format!("no caption track {r}"))?,
                None => s.captions.first().ok_or("this sequence has no captions to export; make them with add_captions")?,
            };
            let o = captions::CaptionWriteOptions::default();
            let (t, e) = if a.format == ExportFormat::Srt { (captions::write_srt(&ct.cues, &o), "srt") } else { (captions::write_vtt(&ct.cues, &o), "vtt") };
            (t, e, Vec::new(), format!("{} cues from {}", ct.cues.len(), ct.name))
        }
        f => {
            let fmt = match f {
                ExportFormat::Fcpxml => Format::Fcpxml,
                ExportFormat::Edl => Format::Edl,
                ExportFormat::Otio => Format::Otio,
                _ => Format::Xmeml,
            };
            let out = razor_interchange::export_sequence(&p, seq, fmt).map_err(|e| e.to_string())?;
            (out.text, fmt.extension(), out.warnings, String::new())
        }
    };
    let path = match a.path.as_deref().map(str::trim).filter(|x| !x.is_empty()) {
        Some(x) => {
            let mut pb = PathBuf::from(x);
            if pb.extension().is_none() {
                pb.set_extension(ext);
            }
            pb
        }
        None => PathBuf::from(&p.settings.cache_dir).join("Exports").join(format!("{}.{ext}", safe_name(&s.name))),
    };
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("can't make {}: {e}", dir.display()))?;
    }
    std::fs::write(&path, text.as_bytes()).map_err(|e| format!("can't write {}: {e}", path.display()))?;
    let mut out = json!({"ok": true, "path": path.to_string_lossy(), "bytes": text.len()});
    if !note.is_empty() {
        out["did"] = json!(note);
    }
    if !warnings.is_empty() {
        out["warnings"] = json!(warnings);
    }
    Ok(Reply::json(out))
}
