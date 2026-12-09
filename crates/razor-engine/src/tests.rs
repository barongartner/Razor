//! Engine tests. Most run the engine core on a simulated clock (1 ms steps) with a simulated
//! decode pool, a serial render "thread" with fixed latency, and an audio output whose sample
//! clock runs on the same clock, so timing assertions are exact and repeatable. The last tests
//! run the real threaded `Engine`.

use crate::mock::*;
use crate::render::{RenderDone, RenderQueue, RenderRequest, run_job};
use crate::sched::{Cmd, Core, CoreParts, Internal, Published};
use crate::*;
use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use razor_core::*;
use std::sync::atomic::Ordering;

const MS: Duration = Duration::from_millis(1);
type Out = Arc<MockOutput>;

fn secs(s: f64) -> Time {
    Time::from_secs(s)
}
fn frame_t(f: i64) -> Time {
    Time::from_frames(f, Rate::FPS_30)
}
fn fd() -> Time {
    Rate::FPS_30.frame_duration()
}

struct SimCfg {
    workers: usize,
    accurate: Duration,
    fast: Duration,
    render: Duration,
    audio: Option<Duration>,
    encoders: bool,
    play_scale: f32,
    paused_scale: f32,
    around: (Time, Time),
}

impl Default for SimCfg {
    fn default() -> Self {
        SimCfg {
            workers: 2,
            accurate: 5 * MS,
            fast: 2 * MS,
            render: 3 * MS,
            audio: Some(30 * MS),
            encoders: false,
            play_scale: 1.0,
            paused_scale: 1.0,
            around: (secs(2.0), secs(2.0)),
        }
    }
}

/// What was on screen and what the audio said, sampled every simulated millisecond.
#[derive(Clone, Copy, Debug)]
struct Sample {
    now: Duration,
    playing: bool,
    audio: Option<Time>,
    shown: Option<Time>,
}

struct Sim {
    time: Arc<ManualTime>,
    dec: Arc<SimDecoder>,
    audio: Option<Arc<SimAudio>>,
    core: Core<SimDecoder, Out>,
    comp: MockCompositor,
    queue: RenderQueue<MockFrame, Out>,
    dec_rx: Receiver<DecodeResult<MockFrame>>,
    ren_rx: Receiver<RenderDone<Out>>,
    int_rx: Receiver<Internal>,
    render_latency: Duration,
    rendering: Option<(Duration, RenderDone<Out>, Sender<RenderDone<Out>>)>,
    shared: Arc<Mutex<Published<Out>>>,
    wake_at: Option<Duration>,
    encoded: EncodedLog,
    /// Each new presented frame: (when, frame time, exact).
    shown: Vec<(Duration, Time, bool)>,
    samples: Vec<Sample>,
    last_ptr: usize,
}

impl Sim {
    fn new(cfg: SimCfg) -> Sim {
        let time = Arc::new(ManualTime::new());
        time.set(Duration::from_secs(1));
        let dec = SimDecoder::new(time.clone(), cfg.workers, cfg.accurate, cfg.fast);
        let audio = cfg.audio.map(|l| Arc::new(SimAudio::new(time.clone(), l)));
        let (render, queue) = RenderQueue::channel();
        let (decode_tx, dec_rx) = unbounded();
        let (render_tx, ren_rx) = unbounded();
        let (internal_tx, int_rx) = unbounded();
        let shared = Arc::new(Mutex::new(Published::default()));
        let factory = MockEncoderFactory::default();
        let encoded = factory.log.clone();
        let core = Core::new(CoreParts {
            time: time.clone(),
            decoder: dec.clone(),
            render,
            audio: audio.clone().map(|a| a as Arc<dyn AudioOut>),
            encoders: cfg.encoders.then(|| Arc::new(factory) as Arc<dyn PreviewEncoderFactory<Out>>),
            decode_tx,
            render_tx,
            internal_tx,
            publish: shared.clone(),
            on_present: None,
            cache_bytes: 1 << 30,
            play_scale: cfg.play_scale,
            paused_scale: cfg.paused_scale,
            around: cfg.around,
        });
        Sim {
            time,
            dec,
            audio,
            core,
            comp: MockCompositor::default(),
            queue,
            dec_rx,
            ren_rx,
            int_rx,
            render_latency: cfg.render,
            rendering: None,
            shared,
            wake_at: None,
            encoded,
            shown: Vec::new(),
            samples: Vec::new(),
            last_ptr: 0,
        }
    }

    fn with_project(cfg: SimCfg, p: &Project, seq: SequenceId) -> Sim {
        let mut s = Sim::new(cfg);
        s.cmd(Cmd::SetProject(Arc::new(p.clone())));
        s.cmd(Cmd::SetTarget(Some(Target::Sequence(seq))));
        s
    }

    fn now(&self) -> Duration {
        self.time.now()
    }

    fn after_tick(&mut self) {
        let now = self.now();
        self.wake_at = self.core.next_wake(now).map(|d| now + d);
    }

    fn record(&mut self) {
        let now = self.now();
        let (latest, mode) = {
            let p = self.shared.lock();
            (p.latest.clone(), p.mode)
        };
        if let Some(l) = &latest {
            let ptr = Arc::as_ptr(&l.frame) as usize;
            if ptr != self.last_ptr {
                self.last_ptr = ptr;
                self.shown.push((now, l.time, l.exact));
            }
        }
        self.samples.push(Sample {
            now,
            playing: mode == Mode::Playing,
            audio: self.audio.as_ref().and_then(|a| a.position()),
            shown: latest.as_ref().map(|l| l.time),
        });
    }

    fn cmd(&mut self, c: Cmd) {
        self.core.command(c);
        self.core.tick();
        self.after_tick();
        self.start_render();
        self.record();
    }

    fn start_render(&mut self) {
        if self.rendering.is_none() {
            if let Some(RenderRequest { tag, job, reply }) = self.queue.try_recv() {
                let result = run_job(&mut self.comp, job);
                let done = RenderDone { tag, result, took: self.render_latency };
                self.rendering = Some((self.now() + self.render_latency, done, reply));
            }
        }
    }

    fn step(&mut self) {
        self.time.advance(MS);
        let now = self.now();
        self.dec.pump();
        let mut events = false;
        while let Ok(r) = self.dec_rx.try_recv() {
            self.core.on_decoded(r);
            events = true;
        }
        if self.rendering.as_ref().is_some_and(|(at, _, _)| *at <= now) {
            let (_, done, reply) = self.rendering.take().unwrap();
            let _ = reply.send(done);
        }
        while let Ok(d) = self.ren_rx.try_recv() {
            self.core.on_rendered(d);
            events = true;
        }
        while let Ok(m) = self.int_rx.try_recv() {
            self.core.on_internal(m);
            events = true;
        }
        if events || self.wake_at.is_some_and(|w| now >= w) {
            self.core.tick();
            self.after_tick();
        }
        self.start_render();
        self.record();
    }

    fn run(&mut self, d: Duration) {
        let end = self.now() + d;
        while self.now() < end {
            self.step();
        }
    }

    /// Run until `f` holds (at most `limit`). Returns the simulated time it took.
    fn run_until(&mut self, limit: Duration, mut f: impl FnMut(&Sim) -> bool) -> Option<Duration> {
        let start = self.now();
        while self.now() < start + limit {
            if f(self) {
                return Some(self.now() - start);
            }
            self.step();
        }
        f(self).then(|| self.now() - start)
    }

    fn pub_state<T>(&self, f: impl FnOnce(&Published<Out>) -> T) -> T {
        f(&self.shared.lock())
    }
    fn latest(&self) -> Option<Presented<Out>> {
        self.shared.lock().latest.clone()
    }
    fn stats(&self) -> Stats {
        self.shared.lock().stats.clone()
    }
    /// Tick now and read the playhead (published values are otherwise as of the last tick).
    fn playhead_now(&mut self) -> Time {
        self.core.tick();
        self.after_tick();
        self.pub_state(|p| p.playhead)
    }
    fn renders(&self) -> usize {
        self.comp.renders.load(Ordering::Relaxed)
    }
}

fn opacity(p: &mut Project, seq: SequenceId, clip: usize, v: f64) {
    let item = p.sequence(seq).unwrap().video_tracks[0].items[clip].clone();
    let e = item.effect("razor.opacity").unwrap().id;
    p.set_param(seq, item.id, e, "opacity", Value::Float(v), None).unwrap();
    p.revision += 1;
}

// ---------------------------------------------------------------------------------------------

#[test]
fn paused_frame_shows_and_neighbours_prefetch() {
    let (p, media, seq) = test_project(2);
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.cmd(Cmd::Seek(secs(1.0)));
    let took = s.run_until(100 * MS, |s| s.latest().is_some_and(|l| l.time == secs(1.0))).expect("frame shows");
    assert!(took <= 12 * MS, "paused frame took {took:?}");
    let l = s.latest().unwrap();
    assert!(l.exact);
    assert_eq!(l.frame.layers.len(), 1);
    assert_eq!(l.frame.layers[0].media, Some(media[0]));
    assert_eq!(l.frame.layers[0].pts, Some(secs(1.0)));
    s.run(50 * MS);
    let times: Vec<Time> = s.dec.submitted().iter().map(|r| r.time).collect();
    assert!(times.contains(&(secs(1.0) + fd())) && times.contains(&(secs(1.0) - fd())), "{times:?}");
    // Nothing else to do while idle.
    assert_eq!(s.core.next_wake(s.now()), None);
}

#[test]
fn plays_every_frame_in_sync_when_decode_keeps_up() {
    let (p, _, seq) = test_project(3);
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.run(30 * MS);
    s.cmd(Cmd::Play);
    s.run(Duration::from_secs(2));
    let st = s.stats();
    assert_eq!(st.dropped, 0, "{st:?}");
    assert_eq!(st.clock, ClockSource::Audio);
    // 2 s minus 30 ms output latency at 30 fps.
    let distinct = s.shown.iter().filter(|x| x.0 > Duration::from_millis(1040)).count();
    assert!((57..=60).contains(&distinct), "{distinct} frames");
    for w in s.shown.windows(2) {
        assert_eq!(w[1].1 - w[0].1, fd(), "frames in order, none skipped");
    }
    for x in &s.samples {
        if let (true, Some(a), Some(v)) = (x.playing, x.audio, x.shown) {
            assert!(v <= a, "video ahead of audio at {:?}: {v} > {a}", x.now);
            assert!(a - v < fd() + Time::from_millis(2), "video late at {:?}: {v} vs {a}", x.now);
        }
    }
    assert_eq!(s.audio.as_ref().unwrap().plays(), vec![(Time::ZERO, 1.0)]);
    assert!(st.fps >= 29.0, "{st:?}");
}

#[test]
fn slow_decode_drops_frames_but_never_drifts() {
    let (p, _, seq) = test_project(3);
    // Two workers at 100 ms a frame: 20 fps of decode for a 30 fps sequence.
    let cfg = SimCfg { accurate: 100 * MS, ..Default::default() };
    let mut s = Sim::with_project(cfg, &p, seq);
    s.run(300 * MS);
    let t0 = s.now();
    s.cmd(Cmd::Play);
    s.run(Duration::from_secs(4));
    let st = s.stats();
    let audio = s.audio.as_ref().unwrap().position().unwrap();
    // Audio kept going at 1x the whole time.
    assert!((audio - (secs(4.0) - Time::from_millis(30))).abs() <= Time::from_millis(2), "audio at {audio}");
    assert!(st.dropped >= 20, "{st:?}");
    let shown_while_playing = s.shown.iter().filter(|x| x.0 > t0).count();
    if std::env::var_os("RAZOR_ENGINE_DEBUG").is_some() {
        eprintln!("{st:?}");
        eprintln!("submitted {} delivered {} cancelled {}", s.dec.submitted().len(), s.dec.delivered().len(), s.dec.cancelled().len());
        let sh: Vec<(u128, i64)> = s.shown.iter().map(|x| (x.0.saturating_sub(t0).as_millis(), x.1.frame(Rate::FPS_30))).collect();
        eprintln!("shown {sh:?}");
        let sub: Vec<(i64, u64)> = s.dec.submitted().iter().map(|r| (r.time.frame(Rate::FPS_30), r.id)).collect();
        eprintln!("submitted {sub:?}");
    }
    assert!(shown_while_playing >= 50, "only {shown_while_playing} frames made it");
    let mut worst_late = Time::ZERO;
    for x in &s.samples {
        if let (true, Some(a), Some(v)) = (x.playing, x.audio, x.shown) {
            assert!(v <= a, "video ahead of audio at {:?}", x.now);
            if x.now > t0 + Duration::from_secs(2) {
                worst_late = worst_late.max(a - v);
            }
        }
    }
    // Bounded lag in the second half: no drift.
    assert!(worst_late <= fd().scale(4.0), "lag {worst_late}");
    assert!(!s.pub_state(|p| p.heavy.clone()).is_empty());
    assert!(st.latency_ms > 90.0 && st.lookahead > 6, "{st:?}");
}

#[test]
fn dropping_playback_lowers_the_preview_resolution() {
    let (p, _, seq) = test_project(12);
    // Decode keeps up but compositing doesn't: 45 ms a frame for a 30 fps sequence.
    let cfg = SimCfg { render: 45 * MS, ..Default::default() };
    let mut s = Sim::with_project(cfg, &p, seq);
    s.run(300 * MS);
    s.cmd(Cmd::Play);
    s.run(Duration::from_secs(4));
    let st = s.stats();
    assert!(st.scale_steps >= 1 && st.preview_scale < 1.0, "{st:?}");
    let late = s.latest().unwrap();
    assert!(late.frame.scale < 1.0, "playing frames come out smaller: {}", late.frame.scale);
    // Compositing gets cheap again: after a few seconds without a drop it steps back up.
    s.render_latency = 3 * MS;
    s.run(Duration::from_secs(12));
    let up = s.stats();
    assert!(up.preview_scale > st.preview_scale, "{up:?}");
    // Paused frames are full size.
    s.cmd(Cmd::Pause);
    s.run(200 * MS);
    assert_eq!(s.latest().unwrap().frame.scale, 1.0);
    // A new scale setting starts over from it.
    s.cmd(Cmd::SetScale { playing: 1.0, paused: 1.0 });
    s.cmd(Cmd::Seek(Time::ZERO));
    s.cmd(Cmd::Play);
    s.run(100 * MS);
    assert_eq!(s.stats().preview_scale, 1.0);
}

#[test]
fn decode_bound_drops_keep_the_preview_resolution() {
    let (p, _, seq) = test_project(3);
    // Two workers at 100 ms a frame: decoding is late, compositing isn't. A smaller picture
    // wouldn't decode any faster, so the resolution stays.
    let cfg = SimCfg { accurate: 100 * MS, ..Default::default() };
    let mut s = Sim::with_project(cfg, &p, seq);
    s.run(300 * MS);
    s.cmd(Cmd::Play);
    s.run(Duration::from_secs(4));
    let st = s.stats();
    assert!(st.dropped >= 20, "{st:?}");
    assert_eq!((st.scale_steps, st.preview_scale), (0, 1.0), "{st:?}");
}

#[test]
fn smooth_playback_keeps_the_preview_resolution() {
    let (p, _, seq) = test_project(3);
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.run(30 * MS);
    s.cmd(Cmd::Play);
    s.run(Duration::from_secs(3));
    let st = s.stats();
    assert_eq!((st.scale_steps, st.preview_scale, st.dropped), (0, 1.0, 0), "{st:?}");
}

#[test]
fn seek_cancels_stale_work() {
    let (p, _, seq) = test_project(4);
    let cfg = SimCfg { workers: 1, accurate: 200 * MS, ..Default::default() };
    let mut s = Sim::with_project(cfg, &p, seq);
    s.cmd(Cmd::Play);
    s.run(500 * MS);
    let outstanding = s.dec.outstanding();
    assert!(!outstanding.is_empty(), "lookahead has work out");
    let before = s.dec.submitted().len();
    s.cmd(Cmd::Seek(secs(6.0)));
    // Everything for the old place is cancelled (the decoder may still finish what a worker
    // already runs; its result is ignored).
    let cancelled = s.dec.cancelled();
    for id in &outstanding {
        assert!(cancelled.contains(id), "request {id} not cancelled");
    }
    // New requests are for the new place only (source time 0 onwards of clip 4).
    let after: Vec<DecodeRequest> = s.dec.submitted()[before..].to_vec();
    assert!(!after.is_empty());
    assert!(after.iter().all(|r| r.path.contains("Clip 4")), "{after:?}");
    let t_seek = s.now();
    s.run(Duration::from_secs(1));
    let post: Vec<Time> = s.shown.iter().filter(|x| x.0 > t_seek).map(|x| x.1).collect();
    assert!(!post.is_empty());
    assert!(post.iter().all(|t| *t >= secs(6.0)), "stale frame shown after seek: {post:?}");
}

#[test]
fn cache_survives_edits_that_dont_touch_a_frame() {
    let (mut p, _, seq) = test_project(3);
    let mut s = Sim::with_project(SimCfg { audio: None, ..Default::default() }, &p, seq);
    s.cmd(Cmd::Play);
    s.run(Duration::from_millis(6300));
    assert_eq!(s.pub_state(|p| p.mode), Mode::Paused, "stopped at the end");
    assert_eq!(s.pub_state(|p| p.playhead), frame_t(179));
    let first = s.renders();
    assert!((180..=182).contains(&first), "{first}");

    // Same content, new revision: everything replays from the cache.
    let mut q = p.clone();
    q.name = "Renamed".into();
    q.revision += 1;
    s.cmd(Cmd::SetProject(Arc::new(q)));
    s.cmd(Cmd::Seek(Time::ZERO));
    s.cmd(Cmd::Play);
    s.run(Duration::from_millis(6300));
    assert_eq!(s.renders(), first, "nothing re-rendered");
    assert_eq!(s.stats().dropped, 0);

    // Change clip 3 only (4 to 6 s): just its 60 frames render again.
    opacity(&mut p, seq, 2, 50.0);
    s.cmd(Cmd::SetProject(Arc::new(p.clone())));
    s.cmd(Cmd::Seek(Time::ZERO));
    s.cmd(Cmd::Play);
    s.run(Duration::from_millis(6300));
    let again = s.renders() - first;
    assert!((60..=61).contains(&again), "{again} re-renders");
}

#[test]
fn shuttle_speeds_and_reverse() {
    let (p, _, seq) = test_project(5);
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.cmd(Cmd::Seek(secs(1.0)));
    s.run(20 * MS);
    s.cmd(Cmd::Key(ShuttleKey::L, true));
    s.cmd(Cmd::Key(ShuttleKey::L, false));
    s.run(300 * MS);
    s.cmd(Cmd::Key(ShuttleKey::L, true));
    assert_eq!(s.pub_state(|p| p.speed), 2.0);
    let a = s.playhead_now();
    let t2 = s.now();
    s.run(500 * MS);
    let b = s.playhead_now();
    // 2x for 0.5 s, minus the audio restart latency.
    assert!((b - a - secs(1.0)).abs() <= Time::from_millis(70), "{a} -> {b}");
    let at2: Vec<Time> = s.shown.iter().filter(|x| x.0 > t2 + 60 * MS).map(|x| x.1).collect();
    for w in at2.windows(2) {
        assert_eq!(w[1] - w[0], fd().scale(2.0), "2x shows every other frame");
    }
    s.cmd(Cmd::Key(ShuttleKey::L, true));
    s.cmd(Cmd::Key(ShuttleKey::L, true));
    assert_eq!(s.pub_state(|p| p.speed), 8.0);
    let n_req = s.dec.submitted().len();
    let a = s.playhead_now();
    let t8 = s.now();
    s.run(400 * MS);
    let b = s.playhead_now();
    assert!((b - a - secs(3.2)).abs() <= Time::from_millis(30), "8x on the wall clock: {a} -> {b}");
    assert_eq!(s.stats().clock, ClockSource::Wall, "audio can't do 8x");
    assert!(s.dec.submitted()[n_req..].iter().all(|r| r.mode == DecodeMode::Fast));
    let at8: Vec<Time> = s.shown.iter().filter(|x| x.0 > t8).map(|x| x.1).collect();
    assert!(at8.len() >= 8, "{at8:?}");
    for w in at8.windows(2) {
        assert_eq!((w[1] - w[0]).0 % fd().scale(8.0).0, 0, "8x lands on every 8th frame");
    }
    s.cmd(Cmd::Key(ShuttleKey::J, true));
    assert_eq!(s.pub_state(|p| p.speed), -1.0);
    let a = s.pub_state(|p| p.playhead);
    s.run(300 * MS);
    let b = s.pub_state(|p| p.playhead);
    assert!(b < a && a - b > Time::from_millis(200), "reverse: {a} -> {b}");
    let plays: Vec<f64> = s.audio.as_ref().unwrap().plays().iter().map(|x| x.1).collect();
    assert_eq!(plays, vec![1.0, 2.0, 4.0, 8.0, -1.0]);
    s.cmd(Cmd::Key(ShuttleKey::K, true));
    assert_eq!(s.pub_state(|p| p.mode), Mode::Paused);
    assert!(!s.audio.as_ref().unwrap().is_playing());
}

#[test]
fn scrub_drops_intermediate_positions_and_lands_exact() {
    let (p, _, seq) = test_project(3);
    let cfg = SimCfg { fast: 15 * MS, accurate: 30 * MS, ..Default::default() };
    let mut s = Sim::with_project(cfg, &p, seq);
    s.run(100 * MS);
    let n0 = s.dec.submitted().len();
    for i in 0..100 {
        s.cmd(Cmd::ScrubTo(Time::from_millis(i * 40)));
        s.run(2 * MS);
    }
    let during: Vec<DecodeRequest> = s.dec.submitted()[n0..].to_vec();
    assert!(during.len() <= 14, "{} requests for 100 positions", during.len());
    assert!(during.iter().all(|r| r.mode == DecodeMode::Fast));
    let shown_during = s.shown.iter().filter(|x| !x.2).count();
    assert!(shown_during >= 6, "scrub showed {shown_during} frames");
    let end = Time::from_millis(99 * 40);
    s.cmd(Cmd::ScrubEnd);
    let target = end.floor_frame(Rate::FPS_30);
    let took = s.run_until(200 * MS, |s| s.latest().is_some_and(|l| l.exact && l.time == target)).expect("exact frame");
    assert!(took < 50 * MS, "release to exact frame took {took:?}");
    let l = s.latest().unwrap();
    assert_eq!(l.frame.layers[0].pts, Some(target - secs(2.0)), "clip 2 source time, decoded exactly");
}

#[test]
fn scrub_over_cached_frames_is_instant() {
    let (p, _, seq) = test_project(1);
    let mut s = Sim::with_project(SimCfg { audio: None, ..Default::default() }, &p, seq);
    s.cmd(Cmd::Play);
    s.run(Duration::from_millis(1000));
    s.cmd(Cmd::Pause);
    let n = s.dec.submitted().len();
    for f in (0..25).rev() {
        s.cmd(Cmd::ScrubTo(frame_t(f)));
        let l = s.latest().unwrap();
        assert_eq!((l.time, l.exact), (frame_t(f), true), "frame {f} straight from the cache");
    }
    assert_eq!(s.dec.submitted().len(), n);
}

#[test]
fn loop_playback_wraps_without_dropping() {
    let (p, _, seq) = test_project(2);
    let mut s = Sim::with_project(SimCfg { audio: None, ..Default::default() }, &p, seq);
    s.cmd(Cmd::SetLoopRange(Some(TimeRange::new(secs(1.0), secs(2.0)))));
    s.cmd(Cmd::SetLoop(true));
    s.cmd(Cmd::Seek(secs(1.5)));
    s.run(30 * MS);
    let t0 = s.now();
    s.cmd(Cmd::Play);
    s.run(Duration::from_millis(2200));
    let st = s.stats();
    assert_eq!(st.dropped, 0, "{st:?}");
    let ph = s.pub_state(|p| p.playhead);
    assert!(ph >= secs(1.0) && ph < secs(2.0), "{ph}");
    let shown: Vec<Time> = s.shown.iter().filter(|x| x.0 > t0).map(|x| x.1).collect();
    assert!(shown.iter().all(|t| *t >= secs(1.0) && *t < secs(2.0)));
    let wraps = shown.windows(2).filter(|w| w[1] < w[0]).count();
    assert_eq!(wraps, 2, "wrapped twice in 2.2 s");
}

#[test]
fn loop_with_audio_restarts_audio_at_the_loop_start() {
    let (p, _, seq) = test_project(2);
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.cmd(Cmd::SetLoopRange(Some(TimeRange::new(secs(1.0), secs(1.5)))));
    s.cmd(Cmd::SetLoop(true));
    s.cmd(Cmd::Seek(secs(1.0)));
    s.cmd(Cmd::Play);
    s.run(Duration::from_millis(1200));
    let plays = s.audio.as_ref().unwrap().plays();
    assert!(plays.len() >= 3, "{plays:?}");
    assert!(plays[1..].iter().all(|(t, sp)| *t >= secs(1.0) && *t < secs(1.0) + Time::from_millis(40) && *sp == 1.0), "{plays:?}");
}

#[test]
fn play_around_returns_to_the_playhead() {
    let (p, _, seq) = test_project(3);
    let cfg = SimCfg { around: (secs(0.5), secs(0.5)), ..Default::default() };
    let mut s = Sim::with_project(cfg, &p, seq);
    s.cmd(Cmd::Seek(secs(3.0)));
    s.run(20 * MS);
    let t0 = s.now();
    s.cmd(Cmd::PlayAround);
    assert_eq!(s.pub_state(|p| p.playhead), secs(2.5));
    s.run(Duration::from_millis(1200));
    assert_eq!(s.pub_state(|p| (p.mode, p.playhead)), (Mode::Paused, secs(3.0)));
    let shown: Vec<Time> = s.shown.iter().filter(|x| x.0 > t0).map(|x| x.1).collect();
    assert!(shown.first().is_some_and(|t| *t <= secs(2.6)));
    assert_eq!(*shown.last().unwrap(), secs(3.0));
    assert!(shown.iter().any(|t| *t > secs(3.4)));
}

#[test]
fn proxies_play_when_done_and_mode_allows() {
    let (mut p, media, seq) = test_project(1);
    p.media_mut(media[0]).unwrap().proxy =
        Some(Proxy { path: r"F:\Space\Razor\Proxies\Clip 1.mp4".into(), width: 540, height: 960, status: JobStatus::Done });
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.cmd(Cmd::Seek(secs(0.5)));
    s.run(50 * MS);
    assert!(s.dec.submitted().iter().all(|r| r.path.contains("Proxies")));
    assert_eq!(s.latest().unwrap().frame.layers[0].path.as_deref(), Some(r"F:\Space\Razor\Proxies\Clip 1.mp4"));
    let n = s.dec.submitted().len();
    p.settings.proxy_mode = ProxyMode::Off;
    p.revision += 1;
    s.cmd(Cmd::SetProject(Arc::new(p.clone())));
    s.run(50 * MS);
    let after = &s.dec.submitted()[n..];
    assert!(!after.is_empty() && after.iter().all(|r| r.path.contains("TestMedia")), "originals after switching proxies off");
    assert!(s.latest().unwrap().frame.layers[0].path.as_deref().unwrap().contains("TestMedia"));
}

#[test]
fn offline_media_renders_a_slate_without_decoding() {
    let (mut p, media, seq) = test_project(1);
    p.media_mut(media[0]).unwrap().offline = true;
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.run(30 * MS);
    assert!(s.dec.submitted().is_empty());
    let l = s.latest().expect("slate frame");
    assert_eq!(l.frame.layers[0].pts, None);
}

#[test]
fn source_monitor_plays_one_file() {
    let (p, media, _) = test_project(1);
    let mut s = Sim::new(SimCfg { paused_scale: 0.5, ..Default::default() });
    s.cmd(Cmd::SetProject(Arc::new(p.clone())));
    s.cmd(Cmd::SetTarget(Some(Target::Source(media[0]))));
    s.run(20 * MS);
    let l = s.latest().unwrap();
    assert!(l.frame.single);
    assert_eq!((l.frame.width, l.frame.height), (540, 960));
    assert_eq!(l.time, Time::ZERO);
    assert_eq!(s.pub_state(|p| p.duration), secs(10.0));
    s.cmd(Cmd::Seek(secs(9.8)));
    s.cmd(Cmd::Play);
    s.run(Duration::from_millis(400));
    assert_eq!(s.pub_state(|p| (p.mode, p.playhead)), (Mode::Paused, frame_t(299)), "stops at the last frame");
    assert_eq!(s.latest().unwrap().time, frame_t(299));
    assert!(s.comp.singles.load(Ordering::Relaxed) >= 5);
    assert_eq!(s.renders(), 0, "no compositor graph renders for a source clip");
}

#[test]
fn render_previews_play_from_the_file_until_an_edit() {
    let (mut p, _, seq) = test_project(2);
    let dir = test_dir("previews-play");
    let _ = std::fs::remove_dir_all(&dir);
    p.settings.cache_dir = dir.to_string_lossy().into_owned();
    let mut s = Sim::with_project(SimCfg { encoders: true, audio: None, ..Default::default() }, &p, seq);
    s.cmd(Cmd::RenderPreviews(Some(TimeRange::new(secs(0.5), secs(1.5)))));
    let t_end = std::time::Instant::now() + Duration::from_secs(5);
    while s.pub_state(|p| p.rendered.is_empty()) && std::time::Instant::now() < t_end {
        s.run(5 * MS);
        std::thread::sleep(Duration::from_millis(1));
    }
    let rendered = s.pub_state(|p| p.rendered.clone());
    assert_eq!(rendered, vec![TimeRange::new(secs(0.5), secs(1.5))]);
    let log = s.encoded.lock().clone();
    assert_eq!(log.len(), 1);
    let want: Vec<Time> = (15..45).map(frame_t).collect();
    assert_eq!(log[0].1, want, "every frame, in order");
    assert!(dir.join("Render Previews").join("Index.json").is_file());
    assert!(log[0].0.file_name().unwrap().to_string_lossy().starts_with("Preview 1"));

    // Play over it with an empty composite cache: frames come from the preview file.
    s.cmd(Cmd::SetCacheBudget(0));
    s.cmd(Cmd::SetCacheBudget(1 << 30));
    let n = s.dec.submitted().len();
    s.cmd(Cmd::Seek(secs(0.5)));
    s.cmd(Cmd::Play);
    s.run(Duration::from_millis(900));
    s.cmd(Cmd::Pause);
    let reqs = &s.dec.submitted()[n..];
    let from_file = reqs.iter().filter(|r| r.media.is_none() && r.path.contains("Preview 1")).count();
    assert!(from_file >= 25, "{from_file} of {} requests from the preview", reqs.len());
    assert!(
        reqs.iter().filter(|r| r.media.is_some()).all(|r| r.time < secs(0.5) || r.time >= secs(1.5)),
        "no clip decodes inside the rendered range"
    );
    assert!(s.stats().preview_frames >= 25);

    // An edit in that range: those frames go back to the clips.
    opacity(&mut p, seq, 0, 40.0);
    s.cmd(Cmd::SetProject(Arc::new(p.clone())));
    s.run(20 * MS);
    let n = s.dec.submitted().len();
    s.cmd(Cmd::Seek(secs(0.6)));
    s.run(30 * MS);
    let reqs = &s.dec.submitted()[n..];
    assert!(!reqs.is_empty() && reqs.iter().all(|r| r.media.is_some()), "{reqs:?}");
    assert!(s.pub_state(|p| p.rendered.clone()).is_empty(), "render bar cleared for the edited range");
}

#[test]
fn heavy_ranges_render_on_request() {
    let (mut p, _, seq) = test_project(2);
    let dir = test_dir("previews-heavy");
    let _ = std::fs::remove_dir_all(&dir);
    p.settings.cache_dir = dir.to_string_lossy().into_owned();
    let cfg = SimCfg { encoders: true, accurate: 80 * MS, audio: None, ..Default::default() };
    let mut s = Sim::with_project(cfg, &p, seq);
    s.cmd(Cmd::Play);
    s.run(Duration::from_millis(1000));
    s.cmd(Cmd::Pause);
    let heavy = s.pub_state(|p| p.heavy.clone());
    assert!(!heavy.is_empty());
    s.cmd(Cmd::RenderPreviews(None));
    let t_end = std::time::Instant::now() + Duration::from_secs(10);
    while s.encoded.lock().len() < heavy.len() && std::time::Instant::now() < t_end {
        s.run(20 * MS);
        std::thread::sleep(Duration::from_millis(1));
    }
    s.run(20 * MS);
    let log = s.encoded.lock().clone();
    assert_eq!(log.len(), heavy.len());
    let covered: usize = log.iter().map(|x| x.1.len()).sum();
    let want: i64 = heavy.iter().map(|r| r.duration().0 / fd().0).sum();
    assert_eq!(covered as i64, want);
}

#[test]
fn project_swap_while_playing_keeps_playing() {
    let (mut p, _, seq) = test_project(3);
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.cmd(Cmd::Play);
    s.run(500 * MS);
    opacity(&mut p, seq, 1, 30.0);
    s.cmd(Cmd::SetProject(Arc::new(p.clone())));
    s.run(1000 * MS);
    let st = s.stats();
    assert_eq!(s.pub_state(|p| p.mode), Mode::Playing);
    assert!(st.dropped <= 2, "{st:?}");
    assert_eq!(s.audio.as_ref().unwrap().plays().len(), 1, "audio not restarted by an edit");
}

#[test]
fn target_switch_remembers_playheads() {
    let (mut p, media, seq) = test_project(2);
    let s2 = p.add_sequence("Sequence 2", SequenceSettings::default());
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.cmd(Cmd::Seek(secs(1.0)));
    s.cmd(Cmd::SetTarget(Some(Target::Sequence(s2))));
    assert_eq!(s.pub_state(|p| p.playhead), Time::ZERO);
    s.cmd(Cmd::SetTarget(Some(Target::Source(media[1]))));
    s.cmd(Cmd::Seek(secs(4.0)));
    s.cmd(Cmd::SetTarget(Some(Target::Sequence(seq))));
    assert_eq!(s.pub_state(|p| p.playhead), secs(1.0));
    s.cmd(Cmd::SetTarget(Some(Target::Source(media[1]))));
    assert_eq!(s.pub_state(|p| p.playhead), secs(4.0));
}

/// `layers` full-length 10 s clips stacked on V1..Vn from 0.
fn stacked_project(layers: usize) -> (Project, SequenceId) {
    let mut p = Project::new("Stack");
    p.settings.cache_dir = test_dir("cache").to_string_lossy().into_owned();
    let seq = p.active_sequence.unwrap();
    while p.sequence(seq).unwrap().video_tracks.len() < layers {
        p.add_track(seq, TrackKind::Video, None).unwrap();
    }
    for l in 0..layers {
        let m = add_test_media(&mut p, &format!("Layer {}", l + 1), 10.0, Rate::FPS_30);
        let t = p.sequence(seq).unwrap().video_tracks[l].id;
        p.add_clip(seq, m, None, Time::ZERO, Some(t), None, razor_core::ops::PlaceMode::Overwrite).unwrap();
    }
    (p, seq)
}

#[test]
fn three_stacked_layers_play_without_drops() {
    // Plan.md target: three 1080p layers at full rate. 25 ms per decode on 4 workers.
    let (p, seq) = stacked_project(3);
    let cfg = SimCfg { workers: 4, accurate: 25 * MS, render: 6 * MS, ..Default::default() };
    let mut s = Sim::with_project(cfg, &p, seq);
    s.run(100 * MS);
    let t0 = s.now();
    s.cmd(Cmd::Play);
    s.run(Duration::from_secs(3));
    let st = s.stats();
    assert_eq!(st.dropped, 0, "{st:?}");
    let shown: Vec<&(Duration, Time, bool)> = s.shown.iter().filter(|x| x.0 > t0).collect();
    assert!(shown.len() >= 88, "{} frames", shown.len());
    let l = s.latest().unwrap();
    assert_eq!(l.frame.layers.len(), 3);
    assert!(l.frame.layers.iter().all(|x| x.exact && x.pts == Some(l.time)), "{:?}", l.frame.layers);
    // Each frame asked for each layer exactly once.
    let reqs = s.dec.submitted();
    let mut keys: Vec<(String, Time)> = reqs.iter().map(|r| (r.path.to_string(), r.time)).collect();
    let n = keys.len();
    for (i, r) in reqs.iter().enumerate() {
        if reqs[..i].iter().any(|q| q.path == r.path && q.time == r.time) {
            let first = reqs[..i].iter().find(|q| q.path == r.path && q.time == r.time).unwrap();
            eprintln!("dup {} {:?} first id {} {:?} cancelled {}", r.id, r.time.frame(Rate::FPS_30), first.id, first.priority, s.dec.cancelled().contains(&first.id));
        }
    }
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), n, "duplicate decode requests");
}

#[test]
fn transition_frames_carry_both_sides() {
    let (mut p, media, seq) = test_project(2);
    let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
    p.add_transition(seq, v1, secs(2.0), "razor.transition.cross_dissolve", secs(1.0), TransitionAlign::EndAtCut).unwrap();
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.cmd(Cmd::Seek(secs(1.5)));
    s.run(40 * MS);
    let l = s.latest().unwrap();
    assert_eq!(l.time, secs(1.5));
    let got: Vec<(Option<MediaId>, Option<Time>)> = l.frame.layers.iter().map(|x| (x.media, x.pts)).collect();
    // Outgoing clip at 1.5 s; incoming clip 0.5 s before its head (clamped to its first frame).
    assert_eq!(got, vec![(Some(media[0]), Some(secs(1.5))), (Some(media[1]), Some(Time::ZERO))]);
}

#[test]
fn frame_blend_layers_get_the_next_source_frame() {
    let (mut p, _, seq) = test_project(1);
    let item = p.sequence(seq).unwrap().video_tracks[0].items[0].id;
    p.update_item(seq, item, |it| {
        if let ItemKind::Media { speed, .. } = &mut it.kind {
            speed.frame_blend = FrameBlend::Blend;
        }
    })
    .unwrap();
    let mut s = Sim::with_project(SimCfg::default(), &p, seq);
    s.cmd(Cmd::Seek(secs(1.0)));
    s.run(30 * MS);
    let times: Vec<Time> = s.dec.submitted().iter().map(|r| r.time).collect();
    assert!(times.contains(&secs(1.0)) && times.contains(&(secs(1.0) + fd())), "{times:?}");
    assert!(s.latest().is_some_and(|l| l.time == secs(1.0)));
}

// --- the real threaded engine ------------------------------------------------------------------

#[test]
fn threaded_engine_plays_and_shuts_down() {
    let (p, _, seq) = test_project(3);
    let dec = ThreadDecoder::new(2, Duration::from_millis(3));
    let comp = MockCompositor { delay: Duration::from_millis(2), ..Default::default() };
    let renders = comp.renders.clone();
    let rt = RenderThread::spawn(comp);
    let presents = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let pc = presents.clone();
    let cfg = EngineConfig {
        on_present: Some(Arc::new(move || {
            pc.fetch_add(1, Ordering::Relaxed);
        })),
        ..Default::default()
    };
    let e = Engine::new(cfg, dec.clone(), rt.handle(), None, None);
    e.set_project(Arc::new(p));
    e.set_sequence(seq);
    e.seek(secs(1.0));
    e.flush();
    let t0 = std::time::Instant::now();
    while e.latest_frame().is_none_or(|(_, t)| t != secs(1.0)) && t0.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(e.latest_frame().map(|x| x.1), Some(secs(1.0)));
    e.play();
    std::thread::sleep(Duration::from_millis(500));
    e.pause();
    e.flush();
    let st = e.stats();
    let ph = e.playhead();
    assert!(ph > secs(1.3) && ph < secs(1.7), "{ph}");
    assert!(st.presented >= 10, "{st:?}");
    assert!(presents.load(Ordering::Relaxed) as u64 >= st.presented);
    assert!(renders.load(Ordering::Relaxed) >= 10);
    assert!(!e.is_playing());
    let t = std::time::Instant::now();
    drop(e);
    assert!(t.elapsed() < Duration::from_secs(1), "engine thread joins promptly");
}

#[test]
fn threaded_engine_ui_calls_never_wait_on_slow_work() {
    let (p, _, seq) = test_project(3);
    let dec = ThreadDecoder::new(1, Duration::from_millis(300));
    let comp = MockCompositor { delay: Duration::from_millis(100), ..Default::default() };
    let rt = RenderThread::spawn(comp);
    let e = Engine::new(EngineConfig::default(), dec, rt.handle(), None, None);
    e.set_project(Arc::new(p));
    e.set_sequence(seq);
    e.play();
    let t = std::time::Instant::now();
    for i in 0..200 {
        e.scrub(Time::from_millis(i * 10));
        let _ = e.latest_frame();
        let _ = e.playhead();
        let _ = e.stats();
    }
    e.end_scrub();
    assert!(t.elapsed() < Duration::from_millis(100), "UI calls took {:?}", t.elapsed());
}

/// An edit that lands while the paused frame is on the render thread: that render was made
/// from the old project. It used to be put on screen marked as the current revision, so the
/// re-render with the edit was never shown and the viewer kept the pre-edit picture.
#[test]
fn edit_during_a_paused_render_shows_the_edited_frame() {
    let (p, _, seq) = test_project(2);
    let mut s = Sim::with_project(SimCfg { render: 20 * MS, ..Default::default() }, &p, seq);
    s.cmd(Cmd::Seek(secs(1.0)));
    s.run_until(100 * MS, |s| s.rendering.is_some()).expect("render starts");
    // Slip clip 1 by 5 s while its frame renders.
    let mut q = p.clone();
    let item = &mut q.sequence_mut(seq).unwrap().video_tracks[0].items[0];
    if let ItemKind::Media { source_in, .. } = &mut item.kind {
        *source_in = secs(5.0);
    }
    q.revision += 1;
    s.cmd(Cmd::SetProject(Arc::new(q)));
    s.run(200 * MS);
    let l = s.latest().expect("a frame is up");
    assert_eq!(l.frame.layers[0].pts, Some(secs(6.0)), "viewer still shows the frame from before the edit");
}
