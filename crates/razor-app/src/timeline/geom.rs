//! Timeline math with no UI in it: time to pixels, ruler tick spacing, timecode entry.

use razor_core::{Rate, Time};

pub const MIN_PPS: f64 = 0.02;
pub const MAX_PPS: f64 = 12_000.0;

/// Maps sequence time to screen x for the track area.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TimeMap {
    /// Screen x of the track area's left edge.
    pub x0: f32,
    /// Seconds shown at `x0`.
    pub scroll: f64,
    /// Pixels per second.
    pub pps: f64,
}

impl TimeMap {
    pub fn x(&self, t: Time) -> f32 {
        self.x0 + ((t.secs() - self.scroll) * self.pps) as f32
    }
    pub fn time(&self, x: f32) -> Time {
        Time::from_secs(self.scroll + (x - self.x0) as f64 / self.pps)
    }
    /// Length in pixels.
    pub fn px(&self, d: Time) -> f32 {
        (d.secs() * self.pps) as f32
    }
    /// Time spanned by `px` pixels.
    pub fn dur(&self, px: f32) -> Time {
        Time::from_secs(px as f64 / self.pps)
    }
}

/// New scroll so the time under `anchor_x` stays put while pixels-per-second goes to `new_pps`.
pub fn zoom_about(map: TimeMap, anchor_x: f32, new_pps: f64) -> (f64, f64) {
    let pps = new_pps.clamp(MIN_PPS, MAX_PPS);
    let t = map.scroll + (anchor_x - map.x0) as f64 / map.pps;
    let scroll = (t - (anchor_x - map.x0) as f64 / pps).max(0.0);
    (pps, scroll)
}

/// Pixels-per-second and scroll that fit `duration` into `width` pixels with a little margin.
pub fn fit(duration: Time, width: f32) -> (f64, f64) {
    let secs = duration.secs().max(10.0);
    (((width.max(50.0) as f64) / (secs * 1.04)).clamp(MIN_PPS, MAX_PPS), 0.0)
}

/// Ruler spacing: frames between labelled (major) ticks and how many minor steps split each.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Ticks {
    pub major_frames: i64,
    pub minor_div: i64,
}

/// Picks the smallest "nice" step (frames, then seconds, then minutes) whose labels are at
/// least `min_major_px` apart, then the finest even split of it with minor ticks at least
/// `min_minor_px` apart.
pub fn ruler_ticks(pps: f64, rate: Rate, min_major_px: f64, min_minor_px: f64) -> Ticks {
    let fps = rate.nominal_fps() as i64;
    let frame_px = rate.frame_duration().secs() * pps;
    // Fixed-size so the ruler never allocates per frame.
    let mut buf = [0i64; 20];
    let mut n = 0;
    for c in [1, 2, 5, 10] {
        buf[n] = c;
        n += 1;
    }
    if fps > 10 {
        buf[n] = fps / 2;
        n += 1;
    }
    for s in [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200] {
        buf[n] = s * fps;
        n += 1;
    }
    let cands = &mut buf[..n];
    cands.sort_unstable();
    let major = cands.iter().copied().find(|c| *c as f64 * frame_px >= min_major_px).unwrap_or(cands[n - 1]);
    let mut minor_div = 1;
    for d in (1..=major.min(60)).rev() {
        if major % d == 0 && (major / d) as f64 * frame_px >= min_minor_px {
            // Prefer splits that land on round numbers (halves, quarters, fifths, tenths, frames).
            let nice = d == major || [2, 4, 5, 6, 10, 12, 15, 30].contains(&d);
            if nice {
                minor_div = d;
                break;
            }
        }
    }
    Ticks { major_frames: major, minor_div }
}

/// Parse what someone typed into a timecode field, Premiere style:
/// - `00:00:05:10`, `5:10`, `1;02;03;04` and `5.10` count fields from the right (frames last)
/// - bare digits are timecode with the separators left out: `510` is 5 s 10 f, `10000` is 1 min
/// - a leading `+` or `-` moves relative to `now`
pub fn parse_timecode(input: &str, rate: Rate, now: Time) -> Option<Time> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let (sign, body) = match s.as_bytes()[0] {
        b'+' => (1i64, &s[1..]),
        b'-' => (-1i64, &s[1..]),
        _ => (0i64, s),
    };
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    let mut fields: Vec<i64> = Vec::new();
    if body.contains([':', ';', '.']) {
        for f in body.split([':', ';', '.']) {
            if f.is_empty() {
                fields.push(0);
            } else if f.chars().all(|c| c.is_ascii_digit()) {
                fields.push(f.parse().ok()?);
            } else {
                return None;
            }
        }
    } else {
        if !body.chars().all(|c| c.is_ascii_digit()) || body.len() > 12 {
            return None;
        }
        // Group digits in pairs from the right.
        let digits: Vec<u8> = body.bytes().map(|b| b - b'0').collect();
        let mut end = digits.len();
        while end > 0 {
            let start = end.saturating_sub(2);
            let v = digits[start..end].iter().fold(0i64, |a, d| a * 10 + *d as i64);
            fields.insert(0, v);
            end = start;
        }
    }
    if fields.len() > 4 {
        return None;
    }
    let fps = rate.nominal_fps() as i64;
    let mut frames = 0i64;
    let weights = [fps * 3600, fps * 60, fps, 1];
    for (i, v) in fields.iter().rev().enumerate() {
        frames += v * weights[3 - i];
    }
    let t = Time::from_frames(frames, rate);
    Some(match sign {
        0 => t,
        1 => now + t,
        _ => now - t,
    })
}

/// "+00:00:01:05" style offset label for drags.
pub fn signed_timecode(d: Time, rate: Rate) -> String {
    if d.0 < 0 { format!("-{}", d.abs().timecode(rate)) } else { format!("+{}", d.timecode(rate)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_round_trips() {
        let m = TimeMap { x0: 100.0, scroll: 12.5, pps: 80.0 };
        let t = Time::from_secs(20.0);
        assert!((m.x(t) - 700.0).abs() < 1e-3);
        assert_eq!(m.time(700.0), t);
        assert_eq!(m.px(Time::from_secs(2.0)), 160.0);
    }

    #[test]
    fn zoom_keeps_anchor() {
        let m = TimeMap { x0: 0.0, scroll: 10.0, pps: 100.0 };
        let (pps, scroll) = zoom_about(m, 500.0, 200.0);
        let m2 = TimeMap { x0: 0.0, scroll, pps };
        assert!((m2.time(500.0).secs() - m.time(500.0).secs()).abs() < 1e-6);
    }

    #[test]
    fn ticks_scale_with_zoom() {
        let r = Rate::FPS_30;
        // Very zoomed in: one frame is 100 px, label every frame.
        assert_eq!(ruler_ticks(3000.0, r, 90.0, 8.0).major_frames, 1);
        // 100 px per second: labels every second, minor ticks splitting it evenly.
        let t = ruler_ticks(100.0, r, 90.0, 8.0);
        assert_eq!(t.major_frames, 30);
        assert!(t.minor_div > 1 && 30 % t.minor_div == 0);
        // 30 minutes on 1600 px: minutes apart.
        let t = ruler_ticks(1600.0 / 1800.0, r, 90.0, 8.0);
        assert!(t.major_frames >= 60 * 30);
        // 29.97 counts in 30-frame timecode seconds.
        assert_eq!(ruler_ticks(100.0, Rate::FPS_29_97, 90.0, 8.0).major_frames, 30);
    }

    #[test]
    fn timecode_entry() {
        let r = Rate::FPS_30;
        let f = |n: i64| Time::from_frames(n, r);
        assert_eq!(parse_timecode("00:00:05:10", r, Time::ZERO), Some(f(160)));
        assert_eq!(parse_timecode("510", r, Time::ZERO), Some(f(160)));
        assert_eq!(parse_timecode("10000", r, Time::ZERO), Some(f(30 * 60)));
        assert_eq!(parse_timecode("1;00;00;00", r, Time::ZERO), Some(f(30 * 3600)));
        assert_eq!(parse_timecode("+15", r, f(100)), Some(f(115)));
        assert_eq!(parse_timecode("-1.00", r, f(100)), Some(f(70)));
        assert_eq!(parse_timecode("5:", r, Time::ZERO), Some(f(150)));
        assert_eq!(parse_timecode("abc", r, Time::ZERO), None);
        assert_eq!(parse_timecode("", r, Time::ZERO), None);
        let t = parse_timecode("00:01:02:03", Rate::FPS_29_97, Time::ZERO).unwrap();
        assert_eq!(t.timecode(Rate::FPS_29_97), "00:01:02:03");
    }

    #[test]
    fn fit_shows_whole_sequence() {
        let (pps, scroll) = fit(Time::from_secs(100.0), 1040.0);
        assert_eq!(scroll, 0.0);
        assert!(pps * 100.0 <= 1040.0 && pps * 100.0 > 950.0);
    }
}
