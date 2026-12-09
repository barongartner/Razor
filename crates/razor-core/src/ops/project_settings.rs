//! Edit > Preferences, the project half: cache folder, proxy policy, the settings new
//! sequences start with and the still image duration, changed as one undo step.

use crate::*;

impl Project {
    /// Replace the project settings. Per-media color overrides are kept as they are (they
    /// change through the HDR ops, not here).
    pub fn set_project_settings(&mut self, mut s: ProjectSettings) -> EditResult<()> {
        if s.cache_dir.trim().is_empty() {
            return Err(EditError::Invalid("the cache folder can't be empty".into()));
        }
        if s.still_duration <= Time::ZERO || s.still_duration > Time::from_secs(3600.0) {
            return Err(EditError::Invalid("still duration must be between one frame and an hour".into()));
        }
        let d = &s.default_sequence;
        if d.width < 16 || d.height < 16 || d.width > 16384 || d.height > 16384 {
            return Err(EditError::Invalid("sequence size must be 16 to 16384 pixels".into()));
        }
        if !(8000..=192000).contains(&d.sample_rate) || d.channels == 0 || d.channels > 8 {
            return Err(EditError::Invalid("sample rate must be 8 to 192 kHz with 1 to 8 channels".into()));
        }
        s.cache_dir = s.cache_dir.trim().to_string();
        s.media_color = std::mem::take(&mut self.settings.media_color);
        self.settings = s;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use crate::*;

    #[test]
    fn preferences_change_new_sequences_and_still_length_and_undo() {
        let (mut p, _, _) = project();
        assert_eq!(p.default_still_duration(), secs(5.0));
        let mut s = p.settings.clone();
        s.still_duration = secs(3.0);
        s.proxy_mode = ProxyMode::Off;
        s.cache_dir = " /tmp/razor-cache ".into();
        s.default_sequence.width = 1920;
        s.default_sequence.height = 1080;
        let mut h = History::default();
        h.apply("Preferences", &mut p, |p| p.set_project_settings(s.clone())).unwrap();
        assert_eq!(p.default_still_duration(), secs(3.0));
        assert_eq!(p.settings.cache_dir, "/tmp/razor-cache");
        let seq = p.new_sequence(Some("Next"), None).unwrap();
        assert_eq!(p.sequence(seq).unwrap().settings.width, 1920, "new sequences use the default");
        let mut bad = s.clone();
        bad.still_duration = Time::ZERO;
        assert!(p.set_project_settings(bad).is_err());
        assert!(h.undo(&mut p));
        assert_eq!(p.default_still_duration(), secs(5.0));
        assert_eq!(p.settings.proxy_mode, ProxyMode::Auto);
        // A project saved before the field existed gets five seconds.
        let mut v = serde_json::to_value(&p).unwrap();
        v["settings"].as_object_mut().unwrap().remove("still_duration");
        let back: Project = serde_json::from_value(v).unwrap();
        assert_eq!(back.default_still_duration(), secs(5.0));
    }
}
