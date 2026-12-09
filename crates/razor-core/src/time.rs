//! Time in flicks: 705,600,000 per second. Every common frame rate (23.976, 24, 25, 29.97, 30,
//! 50, 59.94, 60, 120) and audio rate (8k to 192k) divides it exactly, so frame and sample
//! boundaries never drift.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::{Add, AddAssign, Neg, Sub, SubAssign};

pub const FLICKS_PER_SECOND: i64 = 705_600_000;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Time(pub i64);

impl Time {
    pub const ZERO: Time = Time(0);
    /// Far future, safe to add small offsets to without overflow.
    pub const MAX: Time = Time(i64::MAX / 4);

    pub fn from_secs(s: f64) -> Time {
        Time((s * FLICKS_PER_SECOND as f64).round() as i64)
    }
    pub fn secs(self) -> f64 {
        self.0 as f64 / FLICKS_PER_SECOND as f64
    }
    pub fn from_millis(ms: i64) -> Time {
        Time(ms * (FLICKS_PER_SECOND / 1000))
    }
    pub fn millis(self) -> i64 {
        self.0 / (FLICKS_PER_SECOND / 1000)
    }
    /// Start of frame `n`. Exact at every standard rate. At a rate that doesn't divide flicks
    /// (a 58.3 fps screen recording) it rounds up to the first flick inside the frame, so
    /// `from_frames(n, rate).frame(rate) == n` always holds; rounding down would land in the
    /// frame before.
    pub fn from_frames(n: i64, rate: Rate) -> Time {
        let rate = rate.usable();
        let num = n as i128 * FLICKS_PER_SECOND as i128 * rate.den as i128;
        let den = rate.num as i128;
        Time((-((-num).div_euclid(den))) as i64)
    }
    /// Frame index containing this time (floor).
    pub fn frame(self, rate: Rate) -> i64 {
        let rate = rate.usable();
        let n = self.0 as i128 * rate.num as i128;
        let d = FLICKS_PER_SECOND as i128 * rate.den as i128;
        n.div_euclid(d) as i64
    }
    /// Nearest frame index.
    pub fn frame_round(self, rate: Rate) -> i64 {
        let rate = rate.usable();
        let n = self.0 as i128 * rate.num as i128;
        let d = FLICKS_PER_SECOND as i128 * rate.den as i128;
        (n + d / 2).div_euclid(d) as i64
    }
    /// Snap down to the start of the frame containing this time.
    pub fn floor_frame(self, rate: Rate) -> Time {
        Time::from_frames(self.frame(rate), rate)
    }
    pub fn round_frame(self, rate: Rate) -> Time {
        Time::from_frames(self.frame_round(rate), rate)
    }
    pub fn from_samples(n: i64, sample_rate: u32) -> Time {
        Time(((n as i128 * FLICKS_PER_SECOND as i128) / sample_rate as i128) as i64)
    }
    pub fn samples(self, sample_rate: u32) -> i64 {
        ((self.0 as i128 * sample_rate as i128).div_euclid(FLICKS_PER_SECOND as i128)) as i64
    }
    pub fn scale(self, k: f64) -> Time {
        Time((self.0 as f64 * k).round() as i64)
    }
    pub fn abs(self) -> Time {
        Time(self.0.abs())
    }
    pub fn min(self, o: Time) -> Time {
        if self <= o { self } else { o }
    }
    pub fn max(self, o: Time) -> Time {
        if self >= o { self } else { o }
    }
    pub fn clamp(self, lo: Time, hi: Time) -> Time {
        self.max(lo).min(hi)
    }
    /// Non-drop-frame timecode, HH:MM:SS:FF. See `timecode_df` for 29.97 and 59.94.
    pub fn timecode(self, rate: Rate) -> String {
        let neg = self.0 < 0;
        let f = self.abs().frame(rate);
        let fps = rate.nominal_fps() as i64;
        let (ff, s) = (f % fps, f / fps);
        format!(
            "{}{:02}:{:02}:{:02}:{:02}",
            if neg { "-" } else { "" },
            s / 3600,
            (s / 60) % 60,
            s % 60,
            ff
        )
    }
}

impl Time {
    /// Drop-frame timecode, HH:MM:SS;FF, for 29.97 and 59.94 (and other x/1001 multiples of
    /// 30): frame numbers 0 and 1 (0 to 3 at 59.94) are skipped at the start of every minute
    /// except each tenth, so the label tracks the wall clock. Other rates have no drop-frame
    /// form and get the plain `timecode`.
    pub fn timecode_df(self, rate: Rate) -> String {
        let Some(drop) = rate.drop_frames() else { return self.timecode(rate) };
        let neg = self.0 < 0;
        let f = self.abs().frame(rate);
        let fps = rate.nominal_fps() as i64;
        let label = df_frames_to_label(f, fps, drop as i64);
        let (ff, s) = (label % fps, label / fps);
        format!(
            "{}{:02}:{:02}:{:02};{:02}",
            if neg { "-" } else { "" },
            s / 3600,
            (s / 60) % 60,
            s % 60,
            ff
        )
    }

    /// Drop-frame timecode when `drop_frame` is true and the rate has a drop-frame form,
    /// plain timecode otherwise.
    pub fn timecode_as(self, rate: Rate, drop_frame: bool) -> String {
        if drop_frame { self.timecode_df(rate) } else { self.timecode(rate) }
    }

    /// Parse a timecode back to the start of its frame. Accepts `HH:MM:SS:FF` (non-drop) and
    /// `HH:MM:SS;FF`, `HH;MM;SS;FF` or `HH:MM:SS.FF` (drop-frame), with an optional leading
    /// `-`. Hours may pass 24. Returns None for anything malformed: fields out of range, a
    /// drop-frame label at a rate that has no drop-frame form, or a label drop-frame skips
    /// (00:01:00;00 does not exist at 29.97).
    pub fn parse_timecode(s: &str, rate: Rate) -> Option<Time> {
        let f = parse_tc(s, rate)?;
        Some(Time::from_frames(f, rate))
    }

    /// Frame number a timecode label stands for (what `parse_timecode` turns into a time).
    pub fn timecode_frames(s: &str, rate: Rate) -> Option<i64> {
        parse_tc(s, rate)
    }
}

/// True when the timecode string is written drop-frame (a `;` or `.` before the frames).
pub fn is_drop_frame_label(s: &str) -> bool {
    let s = s.trim();
    s.rfind(|c: char| !c.is_ascii_digit()).map(|i| matches!(s.as_bytes()[i], b';' | b'.')).unwrap_or(false)
}

fn df_frames_to_label(f: i64, fps: i64, drop: i64) -> i64 {
    let per_min = fps * 60 - drop;
    let per_10 = per_min * 10 + drop;
    let (d, m) = (f / per_10, f % per_10);
    let extra = if m > drop { drop * 9 * d + drop * ((m - drop) / per_min) } else { drop * 9 * d };
    f + extra
}

fn parse_tc(s: &str, rate: Rate) -> Option<i64> {
    let s = s.trim();
    let (neg, body) = match s.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, s),
    };
    let df = is_drop_frame_label(body);
    let parts: Vec<&str> = body.split([':', ';', '.']).collect();
    if parts.len() != 4 || parts.iter().any(|p| p.is_empty() || p.len() > 9 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let n: Vec<i64> = parts.iter().map(|p| p.parse::<i64>().ok()).collect::<Option<_>>()?;
    let (h, m, sec, ff) = (n[0], n[1], n[2], n[3]);
    let fps = rate.usable().nominal_fps() as i64;
    if m > 59 || sec > 59 || ff >= fps {
        return None;
    }
    let total_min = h.checked_mul(60)?.checked_add(m)?;
    let plain = total_min.checked_mul(60)?.checked_add(sec)?.checked_mul(fps)?.checked_add(ff)?;
    let frames = if df {
        let drop = rate.drop_frames()? as i64;
        if sec == 0 && m % 10 != 0 && ff < drop {
            return None;
        }
        plain - drop * (total_min - total_min / 10)
    } else {
        plain
    };
    // Keep the result inside the range frame math is safe for.
    if frames > Time::MAX.frame(rate) {
        return None;
    }
    Some(if neg { -frames } else { frames })
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.3}s", self.secs())
    }
}

impl Add for Time {
    type Output = Time;
    fn add(self, o: Time) -> Time {
        Time(self.0 + o.0)
    }
}
impl Sub for Time {
    type Output = Time;
    fn sub(self, o: Time) -> Time {
        Time(self.0 - o.0)
    }
}
impl Neg for Time {
    type Output = Time;
    fn neg(self) -> Time {
        Time(-self.0)
    }
}
impl AddAssign for Time {
    fn add_assign(&mut self, o: Time) {
        self.0 += o.0
    }
}
impl SubAssign for Time {
    fn sub_assign(&mut self, o: Time) {
        self.0 -= o.0
    }
}

/// Frames per second as a fraction: 30000/1001 is 29.97.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rate {
    pub num: u32,
    pub den: u32,
}

impl Rate {
    pub const fn new(num: u32, den: u32) -> Rate {
        Rate { num, den }
    }
    pub const FPS_23_976: Rate = Rate::new(24000, 1001);
    pub const FPS_24: Rate = Rate::new(24, 1);
    pub const FPS_25: Rate = Rate::new(25, 1);
    pub const FPS_29_97: Rate = Rate::new(30000, 1001);
    pub const FPS_30: Rate = Rate::new(30, 1);
    pub const FPS_50: Rate = Rate::new(50, 1);
    pub const FPS_59_94: Rate = Rate::new(60000, 1001);
    pub const FPS_60: Rate = Rate::new(60, 1);

    /// This rate, or 30 fps when it has a zero in it (a file whose frame rate FFmpeg couldn't
    /// read probes as 0 fps). Frame math divides by both halves, so a zero used to panic.
    pub fn usable(self) -> Rate {
        if self.num == 0 || self.den == 0 { Rate::FPS_30 } else { self }
    }
    pub fn fps(self) -> f64 {
        self.num as f64 / self.den as f64
    }
    /// 30 for 29.97, 24 for 23.976: what timecode counts frames in.
    pub fn nominal_fps(self) -> u32 {
        self.fps().round().max(1.0) as u32
    }
    /// Frame numbers drop-frame timecode skips each minute: 2 at 29.97, 4 at 59.94, None for
    /// rates that have no drop-frame form (anything but a multiple of 30000/1001).
    pub fn drop_frames(self) -> Option<u32> {
        let r = self.usable();
        let (num, den) = (r.num as u64 * 1001, r.den as u64 * 30000);
        (num % den == 0 && r.fps().fract() != 0.0).then(|| 2 * (num / den) as u32)
    }
    pub fn frame_duration(self) -> Time {
        Time::from_frames(1, self)
    }
    /// Snap a measured rate (29.98 from a phone) to the standard rate it obviously is.
    pub fn from_f64(fps: f64) -> Rate {
        let std = [
            Rate::FPS_23_976,
            Rate::FPS_24,
            Rate::FPS_25,
            Rate::FPS_29_97,
            Rate::FPS_30,
            Rate::FPS_50,
            Rate::FPS_59_94,
            Rate::FPS_60,
            Rate::new(120, 1),
            Rate::new(240, 1),
        ];
        let best = std.iter().min_by(|a, b| (a.fps() - fps).abs().total_cmp(&(b.fps() - fps).abs())).copied().unwrap();
        if (best.fps() - fps).abs() < 0.006 * best.fps() {
            return best;
        }
        // No rate at all (0, negative, NaN from a broken probe): 30, never a rate of zero.
        if !(fps * 1000.0 >= 1.0 && fps.is_finite()) {
            return Rate::FPS_30;
        }
        Rate::new((fps * 1000.0).round() as u32, 1000)
    }
}

impl Default for Rate {
    fn default() -> Rate {
        Rate::FPS_30
    }
}

/// Half-open range [start, end).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: Time,
    pub end: Time,
}

impl TimeRange {
    pub fn new(start: Time, end: Time) -> TimeRange {
        TimeRange { start, end }
    }
    pub fn at(start: Time, duration: Time) -> TimeRange {
        TimeRange { start, end: start + duration }
    }
    pub fn duration(self) -> Time {
        self.end - self.start
    }
    pub fn is_empty(self) -> bool {
        self.end <= self.start
    }
    pub fn contains(self, t: Time) -> bool {
        t >= self.start && t < self.end
    }
    pub fn overlaps(self, o: TimeRange) -> bool {
        self.start < o.end && o.start < self.end
    }
    pub fn intersect(self, o: TimeRange) -> Option<TimeRange> {
        let r = TimeRange::new(self.start.max(o.start), self.end.min(o.end));
        (!r.is_empty()).then_some(r)
    }
    pub fn shift(self, d: Time) -> TimeRange {
        TimeRange::new(self.start + d, self.end + d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntsc_frames_are_exact() {
        let r = Rate::FPS_29_97;
        assert_eq!(Time::from_frames(1, r).0, 23_543_520);
        for n in [0, 1, 29, 30, 1799, 107_892] {
            assert_eq!(Time::from_frames(n, r).frame(r), n);
        }
        assert_eq!(Time::from_secs(1.0).samples(48000), 48000);
    }

    #[test]
    fn timecode() {
        assert_eq!(Time::from_frames(30 * 61 + 5, Rate::FPS_30).timecode(Rate::FPS_30), "00:01:01:05");
    }

    #[test]
    fn drop_frame_timecode() {
        let r = Rate::FPS_29_97;
        let tc = |f: i64| Time::from_frames(f, r).timecode_df(r);
        assert_eq!(tc(0), "00:00:00;00");
        assert_eq!(tc(1799), "00:00:59;29");
        assert_eq!(tc(1800), "00:01:00;02");
        assert_eq!(tc(17_981), "00:09:59;29");
        assert_eq!(tc(17_982), "00:10:00;00");
        assert_eq!(tc(17_982 + 1800), "00:11:00;02");
        // One hour of 29.97 is 107,892 frames and reads exactly 01:00:00;00.
        assert_eq!(tc(107_892), "01:00:00;00");
        assert_eq!(Time::from_frames(-1800, r).timecode_df(r), "-00:01:00;02");
        // The testkit's camera clip starts at 00:00:58;00 and crosses the minute at frame 60.
        let start = Time::timecode_frames("00:00:58;00", r).unwrap();
        assert_eq!(tc(start + 59), "00:00:59;29");
        assert_eq!(tc(start + 60), "00:01:00;02");

        let r60 = Rate::FPS_59_94;
        let tc60 = |f: i64| Time::from_frames(f, r60).timecode_df(r60);
        assert_eq!(tc60(3599), "00:00:59;59");
        assert_eq!(tc60(3600), "00:01:00;04");
        assert_eq!(tc60(215_784), "01:00:00;00");
        assert_eq!(Rate::new(60000, 2002).drop_frames(), Some(2));

        // Rates without a drop-frame form fall back to plain timecode.
        assert_eq!(Time::from_frames(1800, Rate::FPS_30).timecode_df(Rate::FPS_30), "00:01:00:00");
        assert_eq!(Rate::FPS_30.drop_frames(), None);
        assert_eq!(Rate::FPS_25.drop_frames(), None);
        assert_eq!(Rate::FPS_23_976.drop_frames(), None);
        assert_eq!(Rate::new(0, 0).drop_frames(), None);
    }

    #[test]
    fn timecode_parses_back() {
        for r in [Rate::FPS_29_97, Rate::FPS_59_94] {
            let mut f = 0i64;
            while f < 400_000 {
                let t = Time::from_frames(f, r);
                assert_eq!(Time::parse_timecode(&t.timecode_df(r), r), Some(t), "df {f} at {r:?}");
                assert_eq!(Time::parse_timecode(&t.timecode(r), r), Some(t), "ndf {f} at {r:?}");
                f += if f < 40_000 { 1 } else { 997 };
            }
        }
        for r in [Rate::FPS_24, Rate::FPS_25, Rate::FPS_30, Rate::FPS_23_976, Rate::FPS_60] {
            for f in [0i64, 1, 23, 24, 1439, 86_399, 1_000_001] {
                let t = Time::from_frames(f, r);
                assert_eq!(Time::parse_timecode(&t.timecode(r), r), Some(t));
            }
        }
        let r = Rate::FPS_29_97;
        assert_eq!(Time::timecode_frames("00:01:00;02", r), Some(1800));
        assert_eq!(Time::timecode_frames("00;01;00;02", r), Some(1800));
        assert_eq!(Time::timecode_frames("00:01:00.02", r), Some(1800));
        assert_eq!(Time::timecode_frames("00:01:00:02", r), Some(1802));
        assert_eq!(Time::timecode_frames("-00:00:01;00", r), Some(-30));
        // Skipped labels, ranges, junk.
        assert_eq!(Time::timecode_frames("00:01:00;00", r), None);
        assert_eq!(Time::timecode_frames("00:01:00;01", r), None);
        assert_eq!(Time::timecode_frames("00:10:00;00", r), Some(17_982));
        assert_eq!(Time::timecode_frames("00:00:00:30", r), None);
        assert_eq!(Time::timecode_frames("00:60:00:00", r), None);
        assert_eq!(Time::timecode_frames("00:00:00;05", Rate::FPS_25), None);
        for junk in ["", "1:2:3", "aa:bb:cc:dd", "00:00:00:00:00", "999999999:00:00:00", "00::00:00", "+0:0:0:0", "\u{663}0:00:00:00"] {
            assert_eq!(Time::timecode_frames(junk, r), None, "{junk:?}");
        }
        assert!(is_drop_frame_label("01:00:00;00"));
        assert!(!is_drop_frame_label("01:00:00:00"));
        assert!(!is_drop_frame_label(""));
    }

    #[test]
    fn phone_rate_snaps() {
        assert_eq!(Rate::from_f64(29.98), Rate::FPS_29_97);
        assert_eq!(Rate::from_f64(30.0), Rate::FPS_30);
    }
}
