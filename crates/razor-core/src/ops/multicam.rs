//! Multicam: the same moment shot on several cameras, lined up by audio sync, cut by switching
//! angles live, then flattened back to plain clips.
//!
//! Time: an angle's source time = multicam time + `Angle::offset`. `create_multicam` takes where
//! each angle starts on a shared clock (what sync analysis reports) and works the offsets out.

use super::common::*;
use super::timeline::{locate, shift_item_keys, track_at, PlaceMode, MIN_DURATION};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::EditResult;

impl Project {
    /// Make a multicam clip from files and where each one starts on a shared clock (audio sync
    /// analysis gives these: a camera that started recording 2 s after the first has 2 s;
    /// negative is fine). It runs from the earliest start to the latest end. Angles are named
    /// after their files.
    pub fn create_multicam(&mut self, name: &str, angles: Vec<(MediaId, Time)>) -> EditResult<MulticamId> {
        if angles.is_empty() {
            return Err(invalid("a multicam needs at least one angle"));
        }
        let mut list = Vec::new();
        let first = angles.iter().map(|a| a.1).min().unwrap();
        let mut end = Time::ZERO;
        for (m, start) in &angles {
            let media = self.media(*m).ok_or_else(|| not_found(m))?;
            if media.info.duration >= Time::MAX {
                return Err(invalid(format!("{} is a still; multicam angles are video or sound files", media.name)));
            }
            end = end.max(*start - first + media.info.duration);
            list.push(Angle { name: media.name.clone(), media: *m, offset: first - *start });
        }
        let id: MulticamId = self.alloc();
        self.multicams.push(Multicam { id, name: name.to_string(), angles: list, duration: end });
        Ok(id)
    }

    pub fn rename_angle(&mut self, mc: MulticamId, angle: u32, name: &str) -> EditResult<()> {
        let m = self.multicams.iter_mut().find(|m| m.id == mc).ok_or_else(|| not_found(mc))?;
        m.angles.get_mut(angle as usize).ok_or_else(|| not_found(format!("angle {angle}")))?.name = name.to_string();
        Ok(())
    }

    /// Put a multicam clip on the timeline: the picture of `angle` on `video_track` and the sound
    /// of `audio_angle` (the same angle when None, or the first angle with sound) on
    /// `audio_track`, linked. `range` is multicam time (all of it when None).
    #[allow(clippy::too_many_arguments)]
    pub fn add_multicam_clip(
        &mut self,
        seq: SequenceId,
        mc: MulticamId,
        range: Option<TimeRange>,
        at: Time,
        video_track: Option<TrackId>,
        audio_track: Option<TrackId>,
        angle: u32,
        audio_angle: Option<u32>,
        mode: PlaceMode,
    ) -> EditResult<Vec<ItemId>> {
        let m = self.multicam(mc).ok_or_else(|| not_found(mc))?;
        let n = m.angles.len() as u32;
        if angle >= n || audio_angle.map(|a| a >= n).unwrap_or(false) {
            return Err(invalid("no such angle"));
        }
        let has_sound = |i: u32| self.media(m.angles[i as usize].media).map(|x| x.info.has_audio()).unwrap_or(false);
        let sound = match audio_angle {
            Some(a) if !has_sound(a) => return Err(invalid(format!("angle {a} has no sound"))),
            Some(a) => Some(a),
            None if has_sound(angle) => Some(angle),
            None => (0..n).find(|i| has_sound(*i)),
        };
        let full = TimeRange::new(Time::ZERO, m.duration);
        let r = range.unwrap_or(full);
        let r = TimeRange::new(r.start.max(Time::ZERO), r.end.min(m.duration));
        if r.duration() < MIN_DURATION {
            return Err(invalid("range too short"));
        }
        let name = m.name.clone();
        let want_audio = audio_track.is_some() && sound.is_some();
        let link: Option<LinkId> = (video_track.is_some() && want_audio).then(|| self.alloc());
        let mk = |p: &Project, video: bool, audio_angle: Option<u32>| Item {
            id: p.alloc(),
            name: name.clone(),
            start: at,
            duration: r.duration(),
            kind: ItemKind::Multicam { multicam: mc, source_in: r.start, angle, audio_angle },
            effects: p.intrinsic_effects(video, !video),
            enabled: true,
            link,
            group: None,
            label: Default::default(),
            markers: Vec::new(),
        };
        let mut parts = Vec::new();
        if let Some(vt) = video_track {
            parts.push((vt, mk(self, true, None)));
        }
        if let (Some(at_), true) = (audio_track, want_audio) {
            parts.push((at_, mk(self, false, sound)));
        }
        if parts.is_empty() {
            return Err(invalid("no track to put it on"));
        }
        self.place_items(seq, parts, mode)
    }

    /// Show `angle` for the whole clip (sound clips switch their sound angle).
    pub fn set_angle(&mut self, seq: SequenceId, item: ItemId, angle: u32) -> EditResult<()> {
        let s = self.seq(seq)?;
        let t = s.track_of(item).ok_or_else(|| not_found(item))?;
        if t.locked {
            return Err(crate::EditError::Locked);
        }
        let audio = t.kind == TrackKind::Audio;
        let ItemKind::Multicam { multicam, .. } = s.item(item).unwrap().kind else {
            return Err(invalid("not a multicam clip"));
        };
        if angle as usize >= self.multicam(multicam).map(|m| m.angles.len()).unwrap_or(0) {
            return Err(invalid("no such angle"));
        }
        let it = self.seq_mut(seq)?.item_mut(item).unwrap();
        if let ItemKind::Multicam { angle: a, audio_angle, .. } = &mut it.kind {
            if audio {
                *audio_angle = Some(angle);
            } else {
                *a = angle;
            }
        }
        Ok(())
    }

    /// Live switching: cut the multicam clip at `at` and show `angle` from there to the end of
    /// the clip (the next switch cuts it again). With `audio_follows`, the linked multicam sound
    /// switches too. Returns the clip now showing `angle` from `at`.
    pub fn switch_angle_at(&mut self, seq: SequenceId, item: ItemId, at: Time, angle: u32, audio_follows: bool) -> EditResult<ItemId> {
        let s = self.seq(seq)?;
        let it = s.item(item).ok_or_else(|| not_found(item))?;
        let ItemKind::Multicam { multicam, .. } = it.kind else {
            return Err(invalid("not a multicam clip"));
        };
        if at < it.start || at >= it.end() {
            return Err(invalid("the switch point has to be inside the clip"));
        }
        if angle as usize >= self.multicam(multicam).map(|m| m.angles.len()).unwrap_or(0) {
            return Err(invalid("no such angle"));
        }
        let mut targets = vec![item];
        if audio_follows {
            for id in self.expand_linked(seq, &[item]) {
                if id != item && matches!(s.item(id).map(|i| &i.kind), Some(ItemKind::Multicam { multicam: m, .. }) if *m == multicam) {
                    targets.push(id);
                }
            }
        }
        let start = it.start;
        let pieces = if at == start {
            targets.clone()
        } else {
            let mut right = self.split_items(seq, &targets, at)?;
            if right.is_empty() {
                return Err(crate::EditError::Locked);
            }
            // Keep the piece on `item`'s track first.
            let track = self.seq(seq)?.track_of(item).unwrap().id;
            right.sort_by_key(|id| self.seq(seq).ok().and_then(|s| s.track_of(*id)).map(|t| t.id != track));
            right
        };
        for id in &pieces {
            self.set_angle(seq, *id, angle)?;
        }
        Ok(pieces[0])
    }

    /// Turn multicam clips (all of them in the sequence when `items` is empty) into plain clips
    /// of the angle each one shows. A clip that reaches past the angle's file is cut to it; one
    /// showing an angle with nothing there (or no picture or sound for its track) is removed.
    /// Returns the ids flattened (they keep their ids).
    pub fn flatten_multicam(&mut self, seq: SequenceId, items: &[ItemId]) -> EditResult<Vec<ItemId>> {
        let s = self.seq(seq)?;
        let targets: Vec<ItemId> = s
            .items()
            .filter(|i| matches!(i.kind, ItemKind::Multicam { .. }) && (items.is_empty() || items.contains(&i.id)))
            .map(|i| i.id)
            .collect();
        let mut done = Vec::new();
        let mut doomed = Vec::new();
        for id in targets {
            let s = self.seq(seq)?;
            let (v, ti, ii) = locate(s, id).unwrap();
            let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
            if t.locked {
                return Err(crate::EditError::Locked);
            }
            let it = t.items[ii].clone();
            let ItemKind::Multicam { multicam, source_in, angle, audio_angle } = it.kind else { continue };
            let use_angle = if v { angle } else { audio_angle.unwrap_or(angle) };
            let mc = self.multicam(multicam).ok_or_else(|| not_found(multicam))?;
            let a = mc.angles.get(use_angle as usize).ok_or_else(|| invalid("no such angle"))?;
            let media = self.media(a.media).ok_or_else(|| not_found(a.media))?;
            let stream = if v {
                media.info.video.as_ref().map(|_| Stream::Video)
            } else {
                media.info.audio.first().map(|x| Stream::Audio { index: x.stream_index })
            };
            let src = source_in + a.offset;
            let head = (-src).max(Time::ZERO);
            let tail = (src + it.duration - media.info.duration).max(Time::ZERO);
            let (Some(stream), true) = (stream, head + tail + MIN_DURATION <= it.duration) else {
                doomed.push(id);
                continue;
            };
            let media_id = a.media;
            let s = self.seq_mut(seq)?;
            let t = track_at(s, v, ti);
            let flat = &mut t.items[ii];
            let (old_start, old_end) = (flat.start, flat.end());
            flat.kind = ItemKind::Media { media: media_id, source_in: src + head, speed: Speed::default(), stream };
            flat.start += head;
            flat.duration -= head + tail;
            shift_item_keys(flat, -head);
            flat.markers.retain(|m| m.time >= Time::ZERO && m.time < flat.duration);
            let (new_start, new_end) = (flat.start, flat.end());
            follow_edges(t, &[(old_start, new_start), (old_end, new_end)]);
            done.push(id);
        }
        if !doomed.is_empty() {
            self.remove_items(seq, &doomed, false)?;
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{resolve_audio, resolve_frame, AudioSource, LayerSource};
    use crate::testutil::*;

    #[test]
    fn create_switch_flatten() {
        let (mut p, seq, a) = project();
        let b = add_media(&mut p, "cam b", 20.0, true, 1);
        let (v, au) = tracks(&p, seq);
        // Camera B started 2 s after A.
        let mc = p.create_multicam("Game", vec![(a, Time::ZERO), (b, secs(2.0))]).unwrap();
        assert_eq!(p.multicam(mc).unwrap().duration, secs(22.0));
        let ids = p.add_multicam_clip(seq, mc, None, Time::ZERO, Some(v[0]), Some(au[0]), 0, None, PlaceMode::Overwrite).unwrap();
        assert_eq!(ids.len(), 2);
        let b1 = p.switch_angle_at(seq, ids[0], secs(5.0), 1, false).unwrap();
        let a2 = p.switch_angle_at(seq, b1, secs(10.0), 0, false).unwrap();
        assert_eq!(layout(&p, seq, v[0]), vec![(0.0, 5.0), (5.0, 5.0), (10.0, 12.0)]);
        // Sound stays on angle A.
        assert_eq!(layout(&p, seq, au[0]), vec![(0.0, 22.0)]);
        // At 7 s the picture is camera B, 5 s into its file.
        let g = resolve_frame(&p, seq, secs(7.0)).unwrap();
        match &g.layers[0].source {
            LayerSource::Media { media, time, .. } => assert_eq!((*media, *time), (b, secs(5.0))),
            other => panic!("{other:?}"),
        }
        let ag = resolve_audio(&p, seq, TimeRange::new(secs(7.0), secs(8.0))).unwrap();
        assert!(matches!(ag.segments[0].source, AudioSource::Media { media, .. } if media == a));
        assert_valid(&p);

        let flat = p.flatten_multicam(seq, &[]).unwrap();
        assert_eq!(flat.len(), 4);
        let s = p.sequence(seq).unwrap();
        let it = s.item(b1).unwrap();
        assert_eq!((it.media(), it.source_in()), (Some(b), Some(secs(3.0))));
        // Camera A's file is 20 s, so the last piece stops there.
        let it = s.item(a2).unwrap();
        assert_eq!((it.start, it.duration, it.source_in()), (secs(10.0), secs(10.0), Some(secs(10.0))));
        assert_eq!(layout(&p, seq, au[0]), vec![(0.0, 20.0)]);
        assert_valid(&p);
    }

    #[test]
    fn angle_without_footage_shows_nothing() {
        let (mut p, seq, a) = project();
        let b = add_media(&mut p, "cam b", 20.0, true, 1);
        let (v, _) = tracks(&p, seq);
        // Camera B started 2 s late: angle B has nothing for the first 2 s.
        let mc = p.create_multicam("Late", vec![(a, Time::ZERO), (b, secs(2.0))]).unwrap();
        p.add_multicam_clip(seq, mc, None, Time::ZERO, Some(v[0]), None, 1, None, PlaceMode::Overwrite).unwrap();
        assert!(resolve_frame(&p, seq, secs(1.0)).unwrap().layers.is_empty());
        assert_eq!(resolve_frame(&p, seq, secs(3.0)).unwrap().layers.len(), 1);
        // B's file runs to 22 s on the multicam clock, so it still shows just before that.
        assert_eq!(resolve_frame(&p, seq, secs(21.9)).unwrap().layers.len(), 1);
    }

    #[test]
    fn audio_follows_and_bounds() {
        let (mut p, seq, a) = project();
        let b = add_media(&mut p, "cam b", 20.0, true, 1);
        let (v, au) = tracks(&p, seq);
        let mc = p.create_multicam("Two", vec![(a, secs(1.0)), (b, Time::ZERO)]).unwrap();
        let ids = p.add_multicam_clip(seq, mc, Some(TimeRange::new(secs(0.0), secs(10.0))), Time::ZERO, Some(v[0]), Some(au[0]), 0, None, PlaceMode::Overwrite).unwrap();
        p.switch_angle_at(seq, ids[0], secs(4.0), 1, true).unwrap();
        let s = p.sequence(seq).unwrap();
        let right_audio = &s.audio_tracks[0].items[1];
        assert!(matches!(right_audio.kind, ItemKind::Multicam { audio_angle: Some(1), .. }));
        assert_eq!(right_audio.link, s.video_tracks[0].items[1].link);
        assert!(p.switch_angle_at(seq, ids[0], secs(30.0), 1, false).is_err());
        assert!(p.switch_angle_at(seq, ids[0], secs(1.0), 7, false).is_err());
        // Angle A starts 1 s into the multicam: flattening the first piece cuts that second off.
        p.flatten_multicam(seq, &[ids[0]]).unwrap();
        assert_eq!(layout(&p, seq, v[0])[0], (1.0, 3.0));
        assert_valid(&p);
    }
}
