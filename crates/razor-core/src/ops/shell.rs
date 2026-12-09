//! Edits the editor shell needs on top of `timeline.rs` and `effects.rs`: in and out marks,
//! sequence settings, adding probed media to the bin, the timeline clipboard (copy, paste,
//! Alt-drag duplicate) and title clips. Owned by the shell agent.

use super::timeline::PlaceMode;
use crate::ids::*;
use crate::media::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::Time;
use crate::{EditError, EditResult};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// One copied item. `track` counts from the lowest copied track of the same kind, `offset`
/// from the earliest copied item, so a paste lands the same shape anywhere.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub kind: TrackKind,
    pub track: usize,
    pub offset: Time,
    pub item: Item,
}

/// Items copied off a timeline (Ctrl+C), ready to paste (Ctrl+V) or duplicate (Alt-drag).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Clipboard {
    pub items: Vec<ClipboardItem>,
    /// From the earliest start to the latest end.
    pub duration: Time,
}

impl Clipboard {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

impl Project {
    /// Set the sequence in mark. An out mark at or before it is cleared.
    pub fn set_mark_in(&mut self, seq: SequenceId, t: Option<Time>) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        s.mark_in = t.map(|t| t.max(Time::ZERO));
        if let (Some(i), Some(o)) = (s.mark_in, s.mark_out) {
            if o <= i {
                s.mark_out = None;
            }
        }
        Ok(())
    }

    /// Set the sequence out mark. An in mark at or after it is cleared.
    pub fn set_mark_out(&mut self, seq: SequenceId, t: Option<Time>) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        s.mark_out = t.map(|t| t.max(Time::ZERO));
        if let (Some(i), Some(o)) = (s.mark_in, s.mark_out) {
            if i >= o {
                s.mark_in = None;
            }
        }
        Ok(())
    }

    /// Canvas size, frame rate and audio format of a sequence (9:16, 16:9, 1:1, 4:5 presets).
    pub fn set_sequence_settings(&mut self, seq: SequenceId, settings: SequenceSettings) -> EditResult<()> {
        if settings.width < 16 || settings.height < 16 || settings.rate.num == 0 || settings.rate.den == 0 {
            return Err(EditError::Invalid("canvas too small or frame rate is zero".into()));
        }
        self.seq_mut(seq)?.settings = settings;
        Ok(())
    }

    /// Put a probed file in the bin. Returns the new media id.
    pub fn add_media_item(&mut self, path: &str, name: &str, info: MediaInfo, bin: Option<BinId>) -> MediaId {
        let id: MediaId = self.alloc();
        self.media.push(MediaItem {
            id,
            path: path.to_string(),
            name: name.to_string(),
            bin,
            info,
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: Vec::new(),
        });
        id
    }

    /// Copy items (pass linked partners too if they should come along).
    pub fn copy_items(&self, seq: SequenceId, ids: &[ItemId]) -> EditResult<Clipboard> {
        let s = self.seq(seq)?;
        let mut found: Vec<(TrackKind, usize, Item)> = Vec::new();
        for (list, kind) in [(&s.video_tracks, TrackKind::Video), (&s.audio_tracks, TrackKind::Audio)] {
            for (ti, t) in list.iter().enumerate() {
                for it in &t.items {
                    if ids.contains(&it.id) {
                        found.push((kind, ti, it.clone()));
                    }
                }
            }
        }
        if found.is_empty() {
            return Err(not_found("nothing to copy"));
        }
        let start = found.iter().map(|f| f.2.start).min().unwrap();
        let end = found.iter().map(|f| f.2.end()).max().unwrap();
        let low = |k: TrackKind| found.iter().filter(|f| f.0 == k).map(|f| f.1).min().unwrap_or(0);
        let (lv, la) = (low(TrackKind::Video), low(TrackKind::Audio));
        let items = found
            .into_iter()
            .map(|(kind, ti, item)| ClipboardItem {
                kind,
                track: ti - if kind == TrackKind::Video { lv } else { la },
                offset: item.start - start,
                item,
            })
            .collect();
        Ok(Clipboard { items, duration: end - start })
    }

    /// Paste at `at`. Video items land from video track `video_base` up, audio from
    /// `audio_base` down; missing tracks are added. Every pasted item gets fresh ids, and items
    /// that were linked to each other stay linked to each other. Insert opens a gap the length
    /// of the clipboard on every sync-locked track first.
    pub fn paste_clipboard(
        &mut self,
        seq: SequenceId,
        clip: &Clipboard,
        at: Time,
        video_base: usize,
        audio_base: usize,
        mode: PlaceMode,
    ) -> EditResult<Vec<ItemId>> {
        if clip.is_empty() {
            return Ok(Vec::new());
        }
        let at = at.max(Time::ZERO);
        // Make sure every destination track exists.
        for kind in [TrackKind::Video, TrackKind::Audio] {
            let base = if kind == TrackKind::Video { video_base } else { audio_base };
            let need = clip.items.iter().filter(|c| c.kind == kind).map(|c| base + c.track + 1).max().unwrap_or(0);
            loop {
                let s = self.seq(seq)?;
                let have = if kind == TrackKind::Video { s.video_tracks.len() } else { s.audio_tracks.len() };
                if have >= need {
                    break;
                }
                self.add_track(seq, kind, None)?;
            }
        }
        let s = self.seq(seq)?;
        let dest = |c: &ClipboardItem| -> TrackId {
            if c.kind == TrackKind::Video { s.video_tracks[video_base + c.track].id } else { s.audio_tracks[audio_base + c.track].id }
        };
        let targets: Vec<(TrackId, Item)> = clip.items.iter().map(|c| (dest(c), c.item.clone())).collect();
        if mode == PlaceMode::Insert {
            let dest_ids: Vec<TrackId> = targets.iter().map(|t| t.0).collect();
            let tracks: Vec<TrackId> = s.tracks().filter(|t| !t.locked && (t.sync_lock || dest_ids.contains(&t.id))).map(|t| t.id).collect();
            self.insert_gap(seq, at, clip.duration, &tracks)?;
        }
        let mut links: HashMap<LinkId, LinkId> = HashMap::new();
        let mut groups: HashMap<GroupId, GroupId> = HashMap::new();
        let mut out = Vec::new();
        for (c, (track, mut item)) in clip.items.iter().zip(targets) {
            item.id = self.alloc();
            item.start = at + c.offset;
            for e in &mut item.effects {
                e.id = self.alloc();
            }
            for m in &mut item.markers {
                m.id = self.alloc();
            }
            if let ItemKind::Generator(e) = &mut item.kind {
                e.id = self.alloc();
            }
            item.link = item.link.map(|l| *links.entry(l).or_insert_with(|| self.alloc()));
            item.group = item.group.map(|g| *groups.entry(g).or_insert_with(|| self.alloc()));
            out.push(self.place_item(seq, track, item, PlaceMode::Overwrite)?);
        }
        Ok(out)
    }

    /// Copies of `ids` moved by `delta` and `track_delta` tracks (up for video, down for
    /// audio), the originals untouched (Alt-drag). Returns the copies.
    pub fn duplicate_items(&mut self, seq: SequenceId, ids: &[ItemId], delta: Time, track_delta: i32, mode: PlaceMode) -> EditResult<Vec<ItemId>> {
        let clip = self.copy_items(seq, ids)?;
        let s = self.seq(seq)?;
        let mut start = Time::MAX;
        let (mut lv, mut la) = (usize::MAX, usize::MAX);
        for (list, low) in [(&s.video_tracks, &mut lv), (&s.audio_tracks, &mut la)] {
            for (ti, t) in list.iter().enumerate() {
                for it in t.items.iter().filter(|i| ids.contains(&i.id)) {
                    *low = (*low).min(ti);
                    start = start.min(it.start);
                }
            }
        }
        let shift = |low: usize| -> EditResult<usize> {
            if low == usize::MAX {
                return Ok(0);
            }
            let to = low as i64 + track_delta as i64;
            if to < 0 {
                return Err(EditError::Invalid("no track there".into()));
            }
            Ok(to as usize)
        };
        let (vb, ab) = (shift(lv)?, shift(la)?);
        self.paste_clipboard(seq, &clip, start + delta, vb, ab, mode)
    }

    /// A title clip with default styling, placed with overwrite. Returns its id.
    pub fn add_title(&mut self, seq: SequenceId, track: TrackId, at: Time, duration: Time, text: &str) -> EditResult<ItemId> {
        let item = Item {
            id: self.alloc(),
            name: text.to_string(),
            start: at.max(Time::ZERO),
            duration,
            kind: ItemKind::Title(Title {
                text: text.to_string(),
                style: TextStyle::default(),
                position: [0.5, 0.5],
                max_width: 0.9,
                anim_in: TextAnim::None,
                anim_out: TextAnim::None,
                anim_duration: Time::from_millis(400),
            }),
            effects: self.intrinsic_effects(true, false),
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: Vec::new(),
        };
        self.place_item(seq, track, item, PlaceMode::Overwrite)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::TimeRange;

    fn secs(s: f64) -> Time {
        Time::from_secs(s)
    }

    fn project() -> (Project, SequenceId, MediaId) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let info = MediaInfo {
            kind: MediaKind::Video,
            duration: secs(20.0),
            video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        };
        let m = p.add_media_item("x.mp4", "x", info, None);
        (p, seq, m)
    }

    #[test]
    fn marks_clear_each_other() {
        let (mut p, seq, _) = project();
        p.set_mark_in(seq, Some(secs(2.0))).unwrap();
        p.set_mark_out(seq, Some(secs(5.0))).unwrap();
        assert_eq!(p.sequence(seq).unwrap().mark_in, Some(secs(2.0)));
        p.set_mark_in(seq, Some(secs(6.0))).unwrap();
        assert_eq!(p.sequence(seq).unwrap().mark_out, None);
        p.set_mark_out(seq, Some(secs(1.0))).unwrap();
        assert_eq!(p.sequence(seq).unwrap().mark_in, None);
        assert_eq!(p.sequence(seq).unwrap().mark_out, Some(secs(1.0)));
    }

    #[test]
    fn copy_paste_fresh_ids_and_links() {
        let (mut p, seq, m) = project();
        let s = p.sequence(seq).unwrap();
        let (v1, a1) = (s.video_tracks[0].id, s.audio_tracks[0].id);
        let ids = p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(3.0))), secs(1.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let clip = p.copy_items(seq, &ids).unwrap();
        assert_eq!(clip.duration, secs(3.0));
        let new = p.paste_clipboard(seq, &clip, secs(10.0), 1, 0, PlaceMode::Overwrite).unwrap();
        assert_eq!(new.len(), 2);
        let s = p.sequence(seq).unwrap();
        let (a, b) = (s.item(new[0]).unwrap(), s.item(new[1]).unwrap());
        assert_eq!(a.start, secs(10.0));
        assert!(a.link.is_some());
        assert_eq!(a.link, b.link);
        assert_ne!(a.link, s.item(ids[0]).unwrap().link);
        assert_ne!(a.effects[0].id, s.item(ids[0]).unwrap().effects[0].id);
        // Video went to V2, audio stayed on A1.
        assert_eq!(s.track_of(new[0]).unwrap().id, s.video_tracks[1].id);
        assert_eq!(s.track_of(new[1]).unwrap().id, a1);
    }

    #[test]
    fn paste_adds_missing_tracks() {
        let (mut p, seq, m) = project();
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        let ids = p.add_clip(seq, m, None, Time::ZERO, Some(v1), None, PlaceMode::Overwrite).unwrap();
        let clip = p.copy_items(seq, &ids).unwrap();
        p.paste_clipboard(seq, &clip, Time::ZERO, 3, 0, PlaceMode::Overwrite).unwrap();
        assert_eq!(p.sequence(seq).unwrap().video_tracks.len(), 4);
        assert_eq!(p.sequence(seq).unwrap().video_tracks[3].items.len(), 1);
    }

    #[test]
    fn duplicate_keeps_originals() {
        let (mut p, seq, m) = project();
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        let ids = p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(2.0))), Time::ZERO, Some(v1), None, PlaceMode::Overwrite).unwrap();
        let copies = p.duplicate_items(seq, &ids, secs(5.0), 1, PlaceMode::Overwrite).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.item(ids[0]).unwrap().start, Time::ZERO);
        assert_eq!(s.item(copies[0]).unwrap().start, secs(5.0));
        assert_eq!(s.track_of(copies[0]).unwrap().id, s.video_tracks[1].id);
        assert!(p.duplicate_items(seq, &ids, Time::ZERO, -1, PlaceMode::Overwrite).is_err());
    }

    #[test]
    fn paste_insert_shifts_later_material() {
        let (mut p, seq, m) = project();
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        let a = p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(4.0))), Time::ZERO, Some(v1), None, PlaceMode::Overwrite).unwrap();
        let clip = p.copy_items(seq, &a).unwrap();
        p.paste_clipboard(seq, &clip, secs(2.0), 0, 0, PlaceMode::Insert).unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.duration(), secs(8.0));
        assert_eq!(s.video_tracks[0].items.len(), 3);
    }

    #[test]
    fn title_lands_on_track() {
        let (mut p, seq, _) = project();
        let v2 = p.sequence(seq).unwrap().video_tracks[1].id;
        let id = p.add_title(seq, v2, secs(1.0), secs(5.0), "Hello").unwrap();
        let s = p.sequence(seq).unwrap();
        let it = s.item(id).unwrap();
        assert!(matches!(&it.kind, ItemKind::Title(t) if t.text == "Hello"));
        assert!(it.effect("razor.transform").is_some());
    }
}
