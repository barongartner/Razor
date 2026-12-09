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
    /// Non-drop-frame timecode, HH:MM:SS:FF.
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
    fn phone_rate_snaps() {
        assert_eq!(Rate::from_f64(29.98), Rate::FPS_29_97);
        assert_eq!(Rate::from_f64(30.0), Rate::FPS_30);
    }
}
