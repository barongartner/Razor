//! From clips to edits: which frames to sample, the reference look, and writing the solved
//! grade as one edit. The Color page and the Ask AI tools both go through here; they differ
//! only in the `FrameSource` (the app decodes with razor-media and draws with its renderer).

use super::*;
use razor_core::ops::GradeSlot;
use razor_core::{EditResult, ItemId, MediaKind, Project, SequenceId, TrackKind};

/// Where the pixels come from. Frames are small (about 320 px wide is plenty), display RGBA
/// with transparent pixels where the clip doesn't cover the frame.
pub trait FrameSource {
    /// A clip drawn alone (nothing else in the frame) at timeline times. `graded`: with its
    /// color effects, as it looks now (a reference). Not graded: its color effects and opacity
    /// off, the picture its Basic Correction gets (decoded, HDR brought into SDR).
    fn clip_frames(&mut self, seq: SequenceId, item: ItemId, times: &[Time], graded: bool) -> Result<Vec<Rgba8>, String>;
    /// Frames of a media file at source times (a still or frame grab in the bin as reference).
    fn media_frames(&mut self, media: MediaId, times: &[Time]) -> Result<Vec<Rgba8>, String>;
}

/// What to match to.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Reference {
    /// A clip on the timeline as it looks now (its grade included). `at` (timeline time)
    /// picks one frame; None samples across the clip.
    Item { item: ItemId, at: Option<Time> },
    /// A still or a frame of a media file in the project, at a source time.
    Media { media: MediaId, at: Time },
}

/// A solved grade for one clip.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub item: ItemId,
    pub basic: BasicParams,
    /// Match Color residual (match only). None on a match removes an earlier residual.
    pub residual: Option<Vec<(&'static str, Value)>>,
    pub before: Look,
    pub after: Look,
    pub notes: Vec<String>,
}

impl Plan {
    /// One line for the status bar and Claude.
    pub fn summary(&self) -> String {
        let p = &self.basic;
        let mut s = format!(
            "temperature {:+}, tint {:+}, exposure {:+.2}, contrast {:+}, whites {:+}, blacks {:+}, saturation {}",
            p.temperature, p.tint, p.exposure, p.contrast, p.whites, p.blacks, p.saturation
        );
        if p.highlights != 0.0 || p.shadows != 0.0 {
            s += &format!(", highlights {:+}, shadows {:+}", p.highlights, p.shadows);
        }
        if self.residual.is_some() {
            s += " + Match Color";
        }
        s
    }
}

/// A video clip of a media file with a picture (what Auto Color and Match Color can grade).
pub fn gradable(p: &Project, seq: SequenceId, item: ItemId) -> Result<(), String> {
    let s = p.sequence(seq).ok_or("no such sequence")?;
    let it = s.item(item).ok_or_else(|| format!("no clip {item} in this sequence"))?;
    let t = s.track_of(item).ok_or("clip has no track")?;
    if t.kind != TrackKind::Video {
        return Err(format!("{item} is not on a video track"));
    }
    if t.locked {
        return Err(format!("{item} is on a locked track"));
    }
    let m = item_media(it).ok_or_else(|| format!("{item} isn't a media clip (titles, nests and multicam can't be measured)"))?;
    let mi = p.media(m).ok_or("media missing")?;
    if mi.info.kind == MediaKind::Audio {
        return Err(format!("{item} has no picture"));
    }
    if mi.offline {
        return Err(format!("{} is offline", mi.name));
    }
    Ok(())
}

/// The clip's own picture, sampled across it (the playhead frame counts when it's inside).
pub fn clip_pool(p: &Project, seq: SequenceId, item: ItemId, playhead: Option<Time>, src: &mut dyn FrameSource) -> Result<Pool, String> {
    gradable(p, seq, item)?;
    let it = p.sequence(seq).and_then(|s| s.item(item)).ok_or("no such clip")?;
    let media = item_media(it).ok_or("not a media clip")?;
    let still = p.media(media).map(|m| m.info.kind == MediaKind::Image).unwrap_or(false);
    let n = if still { 1 } else { SAMPLES };
    let times: Vec<Time> = sample_times(it, playhead.map(|t| t - it.start), n).into_iter().map(|(local, _)| it.start + local).collect();
    let frames = src.clip_frames(seq, item, &times, false)?;
    let pool = Pool::from_frames(&frames);
    if pool.px.len() < 64 {
        return Err(format!("couldn't decode {item}'s frames"));
    }
    Ok(pool)
}

/// The reference look.
pub fn reference_pool(p: &Project, seq: SequenceId, r: &Reference, src: &mut dyn FrameSource) -> Result<Pool, String> {
    let frames = match *r {
        Reference::Item { item, at } => {
            let s = p.sequence(seq).ok_or("no such sequence")?;
            let it = s.item(item).ok_or_else(|| format!("no reference clip {item} in this sequence"))?;
            if s.track_of(item).map(|t| t.kind != TrackKind::Video).unwrap_or(true) {
                return Err(format!("reference {item} is not on a video track"));
            }
            let times: Vec<Time> = match at {
                Some(t) if t >= it.start && t < it.end() => vec![t],
                Some(_) => return Err(format!("the reference time is outside {item}")),
                None => {
                    let n = if matches!(it.kind, ItemKind::Media { .. }) { SAMPLES } else { 3 };
                    (0..n).map(|i| it.start + it.duration.scale((i as f64 + 0.5) / n as f64)).collect()
                }
            };
            src.clip_frames(seq, item, &times, true)?
        }
        Reference::Media { media, at } => {
            let m = p.media(media).ok_or_else(|| format!("no media {media}"))?;
            if m.info.kind == MediaKind::Audio {
                return Err(format!("{} has no picture", m.name));
            }
            src.media_frames(media, &[at])?
        }
    };
    let pool = Pool::from_frames(&frames);
    if pool.px.len() < 64 {
        return Err("the reference frame is empty".into());
    }
    Ok(pool)
}

/// Auto Color for one clip.
pub fn plan_auto(p: &Project, seq: SequenceId, item: ItemId, playhead: Option<Time>, src: &mut dyn FrameSource) -> Result<Plan, String> {
    let pool = clip_pool(p, seq, item, playhead, src)?;
    let r = auto_color(&pool)?;
    Ok(Plan { item, basic: r.params, residual: None, before: r.before, after: r.after, notes: r.notes })
}

/// Match Color for one clip against a measured reference.
pub fn plan_match(p: &Project, seq: SequenceId, item: ItemId, reference: &Pool, src: &mut dyn FrameSource) -> Result<Plan, String> {
    let pool = clip_pool(p, seq, item, None, src)?;
    let r = match_color(&pool, reference)?;
    Ok(Plan { item, basic: r.params, residual: r.residual, before: r.before, after: r.after, notes: r.notes })
}

/// Every clip "Match all clips to this one" grades: media clips with a picture on unlocked
/// video tracks, except the reference itself.
pub fn match_all_targets(p: &Project, seq: SequenceId, reference: ItemId) -> Vec<ItemId> {
    let Some(s) = p.sequence(seq) else { return Vec::new() };
    let mut out: Vec<(Time, ItemId)> = s.video_tracks.iter().flat_map(|t| t.items.iter()).filter(|it| it.id != reference && gradable(p, seq, it.id).is_ok()).map(|it| (it.start, it.id)).collect();
    out.sort();
    out.into_iter().map(|x| x.1).collect()
}

/// Write the plans: Basic Correction gets all ten sliders (the solve assumed the others at
/// zero); a match also sets or removes its Match Color residual. Run it inside one History
/// transaction so the whole thing is one undo step.
pub fn apply_plans(p: &mut Project, seq: SequenceId, plans: &[Plan], is_match: bool) -> EditResult<()> {
    for plan in plans {
        p.set_effect_values(seq, plan.item, BASIC, &plan.basic.values(), GradeSlot::FirstColor)?;
        if is_match {
            match &plan.residual {
                Some(v) => {
                    p.set_effect_values(seq, plan.item, MATCH, v, GradeSlot::After(BASIC))?;
                }
                None => {
                    p.remove_effects_of_kind(seq, plan.item, MATCH)?;
                }
            }
        }
    }
    Ok(())
}
