//! Links the detector's per-frame boxes into tracks (the same person over time), so the camera
//! can stick with one person and a user can pick who to follow. Greedy matching on predicted
//! position, size and overlap. Tracks end at scene cuts and after a second unseen.

use crate::analysis::{PersonBox, SubjectAnalysis};
use razor_core::Time;
use serde::Serialize;

/// One sighting of a tracked person.
#[derive(Clone, Debug, PartialEq)]
pub struct Obs {
    /// Index into `SubjectAnalysis::frames`.
    pub frame: usize,
    /// Source seconds.
    pub t: f64,
    pub b: PersonBox,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: u32,
    pub obs: Vec<Obs>,
}

impl Track {
    pub fn start(&self) -> f64 {
        self.obs.first().map(|o| o.t).unwrap_or(0.0)
    }
    pub fn end(&self) -> f64 {
        self.obs.last().map(|o| o.t).unwrap_or(0.0)
    }
    /// The observation on frame `frame`, if the track was seen there.
    pub fn at_frame(&self, frame: usize) -> Option<&Obs> {
        self.obs.binary_search_by_key(&frame, |o| o.frame).ok().map(|i| &self.obs[i])
    }
}

/// Seconds a track may go unseen before it ends.
const MAX_GAP: f64 = 1.0;
/// Boxes smaller than this (normalized height) are crowd noise.
pub const MIN_HEIGHT: f64 = 0.04;

fn iou(a: &PersonBox, b: &PersonBox) -> f64 {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    let i = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    i / (a.area() + b.area() - i).max(1e-12)
}

struct Live {
    track: usize,
    last: PersonBox,
    t: f64,
    /// Center velocity in pixels-per-height units per second.
    vel: [f64; 2],
}

/// Build tracks over the whole analysis. `cuts` (source time) end every live track.
pub fn build_tracks(a: &SubjectAnalysis, cuts: &[Time]) -> Vec<Track> {
    let ar = a.aspect();
    let mut tracks: Vec<Track> = Vec::new();
    let mut live: Vec<Live> = Vec::new();
    let mut cut_i = 0;
    let mut cuts: Vec<Time> = cuts.to_vec();
    cuts.sort();
    for (fi, f) in a.frames.iter().enumerate() {
        while cut_i < cuts.len() && cuts[cut_i] <= f.t {
            live.clear();
            cut_i += 1;
        }
        let t = f.t.secs();
        live.retain(|l| t - l.t <= MAX_GAP);
        let dets: Vec<&PersonBox> = f.boxes.iter().filter(|b| b.h >= MIN_HEIGHT).collect();
        // Every plausible (live track, detection) pair with its cost, cheapest first.
        let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
        for (li, l) in live.iter().enumerate() {
            let dt = t - l.t;
            let size = (l.last.w * ar * l.last.h).sqrt().max(0.02);
            let px = l.last.cx() * ar + l.vel[0] * dt;
            let py = l.last.cy() + l.vel[1] * dt;
            let pred = PersonBox { x: px / ar - l.last.w / 2.0, y: py - l.last.h / 2.0, ..l.last.clone() };
            for (di, d) in dets.iter().enumerate() {
                let dist = ((d.cx() * ar - px).powi(2) + (d.cy() - py).powi(2)).sqrt() / size;
                let grow = (d.area() / l.last.area().max(1e-9)).ln().abs();
                if dist > 2.5 || grow > 1.2 {
                    continue;
                }
                pairs.push((dist + 0.5 * grow - iou(d, &pred), li, di));
            }
        }
        pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut used_l = vec![false; live.len()];
        let mut used_d = vec![false; dets.len()];
        for (_, li, di) in pairs {
            if used_l[li] || used_d[di] {
                continue;
            }
            used_l[li] = true;
            used_d[di] = true;
            let d = dets[di];
            let l = &mut live[li];
            let dt = (t - l.t).max(1e-6);
            let v = [(d.cx() - l.last.cx()) * ar / dt, (d.cy() - l.last.cy()) / dt];
            l.vel = [0.5 * l.vel[0] + 0.5 * v[0], 0.5 * l.vel[1] + 0.5 * v[1]];
            l.last = d.clone();
            l.t = t;
            tracks[l.track].obs.push(Obs { frame: fi, t, b: d.clone() });
        }
        for (di, d) in dets.iter().enumerate() {
            if used_d[di] {
                continue;
            }
            tracks.push(Track { id: tracks.len() as u32 + 1, obs: vec![Obs { frame: fi, t, b: (*d).clone() }] });
            live.push(Live { track: tracks.len() - 1, last: (*d).clone(), t, vel: [0.0, 0.0] });
        }
    }
    tracks
}

/// One line per track for a picker (UI or Claude): who is where, for how long.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TrackInfo {
    pub id: u32,
    pub start: Time,
    pub end: Time,
    pub sightings: usize,
    /// Mean box, normalized `[x, y, w, h]`.
    pub mean_box: [f64; 4],
}

/// Tracks worth picking (seen at least `min_secs`), longest first.
pub fn summarize(tracks: &[Track], min_secs: f64) -> Vec<TrackInfo> {
    let mut out: Vec<TrackInfo> = tracks
        .iter()
        .filter(|t| t.end() - t.start() >= min_secs)
        .map(|t| {
            let n = t.obs.len() as f64;
            let m = t.obs.iter().fold([0.0; 4], |a, o| [a[0] + o.b.x, a[1] + o.b.y, a[2] + o.b.w, a[3] + o.b.h]);
            TrackInfo {
                id: t.id,
                start: Time::from_secs(t.start()),
                end: Time::from_secs(t.end()),
                sightings: t.obs.len(),
                mean_box: [m[0] / n, m[1] / n, m[2] / n, m[3] / n],
            }
        })
        .collect();
    out.sort_by(|a, b| (b.end - b.start).cmp(&(a.end - a.start)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::testing::*;

    #[test]
    fn two_crossing_people_keep_their_ids() {
        // A walks left to right, B right to left, at different heights; they cross at t = 2.
        let frames = track_frames(4.0, 5.0, |t| {
            vec![person(0.1 + 0.2 * t, 0.45, 0.06, 0.4), person(0.9 - 0.2 * t, 0.6, 0.08, 0.5)]
        });
        let a = analysis(1920, 1080, frames);
        let tracks = build_tracks(&a, &[]);
        assert_eq!(tracks.len(), 2, "{:?}", tracks.iter().map(|t| t.obs.len()).collect::<Vec<_>>());
        for t in &tracks {
            assert_eq!(t.obs.len(), 21);
            let dir = t.obs.last().unwrap().b.cx() - t.obs[0].b.cx();
            let size = t.obs[0].b.h;
            assert!(t.obs.iter().all(|o| (o.b.h - size).abs() < 1e-9), "a track swapped people");
            assert!(dir.abs() > 0.7);
        }
    }

    #[test]
    fn cuts_and_gaps_end_tracks() {
        let frames = track_frames(4.0, 5.0, |t| if (1.5..2.0).contains(&t) { vec![] } else { vec![person(0.5, 0.5, 0.1, 0.4)] });
        let mut a = analysis(1920, 1080, frames);
        // 0.5 s gap: same track.
        assert_eq!(build_tracks(&a, &[]).len(), 1);
        // A cut at 3 s splits it.
        assert_eq!(build_tracks(&a, &[Time::from_secs(3.0)]).len(), 2);
        // A 1.5 s gap ends it.
        a.frames.retain(|f| !(1.0..2.5).contains(&f.t.secs()));
        assert_eq!(build_tracks(&a, &[]).len(), 2);
        let s = summarize(&build_tracks(&a, &[]), 0.5);
        assert_eq!(s.len(), 2);
        assert!(s[0].end - s[0].start >= s[1].end - s[1].start);
    }
}
