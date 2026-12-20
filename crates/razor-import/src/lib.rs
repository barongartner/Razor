//! Getting footage into Razor without the iCloud mess.
//!
//! - **Phone and camera import** (`device`, `shell`, `import`): an iPhone plugged in over USB
//!   (after tapping Trust) shows up in the Shell namespace under This PC as "Apple iPhone", with
//!   photos and videos in month folders (`Internal Storage\202612_a\IMG_0001.MOV`). Other MTP
//!   and PTP phones and cameras show up the same way, usually with a `DCIM` folder. `scan` lists
//!   the folders and items, `plan` picks what to copy (a date range, chosen items, or all of it)
//!   and skips what an earlier import already brought in, and `run` copies the originals to a
//!   folder on F: with progress and cancel. The device is only ever read: nothing here deletes,
//!   renames or writes anything on it.
//! - **Verification** (`hash`, `probe`, `manifest`): every copy is hashed (XXH3-128) while it
//!   streams off the device, read back from disk and hashed again, then opened with ffprobe for
//!   codec, duration and the capture date. The result goes in `Razor Import Manifest.jsonl` next
//!   to the files, one line per file, which is what the next import reads to skip duplicates.
//! - **Card and folder offload** (`clone`): copies a folder (SD card, external drive) to one or
//!   more destinations in one read pass, verifies every copy by checksum, resumes where it
//!   stopped, and writes a report next to the files.
//! - **Into the project**: `import::ingest_files` turns a finished import into
//!   `razor_core::ops::IngestFile`s for `Project::ingest_media` (razor-core `ops/ingest.rs`),
//!   which files them in date bins with a marker holding the original device path and returns
//!   the MediaIds that need proxies and transcripts.
//!
//! Everything here blocks. Run it on a worker thread; `ShellDevice` must stay on the thread
//! that opened it (Shell COM objects live in that thread's apartment).

pub mod clone;
pub mod cloud;
pub mod date;
pub mod device;
pub mod exif;
pub mod folder;
pub mod hash;
pub mod import;
pub mod preview;
pub mod manifest;
pub mod probe;
#[cfg(windows)]
pub mod shell;

pub use clone::{clone_folder, CloneOptions, CloneReport};
pub use date::{DateRange, LocalDateTime, Ymd};
pub use device::{scan, DeviceFolder, DeviceItem, DeviceListing, DeviceSource, ItemKind, Node};
pub use folder::FolderDevice;
pub use import::{default_dest, import_all, ingest_files, plan, run, ImportOptions, ImportPlan, ImportReport, Selection, SkipReason, Skipped};
pub use manifest::{Manifest, ManifestEntry, ManifestIndex};
pub use probe::{FfprobeCli, ProbeInfo, Prober};
#[cfg(windows)]
pub use shell::{list_devices, DeviceSummary, ShellDevice};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Where imports land unless the caller picks somewhere else: one folder per device and day.
pub const MEDIA_ROOT: &str = r"F:\Space\Razor\Media";

/// Suffix of a file still being written. Finished files are renamed off it, so a crash never
/// leaves a half file under its real name.
pub const PART_SUFFIX: &str = ".razor-part";

/// Stops a running import or clone at the next chunk. Clone it into the UI's Cancel button.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> CancelToken {
        CancelToken::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// What a long job is doing right now.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Scanning,
    Copying,
    Verifying,
    Probing,
    Done,
}

/// Progress of an import or clone. Sent after every chunk (a few MB), so the UI can drive a bar
/// straight from it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Progress {
    pub phase: Phase,
    /// Index of the current file (0-based).
    pub item: usize,
    pub items: usize,
    pub name: String,
    pub item_bytes: u64,
    /// None when the device doesn't say how big the file is (an iPhone lists 0 for everything).
    pub item_size: Option<u64>,
    /// Bytes copied so far across every file.
    pub done_bytes: u64,
    /// None unless every file's size is known up front.
    pub total_bytes: Option<u64>,
}

impl Progress {
    /// 0.0 to 1.0: by bytes when the total is known, otherwise by files.
    pub fn fraction(&self) -> f64 {
        if self.phase == Phase::Done {
            return 1.0;
        }
        match self.total_bytes {
            Some(t) if t > 0 => (self.done_bytes as f64 / t as f64).min(1.0),
            _ if self.items > 0 => {
                let part = match self.item_size {
                    Some(s) if s > 0 => (self.item_bytes as f64 / s as f64).min(1.0),
                    _ => 0.0,
                };
                ((self.item as f64 + part) / self.items as f64).min(1.0)
            }
            _ => 0.0,
        }
    }
}

#[cfg(test)]
pub(crate) mod testutil;
