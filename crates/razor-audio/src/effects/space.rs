//! Space: Freeverb-style reverb and a feedback delay with ping-pong.

use super::{Ctx, Processor};
use crate::dsp::{Planar, flush, pb, pf, time_coef};
use razor_core::EffectInstance;

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;

struct Comb {
    buf: Vec<f32>,
    pos: usize,
    store: f32,
}

impl Comb {
    fn new(n: usize) -> Comb {
        Comb { buf: vec![0.0; n.max(1)], pos: 0, store: 0.0 }
    }
    #[inline]
    fn tick(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let y = self.buf[self.pos];
        self.store = flush(y * (1.0 - damp) + self.store * damp);
        self.buf[self.pos] = x + self.store * feedback;
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
        }
        y
    }
    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.store = 0.0;
    }
}

struct Allpass {
    buf: Vec<f32>,
    pos: usize,
}

impl Allpass {
    fn new(n: usize) -> Allpass {
        Allpass { buf: vec![0.0; n.max(1)], pos: 0 }
    }
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let b = self.buf[self.pos];
        let y = b - x;
        self.buf[self.pos] = flush(x + b * 0.5);
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
        }
        y
    }
    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

/// `razor.audio.reverb`. Tunings are the original Freeverb ones scaled to the sample rate.
pub struct Reverb {
    rate: f64,
    combs: [Vec<Comb>; 2],
    allpasses: [Vec<Allpass>; 2],
    pre: Vec<f32>,
    pre_pos: usize,
}

impl Reverb {
    pub fn new(rate: f64, _channels: usize) -> Reverb {
        let k = rate / 44100.0;
        let sc = |n: usize| ((n as f64) * k).round() as usize;
        let side = |off: usize| -> (Vec<Comb>, Vec<Allpass>) {
            (COMBS.iter().map(|&n| Comb::new(sc(n + off))).collect(), ALLPASSES.iter().map(|&n| Allpass::new(sc(n + off))).collect())
        };
        let (cl, al) = side(0);
        let (cr, ar) = side(SPREAD);
        Reverb { rate, combs: [cl, cr], allpasses: [al, ar], pre: vec![0.0; (rate * 0.2) as usize + 2], pre_pos: 0 }
    }
}

impl Processor for Reverb {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let room = (pf(e, "room_size", t, 50.0) / 100.0).clamp(0.0, 1.0) as f32;
        let damp = (pf(e, "damping", t, 50.0) / 100.0).clamp(0.0, 1.0) as f32 * 0.4;
        let width = (pf(e, "width", t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        let wet = (pf(e, "wet", t, 25.0) / 100.0).clamp(0.0, 1.0) as f32 * 3.0;
        let dry = (pf(e, "dry", t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        let pre = ((pf(e, "pre_delay", t, 10.0) * 0.001 * self.rate) as usize).min(self.pre.len() - 1);
        let feedback = room * 0.28 + 0.7;
        let wet1 = wet * (width / 2.0 + 0.5);
        let wet2 = wet * ((1.0 - width) / 2.0);
        let stereo = buf.channels >= 2;
        let plen = self.pre.len();
        for i in 0..buf.frames {
            let (xl, xr) = if stereo { (buf.ch(0)[i], buf.ch(1)[i]) } else { (buf.ch(0)[i], buf.ch(0)[i]) };
            // Freeverb feeds the mono sum (times its fixed input gain) into both tanks.
            self.pre[self.pre_pos] = (xl + xr) * 0.015;
            let input = self.pre[(self.pre_pos + plen - pre) % plen];
            self.pre_pos = (self.pre_pos + 1) % plen;
            let mut out = [0.0f32; 2];
            for (s, o) in out.iter_mut().enumerate() {
                let mut acc = 0.0;
                for c in self.combs[s].iter_mut() {
                    acc += c.tick(input, feedback, damp);
                }
                for a in self.allpasses[s].iter_mut() {
                    acc = a.tick(acc);
                }
                *o = acc;
            }
            let (ol, or) = (out[0] * wet1 + out[1] * wet2, out[1] * wet1 + out[0] * wet2);
            if stereo {
                buf.ch_mut(0)[i] = xl * dry + ol;
                buf.ch_mut(1)[i] = xr * dry + or;
            } else {
                buf.ch_mut(0)[i] = xl * dry + (ol + or) * 0.5;
            }
        }
    }
    fn reset(&mut self) {
        for side in self.combs.iter_mut() {
            for c in side {
                c.clear();
            }
        }
        for side in self.allpasses.iter_mut() {
            for a in side {
                a.clear();
            }
        }
        self.pre.fill(0.0);
    }
}

/// `razor.audio.delay`: feedback delay with a low-pass in the loop and optional ping-pong.
/// The delay time glides when it changes so moving it never clicks.
pub struct Delay {
    rate: f64,
    lines: [Vec<f32>; 2],
    pos: usize,
    lp: [f32; 2],
    time: f32,
}

impl Delay {
    pub fn new(rate: f64, _channels: usize, _max_block: usize) -> Delay {
        let n = (rate * 2.05) as usize + 4;
        Delay { rate, lines: [vec![0.0; n], vec![0.0; n]], pos: 0, lp: [0.0; 2], time: -1.0 }
    }
    #[inline]
    fn read(line: &[f32], pos: usize, d: f32) -> f32 {
        let n = line.len();
        let di = d.floor() as usize;
        let fr = d - di as f32;
        let a = line[(pos + n - di) % n];
        let b = line[(pos + 2 * n - di - 1) % n];
        a + (b - a) * fr
    }
}

impl Processor for Delay {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let target = (pf(e, "time", t, 250.0) * 0.001 * self.rate).clamp(1.0, (self.lines[0].len() - 3) as f64) as f32;
        if self.time < 0.0 {
            self.time = target;
        }
        let fb = (pf(e, "feedback", t, 35.0) / 100.0).clamp(0.0, 0.95) as f32;
        let mix = (pf(e, "mix", t, 30.0) / 100.0).clamp(0.0, 1.0) as f32;
        let tone = time_coef(1000.0 / (2.0 * std::f64::consts::PI * pf(e, "tone", t, 6000.0)), self.rate) as f32;
        let ping = pb(e, "ping_pong", false);
        let stereo = buf.channels >= 2;
        // Glide: at most a 1/2000 relative change per sample.
        let glide = 1.0 / 2000.0;
        let n = self.lines[0].len();
        for i in 0..buf.frames {
            self.time += (target - self.time).clamp(-glide * self.time, glide * self.time);
            let (xl, xr) = if stereo { (buf.ch(0)[i], buf.ch(1)[i]) } else { (buf.ch(0)[i], 0.0) };
            let dl = Self::read(&self.lines[0], self.pos, self.time);
            let dr = Self::read(&self.lines[1], self.pos, self.time);
            self.lp[0] = flush(dl + (self.lp[0] - dl) * tone);
            self.lp[1] = flush(dr + (self.lp[1] - dr) * tone);
            let (fl, fr) = (self.lp[0] * fb, self.lp[1] * fb);
            if ping && stereo {
                self.lines[0][self.pos] = (xl + xr) * 0.5 + fr;
                self.lines[1][self.pos] = fl;
            } else {
                self.lines[0][self.pos] = xl + fl;
                self.lines[1][self.pos] = xr + fr;
            }
            self.pos = (self.pos + 1) % n;
            if stereo {
                buf.ch_mut(0)[i] = xl + (dl - xl) * mix;
                buf.ch_mut(1)[i] = xr + (dr - xr) * mix;
            } else {
                buf.ch_mut(0)[i] = xl + (dl - xl) * mix;
            }
        }
    }
    fn reset(&mut self) {
        for l in self.lines.iter_mut() {
            l.fill(0.0);
        }
        self.lp = [0.0; 2];
        self.time = -1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{EffectId, Time, Value, registry};

    #[test]
    fn delay_echo_lands_on_time() {
        let d = registry::get("razor.audio.delay").unwrap();
        let mut e = d.instantiate(EffectId(1));
        e.params.get_mut("time").unwrap().value = Value::Float(10.0);
        e.params.get_mut("mix").unwrap().value = Value::Float(100.0);
        e.params.get_mut("feedback").unwrap().value = Value::Float(0.0);
        e.params.get_mut("tone").unwrap().value = Value::Float(20000.0);
        let mut p = Delay::new(48000.0, 1, 1024);
        let mut buf = Planar::new(1, 1024);
        buf.set_len(1, 1024);
        buf.ch_mut(0)[0] = 1.0;
        p.process(&e, &Ctx { rate: 48000.0, t: Time::ZERO }, &mut buf);
        let s = buf.ch(0);
        let peak = s.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert_eq!(peak, 480);
    }

    #[test]
    fn reverb_tail_decays() {
        let d = registry::get("razor.audio.reverb").unwrap();
        let e = d.instantiate(EffectId(1));
        let mut p = Reverb::new(48000.0, 2);
        let mut buf = Planar::new(2, 4800);
        let mut energy = Vec::new();
        for b in 0..40 {
            buf.set_len(2, 4800);
            buf.clear();
            if b == 0 {
                buf.ch_mut(0)[0] = 1.0;
                buf.ch_mut(1)[0] = 1.0;
            }
            p.process(&e, &Ctx { rate: 48000.0, t: Time::ZERO }, &mut buf);
            energy.push(buf.ch(0).iter().map(|s| s * s).sum::<f32>());
        }
        assert!(energy[1] > 1e-6, "tail present");
        assert!(energy[39] < energy[2] * 1e-3, "tail decays: {} vs {}", energy[39], energy[2]);
    }

    #[test]
    fn reverb_tank_decays_to_exact_zero() {
        let d = registry::get("razor.audio.reverb").unwrap();
        let mut e = d.instantiate(EffectId(1));
        e.params.get_mut("room_size").unwrap().value = Value::Float(100.0);
        e.params.get_mut("damping").unwrap().value = Value::Float(0.0);
        let mut p = Reverb::new(48000.0, 2);
        let mut buf = Planar::new(2, 512);
        for b in 0..(48000 * 150 / 512) {
            buf.set_len(2, 512);
            buf.clear();
            if b < 10 {
                for c in 0..2 {
                    for (i, s) in buf.ch_mut(c).iter_mut().enumerate() {
                        *s = 0.5 * (i as f32 * 0.1).sin();
                    }
                }
            }
            p.process(&e, &Ctx { rate: 48000.0, t: Time::ZERO }, &mut buf);
        }
        let mut sub = 0;
        for side in 0..2 {
            for c in &p.combs[side] {
                sub += c.buf.iter().filter(|v| v.is_subnormal()).count() + c.store.is_subnormal() as usize;
            }
            for a in &p.allpasses[side] {
                sub += a.buf.iter().filter(|v| v.is_subnormal()).count();
            }
        }
        assert_eq!(sub, 0, "{sub} subnormal values left in the reverb tank");
    }
}
