//! Imports every real Premiere project in `F:\Space\Razor\TestMedia\prproj` (Baron's own,
//! Adobe's tutorial projects, and the py-premiere fixture corpus). Skips when the folder is
//! missing. Each result has to pass `Project::validate`; counts are printed.
//!
//! `cargo test -p razor-prproj --test real_projects -- --nocapture` shows the counts.

use razor_core::*;
use std::path::{Path, PathBuf};

const ROOT: &str = r"F:\Space\Razor\TestMedia\prproj";

fn projects(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            projects(&p, out);
        } else if p.extension().map(|e| e.eq_ignore_ascii_case("prproj")).unwrap_or(false) {
            out.push(p);
        }
    }
}

#[test]
fn every_real_project_imports_and_validates() {
    let root = Path::new(ROOT);
    if !root.exists() {
        eprintln!("skipping: {ROOT} is missing");
        return;
    }
    let mut files = Vec::new();
    projects(root, &mut files);
    assert!(!files.is_empty(), "no .prproj files under {ROOT}");
    let mut failures = Vec::new();
    for f in &files {
        let name = f.strip_prefix(root).unwrap_or(f).display().to_string();
        match razor_prproj::import(f) {
            Ok((p, r)) => {
                let c = &r.counts;
                println!(
                    "{name}: {} seq, {} tracks, {} clips, {} nested, {} titles, {} transitions, {} links, {} markers, {} captions, {} keyframed, {} media ({} offline), {} bins; {} warnings, {} notes",
                    c.sequences,
                    c.tracks,
                    c.items,
                    c.nested,
                    c.titles,
                    c.transitions,
                    c.links,
                    c.markers,
                    c.captions,
                    c.keyframed_params,
                    c.media,
                    c.media_offline,
                    c.bins,
                    r.warning_count(),
                    r.warnings.len() - r.warning_count()
                );
                if let Err(e) = p.validate() {
                    failures.push(format!("{name}: {}", e.join("; ")));
                }
                // The project survives a save and load.
                let back = Project::from_json(&p.to_json()).expect("round trips through JSON");
                assert_eq!(back.validate(), Ok(()), "{name} after JSON round trip");
            }
            Err(e) => failures.push(format!("{name}: {e:#}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Baron's Saturday Reel: the clip times must match the FCP XML Premiere exported from the same
/// save (`Saturday Reel Fast Start 3.xml`, 30 fps frame counts).
#[test]
fn saturday_reel_matches_premieres_own_xml_export() {
    let f = Path::new(ROOT).join(r"Saturday Reel\Saturday Reel Original.prproj");
    if !f.exists() {
        eprintln!("skipping: {} is missing", f.display());
        return;
    }
    let (p, r) = razor_prproj::import(&f).unwrap();
    assert_eq!(p.validate(), Ok(()));
    let s = p.sequences.iter().find(|s| s.name == "Saturday Reel Fast Start 3").expect("sequence");
    assert_eq!((s.settings.width, s.settings.height, s.settings.rate), (1080, 1920, Rate::FPS_30));
    assert_eq!(p.active_sequence, Some(s.id), "the last open sequence is active");
    // (name, start, end, in) in frames, from the XML export's V1.
    let expect = [
        ("IMG_0282.mp4", 0, 30, 0),
        ("IMG_0282.mp4", 30, 66, 82),
        ("IMG_0282.mp4", 66, 140, 314),
        ("IMG_0290.mp4", 140, 299, 24),
        ("IMG_0290.mp4", 299, 401, 382),
        ("IMG_0284.mp4", 401, 485, 33),
        ("IMG_0284.mp4", 485, 623, 192),
        ("IMG_0292.mp4", 623, 818, 396),
        ("IMG_0287.mp4", 818, 860, 648),
        ("IMG_0287.mp4", 860, 953, 891),
        ("IMG_0294.mp4", 953, 1148, 363),
        ("IMG_0294.mp4", 1148, 1394, 618),
        ("IMG_0297.mp4", 1394, 1588, 702),
        ("IMG_0302.mp4", 1588, 1717, 300),
        ("IMG_0282.mp4", 1717, 1885, 681),
        ("End Card.png", 1885, 1963, 0),
    ];
    let v1 = &s.video_tracks[0].items;
    assert_eq!(v1.len(), expect.len());
    let fr = |n: i64| Time::from_frames(n, Rate::FPS_30);
    for (it, (name, start, end, inp)) in v1.iter().zip(expect) {
        let media = it.media().and_then(|m| p.media(m)).unwrap();
        assert_eq!(media.name, name);
        assert_eq!(it.start, fr(start), "{name} start");
        assert_eq!(it.end(), fr(end), "{name} end");
        assert_eq!(it.source_in(), Some(fr(inp)), "{name} in");
    }
    // V2 is the logo bug over the whole cut, V3 the name cards.
    assert_eq!(s.video_tracks[1].items.len(), 1);
    assert_eq!(s.video_tracks[1].items[0].end(), fr(1885));
    assert_eq!(s.video_tracks[2].items.len(), 14);
    // Every camera clip is linked to its audio.
    let linked = v1.iter().filter(|i| i.link.is_some()).count();
    assert_eq!(linked, 15);
    assert!(r.counts.media_offline == 0 || !Path::new(r"C:\Users\Baron\Documents\McKnight Mustangs").exists());
}

/// Premiere's own shortcut presets map onto Razor commands.
#[test]
fn shipped_shortcut_presets_map() {
    let f = Path::new(ROOT).join(r"Shortcuts\Adobe Premiere Pro Defaults.kys");
    if !f.exists() {
        eprintln!("skipping: {} is missing", f.display());
        return;
    }
    let all = razor_prproj::shortcuts::read_kys(&f).unwrap();
    let mapped = razor_prproj::import_shortcuts(&f).unwrap();
    println!("{} shortcuts in the file, {} map to Razor commands", all.len(), mapped.len());
    let has = |id: &str, chord: &str| mapped.iter().any(|(i, c)| i == id && c == chord);
    assert!(has("transport.toggle_play", "Space"));
    assert!(has("transport.shuttle_left", "J"));
    assert!(has("transport.shuttle_stop", "K"));
    assert!(has("transport.shuttle_right", "L"));
    assert!(has("mark.set_in", "I"));
    assert!(has("mark.set_out", "O"));
    assert!(has("edit.undo", "Ctrl+Z"));
    assert!(has("tool.razor", "C"));
    assert!(has("tool.selection", "V"));
    assert!(has("timeline.split", "Ctrl+K"));
    assert!(has("timeline.ripple_trim_prev", "Q"));
    assert!(has("timeline.ripple_trim_next", "W"));
    assert!(has("timeline.zoom_in", "="));
    assert!(has("edit.ripple_delete", "Shift+Delete"));
    // Every chord is named (no raw key codes).
    for s in &all {
        assert!(!s.chord.contains("Key"), "{} -> {}", s.command, s.chord);
    }
    for other in ["Adobe Premiere Pro CS6.kys", "Avid MC 5.kys", "Final Cut Pro 7.0.kys"] {
        let f = Path::new(ROOT).join("Shortcuts").join(other);
        if f.exists() {
            let m = razor_prproj::import_shortcuts(&f).unwrap();
            println!("{other}: {} map", m.len());
            assert!(!m.is_empty());
        }
    }
}
