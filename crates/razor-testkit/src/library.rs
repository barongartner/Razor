//! The media library: where it lives, the manifest, and lookups.
//!
//! Layout under the root:
//!
//! | Folder | What |
//! |---|---|
//! | `video/` | Phone, camera and intermediate codecs, alpha, talking head, green screen, shake, cuts |
//! | `multicam/` | Four angles of one event with shared audio at known offsets |
//! | `audio/` | WAV 24-bit, MP3, FLAC, AAC, 5.1, the talking head voice |
//! | `stills/` | PNG, JPEG (one with EXIF orientation), WebP, AVIF, HEIC |
//! | `truth/` | Ground truth JSON for the clips above (also compiled into this crate) |
//! | `real/` | Short stream-copied pieces of Baron's own footage (never edited) |
//! | `manifest.json` | Every synthetic file: ffprobe facts, designed expectations, `MediaInfo` |
//! | `manifest-real.json` | Index of Baron's real footage (read-only probe, nothing copied) |
//!
//! The library is built by `gen/generate.sh` on the render helper (plus `gen/speech.ps1` and a
//! Pillow step on Windows), and `cargo run -p razor-testkit --bin testkit-manifest` probes it,
//! checks every file against its spec and writes both manifests.

use razor_core::{MediaInfo, MediaKind};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Overrides the library root.
pub const ENV_ROOT: &str = "RAZOR_TEST_LIBRARY";
pub const MANIFEST_FILE: &str = "manifest.json";
pub const REAL_MANIFEST_FILE: &str = "manifest-real.json";

/// Copy of `<root>/manifest.json` kept in the crate, so demo projects build anywhere.
pub(crate) const EMBEDDED_MANIFEST: &str = include_str!("../manifest.json");

/// Library root: `$RAZOR_TEST_LIBRARY`, else `F:\Space\Razor\TestMedia\Library` on Windows and
/// `~/razor/testkit/Library` elsewhere (the render helper keeps its own copy there).
pub fn root() -> PathBuf {
    if let Some(r) = std::env::var_os(ENV_ROOT) {
        return PathBuf::from(r);
    }
    if cfg!(windows) {
        PathBuf::from(r"F:\Space\Razor\TestMedia\Library")
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        home.join("razor").join("testkit").join("Library")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    /// Date the manifest was written.
    pub generated: String,
    #[serde(default)]
    pub note: String,
    /// Total bytes of every asset.
    #[serde(default)]
    pub total_bytes: u64,
    pub assets: Vec<Asset>,
}

/// One library file: what it is, what ffprobe sees, what it was built to be, and the
/// `MediaInfo` a correct importer should produce for it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asset {
    pub id: String,
    /// Relative to the root, forward slashes.
    pub file: String,
    /// What it is and what it's for, in a sentence or two.
    pub what: String,
    pub kind: MediaKind,
    #[serde(default)]
    pub tags: Vec<String>,
    /// File extension, lowercase (`mov`, `mp4`, `wav`).
    pub container: String,
    pub size_bytes: u64,
    /// Seconds (container duration). 0 for stills.
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub video: Option<VideoFacts>,
    #[serde(default)]
    pub audio: Vec<AudioFacts>,
    #[serde(default)]
    pub timecode: Option<String>,
    #[serde(default)]
    pub creation_time: Option<String>,
    /// What the file was designed to be. The manifest tool checks every key here against the
    /// probe (except `design`, which holds facts ffprobe can't see, like a tempo).
    #[serde(default)]
    pub expected: serde_json::Value,
    /// Ground truth files, relative to the root (`truth/...`).
    #[serde(default)]
    pub truth: Vec<String>,
    /// What a correct importer reads from this file.
    pub media_info: MediaInfo,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VideoFacts {
    pub index: u32,
    pub codec: String,
    #[serde(default)]
    pub profile: String,
    pub pix_fmt: String,
    pub bit_depth: u8,
    /// Stored size.
    pub width: u32,
    pub height: u32,
    /// Upright size after rotation and sample aspect ratio.
    pub display_width: u32,
    pub display_height: u32,
    /// Sample aspect ratio, `num:den`.
    pub sar: String,
    /// Nominal rate as a fraction (`30000/1001`).
    pub fps: String,
    pub fps_value: f64,
    /// Average rate (frames / duration).
    pub avg_fps: f64,
    pub vfr: bool,
    /// Frames (packets) in the stream; 1 for stills.
    pub frames: u64,
    /// Degrees clockwise to turn the stored picture upright (razor_core convention). From the
    /// display matrix, or EXIF orientation for JPEG.
    pub rotation: i32,
    pub has_alpha: bool,
    #[serde(default)]
    pub color_primaries: String,
    #[serde(default)]
    pub color_transfer: String,
    #[serde(default)]
    pub color_matrix: String,
    #[serde(default)]
    pub full_range: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioFacts {
    pub index: u32,
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u16,
    #[serde(default)]
    pub layout: String,
    #[serde(default)]
    pub sample_fmt: String,
    #[serde(default)]
    pub title: String,
}

impl Manifest {
    pub fn get(&self, id: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.id == id)
    }
    pub fn with_tag<'a>(&'a self, tag: &'a str) -> impl Iterator<Item = &'a Asset> + 'a {
        self.assets.iter().filter(move |a| a.tags.iter().any(|t| t == tag))
    }
    pub fn of_kind(&self, kind: MediaKind) -> impl Iterator<Item = &Asset> {
        self.assets.iter().filter(move |a| a.kind == kind)
    }
}

impl Asset {
    /// Display name the way Razor's bin shows it: the file name without its extension.
    pub fn name(&self) -> String {
        let f = self.file.rsplit('/').next().unwrap_or(&self.file);
        f.rsplit_once('.').map(|(a, _)| a).unwrap_or(f).to_string()
    }
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }
    /// A value from `expected.design` (designed facts such as `bpm`).
    pub fn design(&self, key: &str) -> Option<&serde_json::Value> {
        self.expected.get("design").and_then(|d| d.get(key))
    }
}

/// The library on this machine (only when `<root>/manifest.json` exists).
pub struct Library {
    root: PathBuf,
    manifest: Manifest,
}

impl Library {
    pub fn open(root: impl Into<PathBuf>) -> Option<Library> {
        let root = root.into();
        let s = std::fs::read_to_string(root.join(MANIFEST_FILE)).ok()?;
        let manifest = serde_json::from_str(&s).ok()?;
        Some(Library { root, manifest })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn get(&self, id: &str) -> Option<&Asset> {
        self.manifest.get(id)
    }
    /// Absolute path of an asset, whether or not the file is there.
    pub fn asset_path(&self, a: &Asset) -> PathBuf {
        join(&self.root, &a.file)
    }
    /// Absolute path of an asset when its file exists.
    pub fn path(&self, id: &str) -> Option<PathBuf> {
        let p = self.asset_path(self.get(id)?);
        p.is_file().then_some(p)
    }
    /// Absolute path of a file under the root (`truth/...`, `real/...`).
    pub fn file(&self, rel: &str) -> PathBuf {
        join(&self.root, rel)
    }
    /// Index of Baron's real footage, when it has been built.
    pub fn real(&self) -> Option<RealManifest> {
        let s = std::fs::read_to_string(self.root.join(REAL_MANIFEST_FILE)).ok()?;
        serde_json::from_str(&s).ok()
    }
    /// Short real clips copied into `real/` (stream copies, under 20 s each).
    pub fn real_clips(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(self.root.join("real"))
            .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file()).collect())
            .unwrap_or_default();
        v.sort();
        v
    }
}

/// Join a forward-slash relative path onto a root with the platform separator.
pub fn join(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in rel.split('/') {
        p.push(part);
    }
    p
}

/// The library at [`root()`], loaded once. None when it isn't on this machine.
pub fn library() -> Option<&'static Library> {
    static LIB: OnceLock<Option<Library>> = OnceLock::new();
    LIB.get_or_init(|| Library::open(root())).as_ref()
}

/// The manifest: the library's own when it's here, else the copy compiled into this crate.
pub fn manifest() -> &'static Manifest {
    static EMB: OnceLock<Manifest> = OnceLock::new();
    match library() {
        Some(l) => l.manifest(),
        None => EMB.get_or_init(|| serde_json::from_str(EMBEDDED_MANIFEST).expect("embedded manifest parses")),
    }
}

/// A manifest entry (works without the library).
pub fn asset(id: &str) -> Option<&'static Asset> {
    manifest().get(id)
}

/// Path of a library file when the library and the file are on this machine.
pub fn media_path(id: &str) -> Option<PathBuf> {
    library()?.path(id)
}

/// Where an asset's file is (or would be) on this machine.
pub fn expected_path(a: &Asset) -> PathBuf {
    match library() {
        Some(l) => l.asset_path(a),
        None => join(&root(), &a.file),
    }
}

/// `manifest-real.json`: what's in Baron's footage folders, probed read-only.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RealManifest {
    pub generated: String,
    pub folders: Vec<String>,
    pub summary: serde_json::Value,
    pub files: Vec<RealFile>,
    /// The short clips copied into `real/` and where each came from.
    #[serde(default)]
    pub copied: Vec<RealCopy>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RealFile {
    pub path: String,
    pub kind: String,
    pub ext: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub video: Option<VideoFacts>,
    #[serde(default)]
    pub audio: Vec<AudioFacts>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub creation_time: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RealCopy {
    pub file: String,
    pub source: String,
    pub why: String,
    pub start: f64,
    pub seconds: f64,
}
