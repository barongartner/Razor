//! Smart edits on razor-smart: silence and filler cutting, music remix, cut to the beat,
//! highlights, multicam SmartSwitch and cleanup. razor-smart plans from analysis results (read
//! here, outside the project lock); `Project::apply_smart_plan` makes the edits inside the AI
//! message's History transaction.

use super::media::{load, load_transcript};
use super::*;
use crate::analysis;
use razor_core::ops::smart::{SmartEdit, SmartPlan};
use razor_smart::{BeatGrid, Envelope};

fn t(s: f64) -> Time {
    Time::from_secs(s)
}

/// Source range an item shows.
fn source_range(it: &Item) -> Option<TimeRange> {
    razor_segment::item_source_range(it)
}

/// A media file's transcript words as razor-core words (source time).
fn words_of(ctx: &Ctx, p: &Project, media: MediaId) -> Result<Vec<Word>, String> {
    Ok(load_transcript(ctx, p, media)?.map(|tr| tr.words.iter().map(|w| Word { start: t(w.start), end: t(w.end.max(w.start)), text: w.text.clone() }).collect()).unwrap_or_default())
}

fn silences_of(ctx: &Ctx, p: &Project, media: MediaId) -> Result<Option<Vec<TimeRange>>, String> {
    Ok(load(ctx, p, media, AnalysisKind::Silences)?.and_then(|v| analysis::parse_ranges(&v)).map(|r| r.into_iter().map(|(a, b)| TimeRange::new(t(a), t(b))).collect()))
}

fn scenes_of(ctx: &Ctx, p: &Project, media: MediaId) -> Result<Option<Vec<Time>>, String> {
    Ok(load(ctx, p, media, AnalysisKind::Scenes)?.and_then(|v| analysis::parse_scenes(&v)).map(|v| v.into_iter().map(t).collect()))
}

fn grid_of(ctx: &Ctx, p: &Project, media: MediaId) -> Result<Option<BeatGrid>, String> {
    Ok(load(ctx, p, media, AnalysisKind::Beats)?.and_then(|v| analysis::parse_beats(&v)).filter(|b| !b.beats.is_empty()).map(|b| {
        let bpm = b.bpm.unwrap_or_else(|| {
            let n = b.beats.len();
            if n > 1 { 60.0 * (n - 1) as f64 / (b.beats[n - 1] - b.beats[0]).max(1e-3) } else { 120.0 }
        });
        BeatGrid::new(b.beats.into_iter().map(t).collect(), b.downbeats.into_iter().map(t).collect(), bpm)
    }))
}

/// Loudness curve (dB, source time) as an envelope, when the analysis has a series.
fn loudness_env(ctx: &Ctx, p: &Project, media: MediaId) -> Result<Option<Envelope>, String> {
    let Some(l) = load(ctx, p, media, AnalysisKind::Loudness)?.and_then(|v| analysis::parse_loudness(&v)) else { return Ok(None) };
    if l.series.len() < 2 {
        return Ok(None);
    }
    let hop = (l.series[1].0 - l.series[0].0).max(0.01);
    Ok(Some(Envelope::new(t(l.series[0].0), t(hop), l.series.iter().map(|x| x.1 as f32).collect())))
}

/// Item ids from strings, checked against the sequence.
fn items_in(s: &Sequence, refs: &[String]) -> Result<Vec<ItemId>, String> {
    refs.iter()
        .map(|r| {
            let id = parse_item(r)?;
            s.item(id).map(|_| id).ok_or_else(|| format!("no item {r} in {} (call get_project)", s.id))
        })
        .collect()
}

/// One item per linked clip: the audio partner when there is one (that's where speech
/// timing lives), else the item itself.
pub(crate) fn sound_side(s: &Sequence, ids: &[ItemId]) -> Vec<ItemId> {
    let mut out: Vec<ItemId> = Vec::new();
    let mut links = Vec::new();
    for id in ids {
        let Some(it) = s.item(*id) else { continue };
        let pick = match it.link {
            Some(l) => {
                if links.contains(&l) {
                    continue;
                }
                links.push(l);
                s.audio_tracks.iter().flat_map(|t| t.items.iter()).find(|i| i.link == Some(l)).map(|i| i.id).unwrap_or(*id)
            }
            None => *id,
        };
        if !out.contains(&pick) {
            out.push(pick);
        }
    }
    out
}

/// Every media clip on the sequence, one per linked clip, sound side first.
fn all_clips(s: &Sequence) -> Vec<ItemId> {
    let ids: Vec<ItemId> = s.audio_tracks.iter().chain(s.video_tracks.iter()).flat_map(|t| t.items.iter()).filter(|i| i.media().is_some()).map(|i| i.id).collect();
    sound_side(s, &ids)
}

fn apply_plan(p: &mut Project, seq: SequenceId, plan: &SmartPlan, summary: String) -> Result<Done, String> {
    if plan.is_empty() {
        return Err(format!("nothing to do: {summary}"));
    }
    let r = p.apply_smart_plan(seq, plan).map_err(e2s)?;
    let mut d = Done::new(seq, summary).touch(r.touched.iter().copied()).touch(r.created.iter().copied());
    if r.removed > Time::ZERO {
        d = d.with("removed_seconds", json!(secs(r.removed)));
    }
    if !r.created.is_empty() {
        d = d.with("new", json!(r.created.iter().map(|i| i.to_string()).collect::<Vec<_>>()));
    }
    if !r.notes.is_empty() {
        d = d.with("notes", json!(r.notes.iter().take(8).collect::<Vec<_>>()));
    }
    Ok(d)
}

fn ranges_json(r: &[TimeRange]) -> J {
    J::Array(r.iter().take(40).map(|x| json!([secs(x.start), secs(x.end)])).collect())
}

// ---------------------------------------------------------------- silences and fillers ----

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Aggressiveness {
    Gentle,
    Normal,
    Tight,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveSilences {
    /// Talking clips. Default: every clip with a transcript or silence analysis.
    #[serde(default)]
    items: Option<Vec<String>>,
    /// gentle (only long pauses), normal (default), tight (every pause).
    #[serde(default)]
    aggressiveness: Option<Aggressiveness>,
    /// Seconds of air kept next to speech. Default by aggressiveness (normal 0.12).
    #[serde(default)]
    padding: Option<f64>,
    /// Cut dead air. Default true.
    #[serde(default)]
    silences: Option<bool>,
    /// Cut um, uh, and "like"/"you know" when set off by pauses. Default true.
    #[serde(default)]
    fillers: Option<bool>,
    /// Only report what would go (count, seconds, fillers); change nothing.
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn remove_silences(ctx: &Ctx, args: J) -> Result<Prepared, String> {
    let a: RemoveSilences = parse("remove_silences_and_fillers", args)?;
    let p = ctx.host.project();
    let seq = match a.items.as_ref().and_then(|v| v.first()) {
        Some(first) => seq_with_item(&p, a.sequence.as_deref(), parse_item(first)?)?,
        None => seq_of(&p, a.sequence.as_deref())?,
    };
    let s = p.seq(seq).map_err(e2s)?;
    let explicit = a.items.is_some();
    let ids = match &a.items {
        Some(r) => sound_side(s, &items_in(s, r)?),
        None => all_clips(s),
    };
    let mut opts = razor_smart::CutOptions::default();
    match a.aggressiveness.unwrap_or(Aggressiveness::Normal) {
        Aggressiveness::Gentle => {
            opts.min_silence = Time::from_millis(900);
            opts.padding = Time::from_millis(200);
            opts.weak_fillers.clear();
        }
        Aggressiveness::Normal => {}
        Aggressiveness::Tight => {
            opts.min_silence = Time::from_millis(250);
            opts.padding = Time::from_millis(70);
            opts.min_keep = Time::from_millis(350);
        }
    }
    if let Some(pad) = a.padding {
        opts.padding = t(pad.clamp(0.0, 2.0));
    }
    opts.cut_silences = a.silences.unwrap_or(true);
    opts.cut_fillers = a.fillers.unwrap_or(true);
    if !opts.cut_silences && !opts.cut_fillers {
        return Err("silences and fillers are both off: nothing to cut".into());
    }
    let mut ranges: Vec<TimeRange> = Vec::new();
    let mut total = razor_smart::CutSummary::default();
    let mut missing = Vec::new();
    let mut used = 0;
    for id in &ids {
        let it = s.item(*id).expect("checked");
        let Some(media) = it.media() else { continue };
        let words = words_of(ctx, &p, media)?;
        let sil = silences_of(ctx, &p, media)?;
        if words.is_empty() && sil.is_none() {
            if explicit {
                missing.push(format!("{id} ({media}) has no transcript or silence analysis yet"));
            }
            continue;
        }
        if words.is_empty() && opts.cut_fillers && !opts.cut_silences {
            missing.push(format!("{id} has no transcript, so no fillers"));
            continue;
        }
        let mut o = opts.clone();
        o.range = source_range(it);
        let plan = razor_smart::plan_cuts(sil.as_deref().unwrap_or(&[]), &words, &o);
        ranges.extend(plan.timeline_ranges(it));
        used += 1;
        let sm = &plan.summary;
        total.removed += sm.removed;
        total.cuts += sm.cuts;
        total.silences += sm.silences;
        total.fillers += sm.fillers;
        for (k, v) in &sm.filler_counts {
            *total.filler_counts.entry(k.clone()).or_default() += v;
        }
    }
    if used == 0 {
        let mut m = "no clip has a transcript or silence analysis to cut from".to_string();
        if !missing.is_empty() {
            m = missing.join("; ");
        }
        return Err(m);
    }
    let ranges = razor_core::ops::smart::normalize_ranges(&ranges);
    let removed: Time = ranges.iter().fold(Time::ZERO, |a, r| a + r.duration());
    let before = s.duration();
    let summary = format!(
        "{} cuts ({} silences, {} fillers), {:.2}s removed",
        ranges.len(),
        total.silences,
        total.fillers,
        removed.secs()
    );
    if a.dry_run {
        let mut out = json!({
            "dry_run": true,
            "cuts": ranges.len(),
            "silences": total.silences,
            "fillers": total.fillers,
            "filler_words": total.filler_counts,
            "removed_seconds": secs(removed),
            "duration_before": secs(before),
            "duration_after": secs(before - removed),
            "ranges": ranges_json(&ranges),
        });
        if !missing.is_empty() {
            out["skipped"] = json!(missing);
        }
        return Ok(Prepared::Reply(Reply::json(out)));
    }
    if ranges.is_empty() {
        return Err("nothing to cut: no pauses or fillers over the thresholds".into());
    }
    let fillers = total.filler_counts.clone();
    Ok(Prepared::Edit(Box::new(move |p: &mut Project| {
        let plan = SmartPlan::new("Cut silences and fillers").with(SmartEdit::RippleDelete { ranges, tracks: Vec::new() });
        let mut d = apply_plan(p, seq, &plan, summary)?;
        if !fillers.is_empty() {
            d = d.with("filler_words", json!(fillers));
        }
        if !missing.is_empty() {
            d = d.with("skipped", json!(missing));
        }
        Ok(d)
    })))
}

// ---------------------------------------------------------------- remix ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemixMusic {
    /// The music clip on the timeline.
    item: String,
    /// Length to hit, seconds. Cuts on bars with crossfades; keeps intro and ending.
    target_seconds: f64,
}

pub(crate) fn remix_music(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: RemixMusic = parse("remix_music", args)?;
    let p = ctx.host.project();
    let item = parse_item(&a.item)?;
    let seq = seq_with_item(&p, None, item)?;
    let s = p.seq(seq).map_err(e2s)?;
    let it = s.item(item).cloned().ok_or("no such item")?;
    let track = s.track_of(item).map(|t| t.id).ok_or("item has no track")?;
    let media = it.media().ok_or("remix needs a music clip from the bin")?;
    let m = p.media(media).ok_or("media missing")?;
    if !(a.target_seconds > 1.0) {
        return Err("target_seconds must be over 1".into());
    }
    let grid = grid_of(ctx, &p, media)?.ok_or_else(|| format!("{} has no beat analysis yet; remix needs beats", m.name))?;
    let music = razor_smart::Music { duration: m.info.duration, grid, loudness: loudness_env(ctx, &p, media)?, novelty: None, beat_features: Vec::new() };
    let target = Time::from_secs(a.target_seconds).round_frame(rate_of(&p, seq));
    let plan = razor_smart::remix(&music, &razor_smart::RemixOptions::new(target));
    let smart = plan.to_plan_replacing(&it, track).ok_or("remix needs a music clip from the bin")?;
    let info = (secs(plan.duration), plan.segments.len(), serde_json::to_value(plan.method).unwrap_or(J::Null));
    Ok(Box::new(move |p: &mut Project| {
        let d = apply_plan(p, seq, &smart, format!("remixed {} to {:.2}s ({} pieces)", m_name(p, media), info.0, info.1))?;
        Ok(d.with("duration", json!(info.0)).with("method", info.2))
    }))
}

fn m_name(p: &Project, m: MediaId) -> String {
    p.media(m).map(|x| x.name.clone()).unwrap_or_else(|| m.to_string())
}

// ---------------------------------------------------------------- cut to the beat ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CutToBeat {
    /// Clips (B-roll) to re-cut into a montage from the earliest one's start, in order. Omit to snap the cuts on `track`.
    #[serde(default)]
    items: Option<Vec<String>>,
    /// Music clip with beats. Default: the first one on the timeline.
    #[serde(default)]
    music: Option<String>,
    /// Beats per shot. Default: 4, shorter where the music is loud.
    #[serde(default)]
    every_n_beats: Option<u32>,
    /// Snap mode: the video track whose cuts move. Default V1.
    #[serde(default)]
    track: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn cut_to_beat(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: CutToBeat = parse("cut_to_beat", args)?;
    let p = ctx.host.project();
    let seq = match (&a.music, a.items.as_ref().and_then(|v| v.first())) {
        (Some(m), _) => seq_with_item(&p, a.sequence.as_deref(), parse_item(m)?)?,
        (None, Some(i)) => seq_with_item(&p, a.sequence.as_deref(), parse_item(i)?)?,
        _ => seq_of(&p, a.sequence.as_deref())?,
    };
    let s = p.seq(seq).map_err(e2s)?;
    // The music and its beats on the timeline.
    let candidates: Vec<ItemId> = match &a.music {
        Some(m) => items_in(s, std::slice::from_ref(m))?,
        None => s.audio_tracks.iter().flat_map(|t| t.items.iter()).map(|i| i.id).collect(),
    };
    let mut found = None;
    for id in candidates {
        let it = s.item(id).expect("in sequence");
        if let Some(m) = it.media() {
            if let Some(g) = grid_of(ctx, &p, m)? {
                found = Some((it.clone(), m, g));
                break;
            }
        }
    }
    let (music, music_media, grid) = found.ok_or("no music clip with beat analysis on the timeline (pass music, or wait for the beats analysis)")?;
    let tl_grid = grid.on_timeline(&music);
    if tl_grid.beats.is_empty() {
        return Err("the music clip shows none of its beats".into());
    }
    match &a.items {
        Some(refs) => {
            let ids = items_in(s, refs)?;
            let mut clips = Vec::new();
            let mut video: Vec<ItemId> = Vec::new();
            let mut track = None;
            let mut start = Time::MAX;
            for id in &ids {
                let it = s.item(*id).expect("checked");
                let Some(m) = it.media() else { return Err(format!("{id} is not a media clip")) };
                let Some(src) = source_range(it) else { continue };
                // Picture side of each clip.
                let vid = if s.video_tracks.iter().any(|t| t.items.iter().any(|i| i.id == *id)) {
                    *id
                } else {
                    it.link.and_then(|l| s.video_tracks.iter().flat_map(|t| t.items.iter()).find(|i| i.link == Some(l)).map(|i| i.id)).ok_or_else(|| format!("{id} has no picture"))?
                };
                if video.contains(&vid) {
                    continue;
                }
                video.push(vid);
                track.get_or_insert(s.track_of(vid).map(|t| t.id).expect("in sequence"));
                start = start.min(it.start);
                clips.push(razor_smart::MontageClip { media: m, source: src, anchor: None });
            }
            let mut opts = razor_smart::MontageOptions { start, end: Some(music.end()), ..Default::default() };
            if let Some(n) = a.every_n_beats {
                opts.beats_per_shot = n.clamp(1, 32);
                opts.energy_aware = false;
                opts.align_to_bars = n >= tl_grid.beats_per_bar.max(1);
            }
            let energy = if opts.energy_aware {
                loudness_env(ctx, &p, music_media)?.map(|e| Envelope::new(e.start + music.start - music.source_in().unwrap_or(Time::ZERO), e.hop, e.values))
            } else {
                None
            };
            let mplan = razor_smart::assemble_montage(&clips, &tl_grid, energy.as_ref(), &opts);
            if mplan.shots.is_empty() {
                return Err("the clips are too short for any shot on this beat".into());
            }
            let plan = SmartPlan::new("Beat montage")
                .with(SmartEdit::Remove { items: video.clone(), ripple: false, linked: true })
                .with(SmartEdit::Assemble { video_track: track, audio_track: None, clips: mplan.shots.clone(), mode: razor_core::ops::PlaceMode::Overwrite });
            let (n, dur) = (mplan.shots.len(), mplan.duration);
            Ok(Box::new(move |p: &mut Project| apply_plan(p, seq, &plan, format!("beat montage: {n} shots, {:.2}s", dur.secs()))))
        }
        None => {
            let track = track_lookup(s, a.track.as_deref().unwrap_or("V1")).ok_or("no such track")?;
            let mut opts = razor_smart::SnapOptions::default();
            if let Some(n) = a.every_n_beats {
                opts.min_shot = opts.min_shot.max(Time(tl_grid.beat_len().unwrap_or(Time::ZERO).0 * n.max(1) as i64 / 2));
            }
            let (plan, snaps) = razor_smart::snap_track(s, track, &tl_grid, &opts);
            let moved = snaps.iter().filter(|x| x.from != x.to).count();
            if plan.is_empty() {
                return Err("no cut on that track is near a beat it can move to".into());
            }
            Ok(Box::new(move |p: &mut Project| apply_plan(p, seq, &plan, format!("snapped {moved} cuts to the beat"))))
        }
    }
}

// ---------------------------------------------------------------- highlights ----

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OrderArg {
    Chronological,
    ByScore,
    HookFirst,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Highlights {
    /// Source clips (timeline items) or bin media (m3) to pick moments from.
    sources: Vec<String>,
    /// Reel length, seconds.
    target_seconds: f64,
    /// chronological (default), by_score, or hook_first (best moment, then story order).
    #[serde(default)]
    order: Option<OrderArg>,
    /// Words that make a moment, e.g. ["goal", "score"].
    #[serde(default)]
    keywords: Option<Vec<String>>,
    /// Where the reel goes on the timeline. Default: after everything (V1/A1).
    #[serde(default)]
    at: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn highlights_reel(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Highlights = parse("highlights_reel", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    if !(a.target_seconds > 0.5) {
        return Err("target_seconds must be over 0.5".into());
    }
    let mut sources = Vec::new();
    for (i, r) in a.sources.iter().enumerate() {
        let (media, range, order) = if r.trim().starts_with('m') {
            let m = parse_media(&p, r)?;
            let d = p.media(m).expect("checked").info.duration;
            (m, TimeRange::new(Time::ZERO, d), Time::from_secs(i as f64 * 1e4))
        } else {
            let id = parse_item(r)?;
            let it = s.item(id).ok_or_else(|| format!("no item {r} (call get_project)"))?;
            let m = it.media().ok_or_else(|| format!("{r} is not a media clip"))?;
            (m, source_range(it).ok_or("clip has no source")?, it.start)
        };
        let mi = p.media(media).expect("exists");
        let mut src = razor_smart::HighlightSource::new(media, range);
        src.order = order;
        src.loudness = loudness_env(ctx, &p, media)?;
        src.scenes = scenes_of(ctx, &p, media)?.unwrap_or_default();
        src.words = words_of(ctx, &p, media)?;
        src.markers = mi.markers.iter().map(|k| k.time).collect();
        src.rating = mi.rating;
        sources.push(src);
    }
    if sources.is_empty() {
        return Err("give at least one source".into());
    }
    let opts = razor_smart::HighlightOptions {
        target: t(a.target_seconds),
        keywords: a.keywords.clone().unwrap_or_default().into_iter().map(|k| k.to_lowercase()).collect(),
        order: match a.order.unwrap_or(OrderArg::Chronological) {
            OrderArg::Chronological => razor_smart::HighlightOrder::Chronological,
            OrderArg::ByScore => razor_smart::HighlightOrder::ByScore,
            OrderArg::HookFirst => razor_smart::HighlightOrder::HookFirst,
        },
        rate: Some(rate_of(&p, seq)),
        ..Default::default()
    };
    let plan = razor_smart::pick_highlights(&sources, &opts);
    if plan.picks.is_empty() {
        return Err("no moments found to pick (the sources need loudness, scene, transcript or marker analysis)".into());
    }
    let start = match a.at {
        Some(x) => at(&p, seq, x)?,
        None => s.duration(),
    };
    let (v1, a1) = (s.video_tracks.first().map(|t| t.id), s.audio_tracks.first().map(|t| t.id));
    let smart = plan.to_plan(start, v1, a1);
    let picks: Vec<J> = plan.picks.iter().take(30).map(|h| json!({"media": h.media.to_string(), "source": [secs(h.range.start), secs(h.range.end)], "score": r3(h.score as f64), "why": h.reasons})).collect();
    let (n, dur) = (plan.picks.len(), plan.duration);
    Ok(Box::new(move |p: &mut Project| {
        let d = apply_plan(p, seq, &smart, format!("highlights reel: {n} moments, {:.2}s at {:.2}s", dur.secs(), start.secs()))?;
        Ok(d.with("picks", J::Array(picks)))
    }))
}

// ---------------------------------------------------------------- multicam ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MulticamSwitch {
    /// The multicam clip.
    item: String,
    /// Angle numbers (1-based) that are wide shots. Default: angles named "wide".
    #[serde(default)]
    wide: Option<Vec<u32>>,
    /// Shortest shot, seconds. Default 2.
    #[serde(default)]
    min_shot: Option<f64>,
}

pub(crate) fn multicam_auto_switch(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: MulticamSwitch = parse("multicam_auto_switch", args)?;
    let p = ctx.host.project();
    let item = parse_item(&a.item)?;
    let seq = seq_with_item(&p, None, item)?;
    let it = p.seq(seq).map_err(e2s)?.item(item).cloned().ok_or("no item")?;
    let ItemKind::Multicam { multicam, .. } = &it.kind else { return Err(format!("{item} is not a multicam clip")) };
    let mc = p.multicam(*multicam).ok_or("multicam missing")?;
    let mut angles = Vec::new();
    let mut no_audio = Vec::new();
    for (i, ang) in mc.angles.iter().enumerate() {
        let n = i as u32;
        let wide = match &a.wide {
            Some(w) => w.contains(&(n + 1)),
            None => ang.name.to_lowercase().contains("wide"),
        };
        // The angle's mic in multicam time (angle source = multicam time + offset).
        let activity = loudness_env(ctx, &p, ang.media)?.map(|e| Envelope::new(e.start - ang.offset, e.hop, e.values));
        let role = if wide {
            razor_smart::AngleRole::Wide
        } else if activity.is_some() {
            razor_smart::AngleRole::Speaker
        } else {
            no_audio.push(ang.name.clone());
            razor_smart::AngleRole::Other
        };
        angles.push(razor_smart::AngleTrack { angle: n, role, activity });
    }
    if !angles.iter().any(|x| x.role == razor_smart::AngleRole::Speaker) {
        return Err("no angle has a loudness analysis of its mic yet, so there's nobody to cut to".into());
    }
    let mut opts = razor_smart::SwitchOptions { range: source_range(&it), ..Default::default() };
    if let Some(m) = a.min_shot {
        opts.min_shot = t(m.clamp(0.3, 30.0));
    }
    let plan = razor_smart::smart_switch(&angles, &opts);
    let smart = plan.to_plan(item);
    let n = plan.shots.len();
    let names: Vec<String> = mc.angles.iter().map(|x| x.name.clone()).collect();
    let mut shots = std::collections::BTreeMap::new();
    for sh in &plan.shots {
        *shots.entry(names.get(sh.angle as usize).cloned().unwrap_or_default()).or_insert(0usize) += 1;
    }
    Ok(Box::new(move |p: &mut Project| {
        let mut d = apply_plan(p, seq, &smart, format!("multicam cut into {n} shots"))?.with("shots_per_angle", json!(shots));
        if !no_audio.is_empty() {
            d = d.with("no_mic_analysis", json!(no_audio));
        }
        Ok(d)
    }))
}

// ---------------------------------------------------------------- cleanup ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrimToSpeech {
    /// Talking clips. Default: every clip with a transcript.
    #[serde(default)]
    items: Option<Vec<String>>,
    /// Seconds kept before the first and after the last word. Default 0.25.
    #[serde(default)]
    padding: Option<f64>,
    /// Also delete clips with no speech. Default false.
    #[serde(default)]
    remove_silent: Option<bool>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn trim_to_speech(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: TrimToSpeech = parse("trim_to_speech", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    let ids = match &a.items {
        Some(r) => sound_side(s, &items_in(s, r)?),
        None => all_clips(s),
    };
    let mut owned: Vec<(Item, Vec<Word>)> = Vec::new();
    for id in ids {
        let it = s.item(id).expect("checked");
        let Some(m) = it.media() else { continue };
        if load(ctx, &p, m, AnalysisKind::Transcript)?.is_none() {
            continue;
        }
        owned.push((it.clone(), words_of(ctx, &p, m)?));
    }
    if owned.is_empty() {
        return Err("no clip has a transcript yet".into());
    }
    let mut opts = razor_smart::SpeechTrimOptions::default();
    if let Some(x) = a.padding {
        opts.padding = t(x.clamp(0.0, 5.0));
    }
    opts.remove_silent = a.remove_silent.unwrap_or(false);
    let pairs: Vec<(&Item, &[Word])> = owned.iter().map(|(i, w)| (i, w.as_slice())).collect();
    let plan = razor_smart::trim_to_speech_plan(&pairs, &opts);
    let (trims, silent) = razor_smart::speech_trims(&pairs, &opts);
    Ok(Box::new(move |p: &mut Project| apply_plan(p, seq, &plan, format!("trimmed {} clips to their speech{}", trims.len(), if silent.is_empty() { String::new() } else { format!(", {} silent", silent.len()) }))))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveGaps {
    /// Only gaps empty on all these tracks count, and only they move. Default: every track.
    #[serde(default)]
    tracks: Option<Vec<String>>,
    /// Shortest gap to close, seconds. Default one frame.
    #[serde(default)]
    min_gap: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn remove_gaps(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: RemoveGaps = parse("remove_gaps", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    let mut opts = razor_smart::GapOptions::default();
    if let Some(ts) = &a.tracks {
        opts.tracks = ts.iter().map(|r| track_lookup(s, r).ok_or_else(|| format!("no track {r}"))).collect::<Result<_, _>>()?;
    }
    if let Some(g) = a.min_gap {
        opts.min_gap = t(g.max(0.0));
    }
    let gaps = razor_smart::find_gaps(s, &opts);
    let plan = razor_smart::remove_gaps_plan(s, &opts);
    let total: Time = gaps.iter().fold(Time::ZERO, |a, r| a + r.duration());
    Ok(Box::new(move |p: &mut Project| apply_plan(p, seq, &plan, format!("closed {} gaps ({:.2}s)", gaps.len(), total.secs()))))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SplitScenes {
    /// Video clips. Default: every clip with scene analysis.
    #[serde(default)]
    items: Option<Vec<String>>,
    /// Shortest piece, seconds. Default 0.5.
    #[serde(default)]
    min_shot: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn split_at_scene_cuts(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: SplitScenes = parse("split_at_scene_cuts", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    let ids: Vec<ItemId> = match &a.items {
        Some(r) => items_in(s, r)?,
        None => s.video_tracks.iter().flat_map(|t| t.items.iter()).map(|i| i.id).collect(),
    };
    let min_shot = t(a.min_shot.unwrap_or(0.5).max(0.05));
    let mut plan = SmartPlan::new("Split at scene cuts");
    let mut n = 0;
    for id in ids {
        let it = s.item(id).expect("checked");
        let Some(m) = it.media() else { continue };
        let Some(scenes) = scenes_of(ctx, &p, m)? else { continue };
        let sp = razor_smart::scene_split_plan(it, &scenes, min_shot);
        for e in sp.edits {
            if let SmartEdit::Split { times, .. } = &e {
                n += times.len();
            }
            plan.edits.push(e);
        }
    }
    Ok(Box::new(move |p: &mut Project| apply_plan(p, seq, &plan, format!("split at {n} scene cuts"))))
}
