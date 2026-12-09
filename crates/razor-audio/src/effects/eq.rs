//! Filters: parametric EQ, bass and treble, hum removal.

use super::{Ctx, Processor};
use crate::dsp::{BiquadState, Coefs, FilterKind, MAX_CHANNELS, Planar, butterworth_qs, pb, pf, ps};
use razor_core::EffectInstance;

const BANDS: [[&str; 5]; 6] = [
    ["band1", "band1_type", "band1_freq", "band1_gain", "band1_q"],
    ["band2", "band2_type", "band2_freq", "band2_gain", "band2_q"],
    ["band3", "band3_type", "band3_freq", "band3_gain", "band3_q"],
    ["band4", "band4_type", "band4_freq", "band4_gain", "band4_q"],
    ["band5", "band5_type", "band5_freq", "band5_gain", "band5_q"],
    ["band6", "band6_type", "band6_freq", "band6_gain", "band6_q"],
];
const BAND_DEFAULTS: [(&str, f64); 6] =
    [("low_shelf", 100.0), ("bell", 250.0), ("bell", 1000.0), ("bell", 2500.0), ("bell", 6000.0), ("high_shelf", 10000.0)];

/// Up to 8 cascaded sections (6 bands, or a 48 dB/oct filter's 4 sections plus room).
const MAX_SECTIONS: usize = 4 + 4 + 6;

#[derive(Copy, Clone, PartialEq, Debug)]
struct Section {
    kind: FilterKind,
    freq: f64,
    q: f64,
    gain: f64,
}

/// A chain of biquads with per-channel state; rebuilds coefficients only when settings change.
struct Chain {
    rate: f64,
    want: [Option<Section>; MAX_SECTIONS],
    have: [Option<Section>; MAX_SECTIONS],
    coefs: [Coefs; MAX_SECTIONS],
    state: [[BiquadState; MAX_SECTIONS]; MAX_CHANNELS],
}

impl Chain {
    fn new(rate: f64) -> Chain {
        Chain {
            rate,
            want: [None; MAX_SECTIONS],
            have: [None; MAX_SECTIONS],
            coefs: [Coefs::IDENTITY; MAX_SECTIONS],
            state: [[BiquadState::default(); MAX_SECTIONS]; MAX_CHANNELS],
        }
    }
    fn clear(&mut self) {
        self.want = [None; MAX_SECTIONS];
    }
    fn process(&mut self, buf: &mut Planar) {
        for i in 0..MAX_SECTIONS {
            if self.want[i] != self.have[i] {
                // A section that switches on or changes kind starts from clean state.
                let kind_changed = self.want[i].map(|s| s.kind) != self.have[i].map(|s| s.kind);
                self.have[i] = self.want[i];
                if let Some(s) = self.have[i] {
                    self.coefs[i] = Coefs::new(s.kind, s.freq, s.q, s.gain, self.rate);
                }
                if kind_changed {
                    for ch in self.state.iter_mut() {
                        ch[i].reset();
                    }
                }
            }
        }
        let chans = buf.channels.min(MAX_CHANNELS);
        let mut c = 0;
        while c < chans {
            if c + 1 < chans {
                let (x, y) = buf.pair_mut(c, c + 1);
                let (lo, hi) = self.state.split_at_mut(c + 1);
                let (sa, sb) = (&mut lo[c], &mut hi[0]);
                for i in 0..MAX_SECTIONS {
                    if self.have[i].is_some() {
                        crate::dsp::process_pair(&self.coefs[i], &mut sa[i], &mut sb[i], x, y);
                    }
                }
                c += 2;
            } else {
                let st = &mut self.state[c];
                let x = buf.ch_mut(c);
                for i in 0..MAX_SECTIONS {
                    if self.have[i].is_some() {
                        st[i].process(&self.coefs[i], x);
                    }
                }
                c += 1;
            }
        }
    }
    fn reset(&mut self) {
        for ch in self.state.iter_mut() {
            for s in ch.iter_mut() {
                s.reset();
            }
        }
    }
}

fn slope_order(s: &str) -> usize {
    match s {
        "12" => 2,
        "48" => 8,
        _ => 4,
    }
}

fn band_kind(s: &str) -> FilterKind {
    match s {
        "low_shelf" => FilterKind::LowShelf,
        "high_shelf" => FilterKind::HighShelf,
        "notch" => FilterKind::Notch,
        _ => FilterKind::Bell,
    }
}

/// `razor.audio.eq`: six bands plus high-pass and low-pass (12/24/48 dB per octave Butterworth).
pub struct Eq {
    chain: Chain,
}

impl Eq {
    pub fn new(rate: f64, _channels: usize) -> Eq {
        Eq { chain: Chain::new(rate) }
    }
}

impl Processor for Eq {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        self.chain.clear();
        let mut n = 0;
        if pb(e, "hpf", false) {
            let f = pf(e, "hpf_freq", t, 80.0);
            for &q in butterworth_qs(slope_order(ps(e, "hpf_slope", "24"))) {
                self.chain.want[n] = Some(Section { kind: FilterKind::HighPass, freq: f, q, gain: 0.0 });
                n += 1;
            }
        }
        n = 4;
        if pb(e, "lpf", false) {
            let f = pf(e, "lpf_freq", t, 16000.0);
            for &q in butterworth_qs(slope_order(ps(e, "lpf_slope", "24"))) {
                self.chain.want[n] = Some(Section { kind: FilterKind::LowPass, freq: f, q, gain: 0.0 });
                n += 1;
            }
        }
        for (b, names) in BANDS.iter().enumerate() {
            if !pb(e, names[0], true) {
                continue;
            }
            let (dk, df) = BAND_DEFAULTS[b];
            let kind = band_kind(ps(e, names[1], dk));
            let gain = pf(e, names[3], t, 0.0);
            if kind != FilterKind::Notch && gain.abs() < 0.01 {
                continue;
            }
            self.chain.want[8 + b] = Some(Section { kind, freq: pf(e, names[2], t, df), q: pf(e, names[4], t, 1.0), gain });
        }
        self.chain.process(buf);
    }
    fn reset(&mut self) {
        self.chain.reset();
    }
}

/// `razor.audio.tone`: bass and treble shelves.
pub struct Tone {
    chain: Chain,
}

impl Tone {
    pub fn new(rate: f64, _channels: usize) -> Tone {
        Tone { chain: Chain::new(rate) }
    }
}

impl Processor for Tone {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        self.chain.clear();
        let bass = pf(e, "bass", t, 0.0);
        if bass.abs() >= 0.01 {
            self.chain.want[0] = Some(Section { kind: FilterKind::LowShelf, freq: pf(e, "bass_freq", t, 120.0), q: 0.707, gain: bass });
        }
        let treble = pf(e, "treble", t, 0.0);
        if treble.abs() >= 0.01 {
            self.chain.want[1] =
                Some(Section { kind: FilterKind::HighShelf, freq: pf(e, "treble_freq", t, 8000.0), q: 0.707, gain: treble });
        }
        self.chain.process(buf);
    }
    fn reset(&mut self) {
        self.chain.reset();
    }
}

/// `razor.audio.hum`: notches at the mains frequency and its harmonics, blended by amount.
pub struct Hum {
    chain: Chain,
    dry: Planar,
}

impl Hum {
    pub fn new(rate: f64, channels: usize) -> Hum {
        Hum { chain: Chain::new(rate), dry: Planar::new(channels.max(1), crate::mixer::MAX_BLOCK) }
    }
}

impl Processor for Hum {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let base = if ps(e, "frequency", "60") == "50" { 50.0 } else { 60.0 };
        let harmonics = (pf(e, "harmonics", t, 4.0).round() as usize).clamp(1, 8);
        let q = pf(e, "q", t, 30.0);
        let amount = (pf(e, "amount", t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        self.chain.clear();
        for h in 0..harmonics.min(MAX_SECTIONS) {
            let f = base * (h + 1) as f64;
            if f < self.chain.rate * 0.45 {
                self.chain.want[h] = Some(Section { kind: FilterKind::Notch, freq: f, q, gain: 0.0 });
            }
        }
        if amount >= 0.999 || buf.frames > self.dry.cap() {
            self.chain.process(buf);
            return;
        }
        self.dry.copy_from(buf);
        self.chain.process(buf);
        for c in 0..buf.channels {
            let d = self.dry.ch(c);
            for (w, x) in buf.ch_mut(c).iter_mut().zip(d) {
                *w = *x + (*w - *x) * amount;
            }
        }
    }
    fn reset(&mut self) {
        self.chain.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::gain_to_db;
    use razor_core::{EffectId, Time, Value, registry};

    fn sine_gain_db(p: &mut dyn Processor, e: &EffectInstance, freq: f64) -> f64 {
        let rate = 48000.0;
        p.reset();
        let mut buf = Planar::new(1, 4800);
        let mut n = 0usize;
        let mut peak_in = 0.0f64;
        let mut peak_out = 0.0f64;
        for b in 0..20 {
            buf.set_len(1, 4800);
            for (i, s) in buf.ch_mut(0).iter_mut().enumerate() {
                *s = (0.25 * (2.0 * std::f64::consts::PI * freq * (n + i) as f64 / rate).sin()) as f32;
            }
            p.process(e, &Ctx { rate, t: Time::ZERO }, &mut buf);
            if b >= 10 {
                peak_in = 0.25;
                peak_out = peak_out.max(buf.peak() as f64);
            }
            n += 4800;
        }
        gain_to_db(peak_out / peak_in)
    }

    #[test]
    fn eq_gain_at_band_centers() {
        let d = registry::get("razor.audio.eq").unwrap();
        let mut e = d.instantiate(EffectId(1));
        let set = |e: &mut EffectInstance, k: &str, v: f64| e.params.get_mut(k).unwrap().value = Value::Float(v);
        let bands = [(2, 150.0, -6.0), (3, 1000.0, 9.0), (5, 7000.0, 4.0)];
        for (b, f, g) in bands {
            set(&mut e, &format!("band{b}_freq"), f);
            set(&mut e, &format!("band{b}_gain"), g);
            set(&mut e, &format!("band{b}_q"), 2.0);
        }
        let mut p = Eq::new(48000.0, 1);
        let rate = 48000.0;
        let analytic = |f: f64| -> f64 {
            bands.iter().map(|&(_, fc, g)| gain_to_db(Coefs::new(FilterKind::Bell, fc, 2.0, g, rate).magnitude(f, rate))).sum()
        };
        for (_, f, g) in bands {
            let measured = sine_gain_db(&mut p, &e, f);
            // The processed sine matches the filters' exact response...
            assert!((measured - analytic(f)).abs() < 0.1, "{f} Hz: measured {measured}, analytic {}", analytic(f));
            // ...and each band's center lands on its gain (neighbours are octaves away).
            assert!((measured - g).abs() < 0.25, "{f} Hz: {measured} vs {g}");
        }
        // Flat far from every band.
        let g40 = sine_gain_db(&mut p, &e, 40.0);
        assert!(g40.abs() < 0.5, "40 Hz: {g40}");
    }

    #[test]
    fn eq_high_pass_slopes() {
        let d = registry::get("razor.audio.eq").unwrap();
        let mut e = d.instantiate(EffectId(1));
        e.params.get_mut("hpf").unwrap().value = Value::Bool(true);
        e.params.get_mut("hpf_freq").unwrap().value = Value::Float(200.0);
        let mut p = Eq::new(48000.0, 1);
        // 24 dB/oct: -3 dB at the corner, about -24 dB an octave below.
        let at = sine_gain_db(&mut p, &e, 200.0);
        let below = sine_gain_db(&mut p, &e, 100.0);
        let pass = sine_gain_db(&mut p, &e, 2000.0);
        assert!((at + 3.0).abs() < 0.5, "corner {at}");
        assert!((below + 24.0).abs() < 1.5, "octave below {below}");
        assert!(pass.abs() < 0.2, "pass band {pass}");
    }

    #[test]
    fn hum_notches_60_and_harmonics() {
        let d = registry::get("razor.audio.hum").unwrap();
        let e = d.instantiate(EffectId(1));
        let mut p = Hum::new(48000.0, 1);
        assert!(sine_gain_db(&mut p, &e, 60.0) < -30.0);
        assert!(sine_gain_db(&mut p, &e, 180.0) < -30.0);
        assert!(sine_gain_db(&mut p, &e, 1000.0).abs() < 0.2);
    }

    #[test]
    fn tone_shelves() {
        let d = registry::get("razor.audio.tone").unwrap();
        let mut e = d.instantiate(EffectId(1));
        e.params.get_mut("bass").unwrap().value = Value::Float(6.0);
        e.params.get_mut("treble").unwrap().value = Value::Float(-6.0);
        let mut p = Tone::new(48000.0, 1);
        assert!((sine_gain_db(&mut p, &e, 30.0) - 6.0).abs() < 0.5);
        assert!((sine_gain_db(&mut p, &e, 18000.0) + 6.0).abs() < 0.5);
        assert!(sine_gain_db(&mut p, &e, 1000.0).abs() < 1.0);
    }
}
