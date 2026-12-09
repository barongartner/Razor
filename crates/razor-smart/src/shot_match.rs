//! Shot matching: make every camera look like the hero shot.
//!
//! Each shot comes with its color stats (mean and spread of Oklab L, a, b, from
//! `razor_color::frame_stats` on a representative frame) and, when known, a camera key (the
//! media's camera model or the multicam angle). Shots are grouped by camera, then by look
//! inside each camera (leader clustering on a perceptual distance, refined twice against the
//! group means), so a bright exterior and a dim interior from the same camera still get
//! separate corrections. Each group whose look differs from the hero shot by more than
//! `skip_below` gets a `razor.color.match` effect on every shot, mapping the group's mean stats
//! to the hero's. One correction per group keeps shots of the same camera consistent with each
//! other; `per_shot` matches each shot from its own stats instead.
//!
//! The distance scales each difference by about a just-visible step: 0.04 in L, 0.015 in a and
//! b, and log ratios of the spreads. 1.0 is "clearly a different look".

use razor_core::ops::smart::{PlanEffect, SmartEdit, SmartPlan};
use razor_core::{ItemId, Value};
use serde::{Deserialize, Serialize};

/// Registry id of the Match Color effect.
pub const MATCH_EFFECT: &str = "razor.color.match";

/// Mean and standard deviation of Oklab L, a, b.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LookStats {
    pub mean: [f32; 3],
    pub std: [f32; 3],
}

impl LookStats {
    fn mix(items: &[LookStats]) -> LookStats {
        let n = items.len().max(1) as f32;
        let mut m = [0f32; 3];
        let mut s = [0f32; 3];
        for x in items {
            for c in 0..3 {
                m[c] += x.mean[c] / n;
                // Average spreads in log space, so one flat shot doesn't drag the group.
                s[c] += x.std[c].max(1e-4).ln() / n;
            }
        }
        LookStats { mean: m, std: s.map(f32::exp) }
    }
}

/// Perceptual distance between two looks (1.0 = clearly different).
pub fn look_distance(a: &LookStats, b: &LookStats) -> f32 {
    let dl = (a.mean[0] - b.mean[0]) / 0.04;
    let da = (a.mean[1] - b.mean[1]) / 0.015;
    let db = (a.mean[2] - b.mean[2]) / 0.015;
    let r = |c: usize, k: f32| (a.std[c].max(1e-4) / b.std[c].max(1e-4)).ln() / k;
    (dl * dl + da * da + db * db + r(0, 0.25).powi(2) + r(1, 0.35).powi(2) + r(2, 0.35).powi(2)).sqrt()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShotLook {
    pub item: ItemId,
    pub stats: LookStats,
    /// Camera model, multicam angle or any key that says "same camera".
    #[serde(default)]
    pub camera: Option<String>,
}

fn yes() -> bool {
    true
}
fn d_threshold() -> f32 {
    2.5
}
fn d_amount() -> f32 {
    100.0
}
fn d_skip() -> f32 {
    0.5
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchOptions {
    /// The shot everything should look like. None: the most typical shot of the biggest group.
    #[serde(default)]
    pub hero: Option<ItemId>,
    /// Looks closer than this join one group.
    #[serde(default = "d_threshold")]
    pub threshold: f32,
    /// Group by camera key first.
    #[serde(default = "yes")]
    pub use_camera: bool,
    /// Match each shot from its own stats instead of its group's.
    #[serde(default)]
    pub per_shot: bool,
    /// Effect amount, 0..100.
    #[serde(default = "d_amount")]
    pub amount: f32,
    #[serde(default = "yes")]
    pub match_luma: bool,
    /// Groups (or shots) already this close to the hero are left alone.
    #[serde(default = "d_skip")]
    pub skip_below: f32,
}

impl Default for MatchOptions {
    fn default() -> Self {
        MatchOptions { hero: None, threshold: d_threshold(), use_camera: true, per_shot: false, amount: d_amount(), match_luma: true, skip_below: d_skip() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LookGroup {
    pub shots: Vec<ItemId>,
    pub stats: LookStats,
    #[serde(default)]
    pub camera: Option<String>,
    /// Distance from the group's look to the hero's.
    pub distance: f32,
    /// Whether it gets a correction.
    pub matched: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MatchPlan {
    pub hero: Option<ItemId>,
    pub groups: Vec<LookGroup>,
    /// Index into `groups` of the hero's group.
    pub hero_group: usize,
    pub effects: Vec<PlanEffect>,
}

impl MatchPlan {
    pub fn to_plan(&self) -> SmartPlan {
        let mut p = SmartPlan::new("Match shots");
        if !self.effects.is_empty() {
            p.edits.push(SmartEdit::AddEffects { effects: self.effects.clone() });
        }
        p
    }
}

/// Group shots by camera and look. Returns groups of indices into `shots`, in order of first
/// appearance.
pub fn group_looks(shots: &[ShotLook], threshold: f32, use_camera: bool) -> Vec<Vec<usize>> {
    // Partition by camera key, keeping first-appearance order.
    let mut parts: Vec<(Option<&str>, Vec<usize>)> = Vec::new();
    for (i, s) in shots.iter().enumerate() {
        let key = if use_camera { s.camera.as_deref() } else { None };
        match parts.iter_mut().find(|p| p.0 == key) {
            Some(p) => p.1.push(i),
            None => parts.push((key, vec![i])),
        }
    }
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (_, idx) in parts {
        // Leader clustering.
        let mut cents: Vec<LookStats> = Vec::new();
        let mut members: Vec<Vec<usize>> = Vec::new();
        for &i in &idx {
            let best = cents.iter().enumerate().map(|(g, c)| (g, look_distance(&shots[i].stats, c))).min_by(|a, b| a.1.total_cmp(&b.1));
            match best {
                Some((g, d)) if d < threshold => {
                    members[g].push(i);
                    let v: Vec<LookStats> = members[g].iter().map(|j| shots[*j].stats).collect();
                    cents[g] = LookStats::mix(&v);
                }
                _ => {
                    cents.push(shots[i].stats);
                    members.push(vec![i]);
                }
            }
        }
        // Refine: reassign to the nearest mean, twice.
        for _ in 0..2 {
            let mut next: Vec<Vec<usize>> = vec![Vec::new(); cents.len()];
            for &i in &idx {
                let g = (0..cents.len()).min_by(|a, b| look_distance(&shots[i].stats, &cents[*a]).total_cmp(&look_distance(&shots[i].stats, &cents[*b]))).unwrap();
                next[g].push(i);
            }
            let keep: Vec<usize> = (0..next.len()).filter(|g| !next[*g].is_empty()).collect();
            members = keep.iter().map(|g| next[*g].clone()).collect();
            cents = members.iter().map(|m| LookStats::mix(&m.iter().map(|j| shots[*j].stats).collect::<Vec<_>>())).collect();
        }
        out.extend(members);
    }
    out.sort_by_key(|g| g[0]);
    out
}

fn match_params(src: &LookStats, dst: &LookStats, opts: &MatchOptions) -> Vec<(String, Value)> {
    let names = [("l", 0usize), ("a", 1), ("b", 2)];
    let mut v: Vec<(String, Value)> = Vec::new();
    for (pre, st) in [("src", src), ("ref", dst)] {
        for (n, c) in names {
            v.push((format!("{pre}_{n}"), Value::Float(st.mean[c] as f64)));
        }
        for (n, c) in names {
            v.push((format!("{pre}_{n}_std"), Value::Float(st.std[c].max(1e-4) as f64)));
        }
    }
    v.push(("amount".into(), Value::Float(opts.amount.clamp(0.0, 100.0) as f64)));
    v.push(("match_luma".into(), Value::Bool(opts.match_luma)));
    v
}

/// Group the shots and plan Match Color effects toward the hero.
pub fn plan_shot_match(shots: &[ShotLook], opts: &MatchOptions) -> MatchPlan {
    if shots.is_empty() {
        return MatchPlan::default();
    }
    let groups = group_looks(shots, opts.threshold, opts.use_camera);
    let stats_of = |g: &[usize]| LookStats::mix(&g.iter().map(|i| shots[*i].stats).collect::<Vec<_>>());
    let hero_idx = opts.hero.and_then(|h| shots.iter().position(|s| s.item == h)).unwrap_or_else(|| {
        // Most typical shot of the biggest group (first on ties).
        let big = groups.iter().enumerate().max_by(|a, b| a.1.len().cmp(&b.1.len()).then(b.0.cmp(&a.0))).map(|x| x.1).unwrap();
        let c = stats_of(big);
        *big.iter().min_by(|a, b| look_distance(&shots[**a].stats, &c).total_cmp(&look_distance(&shots[**b].stats, &c)).then(a.cmp(b))).unwrap()
    });
    let hero = shots[hero_idx].stats;
    let hero_group = groups.iter().position(|g| g.contains(&hero_idx)).unwrap_or(0);
    let mut out = MatchPlan { hero: Some(shots[hero_idx].item), hero_group, ..Default::default() };
    for (gi, g) in groups.iter().enumerate() {
        let st = stats_of(g);
        let dist = look_distance(&st, &hero);
        let mut matched = false;
        for &i in g {
            if i == hero_idx {
                continue;
            }
            let src = if opts.per_shot { shots[i].stats } else { st };
            let d = if opts.per_shot { look_distance(&src, &hero) } else { dist };
            if d < opts.skip_below || (!opts.per_shot && gi == hero_group) {
                continue;
            }
            matched = true;
            out.effects.push(PlanEffect { item: shots[i].item, kind: MATCH_EFFECT.into(), params: match_params(&src, &hero, opts), replace: true });
        }
        out.groups.push(LookGroup { shots: g.iter().map(|i| shots[*i].item).collect(), stats: st, camera: shots[g[0]].camera.clone(), distance: dist, matched });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn look(l: f32, a: f32, b: f32, ls: f32) -> LookStats {
        LookStats { mean: [l, a, b], std: [ls, 0.04, 0.04] }
    }
    fn shot(i: u64, st: LookStats, cam: Option<&str>) -> ShotLook {
        ShotLook { item: ItemId(i), stats: st, camera: cam.map(String::from) }
    }

    /// Two cameras: A neutral, B warm and darker. A little per-shot jitter.
    fn two_cams() -> Vec<ShotLook> {
        (0..12)
            .map(|i| {
                let j = (i as f32 * 0.37).sin() * 0.008;
                if i % 3 == 2 { shot(i, look(0.52 + j, 0.012 + j * 0.3, 0.045, 0.17), Some("B")) } else { shot(i, look(0.62 + j, 0.0, 0.005 + j * 0.3, 0.2), Some("A")) }
            })
            .collect()
    }

    #[test]
    fn distance_is_symmetric_and_scaled() {
        let a = look(0.6, 0.0, 0.0, 0.2);
        assert_eq!(look_distance(&a, &a), 0.0);
        let b = look(0.64, 0.0, 0.0, 0.2);
        assert!((look_distance(&a, &b) - 1.0).abs() < 1e-4);
        let c = look(0.6, 0.015, 0.0, 0.2);
        assert!((look_distance(&a, &c) - look_distance(&c, &a)).abs() < 1e-6);
        assert!((look_distance(&a, &c) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn groups_by_camera_then_matches_to_hero() {
        let shots = two_cams();
        let p = plan_shot_match(&shots, &MatchOptions { hero: Some(ItemId(0)), ..Default::default() });
        assert_eq!(p.groups.len(), 2, "{:#?}", p.groups);
        assert_eq!(p.groups[p.hero_group].camera.as_deref(), Some("A"));
        let b: Vec<ItemId> = shots.iter().filter(|s| s.camera.as_deref() == Some("B")).map(|s| s.item).collect();
        let got: Vec<ItemId> = p.effects.iter().map(|e| e.item).collect();
        assert_eq!(got, b);
        // Every B shot gets the same correction toward shot 0.
        let e = &p.effects[0];
        assert!(p.effects.iter().all(|x| x.params == e.params && x.kind == MATCH_EFFECT && x.replace));
        let get = |n: &str| e.params.iter().find(|p| p.0 == n).and_then(|p| p.1.as_f64()).unwrap() as f32;
        assert!((get("ref_l") - shots[0].stats.mean[0]).abs() < 1e-6);
        assert!((get("src_b") - 0.045).abs() < 1e-3);
        assert_eq!(p.to_plan().edits.len(), 1);
    }

    #[test]
    fn looks_split_without_camera_keys() {
        let mut shots = two_cams();
        for s in &mut shots {
            s.camera = None;
        }
        // A third look: same camera but a night exterior.
        shots.push(shot(50, look(0.25, -0.01, -0.03, 0.08), None));
        shots.push(shot(51, look(0.26, -0.01, -0.03, 0.08), None));
        let g = group_looks(&shots, 2.5, true);
        assert_eq!(g.len(), 3, "{g:?}");
        // Auto hero: the biggest group (camera A's 8 shots).
        let p = plan_shot_match(&shots, &MatchOptions::default());
        let hero = p.hero.unwrap();
        assert!(hero.0 % 3 != 2 && hero.0 < 12, "{hero:?}");
        assert_eq!(p.effects.len(), 6);
    }

    #[test]
    fn camera_key_keeps_similar_looks_apart_and_close_groups_skip() {
        // Two cameras with nearly the same look: grouped apart by key, but too close to need a fix.
        let shots = vec![shot(1, look(0.6, 0.0, 0.0, 0.2), Some("A")), shot(2, look(0.605, 0.001, 0.0, 0.2), Some("B"))];
        let p = plan_shot_match(&shots, &MatchOptions { hero: Some(ItemId(1)), ..Default::default() });
        assert_eq!(p.groups.len(), 2);
        assert!(p.effects.is_empty() && !p.groups[1].matched);
        let p = plan_shot_match(&shots, &MatchOptions { hero: Some(ItemId(1)), use_camera: false, ..Default::default() });
        assert_eq!(p.groups.len(), 1);
    }

    #[test]
    fn per_shot_matches_hero_group_too() {
        let shots = vec![
            shot(1, look(0.6, 0.0, 0.0, 0.2), Some("A")),
            shot(2, look(0.65, 0.0, 0.0, 0.2), Some("A")),
            shot(3, look(0.6, 0.0, 0.0, 0.2), Some("A")),
        ];
        let p = plan_shot_match(&shots, &MatchOptions { hero: Some(ItemId(1)), per_shot: true, amount: 140.0, ..Default::default() });
        // Shot 2 is 1.25 away: fixed from its own stats. Shot 3 is identical: left alone.
        assert_eq!(p.effects.len(), 1);
        assert_eq!(p.effects[0].item, ItemId(2));
        let amt = p.effects[0].params.iter().find(|x| x.0 == "amount").unwrap().1.as_f64().unwrap();
        assert_eq!(amt, 100.0);
        assert!(plan_shot_match(&[], &MatchOptions::default()).effects.is_empty());
    }

    #[test]
    fn many_shots_are_fast() {
        let shots: Vec<ShotLook> = (0..2000)
            .map(|i| {
                let k = (i % 5) as f32;
                let j = ((i as f32) * 0.71).sin() * 0.01;
                shot(i, look(0.3 + k * 0.1 + j, 0.02 * k - 0.04, 0.01 * k, 0.1 + 0.02 * k), Some(["A", "B", "C"][i as usize % 3]))
            })
            .collect();
        let t0 = std::time::Instant::now();
        let p = plan_shot_match(&shots, &MatchOptions::default());
        let took = t0.elapsed();
        eprintln!("shot match, 2000 shots: {took:?}, {} groups", p.groups.len());
        assert!(p.groups.len() >= 3);
        assert!(took.as_secs_f64() < 0.5, "{took:?}");
    }
}
