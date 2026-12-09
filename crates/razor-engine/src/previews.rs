//! Render previews: heavy stretches of a sequence rendered ahead of time to files in the
//! project cache (`<cache_dir>\Render Previews`), then played from those files.
//!
//! Every frame in a preview file carries the fingerprint it was rendered from, so validity is
//! per frame and content based: an edit invalidates only the frames it changed, undo makes them
//! valid again, and the index survives restarts (`Index.json`).

use razor_core::{Rate, SequenceId, Time, TimeRange};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewSegment {
    pub id: u64,
    pub sequence: SequenceId,
    pub rate: Rate,
    /// Sequence frame index of the file's first frame.
    pub start_frame: i64,
    pub width: u32,
    pub height: u32,
    pub path: String,
    /// Fingerprint of each frame in the file, in order.
    pub hashes: Vec<u64>,
}

impl PreviewSegment {
    pub fn end_frame(&self) -> i64 {
        self.start_frame + self.hashes.len() as i64
    }
}

/// Timeline render bar state for a range.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PreviewStatus {
    /// Plays from a render-preview file.
    Rendered,
    /// Couldn't play in real time last time it played (render it).
    Heavy,
}

#[derive(Serialize, Deserialize, Default)]
struct IndexFile {
    next_id: u64,
    segments: Vec<PreviewSegment>,
}

pub(crate) struct PreviewIndex {
    segs: Vec<PreviewSegment>,
    paths: Vec<Arc<str>>,
    /// Per segment: which frames were still valid at `checked_rev`.
    valid: Vec<Vec<bool>>,
    pub checked_rev: Option<u64>,
    next_id: u64,
    dir: Option<PathBuf>,
}

pub(crate) const INDEX_FILE: &str = "Index.json";

impl PreviewIndex {
    pub fn empty() -> PreviewIndex {
        PreviewIndex { segs: Vec::new(), paths: Vec::new(), valid: Vec::new(), checked_rev: None, next_id: 1, dir: None }
    }

    /// Load the index in `dir`, keeping segments whose files still exist.
    pub fn open(dir: PathBuf) -> PreviewIndex {
        let mut ix = PreviewIndex::empty();
        if let Ok(s) = std::fs::read_to_string(dir.join(INDEX_FILE)) {
            if let Ok(f) = serde_json::from_str::<IndexFile>(&s) {
                ix.next_id = f.next_id.max(1);
                for seg in f.segments {
                    if Path::new(&seg.path).is_file() {
                        ix.push(seg);
                    }
                }
            }
        }
        ix.dir = Some(dir);
        ix
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    fn push(&mut self, seg: PreviewSegment) {
        self.paths.push(Arc::from(seg.path.as_str()));
        self.valid.push(vec![true; seg.hashes.len()]);
        self.segs.push(seg);
    }

    pub fn segments(&self) -> &[PreviewSegment] {
        &self.segs
    }

    /// A new file path in the previews folder: `Preview <n>.<ext>`.
    pub fn alloc(&mut self, ext: &str) -> Option<(u64, PathBuf)> {
        let dir = self.dir.clone()?;
        let id = self.next_id;
        self.next_id += 1;
        Some((id, dir.join(format!("Preview {id}.{ext}"))))
    }

    pub fn add(&mut self, seg: PreviewSegment) {
        self.push(seg);
        self.save();
    }

    pub fn save(&self) {
        let Some(dir) = &self.dir else { return };
        let f = IndexFile { next_id: self.next_id, segments: self.segs.clone() };
        if std::fs::create_dir_all(dir).is_ok() {
            let tmp = dir.join("Index.json.tmp");
            if std::fs::write(&tmp, serde_json::to_string(&f).unwrap_or_default()).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join(INDEX_FILE));
            }
        }
    }

    /// Delete every preview file and forget them.
    pub fn clear(&mut self) {
        for s in &self.segs {
            let _ = std::fs::remove_file(&s.path);
        }
        self.segs.clear();
        self.paths.clear();
        self.valid.clear();
        self.save();
    }

    /// The newest segment holding `frame` of `seq` rendered from exactly `fingerprint`:
    /// its path and the time of that frame inside the file.
    pub fn lookup(&self, seq: SequenceId, rate: Rate, frame: i64, fingerprint: u64) -> Option<(Arc<str>, Time)> {
        for (i, s) in self.segs.iter().enumerate().rev() {
            if s.sequence != seq || s.rate != rate || frame < s.start_frame || frame >= s.end_frame() {
                continue;
            }
            let k = (frame - s.start_frame) as usize;
            if s.hashes[k] == fingerprint {
                return Some((self.paths[i].clone(), Time::from_frames(k as i64, rate)));
            }
        }
        None
    }

    /// Frames to re-check for the render bar: (segment index, frame index in segment, sequence
    /// frame). Used by the engine to refresh `valid` a few frames per tick after an edit.
    pub fn frame_at(&self, cursor: usize) -> Option<(usize, usize, i64)> {
        let mut c = cursor;
        for (i, s) in self.segs.iter().enumerate() {
            if c < s.hashes.len() {
                return Some((i, c, s.start_frame + c as i64));
            }
            c -= s.hashes.len();
        }
        None
    }

    pub fn segment(&self, i: usize) -> &PreviewSegment {
        &self.segs[i]
    }

    pub fn set_valid(&mut self, seg: usize, k: usize, ok: bool) {
        self.valid[seg][k] = ok;
    }

    /// Sequence frames that play from a preview file (as of the last check).
    pub fn rendered_frames(&self, seq: SequenceId, rate: Rate) -> BTreeSet<i64> {
        let mut out = BTreeSet::new();
        for (s, v) in self.segs.iter().zip(&self.valid) {
            if s.sequence != seq || s.rate != rate {
                continue;
            }
            for (k, ok) in v.iter().enumerate() {
                if *ok {
                    out.insert(s.start_frame + k as i64);
                }
            }
        }
        out
    }
}

/// Merge sorted frame indices into time ranges.
pub(crate) fn frames_to_ranges<'a>(frames: impl IntoIterator<Item = &'a i64>, rate: Rate) -> Vec<TimeRange> {
    let mut out = Vec::new();
    let mut run: Option<(i64, i64)> = None;
    for &f in frames {
        run = match run {
            Some((a, b)) if f == b => Some((a, b + 1)),
            Some((a, b)) => {
                out.push(TimeRange::new(Time::from_frames(a, rate), Time::from_frames(b, rate)));
                Some((f, f + 1))
            }
            None => Some((f, f + 1)),
        };
    }
    if let Some((a, b)) = run {
        out.push(TimeRange::new(Time::from_frames(a, rate), Time::from_frames(b, rate)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_merge() {
        let f: Vec<i64> = vec![1, 2, 3, 7, 8, 10];
        let r = frames_to_ranges(&f, Rate::FPS_30);
        assert_eq!(r.len(), 3);
        assert_eq!(r[0], TimeRange::new(Time::from_frames(1, Rate::FPS_30), Time::from_frames(4, Rate::FPS_30)));
        assert_eq!(r[2].duration(), Rate::FPS_30.frame_duration());
    }

    #[test]
    fn lookup_is_per_frame_and_newest_first() {
        let mut ix = PreviewIndex::empty();
        let seq = SequenceId(3);
        ix.push(PreviewSegment {
            id: 1,
            sequence: seq,
            rate: Rate::FPS_30,
            start_frame: 10,
            width: 4,
            height: 4,
            path: "a".into(),
            hashes: vec![100, 101, 102],
        });
        ix.push(PreviewSegment {
            id: 2,
            sequence: seq,
            rate: Rate::FPS_30,
            start_frame: 11,
            width: 4,
            height: 4,
            path: "b".into(),
            hashes: vec![201, 102],
        });
        assert_eq!(ix.lookup(seq, Rate::FPS_30, 10, 100).map(|x| x.0.to_string()), Some("a".into()));
        assert_eq!(ix.lookup(seq, Rate::FPS_30, 11, 101).map(|x| x.0.to_string()), Some("a".into()));
        let (p, t) = ix.lookup(seq, Rate::FPS_30, 12, 102).unwrap();
        assert_eq!((&*p, t), ("b", Rate::FPS_30.frame_duration()));
        assert_eq!(ix.lookup(seq, Rate::FPS_30, 12, 999), None);
        assert_eq!(ix.lookup(SequenceId(4), Rate::FPS_30, 10, 100), None);
        assert_eq!(ix.frame_at(4), Some((1, 1, 12)));
        assert_eq!(ix.frame_at(5), None);
    }
}
