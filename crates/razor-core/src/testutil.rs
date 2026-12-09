//! Fixtures for the unit tests: projects with fake media, track lookups, seconds.

use crate::*;

pub fn secs(s: f64) -> Time {
    Time::from_secs(s)
}

/// Fake media. `video` adds a 1920x1080 picture stream, `audio` that many audio streams.
pub fn add_media(p: &mut Project, name: &str, len: f64, video: bool, audio: u32) -> MediaId {
    let id: MediaId = p.alloc();
    let kind = if video { MediaKind::Video } else { MediaKind::Audio };
    p.media.push(MediaItem {
        id,
        path: format!(r"F:\Space\Razor\TestMedia\core-ops\{name}.mp4"),
        name: name.into(),
        bin: None,
        info: MediaInfo {
            kind,
            duration: if len.is_infinite() { Time::MAX } else { secs(len) },
            video: video.then(|| VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, ..Default::default() }),
            audio: (0..audio).map(|i| AudioInfo { stream_index: i + 1, sample_rate: 48000, channels: 2, codec: "aac".into() }).collect(),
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

/// New project (1080x1920, 30 fps, V1 V2 A1 A2) with one 20 s clip with picture and sound.
pub fn project() -> (Project, SequenceId, MediaId) {
    let mut p = Project::new("test");
    let seq = p.active_sequence.unwrap();
    let m = add_media(&mut p, "clip", 20.0, true, 1);
    (p, seq, m)
}

/// Track ids: (video tracks, audio tracks).
pub fn tracks(p: &Project, seq: SequenceId) -> (Vec<TrackId>, Vec<TrackId>) {
    let s = p.sequence(seq).unwrap();
    (s.video_tracks.iter().map(|t| t.id).collect(), s.audio_tracks.iter().map(|t| t.id).collect())
}

/// Items on a track as (start, duration) in seconds, rounded to the millisecond.
pub fn layout(p: &Project, seq: SequenceId, track: TrackId) -> Vec<(f64, f64)> {
    let r = |t: Time| (t.secs() * 1000.0).round() / 1000.0;
    p.sequence(seq).unwrap().track(track).unwrap().items.iter().map(|i| (r(i.start), r(i.duration))).collect()
}

pub fn assert_valid(p: &Project) {
    if let Err(e) = p.validate() {
        panic!("project invalid:\n{}", e.join("\n"));
    }
}
