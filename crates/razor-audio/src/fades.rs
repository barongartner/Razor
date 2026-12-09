//! Crossfade and fade shapes for audio transitions.

/// How a fade moves gain from one side to the other.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FadeShape {
    /// Equal power: out = cos, in = sin. Loudness stays even through a crossfade of unrelated
    /// material. `razor.transition.audio_crossfade`.
    ConstantPower,
    /// Straight lines. Sums to exactly 1, so a crossfade of identical material is seamless.
    /// `razor.transition.audio_constant_gain`.
    ConstantGain,
    /// Linear in dB over 60 dB: drops away fast, swells in late.
    /// `razor.transition.audio_exponential`.
    Exponential,
}

impl FadeShape {
    pub fn from_kind(kind: &str) -> FadeShape {
        match kind {
            "razor.transition.audio_constant_gain" => FadeShape::ConstantGain,
            "razor.transition.audio_exponential" => FadeShape::Exponential,
            _ => FadeShape::ConstantPower,
        }
    }

    pub fn kind(self) -> &'static str {
        match self {
            FadeShape::ConstantPower => "razor.transition.audio_crossfade",
            FadeShape::ConstantGain => "razor.transition.audio_constant_gain",
            FadeShape::Exponential => "razor.transition.audio_exponential",
        }
    }

    /// Gain of the incoming side at progress `p` (0..1). The outgoing side uses `fade_in(1 - p)`.
    #[inline]
    pub fn fade_in(self, p: f64) -> f64 {
        let p = p.clamp(0.0, 1.0);
        match self {
            FadeShape::ConstantPower => (p * std::f64::consts::FRAC_PI_2).sin(),
            FadeShape::ConstantGain => p,
            FadeShape::Exponential => {
                // -60 dB to 0 dB linear in dB, offset so it starts at exactly 0.
                const FLOOR: f64 = 0.001;
                (10f64.powf(-3.0 * (1.0 - p)) - FLOOR) / (1.0 - FLOOR)
            }
        }
    }

    #[inline]
    pub fn fade_out(self, p: f64) -> f64 {
        self.fade_in(1.0 - p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_power_keeps_energy() {
        let s = FadeShape::ConstantPower;
        for i in 0..=100 {
            let p = i as f64 / 100.0;
            let e = s.fade_in(p).powi(2) + s.fade_out(p).powi(2);
            assert!((e - 1.0).abs() < 1e-12, "energy {e} at {p}");
        }
    }

    #[test]
    fn constant_gain_sums_to_one() {
        let s = FadeShape::ConstantGain;
        for i in 0..=100 {
            let p = i as f64 / 100.0;
            assert!((s.fade_in(p) + s.fade_out(p) - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn exponential_endpoints_and_shape() {
        let s = FadeShape::Exponential;
        assert!(s.fade_in(0.0).abs() < 1e-12);
        assert!((s.fade_in(1.0) - 1.0).abs() < 1e-12);
        // Halfway is -30 dB-ish: quiet, swells late.
        assert!(s.fade_in(0.5) < 0.05);
        assert!(s.fade_in(0.9) > 0.45);
        assert_eq!(FadeShape::from_kind("razor.transition.audio_crossfade"), FadeShape::ConstantPower);
    }
}
