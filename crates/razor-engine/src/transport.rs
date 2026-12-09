//! The transport: play, pause, J/K/L shuttle, frame step, loop, play around, play in to out,
//! scrub, stop at the end. Pure state; the engine feeds it clock positions and applies its
//! decisions to the clock and the audio output.
//!
//! Shuttle follows Premiere: L plays forward and each extra L doubles the speed (1x, 2x, 4x,
//! 8x); J does the same backwards; pressing the other direction's key drops straight to 1x that
//! way; K pauses. Holding K and tapping J or L steps one frame; holding K and holding J or L
//! plays slowly (`SLOW_SPEED`) until either key is released.

use razor_core::{Rate, Time, TimeRange};
use std::time::Duration;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Paused,
    Playing,
    /// The user is dragging the playhead.
    Scrubbing,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ShuttleKey {
    J,
    K,
    L,
}

pub const SHUTTLE_SPEEDS: [f64; 4] = [1.0, 2.0, 4.0, 8.0];
/// K + J or K + L held.
pub const SLOW_SPEED: f64 = 0.25;
/// How long J or L must stay down with K held before a tap turns into slow play.
pub const HOLD_DELAY: Duration = Duration::from_millis(250);

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Advance {
    Continue,
    /// Looped: the playhead jumped from `from` to `to` and keeps playing.
    Wrapped { from: Time, to: Time },
    /// Reached the end (or the start going backwards, or the end of a play-around) and paused
    /// at `at`.
    Stopped { at: Time },
}

#[derive(Clone, Debug)]
struct Slow {
    dir: i32,
    pressed_at: Duration,
    active: bool,
}

#[derive(Clone, Debug)]
pub struct Transport {
    mode: Mode,
    pos: Time,
    speed: f64,
    level: i32,
    k_held: bool,
    slow: Option<Slow>,
    looping: bool,
    loop_range: Option<TimeRange>,
    active_loop: Option<TimeRange>,
    /// Play around: (return to, stop at).
    around: Option<(Time, Time)>,
    /// Play in to out: stop here.
    stop_at: Option<Time>,
    duration: Time,
    rate: Rate,
    mark_in: Option<Time>,
    mark_out: Option<Time>,
    /// Source monitor: play stops at the out mark (see `set_stop_at_out`).
    stop_at_out: bool,
    epoch: u64,
}

impl Transport {
    pub fn new(rate: Rate, duration: Time) -> Transport {
        Transport {
            mode: Mode::Paused,
            pos: Time::ZERO,
            speed: 0.0,
            level: 0,
            k_held: false,
            slow: None,
            looping: false,
            loop_range: None,
            active_loop: None,
            around: None,
            stop_at: None,
            duration: duration.max(Time::ZERO),
            rate,
            mark_in: None,
            mark_out: None,
            stop_at_out: false,
            epoch: 0,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }
    pub fn pos(&self) -> Time {
        self.pos
    }
    /// Signed speed; 0 unless playing.
    pub fn speed(&self) -> f64 {
        self.speed
    }
    pub fn playing(&self) -> bool {
        self.mode == Mode::Playing
    }
    pub fn looping(&self) -> bool {
        self.looping
    }
    pub fn duration(&self) -> Time {
        self.duration
    }
    pub fn rate(&self) -> Rate {
        self.rate
    }
    /// Bumped whenever the clock and audio must restart (play, pause, speed change, seek while
    /// playing, wrap, stop).
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn frame_dur(&self) -> Time {
        self.rate.frame_duration()
    }
    /// Start of the last frame.
    pub fn last_frame(&self) -> Time {
        if self.duration <= Time::ZERO {
            return Time::ZERO;
        }
        Time::from_frames((self.duration - Time(1)).frame(self.rate), self.rate)
    }

    /// The sequence or clip changed length, rate or marks.
    pub fn set_bounds(&mut self, duration: Time, rate: Rate, mark_in: Option<Time>, mark_out: Option<Time>) {
        self.duration = duration.max(Time::ZERO);
        self.rate = rate;
        self.mark_in = mark_in;
        self.mark_out = mark_out;
        if self.pos > self.duration {
            self.pos = self.duration;
            if self.playing() {
                self.epoch += 1;
            }
        }
        // Source monitor: an out mark set ahead of the playhead while it plays is where it stops.
        if self.playing() && self.stop_at_out && self.speed > 0.0 && self.around.is_none() {
            self.stop_at = self.mark_out.filter(|o| *o > Time::ZERO && *o <= self.duration && self.pos < *o);
        }
        if self.playing() {
            self.active_loop = self.compute_loop();
        }
    }

    /// Source monitor behaviour: Play from before the out mark stops at it, and Play at the
    /// out mark (or at the end) starts over from the in mark. The program monitor plays
    /// through its marks and starts over from the beginning.
    pub fn set_stop_at_out(&mut self, on: bool) {
        self.stop_at_out = on;
    }

    /// Where Play at the end starts over.
    fn restart_point(&self) -> Time {
        if self.stop_at_out {
            self.mark_in.filter(|i| *i < self.last_frame()).unwrap_or(Time::ZERO)
        } else {
            Time::ZERO
        }
    }

    /// Start of the last frame before `t`.
    fn frame_before(&self, t: Time) -> Time {
        if t <= Time::ZERO {
            return Time::ZERO;
        }
        Time::from_frames((t - Time(1)).frame(self.rate), self.rate)
    }

    /// Record where the clock is (engine, while playing). Doesn't restart anything.
    pub fn set_pos(&mut self, p: Time) {
        self.pos = p;
    }

    fn start(&mut self, speed: f64, level: i32) {
        self.mode = Mode::Playing;
        self.speed = speed;
        self.level = level;
        self.active_loop = self.compute_loop();
        self.epoch += 1;
    }

    fn halt(&mut self) {
        self.mode = Mode::Paused;
        self.speed = 0.0;
        self.level = 0;
        self.slow = None;
        self.around = None;
        self.stop_at = None;
        self.active_loop = None;
        self.epoch += 1;
    }

    fn loop_range_now(&self) -> TimeRange {
        let r = self.loop_range.unwrap_or(TimeRange::new(
            self.mark_in.unwrap_or(Time::ZERO),
            self.mark_out.unwrap_or(self.duration),
        ));
        let r = TimeRange::new(r.start.max(Time::ZERO), r.end.min(self.duration));
        if r.is_empty() { TimeRange::new(Time::ZERO, self.duration) } else { r }
    }

    fn compute_loop(&self) -> Option<TimeRange> {
        if !self.looping || self.duration <= Time::ZERO {
            return None;
        }
        if let Some(out) = self.stop_at {
            let r = TimeRange::new(self.mark_in.unwrap_or(Time::ZERO), out);
            return (!r.is_empty()).then_some(r);
        }
        let r = self.loop_range_now();
        // Playback that starts outside the loop range loops the whole sequence instead.
        let inside = r.contains(self.pos) || (self.speed < 0.0 && self.pos == r.end);
        Some(if inside { r } else { TimeRange::new(Time::ZERO, self.duration) })
    }

    fn end_bound(&self) -> Time {
        self.stop_at.unwrap_or(self.duration).min(self.duration)
    }

    fn clamp(&self, t: Time) -> Time {
        t.clamp(Time::ZERO, self.duration)
    }

    /// Space bar play: 1x forward. At the end it starts over from the beginning (the source
    /// monitor: from its in mark, and it stops at its out mark).
    pub fn play(&mut self) {
        self.around = None;
        self.stop_at = None;
        let out = self.mark_out.filter(|o| self.stop_at_out && *o > Time::ZERO && *o <= self.duration);
        if self.mode == Mode::Playing && self.speed == 1.0 {
            self.stop_at = out.filter(|o| self.pos < *o);
            self.active_loop = self.compute_loop();
            return;
        }
        match out {
            Some(o) if self.pos < o => {
                if self.pos >= self.frame_before(o) {
                    self.pos = self.restart_point();
                }
                self.stop_at = (self.pos < o).then_some(o);
            }
            _ => {
                if self.duration > Time::ZERO && self.pos >= self.last_frame() {
                    self.pos = if self.looping { self.loop_range_now().start } else { self.restart_point() };
                    self.stop_at = out.filter(|o| self.pos < *o);
                }
            }
        }
        self.start(1.0, 1);
    }

    pub fn pause(&mut self) {
        self.halt();
    }

    pub fn toggle(&mut self) {
        if self.playing() { self.pause() } else { self.play() }
    }

    pub fn press(&mut self, key: ShuttleKey, now: Duration) {
        match key {
            ShuttleKey::K => {
                self.k_held = true;
                if self.mode == Mode::Playing {
                    self.halt();
                }
            }
            ShuttleKey::J | ShuttleKey::L => {
                if self.mode == Mode::Scrubbing {
                    return;
                }
                let dir = if key == ShuttleKey::L { 1 } else { -1 };
                if self.k_held {
                    if self.mode == Mode::Playing {
                        self.halt();
                    }
                    self.step(dir as i64);
                    self.slow = Some(Slow { dir, pressed_at: now, active: false });
                    return;
                }
                let level = if self.mode == Mode::Playing && self.level.signum() == dir {
                    (self.level.abs() + 1).min(SHUTTLE_SPEEDS.len() as i32) * dir
                } else {
                    dir
                };
                self.around = None;
                self.stop_at = None;
                self.slow = None;
                self.start(dir as f64 * SHUTTLE_SPEEDS[level.unsigned_abs() as usize - 1], level);
            }
        }
    }

    pub fn release(&mut self, key: ShuttleKey, _now: Duration) {
        match key {
            ShuttleKey::K => {
                self.k_held = false;
                if self.slow.as_ref().is_some_and(|s| s.active) {
                    self.halt();
                }
                self.slow = None;
            }
            ShuttleKey::J | ShuttleKey::L => {
                let dir = if key == ShuttleKey::L { 1 } else { -1 };
                if let Some(s) = &self.slow {
                    if s.dir == dir {
                        if s.active {
                            self.halt();
                        }
                        self.slow = None;
                    }
                }
            }
        }
    }

    /// Turns a held K + J/L into slow play once `HOLD_DELAY` has passed. True when it started.
    pub fn update(&mut self, now: Duration) -> bool {
        let Some(s) = &mut self.slow else { return false };
        if s.active || now.saturating_sub(s.pressed_at) < HOLD_DELAY {
            return false;
        }
        s.active = true;
        let dir = s.dir;
        self.mode = Mode::Playing;
        self.speed = dir as f64 * SLOW_SPEED;
        self.level = 0;
        self.active_loop = self.compute_loop();
        self.epoch += 1;
        true
    }

    /// When `update` next needs to run.
    pub fn next_timer(&self, now: Duration) -> Option<Duration> {
        let s = self.slow.as_ref().filter(|s| !s.active)?;
        Some((s.pressed_at + HOLD_DELAY).saturating_sub(now))
    }

    /// Frame step (arrow keys). Pauses first.
    pub fn step(&mut self, frames: i64) {
        if self.mode == Mode::Scrubbing {
            return;
        }
        if self.mode == Mode::Playing {
            self.halt();
        }
        let f = self.pos.frame(self.rate) + frames;
        self.pos = Time::from_frames(f, self.rate).clamp(Time::ZERO, self.last_frame());
        self.epoch += 1;
    }

    /// Jump the playhead. Playback keeps going from there.
    pub fn seek(&mut self, t: Time) {
        self.pos = self.clamp(t);
        if self.mode == Mode::Playing {
            self.around = None;
            self.stop_at = None;
            self.active_loop = self.compute_loop();
            self.epoch += 1;
        }
    }

    pub fn set_loop(&mut self, on: bool) {
        self.looping = on;
        self.active_loop = if self.playing() { self.compute_loop() } else { None };
    }

    /// Explicit loop range; `None` loops mark in to mark out (or the whole sequence).
    pub fn set_loop_range(&mut self, r: Option<TimeRange>) {
        self.loop_range = r;
        if self.playing() {
            self.active_loop = self.compute_loop();
        }
    }

    /// Play from `pre` before the playhead to `post` after it, then go back to where it was.
    pub fn play_around(&mut self, pre: Time, post: Time) {
        let ret = self.pos;
        let end = (ret + post).min(self.duration);
        self.pos = (ret - pre).max(Time::ZERO);
        self.stop_at = None;
        self.slow = None;
        self.around = Some((ret, end));
        self.start(1.0, 1);
    }

    /// Play from mark in to mark out (or the whole sequence), then stop, or loop if looping.
    pub fn play_in_to_out(&mut self) {
        let a = self.mark_in.unwrap_or(Time::ZERO).clamp(Time::ZERO, self.duration);
        let b = self.mark_out.unwrap_or(self.duration).clamp(a, self.duration);
        self.pos = a;
        self.around = None;
        self.slow = None;
        self.stop_at = Some(b);
        self.start(1.0, 1);
    }

    pub fn scrub_begin(&mut self) {
        if self.mode == Mode::Scrubbing {
            return;
        }
        if self.mode == Mode::Playing {
            self.halt();
        }
        self.mode = Mode::Scrubbing;
        self.epoch += 1;
    }

    pub fn scrub_to(&mut self, t: Time) {
        if self.mode != Mode::Scrubbing {
            self.scrub_begin();
        }
        self.pos = self.clamp(t);
    }

    pub fn scrub_end(&mut self) {
        if self.mode == Mode::Scrubbing {
            self.mode = Mode::Paused;
            self.epoch += 1;
        }
    }

    /// Feed the clock position while playing; handles loop wrap and stopping.
    pub fn advance(&mut self, p: Time) -> Advance {
        if self.mode != Mode::Playing {
            return Advance::Continue;
        }
        if self.speed >= 0.0 {
            if let Some((ret, end)) = self.around {
                if p >= end {
                    self.halt();
                    self.pos = ret;
                    return Advance::Stopped { at: ret };
                }
            }
            if let Some(r) = self.active_loop {
                if p >= r.end {
                    let len = r.duration().0.max(1);
                    let to = r.start + Time((p - r.end).0 % len);
                    self.pos = to;
                    self.epoch += 1;
                    return Advance::Wrapped { from: p, to };
                }
            }
            let end = self.end_bound();
            if p >= end {
                let at = if end <= Time::ZERO {
                    Time::ZERO
                } else {
                    Time::from_frames((end - Time(1)).frame(self.rate), self.rate)
                };
                self.halt();
                self.pos = at;
                return Advance::Stopped { at };
            }
        } else {
            if let Some(r) = self.active_loop {
                if p < r.start {
                    let len = r.duration().0.max(1);
                    let to = (r.end - Time((r.start - p).0 % len) - Time(1)).max(r.start);
                    self.pos = to;
                    self.epoch += 1;
                    return Advance::Wrapped { from: p, to };
                }
            }
            if p <= Time::ZERO {
                self.halt();
                self.pos = Time::ZERO;
                return Advance::Stopped { at: Time::ZERO };
            }
        }
        self.pos = p;
        Advance::Continue
    }

    /// Where a position `t` the clock will reach later actually lands after loops, or `None`
    /// if playback stops before it. Lookahead uses this so loop starts are decoded in time.
    pub fn map_ahead(&self, t: Time) -> Option<Time> {
        if self.speed >= 0.0 {
            if let Some((_, end)) = self.around {
                if t >= end {
                    return None;
                }
            }
            if let Some(r) = self.active_loop {
                if t >= r.end {
                    return Some(r.start + Time((t - r.end).0 % r.duration().0.max(1)));
                }
            }
            (t < self.end_bound()).then_some(t)
        } else {
            if let Some(r) = self.active_loop {
                if t < r.start {
                    return Some((r.end - Time((r.start - t).0 % r.duration().0.max(1)) - Time(1)).max(r.start));
                }
            }
            (t >= Time::ZERO).then_some(t)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: f64) -> Time {
        Time::from_secs(s)
    }
    const MS: Duration = Duration::from_millis(1);

    fn tr() -> Transport {
        Transport::new(Rate::FPS_30, t(10.0))
    }

    #[test]
    fn jkl_shuttle_speeds() {
        let mut x = tr();
        x.seek(t(5.0));
        let mut speeds = Vec::new();
        for _ in 0..5 {
            x.press(ShuttleKey::L, Duration::ZERO);
            speeds.push(x.speed());
        }
        assert_eq!(speeds, [1.0, 2.0, 4.0, 8.0, 8.0]);
        x.press(ShuttleKey::J, Duration::ZERO);
        assert_eq!(x.speed(), -1.0);
        x.press(ShuttleKey::J, Duration::ZERO);
        x.press(ShuttleKey::J, Duration::ZERO);
        assert_eq!(x.speed(), -4.0);
        x.press(ShuttleKey::K, Duration::ZERO);
        assert_eq!(x.mode(), Mode::Paused);
        assert_eq!(x.speed(), 0.0);
        x.release(ShuttleKey::K, Duration::ZERO);
        x.press(ShuttleKey::L, Duration::ZERO);
        assert_eq!(x.speed(), 1.0);
    }

    #[test]
    fn k_tap_steps_and_hold_plays_slow() {
        let mut x = tr();
        x.seek(t(1.0));
        x.press(ShuttleKey::K, Duration::ZERO);
        x.press(ShuttleKey::L, 10 * MS);
        assert_eq!(x.pos(), t(1.0) + Rate::FPS_30.frame_duration());
        assert_eq!(x.mode(), Mode::Paused);
        x.release(ShuttleKey::L, 60 * MS);
        assert!(!x.update(400 * MS));
        assert_eq!(x.mode(), Mode::Paused);
        x.press(ShuttleKey::J, 500 * MS);
        assert_eq!(x.pos(), t(1.0));
        assert_eq!(x.next_timer(500 * MS), Some(HOLD_DELAY));
        assert!(!x.update(600 * MS));
        assert!(x.update(800 * MS));
        assert_eq!(x.speed(), -SLOW_SPEED);
        assert_eq!(x.mode(), Mode::Playing);
        x.release(ShuttleKey::K, 900 * MS);
        assert_eq!(x.mode(), Mode::Paused);
    }

    #[test]
    fn frame_step_clamps() {
        let mut x = tr();
        x.step(-3);
        assert_eq!(x.pos(), Time::ZERO);
        x.seek(t(9.99));
        x.step(5);
        assert_eq!(x.pos(), x.last_frame());
        assert_eq!(x.last_frame(), Time::from_frames(299, Rate::FPS_30));
        x.seek(t(5.0));
        x.play();
        x.set_pos(Time::from_frames(200, Rate::FPS_30) + Time(5));
        x.step(-1);
        assert_eq!(x.mode(), Mode::Paused);
        assert_eq!(x.pos(), Time::from_frames(199, Rate::FPS_30));
    }

    #[test]
    fn stops_at_end_and_start() {
        let mut x = tr();
        x.seek(t(9.0));
        x.play();
        assert_eq!(x.advance(t(9.5)), Advance::Continue);
        assert_eq!(x.advance(t(10.2)), Advance::Stopped { at: x.last_frame() });
        assert_eq!(x.mode(), Mode::Paused);
        // Play at the end starts over.
        x.play();
        assert_eq!(x.pos(), Time::ZERO);
        x.seek(t(0.5));
        x.press(ShuttleKey::J, Duration::ZERO);
        assert_eq!(x.advance(t(-0.1)), Advance::Stopped { at: Time::ZERO });
    }

    #[test]
    fn source_play_stops_at_out_and_starts_over_from_in() {
        let mut x = tr();
        x.set_stop_at_out(true);
        x.set_bounds(t(10.0), Rate::FPS_30, Some(t(2.0)), Some(t(4.0)));
        x.seek(t(3.0));
        x.play();
        let last_in = Time::from_frames(119, Rate::FPS_30);
        assert_eq!(x.advance(t(4.01)), Advance::Stopped { at: last_in });
        // Play again at the out mark: back to the in mark, stopping at the out again.
        x.play();
        assert_eq!(x.pos(), t(2.0));
        assert!(x.playing());
        assert_eq!(x.advance(t(4.0)), Advance::Stopped { at: last_in });
        // Past the out mark it plays to the end, and at the end it starts over from the in.
        x.seek(t(6.0));
        x.play();
        assert_eq!(x.advance(t(10.0)), Advance::Stopped { at: x.last_frame() });
        x.play();
        assert_eq!(x.pos(), t(2.0));
        // Without marks the end starts over from zero.
        x.pause();
        x.set_bounds(t(10.0), Rate::FPS_30, None, None);
        x.seek(t(10.0));
        x.play();
        assert_eq!(x.pos(), Time::ZERO);
        // An out mark set ahead of the playhead while it plays is where it stops.
        x.seek(t(1.0));
        x.set_bounds(t(10.0), Rate::FPS_30, None, Some(t(3.0)));
        assert_eq!(x.advance(t(3.0)), Advance::Stopped { at: Time::from_frames(89, Rate::FPS_30) });
    }

    #[test]
    fn program_play_at_end_starts_over_from_zero_through_marks() {
        let mut x = tr();
        x.set_bounds(t(10.0), Rate::FPS_30, Some(t(2.0)), Some(t(4.0)));
        x.seek(t(3.0));
        x.play();
        assert_eq!(x.advance(t(4.5)), Advance::Continue);
        assert_eq!(x.advance(t(10.0)), Advance::Stopped { at: x.last_frame() });
        x.play();
        assert_eq!(x.pos(), Time::ZERO);
        assert!(x.playing());
    }

    #[test]
    fn loops_mark_in_to_out() {
        let mut x = tr();
        x.set_bounds(t(10.0), Rate::FPS_30, Some(t(2.0)), Some(t(4.0)));
        x.set_loop(true);
        x.seek(t(3.0));
        x.play();
        assert_eq!(x.map_ahead(t(3.5)), Some(t(3.5)));
        assert_eq!(x.map_ahead(t(4.25)), Some(t(2.25)));
        let e = x.epoch();
        assert_eq!(x.advance(t(4.1)), Advance::Wrapped { from: t(4.1), to: t(2.1) });
        assert!(x.epoch() > e);
        assert_eq!(x.pos(), t(2.1));
        // Reverse wraps from the start of the range back to its end.
        x.press(ShuttleKey::J, Duration::ZERO);
        match x.advance(t(1.9)) {
            Advance::Wrapped { to, .. } => assert!(to < t(4.0) && to > t(3.8)),
            a => panic!("{a:?}"),
        }
        // Starting outside the range loops the whole sequence.
        x.pause();
        x.seek(t(6.0));
        x.play();
        assert_eq!(x.advance(t(5.0 + 5.0)), Advance::Wrapped { from: t(10.0), to: Time::ZERO });
    }

    #[test]
    fn play_around_returns() {
        let mut x = tr();
        x.seek(t(5.0));
        x.play_around(t(2.0), t(1.0));
        assert_eq!(x.pos(), t(3.0));
        assert!(x.playing());
        assert_eq!(x.map_ahead(t(6.0)), None);
        assert_eq!(x.advance(t(5.5)), Advance::Continue);
        assert_eq!(x.advance(t(6.01)), Advance::Stopped { at: t(5.0) });
        assert_eq!(x.pos(), t(5.0));
    }

    #[test]
    fn play_in_to_out_stops_at_out() {
        let mut x = tr();
        x.set_bounds(t(10.0), Rate::FPS_30, Some(t(1.0)), Some(t(2.0)));
        x.seek(t(7.0));
        x.play_in_to_out();
        assert_eq!(x.pos(), t(1.0));
        assert_eq!(x.advance(t(2.0)), Advance::Stopped { at: Time::from_frames(59, Rate::FPS_30) });
    }

    #[test]
    fn scrub_pauses_playback() {
        let mut x = tr();
        x.play();
        x.scrub_to(t(3.0));
        assert_eq!(x.mode(), Mode::Scrubbing);
        x.press(ShuttleKey::L, Duration::ZERO);
        assert_eq!(x.mode(), Mode::Scrubbing);
        x.scrub_to(t(30.0));
        assert_eq!(x.pos(), t(10.0));
        x.scrub_end();
        assert_eq!(x.mode(), Mode::Paused);
    }
}
