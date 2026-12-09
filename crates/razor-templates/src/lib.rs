//! Razor's motion graphics templates: the ready-made library (lower thirds, hook text, score
//! bug, end cards, credits, the McKnight Mustangs set and more), the font-backed text measurer
//! that places them, and helpers for the app and the Ask AI tools.
//!
//! - The format and the timeline ops are in `razor-core` (`razor_core::template`,
//!   `ops/templates.rs`); the format reference is `assets/templates/Format.md`.
//! - The library is every `assets/templates/*.json`, embedded at build time. Thumbnails are in
//!   `assets/templates/previews/<id>.png`, made by the `template-previews` tool
//!   (`--features preview`).
//! - `add`, `update` and `relayout` wrap the core ops with the shared font measurer and import
//!   logo files into the bin first.

pub mod images;

#[cfg(feature = "fonts")]
pub mod fonts;

#[cfg(feature = "preview")]
pub mod raster;

#[cfg(feature = "preview")]
pub mod preview;

pub use razor_core::ops::{Fields, PlacedTemplate, TemplateInstance};
pub use razor_core::template::*;

use razor_core::{EditError, EditResult, ItemId, Project, SequenceId, Time};
use std::sync::OnceLock;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/library.rs"));
}

struct Lib {
    templates: Vec<Template>,
    errors: Vec<String>,
}

fn lib() -> &'static Lib {
    static L: OnceLock<Lib> = OnceLock::new();
    L.get_or_init(|| {
        let mut templates = Vec::new();
        let mut errors = Vec::new();
        for (file, json) in embedded::FILES {
            match Template::from_json(json) {
                Ok(t) => {
                    if format!("{}.json", t.id) != *file {
                        errors.push(format!("{file}: id {} doesn't match the file name", t.id));
                    }
                    templates.push(t);
                }
                Err(e) => errors.push(format!("{file}: {e}")),
            }
        }
        templates.sort_by(|a, b| (category_rank(&a.category), &a.name).cmp(&(category_rank(&b.category), &b.name)));
        Lib { templates, errors }
    })
}

/// Browser shelves in order.
pub const CATEGORIES: &[(&str, &str)] = &[
    ("lower_third", "Lower Thirds"),
    ("title", "Titles"),
    ("social", "Social"),
    ("callout", "Callouts"),
    ("caption", "Captions"),
    ("sports", "Sports"),
    ("app", "App Videos"),
    ("end_card", "End Cards"),
    ("credits", "Credits"),
    ("mustangs", "McKnight Mustangs"),
];

fn category_rank(c: &str) -> usize {
    CATEGORIES.iter().position(|(id, _)| *id == c).unwrap_or(CATEGORIES.len())
}

/// Every built-in template, by shelf then name.
pub fn library() -> &'static [Template] {
    &lib().templates
}

/// Problems with built-in template files (empty in a good build; the tests check).
pub fn library_errors() -> &'static [String] {
    &lib().errors
}

pub fn get(id: &str) -> Option<&'static Template> {
    library().iter().find(|t| t.id == id)
}

/// Templates matching every word of `query` (id, name, shelf, tags, description).
pub fn search(query: &str) -> Vec<&'static Template> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    library()
        .iter()
        .filter(|t| {
            let hay = format!("{} {} {} {} {}", t.id, t.name, t.category, t.tags.join(" "), t.description).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

/// Templates in a folder of `.json` files (user templates), with the files that failed.
pub fn load_dir(dir: &std::path::Path) -> (Vec<Template>, Vec<String>) {
    let mut ok = Vec::new();
    let mut bad = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return (ok, bad) };
    let mut paths: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map(|x| x == "json").unwrap_or(false)).collect();
    paths.sort();
    for p in paths {
        match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|s| Template::from_json(&s)) {
            Ok(t) => ok.push(t),
            Err(e) => bad.push(format!("{}: {e}", p.display())),
        }
    }
    (ok, bad)
}

/// The library as JSON for the Ask AI tools: id, name, shelf, description, canvases, length
/// and every field with its type and default.
pub fn catalog() -> serde_json::Value {
    serde_json::Value::Array(library().iter().map(summary).collect())
}

pub fn summary(t: &Template) -> serde_json::Value {
    serde_json::json!({
        "id": t.id,
        "name": t.name,
        "category": t.category,
        "description": t.description,
        "best_for": t.best_for,
        "duration": t.duration,
        "min_duration": t.min_len().secs(),
        "fields": t.fields.iter().map(|f| serde_json::json!({
            "id": f.id, "label": f.label, "type": f.kind, "default": f.default, "multiline": f.multiline, "help": f.help,
        })).collect::<Vec<_>>(),
        "instance_fields": {
            FIELD_SCALE: "percent, sizes the whole graphic around its anchors (default 100)",
            FIELD_OFFSET: "\"dx,dy\" in pixels at 1080, moves the whole graphic",
        },
    })
}

/// Put every image named in `fields` (or by a non-empty image default) into the bin.
pub fn import_images(p: &mut Project, t: &Template, fields: &Fields) -> EditResult<()> {
    for f in t.fields.iter().filter(|f| f.kind == FieldKind::Image) {
        let path = fields.get(&f.id).unwrap_or(&f.default).trim().to_string();
        if path.is_empty() || p.image_media(&path).is_some() {
            continue;
        }
        if !std::path::Path::new(&path).is_file() {
            return Err(EditError::Invalid(format!("{}: can't find {path}", f.label)));
        }
        images::import_image(p, &path)?;
    }
    Ok(())
}

/// Add a template instance with real text sizes (see `Project::add_template`).
#[cfg(feature = "fonts")]
#[allow(clippy::too_many_arguments)]
pub fn add(p: &mut Project, seq: SequenceId, t: &Template, at: Time, duration: Option<Time>, fields: &Fields, base_track: Option<usize>) -> EditResult<PlacedTemplate> {
    import_images(p, t, fields)?;
    p.add_template(seq, t, at, duration, fields, base_track, fonts::FontMeasure::shared())
}

/// Change an instance's fields (see `Project::update_template`).
#[cfg(feature = "fonts")]
pub fn update(p: &mut Project, seq: SequenceId, item: ItemId, changes: &Fields) -> EditResult<()> {
    if let Some(inst) = p.template_instance(seq, item) {
        if let Some(t) = p.template_def(&inst.template).cloned() {
            import_images(p, &t, changes)?;
        }
    }
    p.update_template(seq, item, changes, fonts::FontMeasure::shared())
}

/// Lay every instance in a sequence out again for its canvas (see `Project::relayout_templates`).
#[cfg(feature = "fonts")]
pub fn relayout(p: &mut Project, seq: SequenceId) -> EditResult<usize> {
    p.relayout_templates(seq, fonts::FontMeasure::shared())
}
