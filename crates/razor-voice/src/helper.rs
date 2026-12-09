//! Running speech jobs on the render helper (the laundry-room OptiPlex at 10.0.0.9) over SSH.
//!
//! Same conventions as `F:\Space\Render Helper\helper.sh` and razor-analysis: Git for Windows'
//! OpenSSH (the helper only accepts the post-quantum key exchanges, which Windows' own OpenSSH
//! 9.5 can't do), the `render_helper` key, batch mode, files moved as byte streams through
//! `cat`. Every heavy step holds `~/razor-helper.lock`, which export, analysis and the other
//! helper tools share, so the 4 GB box runs one heavy job at a time.
//!
//! On the helper everything lives in `~/razor/voice` (see `helper/voice/setup.sh`). The two
//! scripts in `helper/voice` are built into this crate and uploaded whenever they change, and the
//! first job on a fresh helper runs setup.sh itself.

use crate::job::{JobCtx, Stage};
use crate::plan::{JobPlan, fnv1a};
use crate::voices::Voice;
use crate::VoiceError;
use serde::Deserialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

pub const TTS_SCRIPT: &str = include_str!("../../../helper/voice/razor_tts.py");
pub const RUN_SCRIPT: &str = include_str!("../../../helper/voice/run_job.sh");
pub const SETUP_SCRIPT: &str = include_str!("../../../helper/voice/setup.sh");

/// Where the Speech Generator lives on the helper, relative to the helper user's home.
pub const REMOTE_HOME: &str = "razor/voice";

#[derive(Clone, Debug, PartialEq)]
pub struct HelperConfig {
    pub host: String,
    pub user: String,
    pub key: PathBuf,
    /// Must speak mlkem768x25519 (OpenSSH 9.9+): Git for Windows' copy does.
    pub ssh: PathBuf,
    /// The lock every heavy helper job holds (export, analysis and the rest share it), as the
    /// helper's shell sees it.
    pub lock: String,
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Users\Baron"))
}

impl Default for HelperConfig {
    fn default() -> Self {
        HelperConfig::detect()
    }
}

impl HelperConfig {
    /// Host and user from `F:\Space\Render Helper\helper.conf` when it exists (helper.sh
    /// re-finds the box by MAC and saves it there), else 10.0.0.9.
    pub fn detect() -> HelperConfig {
        let mut host = "10.0.0.9".to_string();
        let mut user = "baron".to_string();
        if let Ok(s) = std::fs::read_to_string(r"F:\Space\Render Helper\helper.conf") {
            for line in s.lines() {
                if let Some(v) = line.strip_prefix("HOST=") {
                    host = v.trim().to_string();
                }
                if let Some(v) = line.strip_prefix("USER_NAME=") {
                    user = v.trim().to_string();
                }
            }
        }
        if let Some(h) = razor_core::helper::helper_host_override() {
            host = h;
        }
        let ssh = [r"C:\Program Files\Git\usr\bin\ssh.exe", r"C:\Program Files (x86)\Git\usr\bin\ssh.exe"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from("ssh"));
        HelperConfig { host, user, key: home().join(".ssh").join("render_helper"), ssh, lock: "$HOME/razor-helper.lock".into() }
    }
}

/// Single-quote for the remote shell.
pub fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn ssh_err(e: impl std::fmt::Display) -> VoiceError {
    VoiceError::Helper(e.to_string())
}

/// Plain SSH calls to the helper.
#[derive(Clone, Debug)]
pub struct Helper {
    pub cfg: HelperConfig,
}

impl Helper {
    pub fn new(cfg: HelperConfig) -> Helper {
        Helper { cfg }
    }

    fn command(&self, remote_cmd: &str) -> Command {
        let mut c = Command::new(&self.cfg.ssh);
        let kh = home().join(".ssh").join("known_hosts");
        c.args([
            "-i",
            &self.cfg.key.to_string_lossy().replace('\\', "/"),
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=8",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=4",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            &format!("UserKnownHostsFile={}", kh.to_string_lossy().replace('\\', "/")),
            "-o",
            "KexAlgorithms=mlkem768x25519-sha256,sntrup761x25519-sha512",
            "-o",
            "LogLevel=ERROR",
            &format!("{}@{}", self.cfg.user, self.cfg.host),
            remote_cmd,
        ]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: no console flashing up from the GUI app.
            c.creation_flags(0x0800_0000);
        }
        c
    }

    /// Run a command (feeding `input` on stdin) and return its stdout. Fails on a non-zero exit.
    pub fn run(&self, remote_cmd: &str, input: Option<&[u8]>) -> Result<Vec<u8>, VoiceError> {
        let mut child = self
            .command(remote_cmd)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| ssh_err(format!("can't start {}: {e}", self.cfg.ssh.display())))?;
        if let Some(bytes) = input {
            let mut stdin = child.stdin.take().unwrap();
            // A write error shows up as the exit status below.
            let _ = stdin.write_all(bytes);
        }
        let out = child.wait_with_output().map_err(ssh_err)?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(ssh_err(if err.is_empty() { format!("`{}` failed ({})", short(remote_cmd), out.status) } else { err }));
        }
        Ok(out.stdout)
    }

    pub fn run_text(&self, remote_cmd: &str) -> Result<String, VoiceError> {
        Ok(String::from_utf8_lossy(&self.run(remote_cmd, None)?).into_owned())
    }

    /// Copy a remote file to `local` (written to `local.part` first). Cancel kills the transfer.
    pub fn download(&self, remote: &str, local: &Path, cancel: &AtomicBool) -> Result<u64, VoiceError> {
        let part = local.with_extension("part");
        let mut child = self
            .command(&format!("cat {}", remote))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(ssh_err)?;
        let mut out = std::fs::File::create(&part).map_err(|e| VoiceError::Io(format!("{}: {e}", part.display())))?;
        let mut src = child.stdout.take().unwrap();
        let mut buf = vec![0u8; 1 << 16];
        let mut got = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                drop(out);
                let _ = std::fs::remove_file(&part);
                return Err(VoiceError::Cancelled);
            }
            let n = src.read(&mut buf).map_err(ssh_err)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| VoiceError::Io(e.to_string()))?;
            got += n as u64;
        }
        drop(out);
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let status = child.wait().map_err(ssh_err)?;
        if !status.success() {
            let _ = std::fs::remove_file(&part);
            return Err(ssh_err(format!("copying {remote} back failed: {}", err.trim())));
        }
        std::fs::rename(&part, local).map_err(|e| VoiceError::Io(format!("{}: {e}", local.display())))?;
        Ok(got)
    }

    /// Run a command and hand each stdout line to `on_line` as it arrives. Returns the remote
    /// exit code. On cancel the ssh process is killed and this returns `Cancelled` (the caller
    /// kills the remote side).
    pub fn stream(&self, remote_cmd: &str, cancel: &AtomicBool, mut on_line: impl FnMut(&str)) -> Result<i32, VoiceError> {
        let mut child = self.command(remote_cmd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(ssh_err)?;
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let err_reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s);
            s
        });
        let (tx, rx) = mpsc::channel::<String>();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => on_line(&line),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(VoiceError::Cancelled);
            }
        }
        let _ = reader.join();
        let status = child.wait().map_err(ssh_err)?;
        let err = err_reader.join().unwrap_or_default();
        let code = status.code().unwrap_or(-1);
        if code == 255 {
            return Err(ssh_err(format!("ssh: {}", err.trim())));
        }
        Ok(code)
    }
}

fn short(s: &str) -> String {
    let s = s.lines().next().unwrap_or("");
    s.chars().take(100).collect()
}

/// A word in the helper's voice.json (seconds in the finished file).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct HelperWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// The helper's voice.json.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct HelperOutput {
    pub duration: f64,
    pub sample_rate: u32,
    pub words: Vec<HelperWord>,
    pub voice: String,
    pub rate: f32,
    pub model: String,
    #[serde(default)]
    pub load_secs: f64,
    #[serde(default)]
    pub synth_secs: f64,
    #[serde(default)]
    pub rtf: f64,
    #[serde(default)]
    pub peak_mb: f64,
}

/// Something that can turn a plan into audio. The helper in normal use; tests plug in fakes.
pub trait Backend: Send + Sync {
    /// Speak `plan` into the WAV at `wav` and return what the helper measured.
    fn synth(&self, plan: &JobPlan, wav: &Path, ctx: &JobCtx) -> Result<HelperOutput, VoiceError>;
    /// Write `<id>.wav` into `dir` for each voice.
    fn previews(&self, voices: &[&'static Voice], dir: &Path, ctx: &JobCtx) -> Result<(), VoiceError>;
}

/// One line of the helper's progress protocol (`RAZOR {json}`).
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Stage(Stage),
    /// In the queue: jobs holding or already waiting for the helper lock when this one joined,
    /// or the free RAM it's waiting to see.
    Waiting { ahead: Option<u32>, mem_mb: Option<u32> },
    Progress { done: u32, total: u32 },
    Done,
    Error(String),
}

impl Event {
    /// What the progress line says while waiting.
    pub fn waiting_note(ahead: Option<u32>, mem_mb: Option<u32>) -> Option<String> {
        match (ahead, mem_mb) {
            (_, Some(m)) => Some(format!("only {m} MB of RAM free")),
            (Some(n), _) if n > 0 => Some(format!("{n} job{} ahead", if n == 1 { "" } else { "s" })),
            _ => None,
        }
    }
}

/// Parse a helper output line. Lines without the `RAZOR ` prefix (Python warnings) are None.
pub fn parse_event(line: &str) -> Option<Event> {
    let v: serde_json::Value = serde_json::from_str(line.trim().strip_prefix("RAZOR ")?).ok()?;
    let num = |k: &str| v.get(k).and_then(|x| x.as_u64()).map(|x| x as u32);
    match v.get("event")?.as_str()? {
        "stage" => Some(Event::Stage(match v.get("stage")?.as_str()? {
            "waiting" => return Some(Event::Waiting { ahead: num("ahead"), mem_mb: num("mem_mb") }),
            "loading" => Stage::Loading,
            "speaking" => Stage::Speaking,
            "finishing" => Stage::Finishing,
            _ => return None,
        })),
        "progress" => Some(Event::Progress { done: v.get("done")?.as_u64()? as u32, total: v.get("total")?.as_u64()? as u32 }),
        "done" => Some(Event::Done),
        "error" => Some(Event::Error(v.get("message").and_then(|m| m.as_str()).unwrap_or("unknown error").to_string())),
        _ => None,
    }
}

enum RunFail {
    /// The process died by a signal: worth one retry.
    Crashed(i32),
    Error(VoiceError),
}

/// The real backend: the render helper.
#[derive(Clone, Debug)]
pub struct HelperBackend {
    pub helper: Helper,
}

impl Default for HelperBackend {
    fn default() -> Self {
        HelperBackend::new(HelperConfig::detect())
    }
}

/// A shipped script as the helper must get it: LF line ends whatever the checkout did.
fn lf(script: &str) -> String {
    script.replace("\r\n", "\n")
}

/// Hash of the scripts this build ships, so the helper's copy is replaced only when it changed.
pub fn scripts_hash() -> String {
    format!("{:016x}", fnv1a(format!("{}\0{}", lf(TTS_SCRIPT), lf(RUN_SCRIPT)).as_bytes()))
}

/// Seconds a synth job may hold the helper: model load plus speaking at three times slower than
/// the slowest seen (RTF 0.9 with the box busy), never under two minutes.
pub fn synth_timeout(plan: &JobPlan) -> u32 {
    (60.0 + 3.0 * plan.estimated_secs()).max(120.0).ceil() as u32
}

fn unique_job_name(prefix: &str) -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{prefix}-{}-{n}", std::process::id())
}

impl HelperBackend {
    pub fn new(cfg: HelperConfig) -> HelperBackend {
        HelperBackend { helper: Helper::new(cfg) }
    }

    /// Make a job folder holding `files`, and in the same call check the helper is set up and
    /// running this build's scripts. Installs or updates when it isn't.
    fn prepare(&self, dir: &str, plan_json: Option<&str>, ctx: &JobCtx) -> Result<(), VoiceError> {
        ctx.stage(Stage::Connecting);
        let r = REMOTE_HOME;
        let write_plan = if plan_json.is_some() { format!(" && cat > {dir}/plan.json") } else { String::new() };
        let check = format!(
            "mkdir -p {dir}{write_plan} && {{ [ -x {r}/venv/bin/python ] && [ -s {r}/models/kokoro.onnx ] && echo READY; echo HASH=$(cat {r}/.scripts 2>/dev/null); }}"
        );
        let out = self.helper.run(&check, Some(plan_json.unwrap_or("").as_bytes()))?;
        let out = String::from_utf8_lossy(&out);
        ctx.check()?;
        if !out.lines().any(|l| l.trim() == format!("HASH={}", scripts_hash())) {
            self.upload_scripts()?;
        }
        if !out.lines().any(|l| l.trim() == "READY") {
            self.install(ctx)?;
        }
        Ok(())
    }

    fn upload_scripts(&self) -> Result<(), VoiceError> {
        let r = REMOTE_HOME;
        self.helper.run(&format!("mkdir -p {r} && cat > {r}/razor_tts.py.part && mv {r}/razor_tts.py.part {r}/razor_tts.py"), Some(lf(TTS_SCRIPT).as_bytes()))?;
        self.helper.run(
            &format!("cat > {r}/run_job.sh.part && mv {r}/run_job.sh.part {r}/run_job.sh && echo {} > {r}/.scripts", scripts_hash()),
            Some(lf(RUN_SCRIPT).as_bytes()),
        )?;
        Ok(())
    }

    /// First use on a helper: run setup.sh (venv, Kokoro, ONNX export). Several minutes, once.
    pub fn install(&self, ctx: &JobCtx) -> Result<(), VoiceError> {
        ctx.stage(Stage::Installing);
        let r = REMOTE_HOME;
        self.helper.run(&format!("mkdir -p {r} && cat > {r}/setup.sh"), Some(lf(SETUP_SCRIPT).as_bytes()))?;
        let mut last = String::new();
        let code = self.helper.stream(&format!("flock {} timeout --kill-after=10 2400 bash {r}/setup.sh 2>&1", self.helper.cfg.lock), ctx.cancel_flag(), |line| {
            if let Some(step) = line.strip_prefix("setup: ") {
                ctx.note(step.to_string());
            }
            last = line.to_string();
        })?;
        if code != 0 {
            return Err(VoiceError::Helper(format!("setting up the Speech Generator failed: {last}")));
        }
        ctx.stage(Stage::Uploading);
        Ok(())
    }

    /// Run razor_tts.py inside a job folder through run_job.sh, reporting its events. The helper
    /// stops it after `timeout_secs` so the shared lock is never held for long.
    fn run_tts(&self, dir: &str, args: &str, timeout_secs: u32, ctx: &JobCtx) -> Result<(), VoiceError> {
        // A run that dies by a signal (an illegal instruction, an abort, a segfault) gets one more
        // go: on this old CPU those have come from library code picking the wrong kernel, and a
        // second run usually gets through.
        for attempt in 0..2 {
            match self.run_tts_once(dir, args, timeout_secs, ctx) {
                Err(RunFail::Crashed(code)) if attempt == 0 && !ctx.cancelled() => {
                    ctx.note(format!("the helper's process crashed (exit {code}), trying again"));
                }
                Err(RunFail::Crashed(code)) => {
                    let tail = self.helper.run_text(&format!("tail -c 400 {dir}/err.log 2>/dev/null")).unwrap_or_default();
                    self.cleanup(dir);
                    return Err(VoiceError::Helper(format!("crashed twice (exit {code}): {}", tail.trim())));
                }
                Err(RunFail::Error(e)) => return Err(e),
                Ok(()) => return Ok(()),
            }
        }
        unreachable!("the loop always returns")
    }

    fn run_tts_once(&self, dir: &str, args: &str, timeout_secs: u32, ctx: &JobCtx) -> Result<(), RunFail> {
        let mut error: Option<String> = None;
        let mut done = false;
        let cmd = format!("RAZOR_VOICE_LOCK={} RAZOR_VOICE_TIMEOUT={timeout_secs} bash {}/run_job.sh {dir} {args}", self.helper.cfg.lock, REMOTE_HOME);
        let res = self.helper.stream(&cmd, ctx.cancel_flag(), |line| match parse_event(line) {
            Some(Event::Stage(s)) => ctx.stage(s),
            Some(Event::Waiting { ahead, mem_mb }) => {
                ctx.stage(Stage::Waiting);
                if let Some(n) = Event::waiting_note(ahead, mem_mb) {
                    ctx.note(n);
                }
            }
            Some(Event::Progress { done, total }) => ctx.progress(done, total),
            Some(Event::Done) => done = true,
            Some(Event::Error(e)) => error = Some(e),
            None => {}
        });
        let code = match res {
            Ok(c) => c,
            Err(e) => {
                self.kill(dir);
                return Err(RunFail::Error(e));
            }
        };
        // 128 + SIGILL, SIGABRT, SIGBUS, SIGFPE, SIGSEGV (timeout passes the child's status on).
        if matches!(code, 132 | 134 | 135 | 136 | 139) && error.is_none() {
            return Err(RunFail::Crashed(code));
        }
        if code != 0 || !done {
            let detail = error.unwrap_or_else(|| {
                let tail = self.helper.run_text(&format!("tail -c 400 {dir}/err.log 2>/dev/null")).unwrap_or_default();
                format!("exit {code}: {}", tail.trim())
            });
            self.cleanup(dir);
            return Err(RunFail::Error(VoiceError::Helper(detail)));
        }
        Ok(())
    }

    /// Stop a job's remote processes (a cancel) and remove its folder.
    fn kill(&self, dir: &str) {
        let _ = self.helper.run(
            &format!("{{ kill $(cat {dir}/pid) ; pkill -P $(cat {dir}/wait.pid) ; }} 2>/dev/null; sleep 0.3; rm -rf {dir}; true"),
            None,
        );
    }

    fn cleanup(&self, dir: &str) {
        let _ = self.helper.run(&format!("rm -rf {dir}"), None);
    }

    /// Is the helper reachable and set up? (version line from `razor_tts.py check`)
    pub fn check(&self) -> Result<String, VoiceError> {
        self.helper.run_text(&format!("cd {r} && HF_HUB_OFFLINE=1 venv/bin/python razor_tts.py check 2>/dev/null", r = REMOTE_HOME))
    }
}

impl Backend for HelperBackend {
    fn synth(&self, plan: &JobPlan, wav: &Path, ctx: &JobCtx) -> Result<HelperOutput, VoiceError> {
        let dir = format!("{}/jobs/{}", REMOTE_HOME, unique_job_name(&plan.key()));
        self.prepare(&dir, Some(&plan.to_json()), ctx)?;
        if let Err(e) = ctx.check() {
            self.cleanup(&dir);
            return Err(e);
        }
        ctx.stage(Stage::Uploading);
        self.run_tts(&dir, "synth plan.json out", synth_timeout(plan), ctx)?;
        ctx.stage(Stage::Downloading);
        if let Err(e) = self.helper.download(&format!("{dir}/out/voice.wav"), wav, ctx.cancel_flag()) {
            self.cleanup(&dir);
            return Err(e);
        }
        let json = self.helper.run(&format!("cat {dir}/out/voice.json && rm -rf {dir}"), None)?;
        serde_json::from_slice(&json).map_err(|e| VoiceError::Helper(format!("bad voice.json: {e}")))
    }

    fn previews(&self, voices: &[&'static Voice], dir: &Path, ctx: &JobCtx) -> Result<(), VoiceError> {
        if voices.is_empty() {
            return Ok(());
        }
        let rdir = format!("{}/jobs/{}", REMOTE_HOME, unique_job_name("previews"));
        self.prepare(&rdir, None, ctx)?;
        let args: Vec<String> = voices.iter().map(|v| sq(&format!("{}={}", v.id, v.name))).collect();
        self.run_tts(&rdir, &format!("previews out {}", args.join(" ")), 90 + 30 * voices.len() as u32, ctx)?;
        ctx.stage(Stage::Downloading);
        std::fs::create_dir_all(dir).map_err(|e| VoiceError::Io(e.to_string()))?;
        for v in voices {
            if let Err(e) = self.helper.download(&format!("{rdir}/out/{}.wav", v.id), &dir.join(format!("{}.wav", v.id)), ctx.cancel_flag()) {
                self.cleanup(&rdir);
                return Err(e);
            }
        }
        self.cleanup(&rdir);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_and_quoting() {
        assert_eq!(parse_event(r#"RAZOR {"event": "stage", "stage": "speaking"}"#), Some(Event::Stage(Stage::Speaking)));
        assert_eq!(parse_event(r#"RAZOR {"event": "stage", "stage": "waiting", "ahead": 4}"#), Some(Event::Waiting { ahead: Some(4), mem_mb: None }));
        assert_eq!(Event::waiting_note(Some(4), None).unwrap(), "4 jobs ahead");
        assert_eq!(Event::waiting_note(Some(1), None).unwrap(), "1 job ahead");
        assert_eq!(Event::waiting_note(Some(0), None), None);
        assert_eq!(Event::waiting_note(Some(1), Some(800)).unwrap(), "only 800 MB of RAM free");
        assert_eq!(parse_event(r#"RAZOR {"event": "progress", "done": 2, "total": 5}"#), Some(Event::Progress { done: 2, total: 5 }));
        assert_eq!(parse_event(r#"RAZOR {"event": "error", "message": "RuntimeError: boom"}"#), Some(Event::Error("RuntimeError: boom".into())));
        assert_eq!(parse_event(r#"RAZOR {"event": "done", "duration": 1.0}"#), Some(Event::Done));
        assert_eq!(parse_event("UserWarning: dropout option adds dropout"), None);
        assert_eq!(parse_event("RAZOR not json"), None);
        assert_eq!(sq("it's"), r"'it'\''s'");
        // Lock time scales with the script, with a two minute floor.
        let short = JobPlan::new(&crate::VoiceRequest::new("Hi there.", "Heart", 1.0)).unwrap();
        let long = JobPlan::new(&crate::VoiceRequest::new("word ".repeat(300), "Heart", 1.0)).unwrap();
        assert_eq!(synth_timeout(&short), 120);
        assert!((350..500).contains(&synth_timeout(&long)), "{}", synth_timeout(&long));
        assert_eq!(scripts_hash().len(), 16);
        // The shipped scripts are the ones in helper/voice.
        assert!(TTS_SCRIPT.contains("def synth("));
        assert!(RUN_SCRIPT.contains("razor-helper.lock"));
        assert!(SETUP_SCRIPT.contains("kokoro.onnx"));
    }
}
