//! The non-UI half of the Smart panel: read razor-analysis results off the media, feed them to
//! razor-smart, and turn each operation into a `SmartPlan` plus a short preview. Nothing here
//! changes the project; `apply` runs the plan inside one `History` step.

use razor_analysis::formats::{self, Beats, Loudness, Scenes, Silences, Transcript};
use razor_core::*;
use razor_smart::*;
use std::collections::HashMap;
use std::sync::Arc;

/// Every smart edit the panel offers.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Silences,
    Remix,
    BeatCut,
    Highlights,
    Multicam,
    TrimSpeech,
    Gaps,
    Scenes,
}

impl Op {
    pub const ALL: [Op; 8] = [Op::Silences, Op::Remix, Op::BeatCut, Op::Highlights, Op::Multicam, Op::TrimSpeech, Op::Gaps, Op::Scenes];
    pub fn label(self) -> &'static str {
        match self {
            Op::Silences => "Remove Silences and Filler Words",
            Op::Remix => "Remix Music to Length",
            Op::BeatCut => "Cut to the Beat",
            Op::Highlights => "Highlights Reel",
            Op::Multicam => "Multicam Auto-Switch",
            Op::TrimSpeech => "Trim to Speech",
            Op::Gaps => "Remove Gaps",
            Op::Scenes => "Split at Scene Cuts",
        }
    }
    pub fn blurb(self) -> &'static str {
        match self {
            Op::Silences => "Cuts dead air and um / uh out of the selected clips (or every clip with sound) and closes the holes. Never cuts mid-word.",
            Op::Remix => "Retimes the selected song (or the first song on the timeline) to a length on bar boundaries, with crossfades on each join.",
            Op::BeatCut => "Rolls the cuts on a video track onto the music's beats, or builds a montage of the selected clips cut on the beat.",
            Op::Highlights => "Scores the selected clips (or the whole bin) by loudness, speech and scene changes and cuts the best moments into a reel at the end of the sequence.",
            Op::Multicam => "Cuts the selected multicam clip to whoever is talking, with wide shots on silence and overlaps.",
            Op::TrimSpeech => "Trims the selected shots (or every shot) down to their speech, keeping a little air.",
            Op::Gaps => "Closes every empty stretch where no track has anything, keeping all tracks in sync.",
            Op::Scenes => "Splits the selected clips (or every video clip) where the picture cuts to a new shot.",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BeatMode {
    /// Roll the existing cuts onto the beat.
    Snap,
    /// New montage from the selected clips.
    Montage,
}

/// What the user set in the panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    pub cut_silences: bool,
    pub cut_fillers: bool,
    /// Air kept around speech, seconds.
    pub padding: f64,
    /// Shortest silence cut, seconds.
    pub min_silence: f64,
    pub remix_target: f64,
    pub beat_mode: BeatMode,
    /// Snap mode: move only the picture edge (each moved cut becomes an L or J cut).
    pub beat_picture_only: bool,
    pub beats_per_shot: u32,
    pub highlight_target: f64,
    pub highlight_order: HighlightOrder,
    /// Angle index used as the wide shot (None: any angle named "wide").
    pub wide_angle: Option<u32>,
    pub reactions: bool,
    pub remove_silent_shots: bool,
    pub min_gap: f64,
    pub min_shot: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            cut_silences: true,
            cut_fillers: true,
            padding: CutOptions::default().padding.secs(),
            min_silence: CutOptions::default().min_silence.secs(),
            remix_target: 30.0,
            beat_mode: BeatMode::Snap,
            beat_picture_only: false,
            beats_per_shot: 4,
            highlight_target: 30.0,
            highlight_order: HighlightOrder::Chronological,
            wide_angle: None,
            reactions: true,
            remove_silent_shots: false,
            min_gap: GapOptions::default().min_gap.secs(),
            min_shot: 0.5,
        }
    }
}

/// Analysis a plan wanted and didn't find (what "Run analysis" submits).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Missing {
    pub media: MediaId,
    pub kind: AnalysisKind,
    /// Media name, for the panel.
    pub name: String,
    /// Still being made (queued or running), so there's nothing to submit.
    pub pending: bool,
}

/// A plan ready to apply, and what the panel says about it.
#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub plan: SmartPlan,
    pub lines: Vec<String>,
    pub missing: Vec<Missing>,
    /// Why nothing can be planned (nothing selected, no song).
    pub problem: Option<String>,
    /// Add a video track first and put the plan's new clips on it (montage).
    pub new_video_track: bool,
}

impl Preview {
    fn problem(s: impl Into<String>) -> Preview {
        Preview { problem: Some(s.into()), ..Default::default() }
    }
    pub fn ready(&self) -> bool {
        self.problem.is_none() && !self.plan.is_empty()
    }
}

/// Parsed analysis files by path, so previews don't re-read JSON every time.
#[derive(Default)]
pub struct Cache {
    words: HashMap<String, Arc<Vec<Word>>>,
    silences: HashMap<String, Arc<Vec<TimeRange>>>,
    scenes: HashMap<String, Arc<Vec<Time>>>,
    beats: HashMap<String, Arc<BeatGrid>>,
    loudness: HashMap<String, Arc<Envelope>>,
}

fn cached<T, F: FnOnce(&str) -> Option<T>>(map: &mut HashMap<String, Arc<T>>, path: &str, load: F) -> Option<Arc<T>> {
    if let Some(v) = map.get(path) {
        return Some(v.clone());
    }
    let v = Arc::new(load(path)?);
    map.insert(path.to_string(), v.clone());
    Some(v)
}

/// Envelope from a loudness file: short-term LUFS, value `i` at `(i + 1) * step`.
pub fn loudness_envelope(l: &Loudness) -> Option<Envelope> {
    if l.short_term.is_empty() || l.step <= 0.0 {
        return None;
    }
    Some(Envelope::new(Time::from_secs(l.step), Time::from_secs(l.step), l.short_term.clone()))
}

/// Beat grid from a beats file.
pub fn beat_grid(b: &Beats) -> BeatGrid {
    let t = |v: &[f64]| v.iter().map(|x| Time::from_secs(*x)).collect::<Vec<_>>();
    BeatGrid { beats: t(&b.beats), downbeats: t(&b.downbeats), bpm: b.bpm, beats_per_bar: b.beats_per_bar.max(1) }
}

impl Cache {
    fn path(p: &Project, media: MediaId, kind: AnalysisKind) -> Option<String> {
        p.media(media)?.analysis_done(kind).map(|s| s.to_string())
    }
    pub fn words(&mut self, p: &Project, media: MediaId) -> Option<Arc<Vec<Word>>> {
        let path = Self::path(p, media, AnalysisKind::Transcript)?;
        cached(&mut self.words, &path, |f| formats::load::<Transcript>(f).ok().map(|t| t.to_core_words()))
    }
    pub fn silences(&mut self, p: &Project, media: MediaId) -> Option<Arc<Vec<TimeRange>>> {
        let path = Self::path(p, media, AnalysisKind::Silences)?;
        cached(&mut self.silences, &path, |f| formats::load::<Silences>(f).ok().map(|s| s.ranges_time()))
    }
    pub fn scenes(&mut self, p: &Project, media: MediaId) -> Option<Arc<Vec<Time>>> {
        let path = Self::path(p, media, AnalysisKind::Scenes)?;
        cached(&mut self.scenes, &path, |f| formats::load::<Scenes>(f).ok().map(|s| s.cut_times()))
    }
    pub fn beats(&mut self, p: &Project, media: MediaId) -> Option<Arc<BeatGrid>> {
        let path = Self::path(p, media, AnalysisKind::Beats)?;
        cached(&mut self.beats, &path, |f| formats::load::<Beats>(f).ok().map(|b| beat_grid(&b)))
    }
    pub fn loudness(&mut self, p: &Project, media: MediaId) -> Option<Arc<Envelope>> {
        let path = Self::path(p, media, AnalysisKind::Loudness)?;
        cached(&mut self.loudness, &path, |f| formats::load::<Loudness>(f).ok().and_then(|l| loudness_envelope(&l)))
    }
}

fn missing(p: &Project, media: MediaId, kind: AnalysisKind) -> Missing {
    let m = p.media(media);
    let pending = m.and_then(|m| m.analysis.get(&kind)).map(|e| matches!(e.status, JobStatus::Pending | JobStatus::Running)).unwrap_or(false);
    Missing { media, kind, name: m.map(|m| m.name.clone()).unwrap_or_default(), pending }
}

/// Source range a clip plays.
pub fn item_source_range(item: &Item) -> Option<TimeRange> {
    let a = item.source_time(Time::ZERO)?;
    let b = item.source_time(item.duration)?;
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    Some(TimeRange::new(lo.max(Time::ZERO), hi))
}

fn secs(v: f64) -> Time {
    Time::from_secs(v.max(0.0))
}

/// "1:05.3" or "4.2 s".
pub fn dur(t: Time) -> String {
    let s = t.secs().abs();
    let sign = if t.secs() < 0.0 { "-" } else { "" };
    if s >= 60.0 { format!("{sign}{}:{:04.1}", (s / 60.0).floor() as u64, s % 60.0) } else { format!("{sign}{s:.1} s") }
}

fn media_items<'a>(s: &'a Sequence, kind: Option<TrackKind>) -> impl Iterator<Item = (&'a Track, &'a Item)> {
    s.tracks().filter(move |t| kind.map(|k| t.kind == k).unwrap_or(true)).flat_map(|t| t.items.iter().map(move |i| (t, i))).filter(|(_, i)| i.media().is_some())
}

/// The selected media clips on tracks of `kind`, or every media clip on those tracks when
/// nothing usable is selected.
fn targets<'a>(s: &'a Sequence, sel: &[ItemId], kind: TrackKind) -> Vec<(&'a Track, &'a Item)> {
    let picked: Vec<_> = media_items(s, Some(kind)).filter(|(_, i)| sel.contains(&i.id)).collect();
    if !picked.is_empty() {
        return picked;
    }
    // A selected clip's linked partner counts too (selecting the picture of an interview).
    let partners: Vec<LinkId> = s.items().filter(|i| sel.contains(&i.id)).filter_map(|i| i.link).collect();
    let linked: Vec<_> = media_items(s, Some(kind)).filter(|(_, i)| i.link.map(|l| partners.contains(&l)).unwrap_or(false)).collect();
    if !linked.is_empty() {
        return linked;
    }
    if sel.is_empty() { media_items(s, Some(kind)).collect() } else { Vec::new() }
}

/// Build the plan and preview for one operation.
pub fn preview(p: &Project, seq: SequenceId, sel: &[ItemId], _playhead: Time, op: Op, prm: &Params, cache: &mut Cache) -> Preview {
    let Some(s) = p.sequence(seq) else { return Preview::problem("no sequence") };
    match op {
        Op::Silences => silences(p, s, sel, prm, cache),
        Op::Remix => remix_music(p, s, sel, prm, cache),
        Op::BeatCut => beat_cut(p, s, sel, prm, cache),
        Op::Highlights => highlights(p, s, sel, prm, cache),
        Op::Multicam => multicam(p, s, sel, prm, cache),
        Op::TrimSpeech => trim_speech(p, s, sel, prm, cache),
        Op::Gaps => gaps(s, prm),
        Op::Scenes => scenes(p, s, sel, prm, cache),
    }
}

fn silences(p: &Project, s: &Sequence, sel: &[ItemId], prm: &Params, cache: &mut Cache) -> Preview {
    let items = targets(s, sel, TrackKind::Audio);
    if items.is_empty() {
        return Preview::problem("Select clips with sound (or select nothing to use every clip).");
    }
    let mut out = Preview::default();
    let mut ranges = Vec::new();
    let (mut silences_n, mut fillers_n) = (0usize, 0usize);
    let mut seen = Vec::new();
    let mut analysed = false;
    for (_, it) in &items {
        let media = it.media().unwrap();
        let sil = cache.silences(p, media);
        let words = cache.words(p, media);
        if sil.is_none() && !seen.contains(&(media, AnalysisKind::Silences)) {
            out.missing.push(missing(p, media, AnalysisKind::Silences));
            seen.push((media, AnalysisKind::Silences));
        }
        if words.is_none() && prm.cut_fillers && !seen.contains(&(media, AnalysisKind::Transcript)) {
            out.missing.push(missing(p, media, AnalysisKind::Transcript));
            seen.push((media, AnalysisKind::Transcript));
        }
        if sil.is_none() && words.is_none() {
            continue;
        }
        analysed = true;
        let opts = CutOptions {
            cut_silences: prm.cut_silences,
            cut_fillers: prm.cut_fillers && words.is_some(),
            padding: secs(prm.padding),
            min_silence: secs(prm.min_silence),
            range: item_source_range(it),
            ..Default::default()
        };
        let cut = plan_cuts(sil.as_deref().map(|v| v.as_slice()).unwrap_or(&[]), words.as_deref().map(|v| v.as_slice()).unwrap_or(&[]), &opts);
        silences_n += cut.summary.silences;
        fillers_n += cut.summary.fillers;
        ranges.extend(cut.timeline_ranges(it));
    }
    let ranges = razor_core::ops::smart::normalize_ranges(&ranges);
    let removed = razor_smart::ranges::total(&ranges);
    if ranges.is_empty() {
        if analysed {
            out.lines.push("Nothing to cut: no silences or filler words long enough.".into());
        }
        return out;
    }
    let label = if fillers_n > 0 { "Remove Silences and Filler Words" } else { "Remove Silences" };
    out.plan = SmartPlan::new(label).with(SmartEdit::RippleDelete { ranges: ranges.clone(), tracks: Vec::new() });
    let before = s.duration();
    out.lines.push(format!("{} cuts: {} silences, {} filler words", ranges.len(), silences_n, fillers_n));
    out.lines.push(format!("Saves {} ({} to {})", dur(removed), dur(before), dur(before - removed)));
    out
}

/// The song: the selected audio clip, else the audio clip with beats that is most likely the
/// music bed: tagged Music first, then the longest on the timeline. Every clip with sound gets
/// beat analysis, so "the first one with beats" was the camera audio on A1 (a 102 BPM grid
/// read off a skater's mic) instead of the song on A2.
fn music_item<'a>(p: &Project, s: &'a Sequence, sel: &[ItemId]) -> Option<(&'a Track, &'a Item)> {
    let audio: Vec<_> = media_items(s, Some(TrackKind::Audio)).collect();
    let has_beats = |i: &Item| p.media(i.media().unwrap()).map(|m| m.analysis_done(AnalysisKind::Beats).is_some()).unwrap_or(false);
    let music_role = |i: &Item| {
        let own = s.item_roles.iter().find(|r| r.item == i.id).map(|r| r.role.role.clone());
        let tagged = p.media(i.media().unwrap()).and_then(|m| m.audio_role.as_ref()).map(|r| r.role.clone());
        own.or(tagged) == Some(razor_core::ops::RoleKind::Music)
    };
    audio
        .iter()
        .find(|(_, i)| sel.contains(&i.id))
        .or_else(|| audio.iter().filter(|(_, i)| has_beats(i)).max_by_key(|(_, i)| (music_role(i), i.duration)))
        .or_else(|| audio.first())
        .copied()
}

fn remix_music(p: &Project, s: &Sequence, sel: &[ItemId], prm: &Params, cache: &mut Cache) -> Preview {
    let Some((track, it)) = music_item(p, s, sel) else { return Preview::problem("Put a song on an audio track (and select it) first.") };
    let media = it.media().unwrap();
    let Some(grid) = cache.beats(p, media) else {
        return Preview { missing: vec![missing(p, media, AnalysisKind::Beats)], ..Default::default() };
    };
    let dur_media = p.media(media).map(|m| m.info.duration).unwrap_or(it.duration);
    let music = Music { duration: dur_media, grid: (*grid).clone(), loudness: cache.loudness(p, media).map(|e| (*e).clone()), ..Default::default() };
    let rp = remix(&music, &RemixOptions::new(secs(prm.remix_target)));
    let Some(plan) = rp.to_plan_replacing(it, track.id) else { return Preview::problem("That clip can't be remixed (speed changes or no media).") };
    let mut out = Preview { plan, ..Default::default() };
    out.plan.label = "Remix Music to Length".into();
    let name = p.media(media).map(|m| m.name.as_str()).unwrap_or("song");
    out.lines.push(format!("{name}: {} to {} (target {})", dur(it.duration), dur(rp.duration), dur(rp.target)));
    let how = match rp.method {
        RemixMethod::Whole => "whole song fits".to_string(),
        RemixMethod::Bars => format!("{} pieces cut on bars, {} jumps", rp.segments.len(), rp.jumps.len()),
        RemixMethod::Fallback => format!("{} pieces (no steady beat: cut on the nearest beats)", rp.segments.len()),
    };
    out.lines.push(how);
    out
}

fn beat_cut(p: &Project, s: &Sequence, sel: &[ItemId], prm: &Params, cache: &mut Cache) -> Preview {
    let Some((_, music)) = music_item(p, s, &[]).filter(|_| true) else { return Preview::problem("Put a song on an audio track first: its beats set the cuts.") };
    // A selected audio clip is the song when there is one.
    let music = media_items(s, Some(TrackKind::Audio)).find(|(_, i)| sel.contains(&i.id)).map(|(_, i)| i).unwrap_or(music);
    let media = music.media().unwrap();
    let Some(grid) = cache.beats(p, media) else {
        return Preview { missing: vec![missing(p, media, AnalysisKind::Beats)], ..Default::default() };
    };
    let mut grid = grid.on_timeline(music);
    // Cuts can only sit on frames: a beat between two frames would put the cut there.
    let rate = s.settings.rate;
    for t in grid.beats.iter_mut().chain(grid.downbeats.iter_mut()) {
        *t = t.round_frame(rate);
    }
    grid.beats.dedup();
    grid.downbeats.dedup();
    if grid.beats.is_empty() {
        return Preview::problem("The song has no beats where it sits on the timeline.");
    }
    match prm.beat_mode {
        BeatMode::Snap => {
            let track = media_items(s, Some(TrackKind::Video)).find(|(_, i)| sel.contains(&i.id)).map(|(t, _)| t.id).or_else(|| s.video_tracks.first().map(|t| t.id));
            let Some(track) = track else { return Preview::problem("No video track to snap.") };
            let (mut plan, snaps) = snap_track(s, track, &grid, &SnapOptions { picture_only: prm.beat_picture_only, ..Default::default() });
            plan.label = "Cut to the Beat".into();
            let moved: Vec<_> = snaps.iter().filter(|x| x.from != x.to).collect();
            let mut out = Preview { plan, ..Default::default() };
            if moved.is_empty() {
                out.plan = SmartPlan::default();
                out.lines.push("Every cut is already on a beat (or too far from one to move).".into());
            } else {
                let mean = moved.iter().map(|x| (x.to - x.from).secs().abs()).sum::<f64>() / moved.len() as f64;
                out.lines.push(format!("{} of {} cuts move onto the beat (average {:.0} ms)", moved.len(), snaps.len(), mean * 1000.0));
                out.lines.push(format!("{:.0} BPM", grid.bpm));
                out.lines.push(if prm.beat_picture_only { "Picture only: the sound stays (L and J cuts)".into() } else { "Sound moves with its picture".into() });
            }
            out
        }
        BeatMode::Montage => {
            let clips: Vec<MontageClip> = media_items(s, Some(TrackKind::Video))
                .filter(|(_, i)| sel.contains(&i.id))
                .filter_map(|(_, i)| Some(MontageClip { media: i.media()?, source: item_source_range(i)?, anchor: None }))
                .collect();
            if clips.is_empty() {
                return Preview::problem("Select the video clips to build the montage from.");
            }
            let energy = cache.loudness(p, media).map(|e| {
                // Loudness is in song time; move it onto the timeline.
                let start = razor_smart::ranges::source_to_timeline(music, e.start).unwrap_or(music.start);
                Envelope::new(start, e.hop, e.values.clone())
            });
            let opts = MontageOptions { start: music.start, end: Some(music.end()), beats_per_shot: prm.beats_per_shot.max(1), energy_aware: energy.is_some(), ..Default::default() };
            let mp = assemble_montage(&clips, &grid, energy.as_ref(), &opts);
            if mp.shots.is_empty() {
                return Preview::problem("The selected clips are too short for any shot.");
            }
            // Its own video track, so the source clips stay where they are.
            let mut out = Preview { new_video_track: true, ..Default::default() };
            out.plan = SmartPlan::new("Beat Montage").with(SmartEdit::Assemble { video_track: None, audio_track: None, clips: mp.shots.clone(), mode: razor_core::ops::PlaceMode::Overwrite });
            out.lines.push(format!("{} shots from {} clips, {} long, on a new video track", mp.shots.len(), clips.len(), dur(mp.duration)));
            if !mp.skipped.is_empty() {
                out.lines.push(format!("{} clips too short to use", mp.skipped.len()));
            }
            out
        }
    }
}

fn highlights(p: &Project, s: &Sequence, sel: &[ItemId], prm: &Params, cache: &mut Cache) -> Preview {
    let picked = targets(s, sel, TrackKind::Video);
    let mut sources: Vec<HighlightSource> = Vec::new();
    let mut out = Preview::default();
    let mut add = |media: MediaId, range: TimeRange, order: Time, out: &mut Preview, cache: &mut Cache| {
        let mut src = HighlightSource::new(media, range);
        src.order = order;
        src.loudness = cache.loudness(p, media).map(|e| (*e).clone());
        src.words = cache.words(p, media).map(|w| (*w).clone()).unwrap_or_default();
        src.scenes = cache.scenes(p, media).map(|v| (*v).clone()).unwrap_or_default();
        if src.loudness.is_none() && src.words.is_empty() && src.scenes.is_empty() {
            for k in [AnalysisKind::Loudness, AnalysisKind::Transcript, AnalysisKind::Scenes] {
                out.missing.push(missing(p, media, k));
            }
            return;
        }
        sources.push(src);
    };
    if !sel.is_empty() && !picked.is_empty() {
        for (_, it) in &picked {
            if let (Some(m), Some(r)) = (it.media(), item_source_range(it)) {
                add(m, r, it.start, &mut out, cache);
            }
        }
    } else {
        for m in p.media.iter().filter(|m| m.info.has_video() && m.info.duration < Time::MAX) {
            add(m.id, TimeRange::new(Time::ZERO, m.info.duration), Time::ZERO, &mut out, cache);
        }
    }
    if sources.is_empty() {
        if out.missing.is_empty() {
            out.problem = Some("No video to pick highlights from.".into());
        }
        return out;
    }
    let opts = HighlightOptions { target: secs(prm.highlight_target), order: prm.highlight_order, rate: Some(s.settings.rate), ..Default::default() };
    let hp = pick_highlights(&sources, &opts);
    if hp.picks.is_empty() {
        out.lines.push("No moment stood out enough to pick.".into());
        return out;
    }
    let at = s.duration();
    let mut plan = hp.to_plan(at, s.video_tracks.first().map(|t| t.id), s.audio_tracks.first().map(|t| t.id));
    plan.label = "Highlights Reel".into();
    out.plan = plan;
    out.lines.push(format!("{} moments, {} (target {}), after the end of the sequence at {}", hp.picks.len(), dur(hp.duration), dur(hp.target), dur(at)));
    for h in hp.picks.iter().take(4) {
        let name = p.media(h.media).map(|m| m.name.as_str()).unwrap_or("?");
        out.lines.push(format!("  {name} {}: {}", dur(h.range.start), h.reasons.join(", ")));
    }
    if hp.picks.len() > 4 {
        out.lines.push(format!("  and {} more", hp.picks.len() - 4));
    }
    out
}

fn multicam(p: &Project, s: &Sequence, sel: &[ItemId], prm: &Params, cache: &mut Cache) -> Preview {
    let item = s.items().find(|i| sel.contains(&i.id) && matches!(i.kind, ItemKind::Multicam { .. })).or_else(|| s.items().find(|i| matches!(i.kind, ItemKind::Multicam { .. })));
    let Some(item) = item else { return Preview::problem("Select a multicam clip on the timeline.") };
    let ItemKind::Multicam { multicam, source_in, .. } = item.kind else { unreachable!() };
    let Some(mc) = p.multicam(multicam) else { return Preview::problem("The multicam clip's angles are missing.") };
    let mut out = Preview::default();
    let mut angles = Vec::new();
    for (i, a) in mc.angles.iter().enumerate() {
        let i = i as u32;
        let wide = prm.wide_angle.map(|w| w == i).unwrap_or_else(|| a.name.to_lowercase().contains("wide"));
        let has_audio = p.media(a.media).map(|m| m.info.has_audio()).unwrap_or(false);
        let activity = if has_audio && !wide {
            match cache.loudness(p, a.media) {
                // Media time = multicam time + offset.
                Some(e) => Some(Envelope::new(e.start - a.offset, e.hop, e.values.clone())),
                None => {
                    out.missing.push(missing(p, a.media, AnalysisKind::Loudness));
                    None
                }
            }
        } else {
            None
        };
        let role = if wide {
            AngleRole::Wide
        } else if activity.is_some() {
            AngleRole::Speaker
        } else {
            AngleRole::Other
        };
        angles.push(AngleTrack { angle: i, role, activity });
    }
    if !out.missing.is_empty() {
        return out;
    }
    if !angles.iter().any(|a| a.role == AngleRole::Speaker) {
        return Preview::problem("No angle has sound to tell who's talking.");
    }
    let range = TimeRange::new(source_in, source_in + item.duration);
    let sp = smart_switch(&angles, &SwitchOptions { range: Some(range), reactions: prm.reactions, start_wide: angles.iter().any(|a| a.role == AngleRole::Wide), ..Default::default() });
    if sp.switches.is_empty() {
        out.lines.push("One angle the whole way: nothing to switch.".into());
        return out;
    }
    out.plan = sp.to_plan(item.id);
    out.plan.label = "Multicam Auto-Switch".into();
    out.lines.push(format!("{} shots across {} angles", sp.shots.len(), mc.angles.len()));
    let wides = sp.shots.iter().filter(|x| matches!(x.reason, SwitchReason::Silence | SwitchReason::Overlap | SwitchReason::Opening)).count();
    out.lines.push(format!("{} wide or cutaway shots, {} reactions", wides, sp.shots.iter().filter(|x| x.reason == SwitchReason::Reaction).count()));
    out
}

fn trim_speech(p: &Project, s: &Sequence, sel: &[ItemId], prm: &Params, cache: &mut Cache) -> Preview {
    let mut items = targets(s, sel, TrackKind::Video);
    if items.is_empty() {
        items = targets(s, sel, TrackKind::Audio);
    }
    if items.is_empty() {
        return Preview::problem("Select the shots to trim (or select nothing to use every shot).");
    }
    let mut out = Preview::default();
    let mut owned: Vec<(Item, Arc<Vec<Word>>)> = Vec::new();
    for (_, it) in &items {
        let media = it.media().unwrap();
        match cache.words(p, media) {
            Some(w) => owned.push(((*it).clone(), w)),
            None => {
                if !out.missing.iter().any(|m| m.media == media) {
                    out.missing.push(missing(p, media, AnalysisKind::Transcript));
                }
            }
        }
    }
    if owned.is_empty() {
        return out;
    }
    let pairs: Vec<(&Item, &[Word])> = owned.iter().map(|(i, w)| (i, w.as_slice())).collect();
    let opts = SpeechTrimOptions { remove_silent: prm.remove_silent_shots, ..Default::default() };
    let (trims, silent) = speech_trims(&pairs, &opts);
    let plan = trim_to_speech_plan(&pairs, &opts);
    if plan.is_empty() {
        out.lines.push("Every shot is already tight to its speech.".into());
        return out;
    }
    let cut: f64 = trims.iter().map(|t| t.head.secs() - t.tail.secs()).sum();
    out.plan = plan;
    out.plan.label = "Trim to Speech".into();
    out.lines.push(format!("{} shots trimmed, {} cut", trims.len(), dur(Time::from_secs(cut))));
    if !silent.is_empty() {
        out.lines.push(format!("{} shots have no speech{}", silent.len(), if prm.remove_silent_shots { " and are removed" } else { " (left alone)" }));
    }
    out
}

fn gaps(s: &Sequence, prm: &Params) -> Preview {
    let opts = GapOptions { min_gap: secs(prm.min_gap), ..Default::default() };
    let found = find_gaps(s, &opts);
    let mut out = Preview::default();
    if found.is_empty() {
        out.lines.push("No gaps.".into());
        return out;
    }
    out.plan = remove_gaps_plan(s, &opts);
    out.plan.label = "Remove Gaps".into();
    out.lines.push(format!("{} gaps, {} in all", found.len(), dur(razor_smart::ranges::total(&found))));
    out
}

fn scenes(p: &Project, s: &Sequence, sel: &[ItemId], prm: &Params, cache: &mut Cache) -> Preview {
    let items = targets(s, sel, TrackKind::Video);
    if items.is_empty() {
        return Preview::problem("Select video clips (or select nothing to use every clip).");
    }
    let mut out = Preview::default();
    let mut plan = SmartPlan::new("Split at Scene Cuts");
    let (mut n, mut clips) = (0, 0);
    for (_, it) in &items {
        let media = it.media().unwrap();
        let Some(cuts) = cache.scenes(p, media) else {
            if !out.missing.iter().any(|m| m.media == media) {
                out.missing.push(missing(p, media, AnalysisKind::Scenes));
            }
            continue;
        };
        let times = scene_splits(it, &cuts, secs(prm.min_shot));
        if times.is_empty() {
            continue;
        }
        n += times.len();
        clips += 1;
        plan.edits.push(SmartEdit::Split { items: vec![it.id], times, linked: true });
    }
    if n == 0 {
        if out.missing.is_empty() {
            out.lines.push("No scene cuts inside these clips.".into());
        }
        return out;
    }
    out.plan = plan;
    out.lines.push(format!("{n} splits in {clips} clips"));
    out
}

/// Apply a previewed plan as one undo step. Returns what it touched.
pub fn apply(p: &mut Project, seq: SequenceId, pv: &Preview) -> EditResult<SmartReport> {
    let mut plan = pv.plan.clone();
    if pv.new_video_track {
        let t = p.add_track(seq, TrackKind::Video, None)?;
        for e in plan.edits.iter_mut() {
            if let SmartEdit::Assemble { video_track, .. } = e {
                *video_track = Some(t);
            }
        }
    }
    p.apply_smart_plan(seq, &plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::ops::PlaceMode;

    fn media(p: &mut Project, secs_: f64, video: bool) -> MediaId {
        let mut info = MediaInfo::audio_file(Time::from_secs(secs_), 48000, 2, "pcm_s16le", "wav", 1000);
        if video {
            info.video = Some(VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, codec: "h264".into(), ..Default::default() });
            info.kind = MediaKind::Video;
        }
        p.import_media(&format!("/tmp/razor-test-{}.wav", p.media.len()), info, None).unwrap()
    }

    fn write<T: serde::Serialize>(p: &mut Project, m: MediaId, kind: AnalysisKind, v: &T) {
        let dir = std::env::temp_dir().join(format!("razor-smart-plan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{m}-{kind:?}.json"));
        formats::save(&path, v).unwrap();
        p.media_mut(m).unwrap().analysis.insert(kind, AnalysisEntry { path: path.to_string_lossy().into(), status: JobStatus::Done, error: None });
    }

    fn project() -> (Project, SequenceId) {
        let p = Project::new("t");
        let s = p.active_sequence.unwrap();
        (p, s)
    }

    #[test]
    fn silences_plan_cuts_and_undoes_in_one_step() {
        let (mut p, seq) = project();
        let m = media(&mut p, 20.0, true);
        let (v1, a1) = { let s = p.sequence(seq).unwrap(); (s.video_tracks[0].id, s.audio_tracks[0].id) };
        p.add_clip(seq, m, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let sil = Silences {
            ranges: vec![formats::SilenceRange { start: 5.0, end: 8.0, level_db: -60.0 }, formats::SilenceRange { start: 12.0, end: 15.0, level_db: -60.0 }],
            duration: 20.0,
            ..Default::default()
        };
        write(&mut p, m, AnalysisKind::Silences, &sil);
        let mut cache = Cache::default();
        let prm = Params { cut_fillers: false, ..Default::default() };
        let pv = preview(&p, seq, &[], Time::ZERO, Op::Silences, &prm, &mut cache);
        assert!(pv.ready(), "{pv:?}");
        assert!(pv.missing.is_empty());
        assert!(pv.lines[0].starts_with("2 cuts"), "{:?}", pv.lines);
        let mut h = History::default();
        let before = p.sequence(seq).unwrap().duration();
        h.apply(&pv.plan.label, &mut p, |p| apply(p, seq, &pv)).unwrap();
        let after = p.sequence(seq).unwrap().duration();
        assert!(after < before - Time::from_secs(4.0), "{} -> {}", before.secs(), after.secs());
        // Picture and sound stay in sync.
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.video_tracks[0].items.len(), s.audio_tracks[0].items.len());
        assert!(h.undo(&mut p));
        assert_eq!(p.sequence(seq).unwrap().duration(), before);
    }

    #[test]
    fn missing_analysis_is_reported_not_invented() {
        let (mut p, seq) = project();
        let m = media(&mut p, 10.0, true);
        let (v1, a1) = { let s = p.sequence(seq).unwrap(); (s.video_tracks[0].id, s.audio_tracks[0].id) };
        p.add_clip(seq, m, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let mut cache = Cache::default();
        for op in [Op::Silences, Op::Remix, Op::TrimSpeech, Op::Scenes] {
            let pv = preview(&p, seq, &[], Time::ZERO, op, &Params::default(), &mut cache);
            assert!(!pv.ready(), "{op:?}");
            assert!(!pv.missing.is_empty(), "{op:?} should ask for analysis");
            assert!(pv.missing.iter().all(|x| x.media == m));
        }
    }

    #[test]
    fn gaps_and_scene_splits() {
        let (mut p, seq) = project();
        let m = media(&mut p, 30.0, true);
        let (v1, a1) = { let s = p.sequence(seq).unwrap(); (s.video_tracks[0].id, s.audio_tracks[0].id) };
        let ids = p.add_clip(seq, m, Some(TimeRange::new(Time::ZERO, Time::from_secs(10.0))), Time::from_secs(2.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let mut cache = Cache::default();
        let pv = preview(&p, seq, &[], Time::ZERO, Op::Gaps, &Params::default(), &mut cache);
        assert!(pv.ready());
        p.apply_smart_plan(seq, &pv.plan).unwrap();
        assert_eq!(p.sequence(seq).unwrap().item(ids[0]).unwrap().start, Time::ZERO);
        let sc = Scenes { cuts: vec![formats::SceneCut { t: 4.0, score: 50.0 }], duration: 30.0, ..Default::default() };
        write(&mut p, m, AnalysisKind::Scenes, &sc);
        let pv = preview(&p, seq, &[ids[0]], Time::ZERO, Op::Scenes, &Params::default(), &mut cache);
        assert!(pv.ready(), "{pv:?}");
        p.apply_smart_plan(seq, &pv.plan).unwrap();
        assert_eq!(p.sequence(seq).unwrap().video_tracks[0].items.len(), 2);
    }

    #[test]
    fn remix_uses_the_beat_grid() {
        let (mut p, seq) = project();
        let song = media(&mut p, 120.0, false);
        let a1 = p.sequence(seq).unwrap().audio_tracks[0].id;
        let ids = p.add_clip(seq, song, None, Time::ZERO, None, Some(a1), PlaceMode::Overwrite).unwrap();
        let beats: Vec<f64> = (0..240).map(|i| i as f64 * 0.5).collect();
        let b = Beats { bpm: 120.0, confidence: 0.9, beats_per_bar: 4, downbeats: beats.iter().step_by(4).copied().collect(), beats, onsets: vec![], duration: 120.0, ..Default::default() };
        write(&mut p, song, AnalysisKind::Beats, &b);
        let mut cache = Cache::default();
        let prm = Params { remix_target: 30.0, ..Default::default() };
        let pv = preview(&p, seq, &ids, Time::ZERO, Op::Remix, &prm, &mut cache);
        assert!(pv.ready(), "{pv:?}");
        p.apply_smart_plan(seq, &pv.plan).unwrap();
        let d = p.sequence(seq).unwrap().duration().secs();
        assert!((d - 30.0).abs() < 2.5, "remixed to {d}");
    }

    #[test]
    fn loudness_envelope_times() {
        let l = Loudness { step: 0.1, short_term: vec![-20.0; 10], ..Default::default() };
        let e = loudness_envelope(&l).unwrap();
        assert_eq!(e.start, Time::from_secs(0.1));
        assert_eq!(e.hop, Time::from_secs(0.1));
        assert_eq!(dur(Time::from_secs(75.25)), "1:15.2");
        assert_eq!(dur(Time::from_secs(4.0)), "4.0 s");
    }
}
