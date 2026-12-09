//! Cut to the beat: snap existing cuts onto beats, and assemble clips into a montage that cuts
//! on the beat (shorter shots where the music is loud, longer where it's calm).
//!
//! All times here are timeline times. A song's grid in source time goes through
//! `BeatGrid::on_timeline(item)` first.

use crate::grid::BeatGrid;
use crate::signal::{Envelope, Norm};
use razor_core::ops::PlaceMode;
use razor_core::ops::smart::{AssemblyClip, CutMove, SmartEdit, SmartPlan};
use razor_core::{MediaId, Sequence, Time, TimeRange, TrackId};
use serde::{Deserialize, Serialize};

fn d_tol() -> Time {
    Time::from_millis(250)
}
fn d_min_shot() -> Time {
    Time::from_millis(250)
}
fn d_down() -> f32 {
    0.25
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapOptions {
    /// Furthest a cut may move.
    #[serde(default = "d_tol")]
    pub tolerance: Time,
    /// Shortest a shot may become.
    #[serde(default = "d_min_shot")]
    pub min_shot: Time,
    /// 0..1: how much nearer a downbeat counts than a plain beat (0.25 = a downbeat 0.2 s
    /// away beats a plain beat 0.15 s away).
    #[serde(default = "d_down")]
    pub prefer_downbeats: f32,
    /// Move only the picture cut and leave the linked sound where it is, turning each moved
    /// cut into an L or J cut. Off: picture and sound move together.
    #[serde(default)]
    pub picture_only: bool,
}

impl Default for SnapOptions {
    fn default() -> Self {
        SnapOptions { tolerance: d_tol(), min_shot: d_min_shot(), prefer_downbeats: d_down(), picture_only: false }
    }
}

/// One cut and where it goes.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CutSnap {
    pub from: Time,
    pub to: Time,
    pub downbeat: bool,
}

/// A cut with how far each way it may go (the shots around it).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cut {
    pub at: Time,
    /// Earliest it may land.
    pub lo: Time,
    /// Latest it may land.
    pub hi: Time,
}

/// Snap cuts to the nearest beats within the tolerance. Cuts stay in order, two cuts never
/// share a beat, and no shot between neighbouring cuts gets shorter than `min_shot`. Cuts
/// with no free beat in reach stay put and are left out of the result. Solved exactly with a
/// small dynamic program over each cut's beats in reach.
pub fn snap_cuts(cuts: &[Cut], grid: &BeatGrid, opts: &SnapOptions) -> Vec<CutSnap> {
    let mut beats: Vec<Time> = grid.beats.clone();
    beats.extend(grid.downbeats.iter().copied());
    beats.sort();
    beats.dedup();
    let mut down: Vec<Time> = grid.downbeats.clone();
    if down.is_empty() {
        let mut b = grid.beats.clone();
        b.sort();
        b.dedup();
        down = b.into_iter().step_by(grid.beats_per_bar.max(1) as usize).collect();
    }
    down.sort();
    let is_down = |t: Time| down.binary_search(&t).is_ok();

    let mut order: Vec<usize> = (0..cuts.len()).collect();
    order.sort_by_key(|&i| cuts[i].at);
    let tol = opts.tolerance.max(Time::ZERO);
    let stay_cost = tol.secs() * 2.0 + 1e-3;
    // Options per cut: (time, cost, snapped, downbeat).
    let options: Vec<Vec<(Time, f64, bool, bool)>> = order
        .iter()
        .map(|&i| {
            let c = cuts[i];
            let mut v = vec![(c.at, stay_cost, false, false)];
            let a = beats.partition_point(|b| *b < c.at - tol);
            for &b in beats[a..].iter().take_while(|b| **b <= c.at + tol) {
                if b < c.lo || b > c.hi {
                    continue;
                }
                let d = (b - c.at).abs().secs();
                let dn = is_down(b);
                let cost = if dn { d * (1.0 - opts.prefer_downbeats.clamp(0.0, 1.0) as f64) } else { d };
                v.push((b, cost, true, dn));
            }
            v
        })
        .collect();
    let n = options.len();
    if n == 0 {
        return Vec::new();
    }
    // best[i][k]: cheapest way to place cuts 0..=i with cut i at option k.
    let mut best: Vec<Vec<f64>> = options.iter().map(|o| vec![f64::INFINITY; o.len()]).collect();
    let mut from: Vec<Vec<usize>> = options.iter().map(|o| vec![usize::MAX; o.len()]).collect();
    for (k, o) in options[0].iter().enumerate() {
        best[0][k] = o.1;
    }
    for i in 1..n {
        for k in 0..options[i].len() {
            let (t, c, _, _) = options[i][k];
            for p in 0..options[i - 1].len() {
                let tp = options[i - 1][p].0;
                if t - tp < opts.min_shot || !best[i - 1][p].is_finite() {
                    continue;
                }
                let x = best[i - 1][p] + c;
                if x < best[i][k] {
                    best[i][k] = x;
                    from[i][k] = p;
                }
            }
        }
    }
    // If nothing fits (cuts already closer than min_shot), leave everything alone.
    let Some(mut k) = (0..options[n - 1].len()).filter(|k| best[n - 1][*k].is_finite()).min_by(|a, b| best[n - 1][*a].total_cmp(&best[n - 1][*b]))
    else {
        return Vec::new();
    };
    let mut pick = vec![0usize; n];
    for i in (0..n).rev() {
        pick[i] = k;
        if i > 0 {
            k = from[i][k];
        }
    }
    let mut out = Vec::new();
    for i in 0..n {
        let (t, _, snapped, dn) = options[i][pick[i]];
        if snapped {
            out.push(CutSnap { from: cuts[order[i]].at, to: t, downbeat: dn });
        }
    }
    out
}

/// Cuts on a track: every place one item ends exactly where the next starts, with the room
/// each may roll (`min_shot` inside both neighbours).
pub fn track_cuts(seq: &Sequence, track: TrackId, min_shot: Time) -> Vec<Cut> {
    let Some(t) = seq.track(track) else { return Vec::new() };
    t.items
        .windows(2)
        .filter(|w| w[0].end() == w[1].start)
        .map(|w| Cut { at: w[1].start, lo: w[0].start + min_shot, hi: w[1].end() - min_shot })
        .collect()
}

/// Plan that rolls every cut on `track` onto the beat. The sound linked to each shot moves with
/// its picture unless `opts.picture_only`.
pub fn snap_track(seq: &Sequence, track: TrackId, grid: &BeatGrid, opts: &SnapOptions) -> (SmartPlan, Vec<CutSnap>) {
    let snaps = snap_cuts(&track_cuts(seq, track, opts.min_shot), grid, opts);
    let moves: Vec<CutMove> = snaps.iter().filter(|s| s.from != s.to).map(|s| CutMove { track, at: s.from, to: s.to }).collect();
    let mut plan = SmartPlan::new("Snap cuts to the beat");
    if !moves.is_empty() {
        plan.edits.push(SmartEdit::MoveCuts { moves, linked: !opts.picture_only });
    }
    (plan, snaps)
}

/// A clip offered to the montage.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MontageClip {
    pub media: MediaId,
    /// Usable source range.
    pub source: TimeRange,
    /// Best moment (source time): the first shot from this clip is built around it.
    #[serde(default)]
    pub anchor: Option<Time>,
}

fn d_bps() -> u32 {
    4
}
fn d_min_beats() -> u32 {
    1
}
fn d_max_beats() -> u32 {
    16
}
fn yes() -> bool {
    true
}
fn d_min_len() -> Time {
    Time::from_millis(400)
}
fn d_fallback() -> Time {
    Time::from_secs(2.0)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MontageOptions {
    /// Timeline time the montage starts.
    #[serde(default)]
    pub start: Time,
    /// Stop here. None = when the beats or the clips run out.
    #[serde(default)]
    pub end: Option<Time>,
    /// Beats per shot at normal energy.
    #[serde(default = "d_bps")]
    pub beats_per_shot: u32,
    /// Halve shots where the music is loud, double them where it's calm.
    #[serde(default = "yes")]
    pub energy_aware: bool,
    #[serde(default = "d_min_beats")]
    pub min_beats: u32,
    #[serde(default = "d_max_beats")]
    pub max_beats: u32,
    /// Shots of a bar or longer start on downbeats.
    #[serde(default = "yes")]
    pub align_to_bars: bool,
    /// After every clip has had a shot, go round again with unused parts of long clips.
    #[serde(default = "yes")]
    pub reuse_long_clips: bool,
    /// Shots never get shorter than this (fast songs merge beats).
    #[serde(default = "d_min_len")]
    pub min_shot: Time,
    /// Shot length when there are no beats at all.
    #[serde(default = "d_fallback")]
    pub fallback_shot: Time,
}

impl Default for MontageOptions {
    fn default() -> Self {
        MontageOptions {
            start: Time::ZERO,
            end: None,
            beats_per_shot: 4,
            energy_aware: true,
            min_beats: 1,
            max_beats: 16,
            align_to_bars: true,
            reuse_long_clips: true,
            min_shot: d_min_len(),
            fallback_shot: d_fallback(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MontagePlan {
    /// Shots back to back from `start`.
    pub shots: Vec<AssemblyClip>,
    /// Index of the clip each shot came from.
    pub from_clip: Vec<usize>,
    /// Clips too short for any shot.
    pub skipped: Vec<usize>,
    pub duration: Time,
}

impl MontagePlan {
    pub fn to_plan(&self, video_track: Option<TrackId>, audio_track: Option<TrackId>) -> SmartPlan {
        SmartPlan::new("Beat montage").with(SmartEdit::Assemble { video_track, audio_track, clips: self.shots.clone(), mode: PlaceMode::Overwrite })
    }
}

/// Cut `clips` (in order) onto the beat grid from `opts.start`. Energy (music loudness on the
/// timeline) picks the shot length: above the 66th percentile shots halve, below the 33rd
/// they double. With no beats, shots are `fallback_shot` long.
pub fn assemble_montage(clips: &[MontageClip], grid: &BeatGrid, energy: Option<&Envelope>, opts: &MontageOptions) -> MontagePlan {
    let start = opts.start.max(Time::ZERO);
    // The montage can't outrun its material, so that bounds a grid made from tempo alone.
    let material = clips.iter().fold(Time::ZERO, |a, c| a + c.source.duration().max(Time::ZERO));
    let horizon = opts.end.unwrap_or(start + material);
    // Cut points: the montage start, then every beat after it.
    let mut beats: Vec<Time> = grid.clean_beats(horizon + Time(1)).into_iter().filter(|b| *b > start && *b <= horizon).collect();
    let no_beats = beats.is_empty();
    if no_beats {
        let step = opts.fallback_shot.max(opts.min_shot).max(Time::from_millis(10));
        let end = opts.end.unwrap_or_else(|| start + clips.iter().fold(Time::ZERO, |a, c| a + c.source.duration()));
        let mut t = start + step;
        while t < end {
            beats.push(t);
            t += step;
        }
        beats.push(end);
    }
    let mut points = vec![start];
    points.extend(beats);
    if let Some(e) = opts.end {
        if *points.last().unwrap() < e {
            points.push(e);
        }
    }
    let downs: Vec<Time> = grid.bars(horizon + Time(1));
    let is_down = |t: Time| downs.binary_search(&t).is_ok();
    let bpb = grid.beats_per_bar.max(1) as usize;
    // Energy scaled between its 10th and 90th percentiles over the montage; a flat curve
    // says nothing, so it's ignored.
    let norm = energy.filter(|e| !e.is_empty() && opts.energy_aware && !no_beats).and_then(|e| {
        let ix = e.index_range(TimeRange::new(start, horizon.min(e.end())));
        let vals = if ix.is_empty() { &e.values[..] } else { &e.values[ix] };
        let n = Norm::percentiles(vals, 10.0, 90.0);
        (n.hi - n.lo > 1e-3).then_some((n, e))
    });

    let n_points = points.len();
    let mut cursor: Vec<Option<Time>> = clips.iter().map(|c| (!c.source.is_empty()).then_some(c.source.start)).collect();
    let mut used = vec![false; clips.len()];
    let mut plan = MontagePlan::default();
    let mut ci = 0usize; // next clip in the rotation
    let mut k = 0usize; // index into points of the current shot's start
    while k + 1 < n_points && !clips.is_empty() {
        // Shot length in beats from the energy at this point.
        let mut want = if no_beats { 1 } else { opts.beats_per_shot.max(1) as usize };
        if let Some((nrm, e)) = &norm {
            let t0 = points[k];
            let t1 = points[(k + want).min(n_points - 1)];
            let lvl = nrm.apply(e.mean(TimeRange::new(t0, t1.max(t0 + Time(1)))));
            if lvl > 0.66 {
                want = (want / 2).max(1);
            } else if lvl < 0.33 {
                want *= 2;
            }
        }
        if !no_beats {
            want = want.clamp(opts.min_beats.max(1) as usize, opts.max_beats.max(opts.min_beats).max(1) as usize);
        }
        let mut end = (k + want).min(n_points - 1);
        if opts.align_to_bars && !no_beats && want >= bpb {
            // Land on the nearest downbeat within half the shot.
            let reach = want / 2;
            let lo = (k + want).saturating_sub(reach).max(k + 1);
            let hi = (k + want + reach).min(n_points - 1);
            if let Some(d) = (lo..=hi).filter(|&j| is_down(points[j])).min_by_key(|&j| (j as i64 - (k + want) as i64).abs()) {
                end = d;
            }
        }
        // Never under the shortest clip the project takes, whatever the options say (a
        // minimum of 0 with two beats a millisecond apart used to plan a shot the project
        // refuses, which threw the whole montage away).
        let min_shot = opts.min_shot.max(razor_core::ops::MIN_DURATION);
        while end + 1 < n_points && points[end] - points[k] < min_shot {
            end += 1;
        }
        if points[end] - points[k] < razor_core::ops::MIN_DURATION {
            // Only a sliver of time is left: the montage ends here.
            break;
        }
        // Next clip in the rotation with material left, trying fewer beats when it's short.
        // A clip that can't fill even the shortest allowed shot is done.
        let mut placed = false;
        for _ in 0..clips.len() {
            let this = ci;
            ci = (ci + 1) % clips.len();
            let c = clips[this];
            let Some(cur) = cursor[this] else { continue };
            let room = c.source.end - cur;
            let mut e2 = end;
            while e2 > k + 1 && points[e2] - points[k] > room {
                e2 -= 1;
            }
            let len = points[e2] - points[k];
            if len > room || len < min_shot.min(points[end] - points[k]) {
                cursor[this] = None;
                continue;
            }
            // The first shot from a clip sits around its anchor (a third before, two after).
            let mut s0 = cur;
            if !used[this] {
                if let Some(a) = c.anchor {
                    s0 = (a - Time(len.0 / 3)).clamp(c.source.start, c.source.end - len);
                }
            }
            plan.shots.push(AssemblyClip { media: c.media, source: TimeRange::at(s0, len), at: points[k] });
            plan.from_clip.push(this);
            used[this] = true;
            let next = s0 + len;
            cursor[this] = (opts.reuse_long_clips && c.source.end - next >= min_shot).then_some(next);
            k = e2;
            placed = true;
            break;
        }
        if !placed || opts.end.is_some_and(|e| points[k] >= e) {
            break;
        }
    }
    plan.skipped = (0..clips.len()).filter(|i| !used[*i] && cursor[*i].is_none()).collect();
    plan.duration = plan.shots.last().map(|s| s.at + s.source.duration() - start).unwrap_or(Time::ZERO);
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranges::tests::{r, s};

    fn grid120(len: f64) -> BeatGrid {
        BeatGrid::steady(120.0, Time::ZERO, s(len), 4)
    }

    #[test]
    fn snaps_to_nearest_beats() {
        let g = grid120(10.0);
        let cuts = [
            Cut { at: s(1.1), lo: s(0.0), hi: s(10.0) },
            Cut { at: s(3.4), lo: s(0.0), hi: s(10.0) },
            Cut { at: s(5.25), lo: s(0.0), hi: s(10.0) },
        ];
        let out = snap_cuts(&cuts, &g, &SnapOptions::default());
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].to, s(1.0));
        assert_eq!(out[1].to, s(3.5));
        // 5.25 sits between 5.0 and 5.5; 5.0 isn't a downbeat (4.0 and 6.0 are), so the tie
        // goes to the earlier beat.
        assert_eq!(out[2].to, s(5.0));
    }

    #[test]
    fn prefers_downbeats_and_respects_tolerance() {
        let g = grid120(10.0);
        // 3.8: beat 3.5 is 0.3 away (out of reach), downbeat 4.0 is 0.2 away.
        let cuts = [Cut { at: s(3.8), lo: s(0.0), hi: s(10.0) }, Cut { at: s(7.25), lo: s(0.0), hi: s(10.0) }];
        let out = snap_cuts(&cuts, &g, &SnapOptions::default());
        assert_eq!(out[0].to, s(4.0));
        assert!(out[0].downbeat);
        // 7.25: 7.0 and 7.5 both 0.25 away, neither a downbeat; first wins.
        assert_eq!(out[1].to, s(7.0));
        // Nothing in reach: the cut stays and isn't listed.
        let out = snap_cuts(&[Cut { at: s(1.25), lo: s(0.0), hi: s(10.0) }], &g, &SnapOptions { tolerance: s(0.1), ..Default::default() });
        assert!(out.is_empty());
    }

    #[test]
    fn two_cuts_never_share_a_beat() {
        let g = grid120(10.0);
        let cuts = [Cut { at: s(2.9), lo: s(0.0), hi: s(10.0) }, Cut { at: s(3.1), lo: s(0.0), hi: s(10.0) }];
        let out = snap_cuts(&cuts, &g, &SnapOptions { tolerance: s(0.45), ..Default::default() });
        assert_eq!(out.len(), 2);
        assert!(out[1].to - out[0].to >= s(0.25));
        assert!(out.iter().any(|c| c.to == s(3.0)));
    }

    #[test]
    fn bounds_and_no_beats() {
        let g = grid120(10.0);
        // The beat is out of the cut's bounds (the shot would get too short).
        let out = snap_cuts(&[Cut { at: s(1.1), lo: s(1.05), hi: s(2.0) }], &g, &SnapOptions::default());
        assert!(out.is_empty());
        assert!(snap_cuts(&[Cut { at: s(1.1), lo: s(0.0), hi: s(2.0) }], &BeatGrid::default(), &SnapOptions::default()).is_empty());
        assert!(snap_cuts(&[], &g, &SnapOptions::default()).is_empty());
    }

    #[test]
    fn montage_cuts_every_bar() {
        let g = grid120(60.0);
        let clips: Vec<MontageClip> = (0..5).map(|i| MontageClip { media: MediaId(i), source: r(0.0, 10.0), anchor: None }).collect();
        let opts = MontageOptions { end: Some(s(16.0)), energy_aware: false, ..Default::default() };
        let p = assemble_montage(&clips, &g, None, &opts);
        assert_eq!(p.shots.len(), 8);
        for (i, sh) in p.shots.iter().enumerate() {
            assert_eq!(sh.at, s(2.0 * i as f64));
            assert_eq!(sh.source.duration(), s(2.0));
        }
        assert_eq!(p.duration, s(16.0));
        // Clips go round in order, then come back for their next unused part.
        assert_eq!(p.from_clip, vec![0, 1, 2, 3, 4, 0, 1, 2]);
        assert_eq!(p.shots[5].source.start, s(2.0));
    }

    #[test]
    fn montage_energy_changes_shot_length() {
        let g = grid120(40.0);
        // Calm for 16 s, loud after.
        let e = Envelope::from_fn(r(0.0, 40.0), Time::from_millis(100), |t| if t < s(16.0) { -30.0 } else { -6.0 });
        let clips: Vec<MontageClip> = (0..20).map(|i| MontageClip { media: MediaId(i), source: r(0.0, 30.0), anchor: None }).collect();
        let opts = MontageOptions { end: Some(s(32.0)), ..Default::default() };
        let p = assemble_montage(&clips, &g, Some(&e), &opts);
        let calm: Vec<Time> = p.shots.iter().filter(|x| x.at < s(16.0)).map(|x| x.source.duration()).collect();
        let loud: Vec<Time> = p.shots.iter().filter(|x| x.at >= s(16.0)).map(|x| x.source.duration()).collect();
        assert!(calm.iter().all(|d| *d >= s(4.0)), "{calm:?}");
        assert!(loud.iter().all(|d| *d <= s(1.0)), "{loud:?}");
        assert_eq!(p.duration, s(32.0));
        // Shots are back to back.
        for w in p.shots.windows(2) {
            assert_eq!(w[0].at + w[0].source.duration(), w[1].at);
        }
    }

    #[test]
    fn montage_short_clips_and_anchors() {
        let g = grid120(30.0);
        let clips = [
            MontageClip { media: MediaId(1), source: r(5.0, 6.2), anchor: None },   // fits 1 s only
            MontageClip { media: MediaId(2), source: r(0.0, 0.2), anchor: None },   // too short
            MontageClip { media: MediaId(3), source: r(0.0, 20.0), anchor: Some(s(10.0)) },
        ];
        let opts = MontageOptions { energy_aware: false, reuse_long_clips: false, ..Default::default() };
        let p = assemble_montage(&clips, &g, None, &opts);
        assert_eq!(p.skipped, vec![1]);
        assert_eq!(p.shots.len(), 2);
        assert_eq!(p.shots[0].source, r(5.0, 6.0));
        assert_eq!(p.shots[1].at, s(1.0));
        // The anchored shot keeps the anchor a third of the way in.
        let sh = p.shots[1];
        assert!(sh.source.contains(s(10.0)));
        assert_eq!(sh.source.start, s(10.0) - Time(sh.source.duration().0 / 3));
    }

    #[test]
    fn montage_without_beats() {
        let clips: Vec<MontageClip> = (0..3).map(|i| MontageClip { media: MediaId(i), source: r(0.0, 5.0), anchor: None }).collect();
        let opts = MontageOptions { end: Some(s(7.0)), start: s(1.0), ..Default::default() };
        let p = assemble_montage(&clips, &BeatGrid::default(), None, &opts);
        let lens: Vec<Time> = p.shots.iter().map(|x| x.source.duration()).collect();
        assert_eq!(lens, vec![s(2.0), s(2.0), s(2.0)]);
        assert_eq!(p.shots[0].at, s(1.0));
        assert_eq!(p.duration, s(6.0));
        assert!(assemble_montage(&[], &grid120(10.0), None, &MontageOptions::default()).shots.is_empty());
    }
}
