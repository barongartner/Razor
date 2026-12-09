//! The media bin: folders (bins), smart bins, and clip metadata (name, label, rating, notes).

use crate::ids::*;
use crate::media::*;
use crate::project::Project;
use crate::sequence::ItemKind;
use crate::{EditError, EditResult};

fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

impl Project {
    pub fn bin(&self, id: BinId) -> Option<&Bin> {
        self.bins.iter().find(|b| b.id == id)
    }

    /// True when `bin` is `ancestor` or sits somewhere inside it.
    pub fn bin_is_within(&self, bin: BinId, ancestor: BinId) -> bool {
        let mut cur = Some(bin);
        // Bounded walk: a corrupt file with a parent loop can't hang the UI.
        for _ in 0..=self.bins.len() {
            match cur {
                Some(b) if b == ancestor => return true,
                Some(b) => cur = self.bin(b).and_then(|x| x.parent),
                None => return false,
            }
        }
        false
    }

    /// New bin at the top level or inside `parent`.
    pub fn create_bin(&mut self, name: &str, parent: Option<BinId>) -> EditResult<BinId> {
        if let Some(p) = parent {
            self.bin(p).ok_or_else(|| not_found(p))?;
        }
        let name = name.trim();
        if name.is_empty() {
            return Err(EditError::Invalid("bin needs a name".into()));
        }
        let id: BinId = self.alloc();
        self.bins.push(Bin { id, name: name.into(), parent });
        Ok(id)
    }

    pub fn rename_bin(&mut self, id: BinId, name: &str) -> EditResult<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(EditError::Invalid("bin needs a name".into()));
        }
        if let Some(b) = self.bins.iter_mut().find(|b| b.id == id) {
            b.name = name.into();
            return Ok(());
        }
        let s = self.smart_bins.iter_mut().find(|b| b.id == id).ok_or_else(|| not_found(id))?;
        s.name = name.into();
        Ok(())
    }

    /// Nest a bin inside another (None = top level). A bin can't go inside itself or its children.
    pub fn move_bin(&mut self, id: BinId, parent: Option<BinId>) -> EditResult<()> {
        self.bin(id).ok_or_else(|| not_found(id))?;
        if let Some(p) = parent {
            self.bin(p).ok_or_else(|| not_found(p))?;
            if self.bin_is_within(p, id) {
                return Err(EditError::Invalid("a bin can't go inside itself".into()));
            }
        }
        self.bins.iter_mut().find(|b| b.id == id).unwrap().parent = parent;
        Ok(())
    }

    /// Delete a bin. Its media and child bins move up to its parent, so nothing is lost.
    pub fn remove_bin(&mut self, id: BinId) -> EditResult<()> {
        if let Some(i) = self.smart_bins.iter().position(|b| b.id == id) {
            self.smart_bins.remove(i);
            return Ok(());
        }
        let parent = self.bin(id).ok_or_else(|| not_found(id))?.parent;
        for b in &mut self.bins {
            if b.parent == Some(id) {
                b.parent = parent;
            }
        }
        for m in &mut self.media {
            if m.bin == Some(id) {
                m.bin = parent;
            }
        }
        self.bins.retain(|b| b.id != id);
        Ok(())
    }

    pub fn move_media_to_bin(&mut self, media: &[MediaId], bin: Option<BinId>) -> EditResult<()> {
        if let Some(b) = bin {
            self.bin(b).ok_or_else(|| not_found(b))?;
        }
        for id in media {
            self.media_mut(*id).ok_or_else(|| not_found(id))?.bin = bin;
        }
        Ok(())
    }

    pub fn rename_media(&mut self, id: MediaId, name: &str) -> EditResult<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(EditError::Invalid("clip needs a name".into()));
        }
        self.media_mut(id).ok_or_else(|| not_found(id))?.name = name.into();
        Ok(())
    }

    pub fn set_media_label(&mut self, ids: &[MediaId], label: Label) -> EditResult<()> {
        for id in ids {
            self.media_mut(*id).ok_or_else(|| not_found(id))?.label = label;
        }
        Ok(())
    }

    pub fn set_media_rating(&mut self, ids: &[MediaId], rating: Rating) -> EditResult<()> {
        for id in ids {
            self.media_mut(*id).ok_or_else(|| not_found(id))?.rating = rating;
        }
        Ok(())
    }

    pub fn set_media_notes(&mut self, id: MediaId, notes: &str) -> EditResult<()> {
        self.media_mut(id).ok_or_else(|| not_found(id))?.notes = notes.into();
        Ok(())
    }

    /// Take media out of the project. Refuses media still used in any sequence or multicam.
    pub fn remove_media(&mut self, ids: &[MediaId]) -> EditResult<()> {
        for id in ids {
            self.media(*id).ok_or_else(|| not_found(id))?;
            let used = self.sequences.iter().flat_map(|s| s.items()).any(|it| matches!(&it.kind, ItemKind::Media { media, .. } if media == id))
                || self.multicams.iter().any(|mc| mc.angles.iter().any(|a| a.media == *id));
            if used {
                let name = &self.media(*id).unwrap().name;
                return Err(EditError::Invalid(format!("{name} is used in the timeline")));
            }
        }
        self.media.retain(|m| !ids.contains(&m.id));
        Ok(())
    }

    pub fn add_smart_bin(&mut self, name: &str, rule: SmartRule) -> EditResult<BinId> {
        let name = name.trim();
        if name.is_empty() {
            return Err(EditError::Invalid("smart bin needs a name".into()));
        }
        let id: BinId = self.alloc();
        self.smart_bins.push(SmartBin { id, name: name.into(), rule });
        Ok(id)
    }

    pub fn set_smart_rule(&mut self, id: BinId, rule: SmartRule) -> EditResult<()> {
        self.smart_bins.iter_mut().find(|b| b.id == id).ok_or_else(|| not_found(id))?.rule = rule;
        Ok(())
    }
}

/// Case-insensitive substring test that doesn't allocate for ASCII text.
pub fn contains_ignore_case(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if hay.is_ascii() && needle.is_ascii() {
        let (h, n) = (hay.as_bytes(), needle.as_bytes());
        return h.len() >= n.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    hay.to_lowercase().contains(&needle.to_lowercase())
}

impl SmartRule {
    /// Does `m` belong in a smart bin with this rule? `transcript` is the media's transcript
    /// text when it's loaded; text rules search it along with the name, file name and notes.
    pub fn matches(&self, m: &MediaItem, transcript: Option<&str>) -> bool {
        match self {
            SmartRule::Kind { kind } => m.info.kind == *kind,
            SmartRule::Rating { rating } => m.rating == *rating,
            SmartRule::Label { label } => m.label == *label,
            SmartRule::Text { query } => {
                let q = query.trim();
                contains_ignore_case(&m.name, q)
                    || contains_ignore_case(&m.notes, q)
                    || contains_ignore_case(&m.path, q)
                    || transcript.map(|t| contains_ignore_case(t, q)).unwrap_or(false)
            }
            SmartRule::All { rules } => rules.iter().all(|r| r.matches(m, transcript)),
            SmartRule::Any { rules } => rules.iter().any(|r| r.matches(m, transcript)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Time;

    fn media(p: &mut Project, name: &str, kind: MediaKind) -> MediaId {
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: format!("C:/x/{name}.mp4"),
            name: name.into(),
            bin: None,
            info: MediaInfo {
                kind,
                duration: Time::from_secs(4.0),
                video: None,
                audio: vec![],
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
        });
        id
    }

    #[test]
    fn bins_nest_and_refuse_cycles() {
        let mut p = Project::new("t");
        let a = p.create_bin("Footage", None).unwrap();
        let b = p.create_bin("Day 1", Some(a)).unwrap();
        let c = p.create_bin("Interviews", Some(b)).unwrap();
        assert!(p.bin_is_within(c, a));
        assert!(p.move_bin(a, Some(c)).is_err(), "a bin can't go inside its own child");
        assert!(p.move_bin(a, Some(a)).is_err());
        p.move_bin(c, None).unwrap();
        assert!(!p.bin_is_within(c, a));
        assert!(p.create_bin("  ", None).is_err());
    }

    #[test]
    fn removing_a_bin_keeps_its_media() {
        let mut p = Project::new("t");
        let a = p.create_bin("Footage", None).unwrap();
        let b = p.create_bin("Day 1", Some(a)).unwrap();
        let sub = p.create_bin("Broll", Some(b)).unwrap();
        let m = media(&mut p, "clip", MediaKind::Video);
        p.move_media_to_bin(&[m], Some(b)).unwrap();
        p.remove_bin(b).unwrap();
        assert_eq!(p.media(m).unwrap().bin, Some(a));
        assert_eq!(p.bin(sub).unwrap().parent, Some(a));
        assert!(p.bin(b).is_none());
    }

    #[test]
    fn smart_rules_match() {
        let mut p = Project::new("t");
        let m = media(&mut p, "Goal Celly", MediaKind::Video);
        let a = media(&mut p, "Song", MediaKind::Audio);
        p.set_media_rating(&[m], Rating::Favorite).unwrap();
        p.set_media_notes(a, "warmup music").unwrap();
        let fav = SmartRule::Rating { rating: Rating::Favorite };
        assert!(fav.matches(p.media(m).unwrap(), None));
        assert!(!fav.matches(p.media(a).unwrap(), None));
        let text = SmartRule::Text { query: "WARMUP".into() };
        assert!(text.matches(p.media(a).unwrap(), None));
        let said = SmartRule::Text { query: "top shelf".into() };
        assert!(said.matches(p.media(m).unwrap(), Some("and he goes Top Shelf")));
        let both = SmartRule::All { rules: vec![SmartRule::Kind { kind: MediaKind::Video }, fav.clone()] };
        assert!(both.matches(p.media(m).unwrap(), None));
        assert!(contains_ignore_case("\u{c9}quipe", "\u{e9}quipe"));
    }

    #[test]
    fn media_in_use_is_not_removed() {
        let mut p = Project::new("t");
        let m = media(&mut p, "clip", MediaKind::Video);
        let seq = p.active_sequence.unwrap();
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        // Give it a video stream so it lands on V1.
        p.media_mut(m).unwrap().info.video = Some(Default::default());
        p.add_clip(seq, m, None, Time::ZERO, Some(v1), None, crate::ops::PlaceMode::Overwrite).unwrap();
        assert!(p.remove_media(&[m]).is_err());
        let free = media(&mut p, "unused", MediaKind::Audio);
        p.remove_media(&[free]).unwrap();
        assert!(p.media(free).is_none());
    }
}
