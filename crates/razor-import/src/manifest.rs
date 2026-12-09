//! The import manifest: `Razor Import Manifest.jsonl` next to the copied files, one JSON line per
//! file, appended as each copy finishes (so a crash or a yanked cable loses nothing already
//! verified). A later line for the same file replaces an earlier one. Every manifest under the
//! media root together is the `ManifestIndex`, which is how a new import knows what's already in.

use crate::date::LocalDateTime;
use crate::device::{DeviceItem, ItemKind};
use anyhow::Context;
use razor_core::MediaInfo;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MANIFEST_NAME: &str = "Razor Import Manifest.jsonl";

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateSource {
    /// From the file itself (QuickTime creation date, EXIF).
    Metadata,
    /// From the device's listing.
    Device,
    /// Only the month, from an iPhone month folder.
    Folder,
    #[default]
    Unknown,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    Passed,
    Failed,
    #[default]
    Skipped,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Verified {
    /// The copy read back from disk matches what streamed off the device.
    pub checksum: Check,
    /// ffprobe opens it.
    pub opens: Check,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_error: Option<String>,
}

/// One copied file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// File name in the manifest's folder.
    pub file: String,
    /// "Apple iPhone".
    pub device: String,
    /// Path on the device below the device: `Internal Storage\202612_a\IMG_0001.MOV`.
    pub source_path: String,
    pub source_name: String,
    /// Size the device listed (None when it didn't say).
    #[serde(default)]
    pub source_size: Option<u64>,
    /// Date the device listed.
    #[serde(default)]
    pub source_date: Option<LocalDateTime>,
    /// `2026-12` from an iPhone month folder.
    #[serde(default)]
    pub folder_month: Option<String>,
    pub size: u64,
    /// `xxh3-128:...` of the copy.
    pub hash: String,
    pub kind: ItemKind,
    #[serde(default)]
    pub codec: Option<String>,
    /// Seconds.
    #[serde(default)]
    pub duration: Option<f64>,
    /// Upright size (rotation applied).
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// When it was shot, local time.
    #[serde(default)]
    pub date: Option<LocalDateTime>,
    #[serde(default)]
    pub date_source: DateSource,
    #[serde(default)]
    pub camera: Option<String>,
    pub imported_at: LocalDateTime,
    #[serde(default)]
    pub verified: Verified,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Set when this looks like a converted copy of another file (same name, H.264 next to an
    /// HEVC original). Ingest leaves these out.
    #[serde(default)]
    pub converted_copy_of: Option<String>,
    /// Everything ffprobe found, ready for `Project::ingest_media`.
    #[serde(default)]
    pub info: Option<MediaInfo>,
}

impl ManifestEntry {
    /// The bin this file goes in: the day it was shot, else the month folder's month.
    pub fn bin_date(&self) -> Option<String> {
        match self.date_source {
            DateSource::Metadata | DateSource::Device => self.date.map(|d| d.date().to_string()),
            _ => self.folder_month.clone(),
        }
    }
}

/// One folder's manifest.
#[derive(Clone, Debug)]
pub struct Manifest {
    pub dir: PathBuf,
    pub entries: Vec<ManifestEntry>,
}

impl Manifest {
    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join(MANIFEST_NAME)
    }

    pub fn path(&self) -> PathBuf {
        Manifest::path_in(&self.dir)
    }

    /// Read a folder's manifest. No file means no entries; a broken last line (a crash while
    /// writing it) is ignored.
    pub fn load(dir: &Path) -> anyhow::Result<Manifest> {
        let p = Manifest::path_in(dir);
        let mut m = Manifest { dir: dir.to_path_buf(), entries: Vec::new() };
        // Lossy: a line torn inside a multi-byte character (a crash mid-write) must cost only
        // that line, not make the whole manifest unreadable.
        let text = match std::fs::read(&p) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(m),
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        };
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            if let Ok(e) = serde_json::from_str::<ManifestEntry>(line) {
                m.put(e);
            }
        }
        Ok(m)
    }

    fn put(&mut self, e: ManifestEntry) {
        match self.entries.iter_mut().find(|x| x.file.eq_ignore_ascii_case(&e.file)) {
            Some(x) => *x = e,
            None => self.entries.push(e),
        }
    }

    /// Add or replace an entry and append it to the file right away.
    pub fn append(&mut self, e: ManifestEntry) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut line = serde_json::to_string(&e)?;
        line.push('\n');
        let p = self.path();
        let mut f = std::fs::OpenOptions::new().create(true).read(true).append(true).open(&p).with_context(|| format!("writing {}", p.display()))?;
        if !ends_with_newline(&mut f)? {
            // A crash left half a line: end it, or this line joins it and is lost on load.
            line.insert(0, '\n');
        }
        f.write_all(line.as_bytes())?;
        f.sync_data()?;
        self.put(e);
        Ok(())
    }

    pub fn entry(&self, file: &str) -> Option<&ManifestEntry> {
        self.entries.iter().find(|e| e.file.eq_ignore_ascii_case(file))
    }
}

/// True when the file is empty or its last byte is a newline.
pub(crate) fn ends_with_newline(f: &mut std::fs::File) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    if f.metadata()?.len() == 0 {
        return Ok(true);
    }
    f.seek(SeekFrom::End(-1))?;
    let mut b = [0u8; 1];
    f.read_exact(&mut b)?;
    Ok(b[0] == b'\n')
}

/// Every import manifest under the media root, for skipping what's already been copied.
/// Entries whose file is gone from disk don't count (deleting a copy lets it import again).
#[derive(Clone, Debug, Default)]
pub struct ManifestIndex {
    entries: Vec<(PathBuf, ManifestEntry)>,
    by_hash: HashMap<String, usize>,
    by_name: HashMap<String, Vec<usize>>,
}

impl ManifestIndex {
    /// Manifests in `root` and each folder directly inside it.
    pub fn load(root: &Path) -> ManifestIndex {
        let mut ix = ManifestIndex::default();
        let mut dirs = vec![root.to_path_buf()];
        if let Ok(rd) = std::fs::read_dir(root) {
            dirs.extend(rd.flatten().filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false)).map(|e| e.path()));
        }
        for d in dirs {
            ix.add_dir(&d);
        }
        ix
    }

    /// Add one folder's manifest (a destination outside the media root, say).
    pub fn add_dir(&mut self, dir: &Path) {
        if self.entries.iter().any(|(d, _)| d == dir) {
            return;
        }
        if let Ok(m) = Manifest::load(dir) {
            for e in m.entries {
                if dir.join(&e.file).is_file() {
                    self.add(dir, e);
                }
            }
        }
    }

    pub fn add(&mut self, dir: &Path, e: ManifestEntry) {
        let i = self.entries.len();
        self.by_hash.entry(e.hash.clone()).or_insert(i);
        self.by_name.entry(e.source_name.to_lowercase()).or_default().push(i);
        self.entries.push((dir.to_path_buf(), e));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// An imported file with these exact bytes.
    pub fn find_hash(&self, hash: &str) -> Option<(&Path, &ManifestEntry)> {
        self.by_hash.get(hash).map(|&i| (self.entries[i].0.as_path(), &self.entries[i].1))
    }

    /// The copy of a device item an earlier import made, judged before copying: same name, same
    /// size (when the device lists sizes; when it doesn't, the same folder on the device), and
    /// the same date (the device's date when both have one, else the month folder).
    pub fn find_item(&self, item: &DeviceItem) -> Option<(&Path, &ManifestEntry)> {
        let month = item.folder_month.map(|(y, m)| format!("{y:04}-{m:02}"));
        self.by_name.get(&item.node.name.to_lowercase())?.iter().map(|&i| (&self.entries[i].0, &self.entries[i].1)).find_map(|(dir, e)| {
            let size_ok = match item.node.size {
                Some(s) => e.source_size.unwrap_or(e.size) == s,
                None => e.source_path.eq_ignore_ascii_case(&item.path),
            };
            let date_ok = match (item.node.date, e.source_date) {
                (Some(a), Some(b)) => a == b,
                _ => month.is_none() || e.folder_month.is_none() || month == e.folder_month,
            };
            (size_ok && date_ok).then_some((dir.as_path(), e))
        })
    }

    pub fn entries(&self) -> impl Iterator<Item = (&Path, &ManifestEntry)> {
        self.entries.iter().map(|(d, e)| (d.as_path(), e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    fn entry(file: &str) -> ManifestEntry {
        ManifestEntry {
            file: file.into(),
            device: "Baron\u{2019}s iPhone".into(),
            source_path: format!("Internal Storage/202612_a/{file}"),
            source_name: file.into(),
            source_size: None,
            source_date: None,
            folder_month: Some("2026-12".into()),
            size: 10,
            hash: format!("xxh3-128:{file}"),
            kind: ItemKind::Video,
            codec: None,
            duration: None,
            width: None,
            height: None,
            date: None,
            date_source: DateSource::Folder,
            camera: None,
            imported_at: LocalDateTime::parse_iso("2026-12-08T10:00:00").unwrap().0,
            verified: Verified::default(),
            warnings: vec![],
            converted_copy_of: None,
            info: None,
        }
    }

    /// Append the first half of an entry's line, the way a crash or power cut mid-write leaves it.
    fn torn(m: &Manifest, e: &ManifestEntry, cut: impl Fn(&str) -> usize) {
        let full = serde_json::to_string(e).unwrap();
        let mut f = std::fs::OpenOptions::new().append(true).open(m.path()).unwrap();
        f.write_all(&full.as_bytes()[..cut(&full)]).unwrap();
    }

    #[test]
    fn a_line_appended_after_a_torn_one_survives() {
        let dir = scratch("manifest-torn");
        let mut m = Manifest::load(&dir).unwrap();
        m.append(entry("IMG_0001.MOV")).unwrap();
        torn(&m, &entry("IMG_0002.MOV"), |s| s.len() / 2);
        // The next import picks up and records the next file.
        let mut m = Manifest::load(&dir).unwrap();
        assert_eq!(m.entries.len(), 1);
        m.append(entry("IMG_0003.MOV")).unwrap();
        let again = Manifest::load(&dir).unwrap();
        let files: Vec<&str> = again.entries.iter().map(|e| e.file.as_str()).collect();
        assert_eq!(files, ["IMG_0001.MOV", "IMG_0003.MOV"]);
    }

    #[test]
    fn a_line_torn_inside_a_non_ascii_character_loses_only_that_line() {
        // iPhones are named "Baron's iPhone" with a curly apostrophe: three bytes in UTF-8. A
        // crash between them leaves a file that isn't valid UTF-8.
        let dir = scratch("manifest-utf8");
        let mut m = Manifest::load(&dir).unwrap();
        m.append(entry("IMG_0001.MOV")).unwrap();
        torn(&m, &entry("IMG_0002.MOV"), |s| s.find('\u{2019}').unwrap() + 1);
        let m = Manifest::load(&dir).expect("a torn last line is ignored, not fatal");
        assert_eq!(m.entries.len(), 1);
        std::fs::write(dir.join("IMG_0001.MOV"), b"x").unwrap();
        let mut ix = ManifestIndex::default();
        ix.add_dir(&dir);
        assert_eq!(ix.len(), 1, "the index still knows what's imported");
    }
}
