//! Atomic save on a real folder (under the build's temp dir on F:): backups, locked targets,
//! clean give-up.

use razor_core::atomic::*;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
fn dir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("atomic").join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn quick() -> SaveOptions {
    SaveOptions { retry_delay: Duration::from_millis(1), max_delay: Duration::from_millis(2), fsync: false, ..Default::default() }
}

fn leftovers(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[test]
fn replaces_and_keeps_one_backup() {
    let d = dir("backup");
    let p = d.join("Reel.razorproj");
    let o = write_atomic(&p, b"one", &quick()).unwrap();
    assert_eq!(o.attempts, 1);
    assert_eq!(o.backup, None, "nothing to back up the first time");
    write_atomic(&p, b"two", &quick()).unwrap();
    let o = write_atomic(&p, b"three", &quick()).unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"three");
    assert_eq!(o.backup, Some(backup_path(&p)));
    assert_eq!(fs::read(backup_path(&p)).unwrap(), b"two");
    assert_eq!(leftovers(&d), ["Reel.razorproj", "Reel.razorproj.bak"]);
    // No backup asked for: the old one is left alone.
    write_atomic(&p, b"four", &SaveOptions { keep_backup: false, ..quick() }).unwrap();
    assert_eq!(fs::read(backup_path(&p)).unwrap(), b"two");
}

#[test]
fn a_bad_target_never_replaces_a_good_backup() {
    let d = dir("check");
    let p = d.join("Reel.razorproj");
    let opts = SaveOptions { backup_check: Some(|b| b.starts_with(b"good")), ..quick() };
    write_atomic(&p, b"good 1", &opts).unwrap();
    write_atomic(&p, b"good 2", &opts).unwrap();
    fs::write(&p, b"\0\0garbage").unwrap();
    let o = write_atomic(&p, b"good 3", &opts).unwrap();
    assert!(o.backup_skipped.is_some());
    assert_eq!(fs::read(backup_path(&p)).unwrap(), b"good 1");
    assert_eq!(fs::read(&p).unwrap(), b"good 3");
}

#[test]
fn retries_while_the_target_is_locked() {
    let d = dir("locked");
    let p = d.join("Reel.razorproj");
    fs::write(&p, b"old").unwrap();
    // Antivirus holds the file for three tries (the backup rename goes through).
    let mut fails = 3;
    let mut rename = |a: &Path, b: &Path| {
        if b == p && fails > 0 {
            fails -= 1;
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        fs::rename(a, b)
    };
    let o = write_atomic_with(&p, b"new", &quick(), &mut rename).unwrap();
    assert_eq!(o.attempts, 4);
    assert_eq!(fs::read(&p).unwrap(), b"new");
    assert_eq!(fs::read(backup_path(&p)).unwrap(), b"old");
    assert_eq!(leftovers(&d), ["Reel.razorproj", "Reel.razorproj.bak"]);
}

#[test]
fn gives_up_cleanly_when_the_lock_stays() {
    let d = dir("stuck");
    let p = d.join("Reel.razorproj");
    fs::write(&p, b"old").unwrap();
    let mut tries = 0;
    let mut rename = |a: &Path, b: &Path| {
        if b == p {
            tries += 1;
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        fs::rename(a, b)
    };
    let opts = SaveOptions { retries: 4, keep_backup: false, ..quick() };
    let e = write_atomic_with(&p, b"new", &opts, &mut rename).unwrap_err();
    assert_eq!(tries, 5);
    assert!(e.to_string().contains("locked by another program"), "{e}");
    assert_eq!(fs::read(&p).unwrap(), b"old", "target untouched");
    assert_eq!(leftovers(&d), ["Reel.razorproj"], "temp file cleaned up");
}

#[test]
fn hard_errors_fail_at_once() {
    let d = dir("hard");
    let p = d.join("Reel.razorproj");
    let mut tries = 0;
    let mut rename = |_: &Path, _: &Path| {
        tries += 1;
        Err(io::Error::from(io::ErrorKind::NotFound))
    };
    assert!(write_atomic_with(&p, b"x", &quick(), &mut rename).is_err());
    assert_eq!(tries, 1);
    assert!(leftovers(&d).is_empty());
    // A folder that isn't there fails while writing the temp file, with its name.
    let e = write_atomic(&d.join("missing").join("Reel.razorproj"), b"x", &quick()).unwrap_err();
    assert!(e.to_string().contains("missing"), "{e}");
}

#[test]
fn temp_names_never_repeat() {
    let p = Path::new("Reel.razorproj");
    assert_ne!(temp_path(p), temp_path(p));
    assert_eq!(backup_path(Path::new(r"F:\Edits\Reel.razorproj")).to_string_lossy(), r"F:\Edits\Reel.razorproj.bak");
}
