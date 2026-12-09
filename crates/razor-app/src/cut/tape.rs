//! Source tape: every clip in the bin laid end to end as one long reel, in bin order, so the
//! viewer can scrub through all the footage without opening clips one at a time. A position on
//! the tape maps to a clip and a time inside it; the source monitor state (`AppCtx::source`)
//! stays the truth, the tape is just another way to move it.

use razor_core::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Reel {
    pub media: MediaId,
    pub name: String,
    /// Where the clip starts on the tape.
    pub start: Time,
    pub len: Time,
    pub video: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tape {
    pub reels: Vec<Reel>,
    /// `Project::media` count and revision the tape was built from.
    built: Option<(usize, u64)>,
}

impl Tape {
    /// Rebuild when the bin changed (cheap check: media count and project revision).
    pub fn sync(&mut self, p: &Project) {
        let key = (p.media.len(), p.revision);
        if self.built == Some(key) {
            return;
        }
        self.built = Some(key);
        self.reels.clear();
        let mut t = Time::ZERO;
        for m in &p.media {
            if m.offline || (m.info.video.is_none() && m.info.audio.is_empty()) {
                continue;
            }
            let len = if m.info.duration >= Time::MAX { p.default_still_duration() } else { m.info.duration };
            if len <= Time::ZERO {
                continue;
            }
            self.reels.push(Reel { media: m.id, name: m.name.clone(), start: t, len, video: m.info.video.is_some() });
            t += len;
        }
    }

    pub fn len(&self) -> Time {
        self.reels.last().map(|r| r.start + r.len).unwrap_or(Time::ZERO)
    }

    pub fn is_empty(&self) -> bool {
        self.reels.is_empty()
    }

    /// The clip at tape time `t` and the time inside it. Past the end gives the last frame of
    /// the last clip.
    pub fn locate(&self, t: Time) -> Option<(usize, Time)> {
        if self.reels.is_empty() {
            return None;
        }
        let t = t.max(Time::ZERO);
        let i = self.reels.partition_point(|r| r.start <= t).saturating_sub(1);
        let r = &self.reels[i];
        Some((i, (t - r.start).min(r.len)))
    }

    pub fn index_of(&self, m: MediaId) -> Option<usize> {
        self.reels.iter().position(|r| r.media == m)
    }

    /// Tape time of a source position.
    pub fn at(&self, m: MediaId, local: Time) -> Option<Time> {
        self.index_of(m).map(|i| self.reels[i].start + local.min(self.reels[i].len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(p: &mut Project, name: &str, secs: f64, video: bool) -> MediaId {
        let info = MediaInfo {
            kind: if video { MediaKind::Video } else { MediaKind::Audio },
            duration: if secs.is_infinite() { Time::MAX } else { Time::from_secs(secs) },
            video: video.then(|| VideoInfo { width: 1920, height: 1080, ..Default::default() }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        };
        p.import_media(&format!("{name}.mp4"), info, None).unwrap()
    }

    #[test]
    fn clips_run_end_to_end() {
        let mut p = Project::new("t");
        let a = media(&mut p, "a", 4.0, true);
        let b = media(&mut p, "b", 6.0, false);
        let c = media(&mut p, "still", f64::INFINITY, true);
        let mut tape = Tape::default();
        tape.sync(&p);
        let still = p.default_still_duration();
        assert_eq!(tape.reels.len(), 3);
        assert_eq!(tape.len(), Time::from_secs(10.0) + still);
        assert_eq!(tape.locate(Time::from_secs(1.0)), Some((0, Time::from_secs(1.0))));
        assert_eq!(tape.locate(Time::from_secs(4.0)), Some((1, Time::ZERO)));
        assert_eq!(tape.locate(Time::from_secs(9.5)), Some((1, Time::from_secs(5.5))));
        assert_eq!(tape.locate(Time::from_secs(10.5)).map(|x| x.0), Some(2));
        assert_eq!(tape.locate(Time::from_secs(999.0)), Some((2, still)));
        assert_eq!(tape.at(b, Time::from_secs(2.0)), Some(Time::from_secs(6.0)));
        assert_eq!(tape.at(c, Time::ZERO), Some(Time::from_secs(10.0)));
        assert_eq!(tape.index_of(a), Some(0));
        // Unchanged project: no rebuild; a new clip: rebuilt.
        media(&mut p, "d", 2.0, true);
        tape.sync(&p);
        assert_eq!(tape.reels.len(), 4);
    }
}
