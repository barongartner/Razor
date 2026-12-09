//! Audio effect processors. One `Processor` per `EffectInstance`; it reads its parameters from
//! the instance every block (keyframes included) and keeps its DSP state between blocks.
//!
//! Real-time rules: `make` allocates (delay lines, filter state); `process` never does.

mod denoise;
mod dynamics;
mod eq;
mod space;

pub use denoise::Denoise;
pub use dynamics::{Compressor, DeEsser, Gate, Limiter, SafetyLimiter};
pub use eq::{Eq, Hum, Tone};
pub use space::{Delay, Reverb};

use crate::dsp::{Planar, db_to_gain, eval_param_f, next_key_after};
use razor_core::{EffectInstance, Time};

/// Where a block sits in time. `t` is item-local for clip effects and sequence time for track
/// and master effects (that's what their keyframes are in).
#[derive(Copy, Clone, Debug)]
pub struct Ctx {
    pub rate: f64,
    pub t: Time,
}

impl Ctx {
    pub fn at(&self, frame: usize) -> Time {
        self.t + Time::from_samples(frame as i64, self.rate as u32)
    }
    pub fn sample_rate(&self) -> u32 {
        self.rate as u32
    }
}

pub trait Processor: Send {
    /// Process `buf` in place. `buf.frames` is at most the block size the mixer was built with.
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar);
    /// Called after `make` and whenever the instance changes (graph update), before
    /// `latency` is read. Settings that change the processor's shape (lookahead) apply here.
    fn configure(&mut self, _e: &EffectInstance) {}
    /// Forget all state (seek, discontinuity). Runs on the render path: must not allocate.
    fn reset(&mut self) {}
    /// Housekeeping off the render path (graph loads, and whenever the mixer thread has
    /// rendered far enough ahead): build whatever a later `reset` needs, free what it retired.
    fn maintain(&mut self) {}
    /// Delay this processor adds, in frames. The mixer reads ahead by this much so the
    /// output stays lined up with the picture.
    fn latency(&self) -> usize {
        0
    }
}

/// Every effect id razor-audio implements (clip, track and master effects).
pub const IMPLEMENTED: &[&str] = &[
    "razor.volume",
    "razor.pan",
    "razor.audio.gain",
    "razor.audio.channels",
    "razor.audio.eq",
    "razor.audio.compressor",
    "razor.audio.limiter",
    "razor.audio.gate",
    "razor.audio.denoise",
    "razor.audio.deesser",
    "razor.audio.hum",
    "razor.audio.reverb",
    "razor.audio.delay",
    "razor.audio.tone",
];

/// Builds a processor for an effect id another crate implements (same signature as [`make`]).
pub type MakeFn = fn(&str, f64, usize, usize) -> Option<Box<dyn Processor>>;

static EXTRA_FACTORY: std::sync::OnceLock<MakeFn> = std::sync::OnceLock::new();

/// Let another crate (razor-audio-extra, which depends on this one) build the effects razor-audio
/// doesn't implement. [`make`] asks it for any id it doesn't know. The first call wins; later
/// calls are ignored. Set it before building the first mixer.
pub fn set_extra_factory(f: MakeFn) {
    let _ = EXTRA_FACTORY.set(f);
}

/// True when an extra factory is installed.
pub fn has_extra_factory() -> bool {
    EXTRA_FACTORY.get().is_some()
}

/// Build the processor for an effect id. None for ids that aren't audio effects (the mixer
/// passes those through untouched). Ids razor-audio doesn't implement go to the factory set
/// with [`set_extra_factory`].
pub fn make(kind: &str, rate: f64, channels: usize, max_block: usize) -> Option<Box<dyn Processor>> {
    make_builtin(kind, rate, channels, max_block).or_else(|| EXTRA_FACTORY.get().and_then(|f| f(kind, rate, channels, max_block)))
}

/// Only the effects razor-audio itself implements ([`IMPLEMENTED`]).
pub fn make_builtin(kind: &str, rate: f64, channels: usize, max_block: usize) -> Option<Box<dyn Processor>> {
    Some(match kind {
        "razor.volume" => Box::new(Volume::new("level", rate)),
        "razor.audio.gain" => Box::new(Volume::new("gain", rate)),
        "razor.pan" => Box::new(Pan::default()),
        "razor.audio.channels" => Box::new(Channels),
        "razor.audio.eq" => Box::new(Eq::new(rate, channels)),
        "razor.audio.compressor" => Box::new(Compressor::new(rate, channels)),
        "razor.audio.limiter" => Box::new(Limiter::new(rate, channels)),
        "razor.audio.gate" => Box::new(Gate::new(rate, channels)),
        "razor.audio.denoise" => Box::new(Denoise::new(channels)),
        "razor.audio.deesser" => Box::new(DeEsser::new(rate, channels)),
        "razor.audio.hum" => Box::new(Hum::new(rate, channels)),
        "razor.audio.reverb" => Box::new(Reverb::new(rate, channels)),
        "razor.audio.delay" => Box::new(Delay::new(rate, channels, max_block)),
        "razor.audio.tone" => Box::new(Tone::new(rate, channels)),
        _ => return None,
    })
}

/// Gain that follows a dB value sample by sample, with a slew limit so jumps (hold keyframes,
/// a fader dragged during playback) don't click. Ramps longer than a few milliseconds pass
/// through exactly.
#[derive(Clone, Debug)]
pub struct GainRamp {
    current: f32,
    fresh: bool,
    max_step: f32,
}

impl GainRamp {
    pub fn new(rate: f64) -> GainRamp {
        GainRamp { current: 1.0, fresh: true, max_step: (1.0 / (0.003 * rate)) as f32 }
    }
    pub fn reset(&mut self) {
        self.fresh = true;
    }
    /// Apply a constant target gain to `buf` (all channels), ramping from the last value.
    pub fn apply_const(&mut self, target: f32, buf: &mut Planar) {
        if self.fresh {
            self.current = target;
            self.fresh = false;
        }
        if (self.current - target).abs() < 1e-6 {
            self.current = target;
            if target != 1.0 {
                for c in 0..buf.channels {
                    for s in buf.ch_mut(c) {
                        *s *= target;
                    }
                }
            }
            return;
        }
        let n = buf.frames;
        let start = self.current;
        let mut g = start;
        let ch = buf.channels;
        for i in 0..n {
            g = step_toward(g, target, self.max_step);
            for c in 0..ch {
                buf.ch_mut(c)[i] *= g;
            }
        }
        self.current = g;
    }
    /// Slew-limit per-sample target gains in place (what `apply_curve` multiplies by).
    fn slew_in_place(&mut self, targets: &mut [f32]) {
        if self.fresh {
            self.current = targets.first().copied().unwrap_or(1.0);
            self.fresh = false;
        }
        let mut g = self.current;
        let max = self.max_step;
        for t in targets.iter_mut() {
            g = step_toward(g, *t, max);
            *t = g;
        }
        self.current = g;
    }
    /// Apply per-sample target gains from `targets[..frames]`.
    pub fn apply_curve(&mut self, targets: &[f32], buf: &mut Planar) {
        if self.fresh {
            self.current = targets.first().copied().unwrap_or(1.0);
            self.fresh = false;
        }
        let mut g = self.current;
        let ch = buf.channels;
        for (i, &t) in targets.iter().enumerate().take(buf.frames) {
            g = step_toward(g, t, self.max_step);
            for c in 0..ch {
                buf.ch_mut(c)[i] *= g;
            }
        }
        self.current = g;
    }
}

#[inline]
fn step_toward(g: f32, t: f32, max: f32) -> f32 {
    let d = t - g;
    if d.abs() <= max { t } else { g + max * d.signum() }
}

/// Fill `out[..n]` with the dB value of `p` at each frame of the block, sample-accurately at
/// keyframes and linear between evaluation points 16 frames apart (exact for linear keys).
pub fn param_curve_db(p: &razor_core::Param, ctx: &Ctx, out: &mut [f32]) {
    let n = out.len();
    if p.keys.is_empty() {
        out.fill(p.value.as_f64().unwrap_or(0.0) as f32);
        return;
    }
    let rate = ctx.sample_rate();
    let frame_of = |t: Time| -> i64 { (t - ctx.t).samples(rate) };
    let mut i = 0usize;
    let mut next_key = next_key_after(p, ctx.t);
    let mut v0 = eval_param_f(p, ctx.t);
    while i < n {
        let mut j = (i + 16).min(n);
        // Stop exactly at a keyframe inside this stretch.
        while let Some(k) = next_key {
            let f = frame_of(k);
            if f <= i as i64 {
                next_key = next_key_after(p, k);
                continue;
            }
            if (f as usize) < j {
                j = f as usize;
            }
            break;
        }
        // Value just before j: a hold key keeps its value right up to the next key.
        let v1 = eval_param_f(p, ctx.at(j) - Time(1));
        // Values from i (inclusive) to j (exclusive), linear between v0 and v1.
        let len = (j - i) as f64;
        for (k, o) in out[i..j].iter_mut().enumerate() {
            *o = (v0 + (v1 - v0) * (k as f64 / len)) as f32;
        }
        // Re-evaluate exactly at j for the next stretch (hold keys jump here).
        v0 = eval_param_f(p, ctx.at(j));
        i = j;
    }
}

/// Like `param_curve_db`, but linear gains (`db_to_gain_f32` of each value). Within a stretch
/// the dB value moves linearly, so the gain moves geometrically: one multiply per sample
/// instead of an `exp`, identical up to float rounding.
pub fn param_curve_gain(p: &razor_core::Param, ctx: &Ctx, out: &mut [f32]) {
    let n = out.len();
    if p.keys.is_empty() {
        out.fill(crate::dsp::db_to_gain_f32(p.value.as_f64().unwrap_or(0.0) as f32));
        return;
    }
    let rate = ctx.sample_rate();
    let frame_of = |t: Time| -> i64 { (t - ctx.t).samples(rate) };
    let mut i = 0usize;
    let mut next_key = next_key_after(p, ctx.t);
    let mut v0 = eval_param_f(p, ctx.t);
    while i < n {
        let mut j = (i + 16).min(n);
        while let Some(k) = next_key {
            let f = frame_of(k);
            if f <= i as i64 {
                next_key = next_key_after(p, k);
                continue;
            }
            if (f as usize) < j {
                j = f as usize;
            }
            break;
        }
        let v1 = eval_param_f(p, ctx.at(j) - Time(1));
        let len = (j - i) as f64;
        let stretch = &mut out[i..j];
        // Same dB values param_curve_db produces (rounded to f32 as it does).
        let db_at = |k: usize| (v0 + (v1 - v0) * (k as f64 / len)) as f32;
        if v0.min(v1) <= -150.0 {
            // Hard floor at -150 dB: keep the exact per-sample form.
            for (k, o) in stretch.iter_mut().enumerate() {
                *o = crate::dsp::db_to_gain_f32(db_at(k));
            }
        } else {
            let mut g = db_to_gain(v0 as f32 as f64);
            let r = db_to_gain((v1 - v0) / len);
            for o in stretch.iter_mut() {
                *o = g as f32;
                g *= r;
            }
        }
        v0 = eval_param_f(p, ctx.at(j));
        i = j;
    }
}

/// Clip volume (`razor.volume`, param `level`) and plain gain (`razor.audio.gain`, `gain`).
/// Keyframes apply sample-accurately.
pub struct Volume {
    param: &'static str,
    ramp: GainRamp,
    curve: Vec<f32>,
}

impl Volume {
    pub fn new(param: &'static str, rate: f64) -> Volume {
        Volume { param, ramp: GainRamp::new(rate), curve: vec![0.0; crate::mixer::MAX_BLOCK] }
    }
}

impl Processor for Volume {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let Some(p) = e.params.get(self.param) else { return };
        let n = buf.frames;
        if p.keys.is_empty() {
            let g = db_to_gain(p.value.as_f64().unwrap_or(0.0)) as f32;
            self.ramp.apply_const(g, buf);
            return;
        }
        if self.curve.len() < n {
            // Only when a caller exceeds the block size it promised; never on the normal path.
            self.curve.resize(n, 0.0);
        }
        let curve = &mut self.curve[..n];
        param_curve_gain(p, ctx, curve);
        self.ramp.slew_in_place(curve);
        for c in 0..buf.channels {
            for (s, g) in buf.ch_mut(c).iter_mut().zip(curve.iter()) {
                *s *= *g;
            }
        }
    }
    fn reset(&mut self) {
        self.ramp.reset();
    }
}

/// Balance law: center is unity on both sides, a hard pan silences the other side and leaves
/// the panned side at unity, -3 dB compensated in between.
pub fn pan_gains(pan: f64) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    let th = (p + 1.0) * std::f64::consts::FRAC_PI_4;
    let s2 = std::f64::consts::SQRT_2;
    ((th.cos() * s2).min(1.0) as f32, (th.sin() * s2).min(1.0) as f32)
}

/// Stereo pan/balance that glides between block values.
#[derive(Default)]
pub struct PanRamp {
    last: Option<(f32, f32)>,
}

impl PanRamp {
    pub fn reset(&mut self) {
        self.last = None;
    }
    /// `pan` in -1..1.
    pub fn apply(&mut self, pan: f64, buf: &mut Planar) {
        if buf.channels < 2 {
            return;
        }
        let (l1, r1) = pan_gains(pan);
        let (l0, r0) = self.last.unwrap_or((l1, r1));
        self.last = Some((l1, r1));
        if l0 == 1.0 && r0 == 1.0 && l1 == 1.0 && r1 == 1.0 {
            return;
        }
        let n = buf.frames.max(1) as f32;
        let (l, r) = buf.pair_mut(0, 1);
        for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
            let k = (i + 1) as f32 / n;
            *a *= l0 + (l1 - l0) * k;
            *b *= r0 + (r1 - r0) * k;
        }
    }
}

/// `razor.pan`: -100 is hard left.
#[derive(Default)]
pub struct Pan {
    ramp: PanRamp,
}

impl Processor for Pan {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let Some(p) = e.params.get("pan") else { return };
        let end = ctx.at(buf.frames);
        let v = eval_param_f(p, end) / 100.0;
        self.ramp.apply(v, buf);
    }
    fn reset(&mut self) {
        self.ramp.reset();
    }
}

/// `razor.audio.channels`: which source channels play (Clip > Audio Channels). Works on the
/// first two channels; anything else passes through.
pub struct Channels;

impl Processor for Channels {
    fn process(&mut self, e: &EffectInstance, _ctx: &Ctx, buf: &mut Planar) {
        if buf.channels < 2 {
            return;
        }
        let mode = crate::dsp::ps(e, "mode", "stereo");
        let (l, r) = buf.pair_mut(0, 1);
        match mode {
            "left" => r.copy_from_slice(l),
            "right" => l.copy_from_slice(r),
            "mono" => {
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    let m = 0.5 * (*a + *b);
                    *a = m;
                    *b = m;
                }
            }
            "swap" => l.swap_with_slice(r),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::registry::{self, EffectKind};
    use razor_core::{Interp, Param, Value};

    #[test]
    fn every_registered_audio_effect_is_implemented() {
        // Pre-rendered AI effects (razor-enhance) are swapped in at the source stage instead, and
        // razor-audio-extra implements the ids in AUDIO_EXTRA_IDS through set_extra_factory
        // (its own tests cover them).
        let extra = registry::AUDIO_EXTRA_IDS;
        for d in registry::of_kind(EffectKind::Audio).filter(|d| !registry::is_prerendered_audio(d.id) && !extra.contains(&d.id)) {
            assert!(IMPLEMENTED.contains(&d.id), "{} has no implementation", d.id);
            assert!(make_builtin(d.id, 48000.0, 2, 512).is_some(), "{} make failed", d.id);
        }
        for id in IMPLEMENTED {
            assert!(!extra.contains(id), "{id} is implemented both here and in razor-audio-extra");
        }
        for id in IMPLEMENTED {
            assert!(registry::get(id).is_some(), "{id} not registered");
            assert!(!registry::is_prerendered_audio(id), "{id} is pre-rendered by razor-enhance; don't also process it live");
        }
    }

    #[test]
    fn channels_map_left_right_mono_and_swap() {
        let d = registry::get("razor.audio.channels").unwrap();
        let mut e = d.instantiate(razor_core::EffectId(1));
        let ctx = Ctx { rate: 48000.0, t: razor_core::Time::ZERO };
        let run = |e: &EffectInstance| {
            let mut b = Planar::new(2, 4);
            b.set_len(2, 4);
            b.ch_mut(0).copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
            b.ch_mut(1).copy_from_slice(&[0.0, 0.5, 0.0, 0.5]);
            Channels.process(e, &ctx, &mut b);
            (b.ch(0)[1], b.ch(1)[1])
        };
        assert_eq!(run(&e), (1.0, 0.5));
        for (m, want) in [("left", (1.0, 1.0)), ("right", (0.5, 0.5)), ("mono", (0.75, 0.75)), ("swap", (0.5, 1.0))] {
            e.params.insert("mode".into(), Param::new(Value::Choice(m.into())));
            assert_eq!(run(&e), want, "{m}");
        }
    }

    #[test]
    fn every_effect_survives_silence_and_noise() {
        // Each effect with default params: finite output, no blow-ups, roughly bounded.
        let mut seed = 1u32;
        for id in IMPLEMENTED {
            let d = registry::get(id).unwrap();
            let e = d.instantiate(razor_core::EffectId(1));
            let mut p = make(id, 48000.0, 2, 512).unwrap();
            let mut buf = Planar::new(2, 512);
            for b in 0..200 {
                buf.set_len(2, 512);
                for c in 0..2 {
                    for s in buf.ch_mut(c) {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        *s = if b < 20 { 0.0 } else { ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.5 };
                    }
                }
                let ctx = Ctx { rate: 48000.0, t: Time::from_samples(b * 512, 48000) };
                p.process(&e, &ctx, &mut buf);
                for c in 0..2 {
                    for s in buf.ch(c) {
                        assert!(s.is_finite() && s.abs() < 4.0, "{id} produced {s}");
                    }
                }
            }
        }
    }

    /// Cost of each effect on 10 s of stereo at 48 kHz, defaults plus a keyframed volume.
    /// `cargo test -p razor-audio -- --ignored effect_costs --nocapture`
    #[test]
    #[ignore]
    fn effect_costs() {
        for id in IMPLEMENTED {
            let d = registry::get(id).unwrap();
            let mut e = d.instantiate(razor_core::EffectId(1));
            if *id == "razor.volume" {
                let p = e.params.get_mut("level").unwrap();
                p.set_key(Time::ZERO, Value::Float(-20.0), Interp::Linear);
                p.set_key(Time::from_secs(5.0), Value::Float(-12.0), Interp::EaseInOut);
                p.set_key(Time::from_secs(9.0), Value::Float(-3.0), Interp::Linear);
            }
            let mut p = make(id, 48000.0, 2, 256).unwrap();
            p.configure(&e);
            let mut buf = Planar::new(2, 256);
            let t0 = std::time::Instant::now();
            for b in 0..1875 {
                buf.set_len(2, 256);
                for c in 0..2 {
                    for (i, s) in buf.ch_mut(c).iter_mut().enumerate() {
                        *s = 0.3 * (((b * 256 + i) as f32) * 0.0288).sin();
                    }
                }
                p.process(&e, &Ctx { rate: 48000.0, t: Time::from_samples(b as i64 * 256, 48000) }, &mut buf);
            }
            let dt = t0.elapsed().as_secs_f64();
            println!("{id:28} {:7.1} ms per 10 s ({:.2}% of a core)", dt * 1000.0, dt * 10.0);
        }
    }

    #[test]
    fn volume_ramp_is_sample_accurate() {
        // Level keyframes: -40 dB at 0, 0 dB at 0.5 s (linear in dB). Feed DC 1.0 and compare
        // every sample with the curve.
        let rate = 48000u32;
        let mut e = registry::get("razor.volume").unwrap().instantiate(razor_core::EffectId(1));
        let p = e.params.get_mut("level").unwrap();
        p.set_key(Time::ZERO, Value::Float(-40.0), Interp::Linear);
        p.set_key(Time::from_secs(0.5), Value::Float(0.0), Interp::Linear);
        let mut v = Volume::new("level", rate as f64);
        let mut buf = Planar::new(1, 300);
        let mut n = 0i64;
        // Odd block size so keyframes fall mid-block.
        while n < (rate as i64) * 3 / 4 {
            buf.set_len(1, 300);
            buf.ch_mut(0).fill(1.0);
            let ctx = Ctx { rate: rate as f64, t: Time::from_samples(n, rate) };
            v.process(&e, &ctx, &mut buf);
            for (i, s) in buf.ch(0).iter().enumerate() {
                let t = (n + i as i64) as f64 / rate as f64;
                let db = if t >= 0.5 { 0.0 } else { -40.0 + 80.0 * t };
                let want = 10f64.powf(db / 20.0);
                assert!((*s as f64 - want).abs() < 2e-4 * want.max(0.01), "sample {} t={t}: got {s} want {want}", n + i as i64);
            }
            n += 300;
        }
    }

    #[test]
    fn hold_key_jump_is_smoothed() {
        let rate = 48000u32;
        let mut e = registry::get("razor.volume").unwrap().instantiate(razor_core::EffectId(1));
        let p = e.params.get_mut("level").unwrap();
        p.set_key(Time::ZERO, Value::Float(0.0), Interp::Hold);
        p.set_key(Time::from_samples(1000, rate), Value::Float(-96.0), Interp::Linear);
        let mut v = Volume::new("level", rate as f64);
        let mut buf = Planar::new(1, 2048);
        buf.set_len(1, 2048);
        buf.ch_mut(0).fill(1.0);
        v.process(&e, &Ctx { rate: rate as f64, t: Time::ZERO }, &mut buf);
        let s = buf.ch(0);
        assert_eq!(s[999], 1.0);
        // Ramps down over ~3 ms rather than stepping.
        assert!(s[1000] > 0.9 && s[1050] > 0.5 && s[1200] < 1e-4, "{} {} {}", s[1000], s[1050], s[1200]);
        let max_step = s.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(max_step < 0.01, "step {max_step}");
    }

    #[test]
    fn pan_law() {
        let (l, r) = pan_gains(0.0);
        assert!((l - 1.0).abs() < 1e-6 && (r - 1.0).abs() < 1e-6);
        let (l, r) = pan_gains(-1.0);
        assert!((l - 1.0).abs() < 1e-6 && r.abs() < 1e-6);
        let (l, r) = pan_gains(1.0);
        assert!(l.abs() < 1e-6 && (r - 1.0).abs() < 1e-6);
    }

    /// Feed a short burst, then minutes of silence: whatever rings on (reverb tanks, delay
    /// feedback, filter states, envelopes) must reach exact zero instead of decaying into
    /// subnormal floats, which x86 processes up to 100x slower (a reverb tail cost 27x the
    /// CPU two minutes after its clip ended).
    #[test]
    fn silent_tails_never_go_subnormal() {
        for id in IMPLEMENTED {
            let d = registry::get(id).unwrap();
            let mut e = d.instantiate(razor_core::EffectId(1));
            let mut set = |k: &str, v: f64| {
                if let Some(p) = e.params.get_mut(k) {
                    p.value = Value::Float(v);
                }
            };
            set("room_size", 100.0);
            set("damping", 0.0);
            set("feedback", 95.0);
            set("band1_gain", 6.0);
            set("band3_gain", -9.0);
            set("bass", 6.0);
            set("treble", 4.0);
            set("threshold", -60.0);
            if let Some(p) = e.params.get_mut("hpf") {
                p.value = Value::Bool(true);
            }
            let mut p = make(id, 48000.0, 2, 512).unwrap();
            p.configure(&e);
            let mut buf = Planar::new(2, 512);
            let mut subnormal = 0usize;
            for b in 0..(48000 * 150 / 512) {
                buf.set_len(2, 512);
                for c in 0..2 {
                    for (i, s) in buf.ch_mut(c).iter_mut().enumerate() {
                        *s = if b < 20 { 0.5 * ((b * 512 + i) as f32 * 0.07).sin() } else { 0.0 };
                    }
                }
                p.process(&e, &Ctx { rate: 48000.0, t: Time::from_samples(b as i64 * 512, 48000) }, &mut buf);
                subnormal += (0..2).map(|c| buf.ch(c).iter().filter(|v| v.is_subnormal()).count()).sum::<usize>();
            }
            assert_eq!(subnormal, 0, "{id} put out {subnormal} subnormal samples in its tail");
        }
    }

    #[test]
    fn gain_curve_matches_db_curve() {
        // The geometric gain curve is the dB curve through db_to_gain, up to float rounding,
        // through linear, eased and hold keys and blocks that start between keys.
        let mut p = Param::new(Value::Float(0.0));
        p.set_key(Time::ZERO, Value::Float(-60.0), Interp::Linear);
        p.set_key(Time::from_secs(0.4), Value::Float(-3.0), Interp::EaseInOut);
        p.set_key(Time::from_secs(1.1), Value::Float(-18.0), Interp::Hold);
        p.set_key(Time::from_secs(1.5), Value::Float(6.0), Interp::Linear);
        p.set_key(Time::from_secs(1.9), Value::Float(-200.0), Interp::Linear);
        let (mut db, mut g) = (vec![0.0f32; 333], vec![0.0f32; 333]);
        let mut worst = 0.0f32;
        for b in 0..330 {
            let ctx = Ctx { rate: 48000.0, t: Time::from_samples(b * 333, 48000) };
            param_curve_db(&p, &ctx, &mut db);
            param_curve_gain(&p, &ctx, &mut g);
            for (d, x) in db.iter().zip(&g) {
                let want = crate::dsp::db_to_gain_f32(*d);
                worst = worst.max((x - want).abs() / want.max(1e-9));
            }
        }
        assert!(worst < 5e-6, "relative error {worst}");
    }
}
