//! The fast paths give the same answers as the slow ones. Random edits build up random
//! projects (cuts, trims, moves, ripples, transitions, titles, nests, multicam, captions,
//! keyframes, hidden tracks, disabled items) and after every edit:
//! - binary-search lookups (`item_starting_at`, `item_ending_at`, `transition_span`,
//!   `transition_at`, `cue_at`) agree with plain scans at item edges, transition edges and
//!   random times
//! - `resolve_frame_into` into one graph reused across steps and times equals `resolve_frame`
//! - `History` (patch based) leaves the project exactly where the old whole-project snapshot
//!   history would, through commits, no-op commits, nested failing calls, aborts, undo, redo,
//!   undo past the limit and edits made outside any transaction

use razor_core::ops::*;
use razor_core::*;

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn pick<T: Copy>(&mut self, v: &[T]) -> Option<T> {
        (!v.is_empty()).then(|| v[self.below(v.len() as u64) as usize])
    }
}

fn f(n: i64) -> Time {
    Time::from_frames(n, Rate::FPS_30)
}

fn info(len: Time, video: bool, audio: u32) -> MediaInfo {
    MediaInfo {
        kind: if video { MediaKind::Video } else { MediaKind::Audio },
        duration: len,
        video: video.then(|| VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, ..Default::default() }),
        audio: (0..audio).map(|i| AudioInfo { stream_index: i + 1, sample_rate: 48_000, channels: 2, codec: "aac".into() }).collect(),
        container: "mp4".into(),
        creation_time: None,
        timecode: None,
        file_size: 1,
    }
}

struct World {
    seq: SequenceId,
    media: Vec<MediaId>,
    multicam: MulticamId,
}

fn setup() -> (Project, World) {
    let mut p = Project::new("equiv");
    let seq = p.active_sequence.unwrap();
    let cam = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\cam.mov", info(Time::from_secs(40.0), true, 1), None).unwrap();
    let cam2 = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\cam2.mp4", info(Time::from_secs(25.0), true, 2), None).unwrap();
    let music = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\music.mp3", info(Time::from_secs(90.0), false, 1), None).unwrap();
    let logo = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\logo.png", info(Time::MAX, true, 0), None).unwrap();
    p.add_track(seq, TrackKind::Video, None).unwrap();
    let mc = p.create_multicam("Game", vec![(cam, Time::ZERO), (cam2, Time::from_secs(3.0))]).unwrap();
    let ct = p.add_caption_track(seq, "Auto", "en").unwrap();
    for i in 0..40 {
        p.add_cue(seq, ct, f(i * 30), f(i * 30 + 20), &format!("line {i}")).unwrap();
    }
    let c = &mut p.sequence_mut(seq).unwrap().captions[0];
    c.burn_in = true;
    c.enabled = true;
    for (i, q) in c.cues.iter_mut().enumerate() {
        q.words = (0..(i % 4)).map(|k| Word { start: q.start + f(k as i64 * 4), end: q.start + f(k as i64 * 4 + 3), text: format!("w{k}") }).collect();
    }
    (p, World { seq, media: vec![cam, cam2, music, logo], multicam: mc })
}

fn items(p: &Project, seq: SequenceId) -> Vec<ItemId> {
    p.sequence(seq).map(|s| s.items().map(|i| i.id).collect()).unwrap_or_default()
}

fn tracks(p: &Project, seq: SequenceId) -> (Vec<TrackId>, Vec<TrackId>) {
    let s = p.sequence(seq).unwrap();
    (s.video_tracks.iter().map(|t| t.id).collect(), s.audio_tracks.iter().map(|t| t.id).collect())
}

/// One random edit. Errors are fine (the op refused).
fn random_op(p: &mut Project, w: &World, r: &mut Lcg) -> EditResult<()> {
    let seq = w.seq;
    let (v, a) = tracks(p, seq);
    let all: Vec<TrackId> = v.iter().chain(a.iter()).copied().collect();
    let ids = items(p, seq);
    let any = |r: &mut Lcg| r.pick(&ids).ok_or(EditError::Invalid("empty".into()));
    let mode = |r: &mut Lcg| if r.chance(50) { PlaceMode::Insert } else { PlaceMode::Overwrite };
    let t = |r: &mut Lcg| f(r.range(0, 1200));
    let kinds = if r.chance(30) { 23 } else { 22 };
    match r.below(kinds) {
        0 | 1 | 2 => {
            let m = r.pick(&w.media).unwrap();
            let s = f(r.range(0, 600));
            let range = TimeRange::new(s, s + f(r.range(5, 240)));
            let vt = r.pick(&v).filter(|_| r.chance(80));
            let at_ = r.pick(&a).filter(|_| r.chance(80));
            let at = t(r);
            let md = mode(r);
            p.add_clip(seq, m, Some(range), at, vt, at_, md).map(|_| ())
        }
        3 => {
            let at = t(r);
            p.split_at(seq, &[], at).map(|_| ())
        }
        4 => {
            let id = any(r)?;
            let edge = if r.chance(50) { Edge::Head } else { Edge::Tail };
            let m = [TrimMode::Normal, TrimMode::Ripple, TrimMode::Roll][r.below(3) as usize];
            p.trim(seq, id, edge, f(r.range(-90, 90)), m).map(|_| ())
        }
        5 => {
            let id = any(r)?;
            // Linked partners go along: moving one half of a linked pair onto its partner's
            // track can break the one-item-per-track link rule (a move_items issue of its own).
            let sel = p.expand_linked(seq, &[id]);
            let td = [-1, 0, 0, 1][r.below(4) as usize];
            p.move_items(seq, &sel, f(r.range(-150, 150)), td, mode(r))
        }
        6 => {
            let id = any(r)?;
            let sel = p.expand_linked(seq, &[id]);
            p.remove_items(seq, &sel, r.chance(60))
        }
        7 => {
            let s = t(r);
            p.ripple_delete_range(seq, TimeRange::new(s, s + f(r.range(1, 120))), &[])
        }
        8 => {
            let at = t(r);
            p.insert_gap(seq, at, f(r.range(1, 90)), &[])
        }
        9 | 10 => {
            let id = any(r)?;
            let s = p.sequence(seq).unwrap();
            let it = s.item(id).unwrap();
            let tr = s.track_of(id).unwrap();
            let at = if r.chance(50) { it.start } else { it.end() };
            let kind = if tr.kind == TrackKind::Video { "razor.transition.cross_dissolve" } else { "razor.transition.audio_crossfade" };
            let align = [TransitionAlign::Center, TransitionAlign::StartAtCut, TransitionAlign::EndAtCut][r.below(3) as usize];
            let tid = tr.id;
            p.add_transition(seq, tid, at, kind, f(r.range(1, 30)), align).map(|_| ())
        }
        11 => {
            let tr = r.pick(&v).unwrap();
            let s = t(r);
            match r.below(3) {
                0 => p.add_text(seq, tr, s, f(r.range(5, 120)), if r.chance(50) { "Hello" } else { "World" }).map(|_| ()),
                1 => p.add_color_matte(seq, tr, s, f(r.range(5, 120)), Rgba::rgb(0.2, 0.4, 0.9)).map(|_| ()),
                _ => p
                    .add_shape(seq, tr, s, f(r.range(5, 120)), Shape { kind: ShapeKind::Ellipse, rect: [0.1, 0.1, 0.3, 0.3], fill: Some(Rgba::WHITE), stroke: None })
                    .map(|_| ()),
            }
        }
        12 => {
            let id = any(r)?;
            let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
            let Some(fx) = it.effects.first() else { return Err(EditError::Invalid("no effects".into())) };
            let name = fx.params.keys().next().cloned().unwrap_or_default();
            let v = fx.params.get(&name).map(|p| p.value.clone()).unwrap_or(Value::Float(0.0));
            let v = match v {
                Value::Float(x) => Value::Float(x + r.range(1, 9) as f64),
                Value::Vec2([x, y]) => Value::Vec2([x + 0.1, y - 0.1]),
                other => other,
            };
            let at = Time(it.duration.0 * r.range(0, 4) / 4);
            p.set_keyframe(seq, id, fx.id, &name, at, v, Interp::Linear)
        }
        13 => {
            let id = any(r)?;
            let kind = ["razor.blur.gaussian", "razor.stylize.glow"][r.below(2) as usize];
            p.add_effect(seq, id, kind, None).map(|_| ())
        }
        14 => {
            let id = any(r)?;
            let on = r.chance(40);
            p.set_items_enabled(seq, &[id], on)
        }
        15 => {
            let tr = r.pick(&all).unwrap();
            let (hide, lock) = (r.chance(20), r.chance(10));
            p.update_track(seq, tr, |t| {
                t.hidden = hide;
                t.locked = lock;
            })
        }
        16 => {
            let mut sel = Vec::new();
            for _ in 0..r.range(1, 3) {
                sel.push(any(r)?);
            }
            p.nest_items(seq, &sel, "Nest").map(|_| ())
        }
        17 => {
            let vt = r.pick(&v);
            let s = f(r.range(0, 500));
            let range = TimeRange::new(s, s + f(r.range(10, 300)));
            let at = t(r);
            let md = mode(r);
            p.add_multicam_clip(seq, w.multicam, Some(range), at, vt, None, r.below(2) as u32, None, md).map(|_| ())
        }
        18 => {
            let id = any(r)?;
            let rate = [0.5, 1.0, 2.0][r.below(3) as usize];
            p.set_speed(seq, id, rate, r.chance(30), r.chance(50))
        }
        19 => {
            let id = any(r)?;
            p.rename_item(seq, id, &format!("clip {}", r.below(1000)))
        }
        20 => {
            let s = p.sequence(seq).unwrap();
            let Some(c) = s.captions.first() else { return Err(EditError::Invalid("no captions".into())) };
            let (ct, cues): (CaptionTrackId, Vec<CueId>) = (c.id, c.cues.iter().map(|q| q.id).collect());
            let q = r.pick(&cues).ok_or(EditError::Invalid("no cues".into()))?;
            p.shift_cues(seq, ct, &[q], f(r.range(-30, 30))).map(|_| ())
        }
        21 => {
            let at = t(r);
            p.add_marker(seq, at, "m", MarkerKind::Standard, Label::None).map(|_| ())
        }
        // Tracks come and go (rarely, so timelines still fill up).
        _ => {
            if r.chance(50) {
                let kind = if r.chance(50) { TrackKind::Video } else { TrackKind::Audio };
                let n = if kind == TrackKind::Video { v.len() } else { a.len() };
                p.add_track(seq, kind, Some(r.below(n as u64 + 1) as usize)).map(|_| ())
            } else if all.len() > 3 {
                let tr = r.pick(&all).unwrap();
                p.remove_track(seq, tr)
            } else {
                Ok(())
            }
        }
    }
}

// ---- Lookups and frame graphs ---------------------------------------------------------

fn check_lookups(p: &Project, seq: SequenceId, r: &mut Lcg, ctx: &str) {
    let s = p.sequence(seq).unwrap();
    for track in s.tracks() {
        let mut times: Vec<Time> = Vec::new();
        for it in &track.items {
            for e in [it.start, it.end()] {
                times.extend([e - Time(1), e, e + Time(1)]);
            }
        }
        for x in &track.transitions {
            let rr = track.transition_range(x);
            assert_eq!(transition_span(track, x), rr, "{ctx}: transition_span");
            times.extend([rr.start - Time(1), rr.start, rr.end - Time(1), rr.end, x.at]);
        }
        for _ in 0..20 {
            times.push(f(r.range(-10, 1500)));
        }
        for &at in &times {
            assert_eq!(
                item_starting_at(track, at).map(|i| i.id),
                track.items.iter().find(|i| i.start == at).map(|i| i.id),
                "{ctx}: item_starting_at {at:?}"
            );
            assert_eq!(
                item_ending_at(track, at).map(|i| i.id),
                track.items.iter().find(|i| i.end() == at).map(|i| i.id),
                "{ctx}: item_ending_at {at:?}"
            );
            let slow = track.transitions.iter().find(|x| track.transition_range(x).contains(at)).map(|x| (x.id, track.transition_range(x)));
            assert_eq!(transition_at(track, at).map(|(x, rr)| (x.id, rr)), slow, "{ctx}: transition_at {at:?}");
        }
    }
    for c in &s.captions {
        let mut times: Vec<Time> = c.cues.iter().flat_map(|q| [q.start - Time(1), q.start, q.end - Time(1), q.end]).collect();
        times.push(f(r.range(0, 1500)));
        for at in times {
            assert_eq!(cue_at(c, at).map(|q| q.id), c.cues.iter().find(|q| at >= q.start && at < q.end).map(|q| q.id), "{ctx}: cue_at {at:?}");
        }
    }
}

fn check_frames(p: &Project, seq: SequenceId, r: &mut Lcg, out: &mut FrameGraph, seen: &mut [usize; 5], ctx: &str) {
    let s = p.sequence(seq).unwrap();
    let mut times: Vec<Time> = s.items().flat_map(|i| [i.start, i.end() - Time(1)]).collect();
    for t in s.tracks() {
        for x in &t.transitions {
            let rr = t.transition_range(x);
            times.extend([rr.start, x.at, rr.end - Time(1)]);
        }
    }
    for _ in 0..30 {
        times.push(f(r.range(0, 1500)));
    }
    // Visit in a random order so the reused graph goes from anything to anything.
    for i in (1..times.len()).rev() {
        times.swap(i, r.below(i as u64 + 1) as usize);
    }
    for t in times {
        let want = resolve_frame(p, seq, t).unwrap();
        assert!(resolve_frame_into(p, seq, t, out), "{ctx}: resolve_frame_into refused");
        if *out != want {
            panic!("{ctx}: resolve_frame_into differs at {t:?}\nwant {want:#?}\ngot {out:#?}");
        }
        seen[0] += out.layers.len();
        seen[1] += out.captions.len();
        for l in &out.layers {
            match l.source {
                LayerSource::Transition { .. } => seen[2] += 1,
                LayerSource::Title { .. } => seen[3] += 1,
                LayerSource::Nested { .. } => seen[4] += 1,
                _ => {}
            }
        }
    }
    assert!(!resolve_frame_into(p, SequenceId(u64::MAX), Time::ZERO, out));
}

#[test]
fn fast_lookups_and_reused_graphs_match() {
    let mut out = FrameGraph::empty();
    // Layers, captions, transitions, titles, nests drawn.
    let mut seen = [0usize; 5];
    for seed in [3u64, 11, 99, 4242, 77777, 123456] {
        let (mut p, w) = setup();
        let mut r = Lcg(seed);
        for step in 0..250 {
            if items(&p, w.seq).len() > 80 {
                let ids = items(&p, w.seq);
                let id = r.pick(&ids).unwrap();
                let sel = p.expand_linked(w.seq, &[id]);
                let _ = p.remove_items(w.seq, &sel, true);
            }
            let _ = random_op(&mut p, &w, &mut r);
            if let Err(e) = p.validate() {
                panic!("seed {seed} step {step}: invalid project: {e:?}");
            }
            let ctx = format!("seed {seed} step {step}");
            check_lookups(&p, w.seq, &mut r, &ctx);
            check_frames(&p, w.seq, &mut r, &mut out, &mut seen, &ctx);

        }
    }
    eprintln!("layers, captions, transitions, titles, nests drawn: {seen:?}");
    assert!(seen.iter().all(|k| *k > 50), "the frames missed whole kinds of layer: {seen:?}");
}

// ---- History against the whole-project snapshot history it replaced -------------------

/// The snapshot History razor-core had before patches, kept here as the reference.
struct RefHistory {
    undo: Vec<(String, Project)>,
    redo: Vec<(String, Project)>,
    pending: Option<(String, Project)>,
    depth: usize,
    limit: usize,
}

/// `IdCounter::bump_to` from outside the crate: hand out ids until the counter reaches `high`.
fn bump(p: &Project, high: u64) {
    while p.ids().peek() < high {
        let _: ItemId = p.alloc();
    }
}

impl RefHistory {
    fn new(limit: usize) -> RefHistory {
        RefHistory { undo: vec![], redo: vec![], pending: None, depth: 0, limit }
    }
    fn begin(&mut self, label: &str, p: &Project) {
        if self.depth == 0 {
            self.pending = Some((label.into(), p.clone()));
        }
        self.depth += 1;
    }
    fn commit(&mut self, p: &mut Project) -> bool {
        if self.depth == 0 {
            return false;
        }
        self.depth -= 1;
        if self.depth > 0 {
            return false;
        }
        let Some(e) = self.pending.take() else { return false };
        let mut cmp = e.1.clone();
        cmp.revision = p.revision;
        if cmp == *p {
            return false;
        }
        p.revision += 1;
        self.undo.push(e);
        if self.undo.len() > self.limit {
            self.undo.remove(0);
        }
        self.redo.clear();
        true
    }
    fn abort(&mut self, p: &mut Project) {
        if let Some(e) = self.pending.take() {
            let rev = p.revision + 1;
            let high = p.ids().peek();
            *p = e.1;
            p.revision = rev;
            bump(p, high);
        }
        self.depth = 0;
    }
    fn apply<T>(&mut self, label: &str, p: &mut Project, f: impl FnOnce(&mut Project) -> EditResult<T>) -> EditResult<T> {
        if self.depth > 0 {
            let before = p.clone();
            return match f(p) {
                Ok(v) => Ok(v),
                Err(e) => {
                    let high = p.ids().peek();
                    *p = before;
                    bump(p, high);
                    Err(e)
                }
            };
        }
        self.begin(label, p);
        match f(p) {
            Ok(v) => {
                self.commit(p);
                Ok(v)
            }
            Err(e) => {
                self.abort(p);
                Err(e)
            }
        }
    }
    fn undo(&mut self, p: &mut Project) -> bool {
        let Some((l, before)) = self.undo.pop() else { return false };
        let rev = p.revision + 1;
        let high = p.ids().peek();
        let now = std::mem::replace(p, before);
        p.revision = rev;
        bump(p, high);
        self.redo.push((l, now));
        true
    }
    fn redo(&mut self, p: &mut Project) -> bool {
        let Some((l, before)) = self.redo.pop() else { return false };
        let rev = p.revision + 1;
        let high = p.ids().peek();
        let now = std::mem::replace(p, before);
        p.revision = rev;
        bump(p, high);
        self.undo.push((l, now));
        true
    }
}

/// A change made straight to the project, the way caches and analysis results get written:
/// not an op and not inside a transaction.
fn outside_edit(p: &mut Project, seq: SequenceId, r: &mut Lcg) {
    match r.below(5) {
        0 => {
            if let Some(m) = p.media.first_mut() {
                m.notes = format!("note {}", r.below(100));
            }
        }
        1 => {
            let s = p.sequence_mut(seq).unwrap();
            let n = s.video_tracks.len();
            let t = &mut s.video_tracks[r.below(n as u64) as usize];
            if !t.items.is_empty() {
                let i = r.below(t.items.len() as u64) as usize;
                t.items[i].name = format!("renamed {}", r.below(100));
            }
        }
        2 => {
            let s = p.sequence_mut(seq).unwrap();
            if let Some(t) = s.audio_tracks.first_mut() {
                t.volume_db = -(r.below(12) as f32);
            }
        }
        3 => {
            // Deep inside an item: an effect parameter changed in place.
            let s = p.sequence_mut(seq).unwrap();
            if let Some(it) = s.video_tracks.iter_mut().flat_map(|t| t.items.iter_mut()).nth(r.below(20) as usize) {
                if let Some(param) = it.effects.first_mut().and_then(|e| e.params.values_mut().next()) {
                    if let Value::Float(x) = &mut param.value {
                        *x += 1.0;
                    }
                }
            }
        }
        _ => p.name = format!("project {}", r.below(100)),
    }
}

fn same_state(p: &Project, q: &Project) -> bool {
    p == q && p.revision == q.revision && p.ids().peek() == q.ids().peek()
}

#[test]
fn patch_history_matches_snapshot_history() {
    let mut counts = [0usize; 8];
    for (seed, limit) in [(5u64, 500usize), (17, 6), (23, 500), (808, 3), (1999, 40)] {
        let (mut p, w) = setup();
        let mut q = p.clone();
        let mut h = History::default();
        h.limit = limit;
        let mut g = RefHistory::new(limit);
        let mut r = Lcg(seed);
        let mut trace: Vec<u64> = Vec::new();
        for step in 0..400 {
            let ctx = format!("seed {seed} step {step}");
            if items(&p, w.seq).len() > 80 {
                // Trim the timeline back down, as an undoable edit in both.
                let ids = items(&p, w.seq);
                let sel = p.expand_linked(w.seq, &[r.pick(&ids).unwrap()]);
                let a = h.apply("trim down", &mut p, |p| p.remove_items(w.seq, &sel, true));
                let b = g.apply("trim down", &mut q, |q| q.remove_items(w.seq, &sel, true));
                assert_eq!(a, b, "{ctx}");
            }
            let action = r.below(100);
            let seed_op = r.next();
            trace.push(action);
            match action {
                // One edit, one undo step.
                0..=44 => {
                    counts[0] += 1;
                    let a = h.apply("edit", &mut p, |p| random_op(p, &w, &mut Lcg(seed_op)));
                    let b = g.apply("edit", &mut q, |q| random_op(q, &w, &mut Lcg(seed_op)));
                    assert_eq!(a, b, "{ctx}: edit result");
                }
                // An Ask AI message: several tool calls, some failing halfway, then commit or Stop.
                45..=54 => {
                    counts[1] += 1;
                    h.begin("ai", &p);
                    g.begin("ai", &q);
                    for k in 0..(seed_op % 5 + 1) {
                        let s2 = seed_op.wrapping_add(k);
                        let fail = s2 % 3 == 0;
                        let run = |x: &mut Project| -> EditResult<()> {
                            let mut rr = Lcg(s2);
                            let _ = random_op(x, &w, &mut rr);
                            if fail { Err(EditError::Invalid("tool failed".into())) } else { random_op(x, &w, &mut rr) }
                        };
                        let a = h.apply("tool", &mut p, run);
                        let b = g.apply("tool", &mut q, run);
                        assert_eq!(a, b, "{ctx}: tool call {k}");
                        assert!(same_state(&p, &q), "{ctx}: after tool call {k}");
                    }
                    if seed_op % 4 == 0 {
                        counts[2] += 1;
                        h.abort(&mut p);
                        g.abort(&mut q);
                    } else {
                        assert_eq!(h.commit(&mut p), g.commit(&mut q), "{ctx}: ai commit");
                    }
                }
                // Ops called directly inside begin/commit (the public begin path).
                55..=59 => {
                    counts[3] += 1;
                    h.begin("direct", &p);
                    g.begin("direct", &q);
                    let _ = random_op(&mut p, &w, &mut Lcg(seed_op));
                    let _ = random_op(&mut q, &w, &mut Lcg(seed_op));
                    assert_eq!(h.commit(&mut p), g.commit(&mut q), "{ctx}: direct commit");
                }
                // A transaction that changes nothing.
                60..=62 => {
                    h.begin("nothing", &p);
                    g.begin("nothing", &q);
                    assert_eq!(h.commit(&mut p), g.commit(&mut q), "{ctx}: empty commit");
                }
                63..=79 => {
                    counts[4] += 1;
                    assert_eq!(h.undo(&mut p), g.undo(&mut q), "{ctx}: undo");
                }
                80..=91 => {
                    counts[5] += 1;
                    assert_eq!(h.redo(&mut p), g.redo(&mut q), "{ctx}: redo");
                }
                // Outside History, then carry on.
                _ => {
                    counts[6] += 1;
                    outside_edit(&mut p, w.seq, &mut Lcg(seed_op));
                    outside_edit(&mut q, w.seq, &mut Lcg(seed_op));
                }
            }
            if !same_state(&p, &q) {
                let (a, b) = (p.to_json(), q.to_json());
                let diff = a.lines().zip(b.lines()).enumerate().find(|(_, (x, y))| x != y);
                panic!(
                    "{ctx} (last actions {:?}): History diverged from the snapshot history (revision {} vs {}, ids {} vs {}); first difference: {diff:?}",
                    &trace[trace.len().saturating_sub(6)..],
                    p.revision,
                    q.revision,
                    p.ids().peek(),
                    q.ids().peek()
                );
            }
            assert_eq!((h.can_undo(), h.can_redo()), (!g.undo.is_empty(), !g.redo.is_empty()), "{ctx}: can undo/redo");
            assert_eq!(h.undo_label(), g.undo.last().map(|e| e.0.as_str()), "{ctx}: undo label");
            assert_eq!(h.redo_label(), g.redo.last().map(|e| e.0.as_str()), "{ctx}: redo label");
            counts[7] = counts[7].max(g.undo.len());
        }
        // Walk the whole stack back and forth.
        while g.undo(&mut q) {
            assert!(h.undo(&mut p));
            assert!(same_state(&p, &q), "seed {seed}: unwinding undo");
        }
        assert!(!h.undo(&mut p));
        while g.redo(&mut q) {
            assert!(h.redo(&mut p));
            assert!(same_state(&p, &q), "seed {seed}: replaying redo");
        }
        assert!(!h.redo(&mut p));
    }
    eprintln!("edits, ai messages, stops, direct, undos, redos, outside edits, deepest stack: {counts:?}");
    assert!(counts.iter().all(|c| *c > 10), "some kind of step barely ran: {counts:?}");
}

#[test]
fn streamed_save_writes_what_to_json_returns() {
    let (mut p, w) = setup();
    let mut r = Lcg(31);
    for _ in 0..120 {
        let _ = random_op(&mut p, &w, &mut r);
    }
    let dir = std::env::temp_dir().join(format!("razor-perf-equiv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.razorproj");
    p.save(&path).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(saved == p.to_json(), "save and to_json disagree");
    assert!(Project::from_json(&saved).unwrap() == p);
}
