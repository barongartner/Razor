//! Caption tracks by hand: list cues, make or remove a track, add, edit, split, merge, shift
//! and delete cues, and import SRT or WebVTT files. The same razor-core caption ops (and
//! razor-interchange parsers) the Captions panel and File > Import Captions use. Styling and
//! burn-in are restyle_captions; SRT/VTT export is export_timeline.

use super::*;
use razor_interchange::captions as cap;

/// A caption track by id (ct6) or name; the only one when `r` is None.
pub(crate) fn caption_ref(s: &Sequence, r: Option<&str>) -> Result<CaptionTrackId, String> {
    match r.map(str::trim) {
        Some(r) => s.captions.iter().find(|c| c.id.to_string() == r || c.name.eq_ignore_ascii_case(r)).map(|c| c.id).ok_or_else(|| format!("no caption track {r} (get_project lists them)")),
        None => match s.captions.len() {
            0 => Err("this sequence has no caption track; make one with caption_track or add_captions".into()),
            1 => Ok(s.captions[0].id),
            _ => Err("this sequence has several caption tracks; say which with track".into()),
        },
    }
}

fn cue_id(s: &str) -> Result<CueId, String> {
    s.trim().parse().map_err(|_| format!("bad cue id {s:?} (cues look like q12)"))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetCaptions {
    /// Caption track id or name. Default: the only one.
    #[serde(default)]
    track: Option<String>,
    /// Only cues ending after this timeline time.
    #[serde(default)]
    start: Option<f64>,
    /// Only cues starting before this time.
    #[serde(default)]
    end: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn get_captions(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: GetCaptions = parse("get_captions", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    let ct = caption_ref(s, a.track.as_deref())?;
    let t = p.caption_track(seq, ct).map_err(e2s)?;
    let lo = a.start.unwrap_or(f64::MIN);
    let hi = a.end.unwrap_or(f64::MAX);
    let cues: Vec<J> = t.cues.iter().filter(|q| q.end.secs() > lo && q.start.secs() < hi).map(|q| json!([q.id.to_string(), secs(q.start), secs(q.end), q.text])).collect();
    Ok(Reply::json(json!({
        "track": {"id": t.id.to_string(), "name": t.name, "language": t.language, "look": format!("{:?}", t.look).to_lowercase(), "burn_in": t.burn_in, "enabled": t.enabled},
        "cues": cues,
        "format": "[id, start, end, text]",
    })))
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TrackAction {
    New,
    Delete,
    Rename,
    Enable,
    Disable,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CaptionTrackArgs {
    /// new (empty track), delete, rename, enable or disable.
    action: TrackAction,
    /// The track (id or name) for delete, rename, enable, disable.
    #[serde(default)]
    track: Option<String>,
    /// Name for new or rename.
    #[serde(default)]
    name: Option<String>,
    /// Language code for new, e.g. "en". Default "en".
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn caption_track(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: CaptionTrackArgs = parse("caption_track", args)?;
    if a.action == TrackAction::Rename && a.name.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err("rename needs a name".into());
    }
    if a.action != TrackAction::New && a.track.is_none() {
        return Err("say which track".into());
    }
    if let Some(l) = &a.language {
        if l.trim().is_empty() || l.len() > 16 {
            return Err("language must be a short code like \"en\"".into());
        }
    }
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        if a.action == TrackAction::New {
            let name = a.name.as_deref().map(str::trim).unwrap_or("");
            if p.seq(seq).map_err(e2s)?.captions.iter().any(|c| c.name.eq_ignore_ascii_case(name) && !name.is_empty()) {
                return Err(format!("there's already a caption track named {name}"));
            }
            let id = p.add_caption_track(seq, name, a.language.as_deref().unwrap_or("en").trim()).map_err(e2s)?;
            let n = p.caption_track(seq, id).map_err(e2s)?.name.clone();
            return Ok(Done::new(seq, format!("new caption track {n}")).with("new", json!(id.to_string())));
        }
        let ct = caption_ref(p.seq(seq).map_err(e2s)?, a.track.as_deref())?;
        match a.action {
            TrackAction::Delete => p.remove_caption_track(seq, ct).map_err(e2s)?,
            TrackAction::Rename => {
                let n = a.name.clone().unwrap().trim().to_string();
                p.update_caption_track(seq, ct, |t| t.name = n).map_err(e2s)?
            }
            TrackAction::Enable | TrackAction::Disable => {
                let on = a.action == TrackAction::Enable;
                p.update_caption_track(seq, ct, |t| t.enabled = on).map_err(e2s)?
            }
            TrackAction::New => unreachable!(),
        }
        let what = match a.action {
            TrackAction::Delete => "deleted",
            TrackAction::Rename => "renamed",
            TrackAction::Enable => "enabled",
            _ => "disabled",
        };
        Ok(Done::new(seq, format!("{what} caption track {ct}")))
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewCue {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CueChange {
    /// Cue id (q12) from get_captions.
    cue: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    start: Option<f64>,
    #[serde(default)]
    end: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditCues {
    /// Caption track id or name. Default: the only one.
    #[serde(default)]
    track: Option<String>,
    /// New cues, timeline seconds. They can't overlap other cues.
    #[serde(default)]
    add: Vec<NewCue>,
    /// Change text and/or timing of cues.
    #[serde(default)]
    edit: Vec<CueChange>,
    /// Cue ids to remove.
    #[serde(default)]
    delete: Vec<String>,
    /// Split a cue in two at a timeline time: [cue, seconds].
    #[serde(default)]
    split: Option<(String, f64)>,
    /// Merge this cue with the next one.
    #[serde(default)]
    merge: Option<String>,
    /// Move cues by seconds (all cues when shift_cues is empty).
    #[serde(default)]
    shift: Option<f64>,
    #[serde(default)]
    shift_cues: Vec<String>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn edit_cues(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: EditCues = parse("edit_cues", args)?;
    if a.add.is_empty() && a.edit.is_empty() && a.delete.is_empty() && a.split.is_none() && a.merge.is_none() && a.shift.is_none() {
        return Err("nothing to do: give add, edit, delete, split, merge or shift".into());
    }
    if !a.shift_cues.is_empty() && a.shift.is_none() {
        return Err("shift_cues needs shift (seconds)".into());
    }
    for c in &a.add {
        if c.text.trim().is_empty() {
            return Err("a cue needs text".into());
        }
        if !(c.end > c.start) || !c.start.is_finite() || !c.end.is_finite() {
            return Err(format!("cue [{}, {}] must end after it starts", c.start, c.end));
        }
    }
    for c in &a.edit {
        if c.text.is_none() && c.start.is_none() && c.end.is_none() {
            return Err(format!("edit of {} changes nothing", c.cue));
        }
        if c.text.as_deref().map(|t| t.trim().is_empty()).unwrap_or(false) {
            return Err(format!("{}: text can't be empty (delete the cue instead)", c.cue));
        }
    }
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let ct = caption_ref(p.seq(seq).map_err(e2s)?, a.track.as_deref())?;
        let mut did = Vec::new();
        let mut new = Vec::new();
        let have = |p: &Project, q: CueId| -> Result<(), String> {
            if p.caption_track(seq, ct).map_err(e2s)?.cues.iter().any(|c| c.id == q) { Ok(()) } else { Err(format!("no cue {q} on {ct} (get_captions lists them)")) }
        };
        if !a.delete.is_empty() {
            let ids: Vec<CueId> = a.delete.iter().map(|s| cue_id(s)).collect::<Result<_, _>>()?;
            for q in &ids {
                have(p, *q)?;
            }
            p.remove_cues(seq, ct, &ids).map_err(e2s)?;
            did.push(format!("deleted {}", ids.len()));
        }
        for c in &a.edit {
            let q = cue_id(&c.cue)?;
            have(p, q)?;
            if c.start.is_some() || c.end.is_some() {
                let cur = p.caption_track(seq, ct).map_err(e2s)?.cues.iter().find(|x| x.id == q).cloned().unwrap();
                let st = c.start.map(|x| at(p, seq, x)).transpose()?.unwrap_or(cur.start);
                let en = c.end.map(|x| at(p, seq, x)).transpose()?.unwrap_or(cur.end);
                if en <= st {
                    return Err(format!("{q} would end before it starts"));
                }
                p.set_cue_timing(seq, ct, q, st, en).map_err(e2s)?;
            }
            if let Some(t) = &c.text {
                p.set_cue_text(seq, ct, q, &t.replace("\\n", "\n")).map_err(e2s)?;
            }
        }
        if !a.edit.is_empty() {
            did.push(format!("edited {}", a.edit.len()));
        }
        for c in &a.add {
            let st = at(p, seq, c.start)?;
            let en = at(p, seq, c.end)?;
            if en <= st {
                return Err(format!("cue [{}, {}] is shorter than a frame", c.start, c.end));
            }
            new.push(p.add_cue(seq, ct, st, en, &c.text.replace("\\n", "\n")).map_err(e2s)?);
        }
        if !a.add.is_empty() {
            did.push(format!("added {}", a.add.len()));
        }
        if let Some((c, t)) = &a.split {
            let q = cue_id(c)?;
            have(p, q)?;
            let t = at(p, seq, *t)?;
            new.push(p.split_cue(seq, ct, q, t).map_err(e2s)?);
            did.push("split 1".into());
        }
        if let Some(c) = &a.merge {
            let q = cue_id(c)?;
            have(p, q)?;
            p.merge_cues(seq, ct, q).map_err(e2s)?;
            did.push("merged 2".into());
        }
        let mut done_shift = None;
        if let Some(sh) = a.shift {
            let ids: Vec<CueId> = a.shift_cues.iter().map(|s| cue_id(s)).collect::<Result<_, _>>()?;
            for q in &ids {
                have(p, *q)?;
            }
            let d = delta(p, seq, sh)?;
            let got = p.shift_cues(seq, ct, &ids, d).map_err(e2s)?;
            did.push(format!("shifted by {:+.2}s", got.secs()));
            done_shift = Some(secs(got));
        }
        let n = p.caption_track(seq, ct).map_err(e2s)?.cues.len();
        let mut d = Done::new(seq, format!("cues on {ct}: {}", did.join(", "))).with("cues_now", json!(n));
        if !new.is_empty() {
            d = d.with("new", json!(new.iter().map(|q| q.to_string()).collect::<Vec<_>>()));
        }
        if let Some(s) = done_shift {
            d = d.with("shifted_by", json!(s));
        }
        Ok(d)
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportCaptions {
    /// .srt or .vtt file path.
    path: String,
    /// Track name. Default: the file name.
    #[serde(default)]
    name: Option<String>,
    /// Default "en".
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn import_captions(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: ImportCaptions = parse("import_captions", args)?;
    let path = std::path::PathBuf::from(a.path.trim());
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if ext != "srt" && ext != "vtt" {
        return Err("import_captions reads .srt or .vtt files".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
    if bytes.len() > 20_000_000 {
        return Err("that caption file is too big".into());
    }
    let text = String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect());
    let vtt = ext == "vtt" || text.trim_start_matches('\u{feff}').trim_start().starts_with("WEBVTT");
    let name = a.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Captions".into()));
    let language = a.language.clone().unwrap_or_else(|| "en".into());
    let file = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let opts = cap::CaptionReadOptions::default();
        let parsed = if vtt { cap::parse_vtt(&text, &opts, p.ids()) } else { cap::parse_srt(&text, &opts, p.ids()) };
        if parsed.cues.is_empty() {
            let mut m = format!("no captions found in {file}");
            if !parsed.warnings.is_empty() {
                m.push_str(&format!(": {}", parsed.warnings.join("; ")));
            }
            return Err(m);
        }
        let n = parsed.cues.len();
        let t = cap::caption_track(p, &name, &language, parsed.cues);
        let id = t.id;
        p.seq_mut(seq).map_err(e2s)?.captions.push(t);
        let mut d = Done::new(seq, format!("imported {n} captions from {file} as {name}")).with("new", json!(id.to_string())).with("cues", json!(n));
        if !parsed.warnings.is_empty() {
            d = d.with("warnings", json!(parsed.warnings));
        }
        Ok(d)
    }))
}
