//! Media management on the project model (Premiere's Project Manager, Resolve's media
//! management): find and remove unused media, merge duplicate media into one, drop proxies and
//! analysis whose cache files went, and walk every file path the project names. The file work
//! (copying, trimming, archives, cleaning caches) lives in razor-manage, which calls these.

use super::common::*;
use crate::ids::*;
use crate::media::*;
use crate::project::Project;
use crate::sequence::*;
use crate::value::Value;
use crate::EditResult;
use std::collections::BTreeSet;

/// What a path in the project is for (see `Project::visit_paths_mut`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PathRole {
    /// `settings.cache_dir`.
    CacheDir,
    /// A media file (the original footage).
    Media(MediaId),
    Proxy(MediaId),
    Analysis(MediaId, AnalysisKind),
    /// A file parameter on an effect, transition or generator (LUTs).
    EffectFile,
    /// An AI mask's matte folder in the cache.
    Matte,
}

fn walk_value(v: &mut Value, role: PathRole, f: &mut dyn FnMut(PathRole, &mut String)) {
    if let Value::Path(p) = v {
        if !p.is_empty() {
            f(role, p);
        }
    }
}

fn walk_effect(e: &mut EffectInstance, f: &mut dyn FnMut(PathRole, &mut String)) {
    for p in e.params.values_mut() {
        walk_value(&mut p.value, PathRole::EffectFile, f);
        for k in &mut p.keys {
            walk_value(&mut k.v, PathRole::EffectFile, f);
        }
    }
    if let Some(m) = &mut e.mask {
        for s in &mut m.shapes {
            if let Some(path) = &mut s.matte {
                if !path.is_empty() {
                    f(PathRole::Matte, path);
                }
            }
        }
    }
}

impl Project {
    /// Call `f` on every file path in the project: the cache dir, media, proxies, analysis
    /// results, file parameters (on items, generators, tracks, transitions and master effects)
    /// and AI matte folders. The same places `remap_paths` rewrites. Empty paths are skipped.
    pub fn visit_paths_mut(&mut self, mut f: impl FnMut(PathRole, &mut String)) {
        let f: &mut dyn FnMut(PathRole, &mut String) = &mut f;
        if !self.settings.cache_dir.is_empty() {
            f(PathRole::CacheDir, &mut self.settings.cache_dir);
        }
        for m in &mut self.media {
            f(PathRole::Media(m.id), &mut m.path);
            if let Some(px) = &mut m.proxy {
                if !px.path.is_empty() {
                    f(PathRole::Proxy(m.id), &mut px.path);
                }
            }
            for (k, a) in m.analysis.iter_mut() {
                if !a.path.is_empty() {
                    f(PathRole::Analysis(m.id, *k), &mut a.path);
                }
            }
        }
        for s in &mut self.sequences {
            for e in &mut s.master_effects {
                walk_effect(e, f);
            }
            for t in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()) {
                for e in &mut t.effects {
                    walk_effect(e, f);
                }
                for x in &mut t.transitions {
                    for p in x.params.values_mut() {
                        walk_value(&mut p.value, PathRole::EffectFile, f);
                        for k in &mut p.keys {
                            walk_value(&mut k.v, PathRole::EffectFile, f);
                        }
                    }
                }
                for it in &mut t.items {
                    for e in &mut it.effects {
                        walk_effect(e, f);
                    }
                    if let ItemKind::Generator(e) = &mut it.kind {
                        walk_effect(e, f);
                    }
                }
            }
        }
    }

    /// Every file path in the project with what it's for, in `visit_paths_mut` order.
    pub fn file_paths(&self) -> Vec<(PathRole, String)> {
        let mut out = Vec::new();
        let mut copy = self.clone();
        copy.visit_paths_mut(|r, p| out.push((r, p.clone())));
        out
    }

    /// Media nothing uses: no clip in any sequence (nested sequences and multicam angles
    /// count), no multicam, and (with `subclips_count`) no subclip. Bin order.
    pub fn unused_media(&self, subclips_count: bool) -> Vec<MediaId> {
        let mut used: BTreeSet<MediaId> = BTreeSet::new();
        for s in &self.sequences {
            used.extend(self.media_used(s.id));
        }
        for mc in &self.multicams {
            used.extend(mc.angles.iter().map(|a| a.media));
        }
        if subclips_count {
            used.extend(self.subclips.iter().map(|s| s.media));
        }
        self.media.iter().map(|m| m.id).filter(|id| !used.contains(id)).collect()
    }

    /// Remove unused media from the project (never from disk). With `subclips_count` false,
    /// subclips of removed media go too. Returns what was removed.
    pub fn remove_unused_media(&mut self, subclips_count: bool) -> EditResult<Vec<MediaId>> {
        let ids = self.unused_media(subclips_count);
        if !ids.is_empty() {
            self.remove_media(&ids, true)?;
        }
        Ok(ids)
    }

    /// Merge duplicate media (the same file imported twice) into `keep`: every clip, subclip,
    /// multicam angle and AI mask that used one of `others` uses `keep` instead, sound clips
    /// move to the matching stream, media markers, notes, ratings, labels, proxies and analysis
    /// carry over where `keep` has none, then `others` leave the project.
    pub fn merge_media(&mut self, keep: MediaId, others: &[MediaId]) -> EditResult<()> {
        let k = self.media(keep).ok_or_else(|| not_found(keep))?.clone();
        let others: Vec<MediaId> = others.iter().copied().filter(|o| *o != keep).collect();
        let mut stream_maps: Vec<(MediaId, Vec<(u32, u32)>)> = Vec::new();
        for o in &others {
            let m = self.media(*o).ok_or_else(|| not_found(o))?;
            let mut map = Vec::new();
            for (i, a) in m.info.audio.iter().enumerate() {
                if let Some(to) = k.info.audio.get(i) {
                    map.push((a.stream_index, to.stream_index));
                }
            }
            for (seq, id) in self.media_usage(*o) {
                let it = self.sequence(seq).unwrap().item(id).unwrap();
                match it.kind {
                    ItemKind::Media { stream: Stream::Video, .. } if k.info.video.is_none() => {
                        return Err(invalid(format!("{} has no picture and clips of {} use it", k.name, m.name)));
                    }
                    ItemKind::Media { stream: Stream::Audio { index }, .. } if !map.iter().any(|(f, _)| *f == index) => {
                        return Err(invalid(format!("{} is missing a sound stream clips of {} use", k.name, m.name)));
                    }
                    _ => {}
                }
            }
            stream_maps.push((*o, map));
        }
        for s in &mut self.sequences {
            for t in s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()) {
                for it in &mut t.items {
                    if let ItemKind::Media { media, stream, .. } = &mut it.kind {
                        if let Some((_, map)) = stream_maps.iter().find(|(o, _)| o == media) {
                            *media = keep;
                            if let Stream::Audio { index } = stream {
                                if let Some(&(_, to)) = map.iter().find(|(f, _)| f == index) {
                                    *index = to;
                                }
                            }
                        }
                    }
                    for e in &mut it.effects {
                        if let Some(mask) = &mut e.mask {
                            for sh in &mut mask.shapes {
                                if let Some(pr) = &mut sh.matte_prompt {
                                    if others.contains(&pr.media) {
                                        pr.media = keep;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        for sc in &mut self.subclips {
            if others.contains(&sc.media) {
                sc.media = keep;
            }
        }
        for mc in &mut self.multicams {
            for a in &mut mc.angles {
                if others.contains(&a.media) {
                    a.media = keep;
                }
            }
        }
        let donors: Vec<MediaItem> = self.media.iter().filter(|m| others.contains(&m.id)).cloned().collect();
        let km = self.media_mut(keep).unwrap();
        for d in donors {
            for mk in d.markers {
                if !km.markers.iter().any(|x| x.time == mk.time && x.name == mk.name) {
                    km.markers.push(mk);
                }
            }
            if km.notes.is_empty() {
                km.notes = d.notes;
            }
            if km.rating == Rating::None {
                km.rating = d.rating;
            }
            if km.label == Label::None {
                km.label = d.label;
            }
            if km.proxy.is_none() {
                km.proxy = d.proxy;
            }
            for (kind, a) in d.analysis {
                km.analysis.entry(kind).or_insert(a);
            }
        }
        km.markers.sort_by_key(|m| m.time);
        self.media.retain(|m| !others.contains(&m.id));
        Ok(())
    }

    /// Forget proxies (after their files were deleted); the app makes new ones when it needs to.
    pub fn drop_proxies(&mut self, ids: &[MediaId]) -> EditResult<()> {
        for id in ids {
            self.media_mut(*id).ok_or_else(|| not_found(id))?.proxy = None;
        }
        Ok(())
    }

    /// Forget analysis results (after their files were deleted): the given kinds, or all.
    pub fn drop_analysis(&mut self, ids: &[MediaId], kinds: Option<&[AnalysisKind]>) -> EditResult<()> {
        for id in ids {
            let m = self.media_mut(*id).ok_or_else(|| not_found(id))?;
            match kinds {
                Some(k) => m.analysis.retain(|kind, _| !k.contains(kind)),
                None => m.analysis.clear(),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::time::{Time, TimeRange};

    #[test]
    fn unused_and_remove() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let unused = add_media(&mut p, "unused", 10.0, true, 1);
        let sub_only = add_media(&mut p, "sub only", 10.0, true, 0);
        p.create_subclip(sub_only, TimeRange::new(secs(1.0), secs(2.0)), "", None).unwrap();
        p.add_clip(seq, m, None, Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        assert_eq!(p.unused_media(true), vec![unused]);
        assert_eq!(p.unused_media(false), vec![unused, sub_only]);
        assert_eq!(p.remove_unused_media(false).unwrap(), vec![unused, sub_only]);
        assert!(p.subclips.is_empty());
        assert_eq!(p.media.len(), 1);
        assert_valid(&p);
    }

    #[test]
    fn merge_duplicates_moves_every_use() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let dup = add_media(&mut p, "clip copy", 20.0, true, 1);
        p.add_clip(seq, dup, Some(TimeRange::new(secs(2.0), secs(4.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        p.create_subclip(dup, TimeRange::new(secs(1.0), secs(2.0)), "Sub", None).unwrap();
        p.add_media_marker(dup, secs(3.0), "goal", MarkerKind::Standard, Label::Red).unwrap();
        p.set_media_notes(dup, "from the bench").unwrap();
        p.merge_media(m, &[dup]).unwrap();
        assert!(p.media(dup).is_none());
        assert!(p.sequence(seq).unwrap().items().all(|i| i.media() == Some(m)));
        assert_eq!(p.subclips[0].media, m);
        let km = p.media(m).unwrap();
        assert_eq!((km.markers.len(), km.notes.as_str()), (1, "from the bench"));
        assert_valid(&p);
    }

    #[test]
    fn paths_visit_everything() {
        let (mut p, _, m) = project();
        p.media_mut(m).unwrap().proxy = Some(Proxy { path: r"F:\px\a.mp4".into(), width: 1, height: 1, status: JobStatus::Done });
        p.media_mut(m).unwrap().analysis.insert(AnalysisKind::Transcript, AnalysisEntry { path: r"F:\c\t.json".into(), status: JobStatus::Done, error: None });
        let roles: Vec<PathRole> = p.file_paths().into_iter().map(|(r, _)| r).collect();
        assert_eq!(roles, vec![PathRole::CacheDir, PathRole::Media(m), PathRole::Proxy(m), PathRole::Analysis(m, AnalysisKind::Transcript)]);
        p.visit_paths_mut(|_, s| *s = s.replace(r"F:\", r"G:\"));
        assert_eq!(p.media(m).unwrap().proxy.as_ref().unwrap().path, r"G:\px\a.mp4");
        p.drop_proxies(&[m]).unwrap();
        p.drop_analysis(&[m], None).unwrap();
        assert!(p.media(m).unwrap().proxy.is_none() && p.media(m).unwrap().analysis.is_empty());
    }
}
