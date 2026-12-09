//! Numbers for the debug overlay.

use crate::ClockSource;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// Frames presented in the last second.
    pub fps: f32,
    pub presented: u64,
    /// Display ticks whose frame wasn't ready in time (the previous frame stayed up).
    pub dropped: u64,
    /// Average decode request time, submit to result.
    pub decode_ms: f32,
    /// Average compositor time per frame on the render thread.
    pub render_ms: f32,
    /// Average time from planning a frame to having it composited. Lookahead depth follows it.
    pub latency_ms: f32,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub cache_frames: usize,
    pub cache_mb: f32,
    /// Frames the lookahead currently plans ahead.
    pub lookahead: usize,
    pub decodes_in_flight: usize,
    pub renders_in_flight: usize,
    /// Frames played from render-preview files.
    pub preview_frames: u64,
    pub clock: ClockSource,
    pub speed: f64,
    /// Render-preview job progress, 0..1, while one runs.
    pub preview_progress: Option<f32>,
    /// Resolution 1x playback draws at now (auto preview resolution lowers it while frames
    /// drop), and how many times it stepped down.
    pub preview_scale: f32,
    pub scale_steps: u32,
}

const RING: usize = 256;

pub(crate) struct StatsState {
    pub s: Stats,
    ring: [Duration; RING],
    head: usize,
    count: usize,
}

pub(crate) fn ewma(old: f32, new: f32, alpha: f32) -> f32 {
    if old == 0.0 { new } else { old + (new - old) * alpha }
}

impl StatsState {
    pub fn new() -> StatsState {
        StatsState { s: Stats::default(), ring: [Duration::ZERO; RING], head: 0, count: 0 }
    }

    pub fn on_present(&mut self, now: Duration) {
        self.s.presented += 1;
        self.ring[self.head] = now;
        self.head = (self.head + 1) % RING;
        self.count = (self.count + 1).min(RING);
    }

    /// Presented frames within the last second.
    pub fn fps(&self, now: Duration) -> f32 {
        let mut n = 0;
        for i in 0..self.count {
            let t = self.ring[(self.head + RING - 1 - i) % RING];
            if now.saturating_sub(t) > Duration::from_secs(1) {
                break;
            }
            n += 1;
        }
        n as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_counts_last_second() {
        let mut s = StatsState::new();
        for i in 0..90 {
            s.on_present(Duration::from_millis(i * 1000 / 30));
        }
        let now = Duration::from_millis(89 * 1000 / 30);
        assert_eq!(s.fps(now), 31.0);
        assert_eq!(s.fps(now + Duration::from_secs(5)), 0.0);
        assert_eq!(ewma(0.0, 10.0, 0.2), 10.0);
        assert_eq!(ewma(10.0, 20.0, 0.5), 15.0);
    }
}
