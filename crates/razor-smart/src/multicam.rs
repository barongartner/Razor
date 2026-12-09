//! Multicam SmartSwitch: pick the angle from who's talking.
//!
//! Each speaker angle comes with the loudness of its own mic (multicam time, dB). Every mic
//! also hears the others (crosstalk), so levels are compared, not just thresholded: each mic
//! is measured against its own speaking level (its 98th percentile), and a speaker owns a
//! moment only when their mic is clearly the hottest. Then:
//! - blips shorter than `min_talk` ("yeah", "mm-hm") don't take the shot but are remembered
//!   as reaction cues,
//! - pauses shorter than `hold_silence` stay on the current speaker,
//! - long silence and people talking over each other go to the wide shot,
//! - no shot is shorter than `min_shot` (short ones fold into the shot before),
//! - long holds on one speaker get reaction shots of the listener: first where the listener
//!   actually made a sound, then spread evenly (each nudged to where the speaker pauses or the
//!   listener reacts) so holds stay near `reaction_after` (never past a third over it),
//! - optionally the edit opens on the wide shot.

use crate::signal::{Envelope, moving_average, percentiles};
use razor_core::ops::smart::{AngleSwitch, SmartEdit, SmartPlan};
use razor_core::{ItemId, Time, TimeRange};
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AngleRole {
    /// Close-up of the person this angle's mic belongs to.
    Speaker,
    /// Wide shot: silence, crosstalk, openings, cutaways.
    Wide,
    /// Anything else (B-cam, detail). Used as a cutaway when there's no wide.
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AngleTrack {
    /// Index into the multicam's angles.
    pub angle: u32,
    pub role: AngleRole,
    /// Loudness of this angle's own mic, dB, multicam time. Speaker angles need one; it's
    /// ignored on the others. The mic should catch its person talking at least 2% of the time.
    #[serde(default)]
    pub activity: Option<Envelope>,
}

fn d_hop() -> Time {
    Time::from_millis(100)
}
fn d_min_shot() -> Time {
    Time::from_secs(2.0)
}
fn d_drop() -> f32 {
    15.0
}
fn d_dom() -> f32 {
    6.0
}
fn d_min_talk() -> Time {
    Time::from_millis(600)
}
fn d_hold() -> Time {
    Time::from_millis(1500)
}
fn yes() -> bool {
    true
}
fn d_react_after() -> Time {
    Time::from_secs(8.0)
}
fn d_react_len() -> Time {
    Time::from_millis(1500)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SwitchOptions {
    /// Multicam time to cover. None = what the mics cover.
    #[serde(default)]
    pub range: Option<TimeRange>,
    /// Analysis step.
    #[serde(default = "d_hop")]
    pub hop: Time,
    #[serde(default = "d_min_shot")]
    pub min_shot: Time,
    /// A mic this many dB under its own speaking level counts as nobody talking into it.
    #[serde(default = "d_drop")]
    pub speech_drop_db: f32,
    /// The hottest mic must beat every other talking mic by this much, or it's crosstalk.
    #[serde(default = "d_dom")]
    pub dominance_db: f32,
    #[serde(default = "d_min_talk")]
    pub min_talk: Time,
    #[serde(default = "d_hold")]
    pub hold_silence: Time,
    #[serde(default = "yes")]
    pub wide_on_silence: bool,
    #[serde(default = "yes")]
    pub wide_on_overlap: bool,
    /// Open on the wide shot for `min_shot`.
    #[serde(default = "yes")]
    pub start_wide: bool,
    #[serde(default = "yes")]
    pub reactions: bool,
    /// Longest hold on one speaker before a reaction shot.
    #[serde(default = "d_react_after")]
    pub reaction_after: Time,
    #[serde(default = "d_react_len")]
    pub reaction_len: Time,
}

impl Default for SwitchOptions {
    fn default() -> Self {
        SwitchOptions {
            range: None,
            hop: d_hop(),
            min_shot: d_min_shot(),
            speech_drop_db: d_drop(),
            dominance_db: d_dom(),
            min_talk: d_min_talk(),
            hold_silence: d_hold(),
            wide_on_silence: true,
            wide_on_overlap: true,
            start_wide: true,
            reactions: true,
            reaction_after: d_react_after(),
            reaction_len: d_react_len(),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchReason {
    Speaker,
    Silence,
    Overlap,
    Reaction,
    Opening,
}

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SwitchShot {
    /// Multicam time.
    pub range: TimeRange,
    pub angle: u32,
    pub reason: SwitchReason,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SwitchPlan {
    pub shots: Vec<SwitchShot>,
    pub switches: Vec<AngleSwitch>,
}

impl SwitchPlan {
    /// Cut the multicam `item` to these angles.
    pub fn to_plan(&self, item: ItemId) -> SmartPlan {
        SmartPlan::new("SmartSwitch").with(SmartEdit::SwitchAngles { item, switches: self.switches.clone() })
    }

    /// Angle on screen at multicam time `t`.
    pub fn angle_at(&self, t: Time) -> Option<u32> {
        self.shots.iter().find(|s| s.range.contains(t)).map(|s| s.angle)
    }

    fn from_shots(shots: Vec<SwitchShot>) -> SwitchPlan {
        let mut switches: Vec<AngleSwitch> = Vec::new();
        for s in &shots {
            if switches.last().map(|l| l.angle) != Some(s.angle) {
                switches.push(AngleSwitch { at: s.range.start, angle: s.angle });
            }
        }
        SwitchPlan { shots, switches }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum Lab {
    Silence,
    Overlap,
    Spk(usize),
}

#[derive(Copy, Clone, Debug)]
struct Cue {
    t: Time,
    angle: u32,
}

/// Choose angles. Deterministic; an hour of four mics at 100 ms takes milliseconds.
pub fn smart_switch(angles: &[AngleTrack], opts: &SwitchOptions) -> SwitchPlan {
    let speakers: Vec<(u32, &Envelope)> = angles
        .iter()
        .filter(|a| a.role == AngleRole::Speaker)
        .filter_map(|a| a.activity.as_ref().filter(|e| !e.is_empty()).map(|e| (a.angle, e)))
        .collect();
    let wide = angles.iter().find(|a| a.role == AngleRole::Wide).map(|a| a.angle);
    let other = angles.iter().find(|a| a.role == AngleRole::Other).map(|a| a.angle);
    let range = opts.range.unwrap_or_else(|| {
        let s = speakers.iter().map(|(_, e)| e.start).min().unwrap_or(Time::ZERO);
        let e = speakers.iter().map(|(_, e)| e.end()).max().unwrap_or(Time::ZERO);
        TimeRange::new(s, e)
    });
    if range.is_empty() || angles.is_empty() {
        return SwitchPlan::default();
    }
    let fallback = wide.or(other).unwrap_or(angles[0].angle);
    if speakers.is_empty() {
        return SwitchPlan::from_shots(vec![SwitchShot { range, angle: fallback, reason: SwitchReason::Silence }]);
    }
    let hop = opts.hop.max(Time::from_millis(10));
    let n = (range.duration().0 + hop.0 - 1) / hop.0;
    let n = n.max(1) as usize;
    let t_of = |i: usize| (range.start + Time(hop.0 * i as i64)).min(range.end);
    let smooth = ((Time::from_millis(300).0 / hop.0).max(1)) as usize;

    // Level of each mic relative to its own speaking level (0 dB = talking, below = not). A
    // mic with almost no range is either talking the whole time or never: loud means talking,
    // quiet (under -45 dB) means it only ever heard the room.
    let rel: Vec<Vec<f32>> = speakers
        .iter()
        .map(|(_, e)| {
            let v: Vec<f32> = (0..n).map(|i| e.mean(TimeRange::at(t_of(i), hop))).collect();
            let v = moving_average(&v, smooth);
            let pc = percentiles(&v, &[98.0, 10.0]);
            let (top, floor) = (pc[0], pc[1]);
            if top - floor < 6.0 && top < -45.0 {
                return vec![-100.0; v.len()];
            }
            v.iter().map(|x| x - top).collect()
        })
        .collect();

    let mut labs = Vec::with_capacity(n);
    for i in 0..n {
        let mut best = 0;
        for k in 1..rel.len() {
            if rel[k][i] > rel[best][i] {
                best = k;
            }
        }
        let top = rel[best][i];
        let second = (0..rel.len()).filter(|k| *k != best).map(|k| rel[k][i]).fold(f32::NEG_INFINITY, f32::max);
        labs.push(if top < -opts.speech_drop_db {
            Lab::Silence
        } else if second >= -opts.speech_drop_db && top - second < opts.dominance_db {
            Lab::Overlap
        } else {
            Lab::Spk(best)
        });
    }

    // Runs of equal labels, in frame indices.
    let mut runs: Vec<(Lab, usize, usize)> = Vec::new();
    for (i, l) in labs.iter().enumerate() {
        match runs.last_mut() {
            Some(r) if r.0 == *l => r.2 = i + 1,
            _ => runs.push((*l, i, i + 1)),
        }
    }
    let dur_of = |r: &(Lab, usize, usize)| Time(hop.0 * (r.2 - r.1) as i64);
    let mut cues: Vec<Cue> = Vec::new();
    // Blips (short talk or short crosstalk) take the label around them.
    let absorb = |runs: Vec<(Lab, usize, usize)>, short: &dyn Fn(&(Lab, usize, usize)) -> bool, cues: &mut Vec<Cue>| {
        let mut out: Vec<(Lab, usize, usize)> = Vec::new();
        let mut carry: Option<usize> = None;
        for mut r in runs {
            if let Some(c) = carry.take() {
                r.1 = c;
            }
            if short(&r) {
                if let Lab::Spk(k) = r.0 {
                    cues.push(Cue { t: t_of(r.1), angle: speakers[k].0 });
                }
                match out.last_mut() {
                    Some(last) => last.2 = r.2,
                    None => carry = Some(r.1),
                }
                continue;
            }
            match out.last_mut() {
                Some(last) if last.0 == r.0 => last.2 = r.2,
                _ => out.push(r),
            }
        }
        if let Some(c) = carry {
            out.push((Lab::Silence, c, n));
        }
        out
    };
    let runs = absorb(runs, &|r: &(Lab, usize, usize)| !matches!(r.0, Lab::Silence) && dur_of(r) < opts.min_talk, &mut cues);
    let runs = absorb(runs, &|r: &(Lab, usize, usize)| r.0 == Lab::Silence && dur_of(r) < opts.hold_silence, &mut cues);

    // What each run wants on screen. Holds take the angle before (or after, at the start).
    let mut want: Vec<(Option<u32>, SwitchReason)> = runs
        .iter()
        .map(|r| match r.0 {
            Lab::Spk(k) => (Some(speakers[k].0), SwitchReason::Speaker),
            Lab::Overlap => (wide.filter(|_| opts.wide_on_overlap), SwitchReason::Overlap),
            Lab::Silence => (wide.filter(|_| opts.wide_on_silence), SwitchReason::Silence),
        })
        .collect();
    for i in 1..want.len() {
        if want[i].0.is_none() {
            want[i].0 = want[i - 1].0;
        }
    }
    for i in (0..want.len().saturating_sub(1)).rev() {
        if want[i].0.is_none() {
            want[i].0 = want[i + 1].0;
        }
    }
    let mut shots: Vec<SwitchShot> = Vec::new();
    for (r, (a, why)) in runs.iter().zip(&want) {
        let a = a.unwrap_or(fallback);
        let tr = TimeRange::new(t_of(r.1), t_of(r.2));
        match shots.last_mut() {
            Some(l) if l.angle == a => {
                l.range.end = tr.end;
                if *why == SwitchReason::Speaker {
                    l.reason = SwitchReason::Speaker;
                }
            }
            _ => shots.push(SwitchShot { range: tr, angle: a, reason: *why }),
        }
    }
    if let Some(l) = shots.last_mut() {
        l.range.end = range.end;
    }

    // Minimum shot length: short shots fold into the one before (their speaker becomes a
    // reaction cue), a short first shot into the one after.
    let mut out: Vec<SwitchShot> = Vec::new();
    let mut carry: Option<Time> = None;
    for mut sh in shots {
        if let Some(c) = carry.take() {
            sh.range.start = c;
        }
        if sh.range.duration() < opts.min_shot {
            if sh.reason == SwitchReason::Speaker {
                cues.push(Cue { t: sh.range.start, angle: sh.angle });
            }
            match out.last_mut() {
                Some(l) => l.range.end = sh.range.end,
                None => carry = Some(sh.range.start),
            }
            continue;
        }
        match out.last_mut() {
            Some(l) if l.angle == sh.angle => l.range.end = sh.range.end,
            _ => out.push(sh),
        }
    }
    if let Some(c) = carry {
        out.push(SwitchShot { range: TimeRange::new(c, range.end), angle: fallback, reason: SwitchReason::Silence });
    }
    let mut shots = out;

    // Open wide.
    if let (true, Some(w)) = (opts.start_wide, wide) {
        if let Some(first) = shots.first().copied() {
            if first.angle != w {
                if first.range.duration() >= opts.min_shot + opts.min_shot {
                    shots[0].range.start = first.range.start + opts.min_shot;
                    shots.insert(0, SwitchShot { range: TimeRange::at(first.range.start, opts.min_shot), angle: w, reason: SwitchReason::Opening });
                } else {
                    shots[0].angle = w;
                    shots[0].reason = SwitchReason::Opening;
                    if shots.len() > 1 && shots[1].angle == w {
                        let end = shots[1].range.end;
                        shots[0].range.end = end;
                        shots.remove(1);
                    }
                }
            }
        }
    }

    if opts.reactions {
        cues.sort_by_key(|c| c.t);
        shots = add_reactions(shots, &cues, &speakers, &rel, wide.or(other), range, hop, opts);
    }
    SwitchPlan::from_shots(shots)
}

#[allow(clippy::too_many_arguments)]
fn add_reactions(
    shots: Vec<SwitchShot>,
    cues: &[Cue],
    speakers: &[(u32, &Envelope)],
    rel: &[Vec<f32>],
    cutaway: Option<u32>,
    range: TimeRange,
    hop: Time,
    opts: &SwitchOptions,
) -> Vec<SwitchShot> {
    let rl = opts.reaction_len;
    // A reaction with no length is no reaction (and would leave empty shots behind).
    if rl <= Time::ZERO {
        return shots;
    }
    let ms = opts.min_shot.max(Time::ZERO);
    let idx = |t: Time| (((t - range.start).0 / hop.0).max(0) as usize).min(rel[0].len().saturating_sub(1));
    let spk_index = |a: u32| speakers.iter().position(|s| s.0 == a);
    let mean_rel = |k: usize, r: TimeRange| -> f32 {
        let (a, b) = (idx(r.start), idx(r.end).max(idx(r.start) + 1));
        let v = &rel[k][a..b.min(rel[k].len())];
        if v.is_empty() { f32::NEG_INFINITY } else { v.iter().sum::<f32>() / v.len() as f32 }
    };
    let mut out = Vec::with_capacity(shots.len());
    for (si, sh) in shots.iter().enumerate() {
        let (s, e) = (sh.range.start, sh.range.end);
        if sh.reason != SwitchReason::Speaker || sh.range.duration() < ms + ms + rl {
            out.push(*sh);
            continue;
        }
        let me = spk_index(sh.angle);
        // Who listens: the other mic most active during the shot, then whoever spoke last
        // before it, then the wide (or other) angle as a cutaway.
        let mut listeners: Vec<(f32, usize)> = (0..speakers.len()).filter(|k| Some(*k) != me).map(|k| (mean_rel(k, sh.range), k)).collect();
        listeners.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let prev_spk = shots[..si].iter().rev().find(|p| p.reason == SwitchReason::Speaker && p.angle != sh.angle).map(|p| p.angle);
        let listener: Option<(u32, Option<usize>)> = match listeners.first() {
            Some(&(m, k)) if listeners.len() == 1 || m > listeners[1].0 + 0.5 => Some((speakers[k].0, Some(k))),
            Some(_) => match prev_spk {
                Some(a) => Some((a, spk_index(a))),
                None => listeners.first().map(|&(_, k)| (speakers[k].0, Some(k))),
            },
            None => cutaway.map(|a| (a, None)),
        };
        let Some((l_angle, l_idx)) = listener else {
            out.push(*sh);
            continue;
        };

        // Cue reactions first: where a listener actually made a sound.
        let mut placed: Vec<(Time, u32)> = Vec::new();
        let mut free_from = s + ms;
        for c in cues.iter().filter(|c| c.angle != sh.angle && c.t >= s && c.t < e) {
            if c.t >= free_from && c.t + rl <= e - ms {
                placed.push((c.t, c.angle));
                free_from = c.t + rl + ms;
            }
        }
        // Then even ones so no hold runs past reaction_after.
        let mut bounds: Vec<(Time, Time)> = Vec::new();
        let mut g0 = s;
        for &(t, _) in &placed {
            bounds.push((g0, t));
            g0 = t + rl;
        }
        bounds.push((g0, e));
        let mut extra: Vec<(Time, u32)> = Vec::new();
        for (a, b) in bounds {
            let g = b - a;
            // 0 (or less) turns the evenly spaced reactions off; it used to divide by zero.
            if opts.reaction_after <= Time::ZERO {
                continue;
            }
            // Never closer together than a reaction and the shots around it are long, so a
            // tiny value can't ask for millions of them.
            let after = opts.reaction_after.max(rl + ms + ms).max(hop);
            if g <= after {
                continue;
            }
            let k = (g.0 + after.0 - 1) / after.0 - 1;
            let slot = Time(g.0 / (k + 1));
            let mut prev_end = a;
            for j in 1..=k {
                let mid = a + Time(slot.0 * j) - Time(rl.0 / 2);
                let lo = (prev_end + ms).max(mid - Time(slot.0 / 6));
                let hi = (b - ms - rl).min(mid + Time(slot.0 / 6));
                if hi < lo {
                    continue;
                }
                // Best spot near the middle: the listener louder than usual, the speaker
                // quieter (a pause or a reaction).
                let mut best = (f32::NEG_INFINITY, lo);
                let mut t = lo;
                while t <= hi {
                    let w = TimeRange::at(t, rl);
                    let lis = l_idx.map(|k| mean_rel(k, w)).unwrap_or(0.0);
                    let spk = me.map(|k| mean_rel(k, w)).unwrap_or(0.0);
                    let score = lis - spk - 0.01 * ((t - mid).abs().0 as f32 / hop.0 as f32);
                    if score > best.0 + 1e-6 {
                        best = (score, t);
                    }
                    t += hop;
                }
                extra.push((best.1, l_angle));
                prev_end = best.1 + rl;
            }
        }
        placed.extend(extra);
        placed.sort_by_key(|p| p.0);
        let mut cur = s;
        for (t, a) in placed {
            if t > cur {
                out.push(SwitchShot { range: TimeRange::new(cur, t), angle: sh.angle, reason: SwitchReason::Speaker });
            }
            out.push(SwitchShot { range: TimeRange::at(t, rl), angle: a, reason: SwitchReason::Reaction });
            cur = t + rl;
        }
        if cur < e {
            out.push(SwitchShot { range: TimeRange::new(cur, e), angle: sh.angle, reason: SwitchReason::Speaker });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranges::tests::{r, s};

    /// Mic levels for a scripted conversation: the talker's own mic at -20 dB, everyone
    /// else's mic hearing them at -32 dB (crosstalk), -60 dB when nobody talks, with a little
    /// deterministic wobble.
    fn mics(script: &[(f64, f64, &[usize])], people: usize, len: f64) -> Vec<Envelope> {
        (0..people)
            .map(|p| {
                Envelope::from_fn(r(0.0, len), Time::from_millis(50), |t| {
                    let x = t.secs();
                    let i = script.partition_point(|(a, _, _)| *a <= x);
                    let talkers: &[usize] = if i > 0 && x < script[i - 1].1 { script[i - 1].2 } else { &[] };
                    let base = if talkers.contains(&p) {
                        -20.0
                    } else if !talkers.is_empty() {
                        -32.0
                    } else {
                        -60.0
                    };
                    base + ((x * 7.3 + p as f64).sin() as f32)
                })
            })
            .collect()
    }

    fn panel(script: &[(f64, f64, &[usize])], len: f64) -> Vec<AngleTrack> {
        let m = mics(script, 3, len);
        let mut v: Vec<AngleTrack> = m.into_iter().enumerate().map(|(i, e)| AngleTrack { angle: i as u32, role: AngleRole::Speaker, activity: Some(e) }).collect();
        v.push(AngleTrack { angle: 3, role: AngleRole::Wide, activity: None });
        v
    }

    const A: usize = 0;
    const B: usize = 1;
    const C: usize = 2;

    #[test]
    fn four_angles_with_crosstalk() {
        let script: &[(f64, f64, &[usize])] = &[
            (0.0, 9.0, &[A]),
            (9.0, 13.0, &[]),
            (13.0, 20.0, &[B]),
            (20.0, 20.4, &[A]), // "yeah"
            (20.4, 30.0, &[B]),
            (30.0, 34.0, &[A, C]), // talking over each other
            (34.0, 50.0, &[C]),
            (50.0, 51.0, &[A]), // a one-second line
            (51.0, 60.0, &[C]),
        ];
        let p = smart_switch(&panel(script, 60.0), &SwitchOptions::default());
        let at = |t: f64| p.angle_at(s(t)).unwrap();
        assert_eq!(at(1.0), 3, "opens wide");
        assert_eq!(at(5.0), 0);
        assert_eq!(at(11.5), 3, "silence goes wide");
        assert_eq!(at(16.0), 1);
        assert_eq!(at(20.5), 0, "reaction on the yeah");
        assert_eq!(at(23.0), 1);
        assert_eq!(at(32.0), 3, "overlap goes wide");
        assert_eq!(at(38.0), 2);
        assert_eq!(at(50.5), 0, "short line becomes a reaction");
        assert_eq!(at(53.0), 2);
        // Every hold on a speaker is at least min_shot and at most a third over reaction_after
        // (plus a hop of slack); reactions are reaction_len.
        for sh in &p.shots {
            match sh.reason {
                SwitchReason::Reaction => assert_eq!(sh.range.duration(), s(1.5)),
                SwitchReason::Speaker => {
                    assert!(sh.range.duration() >= s(2.0), "{sh:?}");
                    assert!(sh.range.duration() <= s(10.8), "{sh:?}");
                }
                _ => assert!(sh.range.duration() >= s(2.0), "{sh:?}"),
            }
        }
        // Shots tile the range.
        assert_eq!(p.shots[0].range.start, Time::ZERO);
        assert_eq!(p.shots.last().unwrap().range.end, s(60.0));
        for w in p.shots.windows(2) {
            assert_eq!(w[0].range.end, w[1].range.start);
        }
        // Switches only where the angle changes.
        for w in p.switches.windows(2) {
            assert_ne!(w[0].angle, w[1].angle);
        }
    }

    #[test]
    fn monologue_gets_cutaways_to_the_wide() {
        let m = mics(&[(0.0, 40.0, &[A])], 1, 40.0);
        let angles = vec![
            AngleTrack { angle: 0, role: AngleRole::Speaker, activity: Some(m[0].clone()) },
            AngleTrack { angle: 1, role: AngleRole::Wide, activity: None },
        ];
        let p = smart_switch(&angles, &SwitchOptions { start_wide: false, ..Default::default() });
        let reactions: Vec<&SwitchShot> = p.shots.iter().filter(|x| x.reason == SwitchReason::Reaction).collect();
        assert!(reactions.len() >= 4, "{:?}", p.shots);
        assert!(reactions.iter().all(|x| x.angle == 1));
        assert!(p.shots.iter().filter(|x| x.reason == SwitchReason::Speaker).all(|x| x.range.duration() <= s(10.8)));
    }

    #[test]
    fn no_wide_holds_through_silence_and_overlap() {
        let script: &[(f64, f64, &[usize])] = &[(0.0, 6.0, &[A]), (6.0, 12.0, &[]), (12.0, 16.0, &[A, B]), (16.0, 24.0, &[B])];
        let m = mics(script, 2, 24.0);
        let angles: Vec<AngleTrack> = m.into_iter().enumerate().map(|(i, e)| AngleTrack { angle: i as u32, role: AngleRole::Speaker, activity: Some(e) }).collect();
        let p = smart_switch(&angles, &SwitchOptions { reactions: false, ..Default::default() });
        assert_eq!(p.angle_at(s(9.0)), Some(0), "silence holds on A");
        assert_eq!(p.angle_at(s(14.0)), Some(0), "overlap holds on A");
        assert_eq!(p.angle_at(s(20.0)), Some(1));
        assert_eq!(p.switches.len(), 2);
    }

    #[test]
    fn edge_cases() {
        assert_eq!(smart_switch(&[], &SwitchOptions::default()), SwitchPlan::default());
        // Only a wide angle: one shot.
        let only_wide = [AngleTrack { angle: 2, role: AngleRole::Wide, activity: None }];
        let p = smart_switch(&only_wide, &SwitchOptions { range: Some(r(0.0, 30.0)), ..Default::default() });
        assert_eq!(p.switches, vec![AngleSwitch { at: Time::ZERO, angle: 2 }]);
        // Everyone silent: wide the whole way.
        let p = smart_switch(&panel(&[], 20.0), &SwitchOptions::default());
        assert_eq!(p.switches, vec![AngleSwitch { at: Time::ZERO, angle: 3 }]);
        // Shorter than one shot.
        let p = smart_switch(&panel(&[(0.0, 1.0, &[A])], 1.0), &SwitchOptions::default());
        assert_eq!(p.shots.len(), 1);
        assert_eq!(p.shots[0].range, r(0.0, 1.0));
    }

    #[test]
    fn an_hour_of_four_mics_is_fast() {
        let mut script: Vec<(f64, f64, &[usize])> = Vec::new();
        let who: [&[usize]; 4] = [&[A], &[B], &[C], &[A, B]];
        let mut t = 0.0;
        let mut i = 0;
        while t < 3600.0 {
            let len = 3.0 + (i * 7 % 11) as f64;
            script.push((t, t + len, who[i % 4]));
            t += len + 0.5;
            i += 1;
        }
        let angles = panel(&script, 3600.0);
        let t0 = std::time::Instant::now();
        let p = smart_switch(&angles, &SwitchOptions::default());
        let took = t0.elapsed();
        eprintln!("multicam, one hour: {took:?}");
        assert!(p.shots.len() > 200);
        assert!(took.as_secs_f64() < 3.0, "{took:?}");
    }
}
