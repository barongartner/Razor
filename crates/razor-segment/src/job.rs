//! Segment jobs: submit, progress, cancel, result.
//!
//! A job runs on a background thread:
//!
//! 1. Cache check: a finished matte with the same key is reused straight away.
//! 2. If the helper already has the raw matte for this model key (an earlier run with other
//!    refine settings), only the refine pass runs there. Otherwise the needed source range is
//!    cut here with an FFmpeg stream copy (no re-encode, timestamps kept) and sent over.
//! 3. The helper runs `segment.py` under `flock ~/razor-helper.lock`, so it queues behind any
//!    other heavy job; the job shows as Queued until it gets the lock.
//! 4. The refined frames come back as a tar stream into `<cache>\Mattes\<key>\`.

use crate::helper::{HelperConfig, no_window};
use crate::key::{MatteKeys, keys};
use crate::matte::MatteSet;
use razor_core::{EditError, ItemId, ItemKind, MatteKind, MattePrompt, MatteRefine, Project, Rate, SequenceId, Stream, Time, TimeRange};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Longest side of the frames the model sees and the matte is stored at.
pub const DEFAULT_MAX_SIZE: u32 = 1920;
/// Person mattes run this much video before the range first, so the recurrent model has
/// settled by the first frame that counts.
pub const PERSON_PREROLL_SECS: f64 = 1.0;
/// Object masks run SAM on every second frame and move the mask with optical flow in between:
/// half the time of SAM on every frame, same IoU on the test clip (0.99).
pub const DEFAULT_OBJECT_STRIDE: u32 = 2;

#[derive(Debug, thiserror::Error)]
pub enum SegmentError {
    #[error("{0}")]
    Invalid(String),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("ffmpeg: {0}")]
    Ffmpeg(String),
    #[error("helper: {0}")]
    Helper(String),
    #[error("cancelled")]
    Cancelled,
}

impl From<EditError> for SegmentError {
    fn from(e: EditError) -> Self {
        SegmentError::Invalid(e.to_string())
    }
}

/// Everything a job needs. Build one with [`SegmentRequest::new`] or [`SegmentRequest::for_item`].
#[derive(Clone, Debug, PartialEq)]
pub struct SegmentRequest {
    pub media_path: PathBuf,
    pub prompt: MattePrompt,
    pub refine: MatteRefine,
    /// The media's frame rate.
    pub rate: Rate,
    /// Degrees clockwise the stored picture turns to display upright (`VideoInfo::rotation`).
    pub rotation: i32,
    pub max_size: u32,
    /// Object masks: SAM on every n-th frame, optical flow between (1 = every frame).
    pub object_stride: u32,
}

impl SegmentRequest {
    /// Request for a prompt on media in the project (path, rate and rotation come from the bin).
    pub fn new(project: &Project, prompt: MattePrompt, refine: MatteRefine) -> Result<SegmentRequest, SegmentError> {
        let m = project.media(prompt.media).ok_or_else(|| SegmentError::Invalid(format!("media {} not in the project", prompt.media)))?;
        let v = m.info.video.as_ref().ok_or_else(|| SegmentError::Invalid(format!("{} has no picture", m.name)))?;
        if m.offline {
            return Err(SegmentError::Invalid(format!("{} is offline", m.name)));
        }
        let mut prompt = prompt;
        let end = prompt.source.end.min(m.info.duration);
        prompt.source = TimeRange::new(prompt.source.start.max(Time::ZERO), end);
        if !prompt.is_valid() {
            return Err(SegmentError::Invalid("needs a source range, and an include click or a box inside it for objects".into()));
        }
        Ok(SegmentRequest {
            media_path: PathBuf::from(&m.path),
            prompt,
            refine: refine.clamped(),
            rate: v.rate,
            rotation: v.rotation,
            max_size: DEFAULT_MAX_SIZE,
            object_stride: DEFAULT_OBJECT_STRIDE,
        })
    }

    /// Request covering exactly the source a timeline clip uses. For an object mask, pass the
    /// clicks and the item-local time they were made at.
    pub fn for_item(
        project: &Project,
        seq: SequenceId,
        item: ItemId,
        kind: MatteKind,
        clicks: Option<(Time, Vec<razor_core::MattePoint>, Option<[f64; 4]>)>,
        refine: MatteRefine,
    ) -> Result<SegmentRequest, SegmentError> {
        let s = project.seq(seq)?;
        let it = s.item(item).ok_or_else(|| SegmentError::Invalid(format!("no clip {item}")))?;
        let ItemKind::Media { media, stream: Stream::Video, .. } = &it.kind else {
            return Err(SegmentError::Invalid("AI masks need a video clip".into()));
        };
        let range = item_source_range(it).ok_or_else(|| SegmentError::Invalid("clip has no source".into()))?;
        let prompt = match (kind, clicks) {
            (MatteKind::Person, _) => MattePrompt::person(*media, range),
            (MatteKind::Object, Some((at, points, rect))) => {
                let frame = it.source_time(at).ok_or_else(|| SegmentError::Invalid("clip has no source".into()))?;
                MattePrompt::object(*media, range, frame.clamp(range.start, range.end - Time(1)), points, rect)
            }
            (MatteKind::Object, None) => return Err(SegmentError::Invalid("object masks need clicks or a box".into())),
        };
        SegmentRequest::new(project, prompt, refine)
    }

    /// Request for a file outside any project (tools, tests): rate and rotation from ffprobe.
    pub fn from_file(cfg: &HelperConfig, path: impl AsRef<Path>, prompt: MattePrompt, refine: MatteRefine) -> Result<SegmentRequest, SegmentError> {
        let path = path.as_ref();
        let (rate, rotation) = probe_video(cfg, path)?;
        if !prompt.is_valid() {
            return Err(SegmentError::Invalid("needs a source range, and an include click or a box inside it for objects".into()));
        }
        Ok(SegmentRequest { media_path: path.to_path_buf(), prompt, refine: refine.clamped(), rate, rotation, max_size: DEFAULT_MAX_SIZE, object_stride: DEFAULT_OBJECT_STRIDE })
    }

    pub fn keys(&self, file_size: u64) -> MatteKeys {
        keys(&self.media_path.to_string_lossy(), file_size, &self.prompt, &self.refine, self.rate, self.rotation, self.max_size, self.object_stride)
    }
}

/// Source range a clip shows (start to end of the media it reads, whatever the speed).
pub fn item_source_range(item: &razor_core::Item) -> Option<TimeRange> {
    let a = item.source_time(Time::ZERO)?;
    let b = item.source_time(item.duration)?;
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    Some(TimeRange::new(lo.max(Time::ZERO), hi.max(lo + Time(1))))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Preparing,
    /// Cutting the source range here and sending it to the helper.
    Uploading,
    /// Waiting for the helper's lock (another heavy job is running there).
    Queued,
    /// Object masks: decoding the range on the helper.
    Decoding,
    /// The model is running.
    Masking,
    Refining,
    /// Copying the finished matte back.
    Downloading,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub stage: Stage,
    /// 0..1 over the whole job.
    pub fraction: f32,
    pub frames_done: u32,
    pub frames_total: u32,
    /// Model seconds per frame on the helper, once it's known.
    pub sec_per_frame: Option<f32>,
    /// Seconds left for the current stage on the helper.
    pub eta_secs: Option<f32>,
    pub error: Option<String>,
}

impl Progress {
    fn new(stage: Stage) -> Progress {
        Progress { stage, fraction: 0.0, frames_done: 0, frames_total: 0, sec_per_frame: None, eta_secs: None, error: None }
    }
    pub fn finished(&self) -> bool {
        matches!(self.stage, Stage::Done | Stage::Failed | Stage::Cancelled)
    }
}

/// A finished matte.
#[derive(Clone, Debug)]
pub struct SegmentResult {
    pub dir: PathBuf,
    pub matte: MatteSet,
    pub keys: MatteKeys,
    /// True when it came straight from the local cache.
    pub cached: bool,
    pub seconds: f32,
    /// Seconds per step, in order (setup, cut, upload, helper, download), for tuning.
    pub timings: Vec<(String, f32)>,
}

impl SegmentResult {
    /// Folder path for `Project::add_matte_mask`.
    pub fn dir_string(&self) -> String {
        self.dir.to_string_lossy().into_owned()
    }
}

struct Shared {
    progress: Mutex<Progress>,
    cancel: AtomicBool,
}

/// Handle to a running job.
pub struct SegmentJob {
    shared: Arc<Shared>,
    handle: Option<JoinHandle<Result<SegmentResult, SegmentError>>>,
}

impl SegmentJob {
    pub fn progress(&self) -> Progress {
        self.shared.progress.lock().unwrap().clone()
    }
    /// Ask the job to stop. The helper stops at the next frame; nothing lands in the cache.
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
    }
    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().map(|h| h.is_finished()).unwrap_or(true)
    }
    /// Block until the job ends.
    pub fn wait(mut self) -> Result<SegmentResult, SegmentError> {
        self.handle.take().expect("waited once").join().unwrap_or_else(|_| Err(SegmentError::Helper("job thread panicked".into())))
    }
}

/// Start a job. Returns at once; poll `progress()` or `wait()`.
pub fn submit(config: &HelperConfig, request: SegmentRequest) -> SegmentJob {
    let shared = Arc::new(Shared { progress: Mutex::new(Progress::new(Stage::Preparing)), cancel: AtomicBool::new(false) });
    let s2 = shared.clone();
    let cfg = config.clone();
    let handle = std::thread::Builder::new()
        .name("razor-segment".into())
        .spawn(move || {
            let r = run(&cfg, &request, &s2);
            let mut p = s2.progress.lock().unwrap();
            match &r {
                Ok(_) => {
                    p.stage = Stage::Done;
                    p.fraction = 1.0;
                }
                Err(SegmentError::Cancelled) => p.stage = Stage::Cancelled,
                Err(e) => {
                    p.stage = Stage::Failed;
                    p.error = Some(e.to_string());
                }
            }
            r
        })
        .expect("spawn segment thread");
    SegmentJob { shared, handle: Some(handle) }
}

/// Run a job on this thread (tools, tests).
pub fn run_blocking(config: &HelperConfig, request: SegmentRequest) -> Result<SegmentResult, SegmentError> {
    submit(config, request).wait()
}

fn set(shared: &Shared, f: impl FnOnce(&mut Progress)) {
    f(&mut shared.progress.lock().unwrap());
}

fn check_cancel(shared: &Shared) -> Result<(), SegmentError> {
    if shared.cancel.load(Ordering::SeqCst) { Err(SegmentError::Cancelled) } else { Ok(()) }
}

/// What segment.py reads from job.json.
#[derive(Serialize)]
struct JobSpec<'a> {
    version: u32,
    key: &'a str,
    kind: MatteKind,
    media_path: String,
    input: &'a str,
    start: f64,
    end: f64,
    rate: [u32; 2],
    pts_offset: f64,
    rotation: i32,
    max_size: u32,
    preroll: f64,
    person: serde_json::Value,
    object: Option<ObjectSpec<'a>>,
}

#[derive(Serialize)]
struct ObjectSpec<'a> {
    frame: f64,
    points: &'a [razor_core::MattePoint],
    rect: Option<[f64; 4]>,
    stride: u32,
}

#[derive(Deserialize, Default)]
struct RemoteProgress {
    #[serde(default)]
    stage: String,
    #[serde(default)]
    done: u32,
    #[serde(default)]
    total: u32,
    #[serde(default)]
    pct: f32,
    #[serde(default)]
    sec_per_frame: Option<f32>,
    #[serde(default)]
    eta: Option<f32>,
    #[serde(default)]
    error: Option<String>,
}

fn run(cfg: &HelperConfig, req: &SegmentRequest, shared: &Shared) -> Result<SegmentResult, SegmentError> {
    let t0 = Instant::now();
    let size = std::fs::metadata(&req.media_path)
        .map_err(|e| SegmentError::Invalid(format!("can't read {}: {e}", req.media_path.display())))?
        .len();
    let k = req.keys(size);
    let dest = cfg.cache_dir.join(&k.full);
    if let Ok(m) = MatteSet::open_checked(&dest) {
        return Ok(SegmentResult { dir: dest, matte: m, keys: k, cached: true, seconds: t0.elapsed().as_secs_f32(), timings: Vec::new() });
    }
    let mut timings: Vec<(String, f32)> = Vec::new();
    let mut last = Instant::now();
    let mut mark = |label: &str| {
        timings.push((label.to_string(), last.elapsed().as_secs_f32()));
        last = Instant::now();
    };
    check_cancel(shared)?;
    // One run per helper job folder at a time, in this process and on the helper.
    let _guard = FolderGuard::acquire(&k.raw, shared)?;
    cfg.ensure_runtime().map_err(|e| SegmentError::Helper(format!("runtime setup: {e}")))?;
    let jdir = format!("jobs/razor-seg-{}", k.raw);
    let out = format!("out-{}", k.refine);
    wait_idle(cfg, &jdir, shared)?;
    let have_raw = cfg.run(&format!("test -f {jdir}/info.json && echo yes || echo no"))?.trim() == "yes";
    mark("setup");

    if !have_raw {
        set(shared, |p| p.stage = Stage::Uploading);
        let work = cfg.work_dir.join(&k.raw);
        std::fs::create_dir_all(&work)?;
        let offset = pts_offset(cfg, &req.media_path)?;
        let preroll = if req.prompt.kind == MatteKind::Person { PERSON_PREROLL_SECS } else { 0.0 };
        let cut = work.join("cut.mkv");
        cut_range(cfg, &req.media_path, &cut, req.prompt.source, offset, preroll)?;
        mark("cut");
        check_cancel(shared)?;
        let object = (req.prompt.kind == MatteKind::Object).then(|| ObjectSpec {
            frame: req.prompt.frame.secs(),
            points: &req.prompt.points,
            rect: req.prompt.rect,
            stride: req.object_stride.max(1),
        });
        let spec = JobSpec {
            version: 1,
            key: &k.raw,
            kind: req.prompt.kind,
            media_path: req.media_path.to_string_lossy().into_owned(),
            input: "cut.mkv",
            start: req.prompt.source.start.secs(),
            end: req.prompt.source.end.secs(),
            rate: [req.rate.num, req.rate.den],
            pts_offset: offset,
            rotation: req.rotation,
            max_size: req.max_size,
            preroll,
            person: serde_json::json!({}),
            object,
        };
        cfg.run(&format!(
            "find ~/jobs -maxdepth 1 -name 'razor-seg-*' -mtime +{} -exec rm -rf {{}} + ; mkdir -p {jdir} && rm -rf {jdir}/raw {jdir}/frames {jdir}/info.json",
            cfg.keep_days
        ))?;
        cfg.upload(&cut, &format!("{jdir}/cut.mkv"))?;
        cfg.upload_bytes(&serde_json::to_vec_pretty(&spec).expect("serializes"), &format!("{jdir}/job.json"))?;
        let _ = std::fs::remove_dir_all(&work);
        mark("upload");
    }
    check_cancel(shared)?;
    let rspec = serde_json::json!({ "key": k.full, "refine": req.refine });
    cfg.upload_bytes(&serde_json::to_vec_pretty(&rspec).expect("serializes"), &format!("{jdir}/{out}.json"))?;
    let job_sh = format!("exec flock ~/razor-helper.lock ~/{root}/venv/bin/python ~/{root}/segment.py run ~/{jdir} {out}\n", root = cfg.remote_root);
    cfg.upload_bytes(job_sh.as_bytes(), &format!("{jdir}/.job.sh"))?;
    cfg.run(&format!(
        "cd {jdir} && rm -f .exit cancel progress.json && {{ setsid nohup bash -c '. /opt/render-env.sh 2>/dev/null; nice -n 5 bash .job.sh; echo $? > .exit' > .log 2>&1 < /dev/null & echo $! > .pid; }}"
    ))?;
    set(shared, |p| {
        p.stage = Stage::Queued;
        p.fraction = 0.05;
    });
    mark("launch");

    let exit = poll(cfg, &jdir, shared)?;
    mark("helper");
    if exit != 0 {
        let tail = cfg.run(&format!("tail -n 15 {jdir}/.log")).unwrap_or_default();
        let err = cfg
            .run(&format!("cat {jdir}/progress.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<RemoteProgress>(&s).ok())
            .and_then(|p| p.error);
        return Err(SegmentError::Helper(err.unwrap_or_else(|| format!("exit {exit}: {}", tail.trim()))));
    }

    set(shared, |p| {
        p.stage = Stage::Downloading;
        p.fraction = 0.96;
    });
    let part = cfg.cache_dir.join(format!("{}.part", k.full));
    let _ = std::fs::remove_dir_all(&part);
    cfg.download_dir(&format!("{jdir}/{out}"), &part)?;
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&part, &dest)?;
    let matte = MatteSet::open_checked(&dest)?;
    mark("download");
    Ok(SegmentResult { dir: dest, matte, keys: k, cached: false, seconds: t0.elapsed().as_secs_f32(), timings })
}

/// Helper job folders in use by this process (model keys).
static ACTIVE: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct FolderGuard(String);

impl FolderGuard {
    fn acquire(key: &str, shared: &Shared) -> Result<FolderGuard, SegmentError> {
        loop {
            {
                let mut a = ACTIVE.lock().unwrap();
                if !a.iter().any(|k| k == key) {
                    a.push(key.to_string());
                    return Ok(FolderGuard(key.to_string()));
                }
            }
            set(shared, |p| p.stage = Stage::Queued);
            check_cancel(shared)?;
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

impl Drop for FolderGuard {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().retain(|k| *k != self.0);
    }
}

/// Wait for an earlier run in the same helper folder (another Razor, or one this process lost
/// track of) to end.
fn wait_idle(cfg: &HelperConfig, jdir: &str, shared: &Shared) -> Result<(), SegmentError> {
    loop {
        let busy = cfg.run(&format!("p=$(cat {jdir}/.pid 2>/dev/null) && kill -0 $p 2>/dev/null && echo busy || echo idle"))?;
        if busy.trim() != "busy" {
            return Ok(());
        }
        set(shared, |p| p.stage = Stage::Queued);
        check_cancel(shared)?;
        std::thread::sleep(Duration::from_secs_f32(cfg.poll_secs.max(0.5)));
    }
}

/// Follow the helper job until it exits. Returns its exit code.
fn poll(cfg: &HelperConfig, jdir: &str, shared: &Shared) -> Result<i32, SegmentError> {
    let mut failures = 0;
    let mut cancel_sent: Option<Instant> = None;
    loop {
        if shared.cancel.load(Ordering::SeqCst) {
            match cancel_sent {
                None => {
                    let _ = cfg.run(&format!("touch {jdir}/cancel"));
                    cancel_sent = Some(Instant::now());
                }
                Some(t) if t.elapsed() > Duration::from_secs(6) => {
                    // Still waiting on the lock or stuck: stop the whole process group.
                    let _ = cfg.run(&format!("p=$(cat {jdir}/.pid 2>/dev/null) && kill -TERM -- -$p 2>/dev/null; true"));
                    return Err(SegmentError::Cancelled);
                }
                _ => {}
            }
        }
        let q = format!(
            "cd {jdir} && (cat progress.json 2>/dev/null || echo '{{}}'); echo; (cat .exit 2>/dev/null || echo none); p=$(cat .pid 2>/dev/null); kill -0 $p 2>/dev/null && echo alive || echo dead"
        );
        match cfg.run(&q) {
            Ok(text) => {
                failures = 0;
                let lines: Vec<&str> = text.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
                let (json, exit, alive) = match lines.as_slice() {
                    [j, e, a] => (*j, *e, *a == "alive"),
                    [e, a] => ("{}", *e, *a == "alive"),
                    _ => ("{}", "none", true),
                };
                let rp: RemoteProgress = serde_json::from_str(json).unwrap_or_default();
                set(shared, |p| {
                    p.stage = match rp.stage.as_str() {
                        "" | "starting" => Stage::Queued,
                        "decode" => Stage::Decoding,
                        "model" => Stage::Masking,
                        "refine" | "done" => Stage::Refining,
                        _ => p.stage.clone(),
                    };
                    p.fraction = 0.05 + 0.9 * (rp.pct / 100.0).clamp(0.0, 1.0);
                    p.frames_done = rp.done;
                    p.frames_total = rp.total;
                    if rp.sec_per_frame.is_some() {
                        p.sec_per_frame = rp.sec_per_frame;
                    }
                    p.eta_secs = rp.eta;
                });
                if let Ok(code) = exit.parse::<i32>() {
                    if code == 130 || cancel_sent.is_some() {
                        return Err(SegmentError::Cancelled);
                    }
                    return Ok(code);
                }
                if !alive {
                    // Give the exit file a moment: the wrapper writes it right after python ends.
                    std::thread::sleep(Duration::from_millis(500));
                    let e = cfg.run(&format!("cat {jdir}/.exit 2>/dev/null || echo none")).unwrap_or_default();
                    if let Ok(code) = e.trim().parse::<i32>() {
                        if cancel_sent.is_some() {
                            return Err(SegmentError::Cancelled);
                        }
                        return Ok(code);
                    }
                    return Err(SegmentError::Helper(rp.error.unwrap_or_else(|| "the helper job died without an exit code".into())));
                }
            }
            Err(e) => {
                failures += 1;
                if failures > 20 {
                    return Err(SegmentError::Helper(format!("lost the helper: {e}")));
                }
            }
        }
        std::thread::sleep(Duration::from_secs_f32(cfg.poll_secs.max(0.3)));
    }
}

/// Frame rate and clockwise display rotation of a file's first video stream.
pub fn probe_video(cfg: &HelperConfig, media: &Path) -> Result<(Rate, i32), SegmentError> {
    let mut c = Command::new(&cfg.ffprobe);
    c.args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=r_frame_rate,avg_frame_rate:stream_side_data=rotation", "-of", "json"]).arg(media);
    no_window(&mut c);
    let out = c.stdin(std::process::Stdio::null()).output().map_err(|e| SegmentError::Ffmpeg(format!("ffprobe: {e}")))?;
    if !out.status.success() {
        return Err(SegmentError::Ffmpeg(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| SegmentError::Ffmpeg(e.to_string()))?;
    let s = &v["streams"][0];
    let frac = |x: &serde_json::Value| -> Option<f64> {
        let (a, b) = x.as_str()?.split_once('/')?;
        let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
        (a > 0.0 && b > 0.0).then_some(a / b)
    };
    let fps = frac(&s["avg_frame_rate"]).or_else(|| frac(&s["r_frame_rate"])).ok_or_else(|| SegmentError::Ffmpeg("no frame rate".into()))?;
    // ffprobe's display-matrix rotation is counterclockwise; Razor stores clockwise.
    let ccw = s["side_data_list"].as_array().and_then(|l| l.iter().find_map(|d| d["rotation"].as_f64())).unwrap_or(0.0);
    Ok((Rate::from_f64(fps), (-(ccw.round() as i32)).rem_euclid(360)))
}

/// Seconds to subtract from a cut packet's pts to get source time (video stream start minus
/// container start; ffmpeg's `-start_at_zero` already removed the container start).
fn pts_offset(cfg: &HelperConfig, media: &Path) -> Result<f64, SegmentError> {
    let mut c = Command::new(&cfg.ffprobe);
    c.args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=start_time:format=start_time", "-of", "json"]).arg(media);
    no_window(&mut c);
    let out = c.stdin(std::process::Stdio::null()).output().map_err(|e| SegmentError::Ffmpeg(format!("ffprobe: {e}")))?;
    if !out.status.success() {
        return Err(SegmentError::Ffmpeg(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| SegmentError::Ffmpeg(e.to_string()))?;
    let num = |x: &serde_json::Value| x.as_str().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
    let vs = num(&v["streams"][0]["start_time"]);
    let fs = num(&v["format"]["start_time"]);
    Ok((vs - fs).max(0.0))
}

/// Cut the source range (plus pre-roll) with a stream copy. Keeps the original timestamps
/// (`-copyts -start_at_zero`) so the helper picks exact frames by pts; the copy starts at the
/// keyframe before the range, which the helper decodes through and drops.
fn cut_range(cfg: &HelperConfig, media: &Path, out: &Path, range: TimeRange, offset: f64, preroll: f64) -> Result<(), SegmentError> {
    let from = (range.start.secs() + offset - preroll).max(0.0);
    let to = range.end.secs() + offset + 0.5;
    let mut c = Command::new(&cfg.ffmpeg);
    c.args(["-v", "error", "-y", "-ss"])
        .arg(format!("{from:.6}"))
        .arg("-to")
        .arg(format!("{to:.6}"))
        .arg("-i")
        .arg(media)
        .args(["-map", "0:v:0", "-c", "copy", "-copyts", "-start_at_zero", "-f", "matroska"])
        .arg(out);
    no_window(&mut c);
    let o = c.stdin(std::process::Stdio::null()).output().map_err(|e| SegmentError::Ffmpeg(format!("ffmpeg: {e}")))?;
    if !o.status.success() {
        return Err(SegmentError::Ffmpeg(String::from_utf8_lossy(&o.stderr).trim().to_string()));
    }
    let len = std::fs::metadata(out)?.len();
    if len < 1024 {
        return Err(SegmentError::Ffmpeg(format!("cut came out empty ({len} bytes)")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::*;

    #[test]
    fn source_range_follows_speed() {
        let mut it = Item {
            id: ItemId(1),
            name: "c".into(),
            start: Time::from_secs(10.0),
            duration: Time::from_secs(4.0),
            kind: ItemKind::Media { media: MediaId(1), source_in: Time::from_secs(2.0), speed: Speed::default(), stream: Stream::Video },
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        };
        assert_eq!(item_source_range(&it), Some(TimeRange::new(Time::from_secs(2.0), Time::from_secs(6.0))));
        if let ItemKind::Media { speed, .. } = &mut it.kind {
            speed.rate = 2.0;
            speed.reverse = true;
        }
        assert_eq!(item_source_range(&it), Some(TimeRange::new(Time::from_secs(2.0), Time::from_secs(10.0))));
    }

    #[test]
    fn remote_progress_parses() {
        let p: RemoteProgress = serde_json::from_str(r#"{"stage": "model", "done": 12, "total": 300, "pct": 4.1, "sec_per_frame": 0.25, "eta": 72.0, "elapsed": 3.0}"#).unwrap();
        assert_eq!((p.stage.as_str(), p.done, p.total), ("model", 12, 300));
        let empty: RemoteProgress = serde_json::from_str("{}").unwrap();
        assert!(empty.stage.is_empty());
    }
}
