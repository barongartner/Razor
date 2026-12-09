//! Noise removal with RNNoise (nnnoiseless). The model works on 480-sample frames of 48 kHz
//! audio scaled like 16-bit PCM; one model state per channel. Its overlap-add synthesis hands
//! back the frame before the one passed in, so with our own frame buffering the effect adds
//! exactly two frames (960 samples, 20 ms) of latency, which the mixer compensates.
//!
//! At sample rates other than 48 kHz the model runs on the native-rate samples: its bands
//! shift by the rate ratio (8% at 44.1 kHz), which still removes steady noise well. Export
//! and sequences default to 48 kHz, so that's the path that matters.

use super::{Ctx, Processor};
use crate::dsp::{MAX_CHANNELS, Planar, flush, pf};
use nnnoiseless::DenoiseState;
use razor_core::EffectInstance;

const FRAME: usize = DenoiseState::FRAME_SIZE;

pub struct Denoise {
    states: Vec<Box<DenoiseState<'static>>>,
    /// Fresh model states built ahead of time by `maintain`, so `reset` can swap one in
    /// without allocating (building one copies the model and plans FFTs)...
    spares: Vec<Option<Box<DenoiseState<'static>>>>,
    /// ...and the states a reset retired, freed by the next `maintain`.
    retired: Vec<Option<Box<DenoiseState<'static>>>>,
    /// The model has seen audio since it was last fresh.
    dirty: bool,
    /// Per channel: the frame being filled, the previous input frame, and the frame now being
    /// played out (dry and denoised, both two frames behind the input).
    input: Vec<[f32; FRAME]>,
    prev: Vec<[f32; FRAME]>,
    dry: Vec<[f32; FRAME]>,
    wet: Vec<[f32; FRAME]>,
    pos: usize,
}

impl Denoise {
    pub fn new(channels: usize) -> Denoise {
        let ch = channels.clamp(1, MAX_CHANNELS);
        Denoise {
            states: (0..ch).map(|_| DenoiseState::new()).collect(),
            spares: (0..ch).map(|_| Some(DenoiseState::new())).collect(),
            retired: (0..ch).map(|_| None).collect(),
            dirty: false,
            input: vec![[0.0; FRAME]; ch],
            prev: vec![[0.0; FRAME]; ch],
            dry: vec![[0.0; FRAME]; ch],
            wet: vec![[0.0; FRAME]; ch],
            pos: 0,
        }
    }
}

impl Processor for Denoise {
    fn latency(&self) -> usize {
        2 * FRAME
    }
    fn reset(&mut self) {
        if self.dirty {
            // Swap in the fresh states. With none ready (several seeks before the mixer thread
            // got a moment to `maintain`), keep the model's memory: its buffers are cleared
            // below and it settles within a few frames, which beats allocating here.
            if self.spares.iter().all(|s| s.is_some()) && self.retired.iter().all(|r| r.is_none()) {
                for c in 0..self.states.len() {
                    let fresh = self.spares[c].take().unwrap();
                    self.retired[c] = Some(std::mem::replace(&mut self.states[c], fresh));
                }
                self.dirty = false;
            }
        }
        for f in self.input.iter_mut().chain(self.prev.iter_mut()).chain(self.dry.iter_mut()).chain(self.wet.iter_mut()) {
            f.fill(0.0);
        }
        self.pos = 0;
    }
    fn maintain(&mut self) {
        for r in self.retired.iter_mut() {
            *r = None;
        }
        for s in self.spares.iter_mut() {
            if s.is_none() {
                *s = Some(DenoiseState::new());
            }
        }
    }
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let amount = (pf(e, "amount", ctx.t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        let ch = buf.channels.min(self.states.len());
        for i in 0..buf.frames {
            for c in 0..ch {
                let x = buf.ch(c)[i];
                let d = self.dry[c][self.pos];
                let w = flush(self.wet[c][self.pos] * (1.0 / 32768.0));
                self.input[c][self.pos] = x * 32768.0;
                buf.ch_mut(c)[i] = d + (w - d) * amount;
            }
            self.pos += 1;
            if self.pos == FRAME {
                self.pos = 0;
                self.dirty = true;
                for c in 0..ch {
                    self.states[c].process_frame(&mut self.wet[c], &self.input[c]);
                    for ((d, p), s) in self.dry[c].iter_mut().zip(self.prev[c].iter_mut()).zip(self.input[c].iter()) {
                        *d = *p;
                        *p = *s * (1.0 / 32768.0);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{EffectId, Time, registry};

    #[test]
    fn removes_room_noise_keeps_latency() {
        let d = registry::get("razor.audio.denoise").unwrap();
        let e = d.instantiate(EffectId(1));
        let mut p = Denoise::new(1);
        assert_eq!(p.latency(), 960);
        // Brown (low-heavy) noise around -36 dBFS, like a fan or room tone. RNNoise takes
        // this down by about 50 dB; flat white noise only by a few dB (it overlaps fricatives).
        let mut seed = 7u32;
        let mut brown = 0.0f32;
        let mut buf = Planar::new(1, 480);
        let (mut e_in, mut e_out) = (0.0f64, 0.0f64);
        for b in 0..300 {
            buf.set_len(1, 480);
            for s in buf.ch_mut(0) {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                brown = brown * 0.995 + ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.1;
                *s = brown * 0.05;
            }
            if b > 100 {
                e_in += buf.ch(0).iter().map(|s| (*s as f64).powi(2)).sum::<f64>();
            }
            p.process(&e, &Ctx { rate: 48000.0, t: Time::ZERO }, &mut buf);
            if b > 101 {
                e_out += buf.ch(0).iter().map(|s| (*s as f64).powi(2)).sum::<f64>();
            }
        }
        let red = 10.0 * (e_out / e_in).log10();
        assert!(red < -30.0, "noise only dropped {red} dB");
    }

    #[test]
    fn zero_amount_is_a_pure_delay() {
        let d = registry::get("razor.audio.denoise").unwrap();
        let mut e = d.instantiate(EffectId(1));
        e.params.get_mut("amount").unwrap().value = razor_core::Value::Float(0.0);
        let mut p = Denoise::new(1);
        let mut buf = Planar::new(1, 1024);
        buf.set_len(1, 1024);
        for (i, s) in buf.ch_mut(0).iter_mut().enumerate() {
            *s = (i as f32 * 0.01).sin() * 0.5;
        }
        let orig: Vec<f32> = buf.ch(0).to_vec();
        p.process(&e, &Ctx { rate: 48000.0, t: Time::ZERO }, &mut buf);
        let mut out = buf.ch(0).to_vec();
        buf.set_len(1, 1024);
        buf.clear();
        p.process(&e, &Ctx { rate: 48000.0, t: Time::ZERO }, &mut buf);
        out.extend_from_slice(buf.ch(0));
        for i in 960..1024 {
            assert!((out[i] - orig[i - 960]).abs() < 1e-6);
        }
    }

    #[test]
    fn denoised_output_lines_up_with_latency() {
        // A buzzy voice-like pulse train: the denoised copy must correlate best at lag 960.
        let d = registry::get("razor.audio.denoise").unwrap();
        let e = d.instantiate(EffectId(1));
        let mut p = Denoise::new(1);
        let n = 48000;
        let mut x = vec![0.0f32; n];
        for (i, s) in x.iter_mut().enumerate() {
            let t = i as f32 / 48000.0;
            let f0 = 140.0 + 30.0 * (t * 3.0).sin();
            let ph = (t * f0).fract();
            *s = 0.3 * (ph * 6.2832).sin() * (1.0 - ph) * (0.6 + 0.4 * (t * 5.0).sin());
        }
        let mut y = Vec::new();
        let mut buf = Planar::new(1, 500);
        for chunk in x.chunks(500) {
            buf.set_len(1, chunk.len());
            buf.ch_mut(0).copy_from_slice(chunk);
            p.process(&e, &Ctx { rate: 48000.0, t: Time::ZERO }, &mut buf);
            y.extend_from_slice(buf.ch(0));
        }
        let corr = |lag: usize| -> f64 { (20000..40000).map(|i| x[i - lag] as f64 * y[i] as f64).sum() };
        let best = (900..1020).max_by(|a, b| corr(*a).total_cmp(&corr(*b))).unwrap();
        // RNNoise high-passes its input, and that filter's phase lead pulls the correlation
        // peak a few samples early on a 140 Hz voice. The frame delay itself is exact.
        assert!((best as i64 - 960).abs() <= 10, "best lag {best}");
    }
}
