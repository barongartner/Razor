//! SRT sidecars for caption tracks. Writing only: parsing and the other caption formats are
//! razor-interchange's job.

use razor_core::{CaptionTrack, Sequence, Time, TimeRange};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Which caption tracks get an SRT next to the export.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionExport {
    /// No sidecars.
    None,
    /// Tracks that aren't burned into the picture (they'd be lost otherwise).
    #[default]
    NotBurned,
    /// Every enabled caption track.
    All,
}

/// `HH:MM:SS,mmm`.
pub fn srt_time(t: Time) -> String {
    let ms = t.max(Time::ZERO).millis();
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
}

/// SRT for the cues of `track` inside `range`, re-timed so the range starts at 0.
pub fn srt(track: &CaptionTrack, range: TimeRange) -> String {
    let mut cues: Vec<_> = track.cues.iter().filter(|c| c.end > range.start && c.start < range.end && c.end > c.start).collect();
    cues.sort_by_key(|c| c.start);
    let mut out = String::new();
    let mut n = 0;
    for c in cues {
        let text: Vec<&str> = c.text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if text.is_empty() {
            continue;
        }
        n += 1;
        let s = c.start.max(range.start) - range.start;
        let e = c.end.min(range.end) - range.start;
        out.push_str(&format!("{n}\n{} --> {}\n{}\n\n", srt_time(s), srt_time(e), text.join("\n")));
    }
    out
}

/// Write SRT files next to `output` (`<name>.srt`, or `<name> <track>.srt` when there are
/// several). Returns the paths written.
pub fn write_sidecars(seq: &Sequence, range: TimeRange, output: &Path, which: CaptionExport) -> std::io::Result<Vec<PathBuf>> {
    let tracks: Vec<&CaptionTrack> = seq
        .captions
        .iter()
        .filter(|t| t.enabled && !t.cues.is_empty())
        .filter(|t| match which {
            CaptionExport::None => false,
            CaptionExport::NotBurned => !t.burn_in,
            CaptionExport::All => true,
        })
        .collect();
    let stem = output.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Captions".into());
    let mut written = Vec::new();
    for t in &tracks {
        let body = srt(t, range);
        if body.is_empty() {
            continue;
        }
        let name = if tracks.len() == 1 {
            format!("{stem}.srt")
        } else {
            let label = if t.language.is_empty() { t.name.clone() } else { t.language.clone() };
            format!("{stem} {label}.srt")
        };
        let path = output.with_file_name(name);
        std::fs::write(&path, body)?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{CaptionLook, CaptionTrackId, Cue, CueId, TextStyle};

    fn track(cues: Vec<(f64, f64, &str)>) -> CaptionTrack {
        CaptionTrack {
            id: CaptionTrackId(1),
            name: "English".into(),
            language: "en".into(),
            style: TextStyle::default(),
            look: CaptionLook::Subtitle,
            highlight: None,
            position: [0.5, 0.85],
            cues: cues
                .into_iter()
                .enumerate()
                .map(|(i, (s, e, t))| Cue { id: CueId(i as u64), start: Time::from_secs(s), end: Time::from_secs(e), text: t.into(), words: vec![] })
                .collect(),
            burn_in: false,
            enabled: true,
        }
    }

    #[test]
    fn times_format() {
        assert_eq!(srt_time(Time::from_millis(3_723_456)), "01:02:03,456");
        assert_eq!(srt_time(Time::ZERO), "00:00:00,000");
    }

    #[test]
    fn writes_numbered_cues_relative_to_range() {
        let t = track(vec![(5.0, 7.5, "second"), (1.0, 2.0, "first\n\nline two"), (20.0, 21.0, "outside")]);
        let s = srt(&t, TimeRange::new(Time::from_secs(0.5), Time::from_secs(10.0)));
        assert_eq!(s, "1\n00:00:00,500 --> 00:00:01,500\nfirst\nline two\n\n2\n00:00:04,500 --> 00:00:07,000\nsecond\n\n");
    }

    #[test]
    fn clips_cues_at_range_edges() {
        let t = track(vec![(1.0, 4.0, "spans the in point")]);
        let s = srt(&t, TimeRange::new(Time::from_secs(2.0), Time::from_secs(3.0)));
        assert_eq!(s, "1\n00:00:00,000 --> 00:00:01,000\nspans the in point\n\n");
    }
}
