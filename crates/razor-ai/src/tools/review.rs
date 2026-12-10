//! `review_cut`: watch the whole cut the way an editor scrubs it before giving notes. One
//! call returns the shot list with lengths, pacing numbers (average and median shot length,
//! the longest holds, how many cuts land on the music's beat, how much of it has someone
//! talking, where music plays), what sits on top (titles, shapes, captions, transitions,
//! effects, speed changes), and a contact sheet: one small frame from the middle of each shot
//! with its timecode, so Claude can judge story, pacing and look without eight `look` calls.

use super::media::{load, timeline_words};
use super::*;
use crate::analysis;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewArgs {
    #[serde(default)]
    sequence: Option<String>,
    /// Window in timeline seconds. Default: all.
    #[serde(default)]
    start: Option<f64>,
    #[serde(default)]
    end: Option<f64>,
    /// Contact sheet frames, 0 to 24. Default 16.
    #[serde(default)]
    frames: Option<usize>,
    /// Frame width, 96 to 384. Default 224.
    #[serde(default)]
    width: Option<u32>,
}

/// One stretch of picture: what's on top between two edit points.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shot {
    pub start: f64,
    pub end: f64,
    pub item: Option<ItemId>,
    pub name: String,
    pub track: String,
    pub what: &'static str,
    pub speed: Option<f64>,
}

impl Shot {
    pub fn len(&self) -> f64 {
        self.end - self.start
    }
}

fn what_of(k: &ItemKind) -> &'static str {
    match k {
        ItemKind::Media { .. } => "clip",
        ItemKind::Nested { .. } => "nested",
        ItemKind::Multicam { .. } => "multicam",
        ItemKind::Title(_) => "title",
        ItemKind::Shape(_) => "shape",
        ItemKind::Generator(_) => "generator",
        ItemKind::Adjustment => "adjustment",
        _ => "other",
    }
}

/// Items that carry their own picture (a full-frame shot), as opposed to graphics laid over it.
fn is_picture(k: &ItemKind) -> bool {
    matches!(k, ItemKind::Media { .. } | ItemKind::Nested { .. } | ItemKind::Multicam { .. } | ItemKind::Generator(_))
}

/// The shot list: for every stretch between edit points, the topmost visible picture item.
/// Titles, shapes and adjustment layers don't make shots (they're listed as overlays).
/// Consecutive stretches of the same item merge; stretches with no picture are gaps.
pub(crate) fn shots(s: &Sequence, lo: f64, hi: f64) -> Vec<Shot> {
    let tracks: Vec<&Track> = s.video_tracks.iter().filter(|t| !t.hidden).collect();
    let mut pts: Vec<f64> = vec![lo, hi];
    for t in &tracks {
        for it in t.items.iter().filter(|i| i.enabled && is_picture(&i.kind)) {
            for x in [it.start.secs(), it.end().secs()] {
                if x > lo && x < hi {
                    pts.push(x);
                }
            }
        }
    }
    pts.sort_by(f64::total_cmp);
    pts.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let mut out: Vec<Shot> = Vec::new();
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b - a < 1e-6 {
            continue;
        }
        let mid = Time::from_secs((a + b) / 2.0);
        let top = tracks.iter().rev().find_map(|t| {
            t.items.iter().find(|i| i.enabled && is_picture(&i.kind) && i.start <= mid && mid < i.end()).map(|i| (*t, i))
        });
        let shot = match top {
            Some((t, it)) => Shot {
                start: a,
                end: b,
                item: Some(it.id),
                name: it.name.clone(),
                track: t.name.clone(),
                what: what_of(&it.kind),
                speed: it.speed().map(|sp| if sp.remap.is_empty() { sp.rate } else { f64::NAN }),
            },
            None => Shot { start: a, end: b, item: None, name: "(gap)".into(), track: String::new(), what: "gap", speed: None },
        };
        match out.last_mut() {
            Some(last) if last.item == shot.item && (last.end - shot.start).abs() < 1e-6 => last.end = shot.end,
            _ => out.push(shot),
        }
    }
    out
}

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

/// Seconds covered by ranges (already merged), clipped to [lo, hi].
fn covered(r: &[(f64, f64)], lo: f64, hi: f64) -> f64 {
    r.iter().map(|(a, b)| (b.min(hi) - a.max(lo)).max(0.0)).sum()
}

/// Which picks of `n` shots go on the contact sheet when only `k` fit: spread evenly, always
/// the first and the last.
pub(crate) fn pick_even(n: usize, k: usize) -> Vec<usize> {
    if k == 0 || n == 0 {
        return Vec::new();
    }
    if n <= k {
        return (0..n).collect();
    }
    if k == 1 {
        return vec![0];
    }
    let mut v: Vec<usize> = (0..k).map(|i| ((i as f64) * (n - 1) as f64 / (k - 1) as f64).round() as usize).collect();
    v.dedup();
    v
}

pub(crate) fn review_cut(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: ReviewArgs = parse("review_cut", args)?;
    let want = a.frames.unwrap_or(16);
    if want > 24 {
        return Err("frames must be 0 to 24".into());
    }
    let width = a.width.unwrap_or(224);
    if !(96..=384).contains(&width) {
        return Err("width must be 96 to 384 pixels".into());
    }
    let p = ctx.host.project();
    let sid = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(sid).map_err(e2s)?;
    let dur = s.duration().secs();
    if dur <= 0.0 {
        return Ok(Reply::text(format!("{} is empty: nothing to review yet", s.name)));
    }
    let lo = a.start.unwrap_or(0.0).clamp(0.0, dur);
    let hi = a.end.unwrap_or(dur).clamp(lo, dur);
    if hi - lo < 0.01 {
        return Err("the review window is empty".into());
    }
    let fd = s.settings.rate.frame_duration().secs();
    let list = shots(s, lo, hi);
    let real: Vec<&Shot> = list.iter().filter(|x| x.item.is_some()).collect();
    let lens: Vec<f64> = real.iter().map(|x| x.len()).collect();
    let gaps: Vec<J> = list.iter().filter(|x| x.item.is_none() && x.len() > fd * 0.5).map(|x| json!([r3(x.start), r3(x.end)])).collect();

    // Music: beats of every audible placement with beat analysis, in timeline seconds.
    let mut beats: Vec<f64> = Vec::new();
    let mut music: Vec<(f64, f64)> = Vec::new();
    let mut bpm: Vec<f64> = Vec::new();
    for x in analysis::placements(s, true) {
        let Some(v) = load(ctx, &p, x.media, AnalysisKind::Beats)? else { continue };
        let Some(b) = analysis::parse_beats(&v) else { continue };
        if b.confidence.map(|c| c < 0.3).unwrap_or(false) || b.beats.len() < 4 {
            continue;
        }
        music.push((x.start, x.end));
        if let Some(v) = b.bpm {
            bpm.push(r3(v * x.rate));
        }
        beats.extend(b.beats.iter().filter(|t| **t >= x.src_lo && **t < x.src_hi).map(|t| x.to_timeline(*t)));
    }
    beats.sort_by(f64::total_cmp);
    let music = analysis::merge_ranges(music, 0.05);

    // Cuts: shot boundaries inside the window (not its edges).
    let cuts: Vec<f64> = list.windows(2).map(|w| w[1].start).filter(|t| *t > lo + 1e-6 && *t < hi - 1e-6).collect();
    let tol = (1.5 * fd).max(0.04);
    let near_beat = |t: f64| {
        let i = beats.partition_point(|b| *b < t);
        let d1 = if i < beats.len() { (beats[i] - t).abs() } else { f64::INFINITY };
        let d0 = if i > 0 { (t - beats[i - 1]).abs() } else { f64::INFINITY };
        d0.min(d1)
    };
    let cuts_in_music: Vec<f64> = cuts.iter().copied().filter(|t| music.iter().any(|(a, b)| t >= a && t < b)).collect();
    let on_beat = cuts_in_music.iter().filter(|t| near_beat(**t) <= tol).count();
    let off_beat: Vec<J> = cuts_in_music.iter().filter(|t| near_beat(**t) > tol).take(12).map(|t| json!(r3(*t))).collect();

    // Speech: transcript words merged into talking stretches.
    let (words, notes) = timeline_words(ctx, &p, s, None)?;
    let talk = analysis::merge_ranges(words.iter().filter(|w| w.end > lo && w.start < hi).map(|w| (w.start, w.end)).collect(), 0.6);
    let span = hi - lo;

    // On top of the picture.
    let mut titles = Vec::new();
    let mut shapes = 0usize;
    let mut adjustments = 0usize;
    let mut fx: Vec<String> = Vec::new();
    let mut speed_changes = 0usize;
    for t in s.video_tracks.iter().filter(|t| !t.hidden) {
        for it in t.items.iter().filter(|i| i.enabled && i.end().secs() > lo && i.start.secs() < hi) {
            match &it.kind {
                ItemKind::Title(_) => titles.push(json!({"at": r3(it.start.secs()), "len": r3(it.duration.secs()), "text": it.name})),
                ItemKind::Shape(_) => shapes += 1,
                ItemKind::Adjustment => adjustments += 1,
                _ => {}
            }
            if let Some(sp) = it.speed() {
                if !sp.remap.is_empty() || (sp.rate - 1.0).abs() > 1e-6 || sp.reverse {
                    speed_changes += 1;
                }
            }
            for e in &it.effects {
                if e.enabled && !matches!(e.kind.as_str(), "razor.transform" | "razor.opacity") && !fx.contains(&e.kind) {
                    fx.push(e.kind.clone());
                }
            }
        }
    }
    let transitions: usize = s.video_tracks.iter().map(|t| t.transitions.iter().filter(|x| x.at.secs() >= lo && x.at.secs() <= hi).count()).sum();
    let cues: usize = s.captions.iter().map(|c| c.cues.iter().filter(|q| q.end.secs() > lo && q.start.secs() < hi).count()).sum();

    let mut longest: Vec<&&Shot> = real.iter().collect();
    longest.sort_by(|a, b| b.len().total_cmp(&a.len()));
    let shot_json = |i: usize, x: &Shot| {
        let mut o = json!({"n": i + 1, "start": r3(x.start), "end": r3(x.end), "len": r3(x.len()), "what": x.what, "name": x.name, "track": x.track});
        if let Some(it) = x.item {
            o["item"] = json!(it.to_string());
        }
        match x.speed {
            Some(v) if v.is_nan() => o["speed"] = json!("ramp"),
            Some(v) if (v - 1.0).abs() > 1e-6 => o["speed"] = json!(r3(v)),
            _ => {}
        }
        o
    };
    let mut summary = json!({
        "sequence": s.name,
        "canvas": format!("{}x{} at {} fps", s.settings.width, s.settings.height, r3(s.settings.rate.fps())),
        "window": [r3(lo), r3(hi)],
        "length": r3(span),
        "pacing": {
            "shots": real.len(),
            "cuts": cuts.len(),
            "average_shot": if lens.is_empty() { 0.0 } else { r3(lens.iter().sum::<f64>() / lens.len() as f64) },
            "median_shot": r3(median(lens.clone())),
            "shortest": r3(lens.iter().copied().fold(f64::INFINITY, f64::min).min(span)),
            "longest_holds": longest.iter().take(3).map(|x| json!({"start": r3(x.start), "len": r3(x.len()), "name": x.name})).collect::<Vec<_>>(),
            "gaps": gaps,
        },
        "speech": {
            "talking": r3(covered(&talk, lo, hi)),
            "share": r3(covered(&talk, lo, hi) / span),
            "first_words_at": talk.first().map(|t| r3(t.0.max(lo))),
        },
        "music": {
            "playing": r3(covered(&music, lo, hi)),
            "bpm": bpm,
            "cuts_in_music": cuts_in_music.len(),
            "cuts_on_beat": on_beat,
            "off_beat_cuts": off_beat,
        },
        "on_top": {
            "titles": titles,
            "shapes": shapes,
            "adjustment_layers": adjustments,
            "caption_cues": cues,
            "transitions": transitions,
            "speed_changes": speed_changes,
            "effects": fx,
        },
        "shot_list": list.iter().filter(|x| x.item.is_some()).enumerate().map(|(i, x)| shot_json(i, x)).collect::<Vec<_>>(),
    });
    if beats.is_empty() {
        summary["music"]["note"] = json!("no music with beat analysis on this sequence");
    }
    // The hook spending the payoff: the first and last shots come from the same file.
    let media_of = |x: &Shot| x.item.and_then(|i| s.item(i)).and_then(|i| i.media());
    if let (Some(a), Some(b)) = (real.first(), real.last()) {
        if real.len() > 2 && media_of(a).is_some() && media_of(a) == media_of(b) {
            summary["warnings"] = json!([format!("opens and closes on the same clip ({}): the hook gives away the ending", a.name)]);
        }
    }
    if !notes.is_empty() {
        summary["speech"]["notes"] = json!(notes);
    }

    let mut blocks = vec![Block::Text(summary.to_string())];
    let pick = pick_even(real.len(), want);
    if !pick.is_empty() {
        let last = (dur - fd).max(0.0);
        let times: Vec<Time> = pick.iter().map(|i| Time::from_secs(((real[*i].start + real[*i].end) / 2.0).min(last))).collect();
        let mut frames = Vec::with_capacity(times.len());
        for chunk in times.chunks(8) {
            frames.extend(ctx.host.render_frames(sid, chunk, width)?);
        }
        blocks.push(Block::Text(format!("Contact sheet: {} of {} shots, the middle frame of each", frames.len(), real.len())));
        for (f, i) in frames.into_iter().zip(&pick) {
            let x = real[*i];
            blocks.push(Block::Text(format!("shot {} at {:.2}s to {:.2}s ({:.2}s) {}", i + 1, x.start, x.end, x.len(), x.name)));
            blocks.push(Block::Image { mime: f.mime, data: f.data });
        }
    }
    Ok(Reply { blocks })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_sheet_picks_spread_evenly_with_both_ends() {
        assert_eq!(pick_even(5, 16), vec![0, 1, 2, 3, 4]);
        assert_eq!(pick_even(40, 4), vec![0, 13, 26, 39]);
        assert_eq!(pick_even(40, 1), vec![0]);
        assert!(pick_even(0, 8).is_empty() && pick_even(8, 0).is_empty());
    }
}
