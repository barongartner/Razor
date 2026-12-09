//! Checksums and copying. XXH3-128: fast enough that a USB 2 phone or an SD card is always the
//! slow end, strong enough to catch any corrupt copy.
//!
//! A copy is hashed while it streams in (the source hash), then read back from disk and hashed
//! again. On Windows the read-back skips the file cache (`FILE_FLAG_NO_BUFFERING`), so it checks
//! what actually landed on the drive, not the bytes still sitting in RAM.

use crate::CancelToken;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use xxhash_rust::xxh3::Xxh3Default;

/// Bytes per read and write.
pub const CHUNK: usize = 4 << 20;
const ALIGN: usize = 4096;

/// The error a cancelled copy returns. Check with `is_cancelled(&err)`.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}
impl std::error::Error for Cancelled {}

pub fn is_cancelled(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Cancelled>().is_some()
}

/// A running checksum.
#[derive(Clone)]
pub struct Hasher(Box<Xxh3Default>);

impl Default for Hasher {
    fn default() -> Self {
        Hasher(Box::new(Xxh3Default::new()))
    }
}

impl Hasher {
    pub fn update(&mut self, b: &[u8]) {
        self.0.update(b);
    }
    /// `xxh3-128:` and 32 hex digits.
    pub fn finish(&self) -> String {
        format!("xxh3-128:{:032x}", self.0.digest128())
    }
}

pub fn hash_bytes(b: &[u8]) -> String {
    let mut h = Hasher::default();
    h.update(b);
    h.finish()
}

/// What a copy wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct Copied {
    pub bytes: u64,
    pub hash: String,
}

/// Stream `src` into every writer in `dests` at once, hashing what was read. `progress` gets
/// the bytes so far after each chunk. Stops with `Cancelled` when `cancel` is set.
pub fn copy_stream(src: &mut dyn Read, dests: &mut [&mut dyn Write], progress: &mut dyn FnMut(u64), cancel: &CancelToken) -> anyhow::Result<Copied> {
    let mut buf = vec![0u8; CHUNK];
    let mut h = Hasher::default();
    let mut total = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(Cancelled.into());
        }
        let n = match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        h.update(&buf[..n]);
        for d in dests.iter_mut() {
            d.write_all(&buf[..n])?;
        }
        total += n as u64;
        progress(total);
    }
    for d in dests.iter_mut() {
        d.flush()?;
    }
    Ok(Copied { bytes: total, hash: h.finish() })
}

/// Hash a file from the drive itself (past the file cache where Windows allows it).
pub fn hash_file(path: &Path, progress: &mut dyn FnMut(u64), cancel: &CancelToken) -> anyhow::Result<Copied> {
    #[cfg(windows)]
    {
        match hash_uncached(path, progress, cancel) {
            Ok(c) => return Ok(c),
            Err(e) if is_cancelled(&e) => return Err(e),
            Err(_) => {} // drives that refuse unbuffered reads fall back to a normal read
        }
    }
    let mut f = File::open(path)?;
    copy_stream(&mut f, &mut [], progress, cancel)
}

#[cfg(windows)]
fn hash_uncached(path: &Path, progress: &mut dyn FnMut(u64), cancel: &CancelToken) -> anyhow::Result<Copied> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
    const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    let mut f = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN).open(path)?;
    let mut raw = vec![0u8; CHUNK + ALIGN];
    let off = raw.as_ptr().align_offset(ALIGN);
    let buf = &mut raw[off..off + CHUNK];
    let mut h = Hasher::default();
    let mut total = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(Cancelled.into());
        }
        let n = f.read(buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        total += n as u64;
        progress(total);
        if n % ALIGN != 0 {
            break; // short read: that was the end of the file
        }
    }
    Ok(Copied { bytes: total, hash: h.finish() })
}

#[cfg(test)]
thread_local! {
    /// Tests set this to damage the next N copies after they're written (a bad cable or drive).
    pub(crate) static CORRUPT_NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Flip one byte in the middle of a just-written copy when a test asked for it.
#[cfg(test)]
pub(crate) fn test_fault(p: &Path) {
    if CORRUPT_NEXT.with(|c| c.get()) == 0 {
        return;
    }
    let mut b = std::fs::read(p).unwrap();
    if b.is_empty() {
        return;
    }
    CORRUPT_NEXT.with(|c| c.set(c.get() - 1));
    let mid = b.len() / 2;
    b[mid] ^= 0x5A;
    std::fs::write(p, b).unwrap();
}

/// Read a copy back and check it against the hash it was written with.
pub fn verify_file(path: &Path, expected: &Copied, cancel: &CancelToken) -> anyhow::Result<()> {
    let got = hash_file(path, &mut |_| {}, cancel)?;
    anyhow::ensure!(got.bytes == expected.bytes, "the copy is {} bytes, the source was {}", got.bytes, expected.bytes);
    anyhow::ensure!(got.hash == expected.hash, "the copy doesn't match the source (checksum {} vs {})", got.hash, expected.hash);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    #[test]
    fn hashes_agree_and_catch_one_flipped_byte() {
        let dir = scratch("hash");
        let data = pseudo_random(CHUNK * 2 + 12345, 7);
        let p = dir.join("a.bin");
        std::fs::write(&p, &data).unwrap();
        let mut out: Vec<u8> = Vec::new();
        let c = copy_stream(&mut &data[..], &mut [&mut out], &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!(out, data);
        assert_eq!(c.hash, hash_bytes(&data));
        let disk = hash_file(&p, &mut |_| {}, &CancelToken::new()).unwrap();
        assert_eq!(disk, c, "unbuffered read-back matches");
        verify_file(&p, &c, &CancelToken::new()).unwrap();
        let mut bad = data.clone();
        bad[CHUNK + 5] ^= 1;
        std::fs::write(&p, &bad).unwrap();
        let err = verify_file(&p, &c, &CancelToken::new()).unwrap_err();
        assert!(err.to_string().contains("doesn't match"), "{err}");
        // Small files (below one sector) read back fine too.
        std::fs::write(&p, b"hi").unwrap();
        assert_eq!(hash_file(&p, &mut |_| {}, &CancelToken::new()).unwrap().hash, hash_bytes(b"hi"));
    }

    #[test]
    fn cancel_stops_a_copy() {
        let data = pseudo_random(CHUNK * 3, 1);
        let cancel = CancelToken::new();
        let mut seen = 0;
        let err = copy_stream(&mut &data[..], &mut [], &mut |n| {
            seen = n;
            cancel.cancel();
        }, &cancel)
        .unwrap_err();
        assert!(is_cancelled(&err));
        assert_eq!(seen, CHUNK as u64);
    }
}
