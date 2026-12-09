//! Ingest: files copied off a phone, camera or card (razor-import) go into the bin, one bin per
//! day they were shot, each with a marker that remembers where the original lived on the device.
//! Returns the media that needs proxies (HEVC, 10-bit, bigger than 1080p: this PC can't decode
//! those in hardware) and transcripts (anything with sound), so the app can queue both on the
//! helper.

use super::common::*;
use crate::ids::*;
use crate::media::*;
use crate::project::Project;
use crate::sequence::MarkerKind;
use crate::time::Time;
use crate::EditResult;
use serde::{Deserialize, Serialize};

/// Name of the media marker that holds a file's original path on the device.
pub const ORIGIN_MARKER: &str = "Original";

/// Name of the bin for files with no known date.
pub const UNDATED_BIN: &str = "Undated";

/// One copied file to bring into the project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IngestFile {
    /// The copy on disk.
    pub path: String,
    pub info: MediaInfo,
    /// "Apple iPhone".
    #[serde(default)]
    pub device: String,
    /// Where the original was: `Apple iPhone\Internal Storage\202612_a\IMG_0001.MOV`.
    #[serde(default)]
    pub source_path: String,
    /// The bin it goes in: the day it was shot (`2026-12-05`), or the month (`2026-12`) when
    /// only the folder says. None goes in "Undated".
    #[serde(default)]
    pub bin_date: Option<String>,
    /// Checksum of the copy (`xxh3-128:...`), kept in the marker note.
    #[serde(default)]
    pub hash: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IngestResult {
    /// One per input file, in order (the media it already had when the file was in the project).
    pub media: Vec<MediaId>,
    /// The media this ingest added.
    pub added: Vec<MediaId>,
    /// Date bins used, in order of first use.
    pub bins: Vec<BinId>,
    /// Queue proxies for these (added media only).
    pub needs_proxy: Vec<MediaId>,
    /// Queue transcripts for these (added media with sound).
    pub needs_transcript: Vec<MediaId>,
    /// Files left out and why (index into the input, reason).
    pub skipped: Vec<(usize, String)>,
}

/// True when this PC should edit from a proxy: anything but 8-bit H.264 at 1080p or smaller,
/// and any variable frame rate file (the proxy is constant rate, so frames step evenly).
/// The R7 decodes 8-bit H.264 up to 1080p in hardware and nothing else.
pub fn needs_proxy(info: &MediaInfo) -> bool {
    if info.kind != MediaKind::Video {
        return false;
    }
    let Some(v) = info.video.as_ref() else { return false };
    let codec = v.codec.to_ascii_lowercase();
    let h264 = codec == "h264" || codec == "avc1" || codec == "avc";
    let (w, h) = (v.width.max(v.height), v.width.min(v.height));
    !h264 || v.bit_depth > 8 || w > 1920 || h > 1080 || v.vfr
}

impl Project {
    /// The bin called `name` directly inside `parent`, made if there isn't one.
    fn bin_named(&mut self, name: &str, parent: Option<BinId>) -> EditResult<BinId> {
        if let Some(b) = self.bins.iter().find(|b| b.parent == parent && b.name == name) {
            return Ok(b.id);
        }
        self.add_bin(name, parent)
    }

    /// Bring copied files into the bin: one bin per date inside `parent` (made or reused), an
    /// "Original" marker at the start of each file with the device path and checksum, and the
    /// lists of what needs proxies and transcripts. A file already in the project keeps its bin
    /// and gets its marker only if it has none. Files with no length are skipped, not failed.
    pub fn ingest_media(&mut self, files: &[IngestFile], parent: Option<BinId>) -> EditResult<IngestResult> {
        if let Some(p) = parent {
            self.bins.iter().find(|b| b.id == p).ok_or_else(|| not_found(p))?;
        }
        let mut out = IngestResult::default();
        for (i, f) in files.iter().enumerate() {
            if f.info.duration <= Time::ZERO {
                out.skipped.push((i, format!("{} has no length", f.path)));
                continue;
            }
            let existing = self.media.iter().find(|m| m.path.replace('/', "\\").eq_ignore_ascii_case(&f.path.replace('/', "\\"))).map(|m| m.id);
            let bin_name = f.bin_date.as_deref().filter(|d| !d.trim().is_empty()).unwrap_or(UNDATED_BIN).to_string();
            let id = match existing {
                Some(id) => id,
                None => {
                    let bin = self.bin_named(&bin_name, parent)?;
                    if !out.bins.contains(&bin) {
                        out.bins.push(bin);
                    }
                    let id = self.import_media(&f.path, f.info.clone(), Some(bin))?;
                    out.added.push(id);
                    if needs_proxy(&f.info) {
                        out.needs_proxy.push(id);
                    }
                    if f.info.kind != MediaKind::Image && f.info.has_audio() {
                        out.needs_transcript.push(id);
                    }
                    id
                }
            };
            out.media.push(id);
            let has_origin = self.media(id).map(|m| m.markers.iter().any(|k| k.name == ORIGIN_MARKER)).unwrap_or(true);
            if !has_origin && !f.source_path.is_empty() {
                let k = self.add_media_marker(id, Time::ZERO, ORIGIN_MARKER, MarkerKind::Standard, Label::Gray)?;
                let mut note = f.source_path.clone();
                if let Some(h) = &f.hash {
                    note.push('\n');
                    note.push_str(h);
                }
                self.update_media_marker(id, k, |m| m.note = note)?;
            }
        }
        Ok(out)
    }

    /// Where a file came from, if it was ingested from a device: the first line of its
    /// "Original" marker (`Apple iPhone\Internal Storage\202612_a\IMG_0001.MOV`).
    pub fn media_origin(&self, media: MediaId) -> Option<&str> {
        let m = self.media(media)?;
        let k = m.markers.iter().find(|k| k.name == ORIGIN_MARKER)?;
        k.note.lines().next().filter(|l| !l.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use crate::time::Rate;

    fn video(codec: &str, w: u32, h: u32, depth: u8, audio: bool) -> MediaInfo {
        MediaInfo {
            kind: MediaKind::Video,
            duration: secs(6.0),
            video: Some(VideoInfo { width: w, height: h, rate: Rate::FPS_30, rotation: 90, codec: codec.into(), bit_depth: depth, ..Default::default() }),
            audio: if audio { vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }] } else { vec![] },
            container: "mov".into(),
            creation_time: None,
            timecode: None,
            file_size: 1000,
        }
    }

    fn still() -> MediaInfo {
        MediaInfo { kind: MediaKind::Image, duration: Time::MAX, audio: vec![], ..video("hevc", 4032, 3024, 8, false) }
    }

    fn file(path: &str, info: MediaInfo, date: Option<&str>) -> IngestFile {
        IngestFile {
            path: path.into(),
            info,
            device: "Apple iPhone".into(),
            source_path: format!(r"Apple iPhone\Internal Storage\202612_a\{}", path.rsplit('\\').next().unwrap()),
            bin_date: date.map(String::from),
            hash: Some("xxh3-128:00ff".into()),
        }
    }

    #[test]
    fn proxies_for_what_the_r7_cant_decode() {
        assert!(needs_proxy(&video("hevc", 1920, 1080, 8, true)));
        assert!(needs_proxy(&video("h264", 3840, 2160, 8, true)));
        assert!(needs_proxy(&video("h264", 1920, 1080, 10, true)));
        assert!(!needs_proxy(&video("h264", 1080, 1920, 8, true)), "vertical 1080p H.264 plays straight");
        assert!(!needs_proxy(&still()));
        let mut vfr = video("h264", 1080, 1920, 8, true);
        vfr.video.as_mut().unwrap().vfr = true;
        assert!(needs_proxy(&vfr), "variable rate phone clips get a constant rate proxy");
    }

    #[test]
    fn ingest_files_by_day_with_origin_markers() {
        let mut p = Project::new("ingest");
        let root = p.add_bin("Apple iPhone 2026-12-08", None).unwrap();
        let files = vec![
            file(r"F:\Space\Razor\Media\Apple iPhone 2026-12-08\IMG_0001.MOV", video("hevc", 1920, 1080, 10, true), Some("2026-12-05")),
            file(r"F:\Space\Razor\Media\Apple iPhone 2026-12-08\IMG_0002.HEIC", still(), Some("2026-12-05")),
            file(r"F:\Space\Razor\Media\Apple iPhone 2026-12-08\IMG_0003.MOV", video("h264", 1920, 1080, 8, false), Some("2026-12-06")),
            file(r"F:\Space\Razor\Media\Apple iPhone 2026-12-08\IMG_0004.MOV", video("hevc", 1920, 1080, 10, true), None),
            file(r"F:\Space\Razor\Media\Apple iPhone 2026-12-08\Broken.MOV", MediaInfo { duration: Time::ZERO, ..video("hevc", 1920, 1080, 10, true) }, None),
        ];
        let r = p.ingest_media(&files, Some(root)).unwrap();
        assert_eq!(r.media.len(), 4);
        assert_eq!(r.added, r.media);
        assert_eq!(r.skipped.len(), 1);
        let names: Vec<&str> = r.bins.iter().map(|b| p.bins.iter().find(|x| x.id == *b).unwrap().name.as_str()).collect();
        assert_eq!(names, ["2026-12-05", "2026-12-06", UNDATED_BIN]);
        assert!(r.bins.iter().all(|b| p.bins.iter().find(|x| x.id == *b).unwrap().parent == Some(root)));
        assert_eq!(p.media_in_bin(Some(r.bins[0]), false), vec![r.media[0], r.media[1]]);
        assert_eq!(r.needs_proxy, vec![r.media[0], r.media[3]]);
        assert_eq!(r.needs_transcript, vec![r.media[0], r.media[3]]);
        assert_eq!(p.media_origin(r.media[0]), Some(r"Apple iPhone\Internal Storage\202612_a\IMG_0001.MOV"));
        assert!(p.media(r.media[0]).unwrap().markers[0].note.ends_with("xxh3-128:00ff"));
        assert_valid(&p);

        // Again, with one new file: same bins, nothing doubled, no second marker.
        let mut again = files[..2].to_vec();
        again.push(file(r"F:\Space\Razor\Media\Apple iPhone 2026-12-09\IMG_0005.MOV", video("hevc", 1920, 1080, 10, true), Some("2026-12-05")));
        let bins_before = p.bins.len();
        let r2 = p.ingest_media(&again, Some(root)).unwrap();
        assert_eq!(&r2.media[..2], &r.media[..2]);
        assert_eq!(r2.added.len(), 1);
        assert_eq!(p.bins.len(), bins_before);
        assert_eq!(p.media(r.media[0]).unwrap().markers.len(), 1);
        assert_eq!(p.media(r2.added[0]).unwrap().bin, Some(r.bins[0]));
        assert_valid(&p);
    }

    #[test]
    fn ingest_undoes_as_one_step() {
        let mut p = Project::new("ingest undo");
        let mut h = crate::History::default();
        let before = p.clone();
        h.apply("Import from iPhone", &mut p, |p| p.ingest_media(&[file(r"F:\x\IMG_0001.MOV", video("hevc", 1920, 1080, 10, true), Some("2026-12-05"))], None)).unwrap();
        assert_eq!(p.media.len(), 1);
        h.undo(&mut p);
        assert_eq!(p.media, before.media);
        assert_eq!(p.bins, before.bins);
        assert!(p.ingest_media(&[], Some(BinId(9999))).is_err());
    }
}
