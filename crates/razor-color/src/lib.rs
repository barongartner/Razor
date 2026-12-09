//! Color correction, wheels, curves, LUTs, HSL qualifier, match color and scopes on the GPU.
//!
//! - `passes(&Gpu)` gives one `VideoPass` per `razor.color.*` id (see `KINDS`). The compositor
//!   creates them once at startup; their pipelines compile on a background thread right away,
//!   and a pass used before its pipeline is ready waits for it.
//! - `FusedGrade` applies a run of consecutive color effects in one fullscreen pass instead of
//!   one pass each; `fusable_runs` tells the compositor which runs of an effect stack qualify.
//!   `passes_and_fused(&Gpu)` builds both sharing one set of caches. See `fused.rs`.
//! - `Scopes` draws waveform, parade, vectorscope and histogram images from a frame.
//! - `SplitView` composes a before / after split for the viewer.
//! - `auto::auto_color` and `auto::match_color` solve Basic Correction from sampled frames on
//!   the CPU (Auto Color and Match Color on the Color page and in Ask AI).
//! - Feature `gpu` (default) has everything that draws; without it the crate is the CPU
//!   math, looks, cube files, stats from pixels and the auto solvers.
//! - `frame_stats` measures a frame; `match_params` and `auto_params` turn stats into params for
//!   `razor.color.match` and `razor.color.auto`.
//! - `CubeLut` parses and writes .cube files; `looks::look_cube` exports the built-in looks.
//!
//! Grading math works in sensible spaces, not raw RGB: exposure and white balance in
//! linear light; contrast, tone zones and offset in a log (ACEScct) curve pivoting on middle
//! gray; hue work in Oklab; saturation on display values around luma like an NLE slider. See
//! `math.rs`.

pub mod auto;
pub mod cube;
#[cfg(feature = "gpu")]
mod fused;
pub mod looks;
pub mod math;
#[cfg(feature = "gpu")]
mod passes;
#[cfg(feature = "gpu")]
pub mod scopes;
#[cfg(feature = "gpu")]
mod shared;
#[cfg(feature = "gpu")]
mod split;
pub mod stats;
#[cfg(feature = "gpu")]
pub mod util;

pub use cube::{CubeError, CubeLut};
#[cfg(feature = "gpu")]
pub use fused::{FusedGrade, FusedStats, MAX_FUSED, fusable_run, fusable_runs};
#[cfg(feature = "gpu")]
pub use passes::KINDS;
#[cfg(feature = "gpu")]
pub use scopes::{ScopeImage, ScopeKind, Scopes};
#[cfg(feature = "gpu")]
pub use split::SplitView;
pub use stats::{AutoGrade, ColorStats, auto_grade, auto_params, match_params};
#[cfg(feature = "gpu")]
pub use stats::{StatsComputer, frame_stats};

#[cfg(feature = "gpu")]
use razor_gpu::{Gpu, VideoPass};
#[cfg(feature = "gpu")]
use std::sync::Arc;

/// Every color effect as a pass. Pipelines start compiling on a background thread immediately.
#[cfg(feature = "gpu")]
pub fn passes(gpu: &Gpu) -> Vec<Box<dyn VideoPass>> {
    passes_and_fused(gpu).0
}

/// The passes plus a `FusedGrade` sharing their pipelines and lookup caches (baked curves, LUT
/// files, looks), so a LUT is loaded once whichever path draws it.
#[cfg(feature = "gpu")]
pub fn passes_and_fused(gpu: &Gpu) -> (Vec<Box<dyn VideoPass>>, FusedGrade) {
    let shared = Arc::new(shared::Shared::new(gpu));
    let warm = shared.clone();
    let _ = std::thread::Builder::new().name("razor-color pipelines".into()).spawn(move || warm.warm());
    let kit = Arc::new(passes::Kit::new(shared));
    (passes::build(&kit), FusedGrade::with_kit(kit))
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "gpu")]
    #[test]
    fn every_registered_color_id_has_a_pass() {
        let registered: Vec<&str> = razor_core::registry::all().iter().filter(|d| d.id.starts_with("razor.color.")).map(|d| d.id).collect();
        for id in &registered {
            assert!(super::KINDS.contains(id), "{id} has no pass");
        }
        for id in super::KINDS {
            assert!(registered.contains(id), "{id} is not registered");
        }
    }

    #[test]
    fn look_names_match_the_registry() {
        let d = razor_core::registry::get("razor.color.creative").unwrap();
        let choices = d.param_desc("look").unwrap().choices;
        assert_eq!(choices[0], "none");
        assert_eq!(&choices[1..], crate::looks::LOOK_NAMES);
    }

    #[test]
    fn descriptors_explain_every_param() {
        for d in razor_core::registry::all().iter().filter(|d| d.id.starts_with("razor.color.")) {
            assert!(d.description.len() > 40, "{}", d.id);
            for p in &d.params {
                assert!(!p.help.is_empty(), "{}.{} needs help text for Claude", d.id, p.name);
            }
        }
    }
}
