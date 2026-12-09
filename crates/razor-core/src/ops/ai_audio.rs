//! AI audio ops: audio roles from tagging (razor-enhance). The pre-rendered Enhance Speech and
//! Isolate Voice audio lives in the cache, not in the project, so it needs no ops.

use crate::ids::MediaId;
use crate::media::AudioRole;
use crate::project::Project;
use crate::{EditError, EditResult};

impl Project {
    /// Set or clear a media item's audio role (dialogue, music, SFX, ambience).
    pub fn set_audio_role(&mut self, media: MediaId, role: Option<AudioRole>) -> EditResult<()> {
        let m = self.media_mut(media).ok_or_else(|| EditError::NotFound(format!("media {media}")))?;
        m.audio_role = role;
        Ok(())
    }

    /// Apply a batch of tagging results. Unknown media ids fail the whole batch (wrap it in a
    /// `History` transaction so it rolls back as one step).
    pub fn set_audio_roles(&mut self, roles: &[(MediaId, Option<AudioRole>)]) -> EditResult<()> {
        for (m, r) in roles {
            self.set_audio_role(*m, *r)?;
        }
        Ok(())
    }

    /// Media items whose audio role is `role`.
    pub fn media_with_role(&self, role: AudioRole) -> impl Iterator<Item = MediaId> + '_ {
        self.media.iter().filter(move |m| m.audio_role == Some(role)).map(|m| m.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::History;
    use crate::media::*;
    use crate::time::Time;

    fn media(p: &mut Project) -> MediaId {
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: "talk.wav".into(),
            name: "talk".into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Audio,
                duration: Time::from_secs(10.0),
                video: None,
                audio: vec![AudioInfo { stream_index: 0, sample_rate: 48000, channels: 1, codec: "pcm_s16le".into() }],
                container: "wav".into(),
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

    #[test]
    fn set_role_undoes_and_round_trips() {
        let mut p = Project::new("t");
        let m = media(&mut p);
        let mut h = History::default();
        h.apply("Tag audio", &mut p, |p| p.set_audio_role(m, Some(AudioRole::Dialogue))).unwrap();
        assert_eq!(p.media(m).unwrap().audio_role, Some(AudioRole::Dialogue));
        assert_eq!(p.media_with_role(AudioRole::Dialogue).collect::<Vec<_>>(), vec![m]);
        let back = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(back.media(m).unwrap().audio_role, Some(AudioRole::Dialogue));
        h.undo(&mut p);
        assert_eq!(p.media(m).unwrap().audio_role, None);
        // Old project files without the field still load.
        let json = p.to_json();
        assert!(!json.contains("audio_role"));
        assert!(Project::from_json(&json).is_ok());
        let bad: MediaId = p.alloc();
        assert!(h.apply("Tag", &mut p, |p| p.set_audio_roles(&[(m, Some(AudioRole::Music)), (bad, None)])).is_err());
        assert_eq!(p.media(m).unwrap().audio_role, None);
    }

    #[test]
    fn smart_rule_serializes() {
        let r = SmartRule::AudioRole { role: AudioRole::Music };
        let j = serde_json::to_string(&r).unwrap();
        assert_eq!(j, r#"{"type":"audio_role","role":"music"}"#);
        assert_eq!(serde_json::from_str::<SmartRule>(&j).unwrap(), r);
        assert_eq!(AudioRole::from_id("sfx"), Some(AudioRole::Sfx));
    }
}
