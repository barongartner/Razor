//! Real-time safety: the mixer's render path (and the meters that run beside it on the mixer
//! thread) must never allocate once the graph is loaded. A counting global allocator watches
//! the calling thread while it renders through every effect, speed mode, fade and seek.

use razor_audio::meters::MeterState;
use razor_audio::{AudioProvider, Mixer};
use razor_core::registry;
use razor_core::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static WATCH: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note();
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        note();
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        note();
        unsafe { System.realloc(p, l, n) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        note();
        unsafe { System.dealloc(p, l) }
    }
}

fn note() {
    // try_with: the thread-locals may already be gone while a thread shuts down.
    let _ = WATCH.try_with(|w| {
        if w.get() {
            let _ = COUNT.try_with(|c| c.set(c.get() + 1));
        }
    });
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Allocations (and frees) made by `f` on this thread.
fn count<R>(f: impl FnOnce() -> R) -> (usize, R) {
    COUNT.with(|c| c.set(0));
    WATCH.with(|w| w.set(true));
    let r = f();
    WATCH.with(|w| w.set(false));
    (COUNT.with(|c| c.get()), r)
}

struct Tone;

impl AudioProvider for Tone {
    fn read(&self, _s: &AudioSource, t: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
        let s0 = t.samples(rate);
        let ch = channels as usize;
        for i in 0..frames {
            let p = (s0 + i as i64) as f32 / rate as f32;
            let v = 0.3 * (2.0 * std::f32::consts::PI * 220.0 * p).sin() + 0.1 * (2.0 * std::f32::consts::PI * 3100.0 * p).sin();
            for c in 0..ch {
                out[i * ch + c] = v;
            }
        }
        frames
    }
}

fn inst(kind: &str, id: u64) -> EffectInstance {
    registry::get(kind).unwrap().instantiate(EffectId(id))
}

fn every_effect(base: u64) -> Vec<EffectInstance> {
    let mut v = Vec::new();
    for (k, kind) in razor_audio::effects::IMPLEMENTED.iter().enumerate() {
        let mut e = inst(kind, base + k as u64);
        if *kind == "razor.volume" {
            let p = e.params.get_mut("level").unwrap();
            p.set_key(Time::ZERO, Value::Float(-12.0), Interp::Linear);
            p.set_key(Time::from_secs(1.0), Value::Float(0.0), Interp::EaseInOut);
            p.set_key(Time::from_secs(2.0), Value::Float(-6.0), Interp::Hold);
        }
        if *kind == "razor.audio.eq" {
            e.params.get_mut("hpf").unwrap().value = Value::Bool(true);
            e.params.get_mut("band3_gain").unwrap().value = Value::Float(4.0);
        }
        if *kind == "razor.audio.compressor" {
            e.params.get_mut("mix").unwrap().value = Value::Float(60.0);
        }
        if *kind == "razor.audio.hum" {
            e.params.get_mut("amount").unwrap().value = Value::Float(50.0);
        }
        v.push(e);
    }
    v
}

fn segment(item: u64, track: u64, start: f64, dur: f64, speed: Speed, effects: Vec<EffectInstance>) -> AudioSegment {
    AudioSegment {
        track: TrackId(track),
        item: ItemId(item),
        start: Time::from_secs(start),
        duration: Time::from_secs(dur),
        source: AudioSource::Media { media: MediaId(1), stream: 0 },
        source_in: Time::from_secs(1.0),
        speed,
        effects,
    }
}

fn busy_graph() -> AudioGraph {
    let ramp = Speed {
        rate: 1.0,
        maintain_pitch: false,
        remap: vec![
            RemapKey { t: Time::ZERO, source: Time::ZERO, interp: Interp::Linear },
            RemapKey { t: Time::from_secs(2.0), source: Time::from_secs(3.0), interp: Interp::EaseInOut },
        ],
        ..Speed::default()
    };
    let segments = vec![
        segment(1, 1, 0.0, 2.0, Speed::default(), every_effect(100)),
        segment(2, 1, 2.0, 2.0, Speed::default(), vec![]),
        segment(3, 2, 0.0, 4.0, Speed { rate: 0.5, maintain_pitch: true, ..Speed::default() }, vec![]),
        segment(4, 3, 0.0, 4.0, Speed { rate: 1.7, maintain_pitch: false, reverse: true, ..Speed::default() }, vec![]),
        segment(5, 4, 0.0, 2.0, ramp.clone(), vec![]),
        segment(6, 4, 2.0, 2.0, Speed { maintain_pitch: true, ..ramp }, vec![]),
    ];
    let track = |t: u64, effects: Vec<EffectInstance>| AudioTrackMix { track: TrackId(t), volume_db: -3.0, pan: 0.3, muted: false, solo: false, effects };
    AudioGraph {
        sample_rate: 48000,
        channels: 2,
        segments,
        tracks: vec![track(1, every_effect(200)), track(2, vec![]), track(3, vec![]), track(4, vec![])],
        fades: vec![AudioFade {
            track: TrackId(1),
            kind: "razor.transition.audio_crossfade".into(),
            range: TimeRange::new(Time::from_secs(1.75), Time::from_secs(2.25)),
            from: Some(ItemId(1)),
            to: Some(ItemId(2)),
        }],
        master_effects: every_effect(300),
        master_volume_db: -1.0,
    }
}

#[test]
fn mixer_render_never_allocates() {
    let prov = Tone;
    let g = busy_graph();
    let mut m = Mixer::new(48000, 2);
    m.set_graph(&g);
    let mut meters = MeterState::new(48000, 2);
    let mut out = vec![0.0f32; 1024 * 2];
    // Warm up once (lazy statics such as the sinc table may allocate the first time).
    m.render(&prov, 0, 256, &mut out[..512]);
    let mut t = 0i64;
    let (n, _) = count(|| {
        // Straight playback through crossfades, keyframes and every speed mode...
        for _ in 0..600 {
            m.render(&prov, t, 256, &mut out[..512]);
            meters.on_block(&mut m, &out[..512]);
            t += 256;
        }
        // ...odd block sizes...
        for k in [1usize, 17, 333, 1024] {
            m.render(&prov, t, k, &mut out[..k * 2]);
            t += k as i64;
        }
        // ...and seeks, which reset and re-prime every effect.
        for s in [0.1, 1.9, 0.5, 3.0, 2.2, 0.0] {
            let t0 = Time::from_secs(s).samples(48000);
            for b in 0..20 {
                m.render(&prov, t0 + b * 256, 256, &mut out[..512]);
                meters.on_block(&mut m, &out[..512]);
            }
        }
    });
    assert!(out.iter().all(|v| v.is_finite()));
    assert_eq!(n, 0, "the render path allocated or freed {n} times");
}
