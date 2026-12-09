//! The reels pack: effects, transitions and generators that make vertical sports and launch
//! edits look current. Glitch, VHS, RGB split, camera shake, zoom punch on beats, light leaks,
//! lens flares, letterbox, duotone, halftone, pixel sort, speed lines, tilt-shift, cutout
//! outline glow, flashes and strobes; whip pan, glitch, zoom punch, spin, light leak, flash,
//! shape wipes, doors, ink, bouncy slide and 3D flip transitions; animated gradient, film grain,
//! bokeh and grid backgrounds.
//!
//! The compositor calls `passes`, `transitions` and `generators` once at startup, next to
//! razor-fx's, and dispatches each registry id to the pass whose `kinds()` lists it. Ids live in
//! `razor_core::registry` (`registry/fx_extra.rs`): `razor.extra.*`, `razor.extra_transition.*`,
//! `razor.extra_gen.*`. Pipelines compile lazily; `warm_up` compiles them ahead of time.
//!
//! Conventions match razor-fx: frames are premultiplied, sRGB gamma-encoded Rgba16Float; pixel
//! parameters are pixels at full sequence resolution, multiplied by `PassCtx::scale`; time comes
//! from `PassCtx::local` so a frame always renders the same. Cost: every effect is one
//! full-size draw of at most a few texture reads per pixel (pixel sort and the motion blurs
//! read more, but only where needed), and the blurs run at a quarter or an eighth of the size.

mod effects;
mod generators;
mod kit;
mod motion;
mod params;
mod transitions;

use razor_gpu::{GeneratorPass, Gpu, TransitionPass, VideoPass};

pub use effects::ExtraFx;
pub use generators::ExtraGenerators;
pub use transitions::ExtraTransitions;

/// Registry ids implemented here.
pub mod ids {
    pub const RGB_SPLIT: &str = "razor.extra.rgb_split";
    pub const GLITCH: &str = "razor.extra.glitch";
    pub const VHS: &str = "razor.extra.vhs";
    pub const CAMERA_SHAKE: &str = "razor.extra.camera_shake";
    pub const ZOOM_PUNCH: &str = "razor.extra.zoom_punch";
    pub const LIGHT_LEAK: &str = "razor.extra.light_leak";
    pub const LENS_FLARE: &str = "razor.extra.lens_flare";
    pub const LETTERBOX: &str = "razor.extra.letterbox";
    pub const DUOTONE: &str = "razor.extra.duotone";
    pub const HALFTONE: &str = "razor.extra.halftone";
    pub const PIXEL_SORT: &str = "razor.extra.pixel_sort";
    pub const SPEED_LINES: &str = "razor.extra.speed_lines";
    pub const TILT_SHIFT: &str = "razor.extra.tilt_shift";
    pub const EDGE_GLOW: &str = "razor.extra.edge_glow";
    pub const FLASH: &str = "razor.extra.flash";
    pub const STROBE: &str = "razor.extra.strobe";

    pub const T_WHIP_PAN: &str = "razor.extra_transition.whip_pan";
    pub const T_GLITCH: &str = "razor.extra_transition.glitch";
    pub const T_ZOOM_PUNCH: &str = "razor.extra_transition.zoom_punch";
    pub const T_SPIN: &str = "razor.extra_transition.spin";
    pub const T_LIGHT_LEAK: &str = "razor.extra_transition.light_leak";
    pub const T_FLASH: &str = "razor.extra_transition.flash";
    pub const T_SHAPE_WIPE: &str = "razor.extra_transition.shape_wipe";
    pub const T_DOORS: &str = "razor.extra_transition.doors";
    pub const T_INK: &str = "razor.extra_transition.ink";
    pub const T_SLIDE_BOUNCE: &str = "razor.extra_transition.slide_bounce";
    pub const T_FLIP: &str = "razor.extra_transition.flip";

    pub const G_GRADIENT: &str = "razor.extra_gen.gradient";
    pub const G_GRAIN: &str = "razor.extra_gen.grain";
    pub const G_BOKEH: &str = "razor.extra_gen.bokeh";
    pub const G_GRID: &str = "razor.extra_gen.grid";
}

/// Every video effect in the pack.
pub fn passes(gpu: &Gpu) -> Vec<Box<dyn VideoPass>> {
    vec![Box::new(ExtraFx::new(kit::kit(gpu)))]
}

/// Every transition in the pack.
pub fn transitions(gpu: &Gpu) -> Vec<Box<dyn TransitionPass>> {
    vec![Box::new(ExtraTransitions::new(kit::kit(gpu)))]
}

/// Every generator in the pack.
pub fn generators(gpu: &Gpu) -> Vec<Box<dyn GeneratorPass>> {
    vec![Box::new(ExtraGenerators::new(kit::kit(gpu)))]
}

/// Ids handled by `passes`, `transitions` and `generators` (no GPU needed).
pub fn implemented() -> (Vec<&'static str>, Vec<&'static str>, Vec<&'static str>) {
    (effects::KINDS.to_vec(), transitions::KINDS.to_vec(), generators::KINDS.to_vec())
}

/// Compile every pipeline now. Blocking; run it on a background thread at startup, after
/// `passes` / `transitions` / `generators` (they own the shared pipeline cache).
pub fn warm_up(gpu: &Gpu) {
    kit::kit(gpu).warm_up();
}

/// The WGSL modules, for validation in tests.
#[doc(hidden)]
pub fn shader_sources() -> Vec<(&'static str, &'static str)> {
    vec![
        ("blur", concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/blur.wgsl"))),
        ("fx", concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/fx.wgsl"))),
        ("trans", concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/trans.wgsl"))),
        ("gen", concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/gen.wgsl"))),
    ]
}

#[cfg(test)]
mod tests {
    use razor_core::registry::{self, EffectKind, Hint};
    use razor_core::Value;

    const PREFIXES: [&str; 3] = ["razor.extra.", "razor.extra_transition.", "razor.extra_gen."];

    #[test]
    fn every_owned_registry_id_is_implemented_and_the_other_way_round() {
        let (video, trans, gens) = super::implemented();
        let owned: Vec<_> = registry::all().iter().filter(|d| PREFIXES.iter().any(|p| d.id.starts_with(p))).collect();
        assert_eq!(owned.len(), video.len() + trans.len() + gens.len(), "registry and implementation lists differ in size");
        for d in &owned {
            let list = match d.kind {
                EffectKind::Video => &video,
                EffectKind::Transition => &trans,
                EffectKind::Generator => &gens,
                k => panic!("{} has kind {k:?}", d.id),
            };
            assert!(list.contains(&d.id), "{} is registered but not implemented", d.id);
        }
        for (list, kind) in [(&video, EffectKind::Video), (&trans, EffectKind::Transition), (&gens, EffectKind::Generator)] {
            for id in list.iter() {
                let d = registry::get(id).unwrap_or_else(|| panic!("{id} is implemented but not registered"));
                assert_eq!(d.kind, kind, "{id}");
                assert!(PREFIXES.iter().any(|p| id.starts_with(p)), "{id} is outside the pack's id space");
            }
        }
        assert_eq!(video.len(), 16);
        assert_eq!(trans.len(), 11);
        assert_eq!(gens.len(), 4);
    }

    /// Descriptions are written for Claude: what it does and when to use it, no dashes Baron
    /// doesn't allow, and parameters with sane defaults inside their ranges.
    #[test]
    fn descriptors_are_sane() {
        for d in registry::all().iter().filter(|d| PREFIXES.iter().any(|p| d.id.starts_with(p))) {
            assert!(d.description.len() > 60, "{} needs a real description", d.id);
            assert!(!d.description.contains('\u{2014}') && !d.description.contains('\u{2013}'), "{} has a long dash", d.id);
            let mut names = std::collections::HashSet::new();
            for p in &d.params {
                assert!(names.insert(p.name), "{}.{} twice", d.id, p.name);
                assert!(!p.help.contains('\u{2014}') && !p.help.contains('\u{2013}'), "{}.{}", d.id, p.name);
                match &p.default {
                    Value::Float(v) => assert!(*v >= p.min && *v <= p.max && v.is_finite(), "{}.{} default {v} outside {}..{}", d.id, p.name, p.min, p.max),
                    Value::Int(v) => assert!((*v as f64) >= p.min && (*v as f64) <= p.max, "{}.{}", d.id, p.name),
                    Value::Choice(c) => assert!(p.choices.contains(&c.as_str()), "{}.{}", d.id, p.name),
                    Value::Color(c) => assert!([c.r, c.g, c.b, c.a].iter().all(|v| (0.0..=1.0).contains(v)), "{}.{}", d.id, p.name),
                    Value::Vec2(v) => assert!(v.iter().all(|x| (0.0..=1.0).contains(x)), "{}.{}", d.id, p.name),
                    Value::Text(_) | Value::Bool(_) => {}
                    other => panic!("{}.{} has an unexpected default {other:?}", d.id, p.name),
                }
                if let Some((lo, hi)) = p.soft {
                    assert!(lo >= p.min && hi <= p.max && lo < hi, "{}.{} soft range", d.id, p.name);
                }
                if p.hint == Hint::Position {
                    assert!(matches!(p.default, Value::Vec2(_)));
                }
            }
        }
    }

    /// Every parameter the passes multiply by `PassCtx::scale` is labelled px for the UI and Claude.
    #[test]
    fn pixel_params_say_so() {
        let scaled = [
            ("razor.extra.rgb_split", "amount"),
            ("razor.extra.glitch", "block_size"),
            ("razor.extra.glitch", "tear"),
            ("razor.extra.vhs", "bleed"),
            ("razor.extra.vhs", "jitter"),
            ("razor.extra.camera_shake", "intensity"),
            ("razor.extra.lens_flare", "size"),
            ("razor.extra.letterbox", "softness"),
            ("razor.extra.halftone", "size"),
            ("razor.extra.pixel_sort", "length"),
            ("razor.extra.speed_lines", "thickness"),
            ("razor.extra.tilt_shift", "blur"),
            ("razor.extra.edge_glow", "width"),
            ("razor.extra.edge_glow", "glow"),
            ("razor.extra_transition.glitch", "block_size"),
            ("razor.extra_transition.shape_wipe", "softness"),
            ("razor.extra_transition.shape_wipe", "border"),
            ("razor.extra_transition.ink", "scale"),
            ("razor.extra_transition.ink", "edge"),
            ("razor.extra_gen.grain", "size"),
            ("razor.extra_gen.bokeh", "size"),
            ("razor.extra_gen.grid", "spacing"),
            ("razor.extra_gen.grid", "thickness"),
        ];
        for (id, name) in scaled {
            let d = registry::get(id).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(d.param_desc(name).unwrap_or_else(|| panic!("{id}.{name}")).unit, "px", "{id}.{name} is in pixels");
        }
        // And nothing else claims px.
        let n = registry::all().iter().filter(|d| PREFIXES.iter().any(|p| d.id.starts_with(p))).flat_map(|d| d.params.iter()).filter(|p| p.unit == "px").count();
        assert_eq!(n, scaled.len(), "a px param is missing from the scaled list");
    }

    /// The WGSL parses and validates without a GPU (naga), so a typo fails here, not at runtime.
    #[test]
    fn shaders_validate() {
        for (name, src) in super::shader_sources() {
            let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }
}
