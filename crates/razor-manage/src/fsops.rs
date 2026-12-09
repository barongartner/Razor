//! File work with Baron's originals kept safe: copies never overwrite an existing file, write to
//! `<name>.part` and rename when complete (a cancelled or failed copy leaves nothing that looks
//! finished), keep the source's modified time, and only ever open sources for reading. Sizes of
//! folders, quick and full content comparisons, and free disk space.

use crate::ctl::{Ctl, IoContext, ManageError, Progress, Result, Stage};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const CHUNK: usize = 4 << 20;

/// Byte counter shared by every file of one job, for the progress bar.
pub struct Meter {
    pub stage: Stage,
    pub done: u64,
    pub total: u64,
    pub files_done: usize,
    pub files_total: usize,
}

impl Meter {
    pub fn new(stage: Stage, total: u64, files_total: usize) -> Meter {
        Meter { stage, done: 0, total, files_done: 0, files_total }
    }
    pub fn report(&self, ctl: &mut Ctl, file: &str, force: bool) {
        ctl.report(
            Progress {
                stage: self.stage,
                done: self.done,
                total: self.total.max(self.done),
                files_done: self.files_done,
                files_total: self.files_total,
                file: file.to_string(),
            },
            force,
        );
    }
}

pub fn part_path(dst: &Path) -> PathBuf {
    let mut s = dst.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

/// Copy one file. Refuses when `dst` exists. Returns bytes copied.
pub fn copy_file(src: &Path, dst: &Path, ctl: &mut Ctl, meter: &mut Meter) -> Result<u64> {
    if dst.exists() {
        return Err(ManageError::Invalid(format!("{} already exists; not overwriting it", dst.display())));
    }
    if let Some(dir) = dst.parent() {
        fs::create_dir_all(dir).ctx(|| format!("making {}", dir.display()))?;
    }
    let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut from = File::open(src).ctx(|| format!("opening {}", src.display()))?;
    let meta = from.metadata().ctx(|| format!("reading {}", src.display()))?;
    let part = part_path(dst);
    let _ = fs::remove_file(&part);
    let result = (|| -> Result<u64> {
        let mut to = fs::OpenOptions::new().write(true).create_new(true).open(&part).ctx(|| format!("creating {}", part.display()))?;
        let mut buf = vec![0u8; CHUNK];
        let mut n = 0u64;
        loop {
            ctl.check()?;
            let k = from.read(&mut buf).ctx(|| format!("reading {}", src.display()))?;
            if k == 0 {
                break;
            }
            to.write_all(&buf[..k]).ctx(|| format!("writing {}", part.display()))?;
            n += k as u64;
            meter.done += k as u64;
            meter.report(ctl, &name, false);
        }
        to.flush().ctx(|| format!("writing {}", part.display()))?;
        if let Ok(m) = meta.modified() {
            let _ = to.set_modified(m);
        }
        drop(to);
        if n != meta.len() {
            return Err(ManageError::Invalid(format!("{} changed size while copying", src.display())));
        }
        Ok(n)
    })();
    match result {
        Ok(n) => {
            if dst.exists() {
                let _ = fs::remove_file(&part);
                return Err(ManageError::Invalid(format!("{} appeared while copying; not overwriting it", dst.display())));
            }
            fs::rename(&part, dst).ctx(|| format!("finishing {}", dst.display()))?;
            meter.files_done += 1;
            meter.report(ctl, &name, true);
            Ok(n)
        }
        Err(e) => {
            let _ = fs::remove_file(&part);
            Err(e)
        }
    }
}

/// Copy a folder tree (matte folders, analysis folders). Refuses when `dst` exists.
pub fn copy_dir(src: &Path, dst: &Path, ctl: &mut Ctl, meter: &mut Meter) -> Result<u64> {
    if dst.exists() {
        return Err(ManageError::Invalid(format!("{} already exists; not overwriting it", dst.display())));
    }
    let part = part_path(dst);
    let _ = remove_tree_we_made(&part);
    let r = copy_tree(src, &part, ctl, meter);
    match r {
        Ok(n) => {
            fs::rename(&part, dst).ctx(|| format!("finishing {}", dst.display()))?;
            Ok(n)
        }
        Err(e) => {
            let _ = remove_tree_we_made(&part);
            Err(e)
        }
    }
}

fn copy_tree(src: &Path, dst: &Path, ctl: &mut Ctl, meter: &mut Meter) -> Result<u64> {
    fs::create_dir_all(dst).ctx(|| format!("making {}", dst.display()))?;
    let mut n = 0;
    for e in fs::read_dir(src).ctx(|| format!("reading {}", src.display()))? {
        let e = e.ctx(|| format!("reading {}", src.display()))?;
        let ft = e.file_type().ctx(|| format!("reading {}", e.path().display()))?;
        let to = dst.join(e.file_name());
        if ft.is_dir() {
            n += copy_tree(&e.path(), &to, ctl, meter)?;
        } else if ft.is_file() {
            n += copy_file(&e.path(), &to, ctl, meter)?;
        }
    }
    Ok(n)
}

/// Remove a `.part` folder this module made. Only plain files and folders, never through links.
fn remove_tree_we_made(p: &Path) -> io::Result<()> {
    let Ok(meta) = fs::symlink_metadata(p) else { return Ok(()) };
    if !p.to_string_lossy().ends_with(".part") || meta.file_type().is_symlink() {
        return Ok(());
    }
    fs::remove_dir_all(p)
}

/// (bytes, files) under a path: a file's size, or everything in a folder. Doesn't follow links.
pub fn size_of(p: &Path) -> (u64, u64) {
    let Ok(meta) = fs::symlink_metadata(p) else { return (0, 0) };
    if meta.is_file() {
        return (meta.len(), 1);
    }
    if !meta.is_dir() || is_reparse(&meta) {
        return (0, 0);
    }
    let mut out = (0, 0);
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let (b, f) = size_of(&e.path());
            out.0 += b;
            out.1 += f;
        }
    }
    out
}

/// Junctions and symlinks (never walked into or deleted through).
pub fn is_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    false
}

/// Cheap "same content" test: same size, and the same first, middle and last megabyte.
pub fn quick_same(a: &Path, b: &Path) -> io::Result<bool> {
    let (ma, mb) = (fs::metadata(a)?, fs::metadata(b)?);
    if ma.len() != mb.len() {
        return Ok(false);
    }
    let len = ma.len();
    let (mut fa, mut fb) = (File::open(a)?, File::open(b)?);
    let n = (1u64 << 20).min(len);
    for off in [0, len.saturating_sub(n) / 2, len.saturating_sub(n)] {
        if read_at(&mut fa, off, n)? != read_at(&mut fb, off, n)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn read_at(f: &mut File, off: u64, n: u64) -> io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(off))?;
    let mut v = Vec::with_capacity(n as usize);
    f.take(n).read_to_end(&mut v)?;
    Ok(v)
}

/// Byte for byte.
pub fn full_same(a: &Path, b: &Path, ctl: &Ctl) -> Result<bool> {
    let ctx = || format!("comparing {} and {}", a.display(), b.display());
    if !quick_same(a, b).ctx(ctx)? {
        return Ok(false);
    }
    let (mut fa, mut fb) = (File::open(a).ctx(ctx)?, File::open(b).ctx(ctx)?);
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        ctl.check()?;
        let ka = read_full(&mut fa, &mut ba).ctx(ctx)?;
        let kb = read_full(&mut fb, &mut bb).ctx(ctx)?;
        if ka != kb || ba[..ka] != bb[..kb] {
            return Ok(false);
        }
        if ka == 0 {
            return Ok(true);
        }
    }
}

fn read_full(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        let k = f.read(&mut buf[n..])?;
        if k == 0 {
            break;
        }
        n += k;
    }
    Ok(n)
}

/// Free bytes on the drive holding `p` (or its nearest existing parent). None where unknown.
pub fn free_space(p: &Path) -> Option<u64> {
    let mut cur = Some(p);
    while let Some(c) = cur {
        if c.exists() {
            return free_space_at(c);
        }
        cur = c.parent();
    }
    None
}

#[cfg(windows)]
fn free_space_at(p: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: a NUL-terminated wide string and three valid out pointers.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0).then_some(avail)
}

#[cfg(not(windows))]
fn free_space_at(p: &Path) -> Option<u64> {
    let out = std::process::Command::new("df").arg("-Pk").arg(p).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let line = s.lines().nth(1)?;
    line.split_whitespace().nth(3)?.parse::<u64>().ok().map(|k| k * 1024)
}

/// "1.4 GB", "820 MB", "12 KB".
pub fn human(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{bytes} bytes")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn scratch(name: &str) -> PathBuf {
        let d = PathBuf::from(r"F:\Space\Razor\TestMedia\manage\scratch").join(name);
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn copies_never_overwrite_and_cancel_cleans_up() {
        let d = scratch("fsops");
        let src = d.join("a.bin");
        fs::write(&src, vec![7u8; 9 << 20]).unwrap();
        let dst = d.join("out").join("a.bin");
        let mut ctl = Ctl::quiet();
        let mut m = Meter::new(Stage::Copy, 9 << 20, 1);
        assert_eq!(copy_file(&src, &dst, &mut ctl, &mut m).unwrap(), 9 << 20);
        assert!(quick_same(&src, &dst).unwrap());
        assert!(full_same(&src, &dst, &ctl).unwrap());
        assert_eq!(fs::metadata(&src).unwrap().modified().unwrap(), fs::metadata(&dst).unwrap().modified().unwrap());
        assert!(copy_file(&src, &dst, &mut ctl, &mut m).is_err(), "never overwrites");
        let c = crate::ctl::Cancel::new();
        c.cancel();
        let mut ctl2 = Ctl::new(c, |_| {});
        let dst2 = d.join("out").join("b.bin");
        assert!(matches!(copy_file(&src, &dst2, &mut ctl2, &mut m), Err(ManageError::Cancelled)));
        assert!(!dst2.exists() && !part_path(&dst2).exists());
        assert_eq!(size_of(&d.join("out")), (9 << 20, 1));
        assert!(free_space(&d).unwrap() > 0);
        assert_eq!(human(1_500_000_000), "1.5 GB");
    }
}
