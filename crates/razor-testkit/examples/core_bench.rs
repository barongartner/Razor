//! razor-core speed on the 60 minute, 3000 item demo: the frame graph, audio graph, every
//! common edit inside a History transaction, undo and redo, validate and JSON save/load.
//!
//! ```text
//! cargo run --release -p razor-testkit --example core_bench
//! ```
//!
//! Prints p50/p95 per measurement (microseconds), checks Plan.md's model targets, and writes a
//! JSON report (see `bench::default_dir`). `--quick` takes fewer samples.

use razor_core::ops::{Edge, PlaceMode, TrimMode};
use razor_core::*;
use razor_testkit::bench::{Metric, Report, Stats, Target};
use razor_testkit::demo::{DemoKind, demo};
use std::hint::black_box;
use std::time::{Duration, Instant};

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn us(name: &str, d: &[Duration]) -> Stats {
    // Report in microseconds: the hot paths are far below a millisecond.
    Stats::from_ms(name, d.iter().map(|d| d.as_secs_f64() * 1e6).collect())
}

fn print(s: &Stats, unit: &str) {
    println!("{:<34} n={:<6} p50 {:>10.2} {unit}  p95 {:>10.2} {unit}  max {:>10.2} {unit}", s.name, s.n, s.median, s.p95, s.max);
}

type Edit = fn(&mut Project, SequenceId, &mut Lcg) -> Result<(), EditError>;

fn random_item(p: &Project, seq: SequenceId, track: usize, video: bool, rng: &mut Lcg) -> ItemId {
    let s = p.sequence(seq).unwrap();
    let t = if video { &s.video_tracks[track] } else { &s.audio_tracks[track] };
    t.items[rng.below(t.items.len() as u64) as usize].id
}

fn random_time(p: &Project, seq: SequenceId, rng: &mut Lcg) -> Time {
    let d = p.sequence(seq).unwrap().duration();
    Time((rng.next() as i64 * 7919) % d.0.max(1)).floor_frame(Rate::FPS_30)
}

fn edits() -> Vec<(&'static str, Edit)> {
    vec![
        ("split (all tracks)", |p, s, r| {
            let t = random_time(p, s, r);
            p.split_at(s, &[], t).map(|_| ())
        }),
        ("trim tail (normal)", |p, s, r| {
            let id = random_item(p, s, 0, true, r);
            p.trim(s, id, Edge::Tail, Time::from_frames(-3, Rate::FPS_30), TrimMode::Normal).map(|_| ())
        }),
        ("trim tail (ripple)", |p, s, r| {
            let id = random_item(p, s, 0, true, r);
            p.trim(s, id, Edge::Tail, Time::from_frames(-3, Rate::FPS_30), TrimMode::Ripple).map(|_| ())
        }),
        ("ripple delete (linked)", |p, s, r| {
            let id = random_item(p, s, 0, true, r);
            let ids = p.expand_linked(s, &[id]);
            p.remove_items(s, &ids, true)
        }),
        ("move title 10 frames", |p, s, r| {
            let id = random_item(p, s, 2, true, r);
            p.move_items(s, &[id], Time::from_frames(10, Rate::FPS_30), 0, PlaceMode::Overwrite)
        }),
        ("insert (duplicate, ripple)", |p, s, r| {
            let id = random_item(p, s, 0, true, r);
            let at = random_time(p, s, r);
            p.duplicate_items(s, &[id], at, PlaceMode::Insert).map(|_| ())
        }),
        ("add effect", |p, s, r| {
            let id = random_item(p, s, 0, true, r);
            p.add_effect(s, id, "razor.blur.gaussian", None).map(|_| ())
        }),
        ("set keyframe", |p, s, r| {
            let id = random_item(p, s, 0, true, r);
            let it = p.sequence(s).unwrap().item(id).unwrap();
            let fx = it.effect("razor.transform").unwrap().id;
            let at = Time(it.duration.0 / 2);
            p.set_keyframe(s, id, fx, "position", at, Value::Vec2([0.3, 0.6]), Interp::Linear)
        }),
    ]
}

fn main() {
    let quick = std::env::args().any(|a| a == "--quick");
    let n_frames = if quick { 2000 } else { 20000 };
    let n_edits = if quick { 40 } else { 200 };
    // Timing each op alone needs a copy of the project per sample, which churns the heap and
    // slows everything after it; `--no-op-alone` leaves it out.
    let op_alone = !std::env::args().any(|a| a == "--no-op-alone");

    let d = demo(DemoKind::Long);
    let seq = d.sequence;
    let base = d.project;
    println!("long demo: {} items, {} bytes of JSON", base.sequence(seq).unwrap().items().count(), base.to_json().len());
    let mut report = Report::new("razor-core");
    let mut rng = Lcg(0xC0FFEE);
    let len = base.sequence(seq).unwrap().duration();

    // Frame graph at random times.
    let mut samples = Vec::with_capacity(n_frames);
    for _ in 0..n_frames {
        let t = Time((rng.next() as i64 * 104729) % len.0);
        let s = Instant::now();
        black_box(resolve_frame(black_box(&base), seq, t));
        samples.push(s.elapsed());
    }
    let st = us("resolve_frame", &samples);
    print(&st, "us");
    report.add(st);

    // The same, reusing one graph between frames (what playback does).
    let mut out = FrameGraph::empty();
    let mut samples = Vec::with_capacity(n_frames);
    for _ in 0..n_frames {
        let t = Time((rng.next() as i64 * 104729) % len.0);
        let s = Instant::now();
        black_box(resolve_frame_into(black_box(&base), seq, t, &mut out));
        samples.push(s.elapsed());
    }
    let st = us("resolve_frame_into (reused)", &samples);
    print(&st, "us");
    report.add(st);

    // Playback: consecutive frames, reused graph.
    let mut samples = Vec::with_capacity(n_frames);
    let start = Time((rng.next() as i64 * 104729) % len.0);
    for i in 0..n_frames as i64 {
        let t = Time((start.0 + i * Rate::FPS_30.frame_duration().0) % len.0);
        let s = Instant::now();
        black_box(resolve_frame_into(black_box(&base), seq, t, &mut out));
        samples.push(s.elapsed());
    }
    let st = us("resolve_frame_into (playback)", &samples);
    print(&st, "us");
    report.add(st);

    // Audio graph for a 100 ms block at random times.
    let mut samples = Vec::with_capacity(n_frames);
    for _ in 0..n_frames {
        let t = Time((rng.next() as i64 * 104729) % len.0);
        let r = TimeRange::at(t, Time::from_millis(100));
        let s = Instant::now();
        black_box(resolve_audio(black_box(&base), seq, r));
        samples.push(s.elapsed());
    }
    let st = us("resolve_audio (100 ms)", &samples);
    print(&st, "us");
    report.add(st);

    // Edits: apply inside History (begin, op, commit), then undo, redo, undo back to base.
    let mut p = base.clone();
    let mut h = History::default();
    let mut list = edits();
    if std::env::args().any(|a| a == "--reverse") {
        list.reverse();
    }
    for (name, f) in list {
        let (mut op_only, mut commit, mut undo, mut redo) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut r = Lcg(0xBEEF ^ name.len() as u64);
        for _ in 0..n_edits {
            // The op alone, on a scratch copy (copy not timed).
            let mut ok = true;
            if op_alone {
                let mut scratch = p.clone();
                let mut r2 = Lcg(r.0);
                let s = Instant::now();
                ok = f(&mut scratch, seq, &mut r2).is_ok();
                op_only.push(s.elapsed());
            }
            let s = Instant::now();
            let res = h.apply(name, &mut p, |p| f(p, seq, &mut r));
            commit.push(s.elapsed());
            assert!(!op_alone || res.is_ok() == ok, "{name}");
            if res.is_err() {
                continue;
            }
            let s = Instant::now();
            assert!(h.undo(&mut p));
            undo.push(s.elapsed());
            let s = Instant::now();
            assert!(h.redo(&mut p));
            redo.push(s.elapsed());
            h.undo(&mut p);
        }
        for (k, v) in [("op", op_only), ("op+commit", commit), ("undo", undo), ("redo", redo)] {
            if v.is_empty() {
                continue;
            }
            let st = us(&format!("{name}: {k}"), &v);
            print(&st, "us");
            report.add(st);
        }
    }
    assert!(p.validate().is_ok());

    // Validate, save and load.
    let mut v = Vec::new();
    for _ in 0..(n_edits / 4).max(10) {
        let s = Instant::now();
        black_box(base.validate()).unwrap();
        v.push(s.elapsed());
    }
    let st = us("validate", &v);
    print(&st, "us");
    report.add(st);

    let dir = std::env::temp_dir().join("razor-core-bench");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("long.razorproj");
    let (mut ser, mut save, mut load, mut parse) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..(n_edits / 8).max(10) {
        let s = Instant::now();
        let j = black_box(base.to_json());
        ser.push(s.elapsed());
        let s = Instant::now();
        black_box(Project::from_json(&j).unwrap());
        parse.push(s.elapsed());
        let s = Instant::now();
        base.save(&path).unwrap();
        save.push(s.elapsed());
        let s = Instant::now();
        black_box(Project::load(&path).unwrap());
        load.push(s.elapsed());
    }
    let _ = std::fs::remove_dir_all(&dir);
    for (k, v) in [("to_json", ser), ("from_json", parse), ("save (file)", save), ("load (file)", load)] {
        let st = us(k, &v);
        print(&st, "us");
        report.add(st);
    }
    // Plan.md's model targets, p95 in microseconds.
    let mut targets = vec![("resolve_frame".to_string(), 20.0), ("save (file)".to_string(), 50_000.0)];
    for (name, _) in edits() {
        targets.push((format!("{name}: op+commit"), 2000.0));
        targets.push((format!("{name}: undo"), 2000.0));
        targets.push((format!("{name}: redo"), 2000.0));
    }
    for (name, limit) in targets {
        let mut t = Target::new(name, Metric::P95, limit);
        t.unit = "us".into();
        report.expect(t);
    }
    println!();
    for c in &report.checks {
        let v = c.value.map(|v| format!("{v:.2}")).unwrap_or_else(|| "missing".into());
        println!("{} {:<34} p95 {v:>10} <= {} {}", if c.passed { "PASS" } else { "FAIL" }, c.target.name, c.target.limit, c.target.unit);
    }
    if let Err(e) = report.write_default() {
        eprintln!("report not written: {e}");
    }
}
