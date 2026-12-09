//! Test fixtures: scratch folders on F: (C: is full) and a fake iPhone tree on disk.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

static N: AtomicUsize = AtomicUsize::new(0);

/// A fresh empty folder for one test, deleted when the test passes (kept when it fails, to look at).
pub struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

pub fn scratch(name: &str) -> Scratch {
    let base = if Path::new(r"F:\Space\tmp").is_dir() { PathBuf::from(r"F:\Space\tmp\razor-import-tests") } else { std::env::temp_dir().join("razor-import-tests") };
    let d = base.join(format!("{name}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Scratch(d)
}

/// Deterministic bytes.
pub fn pseudo_random(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// Write a file and set its modified time to a UTC wall clock (`2026-12-05T19:00:00`).
pub fn put(path: &Path, data: &[u8], utc: Option<&str>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
    if let Some(t) = utc {
        let secs = crate::date::LocalDateTime::parse_iso(t).unwrap().0.as_utc_secs();
        let f = std::fs::File::options().write(true).open(path).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(secs as u64)).unwrap();
    }
}

/// A folder laid out like an iPhone over USB:
///
/// ```text
/// Apple iPhone\Internal Storage\202611_a\IMG_0001.MOV   (same name as December's, other bytes)
///                              \202612_a\IMG_0001.MOV
///                              \202612_a\IMG_0002.HEIC  + IMG_0002.MOV (Live Photo motion)
///                              \202612_a\IMG_0003.JPG
///                              \202612_a\IMG_0003.AAE   (edit sidecar)
///                              \202612_b\IMG_0004.MOV
/// ```
///
/// Times are noon UTC, so the local day is the same in any zone this PC could be in. Files
/// aren't real video (most tests run without ffprobe) except where a test swaps one in.
pub fn fake_iphone(root: &Path) -> PathBuf {
    let dev = root.join("Apple iPhone");
    let st = dev.join("Internal Storage");
    put(&st.join(r"202611_a\IMG_0001.MOV"), &pseudo_random(300_000, 1), Some("2026-11-20T12:00:00"));
    put(&st.join(r"202612_a\IMG_0001.MOV"), &pseudo_random(5_000_000, 2), Some("2026-12-05T12:00:00"));
    put(&st.join(r"202612_a\IMG_0002.HEIC"), &crate::exif::tests::heic("2026:12:05 19:31:00"), Some("2026-12-05T12:30:00"));
    put(&st.join(r"202612_a\IMG_0002.MOV"), &pseudo_random(90_000, 3), Some("2026-12-05T12:30:00"));
    put(&st.join(r"202612_a\IMG_0003.JPG"), &crate::exif::tests::jpeg("2026:12:06 12:00:00"), Some("2026-12-06T12:00:00"));
    put(&st.join(r"202612_a\IMG_0003.AAE"), b"<plist/>", Some("2026-12-06T12:00:00"));
    put(&st.join(r"202612_b\IMG_0004.MOV"), &pseudo_random(1_200_000, 4), Some("2026-12-07T12:00:00"));
    dev
}
