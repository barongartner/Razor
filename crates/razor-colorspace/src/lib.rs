//! Color spaces and HDR to SDR for Razor: what Premiere, Final Cut and Resolve do on their own
//! when you drop iPhone HDR clips into a Rec.709 timeline.
//!
//! Razor works in Rec.709, BT.1886 gamma 2.4, SDR (`razor_core::WorkingSpace::Rec709`). Every
//! clip is brought into it right after its Y'CbCr is turned into R'G'B', before compositing:
//!
//! 1. Decode the signal to linear light: BT.1886 power, sRGB, HLG (inverse OETF then the
//!    BT.2100 OOTF with the system gamma for a 1000 nit display) or PQ (ST 2084 EOTF), scaled
//!    so the HDR reference white (BT.2408: 203 nits, 75% HLG) is 1.0.
//! 2. Change primaries (BT.2020 or Display P3 to Rec.709, matrices from the chromaticities,
//!    checked against BT.2087) and compress the gamut so saturated colors roll into Rec.709
//!    at constant luminance and hue instead of clipping into neon (`gamut`).
//! 3. Tone map HDR highlights into SDR (`ToneMapper`), then slide anything still above white
//!    toward its own luminance.
//! 4. Encode back to gamma 2.4 (or the source's own SDR curve).
//!
//! Plain Rec.709 clips (and other SDR clips whose gamut already fits) are left exactly as they
//! are: `ConversionParams::is_identity()` is true and the shader returns early.
//!
//! The default tone mapper, `ToneMapper::Razor`, is BT.2390's EETF (the ITU's own HDR to
//! lower-peak curve, a Hermite roll-off in PQ space that is the identity below the knee)
//! applied to each channel, with the luminance-preserving gamut compression in front. Picked
//! on Baron's iPhone 17 footage against ffmpeg's zscale+tonemap and libplacebo (mpv's
//! renderer, with the Dolby Vision RPU applied): it is the one of ours that matched
//! libplacebo. Skin and everything under about 88 nits keep the camera's rendering exactly,
//! diffuse white (203 nits) lands at 90%, the 1000 nit peak at 100% with a smooth shoulder,
//! and bright saturated colors drift toward their secondaries the way film and Resolve's
//! DaVinci tone mapping do (bright yellow stays yellow). The alternatives fail on the same
//! footage: a hue-exact max(R,G,B) or luminance mapping turned yellow chairs amber-orange
//! (darkened yellow reads as orange), ICtCp intensity mapping turned them pink, Hable is dull
//! and dark (diffuse white at 75%), ACES flattens, Clip blows half a white table out.
//! See `tests/real_footage.rs` for the comparison sheets.
//!
//! Modules: `transfer` (curves), `primaries` (gamuts and matrices), `ycbcr` (matrix
//! coefficients and a reference decode), `gamut` (compression), `tonemap` (curves),
//! `colorspace` (`ColorSpace` from ffmpeg tags), `params` (`ConversionParams`, `to_display`),
//! `lut` (the same conversion as a .cube for ffmpeg jobs: proxies, helper exports).

pub mod colorspace;
pub mod gamut;
pub mod lut;
pub mod params;
pub mod primaries;
pub mod tonemap;
pub mod transfer;
pub mod ycbcr;

pub use colorspace::{ColorSpace, Hint};
pub use params::{ConversionOptions, ConversionParams, conversion_for, conversion_for_clip, conversion_with, to_display};
pub use primaries::Primaries;
pub use razor_core::{HdrMode, MediaColor, SequenceColor, ToneMapper, WorkingSpace};
pub use transfer::Transfer;
pub use ycbcr::YuvMatrix;

/// The WGSL side.
pub mod wgsl {
    /// Declares `struct RazorColor` and `fn razor_to_display(rgb: vec3<f32>, p: RazorColor) ->
    /// vec3<f32>`, plus helpers prefixed `razor_`. Concatenate it ahead of the shader that
    /// uses it. The uniform layout is documented on `ConversionParams` and at the top of the
    /// snippet.
    pub const SNIPPET: &str = include_str!("razor_colorspace.wgsl");
}

/// Uniforms for one clip of a project: its probed tags, its override, its sequence.
pub fn conversion_for_media(project: &razor_core::Project, seq: razor_core::SequenceId, media: razor_core::MediaId) -> ConversionParams {
    let Some(item) = project.media(media) else { return ConversionParams::identity() };
    let Some(video) = item.info.video.as_ref() else { return ConversionParams::identity() };
    let color = project.sequence(seq).map(|s| s.settings.color.clone()).unwrap_or_default();
    conversion_for_clip(&ColorSpace::from_video_info(video), &color, &project.media_color(media))
}
