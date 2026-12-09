//! Dynamics: compressor, lookahead limiter (true-peak aware), noise gate, de-esser, and the
//! master safety limiter.

use super::{Ctx, Processor};
use crate::dsp::{BiquadState, Coefs, FilterKind, MAX_CHANNELS, Planar, db_to_gain, flush, gain_to_db, pf, time_coef};
use razor_core::EffectInstance;

/// Static gain computer with a soft knee (Giannoulis, Massberg and Reiss). Returns the gain
/// change in dB (zero or negative) for an input level in dB.
pub fn compressor_curve(level_db: f64, threshold: f64, ratio: f64, knee: f64) -> f64 {
    let over = level_db - threshold;
    let slope = 1.0 / ratio.max(1.0) - 1.0;
    if knee > 0.0 && 2.0 * over.abs() <= knee {
        let x = over + knee / 2.0;
        slope * x * x / (2.0 * knee)
    } else if over > 0.0 {
        slope * over
    } else {
        0.0
    }
}

/// `razor.audio.compressor`: feed-forward, stereo-linked peak compressor with smooth
/// attack/release in the log domain.
pub struct Compressor {
    rate: f64,
    /// Smoothed gain change in dB (<= 0).
    gr: f64,
    dry: Planar,
    /// Per-frame detector level, then gain, for the block being processed.
    gains: Vec<f32>,
}

impl Compressor {
    pub fn new(rate: f64, channels: usize) -> Compressor {
        Compressor { rate, gr: 0.0, dry: Planar::new(channels.max(1), crate::mixer::MAX_BLOCK), gains: vec![0.0; crate::mixer::MAX_BLOCK] }
    }
}

impl Processor for Compressor {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let thr = pf(e, "threshold", t, -20.0);
        let ratio = pf(e, "ratio", t, 3.0);
        let knee = pf(e, "knee", t, 6.0);
        let makeup = pf(e, "makeup", t, 0.0);
        let mix = (pf(e, "mix", t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        let aa = time_coef(pf(e, "attack", t, 10.0), self.rate);
        let ar = time_coef(pf(e, "release", t, 120.0), self.rate);
        let parallel = mix < 0.999 && buf.frames <= self.dry.cap();
        if parallel {
            self.dry.copy_from(buf);
        }
        let ch = buf.channels;
        let n = buf.frames;
        let mut gr = self.gr;
        // Below the knee there's no gain computer to run (no log per sample), and once the
        // release has finished the gain is just the makeup.
        let knee_lo = db_to_gain(thr - knee.max(0.0) / 2.0) as f32;
        let makeup_lin = db_to_gain(makeup) as f32;
        const DB_TO_LN: f32 = std::f32::consts::LN_10 / 20.0;
        if self.gains.len() < n {
            // Only when a caller exceeds the block size it promised; never on the normal path.
            self.gains.resize(n, 0.0);
        }
        let gains = &mut self.gains[..n];
        // Linked detector: the loudest channel per frame (channel by channel, vectorized).
        gains.fill(0.0);
        for c in 0..ch {
            for (p, x) in gains.iter_mut().zip(buf.ch(c)) {
                let a = x.abs();
                *p = if a > *p { a } else { *p };
            }
        }
        // Gain computer and smoothing (serial), turning each level into a gain.
        let mut unity = true;
        for v in gains.iter_mut() {
            let peak = *v;
            let target = if peak <= knee_lo { 0.0 } else { compressor_curve(20.0 * peak.log10() as f64, thr, ratio, knee) };
            gr = if target < gr { aa * gr + (1.0 - aa) * target } else { ar * gr + (1.0 - ar) * target };
            *v = if gr > -1e-5 {
                gr = if target == 0.0 { 0.0 } else { gr };
                makeup_lin
            } else {
                ((gr + makeup) as f32 * DB_TO_LN).exp()
            };
            unity &= *v == 1.0;
        }
        if !unity {
            for c in 0..ch {
                for (x, g) in buf.ch_mut(c).iter_mut().zip(gains.iter()) {
                    *x *= *g;
                }
            }
        }
        self.gr = gr;
        if parallel {
            for c in 0..ch {
                let d = self.dry.ch(c);
                for (w, x) in buf.ch_mut(c).iter_mut().zip(d) {
                    *w = *x + (*w - *x) * mix;
                }
            }
        }
    }
    fn reset(&mut self) {
        self.gr = 0.0;
    }
}

/// Taps per phase of the inter-sample peak interpolator (Kaiser-windowed sinc).
const TP_TAPS: usize = 16;
/// Interpolated points between two samples (8x oversampling).
const TP_PHASES: usize = 7;
/// How many frames late the estimate is: it covers the interval between the samples
/// `TP_DELAY` and `TP_DELAY - 1` frames ago.
const TP_DELAY: usize = TP_TAPS / 2;

/// 8x oversampled peak estimate between samples.
#[derive(Clone)]
struct TruePeak {
    hist: [[f32; TP_TAPS]; MAX_CHANNELS],
    pos: usize,
    taps: [[f32; TP_TAPS]; TP_PHASES],
    /// Largest sum of |taps| over the phases: no interpolated point can exceed the loudest
    /// sample in the window times this.
    gain_bound: f32,
}

impl TruePeak {
    fn new() -> TruePeak {
        let mut taps = [[0.0f32; TP_TAPS]; TP_PHASES];
        let half = (TP_TAPS / 2) as f64;
        let beta = 6.0;
        let bessel_i0 = |x: f64| {
            let (mut sum, mut term) = (1.0f64, 1.0f64);
            for k in 1..30 {
                term *= (x / (2.0 * k as f64)).powi(2);
                sum += term;
            }
            sum
        };
        for (p, row) in taps.iter_mut().enumerate() {
            let frac = (p + 1) as f64 / (TP_PHASES + 1) as f64;
            for (k, tap) in row.iter_mut().enumerate() {
                // Interpolating between x[m] and x[m+1] from x[m-7..=m+8].
                let u = frac - (k as f64 - (half - 1.0));
                let sinc = if u.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * u).sin() / (std::f64::consts::PI * u) };
                let r = u / half;
                let w = if r.abs() < 1.0 { bessel_i0(beta * (1.0 - r * r).sqrt()) / bessel_i0(beta) } else { 0.0 };
                *tap = (sinc * w) as f32;
            }
        }
        let gain_bound = taps.iter().map(|r| r.iter().map(|t| t.abs()).sum::<f32>()).fold(0.0, f32::max) * 1.001;
        TruePeak { hist: [[0.0; TP_TAPS]; MAX_CHANNELS], pos: 0, taps, gain_bound }
    }
    fn reset(&mut self) {
        self.hist = [[0.0; TP_TAPS]; MAX_CHANNELS];
    }
    /// Push one sample on channel `c` (call `advance` after all channels); returns the largest
    /// interpolated magnitude between the samples `TP_DELAY` and `TP_DELAY - 1` frames ago,
    /// or something no larger than `below` when that can't reach `below`.
    #[inline]
    fn push(&mut self, c: usize, x: f32, below: f32) -> f32 {
        let h = &mut self.hist[c];
        h[self.pos] = x;
        // Oldest sample first: window[0] is TP_TAPS - 1 frames ago.
        let mut window = [0.0f32; TP_TAPS];
        let mut loudest = 0.0f32;
        for (k, w) in window.iter_mut().enumerate() {
            *w = h[(self.pos + 1 + k) % TP_TAPS];
            loudest = loudest.max(w.abs());
        }
        if loudest * self.gain_bound <= below {
            return 0.0;
        }
        let mut m = 0.0f32;
        for taps in &self.taps {
            let mut acc = 0.0f32;
            for (w, tap) in window.iter().zip(taps) {
                acc += w * tap;
            }
            m = m.max(acc.abs());
        }
        m
    }
    #[inline]
    fn advance(&mut self) {
        self.pos = (self.pos + 1) % TP_TAPS;
    }
}

/// `razor.audio.limiter`: lookahead brick-wall limiter. The gain at each output sample is the
/// average of sliding-window minima of the required gain, which guarantees the output never
/// exceeds the ceiling while the gain still moves smoothly.
pub struct Limiter {
    rate: f64,
    lookahead: usize,
    true_peak: bool,
    // Delay line per channel, capacity `cap`.
    delay: Vec<f32>,
    cap: usize,
    wpos: usize,
    // Sliding minimum (monotonic deque of (index, value)) and boxcar over lookahead + 1.
    dq_idx: Vec<u64>,
    dq_val: Vec<f32>,
    dq_head: usize,
    dq_len: usize,
    box_ring: Vec<f32>,
    box_sum: f64,
    n: u64,
    g: f32,
    tp: TruePeak,
}

impl Limiter {
    pub fn new(rate: f64, channels: usize) -> Limiter {
        let cap = (rate * 0.012) as usize + 16;
        let _ = channels;
        Limiter {
            rate,
            lookahead: (rate * 0.0015) as usize,
            true_peak: true,
            delay: vec![0.0; MAX_CHANNELS * cap],
            cap,
            wpos: 0,
            dq_idx: vec![0; cap],
            dq_val: vec![0.0; cap],
            dq_head: 0,
            dq_len: 0,
            box_ring: vec![1.0; cap],
            box_sum: ((rate * 0.0015) as usize + 1) as f64,
            n: 0,
            g: 1.0,
            tp: TruePeak::new(),
        }
    }
    fn window(&self) -> usize {
        self.lookahead + 1
    }
}

impl Processor for Limiter {
    fn configure(&mut self, e: &EffectInstance) {
        let la = pf(e, "lookahead", razor_core::Time::ZERO, 1.5).clamp(0.0, 10.0);
        let tp = e.params.get("true_peak").map(|p| p.value.as_bool()).unwrap_or(true);
        let mut l = (la * 0.001 * self.rate).round() as usize;
        if tp {
            // The true-peak estimate is a few samples late; the lookahead has to cover it.
            l = l.max(TP_DELAY);
        }
        l = l.min(self.cap - 4);
        if l != self.lookahead || tp != self.true_peak {
            self.lookahead = l;
            self.true_peak = tp;
            self.reset();
        }
    }
    fn latency(&self) -> usize {
        self.lookahead
    }
    fn reset(&mut self) {
        self.delay.fill(0.0);
        self.wpos = 0;
        self.dq_head = 0;
        self.dq_len = 0;
        let w = self.window();
        self.box_ring[..w].fill(1.0);
        self.box_sum = w as f64;
        self.n = 0;
        self.g = 1.0;
        self.tp.reset();
    }
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let input = db_to_gain(pf(e, "input", t, 0.0)) as f32;
        let ceil = db_to_gain(pf(e, "ceiling", t, -1.0)) as f32;
        let rel = time_coef(pf(e, "release", t, 60.0), self.rate) as f32;
        let w = self.window();
        let cap = self.cap;
        let ch = buf.channels.min(MAX_CHANNELS);
        let dcap = self.dq_idx.len();
        for i in 0..buf.frames {
            // Peak of this input frame (and the inter-sample peak a few frames back).
            let mut peak = 0.0f32;
            for c in 0..ch {
                let x = buf.ch(c)[i] * input;
                peak = peak.max(x.abs());
                if self.true_peak {
                    peak = peak.max(self.tp.push(c, x, ceil));
                }
                self.delay[c * cap + self.wpos] = x;
            }
            if self.true_peak {
                self.tp.advance();
            }
            let req = if peak > ceil { ceil / peak } else { 1.0 };
            // Sliding minimum over the last w required gains.
            let n = self.n;
            while self.dq_len > 0 {
                let back = (self.dq_head + self.dq_len - 1) % dcap;
                if self.dq_val[back] >= req {
                    self.dq_len -= 1;
                } else {
                    break;
                }
            }
            let back = (self.dq_head + self.dq_len) % dcap;
            self.dq_idx[back] = n;
            self.dq_val[back] = req;
            self.dq_len += 1;
            while self.dq_idx[self.dq_head] + (w as u64) <= n {
                self.dq_head = (self.dq_head + 1) % dcap;
                self.dq_len -= 1;
            }
            let m = self.dq_val[self.dq_head];
            // Boxcar average of the minima.
            let slot = (n % w as u64) as usize;
            self.box_sum += m as f64 - self.box_ring[slot] as f64;
            self.box_ring[slot] = m;
            let avg = ((self.box_sum / w as f64) as f32).min(1.0);
            // Release: rise slowly, never above the boxcar value.
            self.g = if avg < self.g { avg } else { (self.g + (avg - self.g) * (1.0 - rel)).min(avg) };
            let rpos = (self.wpos + cap - self.lookahead) % cap;
            for c in 0..ch {
                let y = self.delay[c * cap + rpos] * self.g;
                buf.ch_mut(c)[i] = y.clamp(-ceil, ceil);
            }
            self.wpos = (self.wpos + 1) % cap;
            self.n += 1;
            // Refresh the running sum now and then so rounding never drifts.
            if self.n % 65536 == 0 {
                self.box_sum = self.box_ring[..w].iter().map(|v| *v as f64).sum();
            }
        }
    }
}

/// `razor.audio.gate`: opens above the threshold, closes 3 dB below it after the hold time.
pub struct Gate {
    rate: f64,
    env: f32,
    open: bool,
    hold_left: usize,
    g: f32,
}

impl Gate {
    pub fn new(rate: f64, _channels: usize) -> Gate {
        Gate { rate, env: 0.0, open: false, hold_left: 0, g: 0.0 }
    }
}

impl Processor for Gate {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let open_at = db_to_gain(pf(e, "threshold", t, -45.0)) as f32;
        let close_at = open_at * db_to_gain(-3.0) as f32;
        let floor = db_to_gain(pf(e, "range", t, -60.0)) as f32;
        let aa = time_coef(pf(e, "attack", t, 1.0), self.rate) as f32;
        let ar = time_coef(pf(e, "release", t, 150.0), self.rate) as f32;
        let hold = (pf(e, "hold", t, 60.0) * 0.001 * self.rate) as usize;
        let env_rel = time_coef(5.0, self.rate) as f32;
        let ch = buf.channels;
        for i in 0..buf.frames {
            let mut peak = 0.0f32;
            for c in 0..ch {
                peak = peak.max(buf.ch(c)[i].abs());
            }
            self.env = if peak > self.env { peak } else { flush(self.env * env_rel) };
            if self.env >= open_at {
                self.open = true;
                self.hold_left = hold;
            } else if self.open && self.env < close_at {
                if self.hold_left > 0 {
                    self.hold_left -= 1;
                } else {
                    self.open = false;
                }
            }
            let target = if self.open { 1.0 } else { floor };
            let a = if target > self.g { aa } else { ar };
            self.g = target + (self.g - target) * a;
            for c in 0..ch {
                buf.ch_mut(c)[i] *= self.g;
            }
        }
    }
    fn reset(&mut self) {
        self.env = 0.0;
        self.open = false;
        self.hold_left = 0;
        self.g = 0.0;
    }
}

/// `razor.audio.deesser`: a dynamic high shelf. A high-passed sidechain measures the
/// sibilance; when it goes over the threshold a shelf just below `frequency` cuts by up to
/// `reduction` dB. At 0 dB the shelf is an exact pass-through.
pub struct DeEsser {
    rate: f64,
    side: [BiquadState; MAX_CHANNELS],
    side_coefs: Coefs,
    shelf: [BiquadState; MAX_CHANNELS],
    shelf_coefs: Coefs,
    shelf_db: f64,
    freq: f64,
    env: f32,
}

impl DeEsser {
    pub fn new(rate: f64, _channels: usize) -> DeEsser {
        DeEsser {
            rate,
            side: [BiquadState::default(); MAX_CHANNELS],
            side_coefs: Coefs::IDENTITY,
            shelf: [BiquadState::default(); MAX_CHANNELS],
            shelf_coefs: Coefs::IDENTITY,
            shelf_db: 0.0,
            freq: 0.0,
            env: 0.0,
        }
    }
}

impl Processor for DeEsser {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let f = pf(e, "frequency", t, 6000.0);
        if f != self.freq {
            self.freq = f;
            self.side_coefs = Coefs::new(FilterKind::HighPass, f, std::f64::consts::FRAC_1_SQRT_2, 0.0, self.rate);
            self.shelf_db = f64::NAN;
        }
        let thr = pf(e, "threshold", t, -30.0);
        let max_red = pf(e, "reduction", t, 10.0).max(0.0);
        let att = time_coef(1.0, self.rate) as f32;
        let rel = time_coef(60.0, self.rate) as f32;
        let ch = buf.channels.min(MAX_CHANNELS);
        let n = buf.frames;
        let mut i = 0;
        while i < n {
            let j = (i + 16).min(n);
            // Sidechain level over this stretch.
            for k in i..j {
                let mut peak = 0.0f32;
                for c in 0..ch {
                    let h = self.side[c].tick(&self.side_coefs, buf.ch(c)[k] as f64) as f32;
                    peak = peak.max(h.abs());
                }
                let a = if peak > self.env { att } else { rel };
                self.env = flush(peak + (self.env - peak) * a);
            }
            let lvl = gain_to_db(self.env as f64);
            let red = if lvl > thr { ((lvl - thr) * 0.75).min(max_red) } else { 0.0 };
            // Quantize so coefficients only change when the cut moves by a tenth of a dB.
            let red = (red * 10.0).round() / 10.0;
            if red != self.shelf_db {
                self.shelf_db = red;
                self.shelf_coefs = Coefs::new(FilterKind::HighShelf, self.freq * 0.8, std::f64::consts::FRAC_1_SQRT_2, -red, self.rate);
            }
            for c in 0..ch {
                let st = &mut self.shelf[c];
                let co = &self.shelf_coefs;
                for s in &mut buf.ch_mut(c)[i..j] {
                    *s = flush(st.tick(co, *s as f64) as f32);
                }
            }
            i = j;
        }
        for h in self.side.iter_mut().chain(self.shelf.iter_mut()) {
            h.flush();
        }
    }
    fn reset(&mut self) {
        for h in self.side.iter_mut().chain(self.shelf.iter_mut()) {
            h.reset();
        }
        self.env = 0.0;
    }
}

/// Last thing on the master bus: an instant-attack limiter at -0.3 dBFS so nothing ever clips
/// the output, no matter what the mix does. Adds no latency. Transparent below the ceiling.
pub struct SafetyLimiter {
    ceil: f32,
    g: f32,
    rel: f32,
    /// Most gain reduction since the last read, in dB (for the clip light).
    pub max_reduction_db: f32,
}

impl SafetyLimiter {
    pub fn new(rate: f64) -> SafetyLimiter {
        SafetyLimiter { ceil: db_to_gain(-0.3) as f32, g: 1.0, rel: time_coef(80.0, rate) as f32, max_reduction_db: 0.0 }
    }
    pub fn reset(&mut self) {
        self.g = 1.0;
    }
    pub fn process(&mut self, buf: &mut Planar) {
        let ch = buf.channels;
        for i in 0..buf.frames {
            let mut peak = 0.0f32;
            for c in 0..ch {
                peak = peak.max(buf.ch(c)[i].abs());
            }
            let req = if peak * self.g > self.ceil { self.ceil / peak } else { 1.0 };
            self.g = if req < self.g { req } else { 1.0 + (self.g - 1.0) * self.rel };
            if self.g < 0.9999 {
                self.max_reduction_db = self.max_reduction_db.min(gain_to_db(self.g as f64) as f32);
                for c in 0..ch {
                    let s = &mut buf.ch_mut(c)[i];
                    *s = (*s * self.g).clamp(-self.ceil, self.ceil);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{EffectId, Time, Value, registry};

    fn run_sine(p: &mut dyn Processor, e: &EffectInstance, amp: f32, freq: f64, blocks: usize) -> (f32, Vec<f32>) {
        let rate = 48000.0;
        let mut buf = Planar::new(2, 512);
        let mut all = Vec::new();
        let mut n = 0usize;
        for _ in 0..blocks {
            buf.set_len(2, 512);
            for c in 0..2 {
                for (i, s) in buf.ch_mut(c).iter_mut().enumerate() {
                    *s = amp * ((2.0 * std::f64::consts::PI * freq * (n + i) as f64 / rate).sin() as f32);
                }
            }
            p.process(e, &Ctx { rate, t: Time::ZERO }, &mut buf);
            all.extend_from_slice(buf.ch(0));
            n += 512;
        }
        let tail = &all[all.len() / 2..];
        (tail.iter().fold(0.0f32, |m, s| m.max(s.abs())), all)
    }

    #[test]
    fn compressor_static_curve() {
        let d = registry::get("razor.audio.compressor").unwrap();
        let mut e = d.instantiate(EffectId(1));
        let set = |e: &mut EffectInstance, k: &str, v: f64| e.params.get_mut(k).unwrap().value = Value::Float(v);
        set(&mut e, "threshold", -20.0);
        set(&mut e, "ratio", 4.0);
        set(&mut e, "knee", 0.0);
        set(&mut e, "attack", 1.0);
        set(&mut e, "release", 500.0);
        // Input level in dB -> expected output level in dB on the static curve.
        for (in_db, want) in [(-30.0, -30.0), (-20.0, -20.0), (-10.0, -17.5), (0.0, -15.0)] {
            let mut p = Compressor::new(48000.0, 2);
            let amp = db_to_gain(in_db) as f32;
            let (peak, _) = run_sine(&mut p, &e, amp, 1000.0, 200);
            let got = gain_to_db(peak as f64);
            assert!((got - want).abs() < 0.3, "in {in_db} dB: got {got} want {want}");
        }
        // Soft knee sits between the two lines around the threshold.
        assert!((compressor_curve(-20.0, -20.0, 4.0, 6.0) - (-0.5625)).abs() < 1e-9);
        assert_eq!(compressor_curve(-30.0, -20.0, 4.0, 6.0), 0.0);
        assert!((compressor_curve(-10.0, -20.0, 4.0, 6.0) + 7.5).abs() < 1e-9);
    }

    #[test]
    fn limiter_holds_the_ceiling() {
        let d = registry::get("razor.audio.limiter").unwrap();
        let mut e = d.instantiate(EffectId(1));
        e.params.get_mut("ceiling").unwrap().value = Value::Float(-1.0);
        let ceil = db_to_gain(-1.0) as f32;
        for freq in [997.0, 12000.0, 11025.0] {
            let mut p = Limiter::new(48000.0, 2);
            p.configure(&e);
            // +6 dBFS, 7 dB over the ceiling.
            let (peak, all) = run_sine(&mut p, &e, 2.0, freq, 100);
            assert!(peak <= ceil + 1e-6, "{freq} Hz: peak {peak} over ceiling {ceil}");
            let max_all = all.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(max_all <= ceil + 1e-6, "{freq} Hz: transient {max_all}");
            // And it's actually limiting to near the ceiling, not squashing to nothing.
            assert!(peak > ceil * 0.8, "{freq} Hz: too quiet {peak}");
            // True peak of the output (ebur128, 4x) stays within half a dB of the ceiling.
            // Measured on the whole take: starting mid-signal would make the meter's own
            // upsampler ring on the jump from silence.
            let mut m = ebur128::EbuR128::new(1, 48000, ebur128::Mode::TRUE_PEAK).unwrap();
            m.add_frames_f32(&all).unwrap();
            let tp = gain_to_db(m.true_peak(0).unwrap());
            assert!(tp < -1.0 + 0.5, "{freq} Hz: true peak {tp} dBTP");
        }
    }

    #[test]
    fn limiter_latency_matches_lookahead() {
        let d = registry::get("razor.audio.limiter").unwrap();
        let mut e = d.instantiate(EffectId(1));
        e.params.get_mut("lookahead").unwrap().value = Value::Float(2.0);
        let mut p = Limiter::new(48000.0, 1);
        p.configure(&e);
        assert_eq!(p.latency(), 96);
        // An impulse below the ceiling comes out exactly `latency` samples later, untouched.
        let mut buf = Planar::new(1, 512);
        buf.set_len(1, 512);
        buf.ch_mut(0)[10] = 0.5;
        p.process(&e, &Ctx { rate: 48000.0, t: Time::ZERO }, &mut buf);
        assert_eq!(buf.ch(0)[106], 0.5);
        assert_eq!(buf.ch(0).iter().filter(|s| **s != 0.0).count(), 1);
    }

    #[test]
    fn gate_closes_on_quiet() {
        let d = registry::get("razor.audio.gate").unwrap();
        let e = d.instantiate(EffectId(1));
        let mut p = Gate::new(48000.0, 2);
        // -60 dBFS hiss under a -45 dB threshold: closed (down by the 60 dB range).
        let (quiet, _) = run_sine(&mut p, &e, db_to_gain(-60.0) as f32, 3000.0, 100);
        assert!(gain_to_db(quiet as f64) < -110.0, "{}", gain_to_db(quiet as f64));
        // -20 dBFS tone: open, untouched.
        let (loud, _) = run_sine(&mut p, &e, 0.1, 440.0, 100);
        assert!((gain_to_db(loud as f64) + 20.0).abs() < 0.1);
    }

    #[test]
    fn deesser_only_touches_highs() {
        let d = registry::get("razor.audio.deesser").unwrap();
        let mut e = d.instantiate(EffectId(1));
        e.params.get_mut("threshold").unwrap().value = Value::Float(-40.0);
        let mut p = DeEsser::new(48000.0, 2);
        let (low, _) = run_sine(&mut p, &e, 0.3, 200.0, 50);
        assert!((gain_to_db(low as f64) - gain_to_db(0.3)).abs() < 0.2);
        p.reset();
        let (high, _) = run_sine(&mut p, &e, 0.3, 9000.0, 50);
        assert!(gain_to_db(high as f64) < gain_to_db(0.3) - 6.0, "{}", gain_to_db(high as f64));
    }

    #[test]
    fn safety_limiter_never_clips() {
        let mut s = SafetyLimiter::new(48000.0);
        let mut buf = Planar::new(2, 1024);
        buf.set_len(2, 1024);
        for c in 0..2 {
            for (i, v) in buf.ch_mut(c).iter_mut().enumerate() {
                *v = 3.0 * ((i as f32) * 0.05).sin();
            }
        }
        s.process(&mut buf);
        assert!(buf.peak() <= db_to_gain(-0.3) as f32 + 1e-6);
        assert!(s.max_reduction_db < -9.0);
    }

    #[test]
    fn limiter_true_peak_holds_up_to_20_khz() {
        // Inter-sample peaks are worst near Nyquist; the output's true peak (ebur128, the
        // meter export targets are checked with) stays within 0.1 dB of the ceiling across
        // the band and at any phase.
        let d = registry::get("razor.audio.limiter").unwrap();
        let mut e = d.instantiate(EffectId(1));
        e.params.get_mut("ceiling").unwrap().value = Value::Float(-1.0);
        for freq in [997.0, 6000.0, 11025.0, 14000.0, 16000.0, 18000.0, 19000.0, 20000.0] {
            for phase in [0.0, 0.3, 0.785, 1.2] {
                let mut p = Limiter::new(48000.0, 1);
                p.configure(&e);
                let mut buf = Planar::new(1, 512);
                let mut all = Vec::new();
                for b in 0..100 {
                    buf.set_len(1, 512);
                    for (i, s) in buf.ch_mut(0).iter_mut().enumerate() {
                        let t = (b * 512 + i) as f64 / 48000.0;
                        // Fade in over 50 ms so the meter's own upsampler doesn't ring on a step.
                        *s = (2.0 * (t / 0.05).min(1.0) * (2.0 * std::f64::consts::PI * freq * t + phase).sin()) as f32;
                    }
                    p.process(&e, &Ctx { rate: 48000.0, t: Time::ZERO }, &mut buf);
                    all.extend_from_slice(buf.ch(0));
                }
                let mut m = ebur128::EbuR128::new(1, 48000, ebur128::Mode::TRUE_PEAK).unwrap();
                m.add_frames_f32(&all).unwrap();
                let tp = gain_to_db(m.true_peak(0).unwrap());
                assert!(tp < -1.0 + 0.1, "{freq} Hz, phase {phase}: true peak {tp:.2} dBTP over a -1 dB ceiling");
            }
        }
    }
}
