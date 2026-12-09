//! Voiceover: put a voice clip (made by the Speech Generator in razor-voice, or recorded) on the
//! timeline in one edit. It imports the WAV into the bin, records its word timings as the media's
//! transcript (so text-based editing, transcript search and captions treat it like any other
//! speech), drops it on a free audio track, and can build a caption track from its words.

use super::captions::CueRules;
use super::common::*;
use super::timeline::PlaceMode;
use crate::ids::*;
use crate::media::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::EditResult;
use serde::{Deserialize, Serialize};

fn overwrite() -> PlaceMode {
    PlaceMode::Overwrite
}

/// Where and how a voiceover lands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceoverOptions {
    /// Where the clip starts on the timeline.
    pub at: Time,
    /// Audio track to put it on. None picks the first unlocked audio track with nothing in the
    /// clip's range, and adds an audio track when every one is busy.
    #[serde(default)]
    pub track: Option<TrackId>,
    #[serde(default = "overwrite")]
    pub mode: PlaceMode,
    /// Build a caption track named "Voiceover" from the words, with these rules.
    #[serde(default)]
    pub captions: Option<CueRules>,
    #[serde(default)]
    pub bin: Option<BinId>,
    /// Name in the bin. None keeps the file name.
    #[serde(default)]
    pub name: Option<String>,
}

impl VoiceoverOptions {
    pub fn at(at: Time) -> VoiceoverOptions {
        VoiceoverOptions { at, track: None, mode: PlaceMode::Overwrite, captions: None, bin: None, name: None }
    }
    pub fn with_captions(mut self, rules: CueRules) -> VoiceoverOptions {
        self.captions = Some(rules);
        self
    }
}

/// What `add_voiceover` made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceoverPlaced {
    pub media: MediaId,
    pub track: TrackId,
    pub items: Vec<ItemId>,
    pub captions: Option<CaptionTrackId>,
}

impl MediaInfo {
    /// Info for a plain audio file (a WAV the app wrote itself, so there's nothing to probe).
    pub fn audio_file(duration: Time, sample_rate: u32, channels: u16, codec: &str, container: &str, file_size: u64) -> MediaInfo {
        MediaInfo {
            kind: MediaKind::Audio,
            duration,
            video: None,
            audio: vec![AudioInfo { stream_index: 0, sample_rate, channels, codec: codec.to_string() }],
            container: container.to_string(),
            creation_time: None,
            timecode: None,
            file_size,
        }
    }
}

impl Project {
    /// The first unlocked audio track with nothing on it over `range`.
    pub fn first_free_audio_track(&self, seq: SequenceId, range: TimeRange) -> Option<TrackId> {
        let s = self.sequence(seq)?;
        s.audio_tracks.iter().find(|t| !t.locked && !t.items.iter().any(|i| i.range().overlaps(range))).map(|t| t.id)
    }

    /// Import a voice clip and place it: see the module docs. `words` are in the clip's own time
    /// (0 is the start of the file). `transcript` is the path of its transcript file (razor-analysis'
    /// `transcript.json` format), recorded as the media's finished transcript analysis.
    pub fn add_voiceover(
        &mut self,
        seq: SequenceId,
        path: &str,
        info: MediaInfo,
        words: &[Word],
        transcript: Option<&str>,
        opts: &VoiceoverOptions,
    ) -> EditResult<VoiceoverPlaced> {
        self.seq(seq)?;
        if info.audio.is_empty() {
            return Err(invalid("a voiceover needs an audio stream"));
        }
        if opts.at < Time::ZERO {
            return Err(invalid("a voiceover can't start before zero"));
        }
        let media = self.import_media(path, info, opts.bin)?;
        if let Some(n) = opts.name.as_deref().filter(|n| !n.trim().is_empty()) {
            self.rename_media(media, n)?;
        }
        if let Some(t) = transcript {
            let m = self.media_mut(media).ok_or_else(|| not_found(media))?;
            m.analysis.insert(AnalysisKind::Transcript, AnalysisEntry { path: t.to_string(), status: JobStatus::Done, error: None });
        }
        let duration = self.media(media).map(|m| m.info.duration).unwrap_or(Time::ZERO);
        let range = TimeRange::at(opts.at, duration);
        let track = match opts.track {
            Some(t) => {
                let tr = self.seq(seq)?.track(t).ok_or_else(|| not_found(t))?;
                if tr.kind != TrackKind::Audio {
                    return Err(invalid("a voiceover goes on an audio track"));
                }
                t
            }
            None => match self.first_free_audio_track(seq, range) {
                Some(t) => t,
                None => self.add_track(seq, TrackKind::Audio, None)?,
            },
        };
        let items = self.add_clip(seq, media, None, opts.at, None, Some(track), opts.mode)?;
        let captions = match &opts.captions {
            Some(rules) if !words.is_empty() => Some(self.captions_from_transcripts(seq, &[(media, words)], rules, "Voiceover")?),
            _ => None,
        };
        Ok(VoiceoverPlaced { media, track, items, captions })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    fn words() -> Vec<Word> {
        let spec = [(0.06, 0.31, "Meet"), (0.31, 0.9, "Razor."), (1.1, 1.3, "It's"), (1.3, 1.7, "fast.")];
        spec.iter().map(|&(s, e, t)| Word { start: secs(s), end: secs(e), text: t.into() }).collect()
    }

    fn info(len: f64) -> MediaInfo {
        MediaInfo::audio_file(secs(len), 48000, 1, "pcm_s16le", "wav", 1000)
    }

    #[test]
    fn lands_on_free_tracks_with_captions() {
        let (mut p, seq, _) = project();
        let (_, a) = tracks(&p, seq);
        let opts = VoiceoverOptions { name: Some("Heart: Meet Razor".into()), ..VoiceoverOptions::at(secs(2.0)).with_captions(CueRules::social()) };
        let vo = p.add_voiceover(seq, r"F:\Space\Razor\Cache\Voice\abc.wav", info(2.0), &words(), Some(r"F:\Space\Razor\Cache\Voice\abc.transcript.json"), &opts).unwrap();
        assert_eq!(vo.track, a[0]);
        assert_eq!(vo.items.len(), 1);
        assert_eq!(layout(&p, seq, a[0]), vec![(2.0, 2.0)]);
        let m = p.media(vo.media).unwrap();
        assert_eq!(m.name, "Heart: Meet Razor");
        assert_eq!(m.info.kind, MediaKind::Audio);
        assert_eq!(m.analysis_done(AnalysisKind::Transcript), Some(r"F:\Space\Razor\Cache\Voice\abc.transcript.json"));
        // Captions sit where the words are heard: 2 s later than in the file.
        let ct = p.caption_track(seq, vo.captions.unwrap()).unwrap();
        assert_eq!(ct.name, "Voiceover");
        assert_eq!(ct.cues[0].start, secs(2.06));
        let all: Vec<&str> = ct.cues.iter().flat_map(|c| c.text.split_whitespace()).collect();
        assert_eq!(all, vec!["Meet", "Razor.", "It's", "fast."]);
        assert_valid(&p);

        // A second voiceover over the same time goes on the next free track, a third gets a new one.
        let vo2 = p.add_voiceover(seq, r"F:\v2.wav", info(3.0), &[], None, &VoiceoverOptions::at(secs(1.0))).unwrap();
        assert_eq!(vo2.track, a[1]);
        assert!(vo2.captions.is_none());
        let vo3 = p.add_voiceover(seq, r"F:\v3.wav", info(1.0), &[], None, &VoiceoverOptions::at(secs(2.5))).unwrap();
        assert!(!a.contains(&vo3.track));
        assert_eq!(p.sequence(seq).unwrap().audio_tracks.len(), 3);
        // After the busy stretch, A1 is free again.
        assert_eq!(p.first_free_audio_track(seq, TimeRange::at(secs(5.0), secs(1.0))), Some(a[0]));
        assert_valid(&p);
    }

    #[test]
    fn explicit_track_and_refusals() {
        let (mut p, seq, _) = project();
        let (v, a) = tracks(&p, seq);
        let opts = VoiceoverOptions { track: Some(a[1]), ..VoiceoverOptions::at(secs(0.0)) };
        let vo = p.add_voiceover(seq, r"F:\v.wav", info(1.5), &words(), None, &opts).unwrap();
        assert_eq!(vo.track, a[1]);
        assert!(p.media(vo.media).unwrap().analysis.is_empty());
        // Same file again reuses the bin entry.
        let again = p.add_voiceover(seq, r"F:\v.wav", info(1.5), &[], None, &VoiceoverOptions::at(secs(4.0))).unwrap();
        assert_eq!(again.media, vo.media);
        assert_eq!(p.media.iter().filter(|m| m.path == r"F:\v.wav").count(), 1);
        // A video track is refused, and so is a file with no sound.
        let bad = VoiceoverOptions { track: Some(v[0]), ..VoiceoverOptions::at(secs(0.0)) };
        assert!(p.add_voiceover(seq, r"F:\w.wav", info(1.0), &[], None, &bad).is_err());
        let mut silent = info(1.0);
        silent.audio.clear();
        assert!(p.add_voiceover(seq, r"F:\x.wav", silent, &[], None, &VoiceoverOptions::at(secs(0.0))).is_err());
        // A locked track is skipped when picking one.
        p.update_track(seq, a[0], |t| t.locked = true).unwrap();
        let vo4 = p.add_voiceover(seq, r"F:\y.wav", info(1.0), &[], None, &VoiceoverOptions::at(secs(10.0))).unwrap();
        assert_eq!(vo4.track, a[1]);
        assert_valid(&p);
    }

    #[test]
    fn undo_takes_it_all_back() {
        let (mut p, seq, _) = project();
        let mut h = crate::History::default();
        let media_before = p.media.len();
        let opts = VoiceoverOptions::at(secs(1.0)).with_captions(CueRules::default());
        h.apply("Voiceover", &mut p, |p| p.add_voiceover(seq, r"F:\v.wav", info(2.0), &words(), None, &opts)).unwrap();
        assert_eq!(p.media.len(), media_before + 1);
        assert_eq!(p.sequence(seq).unwrap().captions.len(), 1);
        assert!(h.undo(&mut p));
        assert_eq!(p.media.len(), media_before);
        assert!(p.sequence(seq).unwrap().captions.is_empty());
        // A failed placement (start before zero) leaves nothing behind.
        let bad = VoiceoverOptions::at(secs(-1.0));
        assert!(h.apply("Voiceover", &mut p, |p| p.add_voiceover(seq, r"F:\v.wav", info(2.0), &[], None, &bad)).is_err());
        assert_eq!(p.media.len(), media_before);
    }
}
