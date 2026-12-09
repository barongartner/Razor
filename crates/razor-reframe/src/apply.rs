//! Reframe a clip (keyframes on its `razor.transform`) or a whole sequence (a copy on a new
//! canvas with every clip reframed, like Premiere's Auto Reframe Sequence). Callers wrap these
//! in a `History` transaction so one Ctrl+Z takes the reframe back.

use crate::analysis::SubjectAnalysis;
use crate::keys;
use crate::path::{CameraPath, fill_crop, solve_at};
use crate::{Aspect, ReframeOptions, SubjectPick};
use razor_core::*;
use std::collections::HashMap;

/// Everything a reframe of one clip decided, before or after it's written.
#[derive(Clone, Debug)]
pub struct ItemPlan {
    pub item: ItemId,
    pub canvas: (u32, u32),
    /// Upright source size.
    pub source: (u32, u32),
    /// Item-local times of the frames the path was evaluated on.
    pub frames: Vec<Time>,
    /// Source seconds shown at each of `frames`.
    pub source_secs: Vec<f64>,
    pub path: CameraPath,
    pub position: Vec<Keyframe>,
    pub scale: Vec<Keyframe>,
    pub report: ItemReframe,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ItemReframe {
    pub item: ItemId,
    pub position_keys: usize,
    pub scale_keys: usize,
    /// Largest gap, in canvas pixels, between the keyframed crop and the solved camera.
    pub max_error_px: f64,
    pub shots: usize,
    /// What each shot followed.
    pub picks: Vec<SubjectPick>,
    /// Share of sampled frames where the subject was actually seen.
    pub coverage: f64,
    /// Share of the clip's source span the analysis covers.
    pub analysed: f64,
}

fn flips(it: &Item) -> (bool, bool) {
    let tr = it.effect("razor.transform");
    let b = |n: &str| tr.and_then(|e| e.param(n)).map(|p| p.value.as_bool()).unwrap_or(false);
    (b("flip_h"), b("flip_v"))
}

/// Position (normalized canvas) and scale (percent) that put source point (u, v) in the middle
/// of the canvas at `zoom`, for media filling the canvas with crop size `crop` at zoom 1.
pub fn transform_for(u: f64, v: f64, zoom: f64, crop: [f64; 2], flip: (bool, bool)) -> ([f64; 2], f64) {
    let u = if flip.0 { 1.0 - u } else { u };
    let v = if flip.1 { 1.0 - v } else { v };
    ([0.5 + (0.5 - u) * zoom / crop[0], 0.5 + (0.5 - v) * zoom / crop[1]], 100.0 * zoom)
}

/// The inverse: the source crop rectangle `[x, y, w, h]` a position and scale show.
pub fn crop_for(position: [f64; 2], scale: f64, crop: [f64; 2], flip: (bool, bool)) -> [f64; 4] {
    let z = (scale / 100.0).max(1e-6);
    let mut u = 0.5 - (position[0] - 0.5) * crop[0] / z;
    let mut v = 0.5 - (position[1] - 0.5) * crop[1] / z;
    if flip.0 {
        u = 1.0 - u;
    }
    if flip.1 {
        v = 1.0 - v;
    }
    let (w, h) = (crop[0] / z, crop[1] / z);
    [u - w / 2.0, v - h / 2.0, w, h]
}

/// Work out a clip's reframe without touching the project.
pub fn plan_item(p: &Project, seq: SequenceId, item: ItemId, a: &SubjectAnalysis, opts: &ReframeOptions) -> EditResult<ItemPlan> {
    let s = p.seq(seq)?;
    let it = s.item(item).ok_or_else(|| EditError::NotFound(item.to_string()))?;
    let media = match &it.kind {
        ItemKind::Media { media, stream: Stream::Video, .. } => *media,
        _ => return Err(EditError::Invalid("only video clips from media can be auto reframed".into())),
    };
    let source = p.media(media).and_then(|m| m.info.display_size()).unwrap_or((a.width, a.height));
    let canvas = (s.settings.width, s.settings.height);
    let rate = s.settings.rate;
    let crop = fill_crop(source, canvas);
    let flip = flips(it);

    let fd = rate.frame_duration();
    let nf = ((it.duration.0 + fd.0 - 1) / fd.0.max(1)).max(1);
    let frames: Vec<Time> = (0..nf).map(|j| Time::from_frames(j, rate)).filter(|&t| t < it.duration).collect();
    let frames = if frames.is_empty() { vec![Time::ZERO] } else { frames };
    let source_secs: Vec<f64> = frames.iter().map(|&t| it.source_time(t).unwrap_or(t).secs()).collect();
    let lo = source_secs.iter().cloned().fold(f64::MAX, f64::min);
    let hi = source_secs.iter().cloned().fold(f64::MIN, f64::max) + fd.secs();
    let path = solve_at(a, opts, crop, &source_secs);
    let analysed = {
        let (a0, a1) = (a.start.secs(), a.end.secs() + 1.0 / a.sample_fps.max(1.0));
        ((hi.min(a1) - lo.max(a0)).max(0.0) / (hi - lo).max(1e-9)).min(1.0)
    };

    // Camera per frame, in transform terms.
    let mut pos: Vec<[f64; 2]> = Vec::with_capacity(frames.len());
    let mut scl: Vec<[f64; 1]> = Vec::with_capacity(frames.len());
    let mut shot_of: Vec<usize> = Vec::with_capacity(frames.len());
    for &st in &source_secs {
        let c = path.at(st);
        let (xy, sc) = transform_for(c.cx, c.cy, c.zoom, crop, flip);
        pos.push(xy);
        scl.push([sc]);
        shot_of.push(path.shot_index(st));
    }
    let (cw, ch) = (canvas.0.max(1) as f64, canvas.1.max(1) as f64);
    let tol = opts.tolerance_px.max(0.05);
    let tol_pos = [tol / cw, tol / ch];
    let tol_scale = [200.0 * tol / cw.max(ch)];
    let local: Vec<f64> = frames.iter().map(|t| t.secs()).collect();

    // One run of keys per shot; the last key of a shot holds until the cut.
    let mut position = Vec::new();
    let mut scale = Vec::new();
    let mut j0 = 0;
    while j0 < frames.len() {
        let mut j1 = j0;
        while j1 + 1 < frames.len() && shot_of[j1 + 1] == shot_of[j0] {
            j1 += 1;
        }
        let last_run = j1 + 1 >= frames.len();
        let push = |out: &mut Vec<Keyframe>, ks: Vec<(usize, Interp)>, val: &dyn Fn(usize) -> Value| {
            let n = ks.len();
            for (k, (i, interp)) in ks.into_iter().enumerate() {
                let interp = if k + 1 == n && !last_run { Interp::Hold } else { interp };
                out.push(Keyframe { t: frames[j0 + i], v: val(j0 + i), interp });
            }
        };
        let kp = keys::fit(&local[j0..=j1], &pos[j0..=j1], tol_pos);
        push(&mut position, kp, &|j| Value::Vec2(pos[j]));
        if opts.zoom.is_some() {
            let ks = keys::fit(&local[j0..=j1], &scl[j0..=j1], tol_scale);
            push(&mut scale, ks, &|j| Value::Float(scl[j][0]));
        }
        j0 = j1 + 1;
    }
    // A clip with no movement at all gets a static transform.
    let flat = |ks: &Vec<Keyframe>| ks.windows(2).all(|w| w[0].v == w[1].v);
    if flat(&position) {
        position.truncate(1);
    }
    if flat(&scale) {
        scale.truncate(1);
    }

    // Check the keys against the solved camera, in canvas pixels.
    let param = |ks: &Vec<Keyframe>, d: Value| match ks.len() {
        0 => Param::new(d),
        1 => Param::new(ks[0].v.clone()),
        _ => Param { value: ks[0].v.clone(), keys: ks.clone() },
    };
    let pp = param(&position, Value::Vec2([0.5, 0.5]));
    let sp = param(&scale, Value::Float(100.0));
    let mut max_error_px: f64 = 0.0;
    for (j, &t) in frames.iter().enumerate() {
        let xy = pp.eval(t).as_vec2();
        let ds = (sp.eval(t).f() - scl[j][0]).abs() / 100.0 * cw.max(ch) / 2.0;
        max_error_px = max_error_px.max(((xy[0] - pos[j][0]) * cw).abs()).max(((xy[1] - pos[j][1]) * ch).abs()).max(ds);
    }
    let shots: Vec<usize> = {
        let mut v = shot_of.clone();
        v.dedup();
        v
    };
    let picks = shots.iter().map(|&i| path.shots[i].pick).collect();
    let coverage = if shots.is_empty() { 0.0 } else { shots.iter().map(|&i| path.shots[i].coverage).sum::<f64>() / shots.len() as f64 };
    let report = ItemReframe {
        item,
        position_keys: position.len(),
        scale_keys: scale.len(),
        max_error_px,
        shots: shots.len(),
        picks,
        coverage,
        analysed,
    };
    Ok(ItemPlan { item, canvas, source, frames, source_secs, path, position, scale, report })
}

/// Reframe one clip on its sequence's canvas: plan it, then write the keys.
pub fn reframe_item(p: &mut Project, seq: SequenceId, item: ItemId, a: &SubjectAnalysis, opts: &ReframeOptions) -> EditResult<ItemReframe> {
    let plan = plan_item(p, seq, item, a, opts)?;
    p.set_reframe_keys(seq, item, plan.position, plan.scale)?;
    Ok(plan.report)
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SequenceReframe {
    pub sequence: SequenceId,
    /// (original item, item in the new sequence).
    pub item_map: Vec<(ItemId, ItemId)>,
    pub reframed: Vec<ItemReframe>,
    /// Clips set to fill the new canvas, centered, and why they weren't followed.
    pub centered: Vec<(ItemId, String)>,
}

/// Auto Reframe Sequence: copy `seq` onto an `aspect` canvas (keeping its short side) and
/// reframe every video clip in the copy. `analysis` finds a clip's subject analysis (usually
/// `analysis::analysis_for`); clips without one are filled and centered.
pub fn reframe_sequence(
    p: &mut Project,
    seq: SequenceId,
    aspect: Aspect,
    opts: &ReframeOptions,
    analysis: &dyn Fn(&Project, MediaId) -> Option<SubjectAnalysis>,
) -> EditResult<SequenceReframe> {
    let s = p.seq(seq)?;
    let (w, h) = aspect.canvas(&s.settings);
    let settings = SequenceSettings { width: w, height: h, ..s.settings.clone() };
    let name = format!("{} ({})", s.name, aspect.label());
    let (new, item_map) = p.copy_sequence_for_reframe(seq, name, settings)?;
    let video: Vec<(ItemId, ItemKind)> = p
        .seq(new)?
        .video_tracks
        .iter()
        .flat_map(|t| t.items.iter())
        .map(|i| (i.id, i.kind.clone()))
        .collect();
    let mut cache: HashMap<MediaId, Option<SubjectAnalysis>> = HashMap::new();
    let mut out = SequenceReframe { sequence: new, item_map, reframed: Vec::new(), centered: Vec::new() };
    for (id, kind) in video {
        let why = match kind {
            ItemKind::Media { media, stream: Stream::Video, .. } => {
                let a = cache.entry(media).or_insert_with(|| analysis(p, media)).clone();
                match a {
                    Some(a) => match reframe_item(p, new, id, &a, opts) {
                        Ok(r) => {
                            out.reframed.push(r);
                            continue;
                        }
                        Err(e) => format!("reframe failed: {e}"),
                    },
                    None => "no subject analysis yet".to_string(),
                }
            }
            ItemKind::Nested { .. } => "nested sequence: filled and centered".to_string(),
            ItemKind::Multicam { .. } => "multicam clip: filled and centered".to_string(),
            _ => continue,
        };
        match p.set_reframe_keys(new, id, Vec::new(), Vec::new()) {
            Ok(()) => out.centered.push((id, why)),
            Err(e) => out.centered.push((id, format!("{why}; left as is: {e}"))),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::testing::*;
    use razor_core::ops::PlaceMode;

    /// A 1920x1080 clip filling a sequence of `canvas` size.
    fn project(len: f64, canvas: (u32, u32)) -> (Project, SequenceId, MediaId, ItemId) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        p.sequence_mut(seq).unwrap().settings = SequenceSettings { width: canvas.0, height: canvas.1, ..Default::default() };
        let m: MediaId = p.alloc();
        p.media.push(MediaItem {
            id: m,
            path: "wide.mp4".into(),
            name: "wide".into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Video,
                duration: Time::from_secs(len),
                video: Some(VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, ..Default::default() }),
                audio: vec![],
                container: "mp4".into(),
                creation_time: None,
                timecode: None,
                file_size: 0,
            },
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        });
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        let ids = p.add_clip(seq, m, None, Time::ZERO, Some(v1), None, PlaceMode::Overwrite).unwrap();
        (p, seq, m, ids[0])
    }

    /// Subject x at source time t: still, sweep right, still, then quick back left.
    fn subject_x(t: f64) -> f64 {
        if t < 1.0 {
            0.25
        } else if t < 4.0 {
            0.25 + 0.5 * (t - 1.0) / 3.0
        } else if t < 6.0 {
            0.75
        } else {
            (0.75 - 0.4 * (t - 6.0) / 1.5).max(0.35)
        }
    }

    #[test]
    fn transform_round_trips() {
        let crop = fill_crop((1920, 1080), (1080, 1920));
        for flip in [(false, false), (true, false), (true, true)] {
            let (xy, sc) = transform_for(0.3, 0.5, 1.25, crop, flip);
            let r = crop_for(xy, sc, crop, flip);
            assert!((r[0] + r[2] / 2.0 - 0.3).abs() < 1e-12 && (r[1] + r[3] / 2.0 - 0.5).abs() < 1e-12);
            assert!((r[2] - crop[0] / 1.25).abs() < 1e-12);
        }
        // The centered crop is the untouched transform.
        assert_eq!(transform_for(0.5, 0.5, 1.0, crop, (false, false)), ([0.5, 0.5], 100.0));
    }

    #[test]
    fn sequence_reframe_follows_subject_with_few_keys() {
        let (mut p, seq, m, item) = project(8.0, (1920, 1080));
        let a = analysis(1920, 1080, track_frames(8.0, 5.0, |t| vec![person(subject_x(t), 0.5, 0.08, 0.6)]));
        let analyses = |_: &Project, id: MediaId| (id == m).then(|| a.clone());
        let mut h = History::default();
        let r = h.apply("Auto Reframe", &mut p, |p| reframe_sequence(p, seq, Aspect::VERTICAL, &ReframeOptions::default(), &analyses)).unwrap();
        assert_eq!(r.reframed.len(), 1);
        let rep = &r.reframed[0];
        assert!(rep.max_error_px <= 1.5 + 1e-9, "{rep:?}");
        assert!(rep.position_keys >= 3 && rep.position_keys <= 40, "{rep:?}");
        assert_eq!(rep.scale_keys, 0);
        assert_eq!(rep.coverage, 1.0);
        let s2 = p.sequence(r.sequence).unwrap();
        assert_eq!((s2.settings.width, s2.settings.height), (1080, 1920));
        assert!(s2.name.ends_with("(9:16)"));
        let new_item = r.item_map.iter().find(|x| x.0 == item).unwrap().1;
        let it = s2.item(new_item).unwrap();
        let tr = it.effect("razor.transform").unwrap();
        assert_eq!(tr.param("fit").unwrap().value, Value::Choice("fill".into()));
        // Read the keys back the way the renderer will and check the subject is on screen.
        let crop = fill_crop((1920, 1080), (1080, 1920));
        let mut worst: f64 = 0.0;
        for i in 0..240 {
            let t = Time::from_frames(i, Rate::FPS_30);
            let xy = tr.get("position", t).unwrap().as_vec2();
            let r = crop_for(xy, tr.get("scale", t).unwrap().f(), crop, (false, false));
            let x = subject_x(t.secs());
            let off = (x - (r[0] + r[2] / 2.0)) / r[2];
            worst = worst.max(off.abs());
            assert!(r[0] >= -1e-6 && r[0] + r[2] <= 1.0 + 1e-6);
        }
        // The subject never drifts more than 40% of the crop width from the middle, and the
        // original sequence is untouched.
        assert!(worst < 0.4, "subject drifted {worst} of the crop off center");
        assert_eq!(p.sequence(seq).unwrap().settings.width, 1920);
        assert!(h.undo(&mut p));
        assert!(p.sequence(r.sequence).is_none());
    }

    #[test]
    fn speed_and_trim_map_to_source_time() {
        // A clip starting 2 s into the media at 2x: item-local 1 s shows source 4 s.
        let (mut p, seq, _m, item) = project(10.0, (1080, 1920));
        p.trim(seq, item, razor_core::ops::Edge::Head, Time::from_secs(2.0), razor_core::ops::TrimMode::Normal).unwrap();
        p.set_speed(seq, item, 2.0, false, false).unwrap();
        let a = analysis(1920, 1080, track_frames(10.0, 5.0, |t| vec![person(if t < 3.0 { 0.2 } else { 0.8 }, 0.5, 0.08, 0.6)]));
        let opts = ReframeOptions { mode: crate::CameraMode::Tripod, ..Default::default() };
        let plan = plan_item(&p, seq, item, &a, &opts).unwrap();
        assert!((plan.source_secs[30] - 4.0).abs() < 1e-6);
        let crop = plan.path.crop;
        let at = |local: f64| {
            let t = Time::from_secs(local);
            let pp = Param { value: plan.position[0].v.clone(), keys: plan.position.clone() };
            crop_for(pp.eval(t).as_vec2(), 100.0, crop, (false, false))
        };
        let c0 = at(0.0);
        let c1 = at(2.5);
        assert!((c0[0] + c0[2] / 2.0 - 0.2).abs() < 0.05, "{c0:?}");
        assert!((c1[0] + c1[2] / 2.0 - 0.8).abs() < 0.05, "{c1:?}");
    }

    #[test]
    fn cuts_jump_with_hold_keys() {
        let (mut p, seq, _m, item) = project(6.0, (1080, 1920));
        let mut a = analysis(1920, 1080, track_frames(6.0, 5.0, |t| vec![person(if t < 3.0 { 0.2 } else { 0.8 }, 0.5, 0.08, 0.6)]));
        a.cuts = vec![Time::from_secs(3.0)];
        let r = reframe_item(&mut p, seq, item, &a, &ReframeOptions::default()).unwrap();
        assert_eq!(r.shots, 2);
        let tr = p.sequence(seq).unwrap().item(item).unwrap().effect("razor.transform").unwrap().clone();
        let keys = &tr.param("position").unwrap().keys;
        let hold = keys.iter().position(|k| k.interp == Interp::Hold).expect("a hold key at the cut");
        assert_eq!(keys[hold + 1].t, Time::from_secs(3.0));
        // The frame before the cut still shows the old spot, the cut frame the new one.
        let crop = fill_crop((1920, 1080), (1080, 1920));
        let before = crop_for(tr.get("position", Time::from_frames(89, Rate::FPS_30)).unwrap().as_vec2(), 100.0, crop, (false, false));
        let after = crop_for(tr.get("position", Time::from_frames(90, Rate::FPS_30)).unwrap().as_vec2(), 100.0, crop, (false, false));
        assert!(before[0] + before[2] / 2.0 < 0.35 && after[0] + after[2] / 2.0 > 0.65, "{before:?} {after:?}");
    }
}
