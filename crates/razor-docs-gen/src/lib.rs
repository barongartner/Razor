//! Turns the razor-core effect registry into Markdown tables for
//! `docs/Effects, Color and Audio.md`.
//!
//! The doc keeps hand-written prose around a generated block. Everything between
//! `BEGIN_MARK` and `END_MARK` is owned by this crate. Regenerate it with:
//!
//! ```text
//! cargo run -p razor-docs-gen
//! ```
//!
//! The `generated_block_is_current` test fails when the registry changes and the doc wasn't
//! regenerated, so the docs can't drift from the code.

use razor_core::registry::{self, Category, EffectDescriptor, EffectKind, Hint, ParamDescriptor};
use razor_core::value::Value;
use std::fmt::Write;

pub const BEGIN_MARK: &str = "<!-- BEGIN GENERATED: razor-docs-gen. Do not edit by hand. -->";
pub const END_MARK: &str = "<!-- END GENERATED -->";

/// Path of the doc, relative to the workspace root.
pub const DOC_PATH: &str = "docs/Effects, Color and Audio.md";

/// The sections, in the order the doc shows them. Each descriptor lands in exactly one.
fn section_of(d: &EffectDescriptor) -> &'static str {
    match (d.kind, d.category) {
        (_, Category::Intrinsic) => "Built into every clip",
        (EffectKind::Transition, _) => "Video transitions",
        (EffectKind::AudioTransition, _) => "Audio transitions",
        (EffectKind::Generator, _) => "Generators",
        (EffectKind::Audio, _) => "Audio effects",
        (EffectKind::Video, Category::Color) => "Color tools",
        (EffectKind::Video, _) => "Video effects",
    }
}

const SECTIONS: &[&str] = &[
    "Built into every clip",
    "Video effects",
    "Color tools",
    "Video transitions",
    "Audio transitions",
    "Generators",
    "Audio effects",
];

fn category_name(c: Category) -> &'static str {
    match c {
        Category::Intrinsic => "Built in",
        Category::Blur => "Blur",
        Category::Sharpen => "Sharpen",
        Category::Stylize => "Stylize",
        Category::Distort => "Distort",
        Category::Color => "Color",
        Category::Keying => "Keying",
        Category::Stabilize => "Stabilize",
        Category::Time => "Time",
        Category::Generate => "Generate",
        Category::Transition => "Transition",
        Category::Audio => "Audio",
        Category::Utility => "Utility",
    }
}

/// Short number: no trailing zeros, at most 3 decimals.
fn num(v: f64) -> String {
    if v.is_infinite() {
        return if v > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let s = format!("{:.3}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

fn value_text(v: &Value) -> String {
    match v {
        Value::Float(f) => num(*f),
        Value::Int(i) => i.to_string(),
        Value::Bool(b) => if *b { "on".into() } else { "off".into() },
        Value::Color(c) => c.to_hex(),
        Value::Vec2(p) => format!("{}, {}", num(p[0]), num(p[1])),
        Value::Text(s) if s.is_empty() => "(empty)".into(),
        Value::Text(s) => format!("\"{s}\""),
        Value::Choice(s) => s.clone(),
        Value::Curve(c) => {
            if c.points.len() == 2 && c.points[0] == [0.0, 0.0] && c.points[1] == [1.0, 1.0] {
                "straight line".into()
            } else if c.points.iter().all(|p| p[1] == c.points[0][1]) {
                "flat".into()
            } else {
                format!("{} points", c.points.len())
            }
        }
        Value::Path(s) if s.is_empty() => "none".into(),
        Value::Path(s) => s.clone(),
        Value::Points(p) => format!("{} points", p.len()),
    }
}

/// The "Range" column: what values the control takes.
fn range_text(p: &ParamDescriptor) -> String {
    let unit = if p.unit.is_empty() { String::new() } else { format!(" {}", p.unit) };
    match p.hint {
        Hint::Choice => p.choices.join(", "),
        Hint::Toggle => "on, off".into(),
        Hint::Color => "color".into(),
        Hint::Curve => "curve".into(),
        Hint::File => "file".into(),
        Hint::Text => "text".into(),
        Hint::Points => "points".into(),
        Hint::Position => "x, y in frame units".into(),
        _ => {
            if let Some((lo, hi)) = p.soft {
                format!("{} to {}{} (slider), {} to {} typed", num(lo), num(hi), unit, num(p.min), num(p.max))
            } else if p.min == p.max {
                String::new()
            } else {
                format!("{} to {}{}", num(p.min), num(p.max), unit)
            }
        }
    }
}

/// Table cells can't hold pipes or newlines, and the docs are ASCII only.
fn cell(s: &str) -> String {
    let s = s.replace('|', "\\|").replace('\n', " ");
    s.chars()
        .map(|c| match c {
            '\u{2013}' | '\u{2014}' => '-',
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{00b0}' => 'd',
            '\u{00d7}' => 'x',
            c => c,
        })
        .collect()
}

fn effect_block(out: &mut String, d: &EffectDescriptor) {
    let _ = writeln!(out, "#### {}\n", cell(d.name));
    let mut tags = vec![format!("`{}`", d.id), category_name(d.category).to_string()];
    if d.needs_analysis {
        tags.push("needs a pass on the render helper first".into());
    }
    let _ = writeln!(out, "{}\n", tags.join(", "));
    let _ = writeln!(out, "{}\n", cell(d.description));
    if d.params.is_empty() {
        let _ = writeln!(out, "No settings.\n");
        return;
    }
    let _ = writeln!(out, "| Setting | Default | Range | Keyframes | What it does |");
    let _ = writeln!(out, "|---|---|---|---|---|");
    for p in &d.params {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} |",
            cell(p.label),
            cell(&value_text(&p.default)),
            cell(&range_text(p)),
            if p.keyframable { "yes" } else { "no" },
            cell(p.help),
        );
    }
    out.push('\n');
}

/// The generated block, markers included.
pub fn render() -> String {
    let all = registry::all();
    let mut out = String::new();
    out.push_str(BEGIN_MARK);
    out.push_str("\n\n");

    // Overview: every id in one table.
    let _ = writeln!(out, "### Everything at a glance\n");
    let _ = writeln!(out, "{} entries in the registry.\n", all.len());
    let _ = writeln!(out, "| Name | Id | Section | Helper pass |");
    let _ = writeln!(out, "|---|---|---|---|");
    for s in SECTIONS {
        for d in all.iter().filter(|d| section_of(d) == *s) {
            let _ = writeln!(
                out,
                "| {} | `{}` | {} | {} |",
                cell(d.name),
                d.id,
                s,
                if d.needs_analysis { "yes" } else { "" }
            );
        }
    }
    out.push('\n');

    for s in SECTIONS {
        let items: Vec<_> = all.iter().filter(|d| section_of(d) == *s).collect();
        if items.is_empty() {
            continue;
        }
        let _ = writeln!(out, "### {}\n", s);
        for d in items {
            effect_block(&mut out, d);
        }
    }
    out.push_str(END_MARK);
    out.push('\n');
    out
}

/// Replace the generated block inside `doc`. Appends it when the markers are missing.
pub fn splice(doc: &str) -> String {
    let block = render();
    match (doc.find(BEGIN_MARK), doc.find(END_MARK)) {
        (Some(a), Some(b)) if b > a => {
            let mut end = b + END_MARK.len();
            if doc[end..].starts_with('\n') {
                end += 1;
            }
            format!("{}{}{}", &doc[..a], block, &doc[end..])
        }
        _ => format!("{}\n{}", doc.trim_end(), "\n".to_string() + &block),
    }
}

/// Absolute path of the doc from this crate's manifest dir.
pub fn doc_file() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(DOC_PATH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_descriptor_lands_in_a_section() {
        for d in registry::all() {
            assert!(SECTIONS.contains(&section_of(d)), "{}", d.id);
        }
        let r = render();
        for d in registry::all() {
            assert!(r.contains(&format!("`{}`", d.id)), "{} missing", d.id);
        }
    }

    #[test]
    fn output_is_ascii() {
        let r = render();
        if let Some((i, c)) = r.char_indices().find(|(_, c)| !c.is_ascii()) {
            panic!("non-ASCII {:?} near: {}", c, &r[i.saturating_sub(60)..i]);
        }
    }

    #[test]
    fn generated_block_is_current() {
        let doc = std::fs::read_to_string(doc_file()).expect("read the doc");
        assert!(
            doc == splice(&doc),
            "{} is out of date with the registry. Run: cargo run -p razor-docs-gen",
            DOC_PATH
        );
    }
}
