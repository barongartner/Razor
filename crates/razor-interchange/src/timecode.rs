//! SMPTE timecode (drop and non-drop frame) and the rational-seconds strings FCPXML uses.

use razor_core::{Rate, Time, FLICKS_PER_SECOND};

/// Longest time a document may name (1000 hours). Anything bigger is corruption; refusing it
/// keeps later sums of offsets and durations far from overflowing.
pub const MAX_DOC_TIME: Time = Time(1000 * 3600 * FLICKS_PER_SECOND);

/// `t` if a document may sensibly say it.
pub fn sane(t: Time) -> Option<Time> {
    (t.0.checked_abs()? <= MAX_DOC_TIME.0).then_some(t)
}

/// A frame count a document may sensibly say at `rate`.
pub fn sane_frames(n: i64, rate: Rate) -> Option<i64> {
    let max = (MAX_DOC_TIME.0 as i128 * rate.num as i128 / (FLICKS_PER_SECOND as i128 * rate.den.max(1) as i128)) as i64;
    (n.checked_abs()? <= max).then_some(n)
}

/// Drop frame only exists for 29.97 and 59.94.
pub fn can_drop(rate: Rate) -> bool {
    drop_per_minute(rate).is_some()
}

fn drop_per_minute(rate: Rate) -> Option<i64> {
    if rate == Rate::FPS_29_97 {
        Some(2)
    } else if rate == Rate::FPS_59_94 {
        Some(4)
    } else {
        None
    }
}

/// Frame count to `HH:MM:SS:FF` (non-drop) or `HH:MM:SS;FF` (drop frame). Negative counts
/// get a leading minus. Hours wrap at 24 like a deck would not; they just keep counting.
pub fn frames_to_tc(frames: i64, rate: Rate, drop: bool) -> String {
    let neg = frames < 0;
    let mut f = frames.abs();
    let fps = rate.nominal_fps() as i64;
    let dropped = if drop { drop_per_minute(rate) } else { None };
    if let Some(d) = dropped {
        let per_10min = fps * 600 - d * 9;
        let per_min = fps * 60 - d;
        let tens = f / per_10min;
        let rem = f % per_10min;
        f += d * 9 * tens;
        if rem >= d {
            f += d * ((rem - d) / per_min);
        }
    }
    let ff = f % fps;
    let s = f / fps;
    format!(
        "{}{:02}:{:02}:{:02}{}{:02}",
        if neg { "-" } else { "" },
        s / 3600,
        (s / 60) % 60,
        s % 60,
        if dropped.is_some() { ';' } else { ':' },
        ff
    )
}

/// Parse `HH:MM:SS:FF`. A `;` or `.` before the frames (or `drop` forced on) means drop frame
/// at 29.97/59.94. Also accepts `HH:MM:SS;FF` with every separator a semicolon, and a bare
/// frame count.
pub fn tc_to_frames(tc: &str, rate: Rate, force_drop: Option<bool>) -> Option<i64> {
    let s = tc.trim();
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    if s.chars().all(|c| c.is_ascii_digit()) && !s.is_empty() {
        let n: i64 = sane_frames(s.parse().ok()?, rate)?;
        return Some(if neg { -n } else { n });
    }
    let parts: Vec<&str> = s.split([':', ';', '.', ',']).collect();
    if parts.len() != 4 {
        return None;
    }
    let mut n = [0i64; 4];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        n[i] = p.parse().ok()?;
    }
    let fps = rate.nominal_fps() as i64;
    if n[0] >= 1000 || n[1] >= 60 || n[2] >= 60 || n[3] >= fps.max(1) {
        return None;
    }
    let marked_drop = s.contains(';') || s.contains('.') || s.contains(',');
    let drop = force_drop.unwrap_or(marked_drop);
    let mut frames = (n[0] * 3600 + n[1] * 60 + n[2]) * fps + n[3];
    if drop {
        if let Some(d) = drop_per_minute(rate) {
            let minutes = n[0] * 60 + n[1];
            frames -= d * (minutes - minutes / 10);
        }
    }
    Some(if neg { -frames } else { frames })
}

/// Time to timecode at `rate` (nearest frame).
pub fn time_to_tc(t: Time, rate: Rate, drop: bool) -> String {
    frames_to_tc(t.frame_round(rate), rate, drop)
}

pub fn tc_to_time(tc: &str, rate: Rate, force_drop: Option<bool>) -> Option<Time> {
    tc_to_frames(tc, rate, force_drop).map(|f| Time::from_frames(f, rate))
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

/// Exact rational seconds, FCPXML style: `1001/30000s`, `5s`, `0s`.
pub fn rational(t: Time) -> String {
    let n = t.0 as i128;
    let d = FLICKS_PER_SECOND as i128;
    let g = gcd(n, d);
    let (n, d) = (n / g, d / g);
    if d == 1 { format!("{n}s") } else { format!("{n}/{d}s") }
}

/// Parse `N/Ds`, `Ns` or decimal `N.Ms` seconds. Rounds to the nearest flick when the value
/// isn't exactly representable.
pub fn parse_rational(s: &str) -> Option<Time> {
    let s = s.trim();
    let s = s.strip_suffix('s').unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    if let Some((n, d)) = s.split_once('/') {
        let n: i128 = n.trim().parse().ok()?;
        let d: i128 = d.trim().parse().ok()?;
        if d == 0 {
            return None;
        }
        let num = n.checked_mul(FLICKS_PER_SECOND as i128)?;
        let q = num.div_euclid(d);
        let r = num.rem_euclid(d);
        let t = if r.checked_mul(2)? >= d.abs() { q + 1 } else { q };
        return sane(Time(i64::try_from(t).ok()?));
    }
    if let Ok(n) = s.parse::<i64>() {
        return sane(Time(n.checked_mul(FLICKS_PER_SECOND)?));
    }
    let f: f64 = s.parse().ok()?;
    if !f.is_finite() || f.abs() > MAX_DOC_TIME.secs() {
        return None;
    }
    Some(Time::from_secs(f))
}

/// Frame duration as FCPXML writes it: `1001/30000s`, `1/30s`.
pub fn frame_duration(rate: Rate) -> String {
    let g = gcd(rate.num as i128, rate.den as i128);
    let (n, d) = (rate.den as i128 / g, rate.num as i128 / g);
    format!("{n}/{d}s")
}

/// Parse a frame duration back to a rate (`1001/30000s` gives 29.97).
pub fn rate_from_frame_duration(s: &str) -> Option<Rate> {
    let s = s.trim().strip_suffix('s').unwrap_or(s.trim());
    let (n, d) = match s.split_once('/') {
        Some((n, d)) => (n.trim().parse::<u64>().ok()?, d.trim().parse::<u64>().ok()?),
        None => (s.parse::<u64>().ok()?, 1),
    };
    if n == 0 {
        return None;
    }
    let g = gcd(n as i128, d as i128) as u64;
    let r = Rate::new((d / g) as u32, (n / g) as u32);
    // 100/2997s and friends: snap to the standard rate.
    let snapped = Rate::from_f64(r.fps());
    Some(if (snapped.fps() - r.fps()).abs() < 1e-3 { snapped } else { r })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_frame_known_values() {
        let r = Rate::FPS_29_97;
        assert_eq!(frames_to_tc(0, r, true), "00:00:00;00");
        assert_eq!(frames_to_tc(1799, r, true), "00:00:59;29");
        assert_eq!(frames_to_tc(1800, r, true), "00:01:00;02");
        assert_eq!(frames_to_tc(17982, r, true), "00:10:00;00");
        assert_eq!(frames_to_tc(107892, r, true), "01:00:00;00");
        for f in [0, 1, 1799, 1800, 1801, 3597, 3598, 17981, 17982, 17983, 107892, 123456] {
            let tc = frames_to_tc(f, r, true);
            assert_eq!(tc_to_frames(&tc, r, None), Some(f), "{tc}");
        }
        let r60 = Rate::FPS_59_94;
        for f in [0, 3595, 3596, 35964, 215784] {
            let tc = frames_to_tc(f, r60, true);
            assert_eq!(tc_to_frames(&tc, r60, None), Some(f), "{tc}");
        }
        assert_eq!(frames_to_tc(215784, r60, true), "01:00:00;00");
    }

    #[test]
    fn non_drop() {
        assert_eq!(frames_to_tc(108000, Rate::FPS_30, false), "01:00:00:00");
        assert_eq!(frames_to_tc(86400 + 23, Rate::FPS_23_976, false), "01:00:00:23");
        assert_eq!(tc_to_frames("01:00:00:00", Rate::FPS_29_97, None), Some(108000));
        assert_eq!(tc_to_frames("00:00:01:30", Rate::FPS_30, None), None);
        assert_eq!(tc_to_frames("garbage", Rate::FPS_30, None), None);
    }

    #[test]
    fn rationals() {
        let f = Time::from_frames(1, Rate::FPS_29_97);
        assert_eq!(rational(f), "1001/30000s");
        assert_eq!(rational(Time::from_secs(5.0)), "5s");
        assert_eq!(rational(Time::ZERO), "0s");
        assert_eq!(parse_rational("1001/30000s"), Some(f));
        assert_eq!(parse_rational("3600s"), Some(Time::from_secs(3600.0)));
        assert_eq!(parse_rational("2.5s"), Some(Time::from_secs(2.5)));
        assert_eq!(frame_duration(Rate::FPS_23_976), "1001/24000s");
        assert_eq!(frame_duration(Rate::FPS_30), "1/30s");
        assert_eq!(rate_from_frame_duration("1001/30000s"), Some(Rate::FPS_29_97));
        assert_eq!(rate_from_frame_duration("100/2997s"), Some(Rate::FPS_29_97));
        assert_eq!(rate_from_frame_duration("1/25s"), Some(Rate::FPS_25));
    }
}
