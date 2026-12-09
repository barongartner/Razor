//! CPU-side timing and motion: beat lists, envelopes, easing, smooth 1D noise for the shake.
//! Everything is a pure function of time and seed, so a frame renders the same every time.

/// Seconds from a "0, 0.5, 1.25" style list. Commas, semicolons and spaces all separate;
/// anything that isn't a finite number is skipped. Sorted.
pub(crate) fn parse_times(s: &str) -> Vec<f64> {
    let mut v: Vec<f64> = s.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter_map(|t| t.trim().parse::<f64>().ok()).filter(|t| t.is_finite()).collect();
    v.sort_by(|a, b| a.total_cmp(b));
    v
}

/// Seconds since the most recent beat at or before `t`, or None before the first beat.
/// With `bpm` > 0 the beats repeat every 60 / bpm seconds from the first listed time (or 0).
pub(crate) fn since_beat(times: &[f64], bpm: f64, t: f64) -> Option<f64> {
    if bpm > 0.0 && bpm.is_finite() {
        let start = times.first().copied().unwrap_or(0.0);
        if t < start {
            return None;
        }
        let period = 60.0 / bpm;
        let k = ((t - start) / period + 1e-9).floor();
        return Some((t - start - k * period).max(0.0));
    }
    times.iter().rev().find(|&&b| b <= t + 1e-9).map(|b| (t - b).max(0.0))
}

/// Punch envelope: 1 on the hit, eases out to 0 after `decay` seconds.
pub(crate) fn decay_env(since: Option<f64>, decay: f64) -> f32 {
    match since {
        Some(s) if decay > 0.0 && s < decay => (1.0 - s / decay).powi(3) as f32,
        _ => 0.0,
    }
}

pub(crate) fn ease_in_out(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    if p < 0.5 { 4.0 * p * p * p } else { 1.0 - (-2.0 * p + 2.0).powi(3) / 2.0 }
}

/// Quartic in-out: a sharper whip than the cubic.
pub(crate) fn ease_quart(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    if p < 0.5 { 8.0 * p.powi(4) } else { 1.0 - (-2.0 * p + 2.0).powi(4) / 2.0 }
}

pub(crate) fn ease_quart_speed(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    if p < 0.5 { 32.0 * p.powi(3) } else { 4.0 * (-2.0 * p + 2.0).powi(3) }
}

/// Damped spring that lands exactly on 1 at p = 1: arrives around p = 0.37, overshoots, settles.
/// `bounce` 0..1 sets how far it overshoots.
pub(crate) fn spring(p: f32, bounce: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    let u = p.powf(1.6);
    let z = 12.0 - 8.0 * bounce.clamp(0.0, 1.0);
    1.0 - (-z * u).exp() * (2.5 * std::f32::consts::PI * u).cos()
}

fn hash(i: i64, seed: u32, ch: u32) -> f64 {
    let mut x = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((seed as u64) << 32) ^ (ch as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// Smooth value noise in -1..1 (quintic interpolation, so velocity is continuous too).
pub(crate) fn noise1(x: f64, seed: u32, ch: u32) -> f64 {
    let i = x.floor();
    let f = x - i;
    let s = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let a = hash(i as i64, seed, ch);
    let b = hash(i as i64 + 1, seed, ch);
    (a + (b - a) * s) * 2.0 - 1.0
}

/// Handheld shake at `t` seconds: (dx, dy) in -1..1 and rotation in -1..1.
pub(crate) fn shake(t: f64, freq: f64, seed: u32) -> (f64, f64, f64) {
    let x = t * freq;
    let n = |k: f64, ch: u32| 0.7 * noise1(x * k, seed, ch) + 0.3 * noise1(x * k * 2.37 + 17.0, seed, ch + 10);
    (n(1.0, 0), n(1.0, 1), n(0.8, 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_parse_forgivingly() {
        assert_eq!(parse_times("0, 0.5;1.25  2"), vec![0.0, 0.5, 1.25, 2.0]);
        assert_eq!(parse_times("1, x, nan, 0"), vec![0.0, 1.0]);
        assert!(parse_times("").is_empty());
    }

    #[test]
    fn beats_and_bpm() {
        let b = [0.5, 1.0];
        assert_eq!(since_beat(&b, 0.0, 0.2), None);
        assert!((since_beat(&b, 0.0, 0.7).unwrap() - 0.2).abs() < 1e-9);
        assert!((since_beat(&b, 0.0, 3.0).unwrap() - 2.0).abs() < 1e-9);
        // 120 bpm from 0.5: beats at 0.5, 1.0, 1.5 ...
        assert!((since_beat(&b, 120.0, 1.6).unwrap() - 0.1).abs() < 1e-9);
        assert!(since_beat(&b, 120.0, 1.5).unwrap() < 1e-9);
        assert_eq!(decay_env(Some(0.0), 0.25), 1.0);
        assert_eq!(decay_env(Some(0.3), 0.25), 0.0);
        assert_eq!(decay_env(None, 0.25), 0.0);
    }

    #[test]
    fn curves_hit_their_ends() {
        for b in [0.0, 0.5, 1.0] {
            assert_eq!(spring(0.0, b), 0.0);
            assert!((spring(1.0, b) - 1.0).abs() < 1e-5, "{b}");
            let peak = (0..100).map(|i| spring(i as f32 / 100.0, b)).fold(0.0, f32::max);
            assert!(peak > 1.0 && peak < 1.35, "bounce {b} peaks at {peak}");
        }
        assert_eq!(ease_quart(0.0), 0.0);
        assert_eq!(ease_quart(1.0), 1.0);
    }

    #[test]
    fn shake_is_smooth_and_bounded() {
        let mut prev = shake(0.0, 2.0, 7);
        for i in 1..2000 {
            let s = shake(i as f64 / 600.0, 2.0, 7);
            assert!(s.0.abs() <= 1.0 && s.1.abs() <= 1.0 && s.2.abs() <= 1.0);
            assert!((s.0 - prev.0).abs() < 0.05, "jump at {i}");
            prev = s;
        }
        assert_eq!(shake(1.234, 2.0, 7), shake(1.234, 2.0, 7));
        assert_ne!(shake(1.234, 2.0, 7), shake(1.234, 2.0, 8));
    }
}
