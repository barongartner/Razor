//! Real-time safety: `process` and `reset` must never allocate. A counting global allocator
//! records allocations made on this thread while counting is switched on.

use razor_audio::dsp::Planar;
use razor_audio_extra::{
    Ctx, IMPLEMENTED, demo_instance, make, roomtone::RoomToneProfile, sidechain,
};
use razor_core::{EffectInstance, Interp, Time, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if ON.with(|c| c.get()) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if ON.with(|c| c.get()) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if ON.with(|c| c.get()) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static A: Counting = Counting;

fn counted<R>(f: impl FnOnce() -> R) -> (R, usize) {
    let before = ALLOCS.load(Ordering::Relaxed);
    ON.with(|c| c.set(true));
    let r = f();
    ON.with(|c| c.set(false));
    (r, ALLOCS.load(Ordering::Relaxed) - before)
}

fn fill(buf: &mut Planar, ch: usize, frames: usize, kind: usize, t: usize) {
    buf.set_len(ch, frames);
    let mut seed = (t as u32).wrapping_mul(747796405) | 1;
    for c in 0..ch {
        for (i, s) in buf.ch_mut(c).iter_mut().enumerate() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *s = match kind {
                0 => 0.0,
                1 => (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0,
                2 => {
                    if ((t + i) / 37) % 2 == 0 {
                        1.0
                    } else {
                        -1.0
                    }
                }
                _ => 0.3 * (((t + i) as f32) * 0.05).sin(),
            };
        }
    }
}

/// Variants of each effect's settings, built before counting starts: the demo settings, a
/// different setting for the parameters that reshape the processor, and keyframes.
fn variants(id: &str) -> Vec<EffectInstance> {
    let base = demo_instance(id).unwrap();
    let mut out = vec![base.clone()];
    let mut alt = base.clone();
    let mut set = |k: &str, v: Value| {
        if let Some(p) = alt.params.get_mut(k) {
            p.value = v;
        }
    };
    set("semitones", Value::Float(-7.0));
    set("formant", Value::Bool(false));
    set("low_freq", Value::Float(120.0));
    set("voice", Value::Choice("high".into()));
    set("amount", Value::Float(90.0));
    set(
        "mode",
        Value::Choice(
            if id == "razor.audio.saturation" {
                "tube"
            } else if id == "razor.audio.room_tone" {
                "fill"
            } else {
                "left"
            }
            .into(),
        ),
    );
    set("stages", Value::Choice("12".into()));
    set("style", Value::Choice("walkie_talkie".into()));
    set(
        "profile",
        Value::Text(RoomToneProfile::pink(-70.0).to_param()),
    );
    set("source", Value::Text("2".into()));
    set("width", Value::Float(0.0));
    set("bits", Value::Float(3.5));
    out.push(alt);
    // Keyframe every float parameter across the run.
    let mut keyed = base;
    for p in keyed.params.values_mut() {
        if let Value::Float(v) = p.value {
            p.set_key(Time::ZERO, Value::Float(v), Interp::Linear);
            p.set_key(
                Time::from_secs(0.5),
                Value::Float(v * 0.5),
                Interp::EaseInOut,
            );
        }
    }
    out.push(keyed);
    out
}

#[test]
fn process_and_reset_never_allocate() {
    let bus = sidechain::global();
    // Claim the sidechain slots up front (claiming is allocation-free anyway).
    bus.publish(1, 0.1, 0);
    bus.publish(2, 0.1, 0);
    let mut report = Vec::new();
    for id in IMPLEMENTED {
        for (rate, ch) in [(48000.0, 2usize), (44100.0, 1), (96000.0, 6)] {
            let vars = variants(id);
            let mut p = make(id, rate, ch, 1024).unwrap();
            p.configure(&vars[0]);
            let mut buf = Planar::new(ch, 1024);
            // Warm up once outside the window (first-block priming is allowed to be costly,
            // but still must not allocate: it is checked below on the next variant too).
            fill(&mut buf, ch, 512, 3, 0);
            p.process(
                &vars[0],
                &Ctx {
                    rate,
                    t: Time::ZERO,
                },
                &mut buf,
            );
            let mut t = 512usize;
            let ((), n) = counted(|| {
                for (vi, e) in vars.iter().enumerate() {
                    for (bi, frames) in [1024usize, 1, 17, 256, 1000, 512, 1024, 3]
                        .iter()
                        .cycle()
                        .take(40)
                        .enumerate()
                    {
                        fill(&mut buf, ch, *frames, (bi + vi) % 4, t);
                        let at = Time::from_samples(t as i64, rate as u32);
                        bus.publish(
                            1,
                            if bi % 3 == 0 { 0.2 } else { 0.0 },
                            at.samples(rate as u32),
                        );
                        p.process(e, &Ctx { rate, t: at }, &mut buf);
                        t += frames;
                    }
                    p.reset();
                }
            });
            if n != 0 {
                report.push(format!("{id} at {rate} Hz, {ch} ch: {n} allocations"));
            }
        }
    }
    assert!(
        report.is_empty(),
        "allocations in process/reset:\n{}",
        report.join("\n")
    );
}

#[test]
fn the_counter_sees_allocations() {
    let (v, n) = counted(|| vec![1u8; 64]);
    assert_eq!(v.len(), 64);
    assert!(n >= 1);
}
