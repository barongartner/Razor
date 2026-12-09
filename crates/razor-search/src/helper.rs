//! Talking to the render helper: one SSH connection per worker, running `helper/vsearch/worker.py`
//! with a JSON-line + binary protocol on stdin/stdout. Nothing is written on the helper except the
//! scripts themselves; frames go over the pipe and embeddings come back the same way.
//!
//! Image work holds the shared `~/razor-helper.lock` (flock) like every other helper job; the
//! worker takes it itself so it can notice Razor giving up while it waits in the queue. The
//! text-only query server skips the lock (it is about 300 MB and idles out after `idle_secs`).

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

/// Scripts that ship inside Razor and get copied to the helper when they change.
pub const SCRIPTS: &[(&str, &str)] = &[
    ("clipcore.py", include_str!("../../../helper/vsearch/clipcore.py")),
    ("worker.py", include_str!("../../../helper/vsearch/worker.py")),
    ("export_onnx.py", include_str!("../../../helper/vsearch/export_onnx.py")),
    ("setup.sh", include_str!("../../../helper/vsearch/setup.sh")),
    ("remote_scan.sh", include_str!("../../../helper/vsearch/remote_scan.sh")),
];

/// A script as the helper needs it: LF line endings even if git checked it out with CRLF.
pub fn script_body(s: &str) -> String {
    s.replace("\r\n", "\n")
}

pub fn scripts_version() -> String {
    let mut all = Vec::new();
    for (n, s) in SCRIPTS {
        all.extend_from_slice(n.as_bytes());
        all.extend_from_slice(script_body(s).as_bytes());
    }
    format!("{:016x}", crate::store::fnv1a64(&all))
}

#[derive(Clone, Debug)]
pub struct HelperConfig {
    /// `user@host`.
    pub host: String,
    /// Private key (`~/.ssh/render_helper`).
    pub key: Option<PathBuf>,
    /// ssh binary. Git's OpenSSH 10 by default: the helper only accepts post-quantum key exchange,
    /// which Windows' bundled OpenSSH 9.5 lacks.
    pub ssh: PathBuf,
    /// Folder on the helper, relative to its home.
    pub home: String,
    /// Model folder name under `<home>/models`.
    pub model: String,
    /// Lock file shared by every helper job, relative to home.
    pub lock: String,
    pub lock_wait_secs: u32,
    /// "pad" (whole frame letterboxed), "crop" (center square) or "squash".
    pub fit: String,
    /// Query server quits after this long without a query.
    pub idle_secs: u32,
}

impl Default for HelperConfig {
    fn default() -> Self {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        let key = home.join(".ssh").join("render_helper");
        let git_ssh = PathBuf::from(r"C:\Program Files\Git\usr\bin\ssh.exe");
        HelperConfig {
            host: format!("baron@{}", helper_host()),
            key: key.exists().then_some(key),
            ssh: if git_ssh.exists() { git_ssh } else { PathBuf::from("ssh") },
            home: "razor/vsearch".into(),
            model: "mobileclip2-s0".into(),
            lock: "razor-helper.lock".into(),
            lock_wait_secs: 3600,
            fit: "pad".into(),
            idle_secs: 300,
        }
    }
}

/// The helper's address from `F:\Space\Render Helper\helper.conf` (helper.sh keeps it current),
/// else 10.0.0.9.
pub fn helper_host() -> String {
    if let Some(h) = razor_core::helper::helper_host_override() {
        return h;
    }
    std::fs::read_to_string(r"F:\Space\Render Helper\helper.conf")
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("HOST=").map(|h| h.trim().to_string())))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "10.0.0.9".into())
}

impl HelperConfig {
    pub fn ssh_command(&self, remote: &str) -> Command {
        let mut c = Command::new(&self.ssh);
        if let Some(k) = &self.key {
            c.arg("-i").arg(k);
        }
        c.args([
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
            "KexAlgorithms=mlkem768x25519-sha256,sntrup761x25519-sha512",
        ]);
        c.arg(&self.host).arg(remote);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        c
    }

    /// Run a short command and return stdout.
    pub fn run(&self, remote: &str, stdin: Option<&[u8]>) -> Result<String> {
        let mut c = self.ssh_command(remote);
        c.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().with_context(|| format!("starting {}", self.ssh.display()))?;
        if let Some(data) = stdin {
            let mut si = child.stdin.take().unwrap();
            si.write_all(data)?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!("helper command failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// What the helper has: free RAM, whether the model and current scripts are installed.
    pub fn check(&self) -> Result<HelperCheck> {
        let out = self.run(
            &format!(
                "awk '/MemAvailable/ {{print int($2/1024)}}' /proc/meminfo; test -f ~/{h}/models/{m}/model.json && echo model-ok; cat ~/{h}/scripts.ver 2>/dev/null; echo",
                h = self.home,
                m = self.model
            ),
            None,
        )?;
        let mut lines = out.lines();
        let free_mb = lines.next().and_then(|l| l.trim().parse().ok()).unwrap_or(0);
        let rest: Vec<&str> = lines.collect();
        Ok(HelperCheck {
            free_mb,
            model_installed: rest.contains(&"model-ok"),
            scripts_current: rest.iter().any(|l| l.trim() == scripts_version()),
        })
    }

    /// Copy the scripts over when the helper's copy is older than this build's.
    pub fn deploy(&self) -> Result<bool> {
        if self.check()?.scripts_current {
            return Ok(false);
        }
        for (name, body) in SCRIPTS {
            let body = script_body(body);
            self.run(&format!("mkdir -p ~/{h} && cat > ~/{h}/{name}.tmp && mv ~/{h}/{name}.tmp ~/{h}/{name}", h = self.home), Some(body.as_bytes()))?;
        }
        self.run(&format!("echo {} > ~/{}/scripts.ver", scripts_version(), self.home), None)?;
        Ok(true)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HelperCheck {
    pub free_mb: u64,
    pub model_installed: bool,
    pub scripts_current: bool,
}

/// What the worker says when it's loaded.
#[derive(Clone, Debug, Deserialize)]
pub struct Ready {
    pub model: String,
    pub key: String,
    pub dim: usize,
    pub size: u32,
    pub logit_scale: f32,
    #[serde(default)]
    pub fit: String,
    #[serde(default)]
    pub load_secs: f64,
}

#[derive(Clone, Debug, Default)]
pub struct ImagesReply {
    /// n * views * dim, image-major, rows unit length (float16 precision).
    pub vecs: Vec<f32>,
    pub views: usize,
    pub dim: usize,
    pub secs: f64,
    pub img_per_sec: f64,
    /// Frames the helper could not decode (their rows are zero).
    pub bad: Vec<usize>,
}

/// A running worker on the helper.
pub struct Worker {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr: Arc<Mutex<String>>,
    pub ready: Ready,
}

#[derive(Deserialize)]
struct Header {
    op: String,
    #[serde(default)]
    n: usize,
    #[serde(default)]
    views: usize,
    #[serde(default)]
    dim: usize,
    #[serde(default)]
    secs: f64,
    #[serde(default)]
    img_per_sec: f64,
    #[serde(default)]
    bad: Vec<usize>,
    #[serde(default)]
    message: String,
}

impl Worker {
    /// Image session: holds the helper lock until dropped or closed.
    pub fn start_images(cfg: &HelperConfig) -> Result<Worker> {
        let remote = format!(
            "cd ~/{h} && exec rt/bin/python worker.py --model {m} --towers image,text --fit {fit} --threads 4 --lock ~/{lock} --lock-wait {w}",
            h = cfg.home,
            w = cfg.lock_wait_secs,
            lock = cfg.lock,
            m = cfg.model,
            fit = cfg.fit
        );
        Worker::start(cfg, &remote)
    }

    /// Text-only query server, no lock, quits after `idle_secs`.
    pub fn start_text(cfg: &HelperConfig) -> Result<Worker> {
        let remote = format!(
            "cd ~/{h} && exec rt/bin/python worker.py --model {m} --towers text --threads 4 --idle {i}",
            h = cfg.home,
            m = cfg.model,
            i = cfg.idle_secs
        );
        Worker::start(cfg, &remote)
    }

    fn start(cfg: &HelperConfig, remote: &str) -> Result<Worker> {
        let mut c = cfg.ssh_command(remote);
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().with_context(|| format!("starting {}", cfg.ssh.display()))?;
        let stdin = child.stdin.take();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = Arc::new(Mutex::new(String::new()));
        let reader = {
            let mut e = child.stderr.take().unwrap();
            let buf = stderr.clone();
            std::thread::spawn(move || {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = e.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let mut b = buf.lock().unwrap();
                    b.push_str(&String::from_utf8_lossy(&chunk[..n]));
                    if b.len() > 8000 {
                        let cut = b.len() - 4000;
                        let cut = (cut..b.len()).find(|i| b.is_char_boundary(*i)).unwrap_or(b.len());
                        b.drain(..cut);
                    }
                }
            })
        };
        let mut line = String::new();
        let n = stdout.read_line(&mut line)?;
        if n == 0 {
            // ssh is gone: its stderr is complete once the reader thread ends.
            let status = child.wait().map(|s| s.to_string()).unwrap_or_default();
            let _ = reader.join();
            let err = stderr.lock().unwrap().trim().to_string();
            bail!("helper worker did not start ({status}): {}", if err.is_empty() { "no message" } else { &err });
        }
        let ready: Ready = serde_json::from_str(line.trim()).with_context(|| format!("bad ready line {line:?}"))?;
        Ok(Worker { child, stdin, stdout, stderr, ready })
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn err_tail(&self) -> String {
        self.stderr.lock().map(|s| s.trim().lines().rev().take(3).collect::<Vec<_>>().join(" | ")).unwrap_or_default()
    }

    fn send(&mut self, header: &serde_json::Value, payload: &[&[u8]]) -> Result<()> {
        let si = self.stdin.as_mut().ok_or_else(|| anyhow!("worker closed"))?;
        let mut line = serde_json::to_vec(header)?;
        line.push(b'\n');
        si.write_all(&line)?;
        for p in payload {
            si.write_all(p)?;
        }
        si.flush()?;
        Ok(())
    }

    fn recv(&mut self) -> Result<Header> {
        let mut line = String::new();
        if self.stdout.read_line(&mut line)? == 0 {
            bail!("helper worker ended: {}", self.err_tail());
        }
        let h: Header = serde_json::from_str(line.trim()).with_context(|| format!("bad header {line:?}"))?;
        if h.op == "error" {
            bail!("helper worker: {}", h.message);
        }
        Ok(h)
    }

    fn read_bytes(&mut self, n: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; n];
        self.stdout.read_exact(&mut buf).with_context(|| format!("reading {n} bytes from the helper: {}", self.err_tail()))?;
        Ok(buf)
    }

    /// Embed JPEG frames; `views` is 1 (whole frame) or 3 (plus the two end squares).
    pub fn embed_images(&mut self, jpegs: &[&[u8]], views: usize) -> Result<ImagesReply> {
        let sizes: Vec<usize> = jpegs.iter().map(|j| j.len()).collect();
        self.send(&serde_json::json!({"op": "images", "sizes": sizes, "views": views}), jpegs)?;
        let h = self.recv()?;
        if h.op != "images" || h.n != jpegs.len() {
            bail!("unexpected reply {} for {} images", h.op, jpegs.len());
        }
        let v = h.views.max(1);
        let raw = self.read_bytes(h.n * v * h.dim * 2)?;
        let mut vecs: Vec<f32> = raw.chunks_exact(2).map(|c| half::f16::from_le_bytes([c[0], c[1]]).to_f32()).collect();
        for row in vecs.chunks_mut(h.dim.max(1)) {
            crate::store::normalize(row);
        }
        Ok(ImagesReply { vecs, views: v, dim: h.dim, secs: h.secs, img_per_sec: h.img_per_sec, bad: h.bad })
    }

    pub fn embed_texts(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.send(&serde_json::json!({"op": "texts", "texts": texts}), &[])?;
        let h = self.recv()?;
        if h.op != "texts" || h.n != texts.len() {
            bail!("unexpected reply {} for {} texts", h.op, texts.len());
        }
        let raw = self.read_bytes(h.n * h.dim * 4)?;
        let flat: Vec<f32> = raw.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        Ok(flat.chunks(h.dim.max(1)).map(|c| c.to_vec()).collect())
    }

    /// Say goodbye and wait for the worker (and the helper lock) to go.
    pub fn close(mut self) {
        let _ = self.send(&serde_json::json!({"op": "bye"}), &[]);
        self.stdin.take();
        let _ = self.child.wait();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stdin.take();
        if matches!(self.child.try_wait(), Ok(None)) {
            // Closing stdin makes the worker exit on its next read; don't leave ssh hanging.
            std::thread::sleep(std::time::Duration::from_millis(50));
            if matches!(self.child.try_wait(), Ok(None)) {
                let _ = self.child.kill();
            }
        }
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_embedded_and_versioned() {
        assert!(SCRIPTS.iter().any(|(n, s)| *n == "worker.py" && s.contains("op")));
        assert_eq!(scripts_version().len(), 16);
        let c = HelperConfig::default();
        assert!(c.host.starts_with("baron@"));
        let cmd = c.ssh_command("true");
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.iter().any(|a| a.contains("mlkem768x25519")));
        assert_eq!(args.last().unwrap(), "true");
    }
}
