//! razor-media's in-process probe behind the two probe traits other crates take:
//! `razor_interchange::MediaProbe` (timeline imports) and `razor_import::Prober` (phone and card
//! imports). No ffprobe process per file.

use razor_core::{MediaInfo, MediaKind, Time};
use razor_import::date::{LocalDateTime, utc_to_local};
use razor_import::device::ItemKind;
use razor_import::{ProbeInfo, Prober};
use razor_interchange::MediaProbe;
use std::path::Path;

/// razor-media's probe. Stateless; use `&MediaProber` wherever a probe is asked for.
#[derive(Copy, Clone, Debug, Default)]
pub struct MediaProber;

impl MediaProbe for MediaProber {
    fn probe(&self, path: &str) -> Option<MediaInfo> {
        razor_media::probe(Path::new(path)).ok()
    }
}

/// Make and model from the container tags: "Apple iPhone 17".
fn camera(path: &Path) -> Option<String> {
    razor_media::ensure_init();
    let input = ffmpeg_next::format::input(path).ok()?;
    let md = input.metadata();
    let make = md.get("com.apple.quicktime.make").or_else(|| md.get("make")).map(str::trim).filter(|s| !s.is_empty());
    let model = md.get("com.apple.quicktime.model").or_else(|| md.get("model")).map(str::trim).filter(|s| !s.is_empty());
    match (make, model) {
        (Some(a), Some(b)) if b.starts_with(a) => Some(b.to_string()),
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (a, b) => a.or(b).map(String::from),
    }
}

/// Capture time, local to where it was shot (Apple's creationdate carries its own offset; a
/// UTC creation_time turns into this PC's local time). Zeroed and 1904/1970 dates are ignored.
fn created(info: &MediaInfo) -> Option<LocalDateTime> {
    let (t, utc) = LocalDateTime::parse_iso(info.creation_time.as_deref()?)?;
    (t.year >= 1990).then(|| if utc { utc_to_local(t) } else { t })
}

impl Prober for MediaProber {
    fn probe(&self, path: &Path, kind: ItemKind) -> anyhow::Result<ProbeInfo> {
        let mut info = razor_media::probe(path)?;
        // A photo stays a still even when FFmpeg reads it as a one-frame video (HEIC).
        if kind == ItemKind::Photo && info.video.is_some() {
            info.kind = MediaKind::Image;
            info.duration = Time::MAX;
            info.audio.clear();
        }
        if info.kind != MediaKind::Image && info.duration <= Time::ZERO {
            anyhow::bail!("{} has no length", path.display());
        }
        let codec = info.video.as_ref().map(|v| v.codec.clone()).or_else(|| info.audio.first().map(|a| a.codec.clone())).filter(|c| !c.is_empty());
        let duration = (info.kind != MediaKind::Image).then(|| info.duration.secs());
        Ok(ProbeInfo { created: created(&info), camera: camera(path), codec, duration, info })
    }
}
