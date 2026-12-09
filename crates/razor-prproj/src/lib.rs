//! Opens Adobe Premiere Pro projects (.prproj) as Razor projects, and reads Premiere keyboard
//! shortcut files (.kys).
//!
//! ```no_run
//! let (project, report) = razor_prproj::import(r"C:\Edits\Saturday Reel.prproj")?;
//! println!("{}", report.summary());
//! let keys = razor_prproj::import_shortcuts(r"C:\Edits\Baron.kys")?; // (razor command, chord)
//! # Ok::<(), anyhow::Error>(())
//! ```
//!
//! A .prproj is gzip-compressed XML: a flat list of objects under `<PremiereData>`, linked by
//! `ObjectRef` (to an `ObjectID` number) and `ObjectURef` (to an `ObjectUID` guid). This crate
//! reads it into a small DOM (`xml`), indexes the objects (`graph`) and maps them onto razor-core
//! (`project` for the bin and media, `seq` for timelines, `fx` for effects). Premiere time is in
//! ticks (254,016,000,000 a second, exactly 360 per flick; see `ticks`).
//!
//! What comes across: bins, media (absolute paths, falling back to the project-relative path,
//! offline when missing), subclips, sequences (frame size, rate, audio rate, in/out marks),
//! video and audio tracks (name, lock, mute or hide, solo, sync lock, target), clips (source and
//! timeline in/out, linked audio and video, disabled, labels), speed, reverse, frame blending
//! and time remapping, Motion (position, scale, rotation, anchor), Opacity (opacity, blend mode),
//! Crop, Gaussian Blur, flips, Volume, keyframes on all of those, cross dissolves, dips and audio
//! crossfades, sequence and clip markers with colors, nested sequences, adjustment layers,
//! color mattes, Essential Graphics text as Razor titles, and captions. Everything else lands in
//! the `ImportReport`.

pub mod fx;
pub mod graph;
pub mod labels;
pub mod markers;
pub mod project;
pub mod report;
pub mod seq;
pub mod shortcuts;
pub mod text;
pub mod ticks;
pub mod values;
pub mod xml;

pub use report::{ImportCounts, ImportReport, ImportWarning, Severity};
pub use shortcuts::{KysShortcut, map_shortcuts, parse_kys, razor_command};

use anyhow::{Context, Result, bail};
use razor_core::*;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Open a Premiere project. The project comes back valid (`Project::validate` passes); the
/// report lists everything that didn't come across or changed on the way.
pub fn import(path: impl AsRef<Path>) -> Result<(Project, ImportReport)> {
    // Absolute, so media found next to the project gets a full path.
    let path = std::path::absolute(path.as_ref()).unwrap_or_else(|_| path.as_ref().to_path_buf());
    let text = xml::read_maybe_gzip(&path)?;
    import_xml(&text, Some(&path), true).with_context(|| format!("can't open {} as a Premiere project", path.display()))
}

/// Read every shortcut in a Premiere .kys and keep the ones Razor has a command for, as
/// `(razor command id, key chord)`. See `shortcuts::COMMANDS` for the ids.
pub fn import_shortcuts(path: impl AsRef<Path>) -> Result<Vec<(String, String)>> {
    let all = shortcuts::read_kys(path.as_ref())?;
    Ok(map_shortcuts(&all))
}

/// Import from XML text. `path` is where the project lives (for relative media paths and the
/// project name). With `check_files` off, media paths aren't checked on disk (tests).
pub fn import_xml(text: &str, path: Option<&Path>, check_files: bool) -> Result<(Project, ImportReport)> {
    import_xml_ids(text, path, check_files, 0)
}

/// `import_xml` with every id at `first_id` or above (0: from the start). Pass another
/// project's `ids().peek()` to build something `Project::absorb_project` can merge into it.
pub fn import_xml_ids(text: &str, path: Option<&Path>, check_files: bool, first_id: u64) -> Result<(Project, ImportReport)> {
    let doc = xml::Doc::parse(text)?;
    if doc.root().name() != "PremiereData" {
        bail!("not a Premiere project (root element is <{}>)", doc.root().name());
    }
    let g = graph::Graph::new(&doc);
    let dir = path.and_then(|p| p.parent()).map(|p| p.to_path_buf());
    let source = path.map(|p| p.display().to_string()).unwrap_or_default();
    let mut c = project::Ctx::new(g, dir, source, check_files);
    c.p.start_ids_at(first_id);
    let pel = c.project_el();
    c.r.project_version = pel.and_then(|p| p.attr("Version")).and_then(|v| v.parse().ok());
    c.p.name = path.and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Imported".into());

    c.read_bins();
    seq::build_all(&mut c);

    // The sequence open last in Premiere becomes the active one.
    let open: Vec<&str> = (1..=64).filter_map(|i| pel.and_then(|p| project::prop(p, &format!("MZ.PrefixKey.OpenSequenceGuidList.{i}")))).collect();
    c.p.active_sequence = open.iter().rev().find_map(|k| c.seq_by_key.get(k).copied()).or_else(|| c.p.sequences.first().map(|s| s.id));
    if c.p.sequences.is_empty() {
        c.r.info("project", "", "the project has no sequences; added an empty one");
        let s = c.p.add_sequence("Sequence 1", SequenceSettings::default());
        c.p.active_sequence = Some(s);
    }
    if c.r.counts.titles > 0 {
        c.r.info("title", "", "titles keep their text, font, size, color and position; alignment, shadows and backgrounds are approximate");
    }

    let project::Ctx { mut p, mut r, .. } = c;
    repair(&mut p, &mut r);
    if let Err(errs) = p.validate() {
        for e in errs {
            r.warn("invalid", "", format!("project check failed: {e}"));
        }
    }
    Ok((p, r))
}

/// Make sure the result passes `Project::validate`, reporting anything that had to go.
fn repair(p: &mut Project, r: &mut ImportReport) {
    let seq_ids: HashSet<SequenceId> = p.sequences.iter().map(|s| s.id).collect();
    // Nesting loops can't be played; Premiere never writes them, but a damaged file could.
    let loops: Vec<SequenceId> = p.sequences.iter().map(|s| s.id).filter(|id| p.nests_itself(*id)).collect();
    for s in &mut p.sequences {
        let sname = s.name.clone();
        for t in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()) {
            let tname = t.name.clone();
            t.items.retain(|it| match &it.kind {
                ItemKind::Nested { sequence, .. } if !seq_ids.contains(sequence) || (loops.contains(sequence) && loops.contains(&s.id)) => {
                    r.warn("nested", format!("{sname} / {tname} / {}", it.name), "nested sequence would contain itself; left out");
                    false
                }
                _ => true,
            });
            t.sort();
            let items = t.items.clone();
            let before = t.transitions.len();
            t.transitions.retain(|x| {
                let i = items.partition_point(|it| it.start < x.at);
                (i < items.len() && items[i].start == x.at) || (i > 0 && items[i - 1].end() == x.at)
            });
            t.transitions.dedup_by_key(|x| x.at);
            if t.transitions.len() != before {
                r.warn("transition", format!("{sname} / {tname}"), "transition left without a clip edge; left out");
            }
        }
        // A link may hold one item per track.
        let mut seen: HashMap<(LinkId, TrackId), ()> = HashMap::new();
        for t in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()) {
            let tid = t.id;
            for it in &mut t.items {
                if let Some(l) = it.link {
                    if seen.insert((l, tid), ()).is_some() {
                        it.link = None;
                    }
                }
            }
        }
        // A link with a single member is no link.
        let mut count: HashMap<LinkId, usize> = HashMap::new();
        for it in s.items() {
            if let Some(l) = it.link {
                *count.entry(l).or_default() += 1;
            }
        }
        for t in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()) {
            for it in &mut t.items {
                if it.link.map(|l| count.get(&l).copied().unwrap_or(0) < 2).unwrap_or(false) {
                    it.link = None;
                }
            }
        }
        s.markers.sort_by_key(|m| m.time);
    }
}

#[cfg(test)]
mod tests;
