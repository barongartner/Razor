//! Analysis tools: transcript, search, silences, scenes, beats, loudness. By default they map
//! per-file analysis (source seconds) onto the timeline through each item's source range and
//! speed, so Claude can cut with the numbers directly.

use super::*;
use crate::analysis::{self, Placement, Transcript};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TranscriptArgs {
    /// Media id: return that file's transcript in source seconds instead of the timeline.
    #[serde(default)]
    media: Option<String>,
    /// Only words from this time on (seconds; timeline, or source with media).
    #[serde(default)]
    start: Option<f64>,
    /// Only words before this time.
    #[serde(default)]
    end: Option<f64>,
    /// One line per word with its own start and end. Default false (one line per phrase).
    #[serde(default)]
    words: bool,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchArgs {
    /// Words or phrases, alternatives separated by |, e.g. "um|uh|like|you know".
    query: String,
    /// Search one media file (source seconds) instead of the timeline.
    #[serde(default)]
    media: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SilenceArgs {
    /// Raw silences of one media file in source seconds instead of the timeline.
    #[serde(default)]
    media: Option<String>,
    /// Shortest silence to report, seconds. Default 0.5.
    #[serde(default)]
    min_duration: Option<f64>,
    /// Seconds of breathing room left on each side of speech. Default 0.12.
    #[serde(default)]
    padding: Option<f64>,
    /// Only look from this timeline time on.
    #[serde(default)]
    start: Option<f64>,
    /// Only look before this timeline time.
    #[serde(default)]
    end: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScenesArgs {
    /// One media file in source seconds instead of the timeline.
    #[serde(default)]
    media: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BeatsArgs {
    /// One media file in source seconds instead of the timeline.
    #[serde(default)]
    media: Option<String>,
    /// Only beats from this time on.
    #[serde(default)]
    start: Option<f64>,
    /// Only beats before this time.
    #[serde(default)]
    end: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoudnessArgs {
    /// Media id. Give this or item.
    #[serde(default)]
    media: Option<String>,
    /// Item id: measures the item's media.
    #[serde(default)]
    item: Option<String>,
}

pub(crate) fn load(ctx: &Ctx, p: &Project, media: MediaId, kind: AnalysisKind) -> Result<Option<Arc<J>>, String> {
    match ctx.host.analysis_path(p, media, kind) {
        Some(path) => ctx.json.load(&path).map(Some),
        None => Ok(None),
    }
}

pub(crate) fn load_transcript(ctx: &Ctx, p: &Project, media: MediaId) -> Result<Option<Transcript>, String> {
    match load(ctx, p, media, AnalysisKind::Transcript)? {
        Some(v) => analysis::parse_transcript(&v).map(Some).ok_or_else(|| format!("the transcript file of {media} has no words I can read")),
        None => Ok(None),
    }
}

/// A word on the timeline.
#[derive(Clone, Debug)]
pub(crate) struct TlWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub item: ItemId,
}

/// Audio placements (deduplicated), falling back to video ones when the sequence has no audio.
fn audio_placements(s: &Sequence) -> Vec<Placement> {
    let a = analysis::placements(s, true);
    if a.is_empty() { analysis::placements(s, false) } else { a }
}

/// Words of every audible item with a transcript, in timeline seconds. `only` limits it to
/// those items (and their linked partners). Returns the words and notes about media without
/// transcripts.
pub(crate) fn timeline_words(ctx: &Ctx, p: &Project, s: &Sequence, only: Option<&[ItemId]>) -> Result<(Vec<TlWord>, Vec<String>), String> {
    let mut pl = analysis::placements(s, true);
    pl.extend(analysis::placements(s, false));
    if let Some(ids) = only {
        let links: Vec<LinkId> = ids.iter().filter_map(|i| s.item(*i).and_then(|x| x.link)).collect();
        pl.retain(|x| ids.contains(&x.item) || x.link.map(|l| links.contains(&l)).unwrap_or(false));
    }
    let mut cache: Vec<(MediaId, Option<Transcript>)> = Vec::new();
    let mut words = Vec::new();
    let mut notes = Vec::new();
    // Prefer audio placements; use a video placement only when no audio item plays that media
    // at the same spot.
    let mut used: Vec<(MediaId, i64)> = Vec::new();
    pl.sort_by_key(|x| !x.audio);
    for x in &pl {
        let key = (x.media, (x.start * 1000.0) as i64);
        if used.contains(&key) {
            continue;
        }
        if !cache.iter().any(|(m, _)| *m == x.media) {
            let t = load_transcript(ctx, p, x.media)?;
            if t.is_none() && x.audio {
                notes.push(format!("{} has no transcript yet", x.media));
            }
            cache.push((x.media, t));
        }
        let Some(t) = cache.iter().find(|(m, _)| *m == x.media).and_then(|(_, t)| t.as_ref()) else { continue };
        used.push(key);
        for w in &t.words {
            let mid = (w.start + w.end) / 2.0;
            if mid < x.src_lo || mid >= x.src_hi {
                continue;
            }
            if let Some((a, b)) = x.map_range(w.start.max(x.src_lo), w.end.min(x.src_hi).max(w.start.max(x.src_lo) + 1e-6)) {
                words.push(TlWord { start: a, end: b, text: w.text.clone(), item: x.item });
            }
        }
    }
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    notes.dedup();
    Ok((words, notes))
}

fn phrase_lines(words: &[(f64, f64, &str, String)]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let mut j = i + 1;
        while j < words.len() {
            let prev = &words[j - 1];
            let cur = &words[j];
            let n = j - i;
            let ends_sentence = prev.2.ends_with(['.', '?', '!']);
            if cur.0 - prev.1 > 0.6 || n >= 14 || (ends_sentence && n >= 4) || cur.3 != prev.3 {
                break;
            }
            j += 1;
        }
        let text: Vec<&str> = words[i..j].iter().map(|w| w.2).collect();
        let tag = if words[i].3.is_empty() { String::new() } else { format!(" {}:", words[i].3) };
        lines.push(format!("{:.2}-{:.2}{} {}", words[i].0, words[j - 1].1, tag, text.join(" ")));
        i = j;
    }
    lines
}

pub(crate) fn transcript(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: TranscriptArgs = parse("transcript", args)?;
    let p = ctx.host.project();
    let lo = a.start.unwrap_or(f64::NEG_INFINITY);
    let hi = a.end.unwrap_or(f64::INFINITY);
    let owned_words;
    let owned_tl;
    let (rows, notes, frame): (Vec<(f64, f64, &str, String)>, Vec<String>, &str);
    if let Some(m) = &a.media {
        let id = parse_media(&p, m)?;
        owned_words = load_transcript(ctx, &p, id)?.ok_or_else(|| format!("{id} has no transcript yet (list_media shows analysis status)"))?;
        rows = owned_words.words.iter().filter(|w| w.end > lo && w.start < hi).map(|w| (w.start, w.end, w.text.as_str(), String::new())).collect();
        notes = Vec::new();
        frame = "source seconds";
    } else {
        let sid = seq_of(&p, a.sequence.as_deref())?;
        let s = p.seq(sid).map_err(e2s)?;
        let (w, n) = timeline_words(ctx, &p, s, None)?;
        owned_tl = w;
        rows = owned_tl.iter().filter(|w| w.end > lo && w.start < hi).map(|w| (w.start, w.end, w.text.as_str(), w.item.to_string())).collect();
        notes = n;
        frame = "timeline seconds";
    }
    if rows.is_empty() {
        let mut msg = String::from("no transcript words in that range");
        if !notes.is_empty() {
            msg.push_str(&format!(" ({})", notes.join("; ")));
        }
        return Ok(Reply::text(msg));
    }
    const MAX_LINES: usize = 3000;
    let mut lines: Vec<String> = if a.words {
        rows.iter().map(|w| format!("{:.2}-{:.2} {}", w.0, w.1, w.2)).collect()
    } else {
        phrase_lines(&rows)
    };
    let total = lines.len();
    let mut head = format!("{} {} ({}), {} words", if a.words { "words" } else { "phrases" }, total, frame, rows.len());
    if total > MAX_LINES {
        lines.truncate(MAX_LINES);
        head.push_str(&format!("; showing the first {MAX_LINES}, pass start/end for the rest"));
    }
    if !notes.is_empty() {
        head.push_str(&format!("; {}", notes.join("; ")));
    }
    Ok(Reply::text(format!("{head}\n{}", lines.join("\n"))))
}

fn norm(w: &str) -> String {
    w.chars().filter(|c| c.is_alphanumeric() || *c == '\'').flat_map(|c| c.to_lowercase()).collect()
}

pub(crate) fn search_transcript(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: SearchArgs = parse("search_transcript", args)?;
    let alts: Vec<Vec<String>> = a.query.split('|').map(|q| q.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect::<Vec<_>>()).filter(|v| !v.is_empty()).collect();
    if alts.is_empty() {
        return Err("query is empty".into());
    }
    let p = ctx.host.project();
    let (words, notes, frame): (Vec<TlWord>, Vec<String>, &str) = if let Some(m) = &a.media {
        let id = parse_media(&p, m)?;
        let t = load_transcript(ctx, &p, id)?.ok_or_else(|| format!("{id} has no transcript yet"))?;
        (t.words.into_iter().map(|w| TlWord { start: w.start, end: w.end, text: w.text, item: ItemId(0) }).collect(), vec![], "source")
    } else {
        let sid = seq_of(&p, a.sequence.as_deref())?;
        let (w, n) = timeline_words(ctx, &p, p.seq(sid).map_err(e2s)?, None)?;
        (w, n, "timeline")
    };
    let normed: Vec<String> = words.iter().map(|w| norm(&w.text)).collect();
    let mut hits = Vec::new();
    let mut i = 0;
    while i < words.len() && hits.len() < 300 {
        let mut matched = 0;
        for alt in &alts {
            if i + alt.len() <= words.len() && alt.iter().enumerate().all(|(k, w)| normed[i + k] == *w) {
                matched = alt.len();
                break;
            }
        }
        if matched > 0 {
            let (s, e) = (words[i].start, words[i + matched - 1].end);
            let ctx_lo = i.saturating_sub(4);
            let ctx_hi = (i + matched + 4).min(words.len());
            let context: Vec<&str> = words[ctx_lo..ctx_hi].iter().map(|w| w.text.as_str()).collect();
            let text: Vec<&str> = words[i..i + matched].iter().map(|w| w.text.as_str()).collect();
            let mut h = json!({"start": r3(s), "end": r3(e), "text": text.join(" "), "context": context.join(" ")});
            if words[i].item.0 != 0 {
                h["item"] = json!(words[i].item.to_string());
            }
            hits.push(h);
            i += matched;
        } else {
            i += 1;
        }
    }
    let mut o = json!({"matches": hits.len(), "times": frame, "hits": hits});
    if !notes.is_empty() {
        o["notes"] = json!(notes);
    }
    Ok(Reply::json(o))
}

/// Silences of a media file in source seconds, and what they came from.
fn source_silences(ctx: &Ctx, p: &Project, media: MediaId, min: f64) -> Result<Option<(Vec<(f64, f64)>, &'static str)>, String> {
    if let Some(v) = load(ctx, p, media, AnalysisKind::Silences)? {
        if let Some(r) = analysis::parse_ranges(&v) {
            return Ok(Some((r, "silence analysis")));
        }
    }
    if let Some(t) = load_transcript(ctx, p, media)? {
        let len = p.media(media).map(|m| m.info.duration).filter(|d| *d < Time::MAX).map(|d| d.secs()).unwrap_or(f64::INFINITY);
        let end = if len.is_finite() { len } else { t.words.last().map(|w| w.end).unwrap_or(0.0) };
        return Ok(Some((analysis::silences_from_words(&t.words, (0.0, end), min), "gaps between transcript words")));
    }
    Ok(None)
}

/// `a` minus `b`; both sorted and non-overlapping.
fn subtract(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for &(s, e) in a {
        let mut cur = s;
        for &(bs, be) in b {
            if be <= cur || bs >= e {
                continue;
            }
            if bs > cur {
                out.push((cur, bs));
            }
            cur = cur.max(be);
            if cur >= e {
                break;
            }
        }
        if cur < e {
            out.push((cur, e));
        }
    }
    out
}

pub(crate) fn find_silences(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: SilenceArgs = parse("find_silences", args)?;
    let min = a.min_duration.unwrap_or(0.5).max(0.05);
    let pad = a.padding.unwrap_or(0.12).max(0.0);
    let p = ctx.host.project();
    if let Some(m) = &a.media {
        let id = parse_media(&p, m)?;
        let (r, from) = source_silences(ctx, &p, id, min)?.ok_or_else(|| format!("{id} has no silence or transcript analysis yet"))?;
        let list: Vec<J> = r.iter().filter(|(s, e)| e - s >= min).map(|(s, e)| json!([r3(*s), r3(*e)])).collect();
        return Ok(Reply::json(json!({"media": id.to_string(), "times": "source seconds", "based_on": from, "silences": list})));
    }
    let sid = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(sid).map_err(e2s)?;
    let seq_end = s.duration().secs();
    let frame = s.settings.rate.frame_duration().secs();
    let pl = audio_placements(s);
    // Speech items decide dead air when there are any; otherwise every analysed item counts.
    let mut analysed: Vec<(Placement, Vec<(f64, f64)>, bool)> = Vec::new();
    let mut based_on = Map::new();
    let mut missing = Vec::new();
    for x in &pl {
        let has_words = ctx.host.analysis_path(&p, x.media, AnalysisKind::Transcript).is_some();
        match source_silences(ctx, &p, x.media, min.min(0.3))? {
            Some((r, from)) => {
                based_on.insert(x.media.to_string(), json!(from));
                let mapped: Vec<(f64, f64)> = r.iter().filter_map(|(a, b)| x.map_range(*a, *b)).collect();
                analysed.push((x.clone(), analysis::merge_ranges(mapped, 0.0), has_words));
            }
            None => missing.push(format!("{} ({}) has no silence or transcript analysis", x.item, x.media)),
        }
    }
    let any_speech = analysed.iter().any(|(_, _, w)| *w);
    analysed.retain(|(_, _, w)| *w || !any_speech);
    let covered = analysis::merge_ranges(analysed.iter().map(|(x, _, _)| (x.start, x.end)).collect(), 0.0);
    let sound = analysis::merge_ranges(
        analysed.iter().flat_map(|(x, sil, _)| subtract(&[(x.start, x.end)], sil)).collect(),
        0.0,
    );
    let lo = a.start.unwrap_or(0.0);
    let hi = a.end.unwrap_or(f64::INFINITY);
    // Edit points: a silence that ends (or starts) exactly on a cut gets no padding on that
    // side, or the cut would leave a few-frame flash of the silent clip. The clip across the
    // cut has its own lead-in.
    let edges: Vec<f64> = s.items().filter(|i| i.enabled).flat_map(|i| [i.start.secs(), i.end().secs()]).collect();
    let on_edge = |t: f64| t <= frame || t >= seq_end - frame || edges.iter().any(|e| (e - t).abs() < frame / 2.0);
    let mut out = Vec::new();
    let mut total = 0.0;
    for (s0, e0) in subtract(&covered, &sound) {
        if e0 - s0 < min {
            continue;
        }
        let s1 = if on_edge(s0) { s0 } else { s0 + pad };
        let e1 = if on_edge(e0) { e0 } else { e0 - pad };
        let (s1, e1) = (s1.max(lo), e1.min(hi));
        if e1 - s1 < frame {
            continue;
        }
        let items: Vec<J> = analysed.iter().filter(|(x, _, _)| x.start < e1 && x.end > s1).map(|(x, _, _)| json!(x.item.to_string())).collect();
        total += e1 - s1;
        out.push(json!({"start": r3(s1), "end": r3(e1), "duration": r3(e1 - s1), "items": items}));
    }
    // Gaps where nothing at all plays.
    let all = analysis::merge_ranges(s.items().filter(|i| i.enabled).map(|i| (i.start.secs(), i.end().secs())).collect(), 0.0);
    let gaps: Vec<J> = subtract(&[(0.0, seq_end)], &all)
        .into_iter()
        .filter(|(g0, g1)| g1 - g0 >= frame && *g1 > lo && *g0 < hi)
        .map(|(g0, g1)| json!({"start": r3(g0), "end": r3(g1)}))
        .collect();
    let mut o = json!({
        "times": "timeline seconds", "min_duration": min, "padding": pad,
        "silences": out, "total_silence": r3(total), "gaps": gaps, "based_on": based_on,
        "hint": "padding is already applied; pass the start/end pairs to ripple_delete ranges in one call",
    });
    if any_speech {
        o["counted"] = json!("audio items with a transcript (speech); music without words is ignored");
    }
    if !missing.is_empty() {
        o["missing"] = json!(missing);
    }
    Ok(Reply::json(o))
}

pub(crate) fn find_scenes(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: ScenesArgs = parse("find_scenes", args)?;
    let p = ctx.host.project();
    if let Some(m) = &a.media {
        let id = parse_media(&p, m)?;
        let v = load(ctx, &p, id, AnalysisKind::Scenes)?.ok_or_else(|| format!("{id} has no scene analysis yet"))?;
        let cuts = analysis::parse_scenes(&v).ok_or("scene file has no cuts I can read")?;
        return Ok(Reply::json(json!({"media": id.to_string(), "times": "source seconds", "cuts": cuts.iter().map(|t| r3(*t)).collect::<Vec<_>>()})));
    }
    let sid = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(sid).map_err(e2s)?;
    let mut cuts = Vec::new();
    let mut missing = Vec::new();
    for x in analysis::placements(s, false) {
        let Some(v) = load(ctx, &p, x.media, AnalysisKind::Scenes)? else {
            missing.push(format!("{} ({})", x.item, x.media));
            continue;
        };
        for t in analysis::parse_scenes(&v).unwrap_or_default() {
            if t > x.src_lo && t < x.src_hi {
                cuts.push(json!({"at": r3(x.to_timeline(t)), "item": x.item.to_string()}));
            }
        }
    }
    cuts.sort_by(|a, b| a["at"].as_f64().unwrap_or(0.0).total_cmp(&b["at"].as_f64().unwrap_or(0.0)));
    let mut edits: Vec<f64> = s.video_tracks.iter().flat_map(|t| t.items.iter().flat_map(|i| [secs(i.start), secs(i.end())])).collect();
    edits.sort_by(f64::total_cmp);
    edits.dedup();
    let mut o = json!({"times": "timeline seconds", "scene_cuts": cuts, "edit_points": edits});
    if !missing.is_empty() {
        o["no_scene_analysis"] = json!(missing);
    }
    Ok(Reply::json(o))
}

pub(crate) fn find_beats(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: BeatsArgs = parse("find_beats", args)?;
    let lo = a.start.unwrap_or(f64::NEG_INFINITY);
    let hi = a.end.unwrap_or(f64::INFINITY);
    let p = ctx.host.project();
    let keep = |t: f64| t >= lo && t < hi;
    if let Some(m) = &a.media {
        let id = parse_media(&p, m)?;
        let v = load(ctx, &p, id, AnalysisKind::Beats)?.ok_or_else(|| format!("{id} has no beat analysis yet"))?;
        let b = analysis::parse_beats(&v).ok_or("beat file has no beats I can read")?;
        return Ok(Reply::json(json!({
            "media": id.to_string(), "times": "source seconds", "bpm": b.bpm, "confidence": b.confidence,
            "beats": b.beats.iter().copied().filter(|t| keep(*t)).map(r3).collect::<Vec<_>>(),
            "downbeats": b.downbeats.iter().copied().filter(|t| keep(*t)).map(r3).collect::<Vec<_>>(),
        })));
    }
    let sid = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(sid).map_err(e2s)?;
    let mut out = Vec::new();
    for x in audio_placements(s) {
        let Some(v) = load(ctx, &p, x.media, AnalysisKind::Beats)? else { continue };
        let Some(b) = analysis::parse_beats(&v) else { continue };
        let map = |list: &[f64]| -> Vec<f64> {
            let mut v: Vec<f64> = list.iter().filter(|t| **t >= x.src_lo && **t < x.src_hi).map(|t| r3(x.to_timeline(*t))).filter(|t| keep(*t)).collect();
            v.sort_by(f64::total_cmp);
            v
        };
        let mut o = json!({"item": x.item.to_string(), "media": x.media.to_string(), "bpm": b.bpm.map(|v| r3(v * x.rate)), "beats": map(&b.beats), "downbeats": map(&b.downbeats)});
        if let Some(c) = b.confidence {
            o["confidence"] = json!(r3(c));
            if c < 0.3 {
                o["warning"] = json!("low confidence: no steady pulse, don't trust this grid");
            }
        }
        out.push(o);
    }
    if out.is_empty() {
        return Ok(Reply::text("no audio on this sequence has beat analysis yet (list_media shows analysis status)"));
    }
    Ok(Reply::json(json!({"times": "timeline seconds", "music": out})))
}

pub(crate) fn loudness(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: LoudnessArgs = parse("loudness", args)?;
    let p = ctx.host.project();
    let id = match (&a.media, &a.item) {
        (Some(m), _) => parse_media(&p, m)?,
        (None, Some(i)) => {
            let iid = parse_item(i)?;
            let sid = seq_with_item(&p, None, iid)?;
            p.seq(sid).map_err(e2s)?.item(iid).and_then(|x| x.media()).ok_or_else(|| format!("{iid} is not a media clip"))?
        }
        _ => return Err("give media or item".into()),
    };
    let v = load(ctx, &p, id, AnalysisKind::Loudness)?.ok_or_else(|| format!("{id} has no loudness analysis yet"))?;
    let Some(l) = analysis::parse_loudness(&v) else {
        let raw: String = v.to_string().chars().take(2000).collect();
        return Ok(Reply::text(format!("loudness file of {id} (unrecognised shape): {raw}")));
    };
    let step = (l.series.len() / 120).max(1);
    let series: Vec<J> = l.series.iter().step_by(step).map(|(t, y)| json!([r3(*t), r3(*y)])).collect();
    Ok(Reply::json(json!({
        "media": id.to_string(), "integrated_lufs": l.integrated_lufs.map(r3), "range_lu": l.range_lu.map(r3),
        "true_peak_db": l.true_peak_db.map(r3), "short_term": series, "times": "source seconds",
    })))
}

#[cfg(test)]
mod tests {
    #[test]
    fn subtract_ranges() {
        let r = super::subtract(&[(0.0, 10.0)], &[(1.0, 2.0), (5.0, 6.0), (9.0, 12.0)]);
        assert_eq!(r, vec![(0.0, 1.0), (2.0, 5.0), (6.0, 9.0)]);
        assert_eq!(super::subtract(&[(0.0, 1.0)], &[]), vec![(0.0, 1.0)]);
    }
}
