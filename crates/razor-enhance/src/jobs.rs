//! Job API: render Enhance Speech and Isolate Voice blocks, or tag audio roles, on the render
//! helper in the background. One worker thread runs jobs in order (the helper only runs one
//! heavy job at a time anyway: every run waits on the shared `flock`).
//!
//! A render job, per piece of at most `max_span_*` seconds of contiguous blocks:
//! 1. ffmpeg on this PC cuts that source range (plus `context` seconds each side) of the one
//!    audio stream to a 48 kHz float WAV. Video is never touched.
//! 2. ssh uploads it to `~/razor/enhance/jobs/<run>/in.wav`.
//! 3. `flock ~/razor-helper.lock python razor_enhance.py ...` runs there; its `PROGRESS` lines
//!    drive `JobProgress`.
//! 4. The result comes back, gets cut on the 30 s block grid into the cache (`cache` docs), and
//!    the helper's job folder is deleted.
//!
//! `cancel` kills the local ssh and the remote process group, and deletes the partial files.

use crate::cache::{AiKind, CACHE_RATE, CacheKey, Recipe};
use crate::helper::{Helper, HelperConfig, sq};
use crate::plan::{Need, plan};
use crate::tags::ClipTags;
use crate::wav::Audio;
use crate::{Error, Result, extract, heuristic};
use razor_core::{AudioRole, MediaId, Project};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct EnhanceConfig {
    pub helper: HelperConfig,
    pub ffmpeg: PathBuf,
    /// Local scratch for extracted and downloaded audio; emptied after each piece.
    pub work_dir: PathBuf,
    /// Longest piece per helper run, in seconds. Separation keeps several copies of the audio
    /// plus two models in the helper's 4 GB, so its pieces are shorter.
    pub max_span_enhance: i64,
    pub max_span_isolate: i64,
    pub max_span_tag: i64,
    /// Seconds rendered on each side of a piece and thrown away, so models start warmed up and
    /// pieces join without seams.
    pub context: f64,
}

impl Default for EnhanceConfig {
    fn default() -> Self {
        EnhanceConfig {
            helper: HelperConfig::default(),
            ffmpeg: extract::default_ffmpeg(),
            work_dir: PathBuf::from(r"F:\Space\Razor\Cache\ai_audio\work"),
            max_span_enhance: 300,
            max_span_isolate: 120,
            max_span_tag: 600,
            context: 1.0,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TagBackend {
    /// PANNs CNN14 on the helper.
    Helper,
    /// The Rust heuristic, on this PC.
    Heuristic,
    /// The helper, or the heuristic when the helper can't be reached.
    Auto,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobKind {
    Render(Recipe),
    /// Tag the spec's one media stream.
    Tag(TagBackend),
    /// Tag every stream in `JobSpec::batch` in one helper run (one lock, one model load): what
    /// import should use for a whole bin.
    TagMany(TagBackend),
}

/// One media stream to tag.
#[derive(Clone, Debug, PartialEq)]
pub struct TagItem {
    pub media: MediaId,
    pub source: PathBuf,
    pub stream: u32,
    /// Length at 48 kHz.
    pub frames: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TagResult {
    pub media: MediaId,
    pub stream: u32,
    pub tags: ClipTags,
    /// What to store with `Project::set_audio_role`.
    pub role: Option<AudioRole>,
    /// The tags JSON in the cache.
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobSpec {
    pub media: MediaId,
    /// The original media file (never the proxy).
    pub source: PathBuf,
    pub stream: u32,
    /// Grid, channels and naming (for tag jobs only `frames`, `media` and `stream` matter).
    pub key: CacheKey,
    pub kind: JobKind,
    /// Blocks to render, sorted (render jobs).
    pub blocks: Vec<i64>,
    /// Streams to tag (`TagMany` jobs).
    pub batch: Vec<TagItem>,
    pub cache_dir: PathBuf,
}

impl JobSpec {
    /// A job rendering a plan entry's missing blocks. None if nothing is missing.
    pub fn render(project: &Project, need: &Need, cache_dir: &Path) -> Option<JobSpec> {
        let m = project.media(need.media)?;
        (!need.missing.is_empty()).then(|| JobSpec {
            media: need.media,
            source: PathBuf::from(&m.path),
            stream: need.stream,
            key: need.key.clone(),
            kind: JobKind::Render(need.recipe.clone()),
            blocks: need.missing.clone(),
            batch: Vec::new(),
            cache_dir: cache_dir.to_path_buf(),
        })
    }
    /// Jobs for everything the project needs that isn't cached yet.
    pub fn render_missing(project: &Project, cache_dir: &Path) -> Vec<JobSpec> {
        plan(project, cache_dir).iter().filter_map(|n| JobSpec::render(project, n, cache_dir)).collect()
    }
    /// Tag one audio stream of a media item.
    pub fn tag(project: &Project, media: MediaId, stream: u32, backend: TagBackend, cache_dir: &Path) -> Option<JobSpec> {
        let m = project.media(media)?;
        Some(JobSpec {
            media,
            source: PathBuf::from(&m.path),
            stream,
            key: CacheKey::new(m, stream, &Recipe::enhance()),
            kind: JobKind::Tag(backend),
            blocks: Vec::new(),
            batch: Vec::new(),
            cache_dir: cache_dir.to_path_buf(),
        })
    }
    /// Tag many media streams in one helper run. Unknown media ids are skipped; None if none
    /// are left.
    pub fn tag_many(project: &Project, streams: &[(MediaId, u32)], backend: TagBackend, cache_dir: &Path) -> Option<JobSpec> {
        let batch: Vec<TagItem> = streams
            .iter()
            .filter_map(|(m, s)| {
                let item = project.media(*m)?;
                let key = CacheKey::new(item, *s, &Recipe::enhance());
                Some(TagItem { media: *m, source: PathBuf::from(&item.path), stream: *s, frames: key.frames })
            })
            .collect();
        let first = batch.first()?.clone();
        let m = project.media(first.media)?;
        Some(JobSpec {
            media: first.media,
            source: first.source.clone(),
            stream: first.stream,
            key: CacheKey::new(m, first.stream, &Recipe::enhance()),
            kind: JobKind::TagMany(backend),
            blocks: Vec::new(),
            batch,
            cache_dir: cache_dir.to_path_buf(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobProgress {
    pub state: JobState,
    /// 0..1 over the whole job.
    pub fraction: f32,
    /// What it's doing: "extracting audio", "waiting for the helper", "mrx", ...
    pub stage: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunStats {
    /// Seconds of audio processed (including context).
    pub audio_seconds: f64,
    /// Model time on the helper, from its own clock (excludes waiting for the lock, model
    /// loading is included).
    pub helper_seconds: f64,
    /// Whole job, wall clock: extraction, transfers, waiting and processing.
    pub wall_seconds: f64,
    /// Highest resident memory the helper process reported, MB.
    pub peak_rss_mb: f64,
}

impl RunStats {
    /// Helper processing time per second of audio (below 1 is faster than real time).
    pub fn rtf(&self) -> f64 {
        self.helper_seconds / self.audio_seconds.max(1e-9)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobOutput {
    Rendered { key: CacheKey, blocks: Vec<i64>, files: Vec<PathBuf>, stats: RunStats },
    Tagged { tags: ClipTags, role: Option<AudioRole>, path: PathBuf, stats: RunStats },
    TaggedMany { results: Vec<TagResult>, stats: RunStats },
}

pub type JobId = u64;

struct Entry {
    progress: JobProgress,
    result: Option<std::result::Result<JobOutput, String>>,
    cancel: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

struct Shared {
    cfg: EnhanceConfig,
    helper: Helper,
    jobs: Mutex<HashMap<JobId, Entry>>,
    done: Condvar,
    next: AtomicU64,
}

pub struct Jobs {
    shared: Arc<Shared>,
    tx: Mutex<Sender<(JobId, JobSpec)>>,
}

impl Jobs {
    pub fn new(cfg: EnhanceConfig) -> Jobs {
        let shared = Arc::new(Shared { helper: Helper::new(cfg.helper.clone()), cfg, jobs: Mutex::new(HashMap::new()), done: Condvar::new(), next: AtomicU64::new(1) });
        let (tx, rx) = channel::<(JobId, JobSpec)>();
        let s = shared.clone();
        std::thread::Builder::new()
            .name("razor-enhance-jobs".into())
            .spawn(move || {
                for (id, spec) in rx {
                    s.run(id, spec);
                }
            })
            .expect("spawn job worker");
        Jobs { shared, tx: Mutex::new(tx) }
    }

    pub fn helper(&self) -> &Helper {
        &self.shared.helper
    }

    pub fn submit(&self, spec: JobSpec) -> JobId {
        let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
        self.shared.lock().insert(
            id,
            Entry {
                progress: JobProgress { state: JobState::Queued, fraction: 0.0, stage: "queued".into() },
                result: None,
                cancel: Arc::new(AtomicBool::new(false)),
                child: Arc::new(Mutex::new(None)),
            },
        );
        let _ = self.tx.lock().unwrap_or_else(|e| e.into_inner()).send((id, spec));
        id
    }

    pub fn progress(&self, id: JobId) -> Option<JobProgress> {
        self.shared.lock().get(&id).map(|e| e.progress.clone())
    }

    /// The outcome, once the job has finished (done, failed or cancelled).
    pub fn result(&self, id: JobId) -> Option<std::result::Result<JobOutput, String>> {
        self.shared.lock().get(&id).and_then(|e| e.result.clone())
    }

    /// Stop a queued or running job. Returns false if it already finished.
    pub fn cancel(&self, id: JobId) -> bool {
        let jobs = self.shared.lock();
        let Some(e) = jobs.get(&id) else { return false };
        if e.result.is_some() {
            return false;
        }
        e.cancel.store(true, Ordering::SeqCst);
        if let Some(c) = e.child.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = c.kill();
        }
        true
    }

    /// Block until the job finishes or `timeout` passes.
    pub fn wait(&self, id: JobId, timeout: Duration) -> Option<std::result::Result<JobOutput, String>> {
        let deadline = Instant::now() + timeout;
        let mut jobs = self.shared.lock();
        loop {
            match jobs.get(&id) {
                None => return None,
                Some(e) if e.result.is_some() => return e.result.clone(),
                _ => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            jobs = self.shared.done.wait_timeout(jobs, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Forget finished jobs.
    pub fn clear_finished(&self) {
        self.shared.lock().retain(|_, e| e.result.is_none());
    }
}

/// Per-job handle the steps report through.
struct Ctx<'a> {
    shared: &'a Shared,
    id: JobId,
    cancel: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Ctx<'_> {
    fn progress(&self, fraction: f64, stage: &str) {
        if let Some(e) = self.shared.lock().get_mut(&self.id) {
            e.progress = JobProgress { state: JobState::Running, fraction: fraction.clamp(0.0, 1.0) as f32, stage: stage.to_string() };
        }
    }
    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::SeqCst) { Err(Error::Cancelled) } else { Ok(()) }
    }
}

/// Splits sorted blocks into runs of consecutive blocks, each at most `max` blocks long.
pub fn spans(blocks: &[i64], max: usize) -> Vec<Vec<i64>> {
    let mut out: Vec<Vec<i64>> = Vec::new();
    for &b in blocks {
        match out.last_mut() {
            Some(run) if *run.last().unwrap() + 1 == b && run.len() < max.max(1) => run.push(b),
            _ => out.push(vec![b]),
        }
    }
    out
}

static RUN: AtomicU64 = AtomicU64::new(0);

/// How a signal death looks in `remote_run`'s error (the remote shell reports 128 + signal):
/// SIGILL, SIGBUS, SIGSEGV and SIGKILL.
const SIGNAL_EXIT: [&str; 4] = ["exit code: 132)", "exit code: 135)", "exit code: 139)", "exit code: 137)"];

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<JobId, Entry>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn run(&self, id: JobId, spec: JobSpec) {
        let (cancel, child) = match self.lock().get(&id) {
            Some(e) => (e.cancel.clone(), e.child.clone()),
            None => return,
        };
        let ctx = Ctx { shared: self, id, cancel, child };
        let started = Instant::now();
        let r = if ctx.check().is_err() {
            Err(Error::Cancelled)
        } else {
            ctx.progress(0.0, "starting");
            match &spec.kind {
                JobKind::Render(recipe) => self.render(&ctx, &spec, recipe),
                JobKind::Tag(backend) => {
                    let item = TagItem { media: spec.media, source: spec.source.clone(), stream: spec.stream, frames: spec.key.frames };
                    self.tag(&ctx, &[item], *backend, &spec.cache_dir).map(|(mut r, stats)| {
                        let t = r.remove(0);
                        JobOutput::Tagged { tags: t.tags, role: t.role, path: t.path, stats }
                    })
                }
                JobKind::TagMany(backend) => self.tag(&ctx, &spec.batch, *backend, &spec.cache_dir).map(|(results, stats)| JobOutput::TaggedMany { results, stats }),
            }
        };
        let r = r.map(|mut o| {
            match &mut o {
                JobOutput::Rendered { stats, .. } | JobOutput::Tagged { stats, .. } | JobOutput::TaggedMany { stats, .. } => {
                    stats.wall_seconds = started.elapsed().as_secs_f64()
                }
            }
            o
        });
        let mut jobs = self.lock();
        if let Some(e) = jobs.get_mut(&id) {
            let (state, stage) = match &r {
                Ok(_) => (JobState::Done, "done".to_string()),
                Err(Error::Cancelled) => (JobState::Cancelled, "cancelled".to_string()),
                Err(err) => (JobState::Failed(err.to_string()), err.to_string()),
            };
            let fraction = if r.is_ok() { 1.0 } else { e.progress.fraction };
            e.progress = JobProgress { state, fraction, stage };
            e.result = Some(r.map_err(|e| e.to_string()));
        }
        drop(jobs);
        self.done.notify_all();
    }

    /// Runs `razor_enhance.py <args>` in remote dir `dir` under the helper lock, reporting
    /// progress through `on_progress`, and returns its RESULT json. A run killed by a signal
    /// (SIGILL from torch's MKL on the helper's CPU, an OOM kill) is retried up to twice; a
    /// clean error exit is not.
    fn remote_run(&self, ctx: &Ctx, dir: &str, args: &str, mut on_progress: impl FnMut(f64, &str)) -> Result<serde_json::Value> {
        let mut tries = 0;
        loop {
            match self.remote_run_once(ctx, dir, args, &mut on_progress) {
                Err(Error::Helper(msg)) if tries < 2 && SIGNAL_EXIT.iter().any(|c| msg.contains(c)) => {
                    tries += 1;
                    on_progress(0.0, &format!("helper process crashed, retrying ({tries} of 2)"));
                }
                r => return r,
            }
        }
    }

    fn remote_run_once(&self, ctx: &Ctx, dir: &str, args: &str, on_progress: &mut impl FnMut(f64, &str)) -> Result<serde_json::Value> {
        let c = &self.cfg.helper;
        // sshd gives each session its own process group, so `kill -- -<pid>` reaches flock,
        // python and deep-filter together.
        let script = format!(
            "cd {dir} && echo $$ > pid && exec flock \"$HOME/{lock}\" \"$HOME/{py}\" \"$HOME/{root}/razor_enhance.py\" {args}",
            dir = sq(dir),
            lock = c.lock,
            py = c.python,
            root = c.root,
        );
        on_progress(0.0, "waiting for the helper");
        let mut child = self.helper.spawn(&script)?;
        let stdout = child.stdout.take().expect("stdout");
        let err = Helper::drain_stderr(&mut child);
        *ctx.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        let mut result = None;
        let mut tail: Vec<String> = Vec::new();
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            tail.push(line.clone());
            if tail.len() > 4 {
                tail.remove(0);
            }
            if let Some(p) = line.strip_prefix("PROGRESS ") {
                let mut it = p.splitn(2, ' ');
                let f: f64 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
                on_progress(f, it.next().unwrap_or("").trim());
            } else if let Some(j) = line.strip_prefix("RESULT ") {
                result = serde_json::from_str::<serde_json::Value>(j).ok();
            }
        }
        let child = ctx.child.lock().unwrap_or_else(|e| e.into_inner()).take();
        let status = child.map(|mut c| c.wait()).transpose()?;
        let stderr = err.join().unwrap_or_default();
        if ctx.check().is_err() {
            let _ = self.helper.exec(&format!("kill -TERM -- -$(cat {d}/pid) 2>/dev/null; true", d = sq(dir)));
            return Err(Error::Cancelled);
        }
        match (status, result) {
            (Some(s), Some(r)) if s.success() => Ok(r),
            (status, _) => Err(Error::Helper(format!(
                "helper run failed ({}): {} | stdout: {}",
                status.map(|s| s.to_string()).unwrap_or_else(|| "killed".into()),
                stderr.trim().lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | "),
                tail.join(" | ")
            ))),
        }
    }

    fn render(&self, ctx: &Ctx, spec: &JobSpec, recipe: &Recipe) -> Result<JobOutput> {
        ctx.progress(0.0, "connecting to the helper");
        self.helper.ensure_ready()?;
        let key = &spec.key;
        let max_secs = match recipe.kind {
            AiKind::Enhance => self.cfg.max_span_enhance,
            AiKind::Isolate => self.cfg.max_span_isolate,
        };
        let max_blocks = (max_secs / crate::cache::BLOCK_SECONDS).max(1) as usize;
        let pieces = spans(&spec.blocks, max_blocks);
        let piece_frames = |p: &Vec<i64>| key.block_frames(*p.last().unwrap()).1 - key.block_frames(p[0]).0;
        let total: i64 = pieces.iter().map(piece_frames).sum::<i64>().max(1);
        let ctx_frames = (self.cfg.context * CACHE_RATE as f64) as i64;
        let mut done = 0i64;
        let mut stats = RunStats::default();
        let mut files = Vec::new();
        let (cmd, extra) = recipe.helper_command();
        for (k, piece) in pieces.iter().enumerate() {
            ctx.check()?;
            let (s, e) = (key.block_frames(piece[0]).0, key.block_frames(*piece.last().unwrap()).1);
            let pre = ctx_frames.min(s);
            let post = ctx_frames.min(key.frames - e).max(0);
            let a = s - pre;
            let len = e + post - a;
            let weight = (e - s) as f64 / total as f64;
            let base = done as f64 / total as f64;
            let at = |f: f64| base + weight * f;
            let run = format!("{}-{}-{}-{}", std::process::id(), ctx.id, k, RUN.fetch_add(1, Ordering::Relaxed));
            let local = self.cfg.work_dir.join(&run);
            let remote = self.helper.path(&format!("jobs/{run}"));
            let r = (|| -> Result<()> {
                ctx.progress(at(0.0), "extracting audio");
                let input = local.join("in.wav");
                extract::extract(&self.cfg.ffmpeg, &spec.source, spec.stream, a, len, key.channels, &input)?;
                ctx.check()?;
                ctx.progress(at(0.03), "uploading");
                self.helper.upload(&input, &format!("{remote}/in.wav"))?;
                ctx.check()?;
                let out_arg = if recipe.kind == AiKind::Enhance { "out.wav" } else { "out" };
                let args = format!("{cmd} in.wav {out_arg} {}", extra.join(" "));
                let res = self.remote_run(ctx, &remote, &args, |f, m| {
                    let stage = if m.is_empty() { "processing".to_string() } else { m.to_string() };
                    ctx.progress(at(0.06 + 0.88 * f), &stage);
                })?;
                stats.audio_seconds += len as f64 / CACHE_RATE as f64;
                stats.helper_seconds += res.get("seconds").and_then(|v| v.as_f64()).unwrap_or(0.0);
                stats.peak_rss_mb = stats.peak_rss_mb.max(res.get("peak_rss_mb").and_then(|v| v.as_f64()).unwrap_or(0.0));
                ctx.progress(at(0.95), "downloading");
                for stem in key.kind.stems() {
                    let (rpath, lpath) = match stem {
                        None => (format!("{remote}/out.wav"), local.join("out.wav")),
                        Some(s) => (format!("{remote}/out/{}.wav", s.id()), local.join(format!("{}.wav", s.id()))),
                    };
                    self.helper.download(&rpath, &lpath)?;
                    let audio = Audio::read(&lpath)?;
                    if audio.rate != CACHE_RATE || audio.channels != key.channels {
                        return Err(Error::Helper(format!("helper returned {} Hz {} ch, wanted {} Hz {} ch", audio.rate, audio.channels, CACHE_RATE, key.channels)));
                    }
                    for &b in piece {
                        let (bs, be) = key.block_frames(b);
                        let block = audio.slice_frames((bs - a) as usize, (be - a) as usize);
                        let path = key.path(&spec.cache_dir, b, *stem);
                        block.write(&path)?;
                        files.push(path);
                    }
                }
                Ok(())
            })();
            let _ = self.helper.exec(&format!("rm -rf {}", sq(&remote)));
            let _ = std::fs::remove_dir_all(&local);
            r?;
            done += e - s;
        }
        Ok(JobOutput::Rendered { key: key.clone(), blocks: spec.blocks.clone(), files, stats })
    }

    /// Tags every item in one helper run (one lock, one model load). Long media go in pieces of
    /// `max_span_tag` seconds and come back merged.
    fn tag(&self, ctx: &Ctx, items: &[TagItem], backend: TagBackend, cache_dir: &Path) -> Result<(Vec<TagResult>, RunStats)> {
        let use_helper = match backend {
            TagBackend::Heuristic => false,
            TagBackend::Helper => {
                ctx.progress(0.0, "connecting to the helper");
                self.helper.ensure_ready()?;
                true
            }
            TagBackend::Auto => {
                ctx.progress(0.0, "connecting to the helper");
                self.helper.ensure_ready().is_ok()
            }
        };
        let piece = (self.cfg.max_span_tag * CACHE_RATE as i64).max(CACHE_RATE as i64);
        // (item, start frame, frames)
        let mut pieces: Vec<(usize, i64, i64)> = Vec::new();
        for (i, it) in items.iter().enumerate() {
            let mut s = 0;
            while s < it.frames {
                let len = piece.min(it.frames - s);
                pieces.push((i, s, len));
                s += len;
            }
        }
        let total: i64 = pieces.iter().map(|p| p.2).sum::<i64>().max(1);
        let mut stats = RunStats::default();
        let run = format!("{}-{}-tag-{}", std::process::id(), ctx.id, RUN.fetch_add(1, Ordering::Relaxed));
        let local = self.cfg.work_dir.join(&run);
        let remote = self.helper.path(&format!("jobs/{run}"));
        // The heuristic runs on every piece either way (a few ms per second of audio): on its own
        // when the helper is out, or as the fallback inside CNN14's unsure windows.
        let mut heur: Vec<ClipTags> = Vec::new();
        let r = (|| -> Result<Vec<ClipTags>> {
            let mut out = Vec::new();
            let mut done = 0i64;
            for (k, &(i, s, len)) in pieces.iter().enumerate() {
                ctx.check()?;
                let at = |f: f64| (done as f64 + f * len as f64) / total as f64;
                ctx.progress(if use_helper { 0.3 * at(0.0) } else { at(0.0) }, "extracting audio");
                let input = local.join(format!("in_{k}.wav"));
                let audio = extract::extract(&self.cfg.ffmpeg, &items[i].source, items[i].stream, s, len, 1, &input)?;
                stats.audio_seconds += len as f64 / CACHE_RATE as f64;
                let t0 = Instant::now();
                let h = heuristic::tag(&audio);
                if use_helper {
                    heur.push(h);
                    ctx.progress(0.3 * at(0.5), "uploading");
                    self.helper.upload(&input, &format!("{remote}/in_{k}.wav"))?;
                } else {
                    ctx.progress(at(0.5), "tagging (heuristic)");
                    out.push(h);
                    stats.helper_seconds += t0.elapsed().as_secs_f64();
                }
                let _ = std::fs::remove_file(&input);
                done += len;
            }
            if !use_helper {
                return Ok(out);
            }
            let args: Vec<String> = (0..pieces.len()).map(|k| format!("in_{k}.wav out_{k}.json")).collect();
            let res = self.remote_run(ctx, &remote, &format!("tag {}", args.join(" ")), |f, m| ctx.progress(0.3 + 0.65 * f, if m.is_empty() { "tagging" } else { m }))?;
            stats.helper_seconds += res.get("seconds").and_then(|v| v.as_f64()).unwrap_or(0.0);
            stats.peak_rss_mb = stats.peak_rss_mb.max(res.get("peak_rss_mb").and_then(|v| v.as_f64()).unwrap_or(0.0));
            ctx.progress(0.95, "downloading");
            for k in 0..pieces.len() {
                let json = local.join(format!("out_{k}.json"));
                self.helper.download(&format!("{remote}/out_{k}.json"), &json)?;
                out.push(ClipTags::load(&json)?.with_heuristic(&heur[k]));
            }
            Ok(out)
        })();
        if use_helper {
            let _ = self.helper.exec(&format!("rm -rf {}", sq(&remote)));
        }
        let _ = std::fs::remove_dir_all(&local);
        let per_piece = r?;
        let model = if use_helper { "panns_cnn14" } else { "heuristic" };
        let mut results = Vec::new();
        for (i, it) in items.iter().enumerate() {
            let mut tags = ClipTags { model: model.into(), duration: it.frames as f64 / CACHE_RATE as f64, window: 2.0, hop: 1.0, windows: Vec::new() };
            for (&(pi, s, _), t) in pieces.iter().zip(&per_piece) {
                if pi == i {
                    tags.window = t.window;
                    tags.hop = t.hop;
                    tags.windows.extend(t.clone().offset(s as f64 / CACHE_RATE as f64).windows);
                }
            }
            let path = CacheKey::tags_path(cache_dir, it.media, it.stream, model);
            tags.save(&path)?;
            let role = tags.dominant();
            results.push(TagResult { media: it.media, stream: it.stream, tags, role, path });
        }
        Ok((results, stats))
    }
}
