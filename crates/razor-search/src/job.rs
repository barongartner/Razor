//! Indexing job: sample frames here, embed them on the helper, save to the cache.
//!
//! 1. Every media's frames are pulled first, on this PC (see `extract`), so the helper lock is
//!    held only while the helper actually works.
//! 2. One helper session embeds everything: scripts are deployed if they changed, the worker
//!    takes `flock ~/razor-helper.lock`, loads the image tower once, and frames stream over the
//!    SSH pipe in chunks.
//! 3. Shots come from razor-analysis scene cuts when they exist, else from big jumps between
//!    neighbouring frame embeddings. Each frame gets shot-type tags.

use crate::extract::{ExtractStats, Frame, SampleOpts, sample_image, sample_video};
use crate::helper::{HelperConfig, Worker};
use crate::index::Index;
use crate::store::{EmbedFile, IndexStats, MediaEmbeddings, STORE_VERSION, Sample, ShotSpan, dot};
use crate::tags::{Tagger, all_prompts};
use anyhow::{Context, Result, bail};
use razor_core::{AnalysisKind, JobStatus, MediaId, MediaItem, MediaKind, Time};
use serde_json::Value;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Progress events for the UI's job list.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Extracting { media: MediaId, name: String, index: usize, total: usize },
    Extracted { media: MediaId, frames: usize, secs: f64, mode: String },
    /// Connecting to the helper (and waiting for its lock if another job runs).
    WaitingForHelper,
    Embedding { media: MediaId, done: usize, total: usize },
    Indexed { media: MediaId, frames: usize, images_per_sec: f64 },
    Skipped { media: MediaId, reason: String },
    Failed { media: MediaId, error: String },
}

#[derive(Clone, Debug, Default)]
pub struct IndexReport {
    pub indexed: Vec<MediaId>,
    pub failed: Vec<(MediaId, String)>,
    pub frames: usize,
    pub extract_secs: f64,
    pub helper_secs: f64,
    pub embed_secs: f64,
    pub bytes_sent: u64,
}

pub struct Indexer {
    pub cfg: HelperConfig,
    pub opts: SampleOpts,
    /// Frames per helper round trip.
    pub chunk: usize,
    /// Neighbouring-frame cosine below this starts a new shot (when there are no scene cuts).
    pub shot_cut: f32,
    /// Re-index media that already have embeddings.
    pub force: bool,
    /// Let gap filling stream a file to the helper and decode there when that's cheaper than
    /// decoding here (see `extract`).
    pub helper_decode: bool,
    /// Embeddings per frame: 1 (whole frame) or 3 (plus the squares at either end of the long
    /// side, which find small things and split screens; three times the helper time).
    pub views: usize,
}

impl Default for Indexer {
    fn default() -> Self {
        Indexer { cfg: HelperConfig::default(), opts: SampleOpts::default(), chunk: 48, shot_cut: 0.75, force: false, helper_decode: true, views: 3 }
    }
}

/// Shot spans from razor-analysis `scenes.json` (`{"cuts":[{"t":..}],"duration":..}`), read
/// defensively: a bare array of times or of `{t}` objects works too.
pub fn scene_shots(path: &Path, duration: f64) -> Vec<(f64, f64)> {
    let Some(v) = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return Vec::new() };
    let arr = v.get("cuts").and_then(|c| c.as_array()).or_else(|| v.as_array());
    let mut cuts: Vec<f64> = arr
        .map(|a| a.iter().filter_map(|c| c.as_f64().or_else(|| c.get("t").and_then(|t| t.as_f64()))).collect())
        .unwrap_or_default();
    cuts.retain(|t| *t > 0.0 && *t < duration);
    cuts.sort_by(f64::total_cmp);
    let mut edges = vec![0.0];
    edges.extend(cuts);
    edges.push(duration);
    edges.windows(2).filter(|w| w[1] > w[0]).map(|w| (w[0], w[1])).collect()
}

/// Shots from frame embeddings: a cut wherever neighbouring frames differ a lot. The cut is put
/// at the later frame (keyframes land on cuts).
pub fn embedding_shots(times: &[f64], vecs: &[f32], dim: usize, duration: f64, cut_below: f32) -> Vec<(f64, f64)> {
    let mut edges = vec![0.0];
    for i in 1..times.len() {
        let c = dot(&vecs[(i - 1) * dim..i * dim], &vecs[i * dim..(i + 1) * dim]);
        if c < cut_below {
            edges.push(times[i]);
        }
    }
    edges.push(duration.max(times.last().copied().unwrap_or(0.0)));
    edges.windows(2).filter(|w| w[1] > w[0]).map(|w| (w[0], w[1])).collect()
}

/// Which shot each time falls in.
pub fn assign_shots(times: &[f64], shots: &[(f64, f64)]) -> Vec<u32> {
    times
        .iter()
        .map(|&t| shots.iter().position(|&(a, b)| t >= a && t < b).unwrap_or_else(|| if t < 0.0 { 0 } else { shots.len().saturating_sub(1) }) as u32)
        .collect()
}

struct Pending<'a> {
    item: &'a MediaItem,
    frames: Vec<Frame>,
    stats: ExtractStats,
    source: &'static str,
    duration: f64,
    scene: Vec<(f64, f64)>,
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Indexer {
    /// Index `items` into `index` (adding them to it if missing). Errors on one media don't stop
    /// the others; only a helper failure aborts the whole run.
    pub fn run(&self, index: &mut Index, items: &[&MediaItem], progress: &mut dyn FnMut(Progress)) -> Result<IndexReport> {
        let mut report = IndexReport::default();
        let t_extract = Instant::now();
        let mut pending: Vec<Pending> = Vec::new();
        let total = items.len();
        // Scripts first: gap filling may stream a file to the helper's remote_scan.sh.
        let helper_scan = self.helper_decode && self.cfg.deploy().is_ok();
        for (i, item) in items.iter().enumerate() {
            if index.entry(item.id).is_none() {
                index.add_media(item);
            }
            if item.info.kind == MediaKind::Audio {
                progress(Progress::Skipped { media: item.id, reason: "audio only".into() });
                continue;
            }
            if !self.force && index.is_indexed(item.id) {
                progress(Progress::Skipped { media: item.id, reason: "already indexed".into() });
                continue;
            }
            progress(Progress::Extracting { media: item.id, name: item.name.clone(), index: i, total });
            match self.extract(item, helper_scan) {
                Ok(p) => {
                    progress(Progress::Extracted { media: item.id, frames: p.frames.len(), secs: p.stats.secs, mode: p.stats.mode.clone() });
                    if p.frames.is_empty() {
                        report.failed.push((item.id, "no frames could be decoded".into()));
                        progress(Progress::Failed { media: item.id, error: "no frames could be decoded".into() });
                    } else {
                        pending.push(p);
                    }
                }
                Err(e) => {
                    report.failed.push((item.id, format!("{e:#}")));
                    progress(Progress::Failed { media: item.id, error: format!("{e:#}") });
                }
            }
        }
        report.extract_secs = t_extract.elapsed().as_secs_f64();
        if pending.is_empty() {
            return Ok(report);
        }

        progress(Progress::WaitingForHelper);
        let t_helper = Instant::now();
        self.cfg.deploy().context("copying the search scripts to the helper")?;
        let mut worker = Worker::start_images(&self.cfg).context("starting the helper worker")?;
        let ready = worker.ready.clone();
        let want = index.prompts().missing(&all_prompts());
        if !want.is_empty() {
            let vecs = worker.embed_texts(&want)?;
            for (t, v) in want.iter().zip(vecs) {
                index.prompts_mut().insert(t, v);
            }
        }
        {
            let p = index.prompts_mut();
            p.model = ready.model.clone();
            p.logit_scale = ready.logit_scale;
            p.dim = ready.dim;
        }
        index.save_prompts()?;

        let mut embedded: Vec<(Pending, Vec<f32>, f64, f64)> = Vec::new();
        let want_views = if self.views >= 3 { 3 } else { 1 };
        let mut views = want_views;
        for p in pending {
            let mut vecs = Vec::with_capacity(p.frames.len() * want_views * ready.dim);
            let (mut secs, mut bad, mut done) = (0.0, 0usize, 0usize);
            for chunk in p.frames.chunks(self.chunk.max(1)) {
                let jpegs: Vec<&[u8]> = chunk.iter().map(|f| f.jpeg.as_slice()).collect();
                let r = worker.embed_images(&jpegs, want_views)?;
                if r.dim != ready.dim {
                    bail!("helper returned {} dims, expected {}", r.dim, ready.dim);
                }
                views = r.views;
                secs += r.secs;
                bad += r.bad.len();
                done += chunk.len();
                vecs.extend(r.vecs);
                progress(Progress::Embedding { media: p.item.id, done, total: p.frames.len() });
            }
            let ips = p.frames.len() as f64 / secs.max(1e-6);
            report.embed_secs += secs;
            report.bytes_sent += p.stats.bytes;
            if bad == p.frames.len() {
                report.failed.push((p.item.id, "the helper could not read any frame".into()));
                continue;
            }
            embedded.push((p, vecs, secs, ips));
        }
        worker.close();
        report.helper_secs = t_helper.elapsed().as_secs_f64();

        let tagger = Tagger::new(index.prompts(), ready.logit_scale);
        for (p, vecs, secs, ips) in embedded {
            let dim = ready.dim;
            let stride = views * dim;
            // Drop frames the helper couldn't read (zero rows). `full` is view 0 of each kept
            // frame, for shots and tags; `keep` has every view.
            let mut times = Vec::new();
            let mut keep = Vec::new();
            let mut full = Vec::new();
            for (i, f) in p.frames.iter().enumerate() {
                let rows = &vecs[i * stride..(i + 1) * stride];
                if rows[..dim].iter().any(|x| *x != 0.0) {
                    times.push(f.t);
                    keep.extend_from_slice(rows);
                    full.extend_from_slice(&rows[..dim]);
                }
            }
            let still = !p.duration.is_finite();
            let dur = if still { 0.0 } else { p.duration.max(times.last().copied().unwrap_or(0.0)) };
            let shots = if still {
                vec![(0.0, 0.0)]
            } else if !p.scene.is_empty() {
                p.scene.clone()
            } else {
                embedding_shots(&times, &full, dim, dur, self.shot_cut)
            };
            let shot_of = assign_shots(&times, &shots);
            let samples: Vec<Sample> = times
                .iter()
                .enumerate()
                .map(|(i, &t)| Sample { t, shot: shot_of[i], tags: tagger.as_ref().map(|tg| tg.tags(&full[i * dim..(i + 1) * dim])).unwrap_or_default() })
                .collect();
            let emb = MediaEmbeddings {
                meta: EmbedFile {
                    version: STORE_VERSION,
                    model: ready.model.clone(),
                    model_key: ready.key.clone(),
                    dim,
                    fit: ready.fit.clone(),
                    views,
                    path: p.item.path.clone(),
                    file_size: p.item.info.file_size,
                    duration: dur,
                    samples,
                    shots: shots.iter().map(|&(a, b)| ShotSpan { start: a, end: b }).collect(),
                    stats: IndexStats {
                        extract_mode: p.stats.mode.clone(),
                        extract_secs: p.stats.secs,
                        bytes_sent: p.stats.bytes,
                        embed_secs: secs,
                        images_per_sec: ips,
                        source: p.source.into(),
                        made_unix: now_unix(),
                    },
                },
                vecs: keep,
            };
            let key = crate::store::media_key(&p.item.path, p.item.info.file_size);
            match emb.save(index.root(), &key) {
                Ok(()) => {
                    report.frames += emb.len();
                    report.indexed.push(p.item.id);
                    progress(Progress::Indexed { media: p.item.id, frames: emb.len(), images_per_sec: ips });
                    index.set_embeddings(p.item.id, emb);
                }
                Err(e) => {
                    report.failed.push((p.item.id, format!("{e:#}")));
                    progress(Progress::Failed { media: p.item.id, error: format!("{e:#}") });
                }
            }
        }
        Ok(report)
    }

    fn extract<'a>(&self, item: &'a MediaItem, helper_scan: bool) -> Result<Pending<'a>> {
        // A finished proxy decodes far cheaper (540p, keyframe every 12 frames) and has the same
        // timeline as the original.
        let (path, source) = match &item.proxy {
            Some(px) if px.status == JobStatus::Done && Path::new(&px.path).exists() => (px.path.as_str(), "proxy"),
            _ => (item.path.as_str(), "original"),
        };
        if !Path::new(path).exists() {
            bail!("{} is offline", item.path);
        }
        if item.info.kind == MediaKind::Image || item.info.duration >= Time::MAX {
            let (frames, stats) = sample_image(Path::new(path), &self.opts)?;
            return Ok(Pending { item, frames, stats, source, duration: f64::INFINITY, scene: Vec::new() });
        }
        let duration = item.info.duration.secs();
        let scene = item.analysis_done(AnalysisKind::Scenes).map(|p| scene_shots(Path::new(p), duration)).unwrap_or_default();
        let fps = item.info.video.as_ref().map(|v| v.rate.fps()).filter(|f| *f > 0.0).unwrap_or(30.0);
        let pixels = match (&item.proxy, item.info.video.as_ref()) {
            (Some(px), _) if source == "proxy" => (px.width as f64) * (px.height as f64),
            (_, Some(v)) if v.width > 0 => (v.width as f64) * (v.height as f64),
            _ => 1920.0 * 1080.0,
        };
        let remote = helper_scan.then_some(&self.cfg);
        let (frames, stats) = sample_video(Path::new(path), duration, &scene, fps, pixels, remote, &self.opts)?;
        Ok(Pending { item, frames, stats, source, duration, scene })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shots_from_embeddings() {
        // Three frames of A, two of B.
        let a = [1.0, 0.0];
        let b = [0.0, 1.0];
        let vecs: Vec<f32> = [a, a, a, b, b].concat();
        let s = embedding_shots(&[0.0, 1.0, 2.0, 3.0, 4.0], &vecs, 2, 5.0, 0.75);
        assert_eq!(s, vec![(0.0, 3.0), (3.0, 5.0)]);
        assert_eq!(assign_shots(&[0.0, 2.9, 3.0, 4.9, 7.0], &s), vec![0, 0, 1, 1, 1]);
    }

    #[test]
    fn reads_scene_cuts() {
        let dir = std::env::temp_dir().join(format!("razor-search-scenes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("scenes.json");
        std::fs::write(&p, r#"{"version":1,"threshold":10,"cuts":[{"t":2.5,"score":40},{"t":6.0,"score":30}],"candidates":[],"duration":8.0}"#).unwrap();
        assert_eq!(scene_shots(&p, 8.0), vec![(0.0, 2.5), (2.5, 6.0), (6.0, 8.0)]);
        std::fs::write(&p, "[1.0, 3.0]").unwrap();
        assert_eq!(scene_shots(&p, 4.0), vec![(0.0, 1.0), (1.0, 3.0), (3.0, 4.0)]);
        assert!(scene_shots(&dir.join("missing.json"), 4.0).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
