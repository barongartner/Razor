//! Crash recovery journal on a real folder: edits recorded after each commit come back after a
//! "crash" (the journal dropped without a save), a record cut off mid-write or damaged is
//! ignored with everything after it, and a crash between saving and starting a new journal
//! offers nothing to recover.

mod common;

use common::*;
use razor_core::*;

/// A session: a project with History, a journal recording every commit.
struct Session {
    p: Project,
    h: History,
    j: Journal,
    /// The project after each record, so a test can say what a cut should recover to.
    states: Vec<Project>,
}

impl Session {
    fn new(dir: &std::path::Path) -> Session {
        let p = rich();
        let j = Journal::start_with(dir.join("Reel.razorproj.journal"), &p, false).unwrap();
        Session { states: vec![p.clone()], p, h: History::default(), j }
    }
    fn edit(&mut self, label: &str, f: impl FnOnce(&mut Project) -> EditResult<()>) {
        if self.h.apply(label, &mut self.p, f).is_ok() && self.j.record(&self.p, label).unwrap() {
            self.states.push(self.p.clone());
        }
    }
    fn undo(&mut self) {
        if self.h.undo(&mut self.p) && self.j.record(&self.p, "Undo").unwrap() {
            self.states.push(self.p.clone());
        }
    }
}

fn some_edits(s: &mut Session, n: usize, seed: u64) {
    let mut r = Lcg(seed);
    let seq = s.p.active_sequence.unwrap();
    for i in 0..n {
        let items: Vec<ItemId> = s.p.sequence(seq).unwrap().items().map(|i| i.id).collect();
        let pick = items[r.below(items.len() as u64) as usize];
        match r.below(6) {
            0 => s.edit("Split", |p| p.split_at(seq, &[], f(10 + r.below(400) as i64)).map(|_| ())),
            1 => s.edit("Delete", |p| p.remove_items(seq, &[pick], r.chance(50))),
            2 => s.edit("Title", |p| {
                let v1 = p.sequence(seq).unwrap().video_tracks[2].id;
                p.add_text(seq, v1, f(600 + i as i64 * 40), f(20), &format!("Title {i}")).map(|_| ())
            }),
            3 => s.edit("Marker", |p| p.add_marker(seq, f(r.below(500) as i64), &format!("m{i}"), MarkerKind::Standard, Label::Blue).map(|_| ())),
            4 => s.edit("Rename", |p| {
                p.name = format!("Reel take {i}");
                Ok(())
            }),
            _ => s.undo(),
        }
    }
}

fn norm(mut p: Project) -> Project {
    p.revision = 0;
    p
}

#[test]
fn recovers_every_committed_edit() {
    let dir = scratch("journal-all");
    let mut s = Session::new(&dir);
    some_edits(&mut s, 60, 7);
    assert!(s.j.edits() > 30, "{}", s.j.edits());
    let path = s.j.path().to_path_buf();
    let want = s.p.clone();
    drop(s); // the crash
    let r = Journal::recover(&path).unwrap().unwrap();
    assert_eq!(r.project, want);
    assert_eq!(r.ignored_bytes, 0);
    assert!(r.report.repaired.is_empty(), "{:?}", r.report.lines());
    assert_eq!(r.labels.len(), r.edits);
    assert!(r.labels.iter().any(|l| l == "Undo"));
}

#[test]
fn a_crash_mid_write_recovers_the_last_whole_commit() {
    let dir = scratch("journal-torn");
    let mut s = Session::new(&dir);
    some_edits(&mut s, 12, 11);
    let path = s.j.path().to_path_buf();
    let states = s.states.clone();
    drop(s);
    let full = std::fs::read(&path).unwrap();
    // Where each record ends: the journal is header + base + one line per edit.
    let ends: Vec<usize> = full.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1).collect();
    assert_eq!(ends.len(), 1 + states.len(), "header, base, one line per recorded edit");
    let cut_path = dir.join("cut.journal");
    // Cut at every byte of the edit records (the bytes the crash didn't get to write), and
    // through the base snapshot in steps (each recovery re-reads it).
    let mut cuts: Vec<usize> = (0..ends[1]).step_by(97).collect();
    for w in ends.windows(2).skip(1) {
        let (a, b) = (w[0], w[1]);
        cuts.extend((a.saturating_sub(2)..(a + 40).min(b)).chain((a..b).step_by(11)).chain(b.saturating_sub(40)..=b));
    }
    cuts.sort_unstable();
    cuts.dedup();
    for n in cuts {
        std::fs::write(&cut_path, &full[..n]).unwrap();
        let r = Journal::recover(&cut_path).unwrap();
        let whole = ends.iter().filter(|e| **e <= n).count();
        if whole < 2 {
            assert!(r.is_none(), "cut at {n}: no base yet");
            continue;
        }
        let r = r.unwrap_or_else(|| panic!("cut at {n}"));
        let edits = whole - 2;
        assert_eq!(r.edits, edits, "cut at {n}");
        assert_eq!(norm(r.project), norm(states[edits].clone()), "cut at {n}");
        assert_eq!(r.ignored_bytes as usize, n - ends[whole - 1], "cut at {n}");
    }
}

#[test]
fn damage_stops_replay_at_the_damaged_record() {
    let dir = scratch("journal-damage");
    let mut s = Session::new(&dir);
    some_edits(&mut s, 10, 3);
    let path = s.j.path().to_path_buf();
    let states = s.states.clone();
    drop(s);
    let full = std::fs::read(&path).unwrap();
    let ends: Vec<usize> = full.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1).collect();
    let mut r = Lcg(99);
    for round in 0..300 {
        // Flip a bit inside edit record k (record lines start after header and base).
        let k = 2 + r.below((ends.len() - 2) as u64) as usize;
        let (a, b) = (ends[k - 1], ends[k]);
        let mut bad = full.clone();
        let i = a + r.below((b - a) as u64) as usize;
        bad[i] ^= 1 << r.below(8);
        let p = dir.join("bad.journal");
        std::fs::write(&p, &bad).unwrap();
        let got = Journal::recover(&p).unwrap().unwrap();
        // Everything before record k replays; nothing from k on. The one flip that leaves a
        // record intact is a hex digit of its checksum changing case: then all of it replays.
        let second_space = a + full[a..].iter().enumerate().filter(|(_, c)| **c == b' ').nth(1).unwrap().0;
        let in_crc = (second_space + 1..second_space + 9).contains(&i);
        let case_only = in_crc && full[i].is_ascii_alphabetic() && bad[i].eq_ignore_ascii_case(&full[i]);
        let edits = if case_only { states.len() - 1 } else { k - 2 };
        assert_eq!(got.edits, edits, "round {round}: flip at {i} in record {k}");
        assert_eq!(norm(got.project), norm(states[edits].clone()), "round {round}");
    }
    // Garbage after the last record (a sector of something else) is ignored.
    let mut tail = full.clone();
    tail.extend_from_slice(&[0u8; 4096]);
    let p = dir.join("tail.journal");
    std::fs::write(&p, &tail).unwrap();
    let got = Journal::recover(&p).unwrap().unwrap();
    assert_eq!(norm(got.project), norm(states.last().unwrap().clone()));
    assert_eq!(got.ignored_bytes, 4096);
    // Not a journal, or empty: nothing.
    std::fs::write(&p, b"").unwrap();
    assert!(Journal::recover(&p).unwrap().is_none());
    std::fs::write(&p, b"{\"version\":1}").unwrap();
    assert!(Journal::recover(&p).unwrap().is_none());
    assert!(Journal::recover(&dir.join("none.journal")).unwrap().is_none());
}

#[test]
fn save_flow_and_launch_check() {
    let dir = scratch("journal-flow");
    let file = dir.join("Reel.razorproj");
    let jpath = Journal::path_for(&file);
    assert_eq!(jpath.file_name().unwrap(), "Reel.razorproj.journal");

    // Open (here: create and save), start the journal.
    let mut p = rich();
    p.save(&file).unwrap();
    let mut j = Journal::start(&jpath, &p).unwrap();
    assert!(Journal::check(&jpath, &file).unwrap().is_none(), "nothing recorded yet");

    // Edit, crash: the launch check offers the edits.
    let seq = p.active_sequence.unwrap();
    let mut h = History::default();
    h.apply("Split", &mut p, |p| p.split_at(seq, &[], f(100)).map(|_| ())).unwrap();
    assert!(j.record(&p, "Split").unwrap());
    assert!(!j.record(&p, "Nothing").unwrap(), "no change, nothing written");
    let size = j.size();
    assert!(size < std::fs::metadata(&jpath).unwrap().len() + 1);
    let offer = Journal::check(&jpath, &file).unwrap().expect("edits to recover");
    assert_eq!(offer.labels, ["Split"]);
    assert_eq!(offer.project, p);

    // Save, then crash before the new journal starts: the old journal's result is what's
    // saved, so nothing is offered.
    p.save(&file).unwrap();
    assert!(Journal::check(&jpath, &file).unwrap().is_none());

    // Save and restart the journal as the app does.
    j = Journal::start(&jpath, &p).unwrap();
    assert_eq!(j.edits(), 0);
    h.apply("Rename", &mut p, |p| {
        p.name = "Reel final".into();
        Ok::<(), EditError>(())
    })
    .unwrap();
    j.record(&p, "Rename").unwrap();
    let offer = Journal::check(&jpath, &file).unwrap().unwrap();
    assert_eq!(offer.project.name, "Reel final");
    assert_eq!(offer.edits, 1);

    // The project file itself was destroyed by the crash: the journal alone brings it back.
    std::fs::write(&file, b"").unwrap();
    std::fs::remove_file(atomic::backup_path(&file)).unwrap();
    let offer = Journal::check(&jpath, &file).unwrap().unwrap();
    assert_eq!(offer.project, p);

    // Clean close.
    drop(j);
    Journal::discard(&jpath).unwrap();
    Journal::discard(&jpath).unwrap();
    assert!(Journal::check(&jpath, &file).unwrap().is_none());
}

#[test]
fn a_crash_while_starting_a_journal_keeps_the_old_one() {
    let dir = scratch("journal-restart");
    let mut s = Session::new(&dir);
    some_edits(&mut s, 5, 5);
    let path = s.j.path().to_path_buf();
    let want = s.p.clone();
    drop(s);
    // A restart that died while writing its temp file leaves the temp behind and the old
    // journal whole.
    let tmp = atomic::temp_path(&path);
    std::fs::write(&tmp, b"RAZOR-JOURNAL 1\nB 99999 00000000 {\"proj").unwrap();
    let r = Journal::recover(&path).unwrap().unwrap();
    assert_eq!(r.project, want);
}

#[test]
fn unknown_fields_ride_along() {
    let dir = scratch("journal-unknown");
    let mut v = serde_json::to_value(rich()).unwrap();
    v["cloud_sync"] = serde_json::json!({"on": true});
    let (mut p, _) = Project::load_robust(&v.to_string(), &LoadOptions::default()).unwrap();
    let mut j = Journal::start_with(dir.join("x.journal"), &p, false).unwrap();
    p.name = "Renamed".into();
    j.record(&p, "Rename").unwrap();
    let r = Journal::recover(j.path()).unwrap().unwrap();
    assert_eq!(r.project.name, "Renamed");
    let saved: serde_json::Value = serde_json::from_str(&r.project.to_json()).unwrap();
    assert_eq!(saved["cloud_sync"]["on"], true);
}

#[test]
fn records_are_small() {
    let dir = scratch("journal-size");
    let mut s = Session::new(&dir);
    let base = s.j.size();
    let seq = s.p.active_sequence.unwrap();
    s.edit("Marker", |p| p.add_marker(seq, f(10), "x", MarkerKind::Standard, Label::None).map(|_| ()));
    let one = s.j.size() - base;
    assert!(one < 1024, "a marker costs {one} bytes");
    assert!(base > 10 * one);
}
