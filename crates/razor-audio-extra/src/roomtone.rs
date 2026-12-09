//! Room Tone Fill: measure the spectrum of a stretch of room noise offline, then generate
//! endless noise with that spectrum (`razor.audio.room_tone`) to fill gaps.
//!
//! The profile is 32 log-spaced bands from 20 Hz to 20 kHz, each the power spectral density
//! in dB (full scale, per Hz). It is independent of sample rate and travels in the effect's
//! `profile` text parameter ([`RoomToneProfile::to_param`]).
//!
//! Generation shapes white Gaussian noise with an STFT (Hann, 75% overlap): every frame's bins
//! are scaled by the square root of the profile's density at that frequency, so the output has
//! the profile's spectrum and no repeating loop.

use crate::util::*;
use razor_core::EffectInstance;
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::sync::Arc;

pub const BANDS: usize = 32;
const F_LO: f64 = 20.0;
const F_HI: f64 = 20000.0;
const PREFIX: &str = "rt1;";

fn band_edge(k: usize) -> f64 {
    F_LO * (F_HI / F_LO).powf(k as f64 / BANDS as f64)
}

pub fn band_center(k: usize) -> f64 {
    (band_edge(k) * band_edge(k + 1)).sqrt()
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RoomToneProfile {
    /// Power spectral density per band, dB full scale per Hz.
    pub db: [f32; BANDS],
}

impl RoomToneProfile {
    /// Pink noise (-3 dB per octave) with the density `db_at_1k` at 1 kHz.
    pub fn pink(db_at_1k: f32) -> RoomToneProfile {
        let mut db = [0.0; BANDS];
        for (k, v) in db.iter_mut().enumerate() {
            *v = db_at_1k - 10.0 * (band_center(k) / 1000.0).log10() as f32;
        }
        RoomToneProfile { db }
    }

    /// Text for the effect's `profile` parameter.
    pub fn to_param(&self) -> String {
        let mut s = String::from(PREFIX);
        for (k, v) in self.db.iter().enumerate() {
            if k > 0 {
                s.push(',');
            }
            s.push_str(&format!("{v:.1}"));
        }
        s
    }

    /// Parse the `profile` text. Never allocates.
    pub fn parse(s: &str) -> Option<RoomToneProfile> {
        let s = s.trim();
        let s = s.strip_prefix(PREFIX).unwrap_or(s);
        let mut db = [0.0f32; BANDS];
        let mut n = 0;
        for part in s.split(',') {
            if n == BANDS {
                return None;
            }
            db[n] = part.trim().parse().ok()?;
            if !db[n].is_finite() {
                return None;
            }
            n += 1;
        }
        (n == BANDS).then_some(RoomToneProfile { db })
    }

    /// Density (linear power per Hz) at `f`, interpolated in dB over log frequency.
    pub fn density(&self, f: f64) -> f64 {
        let x = ((f.max(1.0) / F_LO).ln() / (F_HI / F_LO).ln() * BANDS as f64 - 0.5)
            .clamp(0.0, (BANDS - 1) as f64);
        let i = (x.floor() as usize).min(BANDS - 2);
        let t = (x - i as f64).clamp(0.0, 1.0);
        let db = self.db[i] as f64 * (1.0 - t) + self.db[i + 1] as f64 * t;
        10f64.powf(db / 10.0)
    }
}

fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()) as f32)
        .collect()
}

/// Measure the room tone in `interleaved` (`channels` per frame). Frames much louder than the
/// typical one are left out, so a few words or bumps in the stretch don't color the profile.
/// None when the input is shorter than one analysis frame.
pub fn analyze_room_tone(
    interleaved: &[f32],
    channels: usize,
    rate: u32,
) -> Option<RoomToneProfile> {
    let ch = channels.max(1);
    let rate_f = rate as f64;
    let n = if rate > 50000 { 8192 } else { 4096 };
    let frames = interleaved.len() / ch;
    if frames < n {
        return None;
    }
    let w = hann(n);
    let s2: f64 = w.iter().map(|v| (*v as f64).powi(2)).sum();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
    let bw = rate_f / n as f64;
    // Bins of each band (an empty band borrows its center's nearest bin).
    let ranges: Vec<(usize, usize)> = (0..BANDS)
        .map(|k| {
            let lo = (band_edge(k) / bw).ceil() as usize;
            let hi = ((band_edge(k + 1) / bw).ceil() as usize).min(n / 2);
            if hi > lo {
                (lo.max(1), hi.max(lo.max(1) + 1))
            } else {
                let c = ((band_center(k) / bw).round() as usize).clamp(1, n / 2 - 1);
                (c, c + 1)
            }
        })
        .collect();
    // Band powers of every frame (channels averaged) and the frame's total power.
    let mut rows: Vec<([f64; BANDS], f64)> = Vec::new();
    let mut buf = vec![Complex::new(0.0f32, 0.0); n];
    let mut start = 0;
    while start + n <= frames {
        let mut row = [0.0f64; BANDS];
        let mut total = 0.0;
        for c in 0..ch {
            for (i, b) in buf.iter_mut().enumerate() {
                *b = Complex::new(interleaved[(start + i) * ch + c] * w[i], 0.0);
            }
            fft.process(&mut buf);
            total += buf[1..n / 2]
                .iter()
                .map(|z| z.norm_sqr() as f64)
                .sum::<f64>();
            for (k, &(lo, hi)) in ranges.iter().enumerate() {
                let hi = hi.min(n / 2);
                if lo >= hi {
                    continue;
                }
                let p: f64 = buf[lo..hi]
                    .iter()
                    .map(|z| 2.0 * z.norm_sqr() as f64 / (s2 * rate_f))
                    .sum::<f64>()
                    / (hi - lo) as f64;
                row[k] += p / ch as f64;
            }
        }
        rows.push((row, total));
        start += n / 2;
    }
    // Average the frames that aren't clearly louder than the typical one (over 1.5x the
    // median power): words, bumps and clicks drop out, while steady noise keeps nearly every
    // frame, so the estimate stays unbiased (a per-band median or a quietest-half pick reads
    // low).
    let mut totals: Vec<f64> = rows.iter().map(|r| r.1).collect();
    totals.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let limit = totals[totals.len() / 2] * 1.5;
    let kept: Vec<&[f64; BANDS]> = rows.iter().filter(|r| r.1 <= limit).map(|r| &r.0).collect();
    let mut db = [0.0f32; BANDS];
    let mut last = -200.0f32;
    for k in 0..BANDS {
        let mean = kept.iter().map(|r| r[k]).sum::<f64>() / kept.len() as f64;
        // Bands above Nyquist repeat the last real one.
        db[k] = if band_edge(k) >= rate_f / 2.0 {
            last
        } else {
            (10.0 * mean.max(1e-20).log10()) as f32
        };
        last = db[k];
    }
    Some(RoomToneProfile { db })
}

/// STFT noise shaper shared by the channels of one generator.
pub struct Shaper {
    n: usize,
    hop: usize,
    rate: f64,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    gains: Vec<f32>,
    work: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    active: bool,
}

impl Shaper {
    pub fn new(rate: f64) -> Shaper {
        // Fine enough (about 12 Hz bins) to shape the low end of a room.
        let n = if rate > 50000.0 { 8192 } else { 4096 };
        let mut planner = FftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(n);
        let inv = planner.plan_fft_inverse(n);
        let scratch_len = fwd
            .get_inplace_scratch_len()
            .max(inv.get_inplace_scratch_len());
        Shaper {
            n,
            hop: n / 4,
            rate,
            fwd,
            inv,
            window: hann(n),
            gains: vec![0.0; n / 2 + 1],
            work: vec![Complex::new(0.0, 0.0); n],
            scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            active: false,
        }
    }

    /// Set the bin gains for a profile (None silences). Never allocates.
    pub fn set_profile(&mut self, p: Option<&RoomToneProfile>) {
        self.active = p.is_some();
        let bw = self.rate / self.n as f64;
        for (k, g) in self.gains.iter_mut().enumerate() {
            *g = match p {
                Some(p) if k > 0 => (p.density(k as f64 * bw) * self.rate / 2.0).sqrt() as f32,
                _ => 0.0,
            };
        }
    }

    /// Shape the newest frame of `g.noise` into `g.acc` and refill `g.out`.
    fn frame(&mut self, g: &mut ToneGen) {
        let n = self.n;
        let hop = self.hop;
        // Slide the noise window by one hop and append fresh noise.
        g.noise.copy_within(hop.., 0);
        for v in g.noise[n - hop..].iter_mut() {
            *v = g.rng.gauss();
        }
        for i in 0..n {
            self.work[i] = Complex::new(g.noise[i] * self.window[i], 0.0);
        }
        self.fwd
            .process_with_scratch(&mut self.work, &mut self.scratch);
        for k in 0..=n / 2 {
            let gk = self.gains[k];
            self.work[k] *= gk;
            if k > 0 && k < n / 2 {
                self.work[n - k] *= gk;
            }
        }
        self.inv
            .process_with_scratch(&mut self.work, &mut self.scratch);
        // Hann analysis times Hann synthesis sums to 1.5 at 75% overlap.
        let scale = 1.0 / (n as f32 * 1.5);
        g.acc.copy_within(hop.., 0);
        g.acc[n - hop..].fill(0.0);
        for i in 0..n {
            g.acc[i] += self.work[i].re * self.window[i] * scale;
        }
        g.out.copy_from_slice(&g.acc[..hop]);
        g.pos = 0;
    }
}

/// Per-channel generator state.
pub struct ToneGen {
    noise: Vec<f32>,
    acc: Vec<f32>,
    out: Vec<f32>,
    pos: usize,
    rng: Rng,
}

impl ToneGen {
    pub fn new(s: &Shaper, seed: u32) -> ToneGen {
        ToneGen {
            noise: vec![0.0; s.n],
            acc: vec![0.0; s.n],
            out: vec![0.0; s.hop],
            pos: s.hop,
            rng: Rng(seed.wrapping_mul(2654435761) | 1),
        }
    }
    #[inline]
    pub fn next(&mut self, s: &mut Shaper) -> f32 {
        if self.pos >= self.out.len() {
            s.frame(self);
        }
        let v = self.out[self.pos];
        self.pos += 1;
        v
    }
    /// Prime the overlap so output starts at full level instead of fading in.
    pub fn warm(&mut self, s: &mut Shaper) {
        for _ in 0..(s.n / s.hop) {
            s.frame(self);
        }
    }
}

/// Render `frames` frames of room tone (interleaved) offline.
pub fn render_room_tone(
    profile: &RoomToneProfile,
    rate: u32,
    channels: usize,
    frames: usize,
    seed: u32,
) -> Vec<f32> {
    let ch = channels.max(1);
    let mut s = Shaper::new(rate as f64);
    s.set_profile(Some(profile));
    let mut gens: Vec<ToneGen> = (0..ch)
        .map(|c| ToneGen::new(&s, seed.wrapping_add(c as u32 * 7919)))
        .collect();
    for g in gens.iter_mut() {
        g.warm(&mut s);
    }
    let mut out = vec![0.0f32; frames * ch];
    for i in 0..frames {
        for (c, g) in gens.iter_mut().enumerate() {
            out[i * ch + c] = g.next(&mut s);
        }
    }
    out
}

#[derive(Copy, Clone, PartialEq)]
enum Mode {
    Fill,
    Add,
    Replace,
}

/// The `razor.audio.room_tone` effect.
pub struct RoomTone {
    ch: usize,
    shaper: Shaper,
    gens: Vec<ToneGen>,
    profile_hash: u64,
    warmed: bool,
    env: Follower,
    fill: Smooth,
    level: Smooth,
}

fn fnv(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    h
}

impl RoomTone {
    pub fn new(rate: f64, ch: usize) -> RoomTone {
        let shaper = Shaper::new(rate);
        let gens = (0..ch)
            .map(|c| ToneGen::new(&shaper, 0x5eed + c as u32 * 7919))
            .collect();
        RoomTone {
            ch,
            shaper,
            gens,
            profile_hash: 0,
            warmed: false,
            env: Follower::new(5.0, 40.0, rate),
            fill: Smooth::new(rate, 60.0),
            level: Smooth::new(rate, 10.0),
        }
    }
    fn update_profile(&mut self, e: &EffectInstance) {
        let text = ps(e, "profile", "");
        let h = fnv(text);
        if h != self.profile_hash {
            self.profile_hash = h;
            let p = RoomToneProfile::parse(text);
            self.shaper.set_profile(p.as_ref());
            self.warmed = false;
        }
    }
}

impl Processor for RoomTone {
    fn configure(&mut self, e: &EffectInstance) {
        self.update_profile(e);
    }
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        self.update_profile(e);
        let mode = match ps(e, "mode", "fill") {
            "add" => Mode::Add,
            "replace" => Mode::Replace,
            _ => Mode::Fill,
        };
        if !self.shaper.active {
            if mode == Mode::Replace {
                buf.clear();
            }
            return;
        }
        if !self.warmed {
            for g in self.gens.iter_mut() {
                g.warm(&mut self.shaper);
            }
            self.warmed = true;
        }
        let level = db_to_gain(pf(e, "level", ctx.t, 0.0)) as f32;
        let thr = pf(e, "fill_threshold", ctx.t, -50.0) as f32;
        let ch = chans(buf, self.ch);
        for i in 0..buf.frames {
            let amount = match mode {
                Mode::Fill => {
                    let mut pk = 0.0f32;
                    for c in 0..ch {
                        pk = pk.max(buf.ch(c)[i].abs());
                    }
                    let db = lin_to_db(self.env.tick(pk));
                    // Fade in over the 6 dB below the threshold.
                    ((thr - db) / 6.0).clamp(0.0, 1.0)
                }
                _ => 1.0,
            };
            let a = self.fill.next(amount) * self.level.next(level);
            for c in 0..ch {
                let tone = self.gens[c].next(&mut self.shaper) * a;
                let s = &mut buf.ch_mut(c)[i];
                *s = if mode == Mode::Replace {
                    tone
                } else {
                    *s + tone
                };
            }
        }
    }
    fn reset(&mut self) {
        self.env.env = 0.0;
        self.fill.reset();
        self.level.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::testing::*;
    use razor_core::Value;

    fn colored_noise(n: usize) -> Vec<f32> {
        // White noise through a 500 Hz one-pole lowpass, at a quiet room level.
        let mut lp = OnePole::lowpass(500.0, RATE);
        noise(n, 0.05, 31).into_iter().map(|v| lp.tick(v)).collect()
    }

    #[test]
    fn profile_text_round_trips() {
        let p = RoomToneProfile::pink(-80.0);
        let q = RoomToneProfile::parse(&p.to_param()).unwrap();
        for k in 0..BANDS {
            assert!((p.db[k] - q.db[k]).abs() < 0.051);
        }
        assert!(RoomToneProfile::parse("").is_none());
        assert!(RoomToneProfile::parse("rt1;1,2,3").is_none());
    }

    #[test]
    fn generated_tone_matches_the_analyzed_spectrum() {
        let src = colored_noise(48000 * 10);
        let p = analyze_room_tone(&src, 1, 48000).unwrap();
        let generated = render_room_tone(&p, 48000, 1, 48000 * 10, 9);
        let q = analyze_room_tone(&generated, 1, 48000).unwrap();
        for k in 0..BANDS {
            let f = band_center(k);
            // The lowest bands span only a few bins, so allow a little more there.
            let tol = if f < 100.0 { 1.5 } else { 1.0 };
            if (40.0..18000.0).contains(&f) {
                assert!(
                    (p.db[k] - q.db[k]).abs() < tol,
                    "band {k} ({f:.0} Hz): source {} generated {}",
                    p.db[k],
                    q.db[k]
                );
            }
        }
        let lvl = rms_db(&generated) - rms_db(&src);
        assert!(lvl.abs() < 1.0, "overall level off by {lvl} dB");
    }

    #[test]
    fn words_in_the_stretch_do_not_color_the_profile() {
        let clean = colored_noise(48000 * 10);
        // Loud 2 kHz "words" over a fifth of the stretch.
        let mut busy = clean.clone();
        for (i, v) in busy.iter_mut().enumerate() {
            if (i / 24000) % 5 == 0 {
                *v += 0.3 * (2.0 * std::f64::consts::PI * 2000.0 * i as f64 / RATE).sin() as f32;
            }
        }
        let a = analyze_room_tone(&clean, 1, 48000).unwrap();
        let b = analyze_room_tone(&busy, 1, 48000).unwrap();
        for k in 0..BANDS {
            if (40.0..18000.0).contains(&band_center(k)) {
                assert!(
                    (a.db[k] - b.db[k]).abs() < 1.0,
                    "band {k}: clean {} busy {}",
                    a.db[k],
                    b.db[k]
                );
            }
        }
    }

    #[test]
    fn fill_mode_only_fills_quiet_parts() {
        let mut e = inst("razor.audio.room_tone");
        set(
            &mut e,
            "profile",
            Value::Text(RoomToneProfile::pink(-75.0).to_param()),
        );
        let n = 48000 * 2;
        // One second of tone at -12 dBFS, then a second of digital silence.
        let mut x = sine(1000.0, 0.25, n);
        for v in x[48000..].iter_mut() {
            *v = 0.0;
        }
        let y = run_id(&e, &[x.clone()]);
        let resid: Vec<f32> = y[0][30000..48000]
            .iter()
            .zip(&x[30000..48000])
            .map(|(a, b)| a - b)
            .collect();
        assert!(
            rms_db(&resid) < -90.0,
            "tone leaked under loud audio: {}",
            rms_db(&resid)
        );
        let gap = rms_db(&y[0][72000..]);
        let expect = rms_db(&render_room_tone(
            &RoomToneProfile::pink(-75.0),
            48000,
            1,
            48000,
            1,
        ));
        assert!((gap - expect).abs() < 1.0, "gap {gap} expected {expect}");
    }
}
