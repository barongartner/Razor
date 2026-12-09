//! Version history: the newest N autosaves of a project, each a timestamped `.razorproj` file in one
//! folder ("Mustangs Reel 2026-12-08 21-14-03-120.razorproj", UTC). Writes are atomic (`atomic`: a
//! temp file flushed and renamed over, retried while the folder is briefly locked), so a crash
//! mid-save never leaves a broken version, and a save identical to the newest version writes
//! nothing. Plain filesystem; no clock other than `save`'s now.

use crate::project::{Project, PROJECT_EXT};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionInfo {
    pub path: PathBuf,
    /// When it was saved, Unix milliseconds (UTC).
    pub saved_ms: u64,
    pub size: u64,
}

pub struct VersionStore {
    dir: PathBuf,
    stem: String,
    keep: usize,
}

const STAMP_LEN: usize = 23; // "2026-12-08 21-14-03-120"

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// "YYYY-MM-DD HH-MM-SS-mmm" in UTC.
pub fn stamp(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (y, mo, d) = civil_from_days(secs.div_euclid(86_400));
    let sod = secs.rem_euclid(86_400);
    format!("{y:04}-{mo:02}-{d:02} {:02}-{:02}-{:02}-{:03}", sod / 3600, sod / 60 % 60, sod % 60, ms % 1000)
}

/// Inverse of `stamp`.
pub fn parse_stamp(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() != STAMP_LEN || b[4] != b'-' || b[7] != b'-' || b[10] != b' ' || b[13] != b'-' || b[16] != b'-' || b[19] != b'-' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<u64>().ok();
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, se, ms) = (n(11..13)?, n(14..16)?, n(17..19)?, n(20..23)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    let days = days_from_civil(y as i64, mo as u32, d as u32);
    if days < 0 {
        return None;
    }
    Some(((days as u64 * 86_400) + h * 3600 + mi * 60 + se) * 1000 + ms)
}

impl VersionStore {
    /// Versions of the project called `stem` kept in `dir` (created on first save), keeping the
    /// newest `keep` (at least one).
    pub fn new(dir: impl Into<PathBuf>, stem: &str, keep: usize) -> VersionStore {
        let stem: String = stem.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) { ' ' } else { c }).collect();
        VersionStore { dir: dir.into(), stem: stem.trim().to_string(), keep: keep.max(1) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file_for(&self, ms: u64) -> PathBuf {
        self.dir.join(format!("{} {}.{PROJECT_EXT}", self.stem, stamp(ms)))
    }

    /// Save a version stamped now. See `save_at`.
    pub fn save(&self, p: &Project) -> io::Result<Option<VersionInfo>> {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        self.save_at(p, ms)
    }

    /// Save a version stamped `unix_ms` and prune old ones. Returns None (and writes nothing)
    /// when the project is the same as the newest version. A stamp at or before the newest
    /// version's moves just past it, so versions stay in order.
    pub fn save_at(&self, p: &Project, unix_ms: u64) -> io::Result<Option<VersionInfo>> {
        std::fs::create_dir_all(&self.dir)?;
        let newest = self.latest()?;
        let mut ms = unix_ms;
        if let Some(v) = &newest {
            if let Ok(old) = self.load(v) {
                let mut a = old;
                a.revision = p.revision;
                if a == *p {
                    return Ok(None);
                }
            }
            ms = ms.max(v.saved_ms + 1);
        }
        let path = self.file_for(ms);
        let json = p.to_json();
        crate::atomic::write_atomic(&path, json.as_bytes(), &crate::atomic::SaveOptions::no_backup())?;
        self.prune()?;
        Ok(Some(VersionInfo { path, saved_ms: ms, size: json.len() as u64 }))
    }

    /// Every version, newest first.
    pub fn list(&self) -> io::Result<Vec<VersionInfo>> {
        let rd = match std::fs::read_dir(&self.dir) {
            Ok(r) => r,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let prefix = format!("{} ", self.stem);
        let suffix = format!(".{PROJECT_EXT}");
        let mut out = Vec::new();
        for e in rd {
            let e = e?;
            let name = e.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(mid) = name.strip_prefix(&prefix).and_then(|r| r.strip_suffix(&suffix)) else { continue };
            let Some(ms) = parse_stamp(mid) else { continue };
            out.push(VersionInfo { path: e.path(), saved_ms: ms, size: e.metadata()?.len() });
        }
        out.sort_by(|a, b| b.saved_ms.cmp(&a.saved_ms));
        Ok(out)
    }

    pub fn latest(&self) -> io::Result<Option<VersionInfo>> {
        Ok(self.list()?.into_iter().next())
    }

    pub fn load(&self, v: &VersionInfo) -> io::Result<Project> {
        Project::load(&v.path)
    }

    /// Delete all but the newest `keep` versions. Returns how many went.
    pub fn prune(&self) -> io::Result<usize> {
        let all = self.list()?;
        let mut n = 0;
        for v in all.iter().skip(self.keep) {
            std::fs::remove_file(&v.path)?;
            n += 1;
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_round_trip() {
        // 2026-12-08 21:14:03.120 UTC.
        let ms = 1_796_764_443_120;
        assert_eq!(stamp(ms), "2026-12-08 21-14-03-120");
        assert_eq!(parse_stamp(&stamp(ms)), Some(ms));
        assert_eq!(stamp(0), "1970-01-01 00-00-00-000");
        for ms in [951_782_400_000u64, 4_102_444_799_999, 1_709_164_800_123] {
            assert_eq!(parse_stamp(&stamp(ms)), Some(ms), "{}", stamp(ms));
        }
        assert_eq!(stamp(951_782_400_000), "2000-02-29 00-00-00-000");
        assert!(parse_stamp("2026-13-08 21-14-03-120").is_none());
        assert!(parse_stamp("not a stamp").is_none());
    }
}
