//! Video effects, transitions and generators as GPU passes (WGSL on wgpu).
//!
//! The compositor calls `passes`, `transitions` and `generators` once at startup and dispatches
//! each registry id to the pass whose `kinds()` lists it. Pipelines compile lazily on first use;
//! call `warm_up` from a background thread at startup to compile them all ahead of time.
//!
//! Conventions (see razor-gpu): frames are premultiplied, sRGB gamma-encoded Rgba16Float.
//! Blurs, glow, film dissolve and motion blurs work in linear light. Pixel-sized parameters
//! (blur radius, distances, grain size, checker size) are pixels at full sequence resolution and
//! get multiplied by `PassCtx::scale`, so a half-res preview matches the export.

mod blur;
mod distort;
mod generators;
mod key;
mod kit;
mod params;
pub mod stabilize;
mod stylize;
mod transitions;

use razor_gpu::{GeneratorPass, Gpu, TransitionPass, VideoPass};

pub use blur::BlurFx;
pub use distort::DistortFx;
pub use generators::GeneratorFx;
pub use key::KeyFx;
pub use stylize::StylizeFx;
pub use transitions::TransitionFx;

/// Registry ids implemented here.
pub mod ids {
    pub const GAUSSIAN_BLUR: &str = "razor.blur.gaussian";
    pub const BOX_BLUR: &str = "razor.blur.box";
    pub const DIRECTIONAL_BLUR: &str = "razor.blur.directional";
    pub const RADIAL_BLUR: &str = "razor.blur.radial";
    pub const SHARPEN: &str = "razor.sharpen.sharpen";
    pub const UNSHARP_MASK: &str = "razor.sharpen.unsharp_mask";
    pub const GLOW: &str = "razor.stylize.glow";
    pub const DROP_SHADOW: &str = "razor.stylize.drop_shadow";
    pub const FILM_GRAIN: &str = "razor.stylize.grain";
    pub const MOSAIC: &str = "razor.stylize.mosaic";
    pub const POSTERIZE: &str = "razor.stylize.posterize";
    pub const INVERT: &str = "razor.stylize.invert";
    pub const TRANSFORM: &str = "razor.distort.transform";
    pub const MIRROR: &str = "razor.distort.mirror";
    pub const LENS_DISTORTION: &str = "razor.distort.lens";
    pub const STABILIZE: &str = "razor.distort.stabilize";
    pub const CHROMA_KEY: &str = "razor.key.chroma";
    pub const LUMA_KEY: &str = "razor.key.luma";

    pub const CROSS_DISSOLVE: &str = "razor.transition.cross_dissolve";
    pub const DIP_TO_BLACK: &str = "razor.transition.dip_to_black";
    pub const DIP_TO_WHITE: &str = "razor.transition.dip_to_white";
    pub const ADDITIVE_DISSOLVE: &str = "razor.transition.additive_dissolve";
    pub const FILM_DISSOLVE: &str = "razor.transition.film_dissolve";
    pub const WIPE: &str = "razor.transition.wipe";
    pub const CLOCK_WIPE: &str = "razor.transition.clock_wipe";
    pub const IRIS_ROUND: &str = "razor.transition.iris_round";
    pub const IRIS_BOX: &str = "razor.transition.iris_box";
    pub const PUSH: &str = "razor.transition.push";
    pub const SLIDE: &str = "razor.transition.slide";
    pub const ZOOM: &str = "razor.transition.zoom";
    pub const WHIP: &str = "razor.transition.whip";
    pub const LUMA_FADE: &str = "razor.transition.luma_fade";

    pub const SOLID: &str = "razor.gen.solid";
    pub const LINEAR_GRADIENT: &str = "razor.gen.linear_gradient";
    pub const RADIAL_GRADIENT: &str = "razor.gen.radial_gradient";
    pub const BARS: &str = "razor.gen.bars";
    pub const NOISE: &str = "razor.gen.noise";
    pub const CHECKERBOARD: &str = "razor.gen.checkerboard";
    pub const COUNTDOWN: &str = "razor.gen.countdown";
}

/// Every video effect in razor-fx (blurs, sharpen, stylize, distort, keying, stabilize).
pub fn passes(gpu: &Gpu) -> Vec<Box<dyn VideoPass>> {
    let k = kit::kit(gpu);
    vec![
        Box::new(BlurFx::new(k.clone())),
        Box::new(StylizeFx::new(k.clone())),
        Box::new(DistortFx::new(k.clone())),
        Box::new(KeyFx::new(k)),
    ]
}

/// Every video transition (the audio crossfade lives in razor-audio).
pub fn transitions(gpu: &Gpu) -> Vec<Box<dyn TransitionPass>> {
    vec![Box::new(TransitionFx::new(kit::kit(gpu)))]
}

/// Every generator (color matte, gradients, bars, noise, checkerboard, countdown).
pub fn generators(gpu: &Gpu) -> Vec<Box<dyn GeneratorPass>> {
    vec![Box::new(GeneratorFx::new(kit::kit(gpu)))]
}

/// Per-draw GPU timing for finding slow passes. Needs a device opened with
/// `TIMESTAMP_QUERY | TIMESTAMP_QUERY_INSIDE_ENCODERS`; otherwise `start` returns false.
/// Call `start`, encode the passes, `resolve` into the same encoder, submit, then `finish`.
pub mod profile {
    use razor_gpu::{wgpu, Gpu};

    pub fn start(gpu: &Gpu) -> bool {
        crate::kit::kit(gpu).profile_start()
    }

    pub fn resolve(gpu: &Gpu, encoder: &mut wgpu::CommandEncoder) {
        crate::kit::kit(gpu).profile_resolve(encoder)
    }

    /// Blocking. Each timed draw's fragment entry point and GPU milliseconds, in draw order.
    pub fn finish(gpu: &Gpu) -> Vec<(&'static str, f64)> {
        crate::kit::kit(gpu).profile_finish()
    }
}

/// Ids handled by `passes`, `transitions` and `generators` (no GPU needed).
pub fn implemented() -> (Vec<&'static str>, Vec<&'static str>, Vec<&'static str>) {
    let video = [blur::KINDS, stylize::KINDS, distort::KINDS, key::KINDS].concat();
    (video, transitions::KINDS.to_vec(), generators::KINDS.to_vec())
}

#[cfg(test)]
mod tests {
    use razor_core::registry::{self, EffectKind};

    #[test]
    fn every_owned_registry_id_is_implemented_and_the_other_way_round() {
        let (video, trans, gens) = super::implemented();
        let owned = |id: &str| {
            ["razor.blur.", "razor.sharpen.", "razor.stylize.", "razor.distort.", "razor.key.", "razor.gen."].iter().any(|p| id.starts_with(p))
                || (id.starts_with("razor.transition.") && !id.starts_with("razor.transition.audio_"))
        };
        for d in registry::all().iter().filter(|d| owned(d.id)) {
            let list = match d.kind {
                EffectKind::Video => &video,
                EffectKind::Transition => &trans,
                EffectKind::Generator => &gens,
                k => panic!("{} has kind {k:?}", d.id),
            };
            assert!(list.contains(&d.id), "{} is registered but not implemented", d.id);
            assert!(d.description.len() > 20, "{} needs a real description", d.id);
        }
        for (list, kind) in [(&video, EffectKind::Video), (&trans, EffectKind::Transition), (&gens, EffectKind::Generator)] {
            for id in list.iter() {
                let d = registry::get(id).unwrap_or_else(|| panic!("{id} is implemented but not registered"));
                assert_eq!(d.kind, kind, "{id}");
            }
        }
    }

    /// Every parameter the passes multiply by `PassCtx::scale` is labelled px for the UI and Claude.
    #[test]
    fn pixel_params_say_so() {
        let scaled = [
            ("razor.blur.gaussian", "radius"),
            ("razor.blur.box", "radius"),
            ("razor.blur.directional", "length"),
            ("razor.sharpen.unsharp_mask", "radius"),
            ("razor.stylize.glow", "radius"),
            ("razor.stylize.drop_shadow", "distance"),
            ("razor.stylize.drop_shadow", "softness"),
            ("razor.stylize.grain", "size"),
            ("razor.stylize.mosaic", "size"),
            ("razor.key.chroma", "choke"),
            ("razor.gen.noise", "scale"),
            ("razor.gen.checkerboard", "size"),
        ];
        for (id, name) in scaled {
            let d = registry::get(id).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(d.param_desc(name).unwrap_or_else(|| panic!("{id}.{name}")).unit, "px", "{id}.{name} is in pixels");
        }
    }
}

/// Compile every razor-fx pipeline now. Blocking; run it on a background thread at startup so
/// the first use of an effect doesn't hitch playback. Call it after `passes` / `transitions` /
/// `generators`: they own the shared pipeline cache, and warming a device nothing holds yet
/// compiles into a cache that is dropped right away.
pub fn warm_up(gpu: &Gpu) {
    kit::kit(gpu).warm_up();
}
