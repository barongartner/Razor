//! AI audio ops: audio roles from tagging (razor-enhance). The pre-rendered Enhance Speech and
//! Isolate Voice audio lives in the cache, not in the project, so it needs no ops.

use crate::ids::MediaId;
use super::AudioRole;
use crate::project::Project;
use crate::{EditError, EditResult};

impl Project {
    /// Set or clear a media item's audio role (dialogue, music, effects, ambience or custom).
    pub fn set_audio_role(&mut self, media: MediaId, role: Option<AudioRole>) -> EditResult<()> {
        let m = self.media_mut(media).ok_or_else(|| EditError::NotFound(format!("media {media}")))?;
        m.audio_role = role;
        Ok(())
    }

    /// Apply a batch of tagging results. Unknown media ids fail the whole batch (wrap it in a
    /// `History` transaction so it rolls back as one step).
    pub fn set_audio_roles(&mut self, roles: &[(MediaId, Option<AudioRole>)]) -> EditResult<()> {
        for (m, r) in roles {
            self.set_audio_role(*m, r.clone())?;
        }
        Ok(())
    }

    /// Media items whose audio role falls under `role` (a plain role matches its subroles).
    pub fn media_with_role(&self, role: AudioRole) -> impl Iterator<Item = MediaId> + '_ {
        self.media.iter().filter(move |m| m.audio_role.as_ref().is_some_and(|r| role.matches(r))).map(|m| m.id)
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
        h.apply("Tag audio", &mut p, |p| p.set_audio_role(m, Some(AudioRole::dialogue()))).unwrap();
        assert_eq!(p.media(m).unwrap().audio_role, Some(AudioRole::dialogue()));
        assert_eq!(p.media_with_role(AudioRole::dialogue()).collect::<Vec<_>>(), vec![m]);
        let back = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(back.media(m).unwrap().audio_role, Some(AudioRole::dialogue()));
        h.undo(&mut p);
        assert_eq!(p.media(m).unwrap().audio_role, None);
        // Old project files without the field still load.
        let json = p.to_json();
        assert!(!json.contains("audio_role"));
        assert!(Project::from_json(&json).is_ok());
        let bad: MediaId = p.alloc();
        assert!(h.apply("Tag", &mut p, |p| p.set_audio_roles(&[(m, Some(AudioRole::music())), (bad, None)])).is_err());
        assert_eq!(p.media(m).unwrap().audio_role, None);
    }

    #[test]
    fn smart_rule_serializes() {
        let r = SmartRule::AudioRole { role: AudioRole::music() };
        let j = serde_json::to_string(&r).unwrap();
        assert_eq!(j, r#"{"type":"audio_role","role":{"role":{"type":"music"}}}"#);
        assert_eq!(serde_json::from_str::<SmartRule>(&j).unwrap(), r);
        assert_eq!(AudioRole::from_id("sfx"), AudioRole::effects());
        assert_eq!(AudioRole::from_id("Music: Score"), AudioRole::music().sub("Score"));
    }

    #[test]
    fn old_role_json_still_loads() {
        // Smart bins and media tags from before roles were unified wrote bare ids.
        for (old, want) in [("music", AudioRole::music()), ("dialogue", AudioRole::dialogue()), ("sfx", AudioRole::effects()), ("ambience", AudioRole::ambience())] {
            let r: SmartRule = serde_json::from_str(&format!(r#"{{"type":"audio_role","role":"{old}"}}"#)).unwrap();
            assert_eq!(r, SmartRule::AudioRole { role: want.clone() });
            let back: AudioRole = serde_json::from_str(&serde_json::to_string(&want).unwrap()).unwrap();
            assert_eq!(back, want);
        }
        // Tagged kinds: "sfx" is an alias of effects, a custom role named like a built-in is it.
        let r: AudioRole = serde_json::from_str(r#"{"role":{"type":"sfx"},"subrole":"Hits"}"#).unwrap();
        assert_eq!(r, AudioRole::effects().sub("Hits"));
        let r: AudioRole = serde_json::from_str(r#"{"role":{"type":"custom","name":"Ambience"}}"#).unwrap();
        assert_eq!(r, AudioRole::ambience());
        let r: AudioRole = serde_json::from_str(r#"{"role":{"type":"custom","name":"Foley"}}"#).unwrap();
        assert_eq!(r, AudioRole::custom("Foley"));
    }

    #[test]
    fn media_role_matches_subroles() {
        let mut p = Project::new("t");
        let m = media(&mut p);
        p.set_audio_role(m, Some(AudioRole::music().sub("Score"))).unwrap();
        assert_eq!(p.media_with_role(AudioRole::music()).count(), 1);
        assert_eq!(p.media_with_role(AudioRole::music().sub("score")).count(), 1);
        assert_eq!(p.media_with_role(AudioRole::music().sub("Bed")).count(), 0);
        assert!(SmartRule::AudioRole { role: AudioRole::music() }.matches(p.media(m).unwrap(), None));
    }
}
