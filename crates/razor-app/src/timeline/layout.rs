//! Track rows: video tracks stacked upward from the divider (V1 sits just above it), audio
//! downward (A1 just below it), the way Premiere lays them out. Caption tracks get their own
//! lanes above the top video track (C1 lowest), like Premiere's caption tracks. Rows are
//! rebuilt into the same buffer every frame.

use razor_core::{CaptionTrackId, Sequence, TrackId, TrackKind};
use std::collections::HashMap;

pub const DIVIDER: f32 = 7.0;
pub const MIN_HEIGHT: f32 = 24.0;
pub const MAX_HEIGHT: f32 = 200.0;
pub const DEFAULT_VIDEO: f32 = 56.0;
pub const DEFAULT_AUDIO: f32 = 48.0;
pub const CAPTION_H: f32 = 30.0;

/// A caption track's lane.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CapRow {
    pub track: CaptionTrackId,
    /// Index in `Sequence::captions`: 0 is C1.
    pub index: usize,
    pub y: f32,
    pub h: f32,
}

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
    /// Caption lanes, top to bottom (above every video row).
    pub captions: Vec<CapRow>,
    /// Content y of the divider between video and audio.
    pub divider: f32,
    pub total: f32,
}

impl Rows {
    pub fn build(&mut self, seq: &Sequence, heights: &HashMap<TrackId, f32>) {
        self.rows.clear();
        self.captions.clear();
        let mut y = 0.0;
        for (i, c) in seq.captions.iter().enumerate().rev() {
            self.captions.push(CapRow { track: c.id, index: i, y, h: CAPTION_H });
            y += CAPTION_H;
        }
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

    /// Only the tracks that hold something (V1 and A1 when nothing does), no caption lanes,
    /// every row the same height so they all fit in `avail` points (between MIN_HEIGHT and the
    /// default video height). When even that doesn't fit, the lowest video tracks come first
    /// from the divider up, so V1 is the last to scroll away.
    pub fn build_fit(&mut self, seq: &Sequence, avail: f32) {
        self.rows.clear();
        self.captions.clear();
        let used = |t: &&razor_core::Track| !t.items.is_empty();
        let mut video: Vec<usize> = seq.video_tracks.iter().enumerate().filter(|(_, t)| used(t)).map(|(i, _)| i).collect();
        let mut audio: Vec<usize> = seq.audio_tracks.iter().enumerate().filter(|(_, t)| used(t)).map(|(i, _)| i).collect();
        if video.is_empty() && audio.is_empty() {
            video = (0..seq.video_tracks.len().min(1)).collect();
            audio = (0..seq.audio_tracks.len().min(1)).collect();
        }
        let n = (video.len() + audio.len()).max(1) as f32;
        let h = ((avail - DIVIDER) / n).floor().clamp(MIN_HEIGHT, DEFAULT_VIDEO);
        let mut y = 0.0;
        for &i in video.iter().rev() {
            self.rows.push(Row { track: seq.video_tracks[i].id, kind: TrackKind::Video, index: i, y, h });
            y += h;
        }
        self.divider = y;
        y += DIVIDER;
        for &i in &audio {
            self.rows.push(Row { track: seq.audio_tracks[i].id, kind: TrackKind::Audio, index: i, y, h });
            y += h;
        }
        self.total = y;
    }

    /// Row under content y.
    pub fn at(&self, y: f32) -> Option<&Row> {
        let i = self.rows.partition_point(|r| r.y + r.h <= y);
        self.rows.get(i).filter(|r| y >= r.y)
    }

    /// Caption lane under content y.
    pub fn caption_at(&self, y: f32) -> Option<&CapRow> {
        self.captions.iter().find(|r| y >= r.y && y < r.y + r.h)
    }

    pub fn of_caption(&self, id: CaptionTrackId) -> Option<&CapRow> {
        self.captions.iter().find(|r| r.track == id)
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

    #[test]
    fn caption_lanes_sit_above_video() {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let a = p.add_caption_track(seq, "English", "en").unwrap();
        let b = p.add_caption_track(seq, "French", "fr").unwrap();
        let s = p.sequence(seq).unwrap();
        let mut r = Rows::default();
        r.build(s, &HashMap::new());
        assert_eq!(r.captions.len(), 2);
        assert_eq!(r.captions[0].track, b, "C2 on top");
        assert_eq!(r.captions[1].track, a);
        assert_eq!(r.rows[0].y, 2.0 * CAPTION_H, "video starts under the lanes");
        assert!(r.at(5.0).is_none(), "no track row in the caption area");
        assert_eq!(r.caption_at(CAPTION_H + 1.0).unwrap().track, a);
        assert!(r.caption_at(2.0 * CAPTION_H + 1.0).is_none());
    }

    #[test]
    fn fit_rows_show_tracks_with_content_and_fit() {
        use razor_core::ops::PlaceMode;
        use razor_core::*;
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        // Nothing yet: V1 and A1, at most the default height.
        let mut r = Rows::default();
        r.build_fit(p.sequence(seq).unwrap(), 400.0);
        assert_eq!(r.rows.iter().map(|x| (x.kind, x.index)).collect::<Vec<_>>(), vec![(TrackKind::Video, 0), (TrackKind::Audio, 0)]);
        assert_eq!(r.rows[0].h, DEFAULT_VIDEO);

        // Footage on V1 with its sound on A1, music on A2, an adjustment layer on V3; V2 empty.
        let mut info = MediaInfo::audio_file(Time::from_secs(10.0), 48000, 2, "aac", "mp4", 1000);
        info.video = Some(VideoInfo { width: 1080, height: 1920, rate: Rate::FPS_30, codec: "h264".into(), ..Default::default() });
        info.kind = MediaKind::Video;
        let m = p.import_media("/tmp/razor-fit-rows.mp4", info, None).unwrap();
        let (v1, a1, a2) = {
            let s = p.sequence(seq).unwrap();
            (s.video_tracks[0].id, s.audio_tracks[0].id, s.audio_tracks[1].id)
        };
        p.add_clip(seq, m, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, m, None, Time::ZERO, None, Some(a2), PlaceMode::Overwrite).unwrap();
        let v3 = p.add_track(seq, TrackKind::Video, None).unwrap();
        p.add_clip(seq, m, None, Time::ZERO, Some(v3), None, PlaceMode::Overwrite).unwrap();
        let s = p.sequence(seq).unwrap();
        r.build_fit(s, 150.0);
        // V3 over V1 (V2 left out), then A1 and A2; all of them fit in 150 points.
        assert_eq!(
            r.rows.iter().map(|x| (x.kind, x.index)).collect::<Vec<_>>(),
            vec![(TrackKind::Video, 2), (TrackKind::Video, 0), (TrackKind::Audio, 0), (TrackKind::Audio, 1)]
        );
        assert!(r.total <= 150.0, "{}", r.total);
        assert!(r.rows.iter().all(|x| x.h >= MIN_HEIGHT));
        assert!(r.captions.is_empty());
    }
}
