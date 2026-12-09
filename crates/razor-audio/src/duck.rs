//! Auto-ducking: music drops under talking. Pure functions: given where the dialogue is and
//! which music items to duck, return volume keyframes for `razor.volume`'s `level`. The caller
//! applies them with `Project::apply_volume_keys` inside a History transaction.
//!
//! Also `detect_activity`, a simple speech/activity detector over rendered samples, for when
//! there's no transcript to take the dialogue regions from.

use razor_core::{ItemId, Time, TimeRange};

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DuckParams {
    /// How far the music drops under dialogue, in dB (negative). -12 is typical; -18 for
    /// busy music under quiet speech.
    pub amount_db: f64,
    /// How long the music takes to drop. The drop finishes as the talking starts.
    pub fade_down: Time,
    /// How long it takes to come back after the talking stops.
    pub fade_up: Time,
    /// Pauses shorter than this stay ducked instead of bobbing up and down.
    pub min_gap: Time,
}

impl Default for DuckParams {
    fn default() -> Self {
        DuckParams { amount_db: -12.0, fade_down: Time::from_millis(250), fade_up: Time::from_millis(600), min_gap: Time::from_millis(1200) }
    }
}

/// A music item to duck: where it sits on the timeline and its current (static) level.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DuckTarget {
    pub item: ItemId,
    pub start: Time,
    pub duration: Time,
    /// The item's `razor.volume` level now, dB. Keys go between this and this + amount.
    pub base_db: f64,
}

/// Keyframes for one item, in item-local time, linear interpolation, dB.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemDuck {
    pub item: ItemId,
    pub keys: Vec<(Time, f64)>,
    /// The item-local span the keys cover; existing keys inside it should be replaced.
    pub span: TimeRange,
}

/// Merge dialogue regions that overlap or sit closer than `gap`.
pub fn merge_regions(regions: &[TimeRange], gap: Time) -> Vec<TimeRange> {
    let mut r: Vec<TimeRange> = regions.iter().copied().filter(|r| !r.is_empty()).collect();
    r.sort_by_key(|r| r.start);
    let mut out: Vec<TimeRange> = Vec::with_capacity(r.len());
    for x in r {
        match out.last_mut() {
            Some(last) if x.start - last.end < gap => last.end = last.end.max(x.end),
            _ => out.push(x),
        }
    }
    out
}

/// Duck envelope as timeline points (time, offset dB), piecewise linear, starting and ending
/// at 0 dB.
pub fn duck_envelope(dialogue: &[TimeRange], p: &DuckParams) -> Vec<(Time, f64)> {
    // Ramps that would collide get merged too, so the envelope never zigzags.
    let gap = p.min_gap.max(p.fade_down + p.fade_up);
    let mut env = Vec::new();
    for r in merge_regions(dialogue, gap) {
        env.push((r.start - p.fade_down, 0.0));
        env.push((r.start, p.amount_db));
        env.push((r.end, p.amount_db));
        env.push((r.end + p.fade_up, 0.0));
    }
    env
}

fn env_at(env: &[(Time, f64)], t: Time) -> f64 {
    if env.is_empty() || t <= env[0].0 || t >= env[env.len() - 1].0 {
        return 0.0;
    }
    let i = env.partition_point(|k| k.0 <= t) - 1;
    let (a, b) = (env[i], env[i + 1]);
    let span = (b.0 - a.0).0.max(1) as f64;
    a.1 + (b.1 - a.1) * ((t - a.0).0 as f64 / span)
}

/// Volume keyframes that duck each music item under the dialogue. Items no dialogue touches
/// are left out.
pub fn auto_duck(dialogue: &[TimeRange], music: &[DuckTarget], p: &DuckParams) -> Vec<ItemDuck> {
    let env = duck_envelope(dialogue, p);
    let mut out = Vec::new();
    for m in music {
        let (s, e) = (m.start, m.start + m.duration);
        let inside: Vec<(Time, f64)> = env.iter().copied().filter(|k| k.0 > s && k.0 < e).collect();
        let (vs, ve) = (env_at(&env, s), env_at(&env, e));
        if inside.is_empty() && vs == 0.0 && ve == 0.0 {
            continue;
        }
        let mut keys = Vec::with_capacity(inside.len() + 2);
        // Pin the boundaries when a ramp or a duck crosses them.
        if vs != 0.0 || inside.first().map(|k| k.1 != 0.0).unwrap_or(false) {
            keys.push((Time::ZERO, m.base_db + vs));
        }
        for (t, v) in inside {
            keys.push((t - s, m.base_db + v));
        }
        if ve != 0.0 {
            keys.push((m.duration, m.base_db + ve));
        }
        // Drop redundant middle points on flat stretches (keeps the keyframe lane readable).
        let mut slim: Vec<(Time, f64)> = Vec::with_capacity(keys.len());
        for k in keys {
            if slim.len() >= 2 {
                let n = slim.len();
                if slim[n - 1].1 == k.1 && slim[n - 2].1 == k.1 {
                    slim[n - 1] = k;
                    continue;
                }
            }
            slim.push(k);
        }
        let span = TimeRange::new(slim.first().map(|k| k.0).unwrap_or(Time::ZERO), slim.last().map(|k| k.0).unwrap_or(Time::ZERO));
        out.push(ItemDuck { item: m.item, keys: slim, span });
    }
    out
}

/// Regions where interleaved audio is above `threshold_db` (RMS over 20 ms windows), with
/// `hold` of hangover so word gaps don't split a sentence, dropping blips shorter than
/// `min_len`. Times are relative to the first sample (add the render start).
pub fn detect_activity(samples: &[f32], rate: u32, channels: usize, threshold_db: f64, hold: Time, min_len: Time) -> Vec<TimeRange> {
    let ch = channels.max(1);
    let win = (rate as usize / 50).max(1);
    let frames = samples.len() / ch;
    let thr = 10f64.powf(threshold_db / 10.0);
    let hold_w = (hold.samples(rate) as usize).div_ceil(win);
    let mut out = Vec::new();
    let mut active_from: Option<usize> = None;
    let mut last_loud = 0usize;
    let mut w = 0;
    while w * win < frames {
        let a = w * win;
        let b = ((w + 1) * win).min(frames);
        let ms: f64 = samples[a * ch..b * ch].iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>() / ((b - a) * ch) as f64;
        if ms >= thr {
            if active_from.is_none() {
                active_from = Some(a);
            }
            last_loud = w;
        } else if let Some(st) = active_from {
            if w - last_loud > hold_w {
                out.push((st, (last_loud + 1) * win));
                active_from = None;
            }
        }
        w += 1;
    }
    if let Some(st) = active_from {
        out.push((st, ((last_loud + 1) * win).min(frames)));
    }
    let min = min_len.samples(rate) as usize;
    out.into_iter()
        .filter(|(a, b)| b - a >= min)
        .map(|(a, b)| TimeRange::new(Time::from_samples(a as i64, rate), Time::from_samples(b as i64, rate)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: f64) -> Time {
        Time::from_secs(x)
    }

    #[test]
    fn ducks_under_dialogue_and_merges_short_gaps() {
        let p = DuckParams { amount_db: -12.0, fade_down: s(0.25), fade_up: s(0.5), min_gap: s(1.0) };
        // Talking 2..4 and 4.6..6 (0.6 s pause merges), then 10..11.
        let d = [TimeRange::new(s(2.0), s(4.0)), TimeRange::new(s(4.6), s(6.0)), TimeRange::new(s(10.0), s(11.0))];
        let m = DuckTarget { item: ItemId(9), start: s(1.0), duration: s(20.0), base_db: -3.0 };
        let r = auto_duck(&d, &[m], &p);
        assert_eq!(r.len(), 1);
        let k = &r[0].keys;
        let want = [
            (s(0.75), -3.0),
            (s(1.0), -15.0),
            (s(5.0), -15.0),
            (s(5.5), -3.0),
            (s(8.75), -3.0),
            (s(9.0), -15.0),
            (s(10.0), -15.0),
            (s(10.5), -3.0),
        ];
        assert_eq!(k.len(), want.len(), "{k:?}");
        for (a, b) in k.iter().zip(want.iter()) {
            assert!((a.0 - b.0).abs() <= Time(1) && (a.1 - b.1).abs() < 1e-9, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn boundary_inside_a_duck_is_pinned() {
        let p = DuckParams::default();
        let d = [TimeRange::new(s(0.0), s(10.0))];
        // Music starts mid-dialogue and ends mid-dialogue: flat ducked level, pinned both ends.
        let m = DuckTarget { item: ItemId(1), start: s(2.0), duration: s(3.0), base_db: 0.0 };
        let r = auto_duck(&d, &[m], &p);
        assert_eq!(r[0].keys, vec![(Time::ZERO, -12.0), (s(3.0), -12.0)]);
        // Music entirely outside the dialogue: untouched.
        let m = DuckTarget { item: ItemId(2), start: s(20.0), duration: s(3.0), base_db: 0.0 };
        assert!(auto_duck(&d, &[m], &p).is_empty());
    }

    #[test]
    fn activity_detection_finds_speech_bursts() {
        let rate = 48000;
        let mut x = vec![0.0f32; rate as usize * 6];
        // Bursts at 1..2 s and 2.1..3 s (merge via hold), and 4.5..4.52 (too short).
        for (a, b) in [(1.0, 2.0), (2.1, 3.0), (4.5, 4.52)] {
            for i in (a * rate as f64) as usize..(b * rate as f64) as usize {
                x[i] = 0.3 * ((i as f32) * 0.07).sin();
            }
        }
        let r = detect_activity(&x, rate, 1, -40.0, s(0.3), s(0.1));
        assert_eq!(r.len(), 1, "{r:?}");
        assert!((r[0].start.secs() - 1.0).abs() < 0.03 && (r[0].end.secs() - 3.0).abs() < 0.03, "{r:?}");
    }
}
