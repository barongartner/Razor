//! A small .zip writer and reader for archives: entries are stored (not compressed; video and
//! sound are compressed already), names are UTF-8, and ZIP64 kicks in for files and archives
//! over 4 GB. Windows Explorer, 7-Zip and Python's zipfile read what it writes. The reader only
//! extracts stored entries (Razor's own archives); anything else is refused, not guessed at.

use crate::ctl::{Ctl, IoContext, ManageError, Result};
use crate::fsops::{Meter, part_path};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
const END64: u32 = 0x0606_4b50;
const LOCATOR64: u32 = 0x0706_4b50;
const MAX32: u64 = 0xFFFF_FFFF;
const UTF8: u16 = 0x0800;

struct Entry {
    name: String,
    crc: u32,
    size: u64,
    offset: u64,
    time: u16,
    date: u16,
}

/// MS-DOS date and time fields for a modification time (UTC).
fn dos_stamp(t: std::time::SystemTime) -> (u16, u16) {
    let ms = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let s = razor_core::versions::stamp(ms.max(315_532_800_000)); // 1980 at the earliest
    let n = |a: usize, b: usize| s.get(a..b).and_then(|x| x.parse::<u16>().ok()).unwrap_or(0);
    let (y, mo, d, h, mi, se) = (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19));
    ((h << 11) | (mi << 5) | (se / 2), ((y.saturating_sub(1980)) << 9) | (mo << 5) | d)
}

pub struct ZipWriter {
    out: BufWriter<File>,
    path: PathBuf,
    entries: Vec<Entry>,
    pos: u64,
    /// Write ZIP64 records even when nothing needs them (tests).
    pub force_zip64: bool,
}

impl ZipWriter {
    /// Start a new archive. Refuses when the file exists.
    pub fn create(path: &Path) -> Result<ZipWriter> {
        let f = fs::OpenOptions::new().write(true).create_new(true).open(path).ctx(|| format!("creating {}", path.display()))?;
        Ok(ZipWriter { out: BufWriter::with_capacity(1 << 20, f), path: path.to_path_buf(), entries: Vec::new(), pos: 0, force_zip64: false })
    }

    fn put(&mut self, b: &[u8]) -> io::Result<()> {
        self.out.write_all(b)?;
        self.pos += b.len() as u64;
        Ok(())
    }

    fn header(&mut self, name: &str, size: u64, time: u16, date: u16) -> io::Result<u64> {
        let zip64 = size >= MAX32 || self.force_zip64;
        let offset = self.pos;
        let mut h = Vec::with_capacity(64 + name.len());
        h.extend(LOCAL.to_le_bytes());
        h.extend((if zip64 { 45u16 } else { 20 }).to_le_bytes());
        h.extend(UTF8.to_le_bytes());
        h.extend(0u16.to_le_bytes());
        h.extend(time.to_le_bytes());
        h.extend(date.to_le_bytes());
        h.extend(0u32.to_le_bytes()); // crc, patched after the data
        let s32 = if zip64 { MAX32 as u32 } else { size as u32 };
        h.extend(s32.to_le_bytes());
        h.extend(s32.to_le_bytes());
        h.extend((name.len() as u16).to_le_bytes());
        h.extend((if zip64 { 20u16 } else { 0 }).to_le_bytes());
        h.extend(name.as_bytes());
        if zip64 {
            h.extend(1u16.to_le_bytes());
            h.extend(16u16.to_le_bytes());
            h.extend(size.to_le_bytes());
            h.extend(size.to_le_bytes());
        }
        self.put(&h)?;
        Ok(offset)
    }

    fn patch_crc(&mut self, offset: u64, crc: u32) -> io::Result<()> {
        self.out.flush()?;
        let f = self.out.get_mut();
        f.seek(SeekFrom::Start(offset + 14))?;
        f.write_all(&crc.to_le_bytes())?;
        f.seek(SeekFrom::Start(self.pos))?;
        Ok(())
    }

    fn check_name(name: &str) -> Result<()> {
        if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.contains(':') || name.split('/').any(|c| c == ".." || c.is_empty()) || name.len() > 0xFFFF {
            return Err(ManageError::Invalid(format!("bad name in archive: {name}")));
        }
        Ok(())
    }

    /// Add a file from disk under `name` (forward slashes, relative).
    pub fn add_file(&mut self, name: &str, src: &Path, ctl: &mut Ctl, meter: &mut Meter) -> Result<()> {
        Self::check_name(name)?;
        let mut f = File::open(src).ctx(|| format!("opening {}", src.display()))?;
        let meta = f.metadata().ctx(|| format!("reading {}", src.display()))?;
        let size = meta.len();
        let (time, date) = dos_stamp(meta.modified().unwrap_or(std::time::UNIX_EPOCH));
        let zpath = self.path.clone();
        let offset = self.header(name, size, time, date).ctx(|| format!("writing {}", zpath.display()))?;
        let mut crc = crc32fast::Hasher::new();
        let mut buf = vec![0u8; 4 << 20];
        let mut n = 0u64;
        loop {
            ctl.check()?;
            let k = f.read(&mut buf).ctx(|| format!("reading {}", src.display()))?;
            if k == 0 {
                break;
            }
            crc.update(&buf[..k]);
            self.put(&buf[..k]).ctx(|| format!("writing {}", self.path.display()))?;
            n += k as u64;
            meter.done += k as u64;
            meter.report(ctl, name, false);
        }
        if n != size {
            return Err(ManageError::Invalid(format!("{} changed size while packing", src.display())));
        }
        let crc = crc.finalize();
        self.patch_crc(offset, crc).ctx(|| format!("writing {}", self.path.display()))?;
        self.entries.push(Entry { name: name.to_string(), crc, size, offset, time, date });
        meter.files_done += 1;
        Ok(())
    }

    pub fn add_bytes(&mut self, name: &str, data: &[u8]) -> Result<()> {
        Self::check_name(name)?;
        let (time, date) = dos_stamp(std::time::SystemTime::now());
        let ctx = || "writing the archive".to_string();
        let offset = self.header(name, data.len() as u64, time, date).ctx(ctx)?;
        self.put(data).ctx(ctx)?;
        let crc = crc32fast::hash(data);
        self.patch_crc(offset, crc).ctx(ctx)?;
        self.entries.push(Entry { name: name.to_string(), crc, size: data.len() as u64, offset, time, date });
        Ok(())
    }

    /// Write the central directory and close.
    pub fn finish(mut self) -> Result<()> {
        let ctx = || "finishing the archive".to_string();
        let cd_start = self.pos;
        let entries = std::mem::take(&mut self.entries);
        for e in &entries {
            let (big_size, big_off) = (e.size >= MAX32 || self.force_zip64, e.offset >= MAX32 || self.force_zip64);
            let mut extra = Vec::new();
            if big_size {
                extra.extend(e.size.to_le_bytes());
                extra.extend(e.size.to_le_bytes());
            }
            if big_off {
                extra.extend(e.offset.to_le_bytes());
            }
            let mut h = Vec::with_capacity(80 + e.name.len());
            h.extend(CENTRAL.to_le_bytes());
            h.extend(45u16.to_le_bytes()); // made by: MS-DOS host, spec 4.5
            h.extend((if big_size || big_off { 45u16 } else { 20 }).to_le_bytes());
            h.extend(UTF8.to_le_bytes());
            h.extend(0u16.to_le_bytes());
            h.extend(e.time.to_le_bytes());
            h.extend(e.date.to_le_bytes());
            h.extend(e.crc.to_le_bytes());
            let s32 = if big_size { MAX32 as u32 } else { e.size as u32 };
            h.extend(s32.to_le_bytes());
            h.extend(s32.to_le_bytes());
            h.extend((e.name.len() as u16).to_le_bytes());
            h.extend((if extra.is_empty() { 0u16 } else { extra.len() as u16 + 4 }).to_le_bytes());
            h.extend(0u16.to_le_bytes()); // comment
            h.extend(0u16.to_le_bytes()); // disk
            h.extend(0u16.to_le_bytes()); // internal attributes
            h.extend(0x20u32.to_le_bytes()); // external: archive bit
            h.extend((if big_off { MAX32 as u32 } else { e.offset as u32 }).to_le_bytes());
            h.extend(e.name.as_bytes());
            if !extra.is_empty() {
                h.extend(1u16.to_le_bytes());
                h.extend((extra.len() as u16).to_le_bytes());
                h.extend(extra);
            }
            self.put(&h).ctx(ctx)?;
        }
        let cd_size = self.pos - cd_start;
        let n = entries.len() as u64;
        let need64 = n >= 0xFFFF || cd_start >= MAX32 || cd_size >= MAX32 || self.force_zip64;
        if need64 {
            let at = self.pos;
            let mut r = Vec::new();
            r.extend(END64.to_le_bytes());
            r.extend(44u64.to_le_bytes());
            r.extend(45u16.to_le_bytes());
            r.extend(45u16.to_le_bytes());
            r.extend(0u32.to_le_bytes());
            r.extend(0u32.to_le_bytes());
            r.extend(n.to_le_bytes());
            r.extend(n.to_le_bytes());
            r.extend(cd_size.to_le_bytes());
            r.extend(cd_start.to_le_bytes());
            r.extend(LOCATOR64.to_le_bytes());
            r.extend(0u32.to_le_bytes());
            r.extend(at.to_le_bytes());
            r.extend(1u32.to_le_bytes());
            self.put(&r).ctx(ctx)?;
        }
        let mut r = Vec::new();
        r.extend(END.to_le_bytes());
        r.extend(0u16.to_le_bytes());
        r.extend(0u16.to_le_bytes());
        let n16 = if need64 { 0xFFFF } else { n as u16 };
        r.extend(n16.to_le_bytes());
        r.extend(n16.to_le_bytes());
        r.extend((if need64 { MAX32 as u32 } else { cd_size as u32 }).to_le_bytes());
        r.extend((if need64 { MAX32 as u32 } else { cd_start as u32 }).to_le_bytes());
        r.extend(0u16.to_le_bytes());
        self.put(&r).ctx(ctx)?;
        self.out.flush().ctx(ctx)?;
        self.out.get_ref().sync_all().ctx(ctx)?;
        Ok(())
    }
}

/// An entry in an archive's central directory.
#[derive(Clone, Debug, PartialEq)]
pub struct ZipEntry {
    pub name: String,
    pub size: u64,
    pub compressed: u64,
    pub crc: u32,
    pub method: u16,
    pub offset: u64,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

fn bad(msg: &str) -> ManageError {
    ManageError::Invalid(format!("not a readable archive: {msg}"))
}

/// List an archive.
pub fn entries(path: &Path) -> Result<Vec<ZipEntry>> {
    let ctx = || format!("reading {}", path.display());
    let mut f = File::open(path).ctx(ctx)?;
    let len = f.metadata().ctx(ctx)?.len();
    let tail = len.min(65_557);
    f.seek(SeekFrom::Start(len - tail)).ctx(ctx)?;
    let mut t = vec![0u8; tail as usize];
    f.read_exact(&mut t).ctx(ctx)?;
    let e = (0..t.len().saturating_sub(21)).rev().find(|&i| u32_at(&t, i) == END).ok_or_else(|| bad("no end record"))?;
    let mut n = u16_at(&t, e + 10) as u64;
    let mut cd_size = u32_at(&t, e + 12) as u64;
    let mut cd_start = u32_at(&t, e + 16) as u64;
    if (n == 0xFFFF || cd_size == MAX32 || cd_start == MAX32) && e >= 20 && u32_at(&t, e - 20) == LOCATOR64 {
        let at = u64_at(&t, e - 20 + 8);
        let mut r = [0u8; 56];
        f.seek(SeekFrom::Start(at)).ctx(ctx)?;
        f.read_exact(&mut r).ctx(ctx)?;
        if u32_at(&r, 0) != END64 {
            return Err(bad("broken ZIP64 end record"));
        }
        n = u64_at(&r, 32);
        cd_size = u64_at(&r, 40);
        cd_start = u64_at(&r, 48);
    }
    if cd_start + cd_size > len {
        return Err(bad("directory past the end"));
    }
    let mut cd = vec![0u8; cd_size as usize];
    f.seek(SeekFrom::Start(cd_start)).ctx(ctx)?;
    f.read_exact(&mut cd).ctx(ctx)?;
    let mut out = Vec::new();
    let mut i = 0usize;
    for _ in 0..n {
        if i + 46 > cd.len() || u32_at(&cd, i) != CENTRAL {
            return Err(bad("broken directory"));
        }
        let method = u16_at(&cd, i + 10);
        let crc = u32_at(&cd, i + 16);
        let mut compressed = u32_at(&cd, i + 20) as u64;
        let mut size = u32_at(&cd, i + 24) as u64;
        let (nl, el, cl) = (u16_at(&cd, i + 28) as usize, u16_at(&cd, i + 30) as usize, u16_at(&cd, i + 32) as usize);
        let mut offset = u32_at(&cd, i + 42) as u64;
        if i + 46 + nl + el + cl > cd.len() {
            return Err(bad("broken directory"));
        }
        let name = String::from_utf8_lossy(&cd[i + 46..i + 46 + nl]).into_owned();
        let extra = &cd[i + 46 + nl..i + 46 + nl + el];
        let mut j = 0;
        while j + 4 <= extra.len() {
            let (id, sz) = (u16_at(extra, j), u16_at(extra, j + 2) as usize);
            if id == 1 {
                let mut k = j + 4;
                for field in [&mut size, &mut compressed, &mut offset] {
                    if *field == MAX32 && k + 8 <= j + 4 + sz {
                        *field = u64_at(extra, k);
                        k += 8;
                    }
                }
            }
            j += 4 + sz;
        }
        out.push(ZipEntry { name, size, compressed, crc, method, offset });
        i += 46 + nl + el + cl;
    }
    Ok(out)
}

/// `name` as a safe relative path: no absolute paths, drive letters or `..`. None for folders.
pub fn safe_rel(name: &str) -> Option<PathBuf> {
    let n = name.replace('\\', "/");
    if n.ends_with('/') || n.starts_with('/') || n.contains(':') {
        return None;
    }
    let mut p = PathBuf::new();
    for c in n.split('/') {
        if c.is_empty() || c == "." || c == ".." {
            return None;
        }
        p.push(c);
    }
    Some(p)
}

/// Extract every stored entry into `dest`, checking each CRC. Never overwrites: refuses when a
/// file is already there. Returns the files written.
pub fn extract(path: &Path, dest: &Path, ctl: &mut Ctl, meter: &mut Meter) -> Result<Vec<PathBuf>> {
    let list = entries(path)?;
    let ctx = || format!("reading {}", path.display());
    let mut f = File::open(path).ctx(ctx)?;
    let mut written = Vec::new();
    for e in &list {
        ctl.check()?;
        if e.name.ends_with('/') {
            continue;
        }
        let rel = safe_rel(&e.name).ok_or_else(|| bad(&format!("unsafe name {}", e.name)))?;
        if e.method != 0 {
            return Err(ManageError::Invalid(format!("{} is compressed; only Razor's own (stored) archives can be restored", e.name)));
        }
        let mut h = [0u8; 30];
        f.seek(SeekFrom::Start(e.offset)).ctx(ctx)?;
        f.read_exact(&mut h).ctx(ctx)?;
        if u32_at(&h, 0) != LOCAL {
            return Err(bad("broken entry"));
        }
        let data = e.offset + 30 + u16_at(&h, 26) as u64 + u16_at(&h, 28) as u64;
        let out = dest.join(&rel);
        if out.exists() {
            return Err(ManageError::Invalid(format!("{} already exists; not overwriting it", out.display())));
        }
        if let Some(d) = out.parent() {
            fs::create_dir_all(d).ctx(|| format!("making {}", d.display()))?;
        }
        let part = part_path(&out);
        let _ = fs::remove_file(&part);
        let r = (|| -> Result<()> {
            let mut w = BufWriter::with_capacity(1 << 20, fs::OpenOptions::new().write(true).create_new(true).open(&part).ctx(|| format!("creating {}", part.display()))?);
            f.seek(SeekFrom::Start(data)).ctx(ctx)?;
            let mut left = e.size;
            let mut buf = vec![0u8; 4 << 20];
            let mut crc = crc32fast::Hasher::new();
            while left > 0 {
                ctl.check()?;
                let k = (buf.len() as u64).min(left) as usize;
                f.read_exact(&mut buf[..k]).ctx(ctx)?;
                crc.update(&buf[..k]);
                w.write_all(&buf[..k]).ctx(|| format!("writing {}", part.display()))?;
                left -= k as u64;
                meter.done += k as u64;
                meter.report(ctl, &e.name, false);
            }
            w.flush().ctx(|| format!("writing {}", part.display()))?;
            if crc.finalize() != e.crc {
                return Err(ManageError::Invalid(format!("{} is damaged in the archive (checksum)", e.name)));
            }
            Ok(())
        })();
        if let Err(err) = r {
            let _ = fs::remove_file(&part);
            return Err(err);
        }
        fs::rename(&part, &out).ctx(|| format!("finishing {}", out.display()))?;
        meter.files_done += 1;
        written.push(out);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctl::Stage;
    use crate::fsops::tests::scratch;

    #[test]
    fn round_trip_plain_and_zip64() {
        for force in [false, true] {
            let d = scratch(if force { "zip64" } else { "zip" });
            let a = d.join("a.bin");
            let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
            fs::write(&a, &data).unwrap();
            let z = d.join("Out.zip");
            let mut w = ZipWriter::create(&z).unwrap();
            w.force_zip64 = force;
            let mut ctl = Ctl::quiet();
            let mut m = Meter::new(Stage::Pack, 0, 0);
            w.add_file("Media/Clip 1.mov", &a, &mut ctl, &mut m).unwrap();
            w.add_bytes("Équipe.razorproj", b"{\"x\":1}").unwrap();
            assert!(w.add_bytes("../evil", b"x").is_err());
            w.finish().unwrap();
            assert!(ZipWriter::create(&z).is_err(), "never overwrites");
            let es = entries(&z).unwrap();
            assert_eq!(es.iter().map(|e| (e.name.as_str(), e.size)).collect::<Vec<_>>(), vec![("Media/Clip 1.mov", data.len() as u64), ("Équipe.razorproj", 7)]);
            let out = d.join("x");
            let files = extract(&z, &out, &mut ctl, &mut m).unwrap();
            assert_eq!(files.len(), 2);
            assert_eq!(fs::read(out.join("Media").join("Clip 1.mov")).unwrap(), data);
            assert!(extract(&z, &out, &mut ctl, &mut m).is_err(), "never overwrites");
        }
    }

    #[test]
    fn unsafe_names() {
        assert_eq!(safe_rel("Media/a.mov"), Some(PathBuf::from("Media").join("a.mov")));
        for n in ["../a", "/etc/x", "C:/x", "a/../../b", "dir/", "a//b"] {
            assert_eq!(safe_rel(n), None, "{n}");
        }
        let (t, d) = dos_stamp(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_796_764_443));
        assert_eq!((d >> 9) + 1980, 2026);
        assert_eq!(t >> 11, 21);
    }
}
