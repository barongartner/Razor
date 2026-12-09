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
    fn seq(&self) -> Sequence {
        self.p().sequence(self.f.seq).unwrap().clone()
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
