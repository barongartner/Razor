//! The bin: importing media, bins and smart bins, search, relink, ratings, labels, notes, media
//! markers and subclips. These touch only the project model; probing files is razor-media's job
//! (it hands `import_media` a `MediaInfo`), and reading transcripts is razor-analysis's (smart
//! bins and search take a callback for transcript text).

use super::common::*;
use crate::ids::*;
use crate::media::*;
use crate::project::Project;
use crate::sequence::{ItemKind, Marker, MarkerKind, Stream};
use crate::time::{Time, TimeRange};
use crate::EditResult;

/// True when every word of `query` appears (ignoring case) in at least one of `fields`.
pub fn text_matches(query: &str, fields: &[&str]) -> bool {
    let fields: Vec<String> = fields.iter().map(|f| f.to_lowercase()).collect();
    query.split_whitespace().all(|w| {
        let w = w.to_lowercase();
        fields.iter().any(|f| f.contains(&w))
    })
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn file_stem(path: &str) -> &str {
    let n = file_name(path);
    match n.rfind('.') {
        Some(i) if i > 0 => &n[..i],
        _ => n,
    }
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

impl SmartRule {
    /// Whether a media file belongs in a smart bin with this rule. `transcript` is the file's
    /// transcript text when there is one.
    pub fn matches(&self, m: &MediaItem, transcript: Option<&str>) -> bool {
        match self {
            SmartRule::Kind { kind } => m.info.kind == *kind,
            SmartRule::Rating { rating } => m.rating == *rating,
            SmartRule::Label { label } => m.label == *label,
            SmartRule::Text { query } => {
                let mut fields = vec![m.name.as_str(), m.notes.as_str(), file_name(&m.path)];
                if let Some(t) = transcript {
                    fields.push(t);
                }
                for k in &m.markers {
                    fields.push(&k.name);
                    fields.push(&k.note);
                }
                text_matches(query, &fields)
            }
            SmartRule::AudioRole { role } => m.audio_role.as_ref().is_some_and(|r| role.matches(r)),
            SmartRule::All { rules } => rules.iter().all(|r| r.matches(m, transcript)),
            SmartRule::Any { rules } => rules.iter().any(|r| r.matches(m, transcript)),
            // Keyword ranges live on the project: see `matches_in`.
            SmartRule::Keyword { .. } => false,
        }
    }
}

impl Project {
    fn media_edit(&mut self, id: MediaId) -> EditResult<&mut MediaItem> {
        self.media_mut(id).ok_or_else(|| not_found(id))
    }

    fn check_bin(&self, bin: Option<BinId>) -> EditResult<()> {
        match bin {
            Some(b) if !self.bins.iter().any(|x| x.id == b) => Err(not_found(b)),
            _ => Ok(()),
        }
    }

    /// Add a probed file to the bin (named after the file). Importing a path that's already in
    /// the project returns the media it already has.
    pub fn import_media(&mut self, path: &str, info: MediaInfo, bin: Option<BinId>) -> EditResult<MediaId> {
        self.check_bin(bin)?;
        if let Some(m) = self.media.iter().find(|m| same_path(&m.path, path)) {
            return Ok(m.id);
        }
        if info.duration <= Time::ZERO {
            return Err(invalid(format!("{} has no length", file_name(path))));
        }
        let id: MediaId = self.alloc();
        self.media.push(MediaItem {
            id,
            path: path.to_string(),
            name: file_stem(path).to_string(),
            bin,
            info,
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: Vec::new(),
            audio_role: None,
        });
        Ok(id)
    }

    /// Clips that use a media file: (sequence, item).
    pub fn media_usage(&self, media: MediaId) -> Vec<(SequenceId, ItemId)> {
        let mut out = Vec::new();
        for s in &self.sequences {
            for it in s.items() {
                if it.media() == Some(media) {
                    out.push((s.id, it.id));
                }
            }
        }
        out
    }

    /// Remove media from the project. Refuses when a clip, subclip or multicam still uses it,
    /// unless `remove_clips`, which deletes those clips (leaving gaps) and subclips too.
    pub fn remove_media(&mut self, ids: &[MediaId], remove_clips: bool) -> EditResult<()> {
        for id in ids {
            self.media(*id).ok_or_else(|| not_found(id))?;
            if self.multicams.iter().any(|m| m.angles.iter().any(|a| a.media == *id)) {
                return Err(invalid("a multicam clip uses that file"));
            }
            let used = self.media_usage(*id);
            if !used.is_empty() || self.subclips.iter().any(|s| s.media == *id) {
                if !remove_clips {
                    return Err(invalid(format!("{} clips use that file", used.len())));
                }
                for (seq, item) in used {
                    self.remove_items(seq, &[item], false)?;
                }
                self.subclips.retain(|s| s.media != *id);
            }
        }
        self.media.retain(|m| !ids.contains(&m.id));
        self.forget_media(ids);
        Ok(())
    }

    pub fn rename_media(&mut self, media: MediaId, name: &str) -> EditResult<()> {
        self.media_edit(media)?.name = name.to_string();
        Ok(())
    }

    /// Favorite, reject or clear.
    pub fn set_media_rating(&mut self, ids: &[MediaId], rating: Rating) -> EditResult<()> {
        for id in ids {
            self.media_edit(*id)?.rating = rating;
        }
        Ok(())
    }

    pub fn set_media_label(&mut self, ids: &[MediaId], label: Label) -> EditResult<()> {
        for id in ids {
            self.media_edit(*id)?.label = label;
        }
        Ok(())
    }

    pub fn set_media_notes(&mut self, media: MediaId, notes: &str) -> EditResult<()> {
        self.media_edit(media)?.notes = notes.to_string();
        Ok(())
    }

    pub fn add_bin(&mut self, name: &str, parent: Option<BinId>) -> EditResult<BinId> {
        self.check_bin(parent)?;
        let id: BinId = self.alloc();
        self.bins.push(Bin { id, name: name.to_string(), parent });
        Ok(id)
    }

    pub fn rename_bin(&mut self, bin: BinId, name: &str) -> EditResult<()> {
        if let Some(b) = self.bins.iter_mut().find(|b| b.id == bin) {
            b.name = name.to_string();
            return Ok(());
        }
        let b = self.smart_bins.iter_mut().find(|b| b.id == bin).ok_or_else(|| not_found(bin))?;
        b.name = name.to_string();
        Ok(())
    }

    /// Move a bin inside another (or to the top with None). A bin can't go inside itself.
    pub fn move_bin(&mut self, bin: BinId, parent: Option<BinId>) -> EditResult<()> {
        self.check_bin(parent)?;
        self.bins.iter().find(|b| b.id == bin).ok_or_else(|| not_found(bin))?;
        let mut cur = parent;
        while let Some(p) = cur {
            if p == bin {
                return Err(invalid("a bin can't go inside itself"));
            }
            cur = self.bins.iter().find(|b| b.id == p).and_then(|b| b.parent);
        }
        self.bins.iter_mut().find(|b| b.id == bin).unwrap().parent = parent;
        Ok(())
    }

    /// Delete a bin. What was in it (media, subclips, bins) moves up to its parent.
    pub fn remove_bin(&mut self, bin: BinId) -> EditResult<()> {
        let parent = self.bins.iter().find(|b| b.id == bin).ok_or_else(|| not_found(bin))?.parent;
        for m in &mut self.media {
            if m.bin == Some(bin) {
                m.bin = parent;
            }
        }
        for s in &mut self.subclips {
            if s.bin == Some(bin) {
                s.bin = parent;
            }
        }
        for b in &mut self.bins {
            if b.parent == Some(bin) {
                b.parent = parent;
            }
        }
        self.bins.retain(|b| b.id != bin);
        Ok(())
    }

    pub fn move_to_bin(&mut self, media: &[MediaId], bin: Option<BinId>) -> EditResult<()> {
        self.check_bin(bin)?;
        for id in media {
            self.media_edit(*id)?.bin = bin;
        }
        Ok(())
    }

    /// Media directly in a bin (None is the top level), or in it and every bin inside it.
    pub fn media_in_bin(&self, bin: Option<BinId>, recursive: bool) -> Vec<MediaId> {
        let mut bins = vec![bin];
        if recursive {
            let mut i = 0;
            while i < bins.len() {
                let cur = bins[i];
                bins.extend(self.bins.iter().filter(|b| b.parent == cur).map(|b| Some(b.id)));
                i += 1;
            }
        }
        self.media.iter().filter(|m| bins.contains(&m.bin)).map(|m| m.id).collect()
    }

    pub fn add_smart_bin(&mut self, name: &str, rule: SmartRule) -> BinId {
        let id: BinId = self.alloc();
        self.smart_bins.push(SmartBin { id, name: name.to_string(), rule });
        id
    }

    pub fn set_smart_bin_rule(&mut self, bin: BinId, rule: SmartRule) -> EditResult<()> {
        self.smart_bins.iter_mut().find(|b| b.id == bin).ok_or_else(|| not_found(bin))?.rule = rule;
        Ok(())
    }

    pub fn remove_smart_bin(&mut self, bin: BinId) -> EditResult<()> {
        let n = self.smart_bins.len();
        self.smart_bins.retain(|b| b.id != bin);
        if n == self.smart_bins.len() { Err(not_found(bin)) } else { Ok(()) }
    }

    /// What a smart bin holds right now. `transcript` gives a file's transcript text, if any.
    pub fn smart_bin_items(&self, bin: BinId, transcript: &dyn Fn(MediaId) -> Option<String>) -> EditResult<Vec<MediaId>> {
        let b = self.smart_bins.iter().find(|b| b.id == bin).ok_or_else(|| not_found(bin))?;
        Ok(self.media.iter().filter(|m| b.rule.matches_in(self, m, transcript(m.id).as_deref())).map(|m| m.id).collect())
    }

    /// The bin search box: media whose name, notes, file name, markers or transcript has every
    /// word of `query`.
    pub fn search_media(&self, query: &str, transcript: &dyn Fn(MediaId) -> Option<String>) -> Vec<MediaId> {
        let rule = SmartRule::Text { query: query.to_string() };
        self.media.iter().filter(|m| rule.matches(m, transcript(m.id).as_deref())).map(|m| m.id).collect()
    }

    pub fn set_media_offline(&mut self, media: MediaId, offline: bool) -> EditResult<()> {
        self.media_edit(media)?.offline = offline;
        Ok(())
    }

    /// Point media at a new file. With the new file's `info`, it's checked against what the
    /// edit uses (long enough, has picture and sound where clips need them) and sound clips are
    /// moved to the matching stream; a proxy made from the old file is dropped when the length
    /// changed. Clears offline.
    pub fn relink_media(&mut self, media: MediaId, path: &str, info: Option<MediaInfo>) -> EditResult<()> {
        let old = self.media(media).ok_or_else(|| not_found(media))?.info.clone();
        let mut stream_map: Vec<(u32, u32)> = Vec::new();
        if let Some(new) = &info {
            let mut needed = Time::ZERO;
            for (seq, id) in self.media_usage(media) {
                let it = self.sequence(seq).unwrap().item(id).unwrap();
                let sin = it.source_in().unwrap_or(Time::ZERO);
                let far = it.speed().map(|sp| sp.remap.iter().map(|k| k.source).max().unwrap_or(Time::ZERO)).unwrap_or(Time::ZERO);
                needed = needed.max(sin + it.source_span().max(far));
                match &it.kind {
                    ItemKind::Media { stream: Stream::Video, .. } if new.video.is_none() => return Err(invalid("the new file has no picture and clips use it")),
                    ItemKind::Media { stream: Stream::Audio { index }, .. } => {
                        let pos = old.audio.iter().position(|a| a.stream_index == *index).unwrap_or(0);
                        let to = new.audio.get(pos).ok_or_else(|| invalid("the new file is missing a sound stream clips use"))?.stream_index;
                        stream_map.push((*index, to));
                    }
                    _ => {}
                }
            }
            for s in self.subclips.iter().filter(|s| s.media == media) {
                needed = needed.max(s.range.end);
            }
            for mc in &self.multicams {
                if mc.angles.iter().any(|a| a.media == media) {
                    return Err(invalid("relink multicam angles by rebuilding the multicam"));
                }
            }
            if new.duration < needed {
                return Err(invalid(format!("the new file is shorter than the edit needs ({:.2} s)", needed.secs())));
            }
        }
        let changed_len = info.as_ref().map(|n| n.duration != old.duration).unwrap_or(false);
        let m = self.media_edit(media)?;
        m.path = path.to_string();
        m.offline = false;
        if let Some(i) = info {
            m.info = i;
        }
        if changed_len {
            m.proxy = None;
        }
        if !stream_map.is_empty() {
            for s in &mut self.sequences {
                for t in s.audio_tracks.iter_mut() {
                    for it in &mut t.items {
                        if let ItemKind::Media { media: mm, stream: Stream::Audio { index }, .. } = &mut it.kind {
                            if *mm == media {
                                if let Some(&(_, to)) = stream_map.iter().find(|(from, _)| from == index) {
                                    *index = to;
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Relink everything under a moved folder: paths starting with `old_prefix` (ignoring case
    /// and slash direction) get `new_prefix` instead. Returns the media changed.
    pub fn relink_folder(&mut self, old_prefix: &str, new_prefix: &str) -> Vec<MediaId> {
        let norm = |s: &str| s.replace('/', "\\").to_lowercase();
        let old = norm(old_prefix);
        let mut out = Vec::new();
        for m in &mut self.media {
            let p = norm(&m.path);
            if p.starts_with(&old) {
                let Some(rest) = m.path.get(old.len()..) else { continue };
                m.path = format!("{new_prefix}{rest}");
                m.offline = false;
                out.push(m.id);
            }
        }
        out
    }

    /// A marker on a media file, at source time `time`.
    pub fn add_media_marker(&mut self, media: MediaId, time: Time, name: &str, kind: MarkerKind, color: Label) -> EditResult<MarkerId> {
        let id: MarkerId = self.alloc();
        let m = self.media_edit(media)?;
        if time < Time::ZERO || time > m.info.duration {
            return Err(invalid("the marker has to be inside the file"));
        }
        m.markers.push(Marker { id, time, duration: Time::ZERO, name: name.to_string(), note: String::new(), color, kind });
        m.markers.sort_by_key(|k| k.time);
        Ok(id)
    }

    pub fn update_media_marker(&mut self, media: MediaId, marker: MarkerId, f: impl FnOnce(&mut Marker)) -> EditResult<()> {
        let m = self.media_edit(media)?;
        let k = m.markers.iter_mut().find(|k| k.id == marker).ok_or_else(|| not_found(marker))?;
        f(k);
        k.id = marker;
        m.markers.sort_by_key(|k| k.time);
        Ok(())
    }

    pub fn remove_media_marker(&mut self, media: MediaId, marker: MarkerId) -> EditResult<()> {
        let m = self.media_edit(media)?;
        let n = m.markers.len();
        m.markers.retain(|k| k.id != marker);
        if n == m.markers.len() { Err(not_found(marker)) } else { Ok(()) }
    }

    /// A subclip: a named range of a file that sits in the bin like its own clip.
    pub fn create_subclip(&mut self, media: MediaId, range: TimeRange, name: &str, bin: Option<BinId>) -> EditResult<SubclipId> {
        self.check_bin(bin)?;
        let m = self.media(media).ok_or_else(|| not_found(media))?;
        let r = TimeRange::new(range.start.max(Time::ZERO), range.end.min(m.info.duration));
        if r.duration() < crate::ops::MIN_DURATION || m.info.duration >= Time::MAX && range.end >= Time::MAX {
            return Err(invalid("a subclip needs a range inside the file"));
        }
        let (label, mname) = (m.label, m.name.clone());
        let id: SubclipId = self.alloc();
        self.subclips.push(Subclip {
            id,
            name: if name.is_empty() { format!("{mname} Subclip") } else { name.to_string() },
            media,
            range: r,
            bin,
            label,
            rating: Rating::None,
            notes: String::new(),
        });
        Ok(id)
    }

    /// Change a subclip (name, range, bin, rating...). Checked: the range stays inside the file.
    pub fn update_subclip(&mut self, id: SubclipId, f: impl FnOnce(&mut Subclip)) -> EditResult<()> {
        let i = self.subclips.iter().position(|s| s.id == id).ok_or_else(|| not_found(id))?;
        let mut c = self.subclips[i].clone();
        f(&mut c);
        let len = self.media(c.media).ok_or_else(|| not_found(c.media))?.info.duration;
        if c.id != id || c.range.duration() < crate::ops::MIN_DURATION || c.range.start < Time::ZERO || c.range.end > len {
            return Err(invalid("a subclip's range has to stay inside its file"));
        }
        self.check_bin(c.bin)?;
        self.subclips[i] = c;
        Ok(())
    }

    pub fn remove_subclip(&mut self, id: SubclipId) -> EditResult<()> {
        let n = self.subclips.len();
        self.subclips.retain(|s| s.id != id);
        if n == self.subclips.len() { Err(not_found(id)) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{AudioRole, EditSource, PlaceMode, SourceMarks};
    use crate::testutil::*;

    fn info(len: f64, video: bool, audio: u32) -> MediaInfo {
        MediaInfo {
            kind: if video { MediaKind::Video } else { MediaKind::Audio },
            duration: secs(len),
            video: video.then(VideoInfo::default),
            audio: (0..audio).map(|i| AudioInfo { stream_index: i, sample_rate: 48000, channels: 2, codec: "aac".into() }).collect(),
            container: "mov".into(),
            creation_time: None,
            timecode: None,
            file_size: 1,
        }
    }

    #[test]
    fn smart_bin_by_audio_role() {
        let mut p = Project::new("roles");
        let song = p.import_media("song.wav", info(60.0, false, 1), None).unwrap();
        let talk = p.import_media("talk.wav", info(30.0, false, 1), None).unwrap();
        let untagged = p.import_media("room.wav", info(30.0, false, 1), None).unwrap();
        p.set_audio_roles(&[(song, Some(AudioRole::music())), (talk, Some(AudioRole::dialogue()))]).unwrap();
        let music = p.add_smart_bin("Music", SmartRule::AudioRole { role: AudioRole::music() });
        let either = p.add_smart_bin(
            "Music or dialogue",
            SmartRule::Any { rules: vec![SmartRule::AudioRole { role: AudioRole::music() }, SmartRule::AudioRole { role: AudioRole::dialogue() }] },
        );
        let none = |_: MediaId| None;
        assert_eq!(p.smart_bin_items(music, &none).unwrap(), vec![song]);
        let mut both = p.smart_bin_items(either, &none).unwrap();
        both.sort();
        let mut want = vec![song, talk];
        want.sort();
        assert_eq!(both, want);
        assert!(!p.smart_bin_items(either, &none).unwrap().contains(&untagged));
    }

    #[test]
    fn import_bins_and_search() {
        let mut p = Project::new("bins");
        let games = p.add_bin("Games", None).unwrap();
        let week1 = p.add_bin("Week 1", Some(games)).unwrap();
        let a = p.import_media(r"C:\Users\Baron\Videos\IMG_0420.MOV", info(10.0, true, 1), Some(week1)).unwrap();
        let b = p.import_media(r"F:\Music\Hype Track.mp3", info(180.0, false, 1), None).unwrap();
        assert_eq!(p.import_media("c:/users/baron/videos/img_0420.mov", info(10.0, true, 1), None).unwrap(), a, "same file twice");
        assert_eq!(p.media(a).unwrap().name, "IMG_0420");
        assert!(p.move_bin(games, Some(week1)).is_err(), "no bin inside itself");
        assert_eq!(p.media_in_bin(Some(games), false), vec![]);
        assert_eq!(p.media_in_bin(Some(games), true), vec![a]);
        p.set_media_rating(&[a], Rating::Favorite).unwrap();
        p.set_media_notes(b, "for the opener").unwrap();
        let favs = p.add_smart_bin("Favorites", SmartRule::Rating { rating: Rating::Favorite });
        let talk = p.add_smart_bin("Talk", SmartRule::All { rules: vec![SmartRule::Kind { kind: MediaKind::Video }, SmartRule::Text { query: "power play".into() }] });
        let tr = |m: MediaId| (m == a).then(|| "great Power play goal tonight".to_string());
        assert_eq!(p.smart_bin_items(favs, &tr).unwrap(), vec![a]);
        assert_eq!(p.smart_bin_items(talk, &tr).unwrap(), vec![a]);
        assert_eq!(p.search_media("opener hype", &tr), vec![b]);
        assert_eq!(p.search_media("opener zebra", &tr), Vec::<MediaId>::new());
        p.remove_bin(games).unwrap();
        assert_eq!(p.bins.iter().find(|x| x.id == week1).unwrap().parent, None);
        assert_valid(&p);
    }

    #[test]
    fn relink_checks_and_remaps_streams() {
        let mut p = Project::new("relink");
        let seq = p.active_sequence.unwrap();
        let (v, a) = tracks(&p, seq);
        let m = p.import_media(r"D:\old\clip.mov", MediaInfo { audio: vec![AudioInfo { stream_index: 1, ..Default::default() }], ..info(10.0, true, 0) }, None).unwrap();
        p.add_clip(seq, m, Some(TimeRange::new(secs(2.0), secs(8.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        p.set_media_offline(m, true).unwrap();
        assert!(p.relink_media(m, r"E:\new\clip.mov", Some(info(7.0, true, 1))).is_err(), "too short");
        assert!(p.relink_media(m, r"E:\new\clip.wav", Some(info(20.0, false, 1))).is_err(), "no picture");
        p.relink_media(m, r"E:\new\clip.mov", Some(info(10.0, true, 1))).unwrap();
        let s = p.sequence(seq).unwrap();
        assert!(matches!(s.audio_tracks[0].items[0].kind, ItemKind::Media { stream: Stream::Audio { index: 0 }, .. }));
        assert!(!p.media(m).unwrap().offline);
        assert_eq!(p.relink_folder(r"e:/NEW", r"G:\footage"), vec![m]);
        assert_eq!(p.media(m).unwrap().path, r"G:\footage\clip.mov");
        assert!(p.remove_media(&[m], false).is_err());
        p.remove_media(&[m], true).unwrap();
        assert!(p.sequence(seq).unwrap().items().next().is_none());
        assert_valid(&p);
    }

    #[test]
    fn markers_and_subclips() {
        let (mut p, seq, m) = project();
        let k = p.add_media_marker(m, secs(3.0), "goal", MarkerKind::Standard, Label::Red).unwrap();
        assert!(p.add_media_marker(m, secs(30.0), "no", MarkerKind::Standard, Label::Red).is_err());
        p.update_media_marker(m, k, |x| x.note = "top shelf".into()).unwrap();
        let sc = p.create_subclip(m, TimeRange::new(secs(2.0), secs(6.0)), "Goal", None).unwrap();
        assert!(p.update_subclip(sc, |c| c.range.end = secs(99.0)).is_err());
        // A subclip edit can't reach past its range.
        let src = SourceMarks::new(EditSource::Subclip(sc));
        let ids = p.overwrite_edit(seq, &src, Time::ZERO).unwrap();
        let it = p.sequence(seq).unwrap().item(ids[0]).unwrap();
        assert_eq!((it.duration, it.source_in(), it.name.as_str()), (secs(4.0), Some(secs(2.0)), "Goal"));
        assert!(p.overwrite_edit(seq, &src.clone().marks(Some(secs(5.0)), Some(secs(9.0))), Time::ZERO).is_ok());
        let it = p.sequence(seq).unwrap().video_tracks[0].items[0].clone();
        assert_eq!(it.source_in(), Some(secs(5.0)));
        assert_eq!(it.duration, secs(1.0));
        p.remove_media_marker(m, k).unwrap();
        p.remove_subclip(sc).unwrap();
        assert_valid(&p);
    }
}
