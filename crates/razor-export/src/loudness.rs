//! Integrated loudness (ITU-R BS.1770-4 / EBU R128) for normalizing an export: K-weighting, 400
//! ms blocks every 100 ms, the -70 LUFS absolute gate and the -10 LU relative gate. razor-audio
//! has the meters the UI shows; this is the same measurement for export, which only sees an
//! `AudioRenderer`, so it can run on the helper too.

use crate::preset::LoudnessTarget;
use crate::render::AudioRenderer;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

/// The two K-weighting stages for `rate` (high shelf, then high pass), from the BS.1770
/// analog prototypes so any sample rate works.
fn k_weighting(rate: u32) -> [Biquad; 2] {
    let fs = rate as f64;
    let (f0, g, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
    let k = (std::f64::consts::PI * f0 / fs).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b: [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    };
    let (f0, q) = (38.13547087602444, 0.5003270373238773);
    let k = (std::f64::consts::PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    let hp = Biquad { b: [1.0, -2.0, 1.0], a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0] };
    [shelf, hp]
}

/// Feeds interleaved samples, reports integrated loudness and sample peak.
pub struct Meter {
    filters: [Biquad; 2],
    /// Per channel, per stage: the two delayed values (direct form II transposed).
    state: Vec<[[f64; 2]; 2]>,
    channels: usize,
    hop: usize,
    in_hop: usize,
    acc: f64,
    /// K-weighted energy of each 100 ms hop, summed over channels.
    hops: Vec<f64>,
    peak: f32,
}

impl Meter {
    pub fn new(rate: u32, channels: usize) -> Meter {
        let channels = channels.max(1);
        Meter { filters: k_weighting(rate), state: vec![[[0.0; 2]; 2]; channels], channels, hop: (rate / 10).max(1) as usize, in_hop: 0, acc: 0.0, hops: Vec::new(), peak: 0.0 }
    }

    pub fn add(&mut self, interleaved: &[f32]) {
        for frame in interleaved.chunks_exact(self.channels) {
            for (c, &x) in frame.iter().enumerate() {
                self.peak = self.peak.max(x.abs());
                let mut v = x as f64;
                for (f, st) in self.filters.iter().zip(self.state[c].iter_mut()) {
                    let y = f.b[0] * v + st[0];
                    st[0] = f.b[1] * v - f.a[0] * y + st[1];
                    st[1] = f.b[2] * v - f.a[1] * y;
                    v = y;
                }
                // L, R and C weigh 1; surround channels aren't exported.
                self.acc += v * v;
            }
            self.in_hop += 1;
            if self.in_hop == self.hop {
                self.hops.push(self.acc);
                self.acc = 0.0;
                self.in_hop = 0;
            }
        }
    }

    /// Gated integrated loudness, LUFS. -inf for silence or under 400 ms.
    pub fn integrated(&self) -> f64 {
        let n = self.hop as f64 * 4.0;
        let blocks: Vec<f64> = self.hops.windows(4).map(|w| w.iter().sum::<f64>() / n).collect();
        let lufs = |z: f64| -0.691 + 10.0 * z.log10();
        let abs: Vec<f64> = blocks.into_iter().filter(|&z| z > 0.0 && lufs(z) > -70.0).collect();
        if abs.is_empty() {
            return f64::NEG_INFINITY;
        }
        let rel = lufs(abs.iter().sum::<f64>() / abs.len() as f64) - 10.0;
        let gated: Vec<f64> = abs.into_iter().filter(|&z| lufs(z) > rel).collect();
        if gated.is_empty() {
            return f64::NEG_INFINITY;
        }
        lufs(gated.iter().sum::<f64>() / gated.len() as f64)
    }

    /// Highest sample, dBFS.
    pub fn peak_db(&self) -> f64 {
        if self.peak > 0.0 { 20.0 * (self.peak as f64).log10() } else { f64::NEG_INFINITY }
    }
}

/// What normalization measured and did.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Normalized {
    pub measured_lufs: f64,
    pub peak_db: f64,
    pub gain_db: f64,
    pub target_lufs: f64,
}

/// Gain that brings `lufs` to the target without pushing `peak_db` over the ceiling.
pub fn gain_db(lufs: f64, peak_db: f64, t: LoudnessTarget) -> f64 {
    if !lufs.is_finite() {
        return 0.0;
    }
    let want = t.lufs - lufs;
    if peak_db.is_finite() { want.min(t.peak_db - peak_db) } else { want }
}

/// Measure `samples` sample frames of `audio` from sample index `start`, in blocks.
pub fn measure(audio: &mut dyn AudioRenderer, start: i64, samples: u64, mut cancelled: impl FnMut() -> bool) -> Result<(f64, f64)> {
    let ch = audio.channels().max(1) as usize;
    let mut m = Meter::new(audio.sample_rate(), ch);
    let block = (audio.sample_rate() / 10).max(1) as usize;
    let mut buf = vec![0f32; block * ch];
    let mut done = 0u64;
    while done < samples {
        if cancelled() {
            anyhow::bail!("cancelled");
        }
        let n = (samples - done).min(block as u64) as usize;
        audio.render(start + done as i64, &mut buf[..n * ch])?;
        m.add(&buf[..n * ch]);
        done += n as u64;
    }
    Ok((m.integrated(), m.peak_db()))
}

/// An `AudioRenderer` with a fixed gain on top.
pub struct Gain<'a> {
    pub inner: &'a mut (dyn AudioRenderer + 'a),
    pub gain: f32,
}

impl AudioRenderer for Gain<'_> {
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }
    fn channels(&self) -> u16 {
        self.inner.channels()
    }
    fn render(&mut self, start: i64, out: &mut [f32]) -> Result<()> {
        self.inner.render(start, out)?;
        for s in out.iter_mut() {
            *s *= self.gain;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, ch: usize, secs: f64, freq: f64, amp: f64) -> Vec<f32> {
        let n = (rate as f64 * secs) as usize;
        (0..n).flat_map(|i| std::iter::repeat_n((amp * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin()) as f32, ch)).collect()
    }

    #[test]
    fn ebu_reference_tone() {
        // EBU Tech 3341: a stereo 1 kHz sine at -23 dBFS reads -23.0 LUFS (within 0.1).
        for rate in [44100, 48000, 96000] {
            let mut m = Meter::new(rate, 2);
            m.add(&sine(rate, 2, 5.0, 1000.0, 10f64.powf(-23.0 / 20.0)));
            let l = m.integrated();
            assert!((l + 23.0).abs() < 0.1, "{rate}: {l}");
            assert!((m.peak_db() + 23.0).abs() < 0.05);
        }
    }

    #[test]
    fn gating_ignores_silence() {
        // 5 s of tone then 20 s of near silence: the gate keeps the reading at the tone's level.
        let rate = 48000;
        let mut s = sine(rate, 2, 5.0, 1000.0, 10f64.powf(-20.0 / 20.0));
        s.extend(sine(rate, 2, 20.0, 1000.0, 1e-5));
        let mut m = Meter::new(rate, 2);
        m.add(&s);
        assert!((m.integrated() + 20.0).abs() < 0.2, "{}", m.integrated());
        let mut q = Meter::new(rate, 2);
        q.add(&vec![0.0; 48000 * 2]);
        assert_eq!(q.integrated(), f64::NEG_INFINITY);
    }

    #[test]
    fn gain_respects_the_peak_ceiling() {
        let t = LoudnessTarget::new(-14.0);
        assert!((gain_db(-23.0, -12.0, t) - 9.0).abs() < 1e-9);
        // Peak at -3: only 2 dB of room under -1.
        assert!((gain_db(-23.0, -3.0, t) - 2.0).abs() < 1e-9);
        // Too loud: turned down.
        assert!((gain_db(-8.0, -0.1, t) + 6.0).abs() < 1e-9);
        assert_eq!(gain_db(f64::NEG_INFINITY, f64::NEG_INFINITY, t), 0.0);
    }
}
