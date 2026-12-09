//! Quality numbers for tests and benchmarks: SNR, scale-invariant SDR, levels and alignment.

/// Plain SNR in dB of `estimate` against `reference`: 10 log10(|r|^2 / |e - r|^2).
pub fn snr(reference: &[f32], estimate: &[f32]) -> f64 {
    let n = reference.len().min(estimate.len());
    let (mut s, mut e) = (0.0f64, 0.0f64);
    for i in 0..n {
        let r = reference[i] as f64;
        let d = estimate[i] as f64 - r;
        s += r * r;
        e += d * d;
    }
    10.0 * (s.max(1e-20) / e.max(1e-20)).log10()
}

/// Scale-invariant signal-to-distortion ratio in dB (Le Roux et al. 2019). The standard
/// separation metric: it ignores overall gain, so a quieter but clean estimate still scores well.
pub fn si_sdr(reference: &[f32], estimate: &[f32]) -> f64 {
    let n = reference.len().min(estimate.len());
    let (mut rr, mut re) = (0.0f64, 0.0f64);
    for i in 0..n {
        rr += reference[i] as f64 * reference[i] as f64;
        re += reference[i] as f64 * estimate[i] as f64;
    }
    if rr <= 0.0 {
        return f64::NEG_INFINITY;
    }
    let a = re / rr;
    let (mut t, mut d) = (0.0f64, 0.0f64);
    for i in 0..n {
        let target = a * reference[i] as f64;
        let err = estimate[i] as f64 - target;
        t += target * target;
        d += err * err;
    }
    10.0 * (t.max(1e-20) / d.max(1e-20)).log10()
}

/// RMS level in dBFS.
pub fn rms_db(x: &[f32]) -> f64 {
    if x.is_empty() {
        return -200.0;
    }
    let p: f64 = x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len() as f64;
    10.0 * p.max(1e-20).log10()
}

/// Lag (in samples, within `-max_lag..=max_lag`) where `estimate` best lines up with
/// `reference`: positive means the estimate is late. Uses up to `window` samples from the middle.
pub fn best_lag(reference: &[f32], estimate: &[f32], max_lag: usize, window: usize) -> i64 {
    let n = reference.len().min(estimate.len());
    if n <= 2 * max_lag + 1 {
        return 0;
    }
    let w = window.min(n - 2 * max_lag);
    let start = (n - w) / 2;
    let mut best = (f64::MIN, 0i64);
    for lag in -(max_lag as i64)..=max_lag as i64 {
        let mut c = 0.0f64;
        for i in start..start + w {
            let j = (i as i64 + lag) as usize;
            c += reference[i] as f64 * estimate[j] as f64;
        }
        if c > best.0 {
            best = (c, lag);
        }
    }
    best.1
}

pub fn gain(x: &mut [f32], db: f64) {
    let g = 10f64.powf(db / 20.0) as f32;
    for v in x {
        *v *= g;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_behave() {
        let r: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin()).collect();
        let n: Vec<f32> = (0..4800).map(|i| ((i * 7919 % 1000) as f32 / 1000.0 - 0.5) * 0.1).collect();
        let mix: Vec<f32> = r.iter().zip(&n).map(|(a, b)| a + b).collect();
        let s = snr(&r, &mix);
        assert!((s - 10.0 * (power(&r) / power(&n)).log10()).abs() < 0.5, "{s}");
        // Gain doesn't change SI-SDR.
        let half: Vec<f32> = mix.iter().map(|v| v * 0.5).collect();
        assert!((si_sdr(&r, &mix) - si_sdr(&r, &half)).abs() < 1e-6);
        assert!(si_sdr(&r, &r) > 100.0);
        let mut late = vec![0.0f32; 7];
        late.extend_from_slice(&r[..r.len() - 7]);
        assert_eq!(best_lag(&r, &late, 20, 2000), 7);
    }

    fn power(x: &[f32]) -> f64 {
        x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len() as f64
    }
}
