//! Clip > Audio Channels (Premiere's Modify > Audio Channels, Resolve's Clip Attributes >
//! Audio): which source channels a clip plays, kept in the `razor.audio.channels` effect at the
//! head of its effect stack so everything after it (volume, pan, EQ) sees the mapped sound.
//!
//! Modes: `stereo` (as recorded), `left` and `right` (one channel on both sides: a lav on one
//! channel, a camera mic on the other), `mono` (both summed), `swap`. Dual mono splits a clip
//! into two linked clips on two tracks, one per channel, so each mic gets its own fader.

use super::common::*;
use crate::*;
use crate::ops::PlaceMode;

pub const CHANNELS_EFFECT: &str = "razor.audio.channels";
pub const CHANNEL_MODES: &[&str] = &["stereo", "left", "right", "mono", "swap"];

fn is_sound(it: &Item) -> bool {
    matches!(it.kind, ItemKind::Media { stream: Stream::Audio { .. }, .. } | ItemKind::Nested { .. } | ItemKind::Multicam { .. })
}

impl Project {
    /// The channel mode of an audio clip (`stereo` when it has no mapping).
    pub fn audio_channels(&self, seq: SequenceId, item: ItemId) -> Option<String> {
        let it = self.sequence(seq)?.item(item)?;
        Some(match it.effect(CHANNELS_EFFECT).and_then(|e| e.params.get("mode")).map(|p| &p.value) {
            Some(Value::Choice(c)) => c.clone(),
            _ => "stereo".into(),
        })
    }

    /// Set the channel mode on every audio clip in `items` (others are skipped). `stereo`
    /// removes the mapping. Returns how many clips changed.
    pub fn set_audio_channels(&mut self, seq: SequenceId, items: &[ItemId], mode: &str) -> EditResult<usize> {
        if !CHANNEL_MODES.contains(&mode) {
            return Err(EditError::Invalid(format!("channel mode must be one of {}", CHANNEL_MODES.join(", "))));
        }
        let mut n = 0;
        for id in items {
            let s = self.seq(seq)?;
            let Some(it) = s.item(*id) else { return Err(not_found(*id)) };
            if !is_sound(it) || s.track_of(*id).map(|t| t.kind != TrackKind::Audio).unwrap_or(true) {
                continue;
            }
            let have = it.effect(CHANNELS_EFFECT).map(|e| e.id);
            match (have, mode) {
                (Some(e), "stereo") => self.remove_effect(seq, *id, e)?,
                (None, "stereo") => {}
                (Some(e), m) => self.set_param(seq, *id, e, "mode", Value::Choice(m.into()), None)?,
                (None, m) => {
                    let e = self.add_effect(seq, *id, CHANNELS_EFFECT, Some(0))?;
                    self.set_param(seq, *id, e, "mode", Value::Choice(m.into()), None)?;
                }
            }
            n += 1;
        }
        if n == 0 {
            return Err(EditError::Invalid("select an audio clip".into()));
        }
        Ok(n)
    }

    /// Dual mono: the clip plays its left channel and a copy on a free audio track below plays
    /// the right, linked to it (and to its picture). Returns the copy's id.
    pub fn split_dual_mono(&mut self, seq: SequenceId, item: ItemId) -> EditResult<ItemId> {
        let (orig, range, track) = {
            let s = self.seq(seq)?;
            let it = s.item(item).ok_or_else(|| not_found(item))?;
            let t = s.track_of(item).ok_or_else(|| not_found(item))?;
            if !is_sound(it) || t.kind != TrackKind::Audio {
                return Err(EditError::Invalid("dual mono needs an audio clip".into()));
            }
            (it.clone(), it.range(), t.id)
        };
        let s = self.seq(seq)?;
        let below = s.audio_tracks.iter().skip_while(|t| t.id != track).skip(1).find(|t| !t.locked && !t.items.iter().any(|i| i.range().overlaps(range))).map(|t| t.id);
        let dest = match below {
            Some(t) => t,
            None => self.add_track(seq, TrackKind::Audio, None)?,
        };
        let link = match orig.link {
            Some(l) => l,
            None => {
                let l: LinkId = self.alloc();
                self.seq_mut(seq)?.item_mut(item).ok_or_else(|| not_found(item))?.link = Some(l);
                l
            }
        };
        let mut copy = orig;
        copy.id = self.alloc();
        copy.link = Some(link);
        for e in copy.effects.iter_mut() {
            e.id = self.alloc();
        }
        for m in copy.markers.iter_mut() {
            m.id = self.alloc();
        }
        copy.name = format!("{} (R)", copy.name);
        let id = self.place_item(seq, dest, copy, PlaceMode::Overwrite)?;
        self.set_audio_channels(seq, &[item], "left")?;
        self.set_audio_channels(seq, &[id], "right")?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::*;

    fn setup() -> (Project, SequenceId, ItemId, ItemId) {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let ids = p.add_clip(seq, m, None, Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        (p, seq, ids[0], ids[1])
    }

    #[test]
    fn channel_modes_set_change_and_clear() {
        let (mut p, seq, pic, snd) = setup();
        assert_eq!(p.audio_channels(seq, snd).as_deref(), Some("stereo"));
        let mut h = History::default();
        h.apply("Audio Channels", &mut p, |p| p.set_audio_channels(seq, &[snd, pic], "left")).unwrap();
        assert_eq!(p.audio_channels(seq, snd).as_deref(), Some("left"));
        let it = p.sequence(seq).unwrap().item(snd).unwrap();
        assert_eq!(it.effects[0].kind, "razor.audio.channels", "maps before volume and pan");
        assert!(p.sequence(seq).unwrap().item(pic).unwrap().effect("razor.audio.channels").is_none(), "picture skipped");
        p.set_audio_channels(seq, &[snd], "swap").unwrap();
        assert_eq!(p.audio_channels(seq, snd).as_deref(), Some("swap"));
        p.set_audio_channels(seq, &[snd], "stereo").unwrap();
        assert!(p.sequence(seq).unwrap().item(snd).unwrap().effect("razor.audio.channels").is_none());
        assert!(p.set_audio_channels(seq, &[snd], "quad").is_err());
        assert!(p.set_audio_channels(seq, &[pic], "left").is_err());
        assert_valid(&p);
        assert!(h.undo(&mut p));
        assert_eq!(p.audio_channels(seq, snd).as_deref(), Some("stereo"));
    }

    #[test]
    fn dual_mono_makes_a_linked_right_channel_copy() {
        let (mut p, seq, pic, snd) = setup();
        let r = p.split_dual_mono(seq, snd).unwrap();
        assert_valid(&p);
        let s = p.sequence(seq).unwrap();
        assert_eq!(s.audio_tracks[1].items.len(), 1);
        let (a, b) = (s.item(snd).unwrap(), s.item(r).unwrap());
        assert_eq!((a.start, a.duration), (b.start, b.duration));
        assert_eq!(a.link, b.link);
        assert_eq!(s.item(pic).unwrap().link, a.link);
        assert_eq!(p.audio_channels(seq, snd).as_deref(), Some("left"));
        assert_eq!(p.audio_channels(seq, r).as_deref(), Some("right"));
        // Again: A2 is taken now, so a third track is made.
        let r2 = p.split_dual_mono(seq, r).unwrap();
        assert_eq!(p.sequence(seq).unwrap().audio_tracks.len(), 3);
        assert_eq!(p.audio_channels(seq, r2).as_deref(), Some("right"));
        assert_valid(&p);
    }
}
