//! Deterministic test signals for the tests and benchmarks: noise beds, hum, a music bed,
//! sound effects and ambiences, plus mixing at set levels. Same seed, same samples.

use std::f32::consts::PI;

/// xorshift64* random numbers.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    /// Roughly Gaussian, unit variance (sum of 4 uniforms).
    pub fn gauss(&mut self) -> f32 {
        let s: f32 = (0..4).map(|_| self.unit()).sum();
        (s - 2.0) * 1.732
    }
}

pub fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len().max(1) as f64).sqrt() as f32
}

/// Scale to an RMS level in dBFS.
pub fn normalize(x: &mut [f32], db: f32) {
    let r = rms(x).max(1e-12);
    let g = 10f32.powf(db / 20.0) / r;
    for v in x {
        *v *= g;
    }
}

/// `other` scaled so that `target` is `snr_db` louder than it (RMS).
pub fn at_snr(target: &[f32], other: &[f32], snr_db: f32) -> Vec<f32> {
    let g = rms(target) / rms(other).max(1e-12) / 10f32.powf(snr_db / 20.0);
    other.iter().map(|v| v * g).collect()
}

pub fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
    (0..a.len().max(b.len())).map(|i| a.get(i).copied().unwrap_or(0.0) + b.get(i).copied().unwrap_or(0.0)).collect()
}

/// One-pole low-pass, applied twice (12 dB/octave).
pub fn lowpass(x: &[f32], fc: f32, sr: u32) -> Vec<f32> {
    let a = (-2.0 * PI * fc / sr as f32).exp();
    let mut y = x.to_vec();
    for _ in 0..2 {
        let mut s = 0.0f32;
        for v in y.iter_mut() {
            s = (1.0 - a) * *v + a * s;
            *v = s;
        }
    }
    y
}

pub fn highpass(x: &[f32], fc: f32, sr: u32) -> Vec<f32> {
    let lp = lowpass(x, fc, sr);
    x.iter().zip(&lp).map(|(a, b)| a - b).collect()
}

pub fn white(n: usize, rng: &mut Rng) -> Vec<f32> {
    (0..n).map(|_| rng.gauss()).collect()
}

/// Pink noise (Paul Kellet's filter).
pub fn pink(n: usize, rng: &mut Rng) -> Vec<f32> {
    let mut b = [0.0f32; 7];
    (0..n)
        .map(|_| {
            let w = rng.gauss();
            b[0] = 0.99886 * b[0] + w * 0.0555179;
            b[1] = 0.99332 * b[1] + w * 0.0750759;
            b[2] = 0.96900 * b[2] + w * 0.1538520;
            b[3] = 0.86650 * b[3] + w * 0.3104856;
            b[4] = 0.55000 * b[4] + w * 0.5329522;
            b[5] = -0.7616 * b[5] - w * 0.0168980;
            let p = b[..6].iter().sum::<f32>() + b[6] + w * 0.5362;
            b[6] = w * 0.115926;
            p * 0.11
        })
        .collect()
}

/// Mains hum: `f0` and four harmonics at 1/k.
pub fn hum(n: usize, sr: u32, f0: f32) -> Vec<f32> {
    (0..n).map(|i| (1..=5).map(|k| (2.0 * PI * f0 * k as f32 * i as f32 / sr as f32).sin() * 0.3 / k as f32).sum()).collect()
}

/// The kitchen-and-traffic noise the enhance tests use: pink noise, 60 Hz hum and fan rumble,
/// unit RMS.
pub fn room_noise(n: usize, sr: u32, rng: &mut Rng) -> Vec<f32> {
    let mut p = pink(n, rng);
    let mut h = hum(n, sr, 60.0);
    let mut f = lowpass(&white(n, rng), 800.0, sr);
    normalize(&mut p, 0.0);
    normalize(&mut h, -6.0);
    normalize(&mut f, -3.0);
    let mut x = add(&add(&p, &h), &f);
    normalize(&mut x, 0.0);
    x
}

fn env_ad(t: f32, attack: f32, decay: f32) -> f32 {
    (t / attack).min(1.0) * (-t * decay).exp()
}

/// A harmonic note (6 partials at 1/k), with attack and exponential decay.
fn note(out: &mut [f32], start: usize, f: f32, dur: f32, amp: f32, sr: u32, attack: f32, decay: f32) {
    let n = (dur * sr as f32) as usize;
    for i in 0..n {
        let j = start + i;
        if j >= out.len() {
            break;
        }
        let t = i as f32 / sr as f32;
        let v: f32 = (1..=6).map(|k| (2.0 * PI * f * k as f32 * t).sin() / k as f32).sum();
        out[j] += amp * v * env_ad(t, attack, decay);
    }
}

fn kick(out: &mut [f32], start: usize, sr: u32, amp: f32) {
    let n = (0.25 * sr as f32) as usize;
    let mut ph = 0.0f32;
    for i in 0..n {
        let j = start + i;
        if j >= out.len() {
            break;
        }
        let t = i as f32 / sr as f32;
        ph += 2.0 * PI * (50.0 + 100.0 * (-t * 30.0).exp()) / sr as f32;
        out[j] += amp * ph.sin() * (-t * 12.0).exp();
    }
}

fn burst(out: &mut [f32], start: usize, sr: u32, amp: f32, dur: f32, decay: f32, hp: f32, rng: &mut Rng) {
    let n = (dur * sr as f32) as usize;
    let w = highpass(&white(n, rng), hp, sr);
    for (i, v) in w.iter().enumerate() {
        let j = start + i;
        if j >= out.len() {
            break;
        }
        out[j] += amp * v * (-(i as f32 / sr as f32) * decay).exp();
    }
}

const CHORDS: [[f32; 3]; 4] = [[261.63, 329.63, 392.0], [220.0, 261.63, 329.63], [174.61, 220.0, 261.63], [196.0, 246.94, 293.66]];

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MusicStyle {
    /// Chords, kick and hi-hat at 120 bpm.
    Band,
    /// Slow sustained chords, no drums.
    Pad,
    /// Plucked arpeggio (Karplus-Strong guitar).
    Arp,
    /// Kick, snare and hats only.
    Drums,
}

pub fn music(n: usize, sr: u32, style: MusicStyle, rng: &mut Rng) -> Vec<f32> {
    let mut m = vec![0.0f32; n];
    let secs = n as f32 / sr as f32;
    let at = |s: f32| (s * sr as f32) as usize;
    match style {
        MusicStyle::Band | MusicStyle::Pad => {
            let (len, attack, decay) = if style == MusicStyle::Pad { (4.0, 0.4, 0.15) } else { (2.0, 0.02, 1.2) };
            let mut c = 0;
            let mut t = 0.0;
            while t < secs {
                let ch = CHORDS[c % 4];
                for f in ch.iter().chain(std::iter::once(&(ch[0] / 2.0))) {
                    note(&mut m, at(t), *f, len, 0.25, sr, attack, decay);
                }
                c += 1;
                t += len;
            }
            if style == MusicStyle::Band {
                let mut b = 0;
                while (b as f32) * 0.5 < secs {
                    if b % 2 == 0 {
                        kick(&mut m, at(b as f32 * 0.5), sr, 0.9);
                    } else {
                        burst(&mut m, at(b as f32 * 0.5), sr, 0.25, 0.04, 80.0, 7000.0, rng);
                    }
                    b += 1;
                }
            }
        }
        MusicStyle::Arp => {
            let mut k = 0usize;
            let mut t = 0.0;
            while t < secs {
                let ch = CHORDS[(k / 8) % 4];
                let f = ch[k % 3] * if k % 4 == 3 { 2.0 } else { 1.0 };
                // Karplus-Strong pluck.
                let p = (sr as f32 / f) as usize;
                let mut line: Vec<f32> = (0..p).map(|_| rng.unit() * 2.0 - 1.0).collect();
                let s = at(t);
                let len = at(0.9);
                for i in 0..len {
                    if s + i >= n {
                        break;
                    }
                    let a = line[i % p];
                    let b = line[(i + 1) % p];
                    line[i % p] = 0.996 * 0.5 * (a + b);
                    m[s + i] += 0.5 * a;
                }
                k += 1;
                t += 0.25;
            }
        }
        MusicStyle::Drums => {
            let mut b = 0;
            while (b as f32) * 0.25 < secs {
                let t = at(b as f32 * 0.25);
                match b % 8 {
                    0 | 3 => kick(&mut m, t, sr, 1.0),
                    4 => burst(&mut m, t, sr, 0.6, 0.18, 18.0, 1500.0, rng),
                    _ => {}
                }
                burst(&mut m, t, sr, 0.15, 0.03, 90.0, 8000.0, rng);
                b += 1;
            }
        }
    }
    normalize(&mut m, 0.0);
    m
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SfxStyle {
    /// Thuds and bangs at random times.
    Impacts,
    /// UI beeps.
    Beeps,
    /// Filtered noise sweeps.
    Whooshes,
    /// Metal clanks (inharmonic partials).
    Clanks,
    /// Gunshot-like cracks with a tail.
    Shots,
}

pub fn sfx(n: usize, sr: u32, style: SfxStyle, rng: &mut Rng) -> Vec<f32> {
    let mut x = vec![0.0f32; n];
    let secs = n as f32 / sr as f32;
    let mut t = 0.3 + rng.unit();
    while t < secs - 0.5 {
        let s = (t * sr as f32) as usize;
        match style {
            SfxStyle::Impacts => {
                kick(&mut x, s, sr, 1.0);
                burst(&mut x, s, sr, 0.5, 0.3, 14.0, 200.0, rng);
            }
            SfxStyle::Beeps => {
                let f = [880.0, 1320.0, 660.0][(rng.next_u64() % 3) as usize];
                for i in 0..(0.12 * sr as f32) as usize {
                    if s + i < n {
                        x[s + i] += 0.5 * (2.0 * PI * f * i as f32 / sr as f32).sin();
                    }
                }
            }
            SfxStyle::Whooshes => {
                let len = (0.8 * sr as f32) as usize;
                let w = white(len, rng);
                let mut lp = 0.0f32;
                for i in 0..len {
                    if s + i >= n {
                        break;
                    }
                    let ph = i as f32 / len as f32;
                    let fc = 300.0 + 4000.0 * (PI * ph).sin();
                    let a = (-2.0 * PI * fc / sr as f32).exp();
                    lp = (1.0 - a) * w[i] + a * lp;
                    x[s + i] += 1.2 * lp * (PI * ph).sin().powi(2);
                }
            }
            SfxStyle::Clanks => {
                for (k, f) in [523.0f32, 1187.0, 1931.0, 2741.0, 3517.0].iter().enumerate() {
                    for i in 0..(0.7 * sr as f32) as usize {
                        if s + i < n {
                            let tt = i as f32 / sr as f32;
                            x[s + i] += 0.3 / (k + 1) as f32 * (2.0 * PI * f * tt).sin() * (-tt * (6.0 + 3.0 * k as f32)).exp();
                        }
                    }
                }
                burst(&mut x, s, sr, 0.4, 0.02, 200.0, 2000.0, rng);
            }
            SfxStyle::Shots => {
                burst(&mut x, s, sr, 1.0, 0.6, 9.0, 100.0, rng);
                kick(&mut x, s, sr, 0.6);
            }
        }
        t += 0.8 + 1.7 * rng.unit();
    }
    normalize(&mut x, 0.0);
    x
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AmbienceStyle {
    /// Steady pink noise (air, hiss).
    Pink,
    /// Low rumble (traffic or a far-off engine).
    Rumble,
    /// Rain: dense tiny drops on a noise bed.
    Rain,
    /// Wind: noise with a slowly moving band and level.
    Wind,
    /// Room tone: fan and hum.
    Room,
}

pub fn ambience(n: usize, sr: u32, style: AmbienceStyle, rng: &mut Rng) -> Vec<f32> {
    let mut x = match style {
        AmbienceStyle::Pink => pink(n, rng),
        AmbienceStyle::Rumble => {
            let w = white(n, rng);
            lowpass(&w, 120.0, sr)
        }
        AmbienceStyle::Rain => {
            let mut x = highpass(&pink(n, rng), 1000.0, sr);
            normalize(&mut x, -6.0);
            let drops = (n as f32 / sr as f32 * 300.0) as usize;
            for _ in 0..drops {
                let s = (rng.unit() * n as f32) as usize;
                let a = 0.2 + 0.6 * rng.unit();
                for i in 0..96 {
                    if s + i < n {
                        x[s + i] += a * (rng.gauss() * 0.5) * (-(i as f32) / 12.0).exp();
                    }
                }
            }
            x
        }
        AmbienceStyle::Wind => {
            let w = white(n, rng);
            let mut y = vec![0.0f32; n];
            let mut lp = 0.0f32;
            for i in 0..n {
                let t = i as f32 / sr as f32;
                let fc = 500.0 + 250.0 * (2.0 * PI * 0.13 * t).sin() + 100.0 * (2.0 * PI * 0.31 * t).sin();
                let a = (-2.0 * PI * fc / sr as f32).exp();
                lp = (1.0 - a) * w[i] + a * lp;
                y[i] = lp * (1.0 + 0.4 * (2.0 * PI * 0.2 * t).sin());
            }
            y
        }
        AmbienceStyle::Room => {
            let mut f = lowpass(&white(n, rng), 600.0, sr);
            let mut h = hum(n, sr, 60.0);
            normalize(&mut f, 0.0);
            normalize(&mut h, -8.0);
            add(&f, &h)
        }
    };
    normalize(&mut x, 0.0);
    x
}
