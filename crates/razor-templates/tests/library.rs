//! Every template in the library parses, lays out on all four canvases with real fonts, passes
//! `Project::validate`, keeps its text inside the frame, and round-trips field edits.

use razor_core::template::{Content, ResolveCtx, Template};
use razor_core::*;
use razor_templates::fonts::FontMeasure;
use razor_templates::{catalog, get, images, library, library_errors, Fields, FieldKind};
use std::path::{Path, PathBuf};

const ASPECTS: [(&str, u32, u32); 4] = [("16:9", 1920, 1080), ("9:16", 1080, 1920), ("1:1", 1080, 1080), ("4:5", 1080, 1350)];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn logo() -> String {
    repo().join("assets/brand/mark.png").canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_string()
}

/// A project with one sequence of the given size and a clip on V1 under where the template goes.
fn project(w: u32, h: u32) -> (Project, SequenceId) {
    let mut p = Project::new("templates");
    let seq = p.active_sequence.unwrap();
    let mut st = p.sequence(seq).unwrap().settings.clone();
    st.width = w;
    st.height = h;
    p.set_sequence_settings(seq, st).unwrap();
    (p, seq)
}

fn image_fields(t: &Template) -> Fields {
    t.fields.iter().filter(|f| f.kind == FieldKind::Image).map(|f| (f.id.clone(), logo())).collect()
}

fn assert_valid(p: &Project) {
    if let Err(e) = p.validate() {
        panic!("project invalid:\n{}", e.join("\n"));
    }
}

#[test]
fn library_parses_with_unique_ids_and_previews() {
    assert!(library_errors().is_empty(), "{}", library_errors().join("\n"));
    let lib = library();
    assert!(lib.len() >= 25, "only {} templates", lib.len());
    let mut ids: Vec<&str> = lib.iter().map(|t| t.id.as_str()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), lib.len(), "duplicate template ids");
    for t in lib {
        assert!(!t.description.is_empty(), "{} needs a description", t.id);
        assert!(razor_templates::CATEGORIES.iter().any(|(c, _)| *c == t.category), "{}: unknown category {}", t.id, t.category);
        // Serializing and parsing again gives the same template (project files store them).
        let back = Template::from_json(&t.to_json()).unwrap();
        assert_eq!(&back, t, "{} doesn't round-trip", t.id);
        let png = repo().join(format!("assets/templates/previews/{}.png", t.id));
        assert!(png.is_file(), "{} has no preview at {}", t.id, png.display());
    }
    let mustangs: Vec<&Template> = lib.iter().filter(|t| t.category == "mustangs").collect();
    assert!(mustangs.len() >= 3);
    for t in mustangs {
        let fonts: Vec<String> = t.layers.iter().filter_map(|l| l.style.as_ref().and_then(|s| s.font.clone())).collect();
        assert!(fonts.iter().all(|f| f.starts_with("Anton") || f.starts_with("Barlow Condensed")), "{}: Mustangs type is Anton and Barlow Condensed, got {fonts:?}", t.id);
    }
}

#[test]
fn bundled_and_template_fonts_are_installed() {
    let m = FontMeasure::shared();
    let mut missing = Vec::new();
    m.with(|fs| {
        for f in ["Anton", "Barlow Condensed", "Barlow Condensed SemiBold", "Barlow Condensed ExtraBold", "Barlow Condensed Medium"] {
            if !razor_templates::fonts::has_family(fs, f) {
                missing.push(f.to_string());
            }
        }
    });
    assert!(missing.is_empty(), "bundled fonts missing: {missing:?}");
    // SF Pro is local to Baron's PC; only check it when the folder is there.
    if Path::new(r"F:\Space\SF Pro Fonts").is_dir() {
        m.with(|fs| {
            for f in ["SF Pro Display", "SF Pro Text", "SF Pro Rounded"] {
                assert!(razor_templates::fonts::has_family(fs, f), "{f} not loaded");
            }
        });
    }
}

#[test]
fn every_template_lays_out_on_every_canvas() {
    let m = FontMeasure::shared();
    let mut problems = Vec::new();
    for t in library() {
        for (aspect, w, h) in ASPECTS {
            let (mut p, seq) = project(w, h);
            let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
            p.add_color_matte(seq, v1, Time::ZERO, Time::from_secs(30.0), Rgba::rgb(0.2, 0.3, 0.4)).unwrap();
            let fields = image_fields(t);
            for path in fields.values() {
                images::import_image(&mut p, path).unwrap();
            }
            let placed = match p.add_template(seq, t, Time::from_secs(1.0), None, &fields, None, m) {
                Ok(x) => x,
                Err(e) => {
                    problems.push(format!("{} {aspect}: {e}", t.id));
                    continue;
                }
            };
            if let Err(e) = p.validate() {
                problems.push(format!("{} {aspect}: invalid project: {}", t.id, e.join("; ")));
            }
            let s = p.sequence(seq).unwrap();
            // One group, above the matte on V1, every layer present.
            for (_, id) in &placed.items {
                let it = s.item(*id).unwrap();
                assert_eq!(it.group, Some(placed.group));
                assert!(s.video_tracks[0].items.iter().all(|x| x.id != *id), "{}: layer on V1 over the footage", t.id);
            }
            let inst = p.template_instance(seq, placed.items[0].1).unwrap();
            assert_eq!(inst.items.len(), placed.items.len());
            // Text stays inside the frame (rolling credits travel through it on purpose).
            let imgs = |path: &str| p.image_media(path);
            let cx = ResolveCtx { width: w, height: h, duration: t.default_duration(), measure: m, image: &imgs, span: &|_| None };
            let r = t.resolve(&fields, &cx).unwrap();
            for l in &r.layers {
                let roll = t.layer(&l.id).map(|x| x.roll).unwrap_or(false);
                if let (Content::Title(_), false) = (&l.content, roll) {
                    let b = l.bounds;
                    if b[0] < -0.002 || b[1] < -0.002 || b[2] > 1.002 || b[3] > 1.002 {
                        problems.push(format!("{} {aspect}: {} leaves the frame {b:?}", t.id, l.id));
                    }
                }
            }
            // The frame graph at the thumbnail time draws something from the template.
            let at = Time::from_secs(1.0 + t.preview_at.unwrap_or(t.duration * 0.6));
            let g = resolve_frame(&p, seq, at).unwrap();
            assert!(g.layers.len() >= 2, "{} {aspect}: nothing drawn at the preview time", t.id);
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn field_edits_round_trip_on_every_template() {
    let m = FontMeasure::shared();
    for t in library() {
        let (mut p, seq) = project(1080, 1920);
        let fields = image_fields(t);
        for path in fields.values() {
            images::import_image(&mut p, path).unwrap();
        }
        let placed = p.add_template(seq, t, Time::ZERO, None, &fields, None, m).unwrap();
        let before = p.clone();
        let item = placed.items.last().unwrap().1;
        let mut edits = Fields::new();
        for f in &t.fields {
            match f.kind {
                // Empty optional fields stay empty: filling them adds layers (and tracks).
                FieldKind::Text if f.default.is_empty() => None,
                FieldKind::Text => edits.insert(f.id.clone(), if f.multiline { format!("{}\nLine", f.default) } else { format!("{} Edited", f.default) }),
                FieldKind::Color => edits.insert(f.id.clone(), "#3366CC".into()),
                FieldKind::Font => edits.insert(f.id.clone(), "SF Pro Rounded".into()),
                FieldKind::Image => None,
            };
        }
        edits.insert("_scale".into(), "90".into());
        p.update_template(seq, item, &edits, m).unwrap_or_else(|e| panic!("{}: {e}", t.id));
        assert_valid(&p);
        let inst = p.template_instance(seq, p.template_instances(seq)[0].items[0].1).unwrap();
        for (k, v) in &edits {
            assert_eq!(&inst.fields[k], v, "{}: field {k}", t.id);
        }
        // A title showing an edited text field shows the new text.
        let s = p.sequence(seq).unwrap();
        let texts: Vec<String> = inst.items.iter().filter_map(|(_, id)| match &s.item(*id).unwrap().kind {
            ItemKind::Title(tt) => Some(tt.text.clone()),
            _ => None,
        }).collect();
        if let Some(f) = t.fields.iter().find(|f| f.kind == FieldKind::Text && !f.default.is_empty()) {
            let used = t.layers.iter().any(|l| l.text.as_deref().map(|x| x.contains(&format!("{{{}}}", f.id))).unwrap_or(false));
            if used {
                assert!(texts.iter().any(|x| x.contains("Edited") || x.contains("EDITED") || x.contains("\nLine")), "{}: no title shows the edit: {texts:?}", t.id);
            }
        }
        // Setting every field back gives the original items.
        let mut back: Fields = t.fields.iter().filter(|f| f.kind != FieldKind::Image).map(|f| (f.id.clone(), f.default.clone())).collect();
        back.insert("_scale".into(), "100".into());
        p.update_template(seq, item, &back, m).unwrap();
        // The reserved _scale field stays in the tag after it's set, so compare without tags.
        let strip = |p: &Project| {
            let mut s = p.sequence(seq).unwrap().clone();
            for tr in &mut s.video_tracks {
                for it in &mut tr.items {
                    for e in &mut it.effects {
                        e.params.remove(razor_core::template::TAG_PARAM);
                    }
                }
            }
            s
        };
        assert_eq!(strip(&p), strip(&before), "{}: edits don't round-trip", t.id);
    }
}

#[test]
fn lane_sharing_and_catalog() {
    // The countdown's numbers follow each other, so they share one track.
    let t = get("countdown-faceoff").expect("countdown template");
    let (mut p, seq) = project(1920, 1080);
    let placed = p.add_template(seq, t, Time::ZERO, None, &Fields::new(), None, FontMeasure::shared()).unwrap();
    let s = p.sequence(seq).unwrap();
    let track_of = |layer: &str| s.track_of(placed.items.iter().find(|x| x.0 == layer).unwrap().1).unwrap().id;
    assert_eq!(track_of("n3"), track_of("n2"));
    assert_eq!(track_of("n2"), track_of("n1"));
    let c = catalog();
    let arr = c.as_array().unwrap();
    assert_eq!(arr.len(), library().len());
    assert!(arr.iter().all(|t| t["fields"].is_array() && t["description"].as_str().map(|d| !d.is_empty()).unwrap_or(false)));
    assert!(!razor_templates::search("lower third").is_empty());
    assert!(!razor_templates::search("mustangs").is_empty());
}

#[test]
fn measured_text_matches_the_layout_engine() {
    let m = FontMeasure::shared();
    let st = TextStyle { font: "Anton".into(), size: 100.0, weight: 400, ..TextStyle::default() };
    let one = razor_core::template::TextMeasure::measure(m, "GAME DAY", &st, None);
    let two = razor_core::template::TextMeasure::measure(m, "GAME DAY", &st, Some(one.block[0] * 0.7));
    assert_eq!(one.lines, 1);
    assert_eq!(two.lines, 2);
    assert!((one.block[1] - 120.0).abs() < 0.5, "line box is size x 1.2: {:?}", one.block);
    // Anton's capitals are tall: cap box well over half the size, under the size.
    let cap = one.caps[3] - one.caps[1];
    assert!(cap > 60.0 && cap < 100.0, "{cap}");
    let wide = razor_core::template::TextMeasure::measure(m, "GAME DAY GAME DAY", &st, None);
    assert!(wide.block[0] > one.block[0] * 1.9);
}
