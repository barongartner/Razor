//! Picks what the camera follows in one shot (the frames between two cuts) and turns it into a
//! wanted camera center per sampled frame.

use crate::analysis::{PersonBox, SubjectAnalysis};
use crate::track::{MIN_HEIGHT, Track};
use crate::SubjectPick;
use std::ops::Range;

/// Where the camera wants to be at one sampled frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// Source seconds.
    pub t: f64,
    /// Wanted crop center, normalized source coordinates.
    pub x: f64,
    pub y: f64,
    /// Size of what's being framed (person box or group extent), normalized.
    pub w: f64,
    pub h: f64,
    /// 1 for a real detection; lower when guessed (in-between, saliency, held).
    pub conf: f64,
    pub source: TargetSource,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TargetSource {
    Person { track: u32 },
    Group { people: u32 },
    /// Between two detections.
    Interpolated,
    Saliency,
    /// Nothing to go on: last known position or the middle.
    Held,
}

/// Where a person's head should sit: this far down the crop.
pub const HEAD_LINE: f64 = 0.35;

/// Wanted camera center for one person. Horizontally the head counts more than the body
/// (people lean, guitars stick out); vertically the head goes on `HEAD_LINE`.
pub fn person_center(b: &PersonBox, crop_h: f64) -> (f64, f64) {
    let (x, head_y) = match b.head {
        Some(h) => (0.6 * h[0] + 0.4 * b.cx(), h[1]),
        None => (b.cx(), b.y + 0.12 * b.h),
    };
    (x, head_y + (0.5 - HEAD_LINE) * crop_h)
}

fn weight(b: &PersonBox) -> f64 {
    b.conf * b.area().sqrt()
}

/// Share of the span `[b0, b0 + bw)` inside the window of `size` centered at `c`.
fn inside_1d(c: f64, size: f64, b0: f64, bw: f64) -> f64 {
    let (a0, a1) = (c - size / 2.0, c + size / 2.0);
    ((a1.min(b0 + bw) - a0.max(b0)).max(0.0) / bw.max(1e-9)).min(1.0)
}

/// Where to put a crop of `crop` size to show the most people whole. Each person counts by how
/// much of them is in it, and a person cut in half counts against it, so the window frames a
/// whole cluster (or one whole player) instead of splitting two. The previous window `prev`
/// gets a small bonus so the camera doesn't flip between two equally good groups. Returns the
/// window center, the extent of the people in it and how many there are.
pub fn group_window(boxes: &[&PersonBox], crop: (f64, f64), prev: Option<(f64, f64)>) -> Option<(f64, f64, f64, f64, u32)> {
    if boxes.is_empty() {
        return None;
    }
    let (cw, ch) = (crop.0.clamp(0.0, 1.0), crop.1.clamp(0.0, 1.0));
    // A box touching the picture's edge (on an axis the camera can move along) is someone
    // partly out of shot: their box looks smaller than they are, so they count for less.
    let at_edge = |p: &PersonBox| (cw < 0.999 && (p.x <= 0.005 || p.x + p.w >= 0.995)) || (ch < 0.999 && (p.y <= 0.005 || p.y + p.h >= 0.995));
    let wt = |p: &PersonBox| weight(p) * if at_edge(p) { 0.4 } else { 1.0 };
    let total: f64 = boxes.iter().map(|b| wt(b)).sum();
    let score = |cx: f64, cy: f64| {
        let s: f64 = boxes
            .iter()
            .map(|b| {
                let o = inside_1d(cx, cw, b.x, b.w) * inside_1d(cy, ch, b.y, b.h);
                wt(b) * (o - 2.4 * o * (1.0 - o))
            })
            .sum();
        let stick = prev.map(|(px, py)| (-(((cx - px) / (0.5 * cw).max(1e-3)).powi(2) + ((cy - py) / (0.5 * ch).max(1e-3)).powi(2))).exp()).unwrap_or(0.0);
        s + 0.15 * total * stick
    };
    let axis = |size: f64, lo: f64, hi: f64, steps: usize| -> Vec<f64> {
        if size >= 0.999 {
            return vec![0.5];
        }
        let (lo, hi) = (lo.max(size / 2.0), hi.min(1.0 - size / 2.0));
        (0..=steps).map(|i| lo + (hi - lo).max(0.0) * i as f64 / steps as f64).collect()
    };
    let mut best = (f64::MIN, 0.5, 0.5);
    for &x in &axis(cw, 0.0, 1.0, 48) {
        for &y in &axis(ch, 0.0, 1.0, 48) {
            let s = score(x, y);
            if s > best.0 {
                best = (s, x, y);
            }
        }
    }
    // Refine around the best coarse spot.
    let (sx, sy) = ((1.0 - cw) / 48.0, (1.0 - ch) / 48.0);
    for &x in &axis(cw, best.1 - sx, best.1 + sx, 12) {
        for &y in &axis(ch, best.2 - sy, best.2 + sy, 12) {
            let s = score(x, y);
            if s > best.0 {
                best = (s, x, y);
            }
        }
    }
    let (_, mut x, mut y) = best;
    // Center the window on the people it holds whole (any spot that holds them all scores
    // the same).
    let whole: Vec<&&PersonBox> = boxes.iter().filter(|b| !at_edge(b) && inside_1d(x, cw, b.x, b.w) * inside_1d(y, ch, b.y, b.h) > 0.98).collect();
    if whole.is_empty() {
        // Nobody fits (close-ups bigger than the crop): frame one person the way a single
        // subject is framed, on the head. Stay with the person framed last time until they
        // reach the edge of the picture, then take the most visible one.
        let kept = prev.and_then(|(qx, qy)| {
            boxes
                .iter()
                .min_by(|a, b| {
                    let d = |p: &PersonBox| {
                        let (fx, fy) = person_center(p, ch);
                        (fx - qx).abs() / cw.max(1e-3) + (fy - qy).abs() / ch.max(1e-3)
                    };
                    d(a).total_cmp(&d(b))
                })
                .filter(|p| !at_edge(p) && (person_center(p, ch).0 - qx).abs() < cw)
        });
        // (Judged on the whole picture: the best window leans toward the last one, so judging
        // by it would never let go.)
        let main = kept.unwrap_or_else(|| boxes.iter().max_by(|a, b| wt(a).total_cmp(&wt(b))).unwrap());
        let (px, py) = person_center(main, ch);
        let fx = if cw < 0.999 { px.clamp(cw / 2.0, 1.0 - cw / 2.0) } else { 0.5 };
        let fy = if ch < 0.999 { py.clamp(ch / 2.0, 1.0 - ch / 2.0) } else { 0.5 };
        return Some((fx, fy, main.w, main.h, 1));
    }
    let (x0, x1) = whole.iter().fold((f64::MAX, f64::MIN), |a, b| (a.0.min(b.x), a.1.max(b.x + b.w)));
    let (y0, y1) = whole.iter().fold((f64::MAX, f64::MIN), |a, b| (a.0.min(b.y), a.1.max(b.y + b.h)));
    if cw < 0.999 && x1 - x0 <= cw {
        x = (x0 + x1) / 2.0;
    }
    if ch < 0.999 && y1 - y0 <= ch {
        y = (y0 + y1) / 2.0;
    }
    Some((x, y, x1 - x0, y1 - y0, whole.len() as u32))
}

/// Targets for one shot, one per analysis frame in `frames`, every gap filled.
pub struct ShotTargets {
    pub targets: Vec<Target>,
    /// What was actually followed (Auto resolved).
    pub pick: SubjectPick,
    /// Share of frames with a real detection of the subject.
    pub coverage: f64,
}

/// People per frame at which Auto switches to following the group.
const GROUP_CROWD: f64 = 2.5;
/// Gaps between detections up to this long are bridged by interpolation.
const BRIDGE_SECS: f64 = 2.0;

pub fn shot_targets(a: &SubjectAnalysis, tracks: &[Track], frames: Range<usize>, pick: SubjectPick, crop: (f64, f64)) -> ShotTargets {
    let fr = &a.frames[frames.clone()];
    let n = fr.len();
    let good = |b: &&PersonBox| b.h >= MIN_HEIGHT && b.conf >= 0.3;
    let crowd = if n == 0 { 0.0 } else { fr.iter().map(|f| f.boxes.iter().filter(good).count()).sum::<usize>() as f64 / n as f64 };
    let pick = match pick {
        SubjectPick::Auto if crowd >= GROUP_CROWD => SubjectPick::Group,
        SubjectPick::Auto => SubjectPick::Main,
        p => p,
    };
    // Track sightings per frame of this shot.
    let mut by_frame: Vec<Vec<(u32, &PersonBox)>> = vec![Vec::new(); n];
    for tr in tracks {
        for o in &tr.obs {
            if frames.contains(&o.frame) {
                by_frame[o.frame - frames.start].push((tr.id, &o.b));
            }
        }
    }
    let person = |t: f64, id: u32, b: &PersonBox| {
        let (x, y) = person_center(b, crop.1);
        Target { t, x, y, w: b.w, h: b.h, conf: 1.0, source: TargetSource::Person { track: id } }
    };
    let mut found: Vec<Option<Target>> = vec![None; n];
    match pick {
        SubjectPick::Group | SubjectPick::Auto => {
            let mut prev = None;
            for (i, f) in fr.iter().enumerate() {
                let boxes: Vec<&PersonBox> = f.boxes.iter().filter(good).collect();
                if let Some((x, y, w, h, people)) = group_window(&boxes, crop, prev) {
                    prev = Some((x, y));
                    found[i] = Some(Target { t: f.t.secs(), x, y, w, h, conf: 1.0, source: TargetSource::Group { people } });
                }
            }
        }
        SubjectPick::Track(id) => {
            for (i, f) in fr.iter().enumerate() {
                if let Some((_, b)) = by_frame[i].iter().find(|s| s.0 == id) {
                    found[i] = Some(person(f.t.secs(), id, b));
                }
            }
        }
        SubjectPick::Main => {
            // The track with the most presence: size, confidence and centrality, summed over the shot.
            let mut best: Option<(u32, f64)> = None;
            for tr in tracks {
                let s: f64 = tr
                    .obs
                    .iter()
                    .filter(|o| frames.contains(&o.frame))
                    .map(|o| weight(&o.b) * (1.0 - 0.6 * (o.b.cx() - 0.5).abs()))
                    .sum();
                if s > 0.0 && best.map(|b| s > b.1).unwrap_or(true) {
                    best = Some((tr.id, s));
                }
            }
            if let Some((id, _)) = best {
                let seen: Vec<usize> = (0..n).filter(|&i| by_frame[i].iter().any(|s| s.0 == id)).collect();
                for (i, f) in fr.iter().enumerate() {
                    let t = f.t.secs();
                    if let Some((_, b)) = by_frame[i].iter().find(|s| s.0 == id) {
                        found[i] = Some(person(t, id, b));
                        continue;
                    }
                    // A short miss inside the main person's time on screen gets bridged. Before
                    // they show up, after they leave, or during a long absence, frame whoever is
                    // biggest meanwhile.
                    let p = seen.partition_point(|&j| j < i);
                    let bridged = match (p.checked_sub(1).map(|q| seen[q]), seen.get(p)) {
                        (Some(a), Some(&b)) => fr[b].t.secs() - fr[a].t.secs() <= BRIDGE_SECS,
                        _ => false,
                    };
                    if !bridged {
                        if let Some((oid, b)) = by_frame[i].iter().max_by(|x, y| x.1.area().total_cmp(&y.1.area())) {
                            found[i] = Some(person(t, *oid, b));
                        }
                    }
                }
            }
        }
        SubjectPick::Largest | SubjectPick::Central => {
            let mut current: Option<u32> = None;
            for (i, f) in fr.iter().enumerate() {
                let c = &by_frame[i];
                if c.is_empty() {
                    continue;
                }
                let score = |b: &PersonBox| match pick {
                    SubjectPick::Largest => b.area(),
                    _ => b.area().sqrt() * 0.2 - (b.cx() - 0.5).abs() - 0.5 * (b.cy() - 0.5).abs(),
                };
                let top = c.iter().max_by(|x, y| score(x.1).total_cmp(&score(y.1))).unwrap();
                let keep = current.and_then(|id| c.iter().find(|s| s.0 == id));
                let chosen = match keep {
                    // Switch only when someone else is clearly ahead.
                    Some(k) if pick == SubjectPick::Largest && top.1.area() < 1.4 * k.1.area() => k,
                    Some(k) if pick == SubjectPick::Central && score(top.1) < score(k.1) + 0.08 => k,
                    _ => top,
                };
                current = Some(chosen.0);
                found[i] = Some(person(f.t.secs(), chosen.0, chosen.1));
            }
        }
    }
    let real = found.iter().filter(|t| t.is_some()).count();
    let coverage = if n == 0 { 0.0 } else { real as f64 / n as f64 };
    ShotTargets { targets: fill_gaps(fr, found), pick, coverage }
}

/// Bridge short gaps by interpolation, cover long ones with saliency, hold what's left.
fn fill_gaps(fr: &[crate::analysis::SubjectFrame], mut found: Vec<Option<Target>>) -> Vec<Target> {
    let n = found.len();
    let known: Vec<usize> = (0..n).filter(|&i| found[i].is_some()).collect();
    // A peaky saliency map (one thing clearly stands out) is worth following more closely.
    let sal = |i: usize| {
        fr[i].sal.map(|s| {
            let conf = ((s[4] - 3.0) / 12.0).clamp(0.15, 0.6);
            Target { t: fr[i].t.secs(), x: s[0], y: s[1], w: s[2], h: s[3], conf, source: TargetSource::Saliency }
        })
    };
    for i in 0..n {
        if found[i].is_some() {
            continue;
        }
        let t = fr[i].t.secs();
        let p = known.partition_point(|&k| k < i);
        let prev = p.checked_sub(1).map(|p| known[p]);
        let next = known.get(p).copied();
        let fill = match (prev, next) {
            (Some(a), Some(b)) if fr[b].t.secs() - fr[a].t.secs() <= BRIDGE_SECS => {
                let (ta, tb) = (found[a].as_ref().unwrap(), found[b].as_ref().unwrap());
                let k = (t - ta.t) / (tb.t - ta.t).max(1e-9);
                let l = |x: f64, y: f64| x + (y - x) * k;
                Some(Target {
                    t,
                    x: l(ta.x, tb.x),
                    y: l(ta.y, tb.y),
                    w: l(ta.w, tb.w),
                    h: l(ta.h, tb.h),
                    conf: 0.6,
                    source: TargetSource::Interpolated,
                })
            }
            _ => None,
        };
        found[i] = fill.or_else(|| sal(i));
    }
    // Whatever is still empty (no saliency either) holds the nearest known value.
    let have: Vec<usize> = (0..n).filter(|&i| found[i].is_some()).collect();
    (0..n)
        .map(|i| match &found[i] {
            Some(t) => t.clone(),
            None => {
                let t = fr[i].t.secs();
                let near = have.iter().min_by(|&&a, &&b| (fr[a].t.secs() - t).abs().total_cmp(&(fr[b].t.secs() - t).abs()));
                match near {
                    Some(&j) => Target { t, conf: 0.2, source: TargetSource::Held, ..found[j].clone().unwrap() },
                    None => Target { t, x: 0.5, y: 0.5, w: 0.0, h: 0.0, conf: 0.0, source: TargetSource::Held },
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::testing::*;
    use crate::track::build_tracks;

    const CROP: (f64, f64) = (0.316, 1.0);

    #[test]
    fn main_person_beats_passers_by() {
        // The main person stays near x = 0.3 the whole time; someone small crosses the frame.
        let frames = track_frames(6.0, 5.0, |t| {
            let mut v = vec![person(0.3, 0.5, 0.12, 0.7)];
            if t > 1.0 && t < 3.0 {
                v.push(person(0.1 + 0.3 * t, 0.6, 0.05, 0.3));
            }
            v
        });
        let a = analysis(1920, 1080, frames);
        let tr = build_tracks(&a, &[]);
        let s = shot_targets(&a, &tr, 0..a.frames.len(), SubjectPick::Auto, CROP);
        assert_eq!(s.pick, SubjectPick::Main);
        assert_eq!(s.coverage, 1.0);
        for t in &s.targets {
            assert!((t.x - 0.3).abs() < 0.01, "followed the passer-by at {}: {}", t.t, t.x);
        }
    }

    #[test]
    fn crowd_follows_the_densest_group() {
        // Five players bunched around 0.7, one straggler at 0.1, one at 0.95.
        let frames = track_frames(2.0, 5.0, |_| {
            let mut v: Vec<_> = [0.62, 0.67, 0.7, 0.74, 0.78].iter().map(|&x| person(x, 0.5, 0.04, 0.15)).collect();
            v.push(person(0.1, 0.5, 0.04, 0.15));
            v.push(person(0.95, 0.4, 0.04, 0.15));
            v
        });
        let a = analysis(1920, 1080, frames);
        let tr = build_tracks(&a, &[]);
        let s = shot_targets(&a, &tr, 0..a.frames.len(), SubjectPick::Auto, CROP);
        assert_eq!(s.pick, SubjectPick::Group);
        for t in &s.targets {
            assert!((t.x - 0.7).abs() < 0.04, "group center {}", t.x);
            assert!(matches!(t.source, TargetSource::Group { people } if people >= 5));
        }
    }

    #[test]
    fn group_never_splits_two_big_players() {
        // Two close-up players, each almost as wide as the 9:16 crop: frame one of them whole.
        let a = person(0.3, 0.6, 0.28, 0.8);
        let b = person(0.77, 0.6, 0.3, 0.8);
        let (x, _, _, _, n) = group_window(&[&a, &b], CROP, None).unwrap();
        assert!((x - 0.3).abs() < 0.03 || (x - 0.77).abs() < 0.03, "window at {x} splits them");
        assert_eq!(n, 1);
        // With the window already on the right-hand player, it stays there.
        let (x2, ..) = group_window(&[&a, &b], CROP, Some((0.77, 0.5))).unwrap();
        assert!((x2 - 0.77).abs() < 0.03);
    }

    #[test]
    fn gaps_bridge_then_fall_back_to_saliency() {
        // Person at 0.2 for 1 s, gone 0.6 s, back at 0.4; then gone for good (saliency at 0.8).
        let mut frames = track_frames(6.0, 5.0, |t| {
            if t < 1.0 {
                vec![person(0.2, 0.5, 0.1, 0.6)]
            } else if t < 1.6 {
                vec![]
            } else if t < 2.5 {
                vec![person(0.4, 0.5, 0.1, 0.6)]
            } else {
                vec![]
            }
        });
        for f in &mut frames {
            f.sal = Some([0.8, 0.5, 0.1, 0.1, 3.0]);
        }
        let a = analysis(1920, 1080, frames);
        let tr = build_tracks(&a, &[]);
        let s = shot_targets(&a, &tr, 0..a.frames.len(), SubjectPick::Main, CROP);
        let at = |sec: f64| s.targets.iter().find(|t| (t.t - sec).abs() < 1e-6).unwrap();
        assert_eq!(at(1.2).source, TargetSource::Interpolated);
        assert!(at(1.2).x > 0.2 && at(1.2).x < 0.4);
        assert_eq!(at(5.0).source, TargetSource::Saliency);
        assert!((at(5.0).x - 0.8).abs() < 1e-9);
        // Picking a track by id follows only that track.
        let id = crate::track::summarize(&tr, 0.0)[0].id;
        let s2 = shot_targets(&a, &tr, 0..a.frames.len(), SubjectPick::Track(id), CROP);
        assert!(s2.coverage > 0.0 && s2.coverage < 0.5);
    }

    #[test]
    fn head_goes_on_the_head_line() {
        let b = person(0.5, 0.5, 0.2, 0.8);
        let (_, y) = person_center(&b, 0.5);
        // The crop is half the frame tall, so the head should sit 35% down it.
        let head = b.head.unwrap()[1];
        assert!(((head - (y - 0.25)) / 0.5 - HEAD_LINE).abs() < 1e-9);
    }
}
