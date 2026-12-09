//! Local fallback tagger: dialogue / music / SFX / ambience from hand-made signal features, in
//! plain Rust, when the helper is offline. Much cruder than CNN14 (see the crate docs for
//! measured accuracy), but it runs anywhere in a few ms per second of audio.
//!
//! Per 2 s window (1 s hop) at 16 kHz:
//! - `voiced`: share of frames with a clear pitch (autocorrelation peak, 80 to 400 Hz)
//! - `syllabic`: share of level modulation at 2 to 8 Hz (speech's syllable rate)
//! - `dyn_db`: spread of frame levels (p95 minus p10)
//! - `density`: share of frames within 12 dB of the loudest
//! - `flatness`: spectral flatness (noise is flat, tones are peaky)
//! - `stability`: share of spectral peaks still there 100 ms later (held notes)
//! - `beat`: how periodic the onsets are at 0.25 to 1 s (rhythm)
//! - `onsets`: sharp level jumps per second
//! - `peaks`: median count of spectral peaks in sounding frames (a test tone has one or two,
//!   chords and voices many)
//! - `flux`: spectral flux relative to the spectrum's size (how much the sound changes at all;
//!   a held test tone is near 0, and its `beat` is then 0 rather than the rhythm of rounding)

use crate::tags::{ClipTags, RoleScores, WindowTag};
use crate::wav::Audio;
use rustfft::{FftPlanner, num_complex::Complex};
use serde::Serialize;

const SR: usize = 16_000;
const FRAME: usize = 512;
const NFFT: usize = 1024;
const HOP: usize = 160; // 10 ms
const FPS: f64 = SR as f64 / HOP as f64;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Features {
    pub level_db: f64,
    pub voiced: f64,
    pub syllabic: f64,
    pub dyn_db: f64,
    /// Share of frames within 12 dB of the loudest (sparse effects are low, beds are high).
    pub density: f64,
    pub flatness: f64,
    pub stability: f64,
    pub beat: f64,
    pub onsets: f64,
    #[serde(default)]
    pub flux: f64,
    #[serde(default)]
    pub peaks: f64,
}

struct Frame {
    db: f64,
    flat: f64,
    voicing: f64,
    peaks: Vec<u16>,
    flux: f64,
    /// Sum of the spectrum's magnitudes, to put `flux` in proportion.
    mag: f64,
}

/// Mono at 16 kHz: box low-pass, then linear interpolation.
fn to_16k(x: &[f32], rate: u32) -> Vec<f32> {
    if rate as usize == SR {
        return x.to_vec();
    }
    let k = ((rate as f64 / SR as f64).ceil() as usize).max(1);
    let mut lp = vec![0.0f32; x.len()];
    let mut acc = 0.0f32;
    for i in 0..x.len() {
        acc += x[i];
        if i >= k {
            acc -= x[i - k];
        }
        lp[i] = acc / k.min(i + 1) as f32;
    }
    let n = (x.len() as f64 * SR as f64 / rate as f64) as usize;
    let step = rate as f64 / SR as f64;
    // Box filter delays by (k - 1) / 2 samples; undo it.
    let delay = (k as f64 - 1.0) / 2.0;
    (0..n)
        .map(|i| {
            let p = i as f64 * step + delay;
            let j = p.floor() as usize;
            let f = (p - j as f64) as f32;
            let a = lp.get(j).copied().unwrap_or(0.0);
            let b = lp.get(j + 1).copied().unwrap_or(a);
            a + (b - a) * f
        })
        .collect()
}

fn frames(x: &[f32]) -> Vec<Frame> {
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(NFFT);
    let ifft = planner.plan_fft_inverse(NFFT);
    let win: Vec<f32> = (0..FRAME).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FRAME as f32).cos()).collect();
    // The Hann window's own autocorrelation, to undo its taper on long lags (Boersma 1993), so
    // a low male voice with 3 periods per frame still reads as voiced.
    let wac: Vec<f32> = (0..=200).map(|l| (0..FRAME - l).map(|i| win[i] * win[i + l]).sum::<f32>()).collect();
    let mut out = Vec::new();
    let mut prev_mag: Vec<f32> = vec![0.0; NFFT / 2 + 1];
    let mut buf = vec![Complex::new(0.0f32, 0.0); NFFT];
    let mut i = 0;
    while i + FRAME <= x.len() {
        let seg = &x[i..i + FRAME];
        let e: f64 = seg.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / FRAME as f64;
        for (k, b) in buf.iter_mut().enumerate() {
            *b = Complex::new(if k < FRAME { seg[k] * win[k] } else { 0.0 }, 0.0);
        }
        fft.process(&mut buf);
        let pw: Vec<f32> = buf[..NFFT / 2 + 1].iter().map(|c| c.norm_sqr()).collect();
        let mag: Vec<f32> = pw.iter().map(|p| p.sqrt()).collect();
        // Flatness over 94 Hz to 7 kHz.
        let (lo, hi) = (6, 448);
        let mut lsum = 0.0f64;
        let mut sum = 0.0f64;
        for p in &pw[lo..hi] {
            let v = *p as f64 + 1e-12;
            lsum += v.ln();
            sum += v;
        }
        let m = (hi - lo) as f64;
        let flat = (lsum / m).exp() / (sum / m);
        // Peaks up to 5 kHz, within 25 dB of the frame's strongest bin.
        let maxp = pw[lo..320].iter().cloned().fold(0.0f32, f32::max);
        let mut peaks = Vec::new();
        for k in lo.max(1)..320 {
            if pw[k] > pw[k - 1] && pw[k] >= pw[k + 1] && pw[k] > maxp * 0.003 {
                peaks.push(k as u16);
            }
        }
        // Autocorrelation from the power spectrum; voicing = best normalized peak at 80-400 Hz.
        for (k, b) in buf.iter_mut().enumerate() {
            let kk = if k <= NFFT / 2 { k } else { NFFT - k };
            *b = Complex::new(pw[kk], 0.0);
        }
        ifft.process(&mut buf);
        let r0 = buf[0].re.max(1e-12);
        let voicing = (40..=200).map(|l| (buf[l].re / r0) * (wac[0] / wac[l])).fold(f32::MIN, f32::max).min(1.0) as f64;
        let flux: f64 = mag.iter().zip(&prev_mag).map(|(a, b)| ((a - b).max(0.0)) as f64).sum::<f64>();
        let msum: f64 = mag.iter().map(|m| *m as f64).sum();
        prev_mag = mag;
        out.push(Frame { db: 10.0 * (e + 1e-12).log10(), flat, voicing, peaks, flux, mag: msum });
        i += HOP;
    }
    out
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn features(fr: &[Frame]) -> Features {
    if fr.is_empty() {
        return Features { level_db: -120.0, ..Default::default() };
    }
    let mean_pow = fr.iter().map(|f| 10f64.powf(f.db / 10.0)).sum::<f64>() / fr.len() as f64;
    let level_db = 10.0 * (mean_pow + 1e-12).log10();
    let mut dbs: Vec<f64> = fr.iter().map(|f| f.db).collect();
    let top = percentile(&mut dbs.clone(), 0.99);
    let dyn_db = percentile(&mut dbs.clone(), 0.95) - percentile(&mut dbs, 0.1);
    let density = fr.iter().filter(|f| f.db > top - 12.0).count() as f64 / fr.len() as f64;
    let active: Vec<&Frame> = fr.iter().filter(|f| f.db > (top - 30.0).max(-70.0)).collect();
    let na = active.len().max(1) as f64;
    let voiced = active.iter().filter(|f| f.voicing > 0.5).count() as f64 / na;
    let mut flats: Vec<f64> = active.iter().map(|f| f.flat).collect();
    let flatness = percentile(&mut flats, 0.5);
    // Peak stability: peaks still present (within a bin) 10 frames later, over active frames.
    let lag = 10;
    let (mut kept, mut total) = (0usize, 0usize);
    for t in lag..fr.len() {
        let (a, b) = (&fr[t - lag], &fr[t]);
        if a.db < top - 30.0 || b.db < top - 30.0 {
            continue;
        }
        for p in &a.peaks {
            total += 1;
            if b.peaks.iter().any(|q| (*q as i32 - *p as i32).abs() <= 1) {
                kept += 1;
            }
        }
    }
    let stability = if total > 0 { kept as f64 / total as f64 } else { 0.0 };
    let mut npk: Vec<f64> = active.iter().map(|f| f.peaks.len() as f64).collect();
    let peaks = percentile(&mut npk, 0.5);
    // Level modulation spectrum.
    let env: Vec<f64> = fr.iter().map(|f| f.db.max(top - 40.0)).collect();
    let mean = env.iter().sum::<f64>() / env.len() as f64;
    let n = env.len();
    let mut band = 0.0;
    let mut all = 0.0;
    let mut fhz = 0.5;
    while fhz <= 20.0 {
        let w = 2.0 * std::f64::consts::PI * fhz / FPS;
        let (mut re, mut im) = (0.0, 0.0);
        for (t, v) in env.iter().enumerate() {
            re += (v - mean) * (w * t as f64).cos();
            im += (v - mean) * (w * t as f64).sin();
        }
        let p = re * re + im * im;
        all += p;
        if (2.0..=8.0).contains(&fhz) {
            band += p;
        }
        fhz += 0.5;
    }
    let syllabic = if all > 0.0 { band / all } else { 0.0 };
    // Onsets: positive spectral flux, normalized; rhythm from its autocorrelation.
    let fl: Vec<f64> = fr.iter().map(|f| f.flux).collect();
    let fm = fl.iter().sum::<f64>() / n as f64;
    let fc: Vec<f64> = fl.iter().map(|v| v - fm).collect();
    let r0: f64 = fc.iter().map(|v| v * v).sum::<f64>().max(1e-12);
    let flux = fm / (fr.iter().map(|f| f.mag).sum::<f64>() / n as f64).max(1e-12);
    // A sound that doesn't change has no onsets to be periodic: its flux is rounding noise.
    let beat = if flux < 0.01 {
        0.0
    } else {
        (25..=100.min(n.saturating_sub(1))).map(|l| fc.iter().zip(&fc[l..]).map(|(a, b)| a * b).sum::<f64>() / r0).fold(0.0f64, f64::max)
    };
    let onsets = (3..n).filter(|&t| fr[t].db - fr[t - 3].db > 9.0 && fr[t].db > top - 20.0).count() as f64 / (n as f64 / FPS);
    Features { level_db, voiced, syllabic, dyn_db, density, flatness, stability, beat, onsets, flux, peaks }
}

fn sig(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

/// Role scores (0..1 each) from window features. Hand-set thresholds: speech has pitch, a 2 to
/// 8 Hz level wobble and moving harmonics (low `stability`); music holds steady harmonics with
/// some regularity, or has a beat on a sound that isn't noise; beds are steady in level;
/// anything else that comes and goes sparsely is an effect. What fits none of them (talk-like
/// noise with no pitch, a held test tone) scores low everywhere and stays untagged.
pub fn classify(f: &Features) -> RoleScores {
    let steady = sig((9.0 - f.dyn_db) / 2.0);
    // Speech-like: pitched, syllabic, harmonics on the move. A beat found in it is the
    // syllable rate, not rhythm.
    let speechy = sig((f.voiced - 0.4) / 0.06) * sig((0.4 - f.stability) / 0.05) * sig((f.syllabic - 0.3) / 0.06);
    // A beat makes music only on a sound that isn't noise (gated noise and gunfire have
    // periodic onsets too) and isn't speech.
    let not_noise = sig((0.2 - f.flatness) / 0.04);
    let rhythm = sig((f.beat - 0.28) / 0.04) * sig((f.onsets - 0.8) / 0.3) * not_noise * (1.0 - speechy);
    // Held harmonics make music when there's more than one of them: a lone held peak is a
    // test tone (a camera's 1 kHz, a sine on a slate), not a song.
    let tonal = sig((f.stability - 0.6) / 0.06) * sig((f.beat - 0.12) / 0.04) * sig((f.peaks - 1.5) / 0.25);
    let music = rhythm.max(tonal);
    let dialogue = sig((f.voiced - 0.25) / 0.06)
        * sig((f.syllabic - 0.2) / 0.05)
        * sig((0.45 - f.stability) / 0.05)
        * sig((0.4 - f.beat) / 0.04)
        * sig((0.15 - f.flatness) / 0.04)
        * sig((f.density - 0.15) / 0.04)
        * (1.0 - steady);
    // A bed is steady in level and not one held note (a test tone is neither bed nor music).
    let held_tone = sig((f.stability - 0.95) / 0.01) * sig((1.5 - f.peaks) / 0.25);
    let ambience = steady * (1.0 - tonal) * (1.0 - held_tone);
    // Effects come and go: sparse in time. Something that fills its time without being speech,
    // music or a bed is unknown, not an effect.
    let sfx = (1.0 - steady) * (1.0 - dialogue.max(music)) * sig((0.35 - f.density) / 0.06);
    RoleScores { dialogue, music, sfx, ambience }
}

/// Window features over a whole clip (2 s windows, 1 s hop), for tests and debugging.
pub fn window_features(audio: &Audio) -> Vec<(f64, f64, Features)> {
    let x = to_16k(&audio.mono(), audio.rate);
    let fr = frames(&x);
    let fpw = 2 * FPS as usize;
    let hop = FPS as usize;
    let mut out = Vec::new();
    let mut s = 0usize;
    loop {
        let e = (s + fpw).min(fr.len());
        out.push((s as f64 / FPS, (e as f64 / FPS).min(audio.seconds()), features(&fr[s..e])));
        if e >= fr.len() {
            break;
        }
        s += hop;
    }
    out
}

/// Tag a clip locally.
pub fn tag(audio: &Audio) -> ClipTags {
    let windows = window_features(audio)
        .into_iter()
        .map(|(start, end, f)| WindowTag { start, end, level_db: f.level_db, scores: classify(&f), top: Vec::new(), heuristic: None })
        .collect();
    ClipTags { model: "heuristic".into(), duration: audio.seconds(), window: 2.0, hop: 1.0, windows }
}
