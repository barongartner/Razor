//! Offline eval of the tools that reach the editor features from the app-next gap pass:
//! sequences, nest and unnest, adjustment layers, frame holds, groups, markers, append and
//! replace, the Cut page edits, captions (cues, import, export), shapes, keyframes, ducking,
//! audio fades, volume keyframes and the export queue.
//!
//! No claude CLI: each case drives a tool by name with scripted arguments, the way Claude
//! would, inside one History transaction (one Ask AI message). It then checks the project the
//! tool left, that it still validates, and that one Undo puts the project back exactly.

mod common;

use common::*;
use razor_ai::tools::{self, Ctx};
use razor_ai::EditGate;
use razor_core::ops::PlaceMode;
use razor_core::*;
use serde_json::{json, Value as J};

struct E {
    f: Fixture,
    c: Ctx,
    /// B-roll: a silent 8 s clip on V2 at 2 s.
    broll: ItemId,
    broll_media: MediaId,
}

fn setup(name: &str) -> E {
    let f = fixture(name);
    let (broll, broll_media) = {
        let mut p = f.host.project.lock().unwrap();
        let m = media(&p, "Broll.mp4", 8.0, true, false);
        let mid = m.id;
        p.media.push(m);
        let seq = f.seq;
        let v2 = p.sequence(seq).unwrap().video_tracks[1].id;
        let id = p.add_clip(seq, mid, None, Time::from_secs(2.0), Some(v2), None, PlaceMode::Overwrite).unwrap()[0];
        p.validate().unwrap();
        (id, mid)
    };
    let c = Ctx::new(f.host.clone(), EditGate::default());
    E { f, c, broll, broll_media }
}

fn s(x: impl std::fmt::Display) -> String {
    x.to_string()
}

impl E {
    fn p(&self) -> Project {
        self.f.host.snapshot()
    }
    /// One message with one tool call: the result, after checking the project validates.
    fn run(&self, name: &str, args: J) -> J {
        self.f.host.begin(&format!("Ask AI: {name}"));
        let r = tools::call(&self.c, name, args.clone());
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                self.f.host.abort();
                panic!("{name} {args} failed: {e}");
            }
        };
        assert!(self.f.host.commit(), "{name} made no change");
        self.p().validate().unwrap_or_else(|e| panic!("{name} left an invalid project: {e:?}"));
        let t = r.text_content();
        serde_json::from_str(&t).unwrap_or(J::String(t))
    }
    /// Run, check, then one Undo must restore the project.
    fn case(&self, name: &str, args: J, check: impl FnOnce(&Project, &J)) -> J {
        let before = self.p();
        let r = self.run(name, args);
        check(&self.p(), &r);
        assert!(self.f.host.undo(), "{name}: nothing to undo");
        let after = self.p();
        assert_eq!(after.sequences, before.sequences, "{name}: one undo restores the sequences");
        assert_eq!(after.active_sequence, before.active_sequence, "{name}: one undo restores the active sequence");
        assert_eq!(after.adjustment_layers, before.adjustment_layers, "{name}: one undo restores the bin");
        assert_eq!(after.media, before.media, "{name}: one undo restores the media");
        r
    }
    /// Run and keep the edit (for cases that build on it).
    fn keep(&self, name: &str, args: J) -> J {
        self.run(name, args)
    }
    fn fails(&self, name: &str, args: J) -> String {
        match tools::call(&self.c, name, args.clone()) {
            Ok(r) => panic!("{name} {args} should fail, got {}", r.text_content()),
            Err(e) => e,
        }
    }
}

fn id_of<T: std::str::FromStr>(v: &J) -> T {
    v.as_str().unwrap().parse().ok().unwrap()
}

// ---------------------------------------------------------------- sequences ----

#[test]
fn sequences_new_rename_switch_list() {
    let e = setup("seqs");
    let list = e.run_read("list_sequences", json!({}));
    assert_eq!(list["sequences"].as_array().unwrap().len(), 1);
    assert_eq!(list["sequences"][0]["active"], json!(true));

    e.case("sequence", json!({"action": "new", "name": "Teaser"}), |p, r| {
        let new: SequenceId = id_of(&r["new"]);
        let s = p.sequence(new).unwrap();
        assert_eq!(s.name, "Teaser");
        assert_eq!(s.items().count(), 0);
        assert_eq!(s.settings, p.sequence(e.f.seq).unwrap().settings);
        assert_eq!(p.active_sequence, Some(new));
    });
    e.case("sequence", json!({"action": "rename", "name": "Main Cut"}), |p, _| {
        assert_eq!(p.sequence(e.f.seq).unwrap().name, "Main Cut");
    });
    e.case("sequence", json!({"action": "duplicate", "name": "Alt", "activate": false}), |p, r| {
        let new: SequenceId = id_of(&r["new"]);
        assert_eq!(p.sequence(new).unwrap().items().count(), p.sequence(e.f.seq).unwrap().items().count());
        assert_eq!(p.active_sequence, Some(e.f.seq));
    });
    let teaser: SequenceId = id_of(&e.keep("sequence", json!({"action": "new", "name": "Teaser", "activate": false}))["new"]);
    e.case("sequence", json!({"action": "switch", "sequence": s(teaser)}), |p, _| {
        assert_eq!(p.active_sequence, Some(teaser));
    });
    assert!(e.fails("sequence", json!({"action": "rename"})).contains("needs a name"));
    assert!(e.fails("sequence", json!({"action": "switch", "sequence": "s999"})).contains("no sequence"));
    assert!(e.fails("sequence", json!({"action": "explode"})).contains("bad arguments"));
}

impl E {
    fn run_read(&self, name: &str, args: J) -> J {
        let r = tools::call(&self.c, name, args.clone()).unwrap_or_else(|er| panic!("{name} failed: {er}"));
        serde_json::from_str(&r.text_content()).unwrap()
    }
}

// ---------------------------------------------------------------- nest ----

#[test]
fn nest_unnest_and_place_sequence() {
    let e = setup("nest");
    let (v, a) = e.f.clip2;
    let r = e.case("nest", json!({"items": [s(v)], "name": "Outro"}), |p, r| {
        let inner: SequenceId = id_of(&r["new_sequence"]);
        let s = p.sequence(e.f.seq).unwrap();
        assert!(s.item(v).is_none() && s.item(a).is_none(), "the linked pair went inside");
        let nested: Vec<&Item> = s.items().filter(|i| matches!(i.kind, ItemKind::Nested { sequence, .. } if sequence == inner)).collect();
        assert_eq!(nested.len(), 2, "picture and sound nested clips");
        assert_eq!(nested[0].start, Time::from_secs(20.0));
        assert_eq!(p.sequence(inner).unwrap().name, "Outro");
    });
    assert!(r["new"].as_array().unwrap().len() == 2);
    // Keep a nest to break apart.
    let r = e.keep("nest", json!({"items": [s(v)]}));
    let nested: ItemId = id_of(&r["new"][0]);
    e.case("unnest", json!({"item": s(nested)}), |p, r| {
        let s = p.sequence(e.f.seq).unwrap();
        assert!(s.item(nested).is_none());
        assert_eq!(r["new"].as_array().unwrap().len(), 2);
        let back: Vec<&Item> = s.items().filter(|i| i.media() == Some(e.f.talk2)).collect();
        assert_eq!(back.len(), 2);
        assert!(back.iter().all(|i| i.start == Time::from_secs(20.0)));
    });
    assert!(e.fails("unnest", json!({"item": s(e.f.clip1.0)})).contains("not a nested clip"));
    // Place a whole sequence into a new one.
    let inner: SequenceId = id_of(&r["new_sequence"]);
    let other: SequenceId = id_of(&e.keep("sequence", json!({"action": "new", "name": "Assembly", "activate": false}))["new"]);
    e.case("add_sequence_clip", json!({"inner": s(inner), "at": 1.0, "sequence": s(other)}), |p, _| {
        let s = p.sequence(other).unwrap();
        assert_eq!(s.items().filter(|i| matches!(i.kind, ItemKind::Nested { .. })).count(), 2);
    });
    assert!(e.fails("add_sequence_clip", json!({"inner": s(e.f.seq), "at": 0.0})).contains("inside itself"));
}

// ---------------------------------------------------------------- adjustment layers ----

#[test]
fn adjustment_layer_then_effect() {
    let e = setup("adjust");
    let r = e.case("add_adjustment_layer", json!({"start": 4.0, "duration": 6.0, "name": "Grade"}), |p, r| {
        let id: ItemId = id_of(&r["new"]);
        let s = p.sequence(e.f.seq).unwrap();
        let it = s.item(id).unwrap();
        assert!(matches!(it.kind, ItemKind::Adjustment));
        assert_eq!((it.start, it.duration), (Time::from_secs(4.0), Time::from_secs(6.0)));
        // V2 is busy with B-roll there, so it lands above.
        assert_eq!(s.track_of(id).unwrap().name, "V3");
        assert_eq!(p.adjustment_layers.len(), 1);
        assert_eq!(p.adjustment_layers[0].name, "Grade");
    });
    assert!(r["note"].is_string());
    // Reuse the bin layer, then grade it: two messages, each undoable.
    let r = e.keep("add_adjustment_layer", json!({"start": 0.0}));
    let layer = r["layer"].as_str().unwrap().to_string();
    let item = r["new"].as_str().unwrap().to_string();
    e.case("add_adjustment_layer", json!({"start": 12.0, "layer": layer}), |p, _| {
        assert_eq!(p.adjustment_layers.len(), 1, "reused, not a new bin layer");
    });
    e.case("add_effect", json!({"item": item, "effect": "razor.blur.gaussian"}), |p, _| {
        let id: ItemId = item.parse().unwrap();
        assert!(p.sequence(e.f.seq).unwrap().item(id).unwrap().effect("razor.blur.gaussian").is_some());
    });
    assert!(e.fails("add_adjustment_layer", json!({"start": 0.0, "layer": "bi9999"})).contains("no adjustment layer"));
    assert!(e.fails("add_adjustment_layer", json!({"start": 0.0, "track": "A1"})).contains("video tracks"));
    assert!(e.fails("add_adjustment_layer", json!({"start": 0.0, "duration": -1})).contains("above 0"));
}

// ---------------------------------------------------------------- frame holds ----

#[test]
fn frame_holds() {
    let e = setup("holds");
    let v = e.f.clip1.0;
    e.case("frame_hold", json!({"item": s(v), "at": 6.0}), |p, r| {
        let hold: ItemId = id_of(&r["hold"]);
        let s = p.sequence(e.f.seq).unwrap();
        let h = s.item(hold).unwrap();
        assert_eq!(h.start, Time::from_secs(6.0));
        assert_eq!(h.end(), Time::from_secs(20.0));
        assert_eq!(h.speed().unwrap().rate, 0.0, "a held frame");
        assert_eq!(s.duration(), Time::from_secs(32.0), "nothing moved");
    });
    e.case("frame_hold", json!({"item": s(v), "at": 6.0, "mode": "insert_segment"}), |p, r| {
        let hold: ItemId = id_of(&r["hold"]);
        let s = p.sequence(e.f.seq).unwrap();
        assert_eq!(s.item(hold).unwrap().duration, Time::from_secs(2.0));
        assert_eq!(s.duration(), Time::from_secs(34.0), "later material moved right");
    });
    assert!(e.fails("frame_hold", json!({"item": s(v), "at": 25.0})).contains("not inside"));
}

// ---------------------------------------------------------------- groups ----

#[test]
fn group_and_ungroup() {
    let e = setup("group");
    let ids = [s(e.f.clip1.0), s(e.broll)];
    e.case("group", json!({"items": ids}), |p, _| {
        let s = p.sequence(e.f.seq).unwrap();
        let g = s.item(e.f.clip1.0).unwrap().group;
        assert!(g.is_some());
        assert_eq!(s.item(e.broll).unwrap().group, g);
    });
    e.keep("group", json!({"items": ids}));
    e.case("group", json!({"items": [s(e.broll)], "ungroup": true}), |p, _| {
        let s = p.sequence(e.f.seq).unwrap();
        assert!(s.items().all(|i| i.group.is_none()));
    });
    assert!(e.fails("group", json!({"items": [s(e.f.clip2.1)], "ungroup": true})).contains("in a group"));
    assert!(e.fails("group", json!({"items": ["c99999", s(e.broll)]})).contains("c99999"));
}

// ---------------------------------------------------------------- markers ----

#[test]
fn markers_colors_chapters_edit_delete() {
    let e = setup("markers");
    let r = e.case("add_marker", json!({"at": 3.0, "name": "Intro", "kind": "chapter", "color": "green"}), |p, _| {
        let m = &p.sequence(e.f.seq).unwrap().markers[0];
        assert_eq!((m.kind, m.color, m.name.as_str()), (MarkerKind::Chapter, Label::Green, "Intro"));
    });
    let _ = r;
    let k = e.keep("add_marker", json!({"at": 3.0, "name": "Intro"}))["new"].as_str().unwrap().to_string();
    e.case("edit_marker", json!({"marker": k, "at": 5.0, "color": "red", "kind": "chapter", "name": "Part 1", "duration": 2.0}), |p, _| {
        let m = &p.sequence(e.f.seq).unwrap().markers[0];
        assert_eq!(m.time, Time::from_secs(5.0));
        assert_eq!((m.kind, m.color, m.name.as_str(), m.duration), (MarkerKind::Chapter, Label::Red, "Part 1", Time::from_secs(2.0)));
    });
    e.case("edit_marker", json!({"marker": k, "delete": true}), |p, _| {
        assert!(p.sequence(e.f.seq).unwrap().markers.is_empty());
    });
    // Clip markers.
    let r = e.case("add_marker", json!({"at": 4.0, "item": s(e.broll), "name": "Hit", "color": "blue"}), |p, _| {
        let it = p.sequence(e.f.seq).unwrap().item(e.broll).unwrap().clone();
        assert_eq!(it.markers.len(), 1);
        assert_eq!(it.markers[0].time, Time::from_secs(2.0), "item-local");
        assert_eq!(it.markers[0].color, Label::Blue);
    });
    let _ = r;
    let k = e.keep("add_marker", json!({"at": 4.0, "item": s(e.broll), "name": "Hit"}))["new"].as_str().unwrap().to_string();
    e.case("edit_marker", json!({"marker": k, "item": s(e.broll), "name": "Big hit"}), |p, _| {
        assert_eq!(p.sequence(e.f.seq).unwrap().item(e.broll).unwrap().markers[0].name, "Big hit");
    });
    assert!(e.fails("edit_marker", json!({"marker": "k77777", "name": "x"})).contains("no sequence marker"));
    assert!(e.fails("edit_marker", json!({"marker": k})).contains("nothing to change"));
    assert!(e.fails("edit_marker", json!({"marker": k, "item": s(e.broll), "color": "plaid"})).contains("bad color"));
    assert!(e.fails("add_marker", json!({"at": 30.0, "item": s(e.broll)})).contains("outside"));
}

// ---------------------------------------------------------------- source edits and the Cut page ----

#[test]
fn append_and_replace() {
    let e = setup("append");
    let m = s(e.f.talk1);
    e.case("source_edit", json!({"mode": "append", "media": m, "source_start": 2.0, "source_end": 5.0}), |p, r| {
        let s = p.sequence(e.f.seq).unwrap();
        assert_eq!(s.duration(), Time::from_secs(35.0));
        let ids: Vec<ItemId> = r["new"].as_array().unwrap().iter().map(id_of).collect();
        assert_eq!(ids.len(), 2, "picture and sound");
        for id in ids {
            let it = s.item(id).unwrap();
            assert_eq!((it.start, it.duration, it.source_in()), (Time::from_secs(32.0), Time::from_secs(3.0), Some(Time::from_secs(2.0))));
        }
        assert_eq!(r["playhead_after"], json!(35.0));
    });
    // Replace B-roll footage: same slot and effects, new source.
    e.keep("set_param", json!({"item": s(e.broll), "effect": "opacity", "param": "opacity", "value": 50}));
    e.case("source_edit", json!({"mode": "replace", "item": s(e.broll), "media": s(e.f.talk2), "source_start": 1.0, "audio": false}), |p, _| {
        let s = p.sequence(e.f.seq).unwrap();
        let it = s.tracks().find(|t| t.name == "V2").unwrap().items[0].clone();
        assert_eq!(it.media(), Some(e.f.talk2));
        assert_eq!((it.start, it.duration, it.source_in()), (Time::from_secs(2.0), Time::from_secs(8.0), Some(Time::from_secs(1.0))));
        assert_eq!(it.effect("razor.opacity").unwrap().param("opacity").unwrap().value.f(), 50.0, "effects kept");
    });
    assert!(e.fails("source_edit", json!({"mode": "append"})).contains("media or source_sequence"));
    assert!(e.fails("source_edit", json!({"mode": "replace", "media": m})).contains("needs item"));
    assert!(e.fails("source_edit", json!({"mode": "append", "media": m, "source_start": 50.0})).contains("past the end"));
    assert!(e.fails("source_edit", json!({"mode": "append", "media": m, "source_start": 4.0, "source_end": 3.0})).contains("after source_start"));
    assert!(e.fails("source_edit", json!({"mode": "append", "media": s(e.broll_media), "video": false})).contains("no sound"));
    assert!(e.fails("source_edit", json!({"mode": "smart_insert", "media": m})).contains("needs at"));
}

#[test]
fn cut_page_edits() {
    let e = setup("cutpage");
    let m = s(e.broll_media);
    // Playhead at 19 s: the nearest cut is 20 s (between the talks), never mid-shot.
    e.case("source_edit", json!({"mode": "smart_insert", "media": m, "source_end": 3.0, "at": 19.0}), |p, r| {
        let s = p.sequence(e.f.seq).unwrap();
        let id: ItemId = id_of(&r["new"][0]);
        assert_eq!(s.item(id).unwrap().start, Time::from_secs(20.0));
        assert_eq!(s.item(e.f.clip2.0).unwrap().start, Time::from_secs(23.0), "later material moved right");
        assert_eq!(s.item(e.f.clip2.1).unwrap().start, Time::from_secs(23.0), "and its sound with it");
    });
    // Ripple overwrite the second talk (12 s) with 4 s of B-roll: the sequence shrinks by 8 s.
    e.case("source_edit", json!({"mode": "ripple_overwrite", "media": m, "source_end": 4.0, "at": 25.0}), |p, _| {
        let s = p.sequence(e.f.seq).unwrap();
        assert!(s.item(e.f.clip2.0).is_none());
        assert_eq!(s.duration(), Time::from_secs(24.0));
    });
    e.case("source_edit", json!({"mode": "place_on_top", "media": m, "source_end": 2.0, "at": 3.0}), |p, r| {
        let s = p.sequence(e.f.seq).unwrap();
        let id: ItemId = id_of(&r["new"][0]);
        assert_eq!(s.track_of(id).unwrap().name, "V3", "above the B-roll on V2");
        assert_eq!(s.item(e.broll).unwrap().start, Time::from_secs(2.0), "nothing under it changed");
    });
    e.case("close_up", json!({"at": 12.0, "end": 16.0, "scale": 140}), |p, r| {
        let s = p.sequence(e.f.seq).unwrap();
        let id: ItemId = id_of(&r["new"]);
        let it = s.item(id).unwrap();
        assert_eq!((it.start, it.end()), (Time::from_secs(12.0), Time::from_secs(16.0)));
        assert_eq!(it.media(), Some(e.f.talk1));
        assert_eq!(it.effect("razor.transform").unwrap().param("scale").unwrap().value.f(), 140.0);
    });
    e.case("swap_clips", json!({"items": [s(e.f.clip1.0), s(e.f.clip2.0)]}), |p, _| {
        let s = p.sequence(e.f.seq).unwrap();
        let v1 = &s.video_tracks[0].items;
        assert_eq!(v1[0].media(), Some(e.f.talk2));
        assert_eq!((v1[1].media(), v1[1].start), (Some(e.f.talk1), Time::from_secs(12.0)));
        let a1 = &s.audio_tracks[0].items;
        assert_eq!(a1[0].media(), Some(e.f.talk2), "sound swapped too");
    });
    assert!(e.fails("close_up", json!({"at": 12.0, "scale": 90})).contains("above 100"));
    assert!(e.fails("close_up", json!({"at": 50.0})).contains("no shot"));
    assert!(e.fails("swap_clips", json!({"items": [s(e.f.clip1.0), s(e.broll)]})).contains("own track"));
}

// ---------------------------------------------------------------- captions ----

#[test]
fn captions_by_hand_import_export_burn_in() {
    let e = setup("cues");
    let r = e.case("caption_track", json!({"action": "new", "name": "English"}), |p, r| {
        let s = p.sequence(e.f.seq).unwrap();
        assert_eq!(s.captions.len(), 1);
        assert_eq!(s.captions[0].name, "English");
        assert_eq!(s.captions[0].id.to_string(), r["new"].as_str().unwrap());
    });
    let _ = r;
    e.keep("caption_track", json!({"action": "new", "name": "English"}));
    let r = e.case("edit_cues", json!({"add": [{"start": 0.5, "end": 2.0, "text": "So today we are"}, {"start": 2.5, "end": 5.0, "text": "going to cut this video down."}]}), |p, r| {
        let t = &p.sequence(e.f.seq).unwrap().captions[0];
        assert_eq!(t.cues.len(), 2);
        assert_eq!((t.cues[0].start, t.cues[0].end), (Time::from_secs(0.5), Time::from_secs(2.0)));
        assert_eq!(r["new"].as_array().unwrap().len(), 2);
    });
    let _ = r;
    e.keep("edit_cues", json!({"add": [{"start": 0.5, "end": 2.0, "text": "So today we are"}, {"start": 2.5, "end": 5.0, "text": "going to cut this video down."}]}));
    let cues = e.run_read("get_captions", json!({}));
    let q1 = cues["cues"][0][0].as_str().unwrap().to_string();
    let q2 = cues["cues"][1][0].as_str().unwrap().to_string();
    assert_eq!(cues["cues"][1][3], json!("going to cut this video down."));
    e.case("edit_cues", json!({"edit": [{"cue": q1, "text": "So today, we're", "end": 2.2}], "delete": [q2.clone()]}), |p, _| {
        let t = &p.sequence(e.f.seq).unwrap().captions[0];
        assert_eq!(t.cues.len(), 1);
        assert_eq!((t.cues[0].text.as_str(), t.cues[0].end), ("So today, we're", Time::from_secs(2.2)));
    });
    e.case("edit_cues", json!({"split": [q2.clone(), 3.5]}), |p, _| {
        let t = &p.sequence(e.f.seq).unwrap().captions[0];
        assert_eq!(t.cues.len(), 3);
        assert_eq!(t.cues[2].start, Time::from_secs(3.5));
    });
    e.case("edit_cues", json!({"merge": q1.clone()}), |p, _| {
        let t = &p.sequence(e.f.seq).unwrap().captions[0];
        assert_eq!(t.cues.len(), 1);
        assert_eq!(t.cues[0].end, Time::from_secs(5.0));
    });
    e.case("edit_cues", json!({"shift": 1.0}), |p, r| {
        let t = &p.sequence(e.f.seq).unwrap().captions[0];
        assert_eq!(t.cues[0].start, Time::from_secs(1.5));
        assert_eq!(r["shifted_by"], json!(1.0));
    });
    // Burn-in toggle and SRT round trip.
    e.case("restyle_captions", json!({"burn_in": false}), |p, _| {
        assert!(!p.sequence(e.f.seq).unwrap().captions[0].burn_in);
    });
    let path = e.f.dir.join("eval-cues.srt");
    let out = e.run_read("export_timeline", json!({"format": "srt", "path": path.to_string_lossy()}));
    assert_eq!(out["ok"], json!(true));
    let vtt = e.f.dir.join("eval-cues.vtt");
    e.run_read("export_timeline", json!({"format": "vtt", "path": vtt.to_string_lossy()}));
    assert!(std::fs::read_to_string(&vtt).unwrap().starts_with("WEBVTT"));
    e.case("import_captions", json!({"path": path.to_string_lossy(), "name": "Reimported"}), |p, r| {
        let s = p.sequence(e.f.seq).unwrap();
        assert_eq!(s.captions.len(), 2);
        let t = &s.captions[1];
        assert_eq!(t.name, "Reimported");
        assert_eq!(t.cues.len(), 2);
        assert_eq!(t.cues[1].text, "going to cut this video down.");
        assert_eq!(r["cues"], json!(2));
    });
    e.case("caption_track", json!({"action": "delete", "track": "English"}), |p, _| {
        assert!(p.sequence(e.f.seq).unwrap().captions.is_empty());
    });
    // Validation.
    assert!(e.fails("edit_cues", json!({})).contains("nothing to do"));
    assert!(e.fails("edit_cues", json!({"add": [{"start": 3.0, "end": 2.0, "text": "x"}]})).contains("end after"));
    assert!(e.fails("edit_cues", json!({"add": [{"start": 1.0, "end": 1.5, "text": "overlap"}]})).len() > 0);
    assert!(e.fails("edit_cues", json!({"delete": ["q99999"]})).contains("no cue"));
    assert!(e.fails("caption_track", json!({"action": "delete", "track": "Nope"})).contains("no caption track"));
    assert!(e.fails("import_captions", json!({"path": "/nope/x.srt"})).contains("can't read"));
    assert!(e.fails("import_captions", json!({"path": "/nope/x.txt"})).contains(".srt or .vtt"));
    let junk = e.f.dir.join("junk.srt");
    std::fs::write(&junk, "hello\nthere\n").unwrap();
    assert!(e.fails("import_captions", json!({"path": junk.to_string_lossy()})).contains("no captions"));
}

// ---------------------------------------------------------------- the tool list ----

const GAP_TOOLS: &[&str] = &[
    "list_sequences", "sequence", "nest", "unnest", "add_sequence_clip", "add_adjustment_layer", "frame_hold", "group", "edit_marker",
    "source_edit", "close_up", "swap_clips",
    "get_captions", "caption_track", "edit_cues", "import_captions",
    "edit_shape", "edit_keyframes", "audio_fade", "volume_keyframes", "duck_music",
    "queue_export", "export_queue",
];

#[test]
fn gap_tools_listed_and_compact() {
    let list = tools::mcp_tools();
    let mut bytes = 0;
    for n in GAP_TOOLS {
        let t = list.iter().find(|t| t.name.as_ref() == *n).unwrap_or_else(|| panic!("{n} is missing"));
        assert!(t.description.as_deref().map(|d| d.len() <= 260).unwrap_or(false), "{n}: keep the description short");
        bytes += serde_json::to_string(t).unwrap().len();
    }
    println!("{} gap tools, {bytes} bytes", GAP_TOOLS.len());
    assert!(bytes < 19_000, "gap tools take {bytes} bytes");
}

// ---------------------------------------------------------------- shapes ----

#[test]
fn shapes_with_fill_stroke_radius() {
    let e = setup("shapes");
    e.case("add_shape", json!({"shape": "rect", "rect": [0.1, 0.1, 0.3, 0.2], "fill": "#ff000080", "stroke": "white", "stroke_width": 4, "corner_radius": 24, "start": 1.0, "duration": 2.0}), |p, r| {
        let id: ItemId = id_of(&r["new"]);
        let it = p.sequence(e.f.seq).unwrap().item(id).unwrap().clone();
        let ItemKind::Shape(sh) = it.kind else { panic!("not a shape") };
        assert_eq!(sh.kind, ShapeKind::Rect { corner_radius: 24.0 });
        assert_eq!(sh.fill, Rgba::hex("#ff000080"));
        assert_eq!(sh.stroke, Some((Rgba::WHITE, 4.0)));
        assert_eq!(it.name, "Rectangle");
    });
    e.case("add_shape", json!({"shape": "line", "rect": [0.1, 0.5, 0.8, 0.0], "stroke": "yellow", "stroke_width": 8, "start": 0.0}), |p, r| {
        let id: ItemId = id_of(&r["new"]);
        let ItemKind::Shape(sh) = p.sequence(e.f.seq).unwrap().item(id).unwrap().kind.clone() else { panic!() };
        assert_eq!((sh.kind, sh.fill), (ShapeKind::Line, None));
        assert_eq!(sh.stroke.unwrap().1, 8.0);
    });
    let id = e.keep("add_shape", json!({"shape": "ellipse", "rect": [0.4, 0.4, 0.2, 0.2], "start": 0.0}))["new"].as_str().unwrap().to_string();
    e.case("edit_shape", json!({"item": id, "shape": "rect", "corner_radius": 10, "fill": "none", "stroke": "#0a84ff", "stroke_width": 3}), |p, _| {
        let it = p.sequence(e.f.seq).unwrap().item(id.parse().unwrap()).unwrap().clone();
        let ItemKind::Shape(sh) = it.kind else { panic!() };
        assert_eq!(sh.kind, ShapeKind::Rect { corner_radius: 10.0 });
        assert_eq!(sh.fill, None);
        assert_eq!(sh.stroke, Some((Rgba::hex("#0a84ff").unwrap(), 3.0)));
        assert_eq!(it.name, "Rectangle");
    });
    assert!(e.fails("edit_shape", json!({"item": id, "fill": "none"})).contains("no fill and no stroke"));
    assert!(e.fails("edit_shape", json!({"item": id, "corner_radius": 5})).contains("for rect"));
    assert!(e.fails("edit_shape", json!({"item": s(e.broll), "fill": "red"})).contains("not a shape"));
    assert!(e.fails("add_shape", json!({"shape": "rect", "rect": [0.1, 0.1, 0.0, 0.2], "start": 0})).contains("above 0"));
    assert!(e.fails("add_shape", json!({"shape": "line", "rect": [0.1, 0.1, 0.5, 0.0], "fill": "red", "start": 0})).contains("no fill"));
    assert!(e.fails("add_shape", json!({"shape": "rect", "rect": [0.1, 0.1, 0.2, 0.2], "stroke": "red", "stroke_width": 0, "start": 0})).contains("stroke_width"));
}

// ---------------------------------------------------------------- keyframes ----

#[test]
fn keyframes_any_param_with_easing() {
    let e = setup("keys");
    let b = s(e.broll);
    // Broll runs 2..10 s on the timeline. Add a blur and animate its radius with a bezier.
    let eff = e.keep("add_effect", json!({"item": b, "effect": "razor.blur.gaussian"}))["effect"].as_str().unwrap().to_string();
    let param = {
        let p = e.p();
        let it = p.sequence(e.f.seq).unwrap().item(e.broll).unwrap().clone();
        let fx = it.effects.iter().find(|x| x.id.to_string() == eff).unwrap();
        let d = registry::get(&fx.kind).unwrap();
        d.params.iter().find(|q| q.keyframable && matches!(q.default, Value::Float(_))).unwrap().name.to_string()
    };
    e.case("set_keyframe", json!({"item": b, "effect": eff, "param": param, "at": 2.0, "value": 0, "interp": "bezier", "bezier": [0.2, 0.0, 0.1, 1.0]}), |p, _| {
        let it = p.sequence(e.f.seq).unwrap().item(e.broll).unwrap().clone();
        let k = &it.effects.iter().find(|x| x.id.to_string() == eff).unwrap().params[&param].keys[0];
        assert_eq!(k.interp, Interp::Bezier { x1: 0.2, y1: 0.0, x2: 0.1, y2: 1.0 });
        assert_eq!(k.t, Time::ZERO);
    });
    e.keep("set_keyframe", json!({"item": b, "effect": eff, "param": param, "at": 2.0, "value": 0}));
    e.keep("set_keyframe", json!({"item": b, "effect": eff, "param": param, "at": 4.0, "value": 10}));
    e.keep("set_keyframe", json!({"item": b, "effect": "opacity", "param": "opacity", "at": 3.0, "value": 20}));
    let keys = |p: &Project| p.sequence(e.f.seq).unwrap().item(e.broll).unwrap().effects.iter().find(|x| x.id.to_string() == eff).unwrap().params[&param].keys.clone();
    e.case("edit_keyframes", json!({"item": b, "effect": eff, "param": param, "action": "move", "at": 4.0, "to": 5.0}), |p, _| {
        assert_eq!(keys(p)[1].t, Time::from_secs(3.0));
    });
    e.case("edit_keyframes", json!({"item": b, "effect": eff, "param": param, "action": "ease", "ease": "ease_in_out"}), |p, _| {
        assert!(keys(p).iter().all(|k| k.interp == Interp::EaseInOut));
    });
    e.case("edit_keyframes", json!({"item": b, "effect": eff, "param": param, "action": "remove", "at": 2.0}), |p, _| {
        assert_eq!(keys(p).len(), 1);
    });
    e.case("edit_keyframes", json!({"item": b, "effect": "opacity", "param": "opacity", "action": "clear"}), |p, _| {
        let pr = p.sequence(e.f.seq).unwrap().item(e.broll).unwrap().effect("razor.opacity").unwrap().param("opacity").unwrap().clone();
        assert!(!pr.animated());
        assert_eq!(pr.value.f(), 20.0);
    });
    // A transition's parameter: keyframes live on the transition itself.
    let x = e.keep("add_transition", json!({"item": s(e.f.clip1.0), "edge": "tail", "duration": 1.0, "audio": false}))["new"][0].as_str().unwrap().to_string();
    assert!(e.fails("edit_keyframes", json!({"item": x, "param": "nope", "action": "clear"})).contains("no parameter"));
    // Validation.
    assert!(e.fails("edit_keyframes", json!({"item": b, "effect": eff, "param": param, "action": "remove", "at": 9.0})).contains("no keyframe there"));
    assert!(e.fails("edit_keyframes", json!({"item": b, "effect": eff, "param": param, "action": "ease"})).contains("ease needs"));
    assert!(e.fails("edit_keyframes", json!({"item": b, "effect": eff, "param": param, "action": "move", "at": 2.0, "to": 30.0})).contains("outside"));
    assert!(e.fails("set_keyframe", json!({"item": b, "effect": eff, "param": param, "at": 3.0, "value": 1, "interp": "bezier"})).contains("needs bezier"));
    assert!(e.fails("set_keyframe", json!({"item": b, "effect": eff, "param": param, "at": 3.0, "value": 1, "interp": "bezier", "bezier": [2, 0, 0, 1]})).contains("0..1"));
}

// ---------------------------------------------------------------- audio fades and volume keys ----

#[test]
fn audio_fades_and_volume_keyframes() {
    let e = setup("afade");
    let (v, a) = e.f.clip2; // 20..32 s
    let fade_lens = |p: &Project| {
        let s = p.sequence(e.f.seq).unwrap();
        let t = s.track_of(a).unwrap();
        let it = s.item(a).unwrap();
        let at = |x: Time| t.transitions.iter().find(|y| y.at == x && y.kind == "razor.transition.audio_crossfade").map(|y| y.duration);
        (at(it.start), at(it.end()))
    };
    // Clip 2's head butts clip 1, so only its tail can fade; the video id means its sound.
    e.case("audio_fade", json!({"items": [s(v)], "fade_out": 2.0}), |p, r| {
        assert_eq!(fade_lens(p), (None, Some(Time::from_secs(2.0))));
        assert_eq!(r["fades"][0]["fade_out"], json!(2.0));
    });
    assert!(e.fails("audio_fade", json!({"items": [s(a)], "fade_in": 1.0})).contains("butted"));
    e.keep("audio_fade", json!({"items": [s(a)], "fade_out": 2.0}));
    e.case("audio_fade", json!({"items": [s(a)], "fade_out": 0.5}), |p, _| assert_eq!(fade_lens(p).1, Some(Time::from_secs(0.5))));
    e.case("audio_fade", json!({"items": [s(a)], "fade_out": 0}), |p, _| assert_eq!(fade_lens(p).1, None));
    assert!(e.fails("audio_fade", json!({"items": [s(e.broll)], "fade_in": 1.0})).contains("has sound"));
    assert!(e.fails("audio_fade", json!({"items": [s(a)]})).contains("fade_in and/or"));
    // Volume keys on clip 1's sound (0..20 s).
    e.case("volume_keyframes", json!({"item": s(e.f.clip1.0), "keys": [[1.0, 0.0], [2.0, -12.0], [5.0, -12.0], [6.0, 0.0]]}), |p, r| {
        let pr = p.sequence(e.f.seq).unwrap().item(e.f.clip1.1).unwrap().effect("razor.volume").unwrap().param("level").unwrap().clone();
        assert_eq!(pr.keys.len(), 4);
        assert_eq!((pr.keys[1].t, pr.keys[1].v.f()), (Time::from_secs(2.0), -12.0));
        assert_eq!(r["keys_on_volume"], json!(4));
    });
    assert!(e.fails("volume_keyframes", json!({"item": s(a), "keys": [[21.0, 30.0]]})).contains("-96 to 15"));
    assert!(e.fails("volume_keyframes", json!({"item": s(a), "keys": [[50.0, -3.0]]})).contains("outside"));
    assert!(e.fails("volume_keyframes", json!({"item": s(e.broll), "keys": [[3.0, -3.0]]})).contains("no sound"));
}

// ---------------------------------------------------------------- auto ducking ----

#[test]
fn auto_duck_on_razor_audio() {
    let e = setup("duck");
    let music: ItemId = id_of(&e.keep("add_clip", json!({"media": s(e.f.song), "at": 0.0, "source_end": 32.0, "audio_track": "A2"}))["new"][0]);
    e.case("duck_music", json!({"music": ["A2"], "amount_db": -10, "attack": 0.25, "release": 0.5}), |p, r| {
        let lvl = p.sequence(e.f.seq).unwrap().item(music).unwrap().effect("razor.volume").unwrap().param("level").unwrap().clone();
        let at = |t: f64| lvl.eval(Time::from_secs(t)).f();
        assert_eq!(at(3.0), -10.0, "ducked under talk 1");
        assert_eq!(at(28.0), -10.0, "ducked under talk 2");
        assert!(at(6.0) > -10.0, "up in the 2 s pause");
        assert!(r["did"].as_str().unwrap().contains("transcripts"));
    });
    // The fake host can't decode audio: level detection says so instead of guessing.
    assert!(e.fails("duck_music", json!({"music": ["A2"], "detect": "level"})).contains("can't decode"));
    assert!(e.fails("duck_music", json!({"music": ["A2"], "amount_db": 6})).contains("-60 to 0"));
    assert!(e.fails("duck_music", json!({"music": ["A2"], "attack": 20})).contains("0 to 10"));
    assert!(e.fails("duck_music", json!({"music": ["V2"]})).contains("no music"));
}

// ---------------------------------------------------------------- export ----

/// The fixture host plus an export queue that records what it was asked to queue.
struct QueueHost {
    inner: std::sync::Arc<FakeHost>,
    specs: std::sync::Mutex<Vec<razor_ai::ExportSpec>>,
}

impl razor_ai::EditorHost for QueueHost {
    fn project(&self) -> std::sync::Arc<Project> {
        self.inner.project()
    }
    fn apply(&self, label: &str, edit: razor_ai::EditFn) -> Result<razor_ai::Applied, String> {
        self.inner.apply(label, edit)
    }
    fn render_frames(&self, seq: SequenceId, times: &[Time], width: u32) -> Result<Vec<razor_ai::RenderedFrame>, String> {
        self.inner.render_frames(seq, times, width)
    }
    fn queue_export(&self, spec: razor_ai::ExportSpec) -> Result<razor_ai::QueuedExport, String> {
        if spec.preset.as_deref() == Some("nope") {
            return Err("no export preset nope".into());
        }
        let mut v = self.specs.lock().unwrap();
        v.push(spec.clone());
        Ok(razor_ai::QueuedExport { job: v.len() as u64, output: spec.output.unwrap_or_else(|| "/exports/Sequence 1.mp4".into()), summary: "H.264 1080x1920 30 fps CRF 20, AAC 192k, MP4".into(), warnings: vec![] })
    }
    fn export_queue(&self) -> Result<J, String> {
        Ok(json!({"presets": [{"id": "youtube_1080p", "name": "YouTube 1080p"}], "jobs": self.specs.lock().unwrap().len()}))
    }
}

#[test]
fn export_custom_settings_to_the_queue() {
    let e = setup("export");
    let host = std::sync::Arc::new(QueueHost { inner: e.f.host.clone(), specs: Default::default() });
    let c = Ctx::new(host.clone(), EditGate::default());
    let before = e.p();
    let call = |args: J| -> Result<J, String> { tools::call(&c, "queue_export", args).map(|r| serde_json::from_str(&r.text_content()).unwrap()) };
    let r = call(json!({"preset": "youtube_1080p", "container": "mp4", "video_codec": "h265", "width": 1080, "height": 1920, "fit": "fill", "fps": 30, "crf": 20, "audio_codec": "aac", "audio_kbps": 192, "sample_rate": 48000, "channels": 2, "loudness_lufs": -14, "range": [2.0, 12.0], "path": "/exports/teaser.mp4", "caption_sidecar": true})).unwrap();
    assert_eq!(r["job"], json!(1));
    assert_eq!(r["where"], json!("render helper"));
    let sp = host.specs.lock().unwrap()[0].clone();
    assert_eq!(sp.sequence, e.f.seq);
    assert_eq!((sp.container.as_deref(), sp.video_codec.as_deref(), sp.size, sp.fit.as_deref()), (Some("mp4"), Some("h265"), Some((1080, 1920)), Some("fill")));
    assert_eq!((sp.crf, sp.audio_codec.as_deref(), sp.audio_kbps, sp.loudness_lufs), (Some(20.0), Some("aac"), Some(192), Some(-14.0)));
    assert_eq!(sp.range, Some(TimeRange::new(Time::from_secs(2.0), Time::from_secs(12.0))));
    assert!(!sp.local && sp.caption_sidecar);
    // Audio only, ProRes master, no-sound GIF.
    call(json!({"container": "wav", "audio_codec": "pcm24"})).unwrap();
    call(json!({"container": "mov", "video_codec": "prores", "local": true})).unwrap();
    call(json!({"container": "gif", "video_codec": "gif", "audio_codec": "none", "width": 480, "height": 270, "fps": 15})).unwrap();
    assert_eq!(host.specs.lock().unwrap().len(), 4);
    assert!(host.specs.lock().unwrap()[2].local);
    // Exporting doesn't touch the project.
    assert_eq!(e.p(), before);
    let q = tools::call(&c, "export_queue", json!({})).unwrap();
    assert!(q.text_content().contains("youtube_1080p"));
    // Validation: every bad request is refused before it reaches the queue.
    let bad = |args: J, want: &str| {
        let err = call(args.clone()).err().unwrap_or_else(|| panic!("{args} should fail"));
        assert!(err.contains(want), "{args}: {err}");
    };
    bad(json!({"container": "webm", "video_codec": "h264"}), "can't carry h264");
    bad(json!({"container": "mov", "audio_codec": "opus"}), "can't carry opus");
    bad(json!({"container": "mp3", "width": 1920, "height": 1080}), "audio only");
    bad(json!({"container": "wav", "audio_codec": "none"}), "needs sound");
    bad(json!({"width": 1921, "height": 1080}), "even numbers");
    bad(json!({"width": 1920}), "together");
    bad(json!({"crf": 70}), "crf must be");
    bad(json!({"video_codec": "prores", "crf": 10}), "no crf");
    bad(json!({"crf": 20, "video_kbps": 8000}), "not both");
    bad(json!({"sample_rate": 22050}), "sample_rate");
    bad(json!({"channels": 6}), "channels");
    bad(json!({"loudness_lufs": 3}), "loudness_lufs");
    bad(json!({"range": [5.0, 2.0]}), "end after start");
    bad(json!({"range": [100.0, 120.0]}), "outside the sequence");
    bad(json!({"burn_in_captions": true}), "no captions");
    bad(json!({"video_codec": "h264_amf"}), "bad arguments");
    bad(json!({"preset": "nope"}), "no export preset");
    assert_eq!(host.specs.lock().unwrap().len(), 4);
    // The fixture host has no queue: it says so.
    assert!(e.fails("queue_export", json!({})).contains("isn't connected"));
}
