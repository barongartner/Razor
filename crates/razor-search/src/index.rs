//! The search index of a project: every media file's frame embeddings and transcript words, and
//! the one `query` the media bin's search box and the Ask AI tool both call.

use crate::encoder::TextEncoder;
use crate::rank::{Hit, SearchOpts, VisualScorer, Why, frame_score, merge, visual_runs, widen};
use crate::store::{MediaEmbeddings, PromptCache, media_key, model_root};
use crate::tags::BACKGROUND_PROMPTS;
use crate::transcript::{SpokenWord, load_words, search_words};
use anyhow::Result;
use razor_core::{AnalysisKind, MediaId, MediaItem, MediaKind, Project, Time, TimeRange};
use std::path::{Path, PathBuf};

/// One media file in the index.
#[derive(Clone, Debug)]
pub struct Entry {
    pub media: MediaId,
    pub name: String,
    pub path: String,
    pub file_size: u64,
    pub kind: MediaKind,
    /// Seconds; infinite for stills.
    pub duration: f64,
    pub emb: Option<MediaEmbeddings>,
    pub words: Vec<SpokenWord>,
}

impl Entry {
    pub fn key(&self) -> String {
        media_key(&self.path, self.file_size)
    }
}

pub struct Index {
    pub cache_dir: PathBuf,
    pub model_key: String,
    root: PathBuf,
    prompts: PromptCache,
    entries: Vec<Entry>,
}

fn duration_secs(item: &MediaItem) -> f64 {
    if item.info.kind == MediaKind::Image || item.info.duration >= Time::MAX {
        f64::INFINITY
    } else {
        item.info.duration.secs()
    }
}

impl Index {
    /// Empty index reading and writing `<cache_dir>/vsearch/<model_key>`.
    pub fn new(cache_dir: impl Into<PathBuf>, model_key: &str) -> Index {
        let cache_dir = cache_dir.into();
        let root = model_root(&cache_dir, model_key);
        let prompts = PromptCache::load(&root);
        Index { cache_dir, model_key: model_key.to_string(), root, prompts, entries: Vec::new() }
    }

    /// Index of a whole project from its cache: everything already embedded, plus transcripts.
    pub fn for_project(project: &Project, model_key: &str) -> Index {
        let mut ix = Index::new(&project.settings.cache_dir, model_key);
        for m in &project.media {
            ix.add_media(m);
        }
        ix
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    pub fn entry(&self, media: MediaId) -> Option<&Entry> {
        self.entries.iter().find(|e| e.media == media)
    }
    pub fn prompts(&self) -> &PromptCache {
        &self.prompts
    }
    pub fn prompts_mut(&mut self) -> &mut PromptCache {
        &mut self.prompts
    }
    pub fn save_prompts(&self) -> Result<()> {
        self.prompts.save(&self.root)
    }

    /// Add or refresh one media item: loads its embeddings from the cache if they exist and its
    /// transcript if analysis has one.
    pub fn add_media(&mut self, item: &MediaItem) {
        let mut e = Entry {
            media: item.id,
            name: item.name.clone(),
            path: item.path.clone(),
            file_size: item.info.file_size,
            kind: item.info.kind,
            duration: duration_secs(item),
            emb: None,
            words: Vec::new(),
        };
        e.emb = MediaEmbeddings::load(&self.root, &e.key()).ok().filter(|m| m.meta.model_key == self.model_key || m.meta.model_key.is_empty());
        if let Some(p) = item.analysis_done(AnalysisKind::Transcript) {
            e.words = load_words(Path::new(p));
        }
        self.entries.retain(|x| x.media != item.id);
        self.entries.push(e);
    }

    pub fn remove_media(&mut self, media: MediaId) {
        self.entries.retain(|x| x.media != media);
    }

    /// Attach fresh embeddings (the indexer calls this after saving them).
    pub fn set_embeddings(&mut self, media: MediaId, emb: MediaEmbeddings) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.media == media) {
            e.emb = Some(emb);
        }
    }

    pub fn set_words(&mut self, media: MediaId, words: Vec<SpokenWord>) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.media == media) {
            e.words = words;
        }
    }

    pub fn is_indexed(&self, media: MediaId) -> bool {
        self.entry(media).map(|e| e.emb.is_some()).unwrap_or(false)
    }

    /// Video and image media still waiting for visual indexing.
    pub fn unindexed(&self) -> Vec<MediaId> {
        self.entries.iter().filter(|e| e.emb.is_none() && e.kind != MediaKind::Audio).map(|e| e.media).collect()
    }

    /// The query's vector: from the cache, else from the encoder (and cached). None when there is
    /// nothing visual to search or no encoder and no cached vector.
    pub fn query_vector(&mut self, enc: Option<&mut dyn TextEncoder>, text: &str) -> Result<Option<Vec<f32>>> {
        let text = text.trim();
        if text.is_empty() || !self.entries.iter().any(|e| e.emb.is_some()) {
            return Ok(None);
        }
        if let Some(v) = self.prompts.get(text) {
            return Ok(Some(v.to_vec()));
        }
        let Some(enc) = enc else { return Ok(None) };
        let mut want: Vec<&str> = vec![text];
        want.extend(self.prompts.missing(BACKGROUND_PROMPTS));
        let vecs = enc.embed(&want)?;
        for (t, v) in want.iter().zip(vecs) {
            self.prompts.insert(t, v);
        }
        let _ = self.save_prompts();
        Ok(self.prompts.get(text).map(|v| v.to_vec()))
    }

    /// Search everything. `enc` turns the query into a vector when it isn't cached; without one
    /// only cached queries search visually (transcripts always work).
    pub fn query(&mut self, enc: Option<&mut dyn TextEncoder>, text: &str, opts: &SearchOpts) -> Result<Vec<Hit>> {
        let q = if opts.visual { self.query_vector(enc, text)? } else { None };
        Ok(self.search(q.as_deref(), text, opts))
    }

    /// Search with a known query vector (pure; no helper).
    pub fn search(&self, q: Option<&[f32]>, text: &str, opts: &SearchOpts) -> Vec<Hit> {
        let mut visual = Vec::new();
        if let (Some(q), true) = (q, opts.visual) {
            visual = self.visual_hits(q, opts);
        }
        let mut said = Vec::new();
        if opts.said {
            for e in &self.entries {
                for m in search_words(&e.words, text) {
                    if m.score < opts.min_said {
                        continue;
                    }
                    let (a, b) = widen(m.start, m.end, (m.start + m.end) / 2.0, opts.min_len, e.duration);
                    said.push(Hit {
                        media: e.media,
                        name: e.name.clone(),
                        range: TimeRange::new(Time::from_secs(a), Time::from_secs(b)),
                        best: Time::from_secs(m.start + 0.15),
                        score: m.score,
                        why: Why::Said,
                        visual: None,
                        said: Some(m.score),
                        text: Some(m.text),
                        tags: Vec::new(),
                    });
                }
            }
        }
        // Weak visual matches only stand in when nothing else matched (they never inflate a
        // spoken match into "both").
        if visual.iter().all(|h| h.score < opts.min_visual) && !said.is_empty() {
            visual.clear();
        }
        let mut out = merge(visual, said, usize::MAX, Time::from_secs(1.0));
        if !opts.require_tags.is_empty() {
            out.retain(|h| opts.require_tags.iter().all(|t| h.tags.contains(t)));
        }
        out.truncate(opts.k);
        out
    }

    fn visual_hits(&self, q: &[f32], opts: &SearchOpts) -> Vec<Hit> {
        let background: Vec<&[f32]> = BACKGROUND_PROMPTS.iter().filter_map(|p| self.prompts.get(p)).collect();
        let scale = if self.prompts.logit_scale > 0.0 { self.prompts.logit_scale } else { 100.0 };
        let scorer = VisualScorer { q, background, logit_scale: scale };
        // Score every frame first: the threshold is relative to the best frame anywhere.
        let mut per: Vec<(&Entry, Vec<f32>)> = Vec::new();
        let mut best = 0.0f32;
        for e in &self.entries {
            let Some(emb) = &e.emb else { continue };
            if emb.dim() != q.len() {
                continue;
            }
            let ps: Vec<f32> = (0..emb.len())
                .map(|i| {
                    let full = scorer.score(emb.view(i, 0)).1;
                    let best_view = (1..emb.views()).map(|v| scorer.score(emb.view(i, v)).1).fold(0.0, f32::max);
                    frame_score(full, best_view, opts.view_lift)
                })
                .collect();
            best = ps.iter().copied().fold(best, f32::max);
            per.push((e, ps));
        }
        let floor = if best >= opts.min_visual { opts.min_visual } else { opts.min_weak.min(opts.min_visual) };
        let threshold = floor.max(best * opts.relative);
        let mut out = Vec::new();
        for (e, ps) in per {
            let emb = e.emb.as_ref().unwrap();
            let times: Vec<f64> = emb.meta.samples.iter().map(|s| s.t).collect();
            let shot: Vec<u32> = emb.meta.samples.iter().map(|s| s.shot).collect();
            let dur = if e.duration.is_finite() { e.duration.max(emb.meta.duration) } else { e.duration };
            for r in visual_runs(&times, &shot, &emb.meta.shots, dur, &ps, threshold) {
                let bt = times[r.best];
                let (a, b) = if dur.is_finite() { widen(r.start, r.end, bt, opts.min_len, dur) } else { (0.0, 5.0) };
                out.push(Hit {
                    media: e.media,
                    name: e.name.clone(),
                    range: TimeRange::new(Time::from_secs(a), Time::from_secs(b)),
                    best: Time::from_secs(bt),
                    score: r.score,
                    why: Why::Visual,
                    visual: Some(r.score),
                    said: None,
                    text: None,
                    tags: emb.meta.samples[r.best].tags.clone(),
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoder::StaticEncoder;
    use crate::store::{EmbedFile, IndexStats, STORE_VERSION, Sample, ShotSpan};
    use razor_core::{AnalysisEntry, JobStatus, MediaInfo};

    fn axis(i: usize, dim: usize) -> Vec<f32> {
        let mut v = vec![0.0; dim];
        v[i] = 1.0;
        v
    }

    fn item(id: u64, path: &str, dur: f64) -> MediaItem {
        MediaItem {
            id: MediaId(id),
            path: path.into(),
            name: format!("Clip {id}"),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Video,
                duration: Time::from_secs(dur),
                video: None,
                audio: vec![],
                container: "mp4".into(),
                creation_time: None,
                timecode: None,
                file_size: 1000 + id,
            },
            proxy: None,
            label: Default::default(),
            rating: Default::default(),
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        }
    }

    /// 8-dim toy space: axis 0 = "hockey", 1 = "sunset", 2 = "crowd", 5..8 = background.
    fn emb(rows: &[Vec<f32>], times: &[f64], dur: f64) -> MediaEmbeddings {
        let mut vecs = Vec::new();
        for r in rows {
            let mut r = r.clone();
            crate::store::normalize(&mut r);
            vecs.extend(r);
        }
        MediaEmbeddings {
            meta: EmbedFile {
                version: STORE_VERSION,
                model: "toy".into(),
                model_key: "toy".into(),
                dim: 8,
                fit: "pad".into(),
                views: 1,
                path: String::new(),
                file_size: 0,
                duration: dur,
                samples: times.iter().map(|&t| Sample { t, shot: 0, tags: vec![] }).collect(),
                shots: vec![ShotSpan { start: 0.0, end: dur }],
                stats: IndexStats::default(),
            },
            vecs,
        }
    }

    fn frame(main: usize, w: f32) -> Vec<f32> {
        // Every frame also leans on the background axes, like real frames do on "a photo".
        let mut v = vec![0.0; 8];
        v[main] = w;
        for b in 5..8 {
            v[b] = 0.35;
        }
        v
    }

    fn toy_index(dir: &Path) -> Index {
        let mut ix = Index::new(dir, "toy");
        ix.prompts_mut().logit_scale = 100.0;
        for (i, p) in BACKGROUND_PROMPTS.iter().enumerate() {
            ix.prompts_mut().insert(p, axis(5 + i % 3, 8));
        }
        ix.add_media(&item(1, "a.mp4", 10.0));
        ix.add_media(&item(2, "b.mp4", 6.0));
        // Clip 1: hockey from 0 to 4 s, then sunset.
        ix.set_embeddings(
            MediaId(1),
            emb(&[frame(0, 1.0), frame(0, 0.9), frame(1, 1.0), frame(1, 1.0), frame(1, 0.8)], &[1.0, 3.0, 5.0, 7.0, 9.0], 10.0),
        );
        // Clip 2: crowd all the way.
        ix.set_embeddings(MediaId(2), emb(&[frame(2, 1.0), frame(2, 1.0), frame(2, 0.9)], &[1.0, 3.0, 5.0], 6.0));
        ix
    }

    #[test]
    fn visual_query_finds_the_right_clip_and_range() {
        let dir = std::env::temp_dir().join(format!("razor-search-ix-{}", std::process::id()));
        let mut ix = toy_index(&dir);
        let mut enc = StaticEncoder {
            key: "toy".into(),
            table: vec![("hockey".into(), axis(0, 8)), ("sunset".into(), axis(1, 8)), ("crowd".into(), axis(2, 8)), ("dog".into(), axis(3, 8))],
        };
        let hits = ix.query(Some(&mut enc), "hockey", &SearchOpts::default()).unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].media, MediaId(1));
        assert_eq!(hits[0].why, Why::Visual);
        assert_eq!(hits[0].range, TimeRange::new(Time::ZERO, Time::from_secs(4.0)));
        assert_eq!(hits[0].best, Time::from_secs(1.0));

        let hits = ix.query(Some(&mut enc), "sunset", &SearchOpts::default()).unwrap();
        assert_eq!(hits[0].range, TimeRange::new(Time::from_secs(4.0), Time::from_secs(10.0)));
        let hits = ix.query(Some(&mut enc), "crowd", &SearchOpts::default()).unwrap();
        assert_eq!(hits[0].media, MediaId(2));
        // Nothing looks like a dog.
        assert!(ix.query(Some(&mut enc), "dog", &SearchOpts::default()).unwrap().is_empty());
        // Cached now: works without an encoder.
        assert_eq!(ix.query(None, "crowd", &SearchOpts::default()).unwrap()[0].media, MediaId(2));
        // Unknown query and no encoder: no visual results, no error.
        assert!(ix.query(None, "zebra", &SearchOpts::default()).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn best_view_counts_and_weak_matches_come_back() {
        let dir = std::env::temp_dir().join(format!("razor-search-ix3-{}", std::process::id()));
        let mut ix = toy_index(&dir);
        // Clip 2 re-indexed with 3 views: the whole frame is mostly crowd with a hint of sunset
        // (p about 0.31), the right-end square is all sunset (a split screen).
        let mut full = frame(2, 1.0);
        full[1] = 0.36;
        let mut e = emb(&[full, frame(2, 1.0), frame(1, 1.0)], &[1.0, 1.0, 1.0], 6.0);
        e.meta.samples.truncate(1);
        e.meta.views = 3;
        ix.set_embeddings(MediaId(2), e);
        let mut enc = StaticEncoder { key: "toy".into(), table: vec![("sunset".into(), axis(1, 8)), ("faint".into(), vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.25, 0.25, 0.25])] };
        let hits = ix.query(Some(&mut enc), "sunset", &SearchOpts::default()).unwrap();
        let h2 = hits.iter().find(|h| h.media == MediaId(2)).unwrap_or_else(|| panic!("{hits:?}"));
        // Lifted by the square, capped at 2.5x the whole frame's 0.31.
        assert!(h2.score > 0.7 && h2.score < 0.8, "{}", h2.score);
        // A square alone, with no support from the whole frame, can't make a match.
        let no_lift = ix.query(Some(&mut enc), "sunset", &SearchOpts { view_lift: 1.0, ..SearchOpts::default() }).unwrap();
        assert!(no_lift.iter().all(|h| h.media != MediaId(2) || h.score < 0.5));
        // "faint" fits nothing well: weak matches come back with low scores, or none at all
        // when weak matches are off.
        let weak = ix.query(Some(&mut enc), "faint", &SearchOpts::default()).unwrap();
        let strict = ix.query(Some(&mut enc), "faint", &SearchOpts { min_weak: 0.5, ..SearchOpts::default() }).unwrap();
        assert!(strict.is_empty());
        assert!(weak.iter().all(|h| h.score < 0.5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn said_and_visual_merge() {
        let dir = std::env::temp_dir().join(format!("razor-search-ix2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tp = dir.join("transcript.json");
        std::fs::write(
            &tp,
            r#"{"segments":[{"start":2.0,"end":3.0,"text":"what a hockey game","words":[
            {"start":2.0,"end":2.2,"text":"What"},{"start":2.2,"end":2.3,"text":"a"},
            {"start":2.3,"end":2.6,"text":"hockey"},{"start":2.6,"end":3.0,"text":"game!"}]}]}"#,
        )
        .unwrap();
        let mut ix = toy_index(&dir);
        let mut it = item(2, "b.mp4", 6.0);
        it.analysis.insert(AnalysisKind::Transcript, AnalysisEntry { path: tp.to_string_lossy().into(), status: JobStatus::Done, error: None });
        let crowd = ix.entry(MediaId(2)).unwrap().emb.clone().unwrap();
        ix.add_media(&it);
        ix.set_embeddings(MediaId(2), crowd);
        let mut enc = StaticEncoder { key: "toy".into(), table: vec![("hockey game".into(), axis(0, 8))] };
        let hits = ix.query(Some(&mut enc), "hockey game", &SearchOpts::default()).unwrap();
        // Clip 1 shows hockey; clip 2 says "hockey game".
        assert_eq!(hits.len(), 2, "{hits:?}");
        let said = hits.iter().find(|h| h.why == Why::Said).unwrap();
        assert_eq!(said.media, MediaId(2));
        assert_eq!(said.score, 1.0);
        assert!(said.text.as_deref().unwrap().contains("hockey game!"));
        assert!(hits.iter().any(|h| h.why == Why::Visual && h.media == MediaId(1)));
        // Visual off: only the spoken hit.
        let o = SearchOpts { visual: false, ..SearchOpts::default() };
        assert_eq!(ix.query(Some(&mut enc), "hockey game", &o).unwrap().len(), 1);
        // A spoken word inside a matching visual range merges into one "both" hit.
        let mut enc = StaticEncoder { key: "toy".into(), table: vec![("a hockey game".into(), axis(2, 8))] };
        let hits = ix.query(Some(&mut enc), "a hockey game", &SearchOpts::default()).unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].why, Why::Both);
        assert_eq!(hits[0].media, MediaId(2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
