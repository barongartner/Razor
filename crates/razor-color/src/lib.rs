//! Color correction, wheels, curves, LUTs, HSL qualifier, match color and scopes on the GPU.
//!
//! - `passes(&Gpu)` gives one `VideoPass` per `razor.color.*` id (see `KINDS`). The compositor
//!   creates them once at startup; their pipelines compile on a background thread right away,
//!   and a pass used before its pipeline is ready waits for it.
//! - `Scopes` draws waveform, parade, vectorscope and histogram images from a frame.
//! - `SplitView` composes a before / after split for the viewer.
//! - `frame_stats` measures a frame; `match_params` and `auto_params` turn stats into params for
//!   `razor.color.match` and `razor.color.auto`.
//! - `CubeLut` parses and writes .cube files; `looks::look_cube` exports the built-in looks.
//!
//! Grading math works in sensible spaces, not raw RGB: exposure and white balance in
//! linear light; contrast, tone zones and offset in a log (ACEScct) curve pivoting on middle
//! gray; hue work in Oklab; saturation on display values around luma like an NLE slider. See
//! `math.rs`.

pub mod cube;
pub mod looks;
pub mod math;
mod passes;
pub mod scopes;
mod shared;
mod split;
pub mod stats;
pub mod util;

pub use cube::{CubeError, CubeLut};
pub use passes::KINDS;
pub use scopes::{ScopeImage, ScopeKind, Scopes};
pub use split::SplitView;
pub use stats::{AutoGrade, ColorStats, StatsComputer, auto_grade, auto_params, frame_stats, match_params};

use razor_gpu::{Gpu, VideoPass};
use std::sync::Arc;

/// Every color effect as a pass. Pipelines start compiling on a background thread immediately.
pub fn passes(gpu: &Gpu) -> Vec<Box<dyn VideoPass>> {
    let shared = Arc::new(shared::Shared::new(gpu));
    let warm = shared.clone();
    let _ = std::thread::Builder::new().name("razor-color pipelines".into()).spawn(move || warm.warm());
    passes::build(&Arc::new(passes::Kit::new(shared)))
}

#[cfg(test)]
mod tests {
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
