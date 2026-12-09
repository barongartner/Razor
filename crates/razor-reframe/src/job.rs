//! Detection jobs on the render helper: submit, watch progress, get the result.
//!
//! A job sends the scripts in `helper/reframe` (only when they changed), uploads the media file
//! (only when the helper doesn't already have that exact file), runs `run.sh` under the helper
//! lock and copies the JSON back into `<cache>/reframe/<key>.json`. A finished detection is
//! reused for any later request with the same file and settings, without touching the helper.
//!
//! Detection doesn't depend on the aspect or camera mode, so `ReframeJob` (detect, then solve
//! for an aspect) is quick to redo with other settings once its detection is cached.

use crate::analysis::SubjectAnalysis;
use crate::path::{CameraPath, fill_crop, solve};
use crate::track::{TrackInfo, build_tracks, summarize};
use crate::{Aspect, ReframeOptions};
use razor_core::{AnalysisEntry, AnalysisKind, JobStatus, MediaId, Project, SequenceSettings, Time, TimeRange};
use serde::Serialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub const DETECT_PY: &str = include_str!("../../../helper/reframe/detect.py");
pub const RUN_SH: &str = include_str!("../../../helper/reframe/run.sh");
pub const SETUP_SH: &str = include_str!("../../../helper/reframe/setup.sh");
/// Remote home-relative folder the scripts, uploaded media and results live in.
pub const REMOTE_DIR: &str = "razor/reframe";

/// FNV-1a: a stable hash for cache keys (std's hasher may change between Rust versions).
pub fn fnv64(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for p in parts {
        for &b in *p {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn scripts_hash() -> String {
    format!("{:016x}", fnv64(&[DETECT_PY.as_bytes(), RUN_SH.as_bytes(), SETUP_SH.as_bytes()]))
}

/// How to reach the helper.
#[derive(Clone, Debug, PartialEq)]
pub struct HelperConfig {
    pub host: String,
    pub user: String,
    /// Private key for the helper.
    pub key: PathBuf,
    /// OpenSSH client. Must be new enough for the helper's post-quantum key exchange (Git for
    /// Windows' ssh is; Windows' own OpenSSH 8.1 isn't).
    pub ssh: PathBuf,
    /// `KexAlgorithms` to offer, matching the helper's pinned list.
    pub kex: Option<String>,
}

impl Default for HelperConfig {
    fn default() -> Self {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        let ssh = std::env::var_os("RAZOR_SSH").map(PathBuf::from).unwrap_or_else(|| {
            let git = PathBuf::from(r"C:\Program Files\Git\usr\bin\ssh.exe");
            if git.exists() { git } else { PathBuf::from("ssh") }
        });
        HelperConfig {
            host: std::env::var("RAZOR_HELPER_HOST").unwrap_or_else(|_| "10.0.0.9".into()),
            user: "baron".into(),
            key: std::env::var_os("RAZOR_HELPER_KEY").map(PathBuf::from).unwrap_or_else(|| home.join(".ssh").join("render_helper")),
            ssh,
            kex: Some("mlkem768x25519-sha256,sntrup761x25519-sha512".into()),
        }
    }
}

impl HelperConfig {
    /// `ssh ... <remote command>`, no window on Windows.
    pub fn remote(&self, cmd: &str) -> Command {
        let mut c = Command::new(&self.ssh);
        c.arg("-i").arg(&self.key);
        for o in ["BatchMode=yes", "ConnectTimeout=10", "ServerAliveInterval=15", "ServerAliveCountMax=4", "StrictHostKeyChecking=accept-new"] {
            c.arg("-o").arg(o);
        }
        if let Some(k) = &self.kex {
            c.arg("-o").arg(format!("KexAlgorithms={k}"));
        }
        c.arg(format!("{}@{}", self.user, self.host)).arg(cmd);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        c
    }

    /// Run a remote command and return its stdout.
    pub fn output(&self, cmd: &str, stdin: Option<&[u8]>) -> Result<String, String> {
        let mut c = self.remote(cmd);
        c.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| format!("can't start ssh ({}): {e}", self.ssh.display()))?;
        if let (Some(data), Some(mut si)) = (stdin, child.stdin.take()) {
            si.write_all(data).map_err(|e| format!("ssh write: {e}"))?;
        }
        let out = child.wait_with_output().map_err(|e| format!("ssh: {e}"))?;
        if !out.status.success() {
            return Err(format!("helper command failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// What to analyse.
#[derive(Clone, Debug, PartialEq)]
pub struct DetectRequest {
    pub media: PathBuf,
    /// Source range; None analyses the whole file.
    pub range: Option<TimeRange>,
    /// Detector samples per second.
    pub sample_fps: f64,
    /// Long side of the frames the detector sees.
    pub size: u32,
    /// Also look for scene cuts.
    pub cuts: bool,
}

impl DetectRequest {
    pub fn new(media: impl Into<PathBuf>) -> DetectRequest {
        DetectRequest { media: media.into(), range: None, sample_fps: 5.0, size: 640, cuts: true }
    }
    pub fn range(mut self, r: TimeRange) -> Self {
        self.range = Some(r);
        self
    }

    fn file_id(&self) -> Result<(u64, u64), String> {
        let md = std::fs::metadata(&self.media).map_err(|e| format!("{}: {e}", self.media.display()))?;
        let mtime = md.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        Ok((md.len(), mtime))
    }

    /// Name of the uploaded copy on the helper: same file, same name.
    fn remote_name(&self) -> Result<String, String> {
        let (len, mtime) = self.file_id()?;
        let p = self.media.to_string_lossy();
        let ext: String = self
            .media
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(5)
            .collect();
        let h = fnv64(&[p.as_bytes(), &len.to_le_bytes(), &mtime.to_le_bytes()]);
        Ok(format!("{h:016x}.{}", if ext.is_empty() { "bin" } else { &ext }))
    }

    /// Cache key of the result: the file, the range, the settings and the detector scripts.
    pub fn key(&self) -> Result<String, String> {
        let (len, mtime) = self.file_id()?;
        let p = self.media.to_string_lossy();
        let (a, b) = self.range.map(|r| (r.start.0, r.end.0)).unwrap_or((0, 0));
        let h = fnv64(&[
            p.as_bytes(),
            &len.to_le_bytes(),
            &mtime.to_le_bytes(),
            &a.to_le_bytes(),
            &b.to_le_bytes(),
            &self.sample_fps.to_bits().to_le_bytes(),
            &self.size.to_le_bytes(),
            &[self.cuts as u8],
            scripts_hash().as_bytes(),
        ]);
        Ok(format!("{h:016x}"))
    }

    /// Where the result is (or will be) cached under `cache_dir`.
    pub fn cache_path(&self, cache_dir: &Path) -> Result<PathBuf, String> {
        Ok(cache_dir.join("reframe").join(format!("{}.json", self.key()?)))
    }

    /// The cached result, if this exact detection already ran.
    pub fn cached(&self, cache_dir: &Path) -> Option<SubjectAnalysis> {
        SubjectAnalysis::load(&self.cache_path(cache_dir).ok()?).ok()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobPhase {
    Queued,
    Uploading,
    /// Another job holds the helper.
    Waiting,
    Detecting,
    Fetching,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct JobProgress {
    pub phase: JobPhase,
    /// 0..1 over the whole job.
    pub fraction: f64,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct DetectOutput {
    pub analysis: SubjectAnalysis,
    /// The cached JSON on this PC (record it with `record_analysis`).
    pub path: PathBuf,
    /// True when nothing ran on the helper.
    pub cached: bool,
}

struct Shared {
    progress: Mutex<JobProgress>,
    result: Mutex<Option<Result<DetectOutput, String>>>,
    cancel: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Shared {
    fn set(&self, phase: JobPhase, fraction: f64, message: impl Into<String>) {
        let mut p = self.progress.lock().unwrap();
        p.phase = phase;
        p.fraction = fraction.clamp(0.0, 1.0).max(p.fraction.min(0.999));
        p.message = message.into();
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    /// Run `c` as the job's current process (so cancel can kill it).
    fn spawn(&self, c: &mut Command) -> Result<(), String> {
        let child = c.spawn().map_err(|e| format!("can't start ssh: {e}"))?;
        *self.child.lock().unwrap() = Some(child);
        Ok(())
    }
    fn take_child(&self) -> Option<Child> {
        self.child.lock().unwrap().take()
    }
}

/// A subject detection running in the background.
pub struct DetectJob {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl DetectJob {
    /// Start a detection. Returns at once; a cached result finishes the job immediately.
    pub fn submit(cfg: HelperConfig, req: DetectRequest, cache_dir: impl Into<PathBuf>) -> DetectJob {
        let shared = Arc::new(Shared {
            progress: Mutex::new(JobProgress { phase: JobPhase::Queued, fraction: 0.0, message: "queued".into() }),
            result: Mutex::new(None),
            cancel: AtomicBool::new(false),
            child: Mutex::new(None),
        });
        let s = shared.clone();
        let cache_dir = cache_dir.into();
        let thread = std::thread::Builder::new()
            .name("reframe-detect".into())
            .spawn(move || {
                let r = run_detect(&cfg, &req, &cache_dir, &s);
                let phase = match &r {
                    Ok(_) => JobPhase::Done,
                    Err(_) if s.cancelled() => JobPhase::Cancelled,
                    Err(_) => JobPhase::Failed,
                };
                let msg = match &r {
                    Ok(o) if o.cached => "done (cached)".to_string(),
                    Ok(o) => format!(
                        "done: {} samples, {} cuts, detector {:.0} ms/frame",
                        o.analysis.frames.len(),
                        o.analysis.cuts.len(),
                        o.analysis.stats.detect_ms_mean
                    ),
                    Err(e) => e.clone(),
                };
                {
                    let mut p = s.progress.lock().unwrap();
                    p.phase = phase;
                    p.message = msg;
                    if phase == JobPhase::Done {
                        p.fraction = 1.0;
                    }
                }
                *s.result.lock().unwrap() = Some(r);
            })
            .expect("spawn reframe thread");
        DetectJob { shared, thread: Some(thread) }
    }

    pub fn progress(&self) -> JobProgress {
        self.shared.progress.lock().unwrap().clone()
    }
    pub fn finished(&self) -> bool {
        self.shared.result.lock().unwrap().is_some()
    }
    /// The result once finished.
    pub fn result(&self) -> Option<Result<DetectOutput, String>> {
        self.shared.result.lock().unwrap().clone()
    }
    /// Block until done.
    pub fn wait(mut self) -> Result<DetectOutput, String> {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.result().unwrap_or_else(|| Err("job thread died".into()))
    }
    /// Stop the job: kills the SSH session, which ends the remote detector.
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.shared.take_child() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn run_detect(cfg: &HelperConfig, req: &DetectRequest, cache_dir: &Path, s: &Shared) -> Result<DetectOutput, String> {
    let local = req.cache_path(cache_dir)?;
    if let Ok(a) = SubjectAnalysis::load(&local) {
        return Ok(DetectOutput { analysis: a, path: local, cached: true });
    }
    let key = req.key()?;
    let name = req.remote_name()?;
    let d = REMOTE_DIR;

    // Scripts, only when they changed.
    s.set(JobPhase::Uploading, 0.0, "checking the helper");
    let want = scripts_hash();
    let have = cfg.output(&format!("mkdir -p {d}/media {d}/cache {d}/models && cat {d}/.scripts 2>/dev/null || true"), None)?;
    if have.trim() != want {
        for (file, body) in [("detect.py", DETECT_PY), ("run.sh", RUN_SH), ("setup.sh", SETUP_SH)] {
            // A Windows checkout may have turned LF into CRLF, which bash on the helper chokes on.
            let body = body.replace("\r\n", "\n");
            cfg.output(&format!("cat > {d}/{file}.part && mv {d}/{file}.part {d}/{file}"), Some(body.as_bytes()))?;
        }
        cfg.output(&format!("echo {want} > {d}/.scripts"), None)?;
    }
    if s.cancelled() {
        return Err("cancelled".into());
    }

    // Media, only when the helper doesn't have this file yet.
    let size = std::fs::metadata(&req.media).map_err(|e| e.to_string())?.len();
    let remote_size: u64 = cfg.output(&format!("stat -c %s {d}/media/{name} 2>/dev/null || echo 0"), None)?.trim().parse().unwrap_or(0);
    let upload_share = if remote_size == size { 0.0 } else { 0.25 };
    if remote_size != size {
        upload(cfg, s, &req.media, &format!("{d}/media/{name}"), size)?;
    }

    // Detect.
    s.set(JobPhase::Detecting, upload_share, "starting the detector");
    let mut args = format!("--fps {} --size {}", req.sample_fps, req.size);
    if let Some(r) = req.range {
        args += &format!(" --start {:.6} --end {:.6}", r.start.secs().max(0.0), r.end.secs());
    }
    if !req.cuts {
        args += " --no-cuts";
    }
    let mut c = cfg.remote(&format!("cd {d} && bash run.sh media/{name} cache/{key}.json {args}"));
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    s.spawn(&mut c)?;
    let (stdout, stderr) = {
        let mut g = s.child.lock().unwrap();
        let ch = g.as_mut().unwrap();
        (ch.stdout.take().unwrap(), ch.stderr.take().unwrap())
    };
    let err_tail = Arc::new(Mutex::new(Vec::<String>::new()));
    let et = err_tail.clone();
    let err_thread = std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let mut v = et.lock().unwrap();
            v.push(line);
            if v.len() > 30 {
                v.remove(0);
            }
        }
    });
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if let Some(f) = line.strip_prefix("PROGRESS ") {
            let f: f64 = f.trim().parse().unwrap_or(0.0);
            let msg = s.progress.lock().unwrap().message.clone();
            s.set(JobPhase::Detecting, upload_share + (0.95 - upload_share) * f, msg);
        } else if let Some(m) = line.strip_prefix("STATUS ") {
            let frac = s.progress.lock().unwrap().fraction;
            let phase = if m.starts_with("waiting") { JobPhase::Waiting } else { JobPhase::Detecting };
            s.set(phase, frac, m);
        }
    }
    let status = s.take_child().map(|mut c| c.wait());
    let _ = err_thread.join();
    if s.cancelled() {
        let _ = cfg.output(&format!("pkill -f 'cache/{key}.json' || true"), None);
        return Err("cancelled".into());
    }
    match status {
        Some(Ok(st)) if st.success() => {}
        other => {
            let tail = err_tail.lock().unwrap().join("\n");
            return Err(format!("detector failed ({other:?}): {tail}"));
        }
    }

    // Fetch.
    s.set(JobPhase::Fetching, 0.96, "copying the result back");
    let json = cfg.output(&format!("cat {d}/cache/{key}.json"), None)?;
    let mut a = SubjectAnalysis::from_json(&json)?;
    a.media = req.media.to_string_lossy().into_owned();
    a.save(&local).map_err(|e| format!("{}: {e}", local.display()))?;
    Ok(DetectOutput { analysis: a, path: local, cached: false })
}

fn upload(cfg: &HelperConfig, s: &Shared, file: &Path, remote: &str, size: u64) -> Result<(), String> {
    let mut c = cfg.remote(&format!("cat > {remote}.part && mv {remote}.part {remote}"));
    c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
    s.spawn(&mut c)?;
    let mut stdin = s.child.lock().unwrap().as_mut().and_then(|c| c.stdin.take()).ok_or("ssh has no stdin")?;
    let mut f = std::fs::File::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut buf = vec![0u8; 1 << 20];
    let mut sent = 0u64;
    let t0 = std::time::Instant::now();
    loop {
        if s.cancelled() {
            return Err("cancelled".into());
        }
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        stdin.write_all(&buf[..n]).map_err(|e| format!("upload: {e}"))?;
        sent += n as u64;
        let mbps = sent as f64 / 1e6 / t0.elapsed().as_secs_f64().max(1e-3);
        s.set(JobPhase::Uploading, 0.25 * sent as f64 / size.max(1) as f64, format!("uploading {:.0}/{:.0} MB ({mbps:.0} MB/s)", sent as f64 / 1e6, size as f64 / 1e6));
    }
    drop(stdin);
    let out = s.take_child().ok_or("upload cancelled")?.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("upload failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

/// Point the project's media at a finished detection (the `Subject` analysis entry). This is
/// cache bookkeeping, like proxies: it belongs outside undo.
pub fn record_analysis(p: &mut Project, media: MediaId, path: &Path) -> bool {
    let Some(m) = p.media_mut(media) else { return false };
    m.analysis.insert(AnalysisKind::Subject, AnalysisEntry { path: path.to_string_lossy().into_owned(), status: JobStatus::Done, error: None });
    true
}

/// Detect, then solve the camera for an aspect: the job behind an "Auto Reframe" button.
pub struct ReframeJob {
    detect: DetectJob,
    aspect: Aspect,
    opts: ReframeOptions,
    range: Option<TimeRange>,
}

#[derive(Clone, Debug)]
pub struct ReframeOutput {
    pub detect: DetectOutput,
    /// Canvas for the aspect (keeps the source's short side).
    pub canvas: (u32, u32),
    /// The solved camera over the requested range, for a preview before applying.
    pub path: CameraPath,
    /// People worth picking by id (`SubjectPick::Track`).
    pub tracks: Vec<TrackInfo>,
}

impl ReframeJob {
    pub fn submit(cfg: HelperConfig, media: impl Into<PathBuf>, range: Option<TimeRange>, aspect: Aspect, opts: ReframeOptions, cache_dir: impl Into<PathBuf>) -> ReframeJob {
        let mut req = DetectRequest::new(media);
        req.range = range;
        ReframeJob { detect: DetectJob::submit(cfg, req, cache_dir), aspect, opts, range }
    }
    pub fn progress(&self) -> JobProgress {
        self.detect.progress()
    }
    pub fn finished(&self) -> bool {
        self.detect.finished()
    }
    pub fn cancel(&self) {
        self.detect.cancel()
    }
    pub fn result(&self) -> Option<Result<ReframeOutput, String>> {
        Some(self.detect.result()?.map(|d| self.finish(d)))
    }
    pub fn wait(self) -> Result<ReframeOutput, String> {
        let (aspect, opts, range) = (self.aspect, self.opts.clone(), self.range);
        let d = self.detect.wait()?;
        Ok(ReframeJob::finish_with(d, aspect, &opts, range))
    }
    fn finish(&self, d: DetectOutput) -> ReframeOutput {
        ReframeJob::finish_with(d, self.aspect, &self.opts, self.range)
    }
    fn finish_with(d: DetectOutput, aspect: Aspect, opts: &ReframeOptions, range: Option<TimeRange>) -> ReframeOutput {
        let a = &d.analysis;
        let src = SequenceSettings { width: a.width, height: a.height, ..Default::default() };
        let canvas = aspect.canvas(&src);
        let crop = fill_crop((a.width, a.height), canvas);
        let r = range.map(|r| (r.start.secs(), r.end.secs())).unwrap_or((a.start.secs(), a.end.secs()));
        let path = solve(a, opts, crop, r, a.fps.clamp(1.0, 30.0));
        let cuts: Vec<Time> = path.shots.iter().skip(1).map(|s| Time::from_secs(s.start)).collect();
        let tracks = summarize(&build_tracks(a, &cuts), 1.0);
        ReframeOutput { detect: d, canvas, path, tracks }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_stable_and_change_with_settings() {
        let dir = std::env::temp_dir().join(format!("razor-reframe-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("clip.MP4");
        std::fs::write(&f, b"not really a video").unwrap();
        let r = DetectRequest::new(&f);
        assert_eq!(r.key().unwrap(), r.key().unwrap());
        assert_ne!(r.key().unwrap(), r.clone().range(TimeRange::new(Time::ZERO, Time::from_secs(2.0))).key().unwrap());
        assert!(r.remote_name().unwrap().ends_with(".mp4"));
        // A cached result short-circuits the job without any SSH.
        let mut a = crate::analysis::testing::analysis(1920, 1080, vec![]);
        a.media = f.to_string_lossy().into_owned();
        a.save(&r.cache_path(&dir).unwrap()).unwrap();
        let cfg = HelperConfig { ssh: PathBuf::from("definitely-not-ssh"), ..Default::default() };
        let out = DetectJob::submit(cfg, r, &dir).wait().unwrap();
        assert!(out.cached);
        assert_eq!(out.analysis.width, 1920);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Runs a real detection on the helper. `RAZOR_REFRAME_TEST_MEDIA=<file> cargo test -p
    /// razor-reframe -- --ignored helper_detects`.
    #[test]
    #[ignore]
    fn helper_detects() {
        let media = std::env::var("RAZOR_REFRAME_TEST_MEDIA").expect("set RAZOR_REFRAME_TEST_MEDIA");
        let cache = std::env::var("RAZOR_REFRAME_TEST_CACHE").unwrap_or_else(|_| std::env::temp_dir().join("razor-reframe-test").to_string_lossy().into_owned());
        let job = ReframeJob::submit(
            HelperConfig::default(),
            &media,
            Some(TimeRange::new(Time::ZERO, Time::from_secs(6.0))),
            Aspect::VERTICAL,
            ReframeOptions::default(),
            &cache,
        );
        let mut last = String::new();
        while !job.finished() {
            let p = job.progress();
            let line = format!("{:?} {:.0}% {}", p.phase, p.fraction * 100.0, p.message);
            if line != last {
                eprintln!("{line}");
                last = line;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let out = job.wait().unwrap();
        eprintln!("{} frames, stats {:?}, shots {}", out.detect.analysis.frames.len(), out.detect.analysis.stats, out.path.shots.len());
        assert!(!out.detect.analysis.frames.is_empty());
    }
}
