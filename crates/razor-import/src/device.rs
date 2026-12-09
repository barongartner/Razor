//! What a phone or camera looks like to the importer, and `scan`, which lists its media.
//!
//! A `DeviceSource` is a read-only tree of folders and files: `ShellDevice` (a real phone through
//! the Shell namespace) and `FolderDevice` (a folder on disk: SD cards, mounted cameras, and the
//! fake phone the tests use). `scan` walks it the way phones lay things out:
//!
//! - iPhone: `Internal Storage\202612_a\IMG_0001.MOV`. Month folders, no DCIM.
//! - Android and cameras: `<storage>\DCIM\Camera\...` or `DCIM\100CANON\...`.
//! - Anything else: the first couple of levels, keeping folders that hold media.

use crate::date::{DateRange, LocalDateTime, Ymd};
use crate::CancelToken;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

/// One entry on a device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// How the source opens it again: a path on disk, or a Shell parsing name for a phone.
    pub id: String,
    /// The file or folder name as the device has it (`IMG_0001.MOV`).
    pub name: String,
    pub is_folder: bool,
    /// None when the device doesn't say. An iPhone lists 0 for every file; that's normal.
    pub size: Option<u64>,
    /// The device's own date for it (capture or creation), local time.
    pub date: Option<LocalDateTime>,
}

/// A read-only tree of folders and files. Nothing on this trait can change the device.
pub trait DeviceSource {
    /// "Apple iPhone".
    fn name(&self) -> &str;
    fn root(&self) -> anyhow::Result<Node>;
    fn children(&self, folder: &Node) -> anyhow::Result<Vec<Node>>;
    /// Read a file's bytes from the start.
    fn open(&self, file: &Node) -> anyhow::Result<Box<dyn Read + '_>>;
    /// Copy a file to `dest` another way, for sources whose files can't be streamed. `progress`
    /// gets bytes written so far. The default says it can't.
    fn copy_to(&self, file: &Node, dest: &Path, progress: &mut dyn FnMut(u64), cancel: &CancelToken) -> anyhow::Result<()> {
        let _ = (file, dest, progress, cancel);
        anyhow::bail!("{} can only be read as a stream", self.name())
    }
    /// An iPhone or iPad. Their H.264 copies get flagged as probable conversions.
    fn is_apple(&self) -> bool {
        is_apple_name(self.name())
    }
}

pub(crate) fn is_apple_name(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("iphone") || n.contains("ipad") || n.contains("apple")
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Video,
    Photo,
    Audio,
    /// Edit and metadata files that ride along with media (`.AAE`, `.XMP`, `.THM`, `.LRV`).
    Sidecar,
    Other,
}

impl ItemKind {
    pub fn of(name: &str) -> ItemKind {
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "mov" | "mp4" | "m4v" | "avi" | "mkv" | "mts" | "m2ts" | "mxf" | "3gp" | "webm" | "wmv" | "mpg" | "mpeg" | "insv" => ItemKind::Video,
            "heic" | "heif" | "hif" | "jpg" | "jpeg" | "png" | "dng" | "tif" | "tiff" | "gif" | "webp" | "avif" | "bmp" | "cr2"
            | "cr3" | "nef" | "arw" | "raf" | "rw2" | "orf" => ItemKind::Photo,
            "wav" | "mp3" | "m4a" | "aac" | "flac" | "aif" | "aiff" => ItemKind::Audio,
            "aae" | "xmp" | "thm" | "lrv" | "lrf" => ItemKind::Sidecar,
            _ => ItemKind::Other,
        }
    }
    pub fn is_media(self) -> bool {
        matches!(self, ItemKind::Video | ItemKind::Photo | ItemKind::Audio)
    }
}

/// A file found by `scan`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceItem {
    pub node: Node,
    /// Path on the device below the device itself: `Internal Storage\202612_a\IMG_0001.MOV`.
    pub path: String,
    /// The folder part of `path`.
    pub folder: String,
    pub kind: ItemKind,
    /// From an iPhone month folder name (`202612_a` is December 2026).
    pub folder_month: Option<(i32, u8)>,
    /// The motion half of a Live Photo: a video with a photo of the same name next to it.
    pub live_photo: bool,
}

/// The best date known before copying.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DateHint {
    Day(Ymd),
    Month(i32, u8),
    Unknown,
}

impl DeviceItem {
    pub fn name(&self) -> &str {
        &self.node.name
    }

    /// The device's date, unless it disagrees with the month folder the item sits in (then the
    /// device date is a transfer or edit date, and the folder is right).
    pub fn date_hint(&self) -> DateHint {
        match (self.node.date, self.folder_month) {
            (Some(d), Some((y, m))) if (d.year, d.month) != (y, m) => DateHint::Month(y, m),
            (Some(d), _) => DateHint::Day(d.date()),
            (None, Some((y, m))) => DateHint::Month(y, m),
            (None, None) => DateHint::Unknown,
        }
    }

    /// Could this item be in `range`? Unknown dates could be. A device's date gets a day of
    /// slack either side (some drivers report local time as UTC); the file's own date, read
    /// after copying, has the final say.
    pub fn may_be_in(&self, range: &DateRange) -> bool {
        match self.date_hint() {
            DateHint::Day(d) => DateRange::new(range.from.add_days(-1), range.to.add_days(1)).contains(d),
            DateHint::Month(y, m) => range.touches_month(y, m),
            DateHint::Unknown => true,
        }
    }
}

/// A folder that holds media.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceFolder {
    pub id: String,
    /// `Internal Storage\202612_a`.
    pub path: String,
    pub name: String,
    pub month: Option<(i32, u8)>,
    pub videos: usize,
    pub photos: usize,
    pub audio: usize,
    pub other: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceListing {
    pub device: String,
    pub apple: bool,
    /// Top-level storages (`Internal Storage`).
    pub storages: Vec<String>,
    pub folders: Vec<DeviceFolder>,
    pub items: Vec<DeviceItem>,
    /// Things the person should know (phone locked, listing cut short).
    pub notes: Vec<String>,
}

impl DeviceListing {
    pub fn item(&self, path: &str) -> Option<&DeviceItem> {
        self.items.iter().find(|i| i.path.eq_ignore_ascii_case(path))
    }
}

/// `202612_a` -> (2026, 12).
pub fn month_folder(name: &str) -> Option<(i32, u8)> {
    let b = name.as_bytes();
    if b.len() < 6 || !b[..6].iter().all(u8::is_ascii_digit) || (b.len() > 6 && b[6] != b'_') {
        return None;
    }
    let y: i32 = name[..4].parse().ok()?;
    let m: u8 = name[4..6].parse().ok()?;
    ((1990..=2100).contains(&y) && (1..=12).contains(&m)).then_some((y, m))
}

fn skip_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with('.') || n == "system volume information" || n == "$recycle.bin" || n == "thumbs.db" || n == "desktop.ini" || n.ends_with(crate::PART_SUFFIX)
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() { b.to_string() } else { format!("{a}\\{b}") }
}

/// Stop walking after this many entries, so a whole Android phone doesn't get crawled.
pub const SCAN_LIMIT: usize = 100_000;

struct Walk<'a> {
    dev: &'a dyn DeviceSource,
    seen: usize,
    out: DeviceListing,
}

impl Walk<'_> {
    fn children(&mut self, n: &Node) -> anyhow::Result<Vec<Node>> {
        let mut kids = self.dev.children(n)?;
        kids.retain(|k| !skip_name(&k.name));
        kids.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        self.seen += kids.len();
        Ok(kids)
    }

    /// Record the files of a folder whose children are already listed.
    fn files(&mut self, folder: &Node, path: &str, kids: &[Node]) {
        let month = month_folder(&folder.name);
        let files: Vec<&Node> = kids.iter().filter(|k| !k.is_folder).collect();
        if files.is_empty() {
            return;
        }
        let stills: HashSet<String> = files
            .iter()
            .filter(|f| ItemKind::of(&f.name) == ItemKind::Photo)
            .map(|f| stem(&f.name).to_lowercase())
            .collect();
        let mut df = DeviceFolder { id: folder.id.clone(), path: path.to_string(), name: folder.name.clone(), month, videos: 0, photos: 0, audio: 0, other: 0 };
        for f in files {
            let kind = ItemKind::of(&f.name);
            match kind {
                ItemKind::Video => df.videos += 1,
                ItemKind::Photo => df.photos += 1,
                ItemKind::Audio => df.audio += 1,
                _ => df.other += 1,
            }
            self.out.items.push(DeviceItem {
                node: f.clone(),
                path: join(path, &f.name),
                folder: path.to_string(),
                kind,
                folder_month: month,
                live_photo: kind == ItemKind::Video && stills.contains(&stem(&f.name).to_lowercase()),
            });
        }
        self.out.folders.push(df);
    }

    fn walk(&mut self, folder: &Node, path: &str, depth: usize) -> anyhow::Result<()> {
        if self.seen > SCAN_LIMIT {
            return Ok(());
        }
        let kids = self.children(folder)?;
        self.files(folder, path, &kids);
        if depth > 0 {
            for k in kids.iter().filter(|k| k.is_folder) {
                self.walk(k, &join(path, &k.name), depth - 1)?;
            }
        }
        Ok(())
    }

    fn storage(&mut self, st: &Node, path: &str) -> anyhow::Result<()> {
        let kids = self.children(st)?;
        let months: Vec<&Node> = kids.iter().filter(|k| k.is_folder && month_folder(&k.name).is_some()).collect();
        let dcim = kids.iter().find(|k| k.is_folder && k.name.eq_ignore_ascii_case("DCIM"));
        for m in &months {
            self.walk(m, &join(path, &m.name), 0)?;
        }
        if let Some(d) = dcim {
            self.walk(d, &join(path, &d.name), 3)?;
        }
        if months.is_empty() && dcim.is_none() {
            self.files(st, path, &kids);
            for k in kids.iter().filter(|k| k.is_folder) {
                self.walk(k, &join(path, &k.name), 1)?;
            }
        }
        Ok(())
    }
}

/// List every media folder and file on a device. Reads only.
pub fn scan(dev: &dyn DeviceSource) -> anyhow::Result<DeviceListing> {
    let root = dev.root()?;
    let mut w = Walk {
        dev,
        seen: 0,
        out: DeviceListing { device: dev.name().to_string(), apple: dev.is_apple(), storages: vec![], folders: vec![], items: vec![], notes: vec![] },
    };
    let top = w.children(&root)?;
    let storages: Vec<&Node> = top.iter().filter(|k| k.is_folder).collect();
    if top.iter().any(|k| !k.is_folder) || storages.iter().any(|s| month_folder(&s.name).is_some() || s.name.eq_ignore_ascii_case("DCIM")) {
        // Pointed straight at a storage (an SD card root, or a folder of month folders).
        w.storage(&root, "")?;
    } else {
        for s in storages {
            w.out.storages.push(s.name.clone());
            w.storage(s, &s.name)?;
        }
    }
    if top.is_empty() {
        w.out.notes.push(if w.out.apple {
            "The iPhone shows no storage. Unlock it, tap Trust on the phone, and keep it unlocked while it lists.".to_string()
        } else {
            "The device shows no storage. Unlock it and set USB to file transfer.".to_string()
        });
    } else if w.out.items.is_empty() {
        w.out.notes.push("No photos or videos found.".to_string());
    }
    if w.seen > SCAN_LIMIT {
        w.out.notes.push(format!("Stopped listing after {SCAN_LIMIT} entries."));
    }
    w.out.items.sort_by(|a, b| {
        (a.folder_month, a.folder.to_lowercase(), a.node.name.to_lowercase()).cmp(&(b.folder_month, b.folder.to_lowercase(), b.node.name.to_lowercase()))
    });
    Ok(w.out)
}

pub(crate) fn stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_months() {
        assert_eq!(ItemKind::of("IMG_0001.MOV"), ItemKind::Video);
        assert_eq!(ItemKind::of("IMG_0001.HEIC"), ItemKind::Photo);
        assert_eq!(ItemKind::of("IMG_0001.AAE"), ItemKind::Sidecar);
        assert_eq!(ItemKind::of("README"), ItemKind::Other);
        assert_eq!(month_folder("202612_a"), Some((2026, 12)));
        assert_eq!(month_folder("202611"), Some((2026, 11)));
        assert_eq!(month_folder("202613_a"), None);
        assert_eq!(month_folder("100APPLE"), None);
        assert_eq!(month_folder("2026121"), None);
    }

    #[test]
    fn date_hint_trusts_the_folder_over_a_stray_device_date() {
        let mut it = DeviceItem {
            node: Node { id: "x".into(), name: "IMG_0001.MOV".into(), is_folder: false, size: None, date: None },
            path: r"Internal Storage\202612_a\IMG_0001.MOV".into(),
            folder: r"Internal Storage\202612_a".into(),
            kind: ItemKind::Video,
            folder_month: Some((2026, 12)),
            live_photo: false,
        };
        assert_eq!(it.date_hint(), DateHint::Month(2026, 12));
        it.node.date = LocalDateTime::parse_iso("2026-12-05T10:00:00").map(|x| x.0);
        assert_eq!(it.date_hint(), DateHint::Day(Ymd::new(2026, 12, 5)));
        it.node.date = LocalDateTime::parse_iso("2027-01-02T10:00:00").map(|x| x.0);
        assert_eq!(it.date_hint(), DateHint::Month(2026, 12));
        assert!(it.may_be_in(&DateRange::day(Ymd::new(2026, 12, 25))));
        assert!(!it.may_be_in(&DateRange::day(Ymd::new(2026, 11, 25))));
    }
}
