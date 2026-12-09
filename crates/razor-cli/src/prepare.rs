//! Everything a job needs settled before the GPU opens: load and remap the project, pick the
//! sequence, work out the time range and frame count, and make sure the media is really there.

use crate::error::{CliError, CliResult};
use razor_core::helper::{PathRemap, RemapReport};
use razor_core::{FrameGraph, LayerSource, MediaId, Project, Rate, Sequence, SequenceId, Time, TimeRange};
use std::collections::BTreeSet;
use std::path::Path;

/// Load a `.razorproj` file and remap its paths for this machine.
pub fn load_project(path: &Path, remap: &PathRemap) -> CliResult<(Project, RemapReport)> {
    let text = std::fs::read_to_string(path).map_err(|e| CliError::io(path.display(), e))?;
    let mut p = Project::from_json(&text).map_err(|e| CliError::Project(format!("{}: {e}", path.display())))?;
    let rep = p.remap_paths(remap);
    Ok((p, rep))
}

/// `--remap FROM=TO` values to a `PathRemap`.
pub fn remap_from_args(rules: &[&str]) -> CliResult<PathRemap> {
    let mut r = PathRemap::new();
    for s in rules {
        let (a, b) = PathRemap::parse_rule(s).ok_or_else(|| CliError::Usage(format!("bad --remap {s} (want FROM=TO)")))?;
        r.push(a, b);
    }
    Ok(r)
}

/// The sequence named by `id` (`s3` or `3`), else the active one, else the first.
pub fn pick_sequence(p: &Project, id: Option<&str>) -> CliResult<SequenceId> {
    if let Some(s) = id {
        let sid: SequenceId = s.parse().map_err(|_| CliError::Usage(format!("bad sequence id {s}")))?;
        return p.sequence(sid).map(|s| s.id).ok_or_else(|| CliError::Project(format!("no sequence {sid} in the project")));
    }
    p.active_sequence
        .filter(|id| p.sequence(*id).is_some())
        .or_else(|| p.sequences.first().map(|s| s.id))
        .ok_or_else(|| CliError::Project("the project has no sequences".into()))
}

/// Export range: `range` in seconds, else the sequence's in/out marks, else 0 to the end.
pub fn export_range(s: &Sequence, range: Option<[f64; 2]>) -> CliResult<TimeRange> {
    let r = match range {
        Some([a, b]) => {
            if !(a.is_finite() && b.is_finite()) || a < 0.0 || b <= a {
                return Err(CliError::Project(format!("bad range [{a}, {b}]")));
            }
            TimeRange::new(Time::from_secs(a), Time::from_secs(b))
        }
        None => {
            let start = s.mark_in.unwrap_or(Time::ZERO);
            let end = s.mark_out.unwrap_or_else(|| s.duration());
            TimeRange::new(start, end)
        }
    };
    if r.is_empty() {
        return Err(CliError::Project(format!("nothing to export: the range {} to {} is empty", r.start, r.end)));
    }
    Ok(r)
}

/// Frames an export of `r` writes: every frame whose start lies in [start, end) after
/// rounding both ends to the frame grid.
pub fn frame_count(r: TimeRange, rate: Rate) -> u64 {
    (r.end.frame_round(rate) - r.start.frame_round(rate)).max(0) as u64
}

/// `secs` snapped down to the start of its frame. Negative times are refused.
pub fn frame_time(secs: f64, rate: Rate) -> CliResult<Time> {
    if !secs.is_finite() || secs < 0.0 {
        return Err(CliError::Usage(format!("bad time {secs}")));
    }
    Ok(Time::from_secs(secs).floor_frame(rate))
}

/// Media drawn in this frame, following nested sequences and both sides of transitions.
pub fn graph_media(g: &FrameGraph) -> Vec<MediaId> {
    fn walk(src: &LayerSource, out: &mut BTreeSet<MediaId>) {
        match src {
            LayerSource::Media { media, .. } => {
                out.insert(*media);
            }
            LayerSource::Nested { graph } => {
                for l in &graph.layers {
                    walk(&l.source, out);
                }
            }
            LayerSource::Transition { from, to, .. } => {
                for l in from.iter().chain(to.iter()) {
                    walk(&l.source, out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    for l in &g.layers {
        walk(&l.source, &mut out);
    }
    out.into_iter().collect()
}

/// Paths of `ids` that don't exist on this machine (unknown ids are reported too).
pub fn missing_media(p: &Project, ids: &[MediaId]) -> Vec<String> {
    ids.iter()
        .filter_map(|id| match p.media(*id) {
            Some(m) if Path::new(&m.path).is_file() => None,
            Some(m) => Some(m.path.clone()),
            None => Some(format!("unknown media {id}")),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::demo_project;

    #[test]
    fn sequence_choice() {
        let mut p = demo_project();
        let active = p.active_sequence.unwrap();
        assert_eq!(pick_sequence(&p, None).unwrap(), active);
        let other = p.add_sequence("B", Default::default());
        assert_eq!(pick_sequence(&p, Some(&other.to_string())).unwrap(), other);
        assert_eq!(pick_sequence(&p, Some(&other.0.to_string())).unwrap(), other);
        assert!(matches!(pick_sequence(&p, Some("s999")), Err(CliError::Project(_))));
        assert!(matches!(pick_sequence(&p, Some("zzz")), Err(CliError::Usage(_))));
        p.active_sequence = None;
        assert_eq!(pick_sequence(&p, None).unwrap(), active, "first sequence");
    }

    #[test]
    fn ranges_and_frames() {
        let mut p = demo_project();
        let s = p.active().unwrap().clone();
        let all = export_range(&s, None).unwrap();
        assert_eq!(all, TimeRange::new(Time::ZERO, Time::from_secs(6.0)));
        assert_eq!(frame_count(all, Rate::FPS_30), 180);
        let part = export_range(&s, Some([1.0, 2.5])).unwrap();
        assert_eq!(frame_count(part, Rate::FPS_30), 45);
        assert_eq!(frame_count(part, Rate::FPS_29_97), 45);
        assert!(export_range(&s, Some([2.0, 1.0])).is_err());
        assert!(export_range(&s, Some([-1.0, 1.0])).is_err());
        let sid = s.id;
        let seq = p.seq_mut(sid).unwrap();
        seq.mark_in = Some(Time::from_secs(1.0));
        seq.mark_out = Some(Time::from_secs(2.0));
        let marked = export_range(p.seq(sid).unwrap(), None).unwrap();
        assert_eq!(frame_count(marked, Rate::FPS_30), 30);
        let empty = p.add_sequence("empty", Default::default());
        assert!(export_range(p.seq(empty).unwrap(), None).is_err());
    }

    #[test]
    fn frame_times_snap_down() {
        let t = frame_time(1.0 / 30.0 * 10.5, Rate::FPS_30).unwrap();
        assert_eq!(t, Time::from_frames(10, Rate::FPS_30));
        assert!(frame_time(-1.0, Rate::FPS_30).is_err());
        assert!(frame_time(f64::NAN, Rate::FPS_30).is_err());
    }

    #[test]
    fn remap_rules_from_args() {
        let r = remap_from_args(&[r"C:\Users\Baron\Videos=/home/baron/v"]).unwrap();
        assert_eq!(r.apply(r"C:\Users\Baron\Videos\a.mov"), "/home/baron/v/a.mov");
        assert!(matches!(remap_from_args(&["nope"]), Err(CliError::Usage(_))));
    }

    #[test]
    fn missing_media_is_listed() {
        let p = demo_project();
        assert!(missing_media(&p, &[]).is_empty());
        assert_eq!(missing_media(&p, &[MediaId(4242)]), vec!["unknown media m4242".to_string()]);
    }

    #[test]
    fn load_and_remap_from_disk() {
        let dir = std::env::temp_dir().join("razor-cli-test-load");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("demo.razorproj");
        demo_project().save(&f).unwrap();
        let mut r = PathRemap::new();
        r.push(r"F:\Space\Razor\Cache", "/home/baron/razor/cache");
        let (p, rep) = load_project(&f, &r).unwrap();
        assert_eq!(p.settings.cache_dir, "/home/baron/razor/cache");
        assert_eq!(rep.mapped, 1);
        assert!(matches!(load_project(&dir.join("nope.razorproj"), &r), Err(CliError::Io(_))));
        std::fs::write(&f, "{not json").unwrap();
        assert!(matches!(load_project(&f, &r), Err(CliError::Project(_))));
    }
}
