//! VersionStore on a real folder (under the build's temp dir on F:).

use razor_core::*;

fn store(name: &str, keep: usize) -> VersionStore {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("versions").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    VersionStore::new(dir, "Mustangs Reel", keep)
}

fn edited(p: &mut Project, n: u32) {
    let seq = p.active_sequence.unwrap();
    let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
    p.add_text(seq, v1, Time::from_secs(n as f64), Time::from_secs(1.0), &format!("Title {n}")).unwrap();
}

#[test]
fn keeps_the_newest_n_and_skips_repeats() {
    let vs = store("keep", 3);
    let mut p = Project::new("Mustangs Reel");
    let base = 1_796_764_443_120u64;
    assert!(vs.latest().unwrap().is_none());
    let first = vs.save_at(&p, base).unwrap().unwrap();
    assert!(first.path.file_name().unwrap().to_str().unwrap().starts_with("Mustangs Reel 2026-12-08 21-14-03-120"));
    // Same project again (only the revision differs): nothing written.
    p.revision += 5;
    assert!(vs.save_at(&p, base + 60_000).unwrap().is_none());
    for n in 1..=4 {
        edited(&mut p, n);
        vs.save_at(&p, base + n as u64 * 60_000).unwrap().unwrap();
    }
    let list = vs.list().unwrap();
    assert_eq!(list.len(), 3, "pruned to 3");
    assert_eq!(list[0].saved_ms, base + 240_000);
    assert_eq!(list[2].saved_ms, base + 120_000);
    // The newest loads back as the project.
    let back = vs.load(&list[0]).unwrap();
    assert_eq!(back, p);
    // A clock that went backwards still sorts after the newest.
    edited(&mut p, 9);
    let v = vs.save_at(&p, base).unwrap().unwrap();
    assert_eq!(v.saved_ms, base + 240_001);
    assert_eq!(vs.latest().unwrap().unwrap(), v);
    // No temp files left behind; files from other projects are left alone.
    std::fs::write(vs.dir().join("Other Project 2026-12-08 21-14-03-120.razorproj"), "{}").unwrap();
    let names: Vec<String> = std::fs::read_dir(vs.dir()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
    assert_eq!(vs.list().unwrap().len(), 3);
    assert_eq!(names.len(), 4);
}

#[test]
fn save_now_and_restore_after_edit() {
    let vs = store("now", 5);
    let mut p = Project::new("Mustangs Reel");
    let seq = p.active_sequence.unwrap();
    let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
    p.add_color_matte(seq, v1, Time::ZERO, Time::from_secs(2.0), Rgba::BLACK).unwrap();
    let saved = vs.save(&p).unwrap().unwrap();
    p.ripple_delete_range(seq, TimeRange::new(Time::ZERO, Time::from_secs(1.0)), &[]).unwrap();
    let restored = vs.load(&saved).unwrap();
    assert_eq!(restored.sequence(seq).unwrap().duration(), Time::from_secs(2.0));
    assert_eq!(restored.validate(), Ok(()));
}
