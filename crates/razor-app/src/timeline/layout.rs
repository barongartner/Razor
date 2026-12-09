//! Track rows: video tracks stacked upward from the divider (V1 sits just above it), audio
//! downward (A1 just below it), the way Premiere lays them out. Rows are rebuilt into the same
//! buffer every frame.

use razor_core::{Sequence, TrackId, TrackKind};
use std::collections::HashMap;

pub const DIVIDER: f32 = 7.0;
pub const MIN_HEIGHT: f32 = 24.0;
pub const MAX_HEIGHT: f32 = 200.0;
pub const DEFAULT_VIDEO: f32 = 56.0;
pub const DEFAULT_AUDIO: f32 = 48.0;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Row {
    pub track: TrackId,
    pub kind: TrackKind,
    /// Index within its kind: 0 is V1 or A1.
    pub index: usize,
    /// Top, in content coordinates (0 = top of the first row, before scrolling).
    pub y: f32,
    pub h: f32,
}

#[derive(Default, Debug, Clone)]
pub struct Rows {
    pub rows: Vec<Row>,
    /// Content y of the divider between video and audio.
    pub divider: f32,
    pub total: f32,
}

impl Rows {
    pub fn build(&mut self, seq: &Sequence, heights: &HashMap<TrackId, f32>) {
        self.rows.clear();
        let mut y = 0.0;
        for (i, t) in seq.video_tracks.iter().enumerate().rev() {
            let h = heights.get(&t.id).copied().unwrap_or(DEFAULT_VIDEO);
            self.rows.push(Row { track: t.id, kind: TrackKind::Video, index: i, y, h });
            y += h;
        }
        self.divider = y;
        y += DIVIDER;
        for (i, t) in seq.audio_tracks.iter().enumerate() {
            let h = heights.get(&t.id).copied().unwrap_or(DEFAULT_AUDIO);
            self.rows.push(Row { track: t.id, kind: TrackKind::Audio, index: i, y, h });
            y += h;
        }
        self.total = y;
    }

    /// Row under content y.
    pub fn at(&self, y: f32) -> Option<&Row> {
        let i = self.rows.partition_point(|r| r.y + r.h <= y);
        self.rows.get(i).filter(|r| y >= r.y)
    }

    pub fn of_track(&self, id: TrackId) -> Option<&Row> {
        self.rows.iter().find(|r| r.track == id)
    }

    pub fn of_index(&self, kind: TrackKind, index: usize) -> Option<&Row> {
        self.rows.iter().find(|r| r.kind == kind && r.index == index)
    }

    /// Nearest row of `kind` to content y (dragging a video clip over the audio area keeps it on
    /// the lowest video track).
    pub fn nearest_of_kind(&self, kind: TrackKind, y: f32) -> Option<&Row> {
        self.rows.iter().filter(|r| r.kind == kind).min_by(|a, b| {
            let da = dist(a, y);
            let db = dist(b, y);
            da.total_cmp(&db)
        })
    }
}

fn dist(r: &Row, y: f32) -> f32 {
    if y < r.y {
        r.y - y
    } else if y > r.y + r.h {
        y - (r.y + r.h)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::Project;

    #[test]
    fn rows_stack_from_divider() {
        let p = Project::new("t");
        let s = p.active().unwrap();
        let mut heights = HashMap::new();
        heights.insert(s.video_tracks[0].id, 80.0);
        let mut r = Rows::default();
        r.build(s, &heights);
        assert_eq!(r.rows.len(), 4);
        // V2 on top, then V1, divider, A1, A2.
        assert_eq!((r.rows[0].kind, r.rows[0].index), (TrackKind::Video, 1));
        assert_eq!((r.rows[1].kind, r.rows[1].index), (TrackKind::Video, 0));
        assert_eq!(r.rows[1].h, 80.0);
        assert_eq!(r.divider, DEFAULT_VIDEO + 80.0);
        assert_eq!((r.rows[2].kind, r.rows[2].index), (TrackKind::Audio, 0));
        assert_eq!(r.rows[2].y, r.divider + DIVIDER);
        assert_eq!(r.at(10.0).unwrap().index, 1);
        assert_eq!(r.at(DEFAULT_VIDEO + 5.0).unwrap().index, 0);
        assert!(r.at(r.divider + 2.0).is_none());
        assert_eq!(r.at(r.divider + DIVIDER + 1.0).unwrap().kind, TrackKind::Audio);
        assert!(r.at(r.total + 1.0).is_none());
        assert_eq!(r.nearest_of_kind(TrackKind::Video, r.total).unwrap().index, 0);
    }
}
