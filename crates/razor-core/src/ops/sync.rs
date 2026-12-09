//! Synchronize and merge clips: line a separately recorded sound file up with a camera clip at
//! the offset audio sync analysis found, link them, and optionally mute or replace the camera's
//! own sound.
//!
//! Offsets: `offset` is where the external file is when the camera is at source time zero, so
//! external source time = camera source time + offset. A recorder started 3 s before the camera
//! has offset +3 s.

use super::common::*;
use super::speed::local_ranges_for_source;
use super::timeline::{move_head, move_tail, PlaceMode, MIN_DURATION};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::EditResult;

impl Project {
    /// The camera's own sound: audio items linked to `video` from the same file.
    pub fn camera_audio(&self, seq: SequenceId, video: ItemId) -> EditResult<Vec<ItemId>> {
        let s = self.seq(seq)?;
        let v = s.item(video).ok_or_else(|| not_found(video))?;
        let (Some(l), Some(m)) = (v.link, v.media()) else { return Ok(Vec::new()) };
        Ok(s.audio_tracks.iter().flat_map(|t| t.items.iter()).filter(|i| i.link == Some(l) && i.media() == Some(m)).map(|i| i.id).collect())
    }

    /// An audio item of `media` (stream `stream`) lined up with the camera clip `video` at
    /// `offset`, cut to where both exist and snapped to frames. `base` keeps an existing item's
    /// id, name and effects.
    fn synced_audio(&self, seq: SequenceId, video: ItemId, media: MediaId, stream: u32, offset: Time, base: Option<Item>) -> EditResult<Item> {
        let s = self.seq(seq)?;
        let rate = s.settings.rate;
        let v = s.item(video).ok_or_else(|| not_found(video))?;
        let ItemKind::Media { source_in: vsin, speed: vspeed, stream: Stream::Video, .. } = &v.kind else {
            return Err(invalid("sync needs a camera clip (a video item from a file)"));
        };
        let m = self.media(media).ok_or_else(|| not_found(media))?;
        if !m.info.audio.iter().any(|a| a.stream_index == stream) {
            return Err(invalid(format!("{} has no audio stream {stream}", m.name)));
        }
        let len = m.info.duration;
        let mut it = base.unwrap_or_else(|| Item {
            id: self.alloc(),
            name: m.name.clone(),
            start: Time::ZERO,
            duration: Time::ZERO,
            kind: ItemKind::Adjustment,
            effects: self.intrinsic_effects(false, true),
            enabled: true,
            link: None,
            group: None,
            label: m.label,
            markers: Vec::new(),
        });
        it.start = v.start;
        it.duration = v.duration;
        it.kind = ItemKind::Media { media, source_in: *vsin + offset, speed: vspeed.clone(), stream: Stream::Audio { index: stream } };
        it.markers.clear();
        // Keep the part of the camera clip the recording covers (the longest stretch of it).
        let cover = local_ranges_for_source(&it, TimeRange::new(Time::ZERO, len.min(Time::MAX)));
        let r = cover.into_iter().max_by_key(|r| r.duration()).ok_or_else(|| invalid("the recording doesn't overlap this clip at that offset"))?;
        // On frames, inside the coverage.
        let a = (it.start + r.start).round_frame(rate);
        let a = (if a < it.start + r.start { a + rate.frame_duration() } else { a }) - it.start;
        let b = (it.start + r.end).floor_frame(rate) - it.start;
        if b - a < MIN_DURATION {
            return Err(invalid("the recording barely overlaps this clip at that offset"));
        }
        let tail = it.duration - b;
        move_head(&mut it, a);
        move_tail(&mut it, -tail);
        if let Some(sin) = it.source_in_mut() {
            *sin = (*sin).max(Time::ZERO);
        }
        Ok(it)
    }

    /// First unlocked audio track (trying `prefer` first) free over `range` and holding nothing
    /// with `link`; adds a track when none is.
    fn free_audio_track(&mut self, seq: SequenceId, range: TimeRange, prefer: Option<TrackId>, link: Option<LinkId>) -> EditResult<TrackId> {
        let s = self.seq(seq)?;
        let ok = |t: &Track| !t.locked && !t.items.iter().any(|i| i.range().overlaps(range) || (link.is_some() && i.link == link));
        if let Some(t) = prefer.and_then(|p| s.audio_tracks.iter().find(|t| t.id == p)).filter(|t| ok(t)) {
            return Ok(t.id);
        }
        if let Some(t) = s.audio_tracks.iter().find(|t| ok(t)) {
            return Ok(t.id);
        }
        self.add_track(seq, TrackKind::Audio, None)
    }

    fn link_and_place(&mut self, seq: SequenceId, video: ItemId, mut audio: Item, prefer: Option<TrackId>, mute_camera: bool) -> EditResult<LinkId> {
        let cams = self.camera_audio(seq, video)?;
        let existing = self.seq(seq)?.item(video).ok_or_else(|| not_found(video))?.link;
        let link = match existing {
            Some(l) => l,
            None => {
                let l: LinkId = self.alloc();
                self.seq_mut(seq)?.item_mut(video).unwrap().link = Some(l);
                l
            }
        };
        audio.link = Some(link);
        let track = self.free_audio_track(seq, audio.range(), prefer, Some(link))?;
        self.place_item(seq, track, audio, PlaceMode::Overwrite)?;
        if mute_camera {
            let s = self.seq_mut(seq)?;
            for id in cams {
                if let Some(i) = s.item_mut(id) {
                    i.enabled = false;
                }
            }
        }
        Ok(link)
    }

    /// Synchronize a camera clip with an audio item already on the timeline (external sound of
    /// the same take): the audio item moves and slips so it plays in sync, gets cut to the
    /// camera clip, and links to it. It stays on its track when that's free there, otherwise it
    /// goes to the first free audio track (one is added if needed). Returns the link.
    pub fn merge_clips(&mut self, seq: SequenceId, video: ItemId, audio: ItemId, offset: Time, mute_camera_audio: bool) -> EditResult<LinkId> {
        let s = self.seq(seq)?;
        let a = s.item(audio).ok_or_else(|| not_found(audio))?.clone();
        let at = s.track_of(audio).unwrap();
        if at.locked {
            return Err(crate::EditError::Locked);
        }
        let prefer = at.id;
        let ItemKind::Media { media, stream: Stream::Audio { index }, .. } = a.kind else {
            return Err(invalid("merge needs an audio item from a file"));
        };
        if self.camera_audio(seq, video)?.contains(&audio) {
            return Err(invalid("that's the camera's own sound"));
        }
        let synced = self.synced_audio(seq, video, media, index, offset, Some(Item { link: None, ..a }))?;
        self.remove_items(seq, &[audio], false)?;
        self.link_and_place(seq, video, synced, Some(prefer), mute_camera_audio)
    }

    /// Add a separately recorded sound file in sync with a camera clip (first audio stream),
    /// linked to it, on `track` when that's free there, else the first free audio track.
    pub fn add_synced_audio(&mut self, seq: SequenceId, video: ItemId, media: MediaId, offset: Time, track: Option<TrackId>, mute_camera_audio: bool) -> EditResult<ItemId> {
        let stream = self.media(media).ok_or_else(|| not_found(media))?.info.audio.first().map(|a| a.stream_index).ok_or_else(|| invalid("that file has no sound"))?;
        let synced = self.synced_audio(seq, video, media, stream, offset, None)?;
        let id = synced.id;
        self.link_and_place(seq, video, synced, track, mute_camera_audio)?;
        Ok(id)
    }

    /// Replace a camera clip's own sound with a separately recorded file, in sync, on the track
    /// the camera sound was on.
    pub fn replace_audio(&mut self, seq: SequenceId, video: ItemId, media: MediaId, offset: Time) -> EditResult<ItemId> {
        let cams = self.camera_audio(seq, video)?;
        let first_track = cams.first().and_then(|id| self.seq(seq).ok()?.track_of(*id).map(|t| t.id));
        // Build first so a bad offset leaves the camera sound alone.
        let stream = self.media(media).ok_or_else(|| not_found(media))?.info.audio.first().map(|a| a.stream_index).ok_or_else(|| invalid("that file has no sound"))?;
        self.synced_audio(seq, video, media, stream, offset, None)?;
        self.remove_items(seq, &cams, false)?;
        self.add_synced_audio(seq, video, media, offset, first_track, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    #[test]
    fn merge_lines_up_and_links() {
        let (mut p, seq, cam) = project();
        let (v, a) = tracks(&p, seq);
        let rec = add_media(&mut p, "recorder", 30.0, false, 1);
        let ids = p.add_clip(seq, cam, Some(TimeRange::new(secs(5.0), secs(15.0))), secs(2.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let ext = p.add_clip(seq, rec, Some(TimeRange::new(secs(0.0), secs(30.0))), secs(20.0), None, Some(a[1]), PlaceMode::Overwrite).unwrap()[0];
        let link = p.merge_clips(seq, ids[0], ext, secs(3.0), true).unwrap();
        let s = p.sequence(seq).unwrap();
        let synced = s.item(ext).unwrap();
        assert_eq!(synced.start, secs(2.0));
        assert_eq!(synced.duration, secs(10.0));
        assert_eq!(synced.source_in(), Some(secs(8.0)));
        assert_eq!(synced.link, Some(link));
        assert_eq!(s.item(ids[0]).unwrap().link, Some(link));
        assert!(!s.item(ids[1]).unwrap().enabled, "camera sound muted");
        assert_eq!(s.track_of(ext).unwrap().id, a[1]);
        assert_valid(&p);
        // Moving the picture takes the synced sound along.
        let all = p.expand_linked(seq, &[ids[0]]);
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn late_recorder_and_speed() {
        let (mut p, seq, cam) = project();
        let (v, a) = tracks(&p, seq);
        let rec = add_media(&mut p, "recorder", 8.0, false, 1);
        let ids = p.add_clip(seq, cam, Some(TimeRange::new(secs(5.0), secs(15.0))), secs(2.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        // Recorder started 7 s after the camera: camera 5..15 is recorder -2..8, so it covers
        // the clip from 2 s in, to the end.
        let id = p.add_synced_audio(seq, ids[0], rec, secs(-7.0), None, false).unwrap();
        let s = p.sequence(seq).unwrap();
        let it = s.item(id).unwrap();
        assert_eq!((it.start, it.duration, it.source_in()), (secs(4.0), secs(8.0), Some(secs(0.0))));
        // Camera sound is on A1 over that range, so it went to A2.
        assert_eq!(s.track_of(id).unwrap().id, a[1]);
        assert!(s.item(ids[1]).unwrap().enabled);
        assert_valid(&p);

        // At 2x the external sound plays at 2x too and stays in sync.
        let (mut p, seq, cam) = project();
        let (v, a) = tracks(&p, seq);
        let rec = add_media(&mut p, "recorder", 60.0, false, 1);
        let ids = p.add_clip(seq, cam, Some(TimeRange::new(secs(0.0), secs(10.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        p.set_speed(seq, ids[0], 2.0, false, false).unwrap();
        let id = p.replace_audio(seq, ids[0], rec, secs(1.0)).unwrap();
        let s = p.sequence(seq).unwrap();
        let (vi, ai) = (s.item(ids[0]).unwrap(), s.item(id).unwrap());
        assert!(s.item(ids[1]).is_none(), "camera sound replaced");
        assert_eq!(s.track_of(id).unwrap().id, a[0]);
        for t in [0.0, 1.3, 4.9] {
            let local = secs(t);
            assert_eq!(ai.source_time(local).unwrap(), vi.source_time(local).unwrap() + secs(1.0));
        }
        assert_valid(&p);
    }

    #[test]
    fn offsets_that_miss_are_refused() {
        let (mut p, seq, cam) = project();
        let (v, a) = tracks(&p, seq);
        let rec = add_media(&mut p, "recorder", 5.0, false, 1);
        let ids = p.add_clip(seq, cam, Some(TimeRange::new(secs(0.0), secs(4.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        assert!(p.add_synced_audio(seq, ids[0], rec, secs(-60.0), None, false).is_err());
        assert!(p.replace_audio(seq, ids[0], rec, secs(100.0)).is_err());
        // Nothing changed: the camera sound is still there.
        assert!(p.sequence(seq).unwrap().item(ids[1]).is_some());
    }
}
