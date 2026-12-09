//! The playback clock. Audio is the master while it plays; otherwise a monotonic wall clock
//! anchored at the last start, seek or speed change.

use crate::{AudioOut, TimeSource};
use razor_core::{FLICKS_PER_SECOND, Time};
use std::time::{Duration, Instant};

/// `TimeSource` over `std::time::Instant`.
pub struct SystemTime {
    origin: Instant,
}

impl SystemTime {
    pub fn new() -> SystemTime {
        SystemTime { origin: Instant::now() }
    }
}

impl Default for SystemTime {
    fn default() -> Self {
        SystemTime::new()
    }
}

impl TimeSource for SystemTime {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

pub(crate) fn dur_to_time(d: Duration) -> Time {
    Time((d.as_nanos() as i128 * FLICKS_PER_SECOND as i128 / 1_000_000_000) as i64)
}

pub(crate) fn time_to_dur(t: Time) -> Duration {
    let n = t.0.max(0) as i128 * 1_000_000_000 / FLICKS_PER_SECOND as i128;
    Duration::from_nanos(n as u64)
}

/// Where the playhead's time comes from right now.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ClockSource {
    #[default]
    Stopped,
    /// Monotonic wall clock (no audio, or audio can't play this speed).
    Wall,
    /// Audio was started and hasn't produced sound yet; the playhead holds at the start.
    AudioPending,
    /// The audio output's position.
    Audio,
}

/// How long to hold the playhead waiting for audio to start before running on the wall clock.
pub const AUDIO_START_TIMEOUT: Duration = Duration::from_millis(300);

#[derive(Clone, Debug)]
pub struct PlaybackClock {
    running: bool,
    anchor_wall: Duration,
    anchor_pos: Time,
    speed: f64,
    source: ClockSource,
    pending_since: Duration,
    last: Time,
    /// The audio output accepted this run, so its position is the clock whenever it has one.
    audio_master: bool,
}

impl Default for PlaybackClock {
    fn default() -> Self {
        PlaybackClock::new()
    }
}

impl PlaybackClock {
    pub fn new() -> PlaybackClock {
        PlaybackClock {
            running: false,
            anchor_wall: Duration::ZERO,
            anchor_pos: Time::ZERO,
            speed: 0.0,
            source: ClockSource::Stopped,
            pending_since: Duration::ZERO,
            last: Time::ZERO,
            audio_master: false,
        }
    }

    /// Start running from `pos` at `speed`. `audio_master` is what `AudioOut::play` returned.
    pub fn start(&mut self, now: Duration, pos: Time, speed: f64, audio_master: bool) {
        self.running = true;
        self.anchor_wall = now;
        self.anchor_pos = pos;
        self.speed = speed;
        self.last = pos;
        self.pending_since = now;
        self.audio_master = audio_master;
        self.source = if audio_master { ClockSource::AudioPending } else { ClockSource::Wall };
    }

    pub fn stop(&mut self, pos: Time) {
        self.running = false;
        self.source = ClockSource::Stopped;
        self.anchor_pos = pos;
        self.last = pos;
        self.speed = 0.0;
        self.audio_master = false;
    }

    pub fn running(&self) -> bool {
        self.running
    }
    pub fn source(&self) -> ClockSource {
        self.source
    }
    pub fn speed(&self) -> f64 {
        self.speed
    }

    fn fall_back_to_wall(&mut self, now: Duration) -> Time {
        self.source = ClockSource::Wall;
        self.anchor_wall = now;
        self.anchor_pos = self.last;
        self.last
    }

    /// The playhead now. Never moves against the play direction, so a jittery audio position
    /// can't make the picture step backwards.
    pub fn position(&mut self, now: Duration, audio: Option<&dyn AudioOut>) -> Time {
        if !self.running {
            return self.anchor_pos;
        }
        let raw = match self.source {
            ClockSource::AudioPending => match audio.and_then(|a| a.position()) {
                Some(p) => {
                    self.source = ClockSource::Audio;
                    p
                }
                None if now.saturating_sub(self.pending_since) >= AUDIO_START_TIMEOUT => self.fall_back_to_wall(now),
                None => self.anchor_pos,
            },
            ClockSource::Audio => match audio.and_then(|a| a.position()) {
                Some(p) => p,
                None => self.fall_back_to_wall(now),
            },
            // Sound that starts late (after the timeout) or comes back after a gap takes the
            // clock back; the direction clamp below holds the picture until it catches up.
            ClockSource::Wall => match audio.filter(|_| self.audio_master).and_then(|a| a.position()) {
                Some(p) => {
                    self.source = ClockSource::Audio;
                    p
                }
                None => self.anchor_pos + dur_to_time(now.saturating_sub(self.anchor_wall)).scale(self.speed),
            },
            ClockSource::Stopped => self.anchor_pos,
        };
        let p = if self.speed >= 0.0 { raw.max(self.last) } else { raw.min(self.last) };
        self.last = p;
        p
    }

    /// Wall time for the playhead to move `delta` (absolute) at the current speed.
    pub fn wall_for(&self, delta: Time) -> Duration {
        let s = self.speed.abs();
        if s <= 0.0 {
            return Duration::MAX;
        }
        time_to_dur(delta.abs().scale(1.0 / s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{ManualTime, SimAudio};
    use std::sync::Arc;

    #[test]
    fn wall_clock_runs_at_speed() {
        let mut c = PlaybackClock::new();
        c.start(Duration::from_secs(10), Time::from_secs(5.0), 2.0, false);
        assert_eq!(c.source(), ClockSource::Wall);
        let p = c.position(Duration::from_millis(10_500), None);
        assert_eq!(p, Time::from_secs(6.0));
        c.start(Duration::from_secs(20), Time::from_secs(5.0), -1.0, false);
        assert_eq!(c.position(Duration::from_millis(20_250), None), Time::from_secs(4.75));
    }

    #[test]
    fn audio_is_master_once_it_sounds() {
        let time = Arc::new(ManualTime::new());
        let audio = SimAudio::new(time.clone(), Duration::from_millis(40));
        let mut c = PlaybackClock::new();
        let from = Time::from_secs(1.0);
        assert!(audio.play(from, 1.0));
        c.start(time.now(), from, 1.0, true);
        // Before the first sample is audible the playhead holds at the start.
        time.advance(Duration::from_millis(20));
        assert_eq!(c.position(time.now(), Some(&audio)), from);
        assert_eq!(c.source(), ClockSource::AudioPending);
        time.advance(Duration::from_millis(60));
        let p = c.position(time.now(), Some(&audio));
        assert_eq!(c.source(), ClockSource::Audio);
        assert_eq!(p, from + Time::from_millis(40));
        // Audio stalls (device hiccup): the picture holds, never runs ahead.
        audio.set_stalled(true);
        time.advance(Duration::from_millis(100));
        assert_eq!(c.position(time.now(), Some(&audio)), from + Time::from_millis(40));
    }

    #[test]
    fn silent_audio_falls_back_to_wall() {
        let time = Arc::new(ManualTime::new());
        let audio = SimAudio::new(time.clone(), Duration::from_secs(100));
        let mut c = PlaybackClock::new();
        c.start(time.now(), Time::ZERO, 1.0, true);
        time.advance(AUDIO_START_TIMEOUT);
        assert_eq!(c.position(time.now(), Some(&audio)), Time::ZERO);
        assert_eq!(c.source(), ClockSource::Wall);
        time.advance(Duration::from_millis(500));
        assert_eq!(c.position(time.now(), Some(&audio)), Time::from_millis(500));
    }

    #[test]
    fn never_runs_backwards() {
        let time = Arc::new(ManualTime::new());
        let audio = SimAudio::new(time.clone(), Duration::ZERO);
        let mut c = PlaybackClock::new();
        audio.play(Time::from_secs(2.0), 1.0);
        c.start(time.now(), Time::from_secs(2.0), 1.0, true);
        time.advance(Duration::from_millis(100));
        let a = c.position(time.now(), Some(&audio));
        audio.nudge(-Time::from_millis(30));
        let b = c.position(time.now(), Some(&audio));
        assert_eq!(a, b);
    }

    /// A slow output (Bluetooth, a device waking up) that starts sounding after the timeout
    /// used to leave the clock on the wall for the rest of playback, so the picture ran ahead
    /// of the sound by the extra start-up time (and drifted from then on).
    #[test]
    fn late_audio_takes_the_clock_back() {
        let time = Arc::new(ManualTime::new());
        let latency = AUDIO_START_TIMEOUT + Duration::from_millis(200);
        let audio = SimAudio::new(time.clone(), latency);
        let mut c = PlaybackClock::new();
        assert!(audio.play(Time::ZERO, 1.0));
        c.start(time.now(), Time::ZERO, 1.0, true);
        time.advance(AUDIO_START_TIMEOUT);
        c.position(time.now(), Some(&audio));
        assert_eq!(c.source(), ClockSource::Wall);
        // Sound starts: the picture holds until the sound catches up, then follows it.
        let mut prev = Time::ZERO;
        for _ in 0..40 {
            time.advance(Duration::from_millis(50));
            let p = c.position(time.now(), Some(&audio));
            assert!(p >= prev);
            prev = p;
        }
        assert_eq!(c.source(), ClockSource::Audio);
        assert_eq!(c.position(time.now(), Some(&audio)), audio.position().unwrap());
    }
}
