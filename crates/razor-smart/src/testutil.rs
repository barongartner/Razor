//! Test helpers: a real project with media, so plans get applied and checked.

use razor_core::*;

pub fn secs(x: f64) -> Time {
    Time::from_secs(x)
}

pub fn project() -> (Project, SequenceId, TrackId, TrackId) {
    let p = Project::new("smart test");
    let seq = p.active_sequence.unwrap();
    let s = p.sequence(seq).unwrap();
    let (v1, a1) = (s.video_tracks[0].id, s.audio_tracks[0].id);
    (p, seq, v1, a1)
}

pub fn add_media(p: &mut Project, len: f64, video: bool, audio: bool) -> MediaId {
    let id: MediaId = p.alloc();
    p.media.push(MediaItem {
        id,
        path: format!("{id}.mp4"),
        name: format!("{id}"),
        bin: None,
        info: MediaInfo {
            kind: if video { MediaKind::Video } else { MediaKind::Audio },
            duration: secs(len),
            video: video.then(|| VideoInfo { width: 1920, height: 1080, ..Default::default() }),
            audio: if audio { vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }] } else { vec![] },
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        },
        proxy: None,
        label: Label::None,
        rating: Rating::None,
        notes: String::new(),
        analysis: Default::default(),
        offline: false,
        markers: vec![],
        audio_role: None,
    });
    id
}

/// Apply a plan in one transaction and check the sequence is still sound.
pub fn apply(p: &mut Project, seq: SequenceId, plan: &ops::smart::SmartPlan) -> ops::smart::SmartReport {
    let mut h = History::default();
    let r = h.apply(plan.label.clone(), p, |p| p.apply_smart_plan(seq, plan)).expect("plan applies");
    let errs = p.smart_check(seq);
    assert!(errs.is_empty(), "{errs:?}");
    r
}
