//! Timeline and caption interchange: CMX 3600 EDL, FCPXML 1.10, OpenTimelineIO, Premiere XML
//! (xmeml), SRT and WebVTT.
//!
//! Every timeline format goes through `model::Timeline`, a flat copy of one sequence:
//! - Export: `Timeline::from_sequence` (flattens nested and multicam clips), then the
//!   format's `write`. Each format module also has `export(project, seq, opts)`.
//! - Import: the format's `read` gives a `Timeline`, then `Timeline::build` adds it to the
//!   project as a new sequence with its media (reused when already in the bin, added offline
//!   and listed in `ImportReport::missing` when the file isn't there). Each format module has
//!   `import(text, project, opts)`. Run imports inside a `History` transaction.
//! - Captions: `captions::parse_srt` / `parse_vtt` give `Cue`s, `write_srt` / `write_vtt`
//!   write them, `captions::caption_track` wraps cues in a `CaptionTrack`.
//!
//! Media info: pass a `MediaProbe` (razor-media's probe) in `ImportOptions` to fill real
//! durations, rates and streams on import. Without one the info comes from the document and
//! the media is listed in `ImportReport::unprobed`.

pub mod captions;
pub mod edl;
pub mod fcpxml;
pub mod fileurl;
pub mod model;
pub mod otio;
pub mod timecode;
pub mod xmeml;
pub mod xml;

pub use model::*;

use anyhow::Result;
use razor_core::{Project, SequenceId};

/// Timeline formats.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Format {
    Edl,
    Fcpxml,
    Otio,
    /// Final Cut Pro 7 / Premiere Pro XML.
    Xmeml,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Edl => "edl",
            Format::Fcpxml => "fcpxml",
            Format::Otio => "otio",
            Format::Xmeml => "xml",
        }
    }
    pub fn from_extension(ext: &str) -> Option<Format> {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "edl" => Some(Format::Edl),
            "fcpxml" => Some(Format::Fcpxml),
            "otio" => Some(Format::Otio),
            "xml" => Some(Format::Xmeml),
            _ => None,
        }
    }
    /// Guess from the content when the extension doesn't settle it (`.xml` can be FCPXML).
    pub fn sniff(text: &str) -> Option<Format> {
        let head: String = text.chars().take(4096).collect();
        if head.contains("<fcpxml") {
            Some(Format::Fcpxml)
        } else if head.contains("<xmeml") {
            Some(Format::Xmeml)
        } else if head.trim_start().starts_with('{') && head.contains("OTIO_SCHEMA") {
            Some(Format::Otio)
        } else if head.contains("FCM:") || head.lines().any(|l| l.trim_start().starts_with("001 ")) {
            Some(Format::Edl)
        } else {
            None
        }
    }
}

/// Export a sequence with each format's default options.
pub fn export_sequence(project: &Project, seq: SequenceId, format: Format) -> Result<Exported> {
    match format {
        Format::Edl => edl::export(project, seq, &edl::EdlOptions::default()),
        Format::Fcpxml => fcpxml::export(project, seq, &fcpxml::FcpxmlOptions::default()),
        Format::Otio => otio::export(project, seq),
        Format::Xmeml => xmeml::export(project, seq, &xmeml::XmemlOptions::default()),
    }
}

/// Import a timeline document as new sequence(s). Wrap in a `History` transaction.
pub fn import_timeline(text: &str, format: Format, project: &mut Project, opts: &ImportOptions) -> Result<ImportReport> {
    match format {
        Format::Edl => edl::import(text, project, opts),
        Format::Fcpxml => fcpxml::import(text, project, opts),
        Format::Otio => otio::import(text, project, opts),
        Format::Xmeml => xmeml::import(text, project, opts),
    }
}

/// Import a file, picking the format from its extension or content. Relative media paths
/// resolve against the file's folder, which is also searched for missing media.
pub fn import_file(path: &std::path::Path, project: &mut Project, opts: &ImportOptions) -> Result<ImportReport> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect());
    let format = Format::sniff(&text)
        .or_else(|| path.extension().and_then(|e| e.to_str()).and_then(Format::from_extension))
        .ok_or_else(|| anyhow::anyhow!("can't tell what kind of timeline {} is", path.display()))?;
    let dir = path.parent().map(|p| p.to_path_buf());
    let mut search = opts.search_dirs.clone();
    if let Some(d) = &dir {
        search.push(d.clone());
    }
    let o = ImportOptions { probe: opts.probe, search_dirs: search, rate: opts.rate, size: opts.size, base_dir: opts.base_dir.clone().or(dir) };
    import_timeline(&text, format, project, &o)
}
