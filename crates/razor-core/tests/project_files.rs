//! Project files over time: today's format loads forever (fixtures), unknown fields from newer
//! builds survive a round trip, newer formats are refused or opened read-only, damaged files
//! keep what they can and say what they lost, repair fixes broken invariants, and opening falls
//! back to the `.bak`.

mod common;

use common::*;
use razor_core::*;
use serde_json::{json, Value};

/// Writes the format fixtures. Run once per format bump (`cargo test -p razor-core --test
/// project_files -- --ignored write_fixtures`), then commit them and never change them.
#[test]
#[ignore]
fn write_fixtures() {
    let p = rich();
    let path = fixtures_dir().join(format!("project-v{PROJECT_VERSION}-full.razorproj"));
    assert!(!path.exists(), "{} exists; fixtures are never rewritten", path.display());
    std::fs::write(path, p.to_json()).unwrap();
}

fn fixture_names() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(fixtures_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".razorproj"))
        .collect();
    v.sort();
    v
}

#[test]
fn every_fixture_loads_forever() {
    let names = fixture_names();
    assert!(names.iter().any(|n| n == "project-v1-full.razorproj"), "{names:?}");
    assert!(names.iter().any(|n| n == "project-v1-minimal.razorproj"), "{names:?}");
    for name in names {
        let text = fixture(&name);
        // Strict and robust both read it, with nothing to report.
        let strict = Project::from_json(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (p, rep) = Project::load_robust(&text, &LoadOptions::default()).unwrap();
        assert!(rep.is_clean(), "{name}: {:?}", rep.lines());
        assert_eq!(p, strict, "{name}");
        assert_eq!(p.version, PROJECT_VERSION, "{name}");
        p.validate().unwrap_or_else(|e| panic!("{name}: {e:?}"));
        // Saves and reloads to the same project.
        let again = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(again, p, "{name}");
    }
}

#[test]
fn the_full_fixture_has_everything_in_it() {
    let p = Project::from_json(&fixture("project-v1-full.razorproj")).unwrap();
    assert_eq!(p.name, "Mustangs Reel");
    assert_eq!(p.media.len(), 4);
    assert_eq!(p.bins.len(), 2);
    assert_eq!(p.smart_bins.len(), 1);
    assert_eq!(p.subclips.len(), 1);
    assert_eq!(p.multicams.len(), 1);
    assert_eq!(p.title_styles.len(), 1);
    assert_eq!(p.sequences.len(), 3);
    let s = p.active().unwrap();
    assert!(s.items().any(|i| matches!(i.kind, ItemKind::Nested { .. })));
    assert!(s.items().any(|i| matches!(i.kind, ItemKind::Title(_))));
    assert!(s.items().any(|i| matches!(i.kind, ItemKind::Generator(_))));
    assert!(s.items().any(|i| i.speed().map(|sp| sp.reverse).unwrap_or(false)));
    assert!(s.items().any(|i| i.effects.iter().any(|e| e.params.values().any(|p| p.animated()))));
    assert!(!s.captions[0].cues.is_empty());
    assert_eq!(s.video_tracks[0].transitions.len(), 1);
    assert!(p.sequences.iter().any(|q| q.items().any(|i| matches!(i.kind, ItemKind::Multicam { .. }))));
    // Fields added after format 1 read their defaults.
    assert!(p.media.iter().filter_map(|m| m.info.video.as_ref()).all(|v| v.sar == Sar::SQUARE && !v.vfr));
    assert_eq!(p.media[1].info.timecode_start(), Some(Time::from_frames(1740, Rate::FPS_29_97)));
}

#[test]
fn minimal_old_files_fill_in_defaults() {
    let p = Project::from_json(&fixture("project-v1-minimal.razorproj")).unwrap();
    let s = p.active().unwrap();
    assert_eq!(s.video_tracks[0].items.len(), 1);
    let t = &s.video_tracks[0];
    assert!(t.sync_lock && !t.locked && t.transitions.is_empty());
    assert!(t.items[0].enabled);
    // No version field at all still opens, as format 1.
    let mut v: Value = serde_json::from_str(&fixture("project-v1-minimal.razorproj")).unwrap();
    v.as_object_mut().unwrap().remove("version");
    let (p2, rep) = Project::load_robust(&v.to_string(), &LoadOptions::default()).unwrap();
    assert_eq!(p2, p);
    assert_eq!(rep.format, 1);
    assert_eq!(rep.notes.len(), 1, "{:?}", rep.notes);
}

fn with_unknown_fields() -> (String, Project) {
    let p = rich();
    let mut v = serde_json::to_value(&p).unwrap();
    v["cloud_sync"] = json!({"enabled": true, "account": 7});
    v["sequences"][0]["color_space"] = json!("rec2020");
    v["sequences"][0]["video_tracks"][0]["items"][0]["glow"] = json!(0.5);
    v["sequences"][0]["video_tracks"][0]["items"][1]["glow"] = json!(0.25);
    v["media"][0]["info"]["video"]["hdr_metadata"] = json!({"max_cll": 1000});
    v["media"][0]["analysis"] = json!({"depth": {"path": "x", "status": "done"}});
    (serde_json::to_string_pretty(&v).unwrap(), p)
}

#[test]
fn unknown_fields_survive_a_round_trip() {
    let (text, original) = with_unknown_fields();
    let (mut p, rep) = Project::load_robust(&text, &LoadOptions::default()).unwrap();
    assert_eq!(p, original);
    let mut names = rep.unknown_fields.clone();
    names.sort();
    let first = original.sequences[0].video_tracks[0].items[0].id.0;
    let second = original.sequences[0].video_tracks[0].items[1].id.0;
    let seq = original.sequences[0].id.0;
    let media = original.media[0].id.0;
    let mut want = vec![
        "cloud_sync".to_string(),
        format!("media[id {media}].info.video.hdr_metadata"),
        format!("sequences[id {seq}].color_space"),
        format!("sequences[id {seq}].video_tracks[id {}].items[id {first}].glow", original.sequences[0].video_tracks[0].id.0),
        format!("sequences[id {seq}].video_tracks[id {}].items[id {second}].glow", original.sequences[0].video_tracks[0].id.0),
    ];
    want.sort();
    assert_eq!(names, want);
    assert!(rep.repaired.is_empty(), "{:?}", rep.lines());
    // An analysis kind this build doesn't have can't be carried (the analysis map only takes
    // known kinds): it's reported as dropped instead of breaking the next load.
    assert_eq!(rep.dropped, [format!("media[id {media}].analysis.depth (from a newer Razor; this one can't keep it)")]);

    // Saved back, every one is still there.
    let saved: Value = serde_json::from_str(&p.to_json()).unwrap();
    assert_eq!(saved["cloud_sync"]["account"], 7);
    assert_eq!(saved["sequences"][0]["color_space"], "rec2020");
    assert!(saved["media"][0]["analysis"].get("depth").is_none());
    assert_eq!(saved["media"][0]["info"]["video"]["hdr_metadata"]["max_cll"], 1000);

    // Edits move things around: the field follows its clip by id; a deleted clip takes its
    // field with it.
    let s = p.active_sequence.unwrap();
    let mut h = History::default();
    h.apply("delete", &mut p, |p| p.remove_items(s, &[ItemId(first)], true)).unwrap();
    let saved: Value = serde_json::from_str(&p.to_json()).unwrap();
    let items = saved["sequences"][0]["video_tracks"][0]["items"].as_array().unwrap();
    assert_eq!(items.iter().filter(|i| i.get("glow").is_some()).count(), 1);
    let kept = items.iter().find(|i| i.get("glow").is_some()).unwrap();
    assert_eq!(kept["id"], second);
    assert_eq!(kept["glow"], 0.25);
    // And it reloads with the same unknown fields minus the deleted clip's.
    let (_, rep2) = Project::load_robust(&p.to_json(), &LoadOptions::default()).unwrap();
    assert_eq!(rep2.unknown_fields.len(), 4);
}

#[test]
fn unknown_fields_can_be_refused() {
    let (text, _) = with_unknown_fields();
    let opts = LoadOptions { unknown: UnknownPolicy::Reject, ..Default::default() };
    match Project::load_robust(&text, &opts) {
        Err(LoadError::UnknownFields(f)) => {
            assert_eq!(f.len(), 6);
            let msg = LoadError::UnknownFields(f).to_string();
            assert!(msg.contains("cloud_sync") && msg.contains("doesn't know"), "{msg}");
        }
        other => panic!("{other:?}"),
    }
    // A clean file passes the strict policy.
    let clean = rich().to_json();
    assert!(Project::load_robust(&clean, &opts).is_ok());
}

#[test]
fn newer_formats_are_refused_or_read_only() {
    let mut v = serde_json::to_value(rich()).unwrap();
    v["version"] = json!(PROJECT_VERSION + 1);
    v["teleport"] = json!(true);
    let text = v.to_string();
    let e = Project::load_robust(&text, &LoadOptions::default()).unwrap_err();
    assert!(e.to_string().contains("newer Razor"), "{e}");
    let (p, rep) = Project::load_robust(&text, &LoadOptions { allow_newer: true, ..Default::default() }).unwrap();
    assert!(rep.read_only);
    assert_eq!(p.version, PROJECT_VERSION + 1);
    assert!(rep.lines()[0].contains("read-only"), "{:?}", rep.lines());
    let dir = scratch("newer");
    let err = p.save(&dir.join("x.razorproj")).unwrap_err();
    assert!(err.to_string().contains("newer Razor"), "{err}");
    assert!(!dir.join("x.razorproj").exists());
}

#[test]
fn unreadable_parts_are_dropped_on_their_own() {
    let p = rich();
    let mut v = serde_json::to_value(&p).unwrap();
    let seq = &mut v["sequences"][0];
    // A clip kind from the future, a broken effect, a broken transition, a broken cue.
    seq["video_tracks"][2]["items"][0]["kind"] = json!({"type": "hologram", "depth": 3});
    seq["video_tracks"][0]["items"][0]["effects"][2]["params"] = json!("nope");
    seq["video_tracks"][0]["transitions"][0]["at"] = json!("soon");
    seq["captions"][0]["cues"][1]["start"] = json!(null);
    // Media with damaged info: the clips using it go too (repair), but nothing else.
    v["media"][2]["info"]["kind"] = json!("vector");
    let (q, rep) = Project::load_robust(&v.to_string(), &LoadOptions::default()).unwrap();
    q.validate().unwrap();
    assert_eq!(rep.dropped.len(), 5, "{:#?}", rep.dropped);
    assert!(rep.dropped.iter().any(|d| d.contains("hologram")), "{:#?}", rep.dropped);
    assert!(rep.dropped.iter().any(|d| d.starts_with("media music")), "{:#?}", rep.dropped);
    assert!(rep.repaired.iter().any(|d| d.contains("is missing")), "{:#?}", rep.repaired);
    let s = q.active().unwrap();
    let ps = p.active().unwrap();
    assert_eq!(s.video_tracks[0].items.len(), ps.video_tracks[0].items.len(), "the clip with the broken effect stays");
    assert_eq!(s.video_tracks[0].items[0].effects.len(), ps.video_tracks[0].items[0].effects.len() - 1);
    assert!(s.video_tracks[0].transitions.is_empty());
    assert_eq!(s.captions[0].cues.len(), ps.captions[0].cues.len() - 1);
    assert_eq!(q.media.len(), 3);
    assert!(rep.lost_data() && !rep.is_clean());
    assert!(!rep.lines().is_empty());
}

#[test]
fn repair_fixes_broken_invariants() {
    let p = rich();
    let sid = p.active_sequence.unwrap();
    let mut bad = p.clone();
    {
        let s = bad.sequence_mut(sid).unwrap();
        // Out of order and overlapping.
        s.video_tracks[0].items.swap(0, 1);
        s.video_tracks[0].items[0].start = f(250);
        // A transition off any edge.
        s.video_tracks[0].transitions[0].at = f(7);
        // Two linked clips on one track.
        let l = s.audio_tracks[0].items[0].link;
        s.audio_tracks[0].items[1].link = l;
        // Before zero and past the end of the media.
        s.audio_tracks[2].items[0].start = f(-30);
        s.audio_tracks[2].items[0].duration = Time::from_secs(500.0);
        // Overlapping cues.
        let c = &mut s.captions[0].cues;
        c[1].start = c[0].start;
        // Marks back to front.
        s.mark_in = Some(f(400));
        s.mark_out = Some(f(10));
        // A duplicate id.
        let id = s.video_tracks[0].items[0].id;
        s.video_tracks[2].items[0].id = id;
    }
    bad.active_sequence = Some(SequenceId(999_999));
    assert!(bad.validate().is_err());
    let text = bad.to_json();
    // Lower the id counter too (it can't be set from outside the crate).
    let mut v: Value = serde_json::from_str(&text).unwrap();
    v["next_id"] = json!(3);
    let (q, rep) = Project::load_robust(&v.to_string(), &LoadOptions::default()).unwrap();
    q.validate().unwrap_or_else(|e| panic!("{e:#?}\n{:#?}", rep.repaired));
    assert!(rep.unfixed.is_empty());
    assert!(rep.dropped.is_empty(), "{:#?}", rep.dropped);
    let fixed = rep.repaired.join("\n");
    for want in ["overlapped", "not on a cut", "unlinked", "trimmed", "cue", "swapped", "duplicate", "id counter", "active sequence", "ran past the end"] {
        assert!(fixed.contains(want), "no {want:?} in:\n{fixed}");
    }
    // Repair is idempotent: a repaired project needs nothing more.
    let (_, rep2) = Project::load_robust(&q.to_json(), &LoadOptions::default()).unwrap();
    assert!(rep2.is_clean(), "{:?}", rep2.lines());
    // A sound project is left exactly as it was.
    let mut same = p.clone();
    assert!(same.repair().is_clean());
    assert_eq!(same, p);
}

#[test]
fn repair_breaks_nesting_loops_and_cleans_references() {
    let p = rich();
    let sid = p.active_sequence.unwrap();
    let nested = p.active().unwrap().items().find_map(|i| match i.kind {
        ItemKind::Nested { sequence, .. } => Some(sequence),
        _ => None,
    });
    let inner = nested.unwrap();
    let mut bad = p.clone();
    // Put the outer sequence inside the inner one: a loop.
    let mut loop_item = bad.active().unwrap().items().find(|i| matches!(i.kind, ItemKind::Nested { .. })).unwrap().clone();
    loop_item.kind = ItemKind::Nested { sequence: sid, source_in: Time::ZERO, speed: Speed::default() };
    loop_item.id = bad.alloc();
    loop_item.link = None;
    let t = &mut bad.sequence_mut(inner).unwrap().video_tracks[0];
    loop_item.start = t.end();
    t.items.push(loop_item);
    // A subclip and a bin pointing at nothing, a multicam angle with no media.
    bad.subclips[0].media = MediaId(777_777);
    bad.bins[0].parent = Some(BinId(888_888));
    bad.multicams[0].angles.push(Angle { name: "ghost".into(), media: MediaId(666_666), offset: Time::ZERO });
    let mut bad_bins = bad.clone();
    let b0 = bad_bins.bins[0].id;
    let b1 = bad_bins.bins[1].id;
    bad_bins.bins[0].parent = Some(b1);
    bad_bins.bins[1].parent = Some(b0);
    for mut b in [bad, bad_bins] {
        let r = b.repair();
        assert!(r.unfixed.is_empty(), "{:#?}", r.unfixed);
        b.validate().unwrap();
        assert!(!b.nests_itself(sid) && !b.nests_itself(inner));
    }
}

#[test]
fn open_falls_back_to_the_backup() {
    let dir = scratch("open");
    let path = dir.join("Reel.razorproj");
    let p = rich();
    p.save(&path).unwrap();
    let mut edited = p.clone();
    edited.name = "Reel v2".into();
    edited.save(&path).unwrap();
    assert!(atomic::backup_path(&path).exists());

    // Clean open.
    let (q, rep) = Project::open(&path, &LoadOptions::default()).unwrap();
    assert_eq!(q, edited);
    assert!(rep.is_clean(), "{:?}", rep.lines());
    assert_eq!(rep.path.as_deref(), Some(path.as_path()));

    // A file a crash left empty (or zeroed) opens the backup.
    for junk in [&b""[..], &[0u8; 4096][..], b"not json at all"] {
        std::fs::write(&path, junk).unwrap();
        let (q, rep) = Project::open(&path, &LoadOptions::default()).unwrap();
        assert!(rep.used_backup, "{:?}", rep.lines());
        assert_eq!(q.name, "Mustangs Reel");
        assert!(rep.lines()[0].contains("backup"));
    }

    // A cut-off file opens what it can and points at the backup.
    let full = edited.to_json();
    std::fs::write(&path, &full[..full.len() * 2 / 3]).unwrap();
    let (q, rep) = Project::open(&path, &LoadOptions::default()).unwrap();
    assert!(!rep.used_backup);
    assert!(rep.truncated.is_some());
    assert_eq!(rep.backup_available, Some(atomic::backup_path(&path)));
    assert_eq!(q.name, "Reel v2");
    q.validate().unwrap();

    // No file and no backup: a plain error.
    let e = Project::open(&dir.join("missing.razorproj"), &LoadOptions::default()).unwrap_err();
    assert!(matches!(e, LoadError::Io { .. }), "{e}");
    // A byte-order mark from a text editor is fine.
    std::fs::write(&path, format!("\u{feff}{full}")).unwrap();
    let (q, rep) = Project::open(&path, &LoadOptions::default()).unwrap();
    assert_eq!(q, edited);
    assert_eq!(rep.notes.len(), 1);
}
