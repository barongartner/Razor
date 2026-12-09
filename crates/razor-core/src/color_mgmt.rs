//! Color management settings: how footage in other color spaces (iPhone HDR, Display P3) lands
//! in a sequence. The math lives in `razor-colorspace`; these are only the choices stored in the
//! project file.
//!
//! Working space: every sequence works in Rec.709 primaries, SDR, gamma 2.4 (BT.1886),
//! display-referred, 0..1. That's what frames hold (see `razor-gpu`) and what export writes
//! (bt709 tags). HDR clips (HLG, PQ) are tone mapped into it when they're decoded, before
//! compositing, so effects, grades and scopes only ever see SDR Rec.709. This is what Premiere
//! ("Auto Tone Map Media"), Final Cut (tone map in a Rec.709 library) and Resolve (Rec.709
//! Gamma 2.4 timeline with HDR to SDR tone mapping) do by default.

use serde::{Deserialize, Serialize};

/// The color space a sequence works in. Only SDR Rec.709 for now; an HDR timeline would be a
/// new variant (frames would then hold scene light above 1.0).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkingSpace {
    /// Rec.709 primaries, BT.1886 gamma 2.4, SDR.
    #[default]
    Rec709,
}

/// The curve that squeezes HDR highlights into SDR.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToneMapper {
    /// Razor's default: the ITU-R BT.2390 roll-off per channel after a luminance-preserving
    /// gamut compression. Leaves skin and midtones alone, rolls highlights off smoothly, bright
    /// yellows stay yellow (what Resolve's DaVinci tone mapping looks like).
    #[default]
    Razor,
    /// BT.2390 on max(R,G,B) with exact hue: bright saturated colors come out darker and
    /// deeper (bright yellows lean amber).
    Bt2390,
    /// John Hable's filmic curve (Uncharted 2): punchier, darker mids, soft shoulder.
    Hable,
    /// ACES filmic (Stephen Hill's fit of the RRT and sRGB ODT): contrasty, warm highlights.
    Aces,
    /// No roll-off: HDR reference white goes to SDR white and anything brighter clips.
    Clip,
}

/// Sequence-level color settings (`SequenceSettings::color`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SequenceColor {
    #[serde(default)]
    pub working_space: WorkingSpace,
    /// Curve used for HDR clips whose `HdrMode` is `Auto`.
    #[serde(default)]
    pub tone_mapper: ToneMapper,
    /// Exposure trim for HDR clips, in stops (0 = none).
    #[serde(default)]
    pub hdr_exposure: f32,
    /// HDR luminance (cd/m2) that lands on SDR white before the roll-off. BT.2408 says 203:
    /// 75% HLG and 58% PQ, where a white shirt or a sheet of paper sits.
    #[serde(default = "default_reference_white")]
    pub hdr_reference_white: f32,
}

fn default_reference_white() -> f32 {
    203.0
}

impl Default for SequenceColor {
    fn default() -> Self {
        SequenceColor {
            working_space: WorkingSpace::Rec709,
            tone_mapper: ToneMapper::Razor,
            hdr_exposure: 0.0,
            hdr_reference_white: default_reference_white(),
        }
    }
}

/// Per-clip choice for HDR media (`ProjectSettings::media_color`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HdrMode {
    /// HDR clips get the sequence's tone mapper; SDR clips pass through (wide gamut SDR, like
    /// Display P3, still gets converted to Rec.709).
    #[default]
    Auto,
    /// Always tone map this clip: the sequence's curve, or Razor's when the sequence is set to
    /// `Clip` (so one clip can roll off while the rest clip).
    ToneMap,
    /// No roll-off for this clip: reference white to SDR white, brighter clips.
    Clip,
}

/// Per-media color overrides. Defaults mean "follow the file's tags and the sequence".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaColor {
    #[serde(default)]
    pub hdr_mode: HdrMode,
}

impl MediaColor {
    pub fn is_default(&self) -> bool {
        *self == MediaColor::default()
    }
}
