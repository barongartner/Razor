//! Every tool against a fake EditorHost: schemas, results, and the edits they make.

mod common;

use common::*;
use razor_ai::tools::{self, Block, Ctx, Reply};
use razor_ai::EditGate;
use razor_core::*;
use serde_json::{json, Value as J};

fn ctx(f: &Fixture) -> Ctx {
    Ctx::new(f.host.clone(), EditGate::default())
}

fn call(c: &Ctx, name: &str, args: J) -> J {
    let r = tools::call(c, name, args.clone()).unwrap_or_else(|e| panic!("{name} {args} failed: {e}"));
    let t = r.text_content();
    serde_json::from_str(&t).unwrap_or(J::String(t))
}

fn fails(c: &Ctx, name: &str, args: J) -> String {
    match tools::call(c, name, args.clone()) {
        Ok(r) => panic!("{name} {args} should fail, got {}", r.text_content()),
        Err(e) => e,
    }
}

fn s(id: impl std::fmt::Display) -> String {
    id.to_string()
}

fn item(f: &Fixture, id: ItemId) -> Item {
    f.host.snapshot().sequence(f.seq).unwrap().item(id).unwrap().clone()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.02
}

#[test]
fn schemas_are_complete_objects() {
    let list = tools::mcp_tools();
    assert_eq!(list.len(), tools::TOOLS.len());
    let mut names: Vec<&str> = tools::TOOLS.iter().map(|t| t.name).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), tools::TOOLS.len(), "tool names repeat");
    let mut total = 0;
    for t in &list {
        let schema = serde_json::to_string(&*t.input_schema).unwrap();
        total += schema.len() + t.description.as_ref().map(|d| d.len()).unwrap_or(0);
        assert_eq!(t.input_schema.get("type").and_then(|x| x.as_str()), Some("object"), "{}", t.name);
        assert!(!schema.contains("$ref"), "{} schema has refs: {schema}", t.name);
        // The JSON Schema `format` keyword (a string); a property named format is fine.
        assert!(!schema.contains("\"format\":\""), "{} schema has format", t.name);
        assert!(!schema.contains("null"), "{} schema still has null alternatives: {schema}", t.name);
        assert!(t.description.as_ref().map(|d| d.len() > 40).unwrap_or(false), "{} needs a real description", t.name);
        // No em or en dashes anywhere Claude reads.
        assert!(!schema.contains('\u{2014}') && !schema.contains('\u{2013}'));
    }
    println!("{} tools, {} bytes of schema and description", list.len(), total);
    if let Ok(path) = std::env::var("RAZOR_DUMP_TOOLS") {
        std::fs::write(path, serde_json::to_string_pretty(&list).unwrap()).unwrap();
    }
    // Each edit tool's args parse from an example, so the schema matches what the code reads.
    let split = tools::find("split").unwrap().input_schema();
    assert!(split["properties"].get("at").is_some());
    assert_eq!(split["required"], json!(["at"]));
    let title = tools::find("add_title").unwrap().input_schema();
    assert!(title["properties"].get("size").is_some(), "flattened style fields show in the schema");
}

#[test]
fn reads_project_media_and_items() {
    let f = fixture("reads");
    let c = ctx(&f);
    let p = call(&c, "get_project", json!({}));
    assert_eq!(p["sequence"]["width"], 1080);
    assert_eq!(p["sequence"]["duration"], 32.0);
    let v1 = p["tracks"].as_array().unwrap().iter().find(|t| t["name"] == "V1").unwrap();
    let items = v1["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[1]["start"], 20.0);
    assert_eq!(items[1]["source"], json!([0.0, 12.0]));
    assert_eq!(items[0]["link"].is_string(), true);

    let m = call(&c, "list_media", json!({}));
    let first = &m["media"][0];
    assert_eq!(first["analysis"]["transcript"], "ready");
    assert_eq!(first["used"], 2);

    let info = call(&c, "media_info", json!({"media": s(f.talk1)}));
    assert_eq!(info["video"]["display_size"], json!([1920, 1080]));

    let it = call(&c, "get_item", json!({"item": s(f.clip1.0)}));
    assert_eq!(it["track"], "V1");
    assert!(it["effects"].as_array().unwrap().iter().any(|e| e["kind"] == "razor.transform"));
    assert_eq!(it["linked"], json!([s(f.clip1.1)]));

    let fx = call(&c, "list_effects", json!({"kind": "video"}));
    let blur = fx["effects"].as_array().unwrap().iter().find(|e| e["id"] == "razor.blur.gaussian").unwrap();
    assert_eq!(blur["params"][0]["name"], "radius");
    assert_eq!(blur["params"][0]["range"], json!([0.0, 500.0]));
    let search = call(&c, "list_effects", json!({"search": "dissolve"}));
    let found = search["effects"].as_array().unwrap();
    assert!(found.iter().any(|e| e["id"] == "razor.transition.cross_dissolve"), "{found:?}");
    assert!(found.iter().all(|e| e.to_string().to_lowercase().contains("dissolve")));

    assert!(fails(&c, "get_item", json!({"item": "c999"})).contains("no item"));
    assert!(fails(&c, "get_project", json!({"sequnce": "s1"})).contains("unknown field"));
}

#[test]
fn transcript_search_and_silences() {
    let f = fixture("speech");
    let c = ctx(&f);
    let t = tools::call(&c, "transcript", json!({})).unwrap().text_content();
    assert!(t.contains("So today we are um"), "{t}");
    assert!(t.contains("timeline seconds"));
    // Talk 2 sits at 20 s on the timeline.
    assert!(t.lines().any(|l| l.starts_with("20.20-") && l.contains(&s(f.clip2.1))), "{t}");
    let w = tools::call(&c, "transcript", json!({"words": true, "start": 9.0, "end": 9.5})).unwrap().text_content();
    assert!(w.lines().nth(1).unwrap().ends_with(" uh"), "{w}");
    let src = tools::call(&c, "transcript", json!({"media": s(f.talk2)})).unwrap().text_content();
    assert!(src.contains("source seconds") && src.contains("0.20-"), "{src}");

    let hits = call(&c, "search_transcript", json!({"query": "um|uh|you know"}));
    assert_eq!(hits["matches"], 3);
    let h = hits["hits"].as_array().unwrap();
    assert!(close(h[0]["start"].as_f64().unwrap(), 2.0) && h[0]["text"] == "um");
    assert!(close(h[1]["start"].as_f64().unwrap(), 9.0));
    assert!(close(h[2]["start"].as_f64().unwrap(), 23.0) && h[2]["text"] == "you know");

    let sil = call(&c, "find_silences", json!({}));
    let list = sil["silences"].as_array().unwrap();
    let r: Vec<(f64, f64)> = list.iter().map(|x| (x["start"].as_f64().unwrap(), x["end"].as_f64().unwrap())).collect();
    assert_eq!(r.len(), 5, "{sil}");
    assert!(close(r[0].0, 5.12) && close(r[0].1, 6.88), "{r:?}");
    assert!(close(r[1].0, 12.12) && close(r[1].1, 13.38));
    // Ends on the cut into Talk 2: no padding there, so no 4-frame flash of Talk 1 is left.
    assert!(close(r[2].0, 18.62) && close(r[2].1, 20.0), "{r:?}");
    // Talk 2 has no silence file: gaps between its transcript words, mapped +20 s.
    assert!(close(r[3].0, 24.07) && close(r[3].1, 25.88), "{r:?}");
    assert!(close(r[4].1, 32.0), "tail silence runs to the end with no padding: {r:?}");
    assert_eq!(sil["based_on"][s(f.talk1)], "silence analysis");
    assert_eq!(sil["based_on"][s(f.talk2)], "gaps between transcript words");
    let raw = call(&c, "find_silences", json!({"media": s(f.talk1)}));
    assert_eq!(raw["silences"], json!([[5.0, 7.0], [12.0, 13.5], [18.5, 20.0]]));
}

#[test]
fn cut_the_dead_air_is_one_undo_step() {
    let f = fixture("deadair");
    let c = ctx(&f);
    f.host.begin("Ask AI: cut the dead air");
    let sil = call(&c, "find_silences", json!({}));
    let ranges: Vec<[f64; 2]> = sil["silences"].as_array().unwrap().iter().map(|x| [x["start"].as_f64().unwrap(), x["end"].as_f64().unwrap()]).collect();
    let total = sil["total_silence"].as_f64().unwrap();
    let r = call(&c, "ripple_delete", json!({"ranges": ranges}));
    // Ranges snap to frames, so allow a frame or so per range.
    let removed = r["removed_seconds"].as_f64().unwrap();
    assert!((removed - total).abs() < 0.2, "{r}");
    assert!((f.host.duration() - (32.0 - removed)).abs() < 0.01, "{}", f.host.duration());
    // Speech is untouched: the words still read in order and the fillers are still there.
    let t = tools::call(&c, "transcript", json!({})).unwrap().text_content();
    assert!(t.contains("finding the dead air in it."));
    // No silence left over 0.5 s.
    let again = call(&c, "find_silences", json!({}));
    assert!(again["silences"].as_array().unwrap().iter().all(|x| x["duration"].as_f64().unwrap() < 0.5), "{again}");
    // Linked audio stayed in sync with video.
    let p = f.host.snapshot();
    let sq = p.sequence(f.seq).unwrap();
    let v: Vec<(Time, Time)> = sq.video_tracks[0].items.iter().map(|i| (i.start, i.end())).collect();
    let a: Vec<(Time, Time)> = sq.audio_tracks[0].items.iter().map(|i| (i.start, i.end())).collect();
    assert_eq!(v, a);
    assert!(f.host.commit());
    // One Ctrl+Z takes the whole message back.
    assert!(f.host.undo());
    assert_eq!(f.host.duration(), 32.0);
}

#[test]
fn timeline_edits() {
    let f = fixture("edits");
    let c = ctx(&f);
    let (v1, a1) = f.clip1;
    // split
    let r = call(&c, "split", json!({"at": 10.0, "items": [s(v1)]}));
    let right: Vec<String> = r["right_pieces"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    assert_eq!(right.len(), 2, "video and its linked audio split together");
    assert_eq!(item(&f, v1).end(), Time::from_secs(10.0));
    assert!(fails(&c, "split", json!({"at": 20.0, "items": [s(v1)]})).contains("nothing to split"));
    // trim with to, linked audio follows
    let r = call(&c, "trim", json!({"item": s(v1), "edge": "tail", "to": 9.0}));
    assert_eq!(r["moved_by"], -1.0);
    assert_eq!(item(&f, a1).end(), Time::from_secs(9.0));
    // head can't go before the media start: clamped and reported
    let r = call(&c, "trim", json!({"item": s(v1), "edge": "head", "by": -2.0}));
    assert_eq!(r["moved_by"], 0.0);
    // ripple trim
    let right_v: ItemId = right[0].parse().unwrap();
    let before = item(&f, right_v).start;
    call(&c, "trim", json!({"item": s(v1), "edge": "tail", "by": -1.0, "mode": "ripple"}));
    assert_eq!(item(&f, right_v).start, before - Time::from_secs(1.0));
    // slip and slide
    // The right piece already ends at the end of the file, so it can only slip earlier.
    let r = call(&c, "slip", json!({"item": right[0], "by": 1.0}));
    assert_eq!(r["slipped_by"], 0.0);
    assert!(r["note"].is_string());
    let r = call(&c, "slip", json!({"item": right[0], "by": -0.5}));
    assert_eq!(r["slipped_by"], -0.5);
    assert_eq!(item(&f, right_v).source_in(), Some(Time::from_secs(9.5)));
    // set speed on the video item changes the linked audio too
    let r = call(&c, "set_speed", json!({"item": s(f.clip2.0), "rate": 2.0}));
    assert!(r["did"].as_str().unwrap().contains("2x"));
    assert_eq!(item(&f, f.clip2.1).duration, Time::from_secs(6.0));
    // rate stretch back to 12 s
    call(&c, "rate_stretch", json!({"item": s(f.clip2.0), "duration": 12.0}));
    assert_eq!(item(&f, f.clip2.1).duration, Time::from_secs(12.0));
    // freeze frame inserts a held frame
    let d0 = f.host.duration();
    let r = call(&c, "freeze_frame", json!({"item": s(v1), "at": 3.0, "duration": 1.0}));
    assert!(close(f.host.duration(), d0 + 1.0), "{r}");
    // move to another track and time
    let r = call(&c, "move", json!({"items": [s(f.clip2.0)], "to": 40.0, "track": "V2"}));
    assert!(r["did"].as_str().unwrap().contains("to V2"), "{r}");
    let p = f.host.snapshot();
    let sq = p.sequence(f.seq).unwrap();
    assert_eq!(sq.track_of(f.clip2.0).unwrap().name, "V2");
    assert_eq!(sq.track_of(f.clip2.1).unwrap().name, "A1", "audio keeps its track");
    assert_eq!(sq.item(f.clip2.1).unwrap().start, Time::from_secs(40.0));
    // insert-move opens one gap on every track, so v1 (at 0) moves right by exactly 12 s
    call(&c, "move", json!({"items": [s(f.clip2.0)], "to": 0.0, "mode": "insert"}));
    assert_eq!(item(&f, f.clip2.1).start, Time::ZERO);
    assert_eq!(item(&f, v1).start, Time::from_secs(12.0));
    assert_eq!(item(&f, a1).start, Time::from_secs(12.0));
    // delete leaves a gap and takes the linked audio
    let right_a: ItemId = right[1].parse().unwrap();
    let r = call(&c, "delete", json!({"items": [right[0].clone()]}));
    assert_eq!(r["removed"].as_array().unwrap().len(), 2, "{r}");
    let p = f.host.snapshot();
    assert!(p.sequence(f.seq).unwrap().item(right_v).is_none() && p.sequence(f.seq).unwrap().item(right_a).is_none());
    // ripple_delete by items closes the gap on their tracks
    let start_before = item(&f, f.clip2.1).start;
    let r = call(&c, "ripple_delete", json!({"items": [s(v1)]}));
    assert!(r["did"].as_str().unwrap().contains("ripple deleted 2 item(s)"), "{r}");
    assert_eq!(item(&f, f.clip2.1).start, start_before);
    // add_clip with a source range on a new track pair
    let r = call(&c, "add_clip", json!({"media": s(f.song), "at": 0.0, "source_start": 10.0, "source_end": 20.0, "audio_track": "A3"}));
    assert_eq!(r["new"].as_array().unwrap().len(), 1, "audio-only media gives one item");
    let p = f.host.snapshot();
    assert_eq!(p.sequence(f.seq).unwrap().audio_tracks.len(), 3, "A3 was created");
    // canvas and marker
    let r = call(&c, "set_canvas", json!({"preset": "16:9", "fps": 29.97}));
    assert_eq!(r["canvas"], json!({"width": 1920, "height": 1080, "fps": 29.97}));
    let r = call(&c, "add_marker", json!({"at": 2.0, "name": "Hook", "kind": "chapter", "color": "red", "note": "big moment"}));
    let p = f.host.snapshot();
    let m = &p.sequence(f.seq).unwrap().markers[0];
    assert_eq!((m.name.as_str(), m.kind, m.color, m.note.as_str()), ("Hook", MarkerKind::Chapter, Label::Red, "big moment"));
    assert_eq!(r["new"], json!(m.id.to_string()));
    assert!(fails(&c, "set_canvas", json!({"width": 1081})).contains("even"));
}

#[test]
fn effects_keyframes_transitions_audio() {
    let f = fixture("fx");
    let c = ctx(&f);
    let (v1, a1) = f.clip1;
    let r = call(&c, "add_effect", json!({"item": s(v1), "effect": "razor.blur.gaussian"}));
    let eid = r["effect"].as_str().unwrap().to_string();
    assert_eq!(r["params"][0]["name"], "radius");
    call(&c, "set_param", json!({"item": s(v1), "effect": eid, "param": "radius", "value": 25}));
    call(&c, "set_param", json!({"item": s(v1), "effect": "transform", "param": "scale", "value": 150}));
    call(&c, "set_param", json!({"item": s(v1), "effect": "transform", "param": "fit", "value": "fill"}));
    call(&c, "set_param", json!({"item": s(v1), "effect": "transform", "param": "position", "value": [0.4, 0.5]}));
    let it = item(&f, v1);
    let tr = it.effect("razor.transform").unwrap();
    assert_eq!(tr.param("scale").unwrap().value, Value::Float(150.0));
    assert_eq!(tr.param("fit").unwrap().value, Value::Choice("fill".into()));
    assert_eq!(tr.param("position").unwrap().value, Value::Vec2([0.4, 0.5]));
    assert!(fails(&c, "set_param", json!({"item": s(v1), "effect": "transform", "param": "fit", "value": "zoom"})).contains("must be one of"));
    // volume on the video item goes to its linked audio
    call(&c, "set_param", json!({"item": s(v1), "effect": "volume", "param": "level", "value": -6}));
    assert_eq!(item(&f, a1).effect("razor.volume").unwrap().param("level").unwrap().value, Value::Float(-6.0));
    // keyframes in timeline seconds
    call(&c, "set_keyframe", json!({"item": s(v1), "effect": "opacity", "param": "opacity", "at": 0.0, "value": 0, "interp": "ease_out"}));
    let r = call(&c, "set_keyframe", json!({"item": s(v1), "effect": "opacity", "param": "opacity", "at": 1.0, "value": 100}));
    assert_eq!(r["keys_on_param"], 2);
    let op = item(&f, v1).effect("razor.opacity").unwrap().param("opacity").unwrap().clone();
    assert!(op.eval(Time::from_secs(0.5)).f() > 50.0, "ease out is past halfway at the midpoint");
    assert!(fails(&c, "set_keyframe", json!({"item": s(v1), "effect": "opacity", "param": "opacity", "at": 25.0, "value": 1})).contains("outside"));
    assert!(fails(&c, "remove_effect", json!({"item": s(v1), "effect": "transform"})).contains("built into"));
    call(&c, "remove_effect", json!({"item": s(v1), "effect": eid}));
    assert!(item(&f, v1).effect("razor.blur.gaussian").is_none());
    // transition on the cut, linked audio gets a crossfade
    let r = call(&c, "add_transition", json!({"item": s(v1), "edge": "tail", "duration": 1.0}));
    assert_eq!(r["new"].as_array().unwrap().len(), 2, "{r}");
    let p = f.host.snapshot();
    let sq = p.sequence(f.seq).unwrap();
    assert_eq!(sq.video_tracks[0].transitions[0].kind, "razor.transition.cross_dissolve");
    assert_eq!(sq.audio_tracks[0].transitions[0].kind, "razor.transition.audio_crossfade");
    assert_eq!(sq.video_tracks[0].transitions[0].at, Time::from_secs(20.0));
    // set_volume keeps keyframe shape
    call(&c, "set_volume", json!({"items": [s(f.clip2.0)], "db": -3}));
    assert_eq!(item(&f, f.clip2.1).effect("razor.volume").unwrap().param("level").unwrap().value, Value::Float(-3.0));
    // fades: picture and sound
    call(&c, "fade", json!({"items": [s(f.clip2.0)], "fade_in": 1.0, "fade_out": 2.0}));
    let v2 = item(&f, f.clip2.0);
    let o = v2.effect("razor.opacity").unwrap().param("opacity").unwrap();
    assert_eq!(o.eval(Time::ZERO).f(), 0.0);
    assert_eq!(o.eval(Time::from_secs(5.0)).f(), 100.0);
    let a2 = item(&f, f.clip2.1);
    let l = a2.effect("razor.volume").unwrap().param("level").unwrap();
    assert_eq!(l.eval(Time::from_secs(5.0)).f(), -3.0);
    assert!(l.eval(Time::from_secs(11.96)).f() < -55.0);
    assert!(fails(&c, "fade", json!({"items": [s(v1)], "fade_in": 15.0, "fade_out": 10.0})).contains("don't fit"));
}

#[test]
fn duck_music_under_speech() {
    let f = fixture("duck");
    let c = ctx(&f);
    let r = call(&c, "add_clip", json!({"media": s(f.song), "at": 0.0, "source_end": 32.0, "audio_track": "A2"}));
    let music: ItemId = r["new"][0].as_str().unwrap().parse().unwrap();
    let r = call(&c, "duck_music", json!({"music": ["A2"], "amount_db": -12}));
    assert!(r["did"].as_str().unwrap().contains("-12 dB"), "{r}");
    let lvl = item(&f, music).effect("razor.volume").unwrap().param("level").unwrap().clone();
    let at = |t: f64| lvl.eval(Time::from_secs(t)).f();
    assert_eq!(at(3.0), -12.0, "ducked while talking");
    assert_eq!(at(9.0), -12.0);
    assert_eq!(at(28.0), -12.0, "talk 2 at its timeline position");
    assert_eq!(at(31.8), 0.0, "back up after the last word");
    // The 2 s pause at 5-7 s is over min_gap, so the music swells back up in it.
    assert!(at(6.0) > -12.0, "music comes back up in the pause: {}", at(6.0));
    // Running it again replaces the ducking instead of stacking it.
    call(&c, "duck_music", json!({"music": [s(music)], "amount_db": -6}));
    let lvl2 = item(&f, music).effect("razor.volume").unwrap().param("level").unwrap().clone();
    assert_eq!(lvl2.eval(Time::from_secs(3.0)).f(), -6.0);
    assert!(fails(&c, "duck_music", json!({"music": ["A2"], "speech": ["A2"]})).contains("no speech"));
}

#[test]
fn titles_shapes_captions_nest_batch_look_and_stop() {
    let f = fixture("gfx");
    let c = ctx(&f);
    let r = call(&c, "add_title", json!({"text": "Cutting Dead Air", "start": 0.0, "duration": 2.5, "size": 120, "color": "#ffd60a", "background": "#000000aa", "anim_in": "pop", "position": [0.5, 0.3]}));
    let tid: ItemId = r["new"].as_str().unwrap().parse().unwrap();
    let p = f.host.snapshot();
    let sq = p.sequence(f.seq).unwrap();
    assert_eq!(sq.track_of(tid).unwrap().name, "V2", "lowest free track above V1");
    let ItemKind::Title(t) = &sq.item(tid).unwrap().kind else { panic!() };
    assert_eq!((t.style.size, t.style.color.to_hex(), t.anim_in, t.position), (120.0, "#ffd60a".to_string(), TextAnim::Pop, [0.5, 0.3]));
    // a second title over the first goes to a new track
    let r = call(&c, "add_title", json!({"text": "Second", "start": 1.0}));
    let t2: ItemId = r["new"].as_str().unwrap().parse().unwrap();
    assert_eq!(f.host.snapshot().sequence(f.seq).unwrap().track_of(t2).unwrap().name, "V3");
    call(&c, "edit_title", json!({"item": s(tid), "text": "Dead Air, Gone", "uppercase": true}));
    let ItemKind::Title(t) = &item(&f, tid).kind else { panic!() };
    assert_eq!((t.text.as_str(), t.style.uppercase, t.style.size), ("Dead Air, Gone", true, 120.0));
    assert!(fails(&c, "edit_title", json!({"item": s(f.clip1.0), "text": "x"})).contains("not a title"));
    let r = call(&c, "add_shape", json!({"shape": "rect", "rect": [0.1, 0.8, 0.8, 0.1], "fill": "#00000080", "start": 4.0, "corner_radius": 12}));
    assert!(r["new"].is_string());

    // captions
    let r = call(&c, "add_captions", json!({"look": "highlight"}));
    let cues = r["cues"].as_u64().unwrap();
    assert!(cues >= 8, "{r}");
    let p = f.host.snapshot();
    let ct = &p.sequence(f.seq).unwrap().captions[0];
    assert_eq!(ct.look, CaptionLook::Highlight);
    assert!(ct.cues.iter().all(|q| q.words.len() <= 4 && q.end > q.start));
    assert!(ct.cues.windows(2).all(|w| w[0].end <= w[1].start), "cues don't overlap");
    assert!(ct.cues.iter().any(|q| q.start >= Time::from_secs(20.0)), "talk 2 is captioned at its timeline position");
    let r = call(&c, "add_captions", json!({"look": "subtitle"}));
    assert_eq!(r["replaced"], 1);
    assert_eq!(f.host.snapshot().sequence(f.seq).unwrap().captions.len(), 1);

    // batch: all or nothing
    let before = f.host.snapshot();
    let e = fails(&c, "batch", json!({"calls": [
        {"tool": "split", "args": {"at": 4.0}},
        {"tool": "trim", "args": {"item": "c99999", "edge": "head", "by": 1.0}},
    ]}));
    assert!(e.contains("call 2 (trim) failed") && e.contains("Nothing in the batch was applied"), "{e}");
    assert_eq!(f.host.snapshot(), before, "failed batch leaves the project exactly as it was");
    let r = call(&c, "batch", json!({"calls": [
        {"tool": "split", "args": {"at": 4.0}},
        {"tool": "add_marker", "args": {"at": 4.0, "name": "cut"}},
        {"tool": "set_canvas", "args": {"preset": "1:1"}},
    ]}));
    assert_eq!(r["calls"].as_array().unwrap().len(), 3);
    assert!(fails(&c, "batch", json!({"calls": [{"tool": "get_project", "args": {}}]})).contains("not an edit tool"));

    // nest the two talking clips
    let r = call(&c, "nest", json!({"items": [s(f.clip2.0)], "name": "Talk 2 Nest"}));
    let new_seq: SequenceId = r["new_sequence"].as_str().unwrap().parse().unwrap();
    let p = f.host.snapshot();
    let ns = p.sequence(new_seq).unwrap();
    assert_eq!(ns.items().count(), 2);
    assert_eq!(ns.duration(), Time::from_secs(12.0));
    let parent = p.sequence(f.seq).unwrap();
    let nested: Vec<&Item> = parent.items().filter(|i| matches!(i.kind, ItemKind::Nested { .. })).collect();
    assert_eq!(nested.len(), 2, "video and audio nested items");
    assert_eq!(nested[0].start, Time::from_secs(20.0));
    assert_eq!(nested[0].link, nested[1].link);

    // look returns real PNG frames at the requested width
    let reply: Reply = tools::call(&c, "look", json!({"times": [1.0, 25.0], "width": 320})).unwrap();
    let imgs: Vec<&Vec<u8>> = reply.blocks.iter().filter_map(|b| if let Block::Image { data, .. } = b { Some(data) } else { None }).collect();
    assert_eq!(imgs.len(), 2);
    assert_eq!(&imgs[0][1..4], b"PNG");
    assert_eq!(u32::from_be_bytes(imgs[0][16..20].try_into().unwrap()), 320);
    assert_eq!(u32::from_be_bytes(imgs[0][20..24].try_into().unwrap()), 320, "1:1 canvas after the batch");
    let out = std::path::Path::new(r"F:\Space\Razor\TestMedia\ai");
    // A Windows path: elsewhere it would land in the crate folder as a relative path.
    if cfg!(windows) && std::fs::create_dir_all(out).is_ok() {
        let _ = std::fs::write(out.join("Look Test 1.png"), imgs[0]);
    }
    assert!(fails(&c, "look", json!({"times": [1.0], "width": 2000})).contains("768"));
    assert!(fails(&c, "look", json!({"times": []})).contains("1 to 8"));

    // Stop: a closed gate refuses edits but reads still work
    let gate = EditGate::default();
    let stopped = Ctx::new(f.host.clone(), gate.clone());
    gate.close();
    assert!(fails(&stopped, "split", json!({"at": 1.0})).contains("stopped"));
    call(&stopped, "get_project", json!({}));
    gate.open();
    call(&stopped, "split", json!({"at": 1.0}));

    // loudness and beats
    let l = call(&c, "loudness", json!({"media": s(f.song)}));
    assert_eq!(l["integrated_lufs"], -9.5);
    assert!(l["short_term"].as_array().unwrap().len() <= 120);
    let b = call(&c, "find_beats", json!({"media": s(f.song), "start": 0.0, "end": 2.0}));
    assert_eq!(b["beats"], json!([0.25, 0.75, 1.25, 1.75]));
    assert_eq!(b["bpm"], 120.0);
}

#[test]
fn summaries_read_well() {
    assert_eq!(tools::summarize_call("mcp__razor__ripple_delete", &json!({"ranges": [[1.0, 2.0], [5.0, 5.5]]})), "ripple delete 2 ranges (1.50s)");
    assert_eq!(tools::summarize_call("look", &json!({"times": [1.0, 2.5]})), "look at 1.00s, 2.50s");
    assert_eq!(tools::summarize_call("trim", &json!({"item": "c4", "edge": "tail", "to": 3.0})), "trim c4 tail to 3.00s");
    assert_eq!(tools::summarize_call("batch", &json!({"calls": [{"tool": "split"}, {"tool": "delete"}]})), "batch: split, delete");
}

#[test]
fn track_folders_and_groups() {
    let f = fixture("track-folders");
    let c = ctx(&f);
    let r = call(&c, "track_folder", json!({"action": "create", "name": "Dialogue", "tracks": ["A1", "A2"]}));
    let id = r["folder"].as_str().unwrap().to_string();
    let p = f.host.snapshot();
    let s = p.sequence(f.seq).unwrap();
    assert_eq!(s.track_folders.len(), 1);
    assert_eq!(s.track_folders[0].tracks.len(), 2);
    call(&c, "track_folder", json!({"action": "collapse", "folder": "Dialogue"}));
    call(&c, "track_folder", json!({"action": "mute", "folder": id}));
    let p = f.host.snapshot();
    let s = p.sequence(f.seq).unwrap();
    assert!(s.track_folders[0].collapsed);
    assert!(s.audio_tracks[0].muted || s.track_folders[0].muted);
    call(&c, "track_folder", json!({"action": "rename", "folder": "Dialogue", "name": "Voices"}));
    let g = call(&c, "track_folder", json!({"action": "create", "kind": "group", "tracks": ["V1"]}));
    let l = call(&c, "get_project", json!({}));
    let names: Vec<&str> = l["track_folders"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Voices", "Group"]);
    assert_eq!(l["track_folders"][1]["kind"], "group");
    call(&c, "track_folder", json!({"action": "delete", "folder": g["folder"]}));
    assert!(fails(&c, "track_folder", json!({"action": "rename", "folder": "Nope", "name": "x"})).contains("no track folder"));
}


#[test]
fn review_cut_lists_shots_pacing_beats_speech_and_a_contact_sheet() {
    let f = fixture("review");
    let c = ctx(&f);
    // The song under everything on A2, and a 1 s cutaway on V2 at 4.25 (a beat: 0.25 + 0.5 n).
    call(&c, "add_clip", json!({"media": s(f.song), "at": 0.0, "source_end": 32.0, "audio_track": "A2", "video": false}));
    call(&c, "add_clip", json!({"media": s(f.talk2), "at": 4.25, "source_start": 6.0, "source_end": 7.0, "video_track": "V2", "audio": false}));
    let reply: Reply = tools::call(&c, "review_cut", json!({"frames": 3, "width": 160})).unwrap();
    let r: J = match &reply.blocks[0] {
        Block::Text(t) => serde_json::from_str(t).unwrap(),
        _ => panic!("first block is the summary"),
    };
    // Talk 1 0-4.25, cutaway 4.25-5.25, Talk 1 5.25-20, Talk 2 20-32.
    let shots = r["shot_list"].as_array().unwrap();
    let got: Vec<(f64, f64, &str)> = shots.iter().map(|x| (x["start"].as_f64().unwrap(), x["end"].as_f64().unwrap(), x["track"].as_str().unwrap())).collect();
    // Times snap to 30 fps frames (4.25 lands on 4.267), still within the beat tolerance.
    let want = [(0.0, 4.25, "V1"), (4.25, 5.25, "V2"), (5.25, 20.0, "V1"), (20.0, 32.0, "V1")];
    assert_eq!(got.len(), want.len(), "{got:?}");
    for (g, w) in got.iter().zip(want) {
        assert!(close(g.0, w.0) && close(g.1, w.1) && g.2 == w.2, "{got:?}");
    }
    assert_eq!(r["pacing"]["shots"], 4);
    assert_eq!(r["pacing"]["cuts"], 3);
    assert!(close(r["pacing"]["longest_holds"][0]["len"].as_f64().unwrap(), 14.75));
    // Cuts at 4.25 and 5.25 are on the 120 bpm grid, 20.0 is a quarter beat off.
    assert_eq!(r["music"]["cuts_in_music"], 3);
    assert_eq!(r["music"]["cuts_on_beat"], 2);
    assert!(close(r["music"]["off_beat_cuts"][0].as_f64().unwrap(), 20.0));
    // Speech from both transcripts; the first word at 0.5.
    assert!(close(r["speech"]["first_words_at"].as_f64().unwrap(), 0.5));
    let share = r["speech"]["share"].as_f64().unwrap();
    assert!(share > 0.4 && share < 0.9, "share {share}");
    // Three frames picked evenly (first, middle, last shot), each with a label.
    let images = reply.blocks.iter().filter(|b| matches!(b, Block::Image { .. })).count();
    assert_eq!(images, 3);
    assert!(reply.text_content().contains("shot 1 at 0.00s"));
    assert!(reply.text_content().contains("shot 4 at 20.00s"));
    // A window and numbers only.
    let w = call(&c, "review_cut", json!({"start": 19.0, "end": 25.0, "frames": 0}));
    assert_eq!(w["pacing"]["shots"], 2);
    assert!(fails(&c, "review_cut", json!({"frames": 40})).contains("0 to 24"));
    assert_eq!(tools::summarize_call("review_cut", &json!({})), "review the cut");
    // Talk 1 first and last: flagged as a hook that spends the ending.
    call(&c, "add_clip", json!({"media": s(f.talk1), "at": 32.0, "source_start": 1.0, "source_end": 3.0, "audio": false}));
    let r = call(&c, "review_cut", json!({"frames": 0}));
    assert!(r["warnings"][0].as_str().unwrap().contains("same clip"), "{r}");
}
