//! Premiere time. Every time in a .prproj is an integer count of ticks, 254,016,000,000 per
//! second. Razor's flicks are 705,600,000 per second, so one flick is exactly 360 ticks and
//! every frame boundary at a standard rate converts with no rounding at all.

use razor_core::{FLICKS_PER_SECOND, Rate, Time};

pub const TICKS_PER_SECOND: i64 = 254_016_000_000;
pub const TICKS_PER_FLICK: i64 = TICKS_PER_SECOND / FLICKS_PER_SECOND;

/// Ticks to flicks, rounding half away from zero when the value isn't a whole flick (Premiere
/// writes a few sub-flick times, such as transition edges at 29.97).
pub fn ticks_to_time(ticks: i64) -> Time {
    let q = ticks.div_euclid(TICKS_PER_FLICK);
    let r = ticks.rem_euclid(TICKS_PER_FLICK);
    Time(if r * 2 >= TICKS_PER_FLICK { q + 1 } else { q })
}

pub fn time_to_ticks(t: Time) -> i64 {
    t.0 * TICKS_PER_FLICK
}

/// True when `ticks` is a whole number of flicks (no rounding needed).
pub fn exact(ticks: i64) -> bool {
    ticks % TICKS_PER_FLICK == 0
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a.abs() } else { gcd(b, a % b) }
}

/// The frame rate whose frames last `ticks_per_frame` ticks (a `FrameRate` element on a video
/// track group or stream). 8,475,667,200 is 30000/1001.
pub fn rate_from_ticks(ticks_per_frame: i64) -> Option<Rate> {
    if ticks_per_frame <= 0 {
        return None;
    }
    let g = gcd(TICKS_PER_SECOND, ticks_per_frame);
    let (num, den) = (TICKS_PER_SECOND / g, ticks_per_frame / g);
    if (den == 1 || den == 1001) && num <= u32::MAX as i64 {
        return Some(Rate::new(num as u32, den as u32));
    }
    // A measured phone rate (30.01) snaps to the standard rate it obviously is, the same way
    // probing a file does.
    Some(Rate::from_f64(TICKS_PER_SECOND as f64 / ticks_per_frame as f64))
}

/// Sample rate from ticks per sample (an audio `FrameRate`). 5,292,000 is 48 kHz.
pub fn sample_rate_from_ticks(ticks_per_sample: i64) -> Option<u32> {
    if ticks_per_sample <= 0 {
        return None;
    }
    let sr = TICKS_PER_SECOND as f64 / ticks_per_sample as f64;
    (sr.is_finite() && sr >= 1.0 && sr <= 1_000_000.0).then(|| sr.round() as u32)
}

/// Converts timeline ticks for one sequence. Times that sit within a hundredth of a frame of a
/// frame boundary land exactly on it, so clips cut on frames stay frame-exact even where
/// Premiere stored a few stray ticks; anything else (audio cut on a sample) converts as is.
#[derive(Copy, Clone, Debug)]
pub struct Clock {
    pub rate: Rate,
}

impl Clock {
    pub fn new(rate: Rate) -> Clock {
        Clock { rate }
    }

    pub fn time(&self, ticks: i64) -> Time {
        let t = ticks_to_time(ticks);
        let fd = Time::from_frames(1, self.rate);
        let snapped = t.round_frame(self.rate);
        if (snapped - t).abs().0 * 100 <= fd.0 { snapped } else { t }
    }

    pub fn frame(&self) -> Time {
        Time::from_frames(1, self.rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_flick_is_360_ticks() {
        assert_eq!(TICKS_PER_FLICK, 360);
        assert_eq!(ticks_to_time(TICKS_PER_SECOND), Time(FLICKS_PER_SECOND));
        assert_eq!(ticks_to_time(360), Time(1));
        assert_eq!(ticks_to_time(179), Time(0));
        assert_eq!(ticks_to_time(180), Time(1));
        assert_eq!(ticks_to_time(-180), Time(0));
        assert_eq!(ticks_to_time(-181), Time(-1));
    }

    #[test]
    fn ntsc_frames_are_exact_at_23_976_and_29_97() {
        // 29.97: 8,475,667,200 ticks per frame.
        let r2997 = rate_from_ticks(8_475_667_200).unwrap();
        assert_eq!(r2997, Rate::FPS_29_97);
        // 23.976: 10,594,584,000 ticks per frame.
        let r23976 = rate_from_ticks(10_594_584_000).unwrap();
        assert_eq!(r23976, Rate::FPS_23_976);
        for n in [0i64, 1, 2, 29, 30, 1001, 1799, 17_982, 107_892, 1_000_000] {
            assert!(exact(n * 8_475_667_200));
            assert_eq!(ticks_to_time(n * 8_475_667_200), Time::from_frames(n, Rate::FPS_29_97), "29.97 frame {n}");
            assert!(exact(n * 10_594_584_000));
            assert_eq!(ticks_to_time(n * 10_594_584_000), Time::from_frames(n, Rate::FPS_23_976), "23.976 frame {n}");
            // And back.
            assert_eq!(time_to_ticks(Time::from_frames(n, Rate::FPS_29_97)), n * 8_475_667_200);
            assert_eq!(time_to_ticks(Time::from_frames(n, Rate::FPS_23_976)), n * 10_594_584_000);
        }
        // One hour of 29.97 is 107,892 frames and 3603.6 seconds.
        assert_eq!(ticks_to_time(107_892 * 8_475_667_200).frame(Rate::FPS_29_97), 107_892);
    }

    #[test]
    fn standard_rates() {
        assert_eq!(rate_from_ticks(8_467_200_000), Some(Rate::FPS_30));
        assert_eq!(rate_from_ticks(10_160_640_000), Some(Rate::FPS_25));
        assert_eq!(rate_from_ticks(10_584_000_000), Some(Rate::FPS_24));
        assert_eq!(rate_from_ticks(4_237_833_600), Some(Rate::FPS_59_94));
        assert_eq!(rate_from_ticks(4_233_600_000), Some(Rate::FPS_60));
        assert_eq!(sample_rate_from_ticks(5_292_000), Some(48_000));
        assert_eq!(sample_rate_from_ticks(5_760_000), Some(44_100));
        // A phone's 30.01 fps snaps to 30, like probing the file does.
        assert_eq!(rate_from_ticks(8_464_321_152), Some(Rate::FPS_30));
    }

    #[test]
    fn clock_snaps_stray_ticks_to_frames() {
        let c = Clock::new(Rate::FPS_29_97);
        // 1,011 ticks past frame 142 (seen on a real Premiere transition).
        assert_eq!(c.time(1_203_544_743_411), Time::from_frames(142, Rate::FPS_29_97));
        // A sample-accurate audio edit half a frame in stays put.
        let half = 142 * 8_475_667_200 + 4_237_833_600;
        assert_eq!(c.time(half), ticks_to_time(half));
    }
}
