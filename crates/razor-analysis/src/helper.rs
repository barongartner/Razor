//! Talking to the render helper (the laundry-room OptiPlex at 10.0.0.9) over SSH, the same way
//! `F:\Space\Render Helper\helper.sh` does: Git's OpenSSH (the helper only accepts the
//! post-quantum key exchanges, which Windows' own OpenSSH 9.5 can't do), the `render_helper`
//! key, batch mode.
//!
//! Files move as plain byte streams through `ssh host 'cat > file'` and `ssh host 'cat file'`,
//! so there is no scp or tar to install, progress is exact, and a transfer can be cancelled by
//! killing the child process. Every call is blocking; the job queue runs them on its own
//! threads.

use anyhow::{Context as _, Result, anyhow, bail};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct HelperConfig {
    pub host: String,
    pub user: String,
    pub key: PathBuf,
    /// The ssh client. Must speak mlkem768x25519 (OpenSSH 9.9+): Git for Windows' copy does.
    pub ssh: PathBuf,
    /// Folder under the helper user's home where Razor keeps its scripts, media and jobs.
    pub root: String,
    /// Lock every heavy helper job holds (shared with export and other tools), so the 4 GB box
    /// runs one at a time.
    pub lock: String,
}

impl Default for HelperConfig {
    fn default() -> Self {
        HelperConfig::detect()
    }
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Users\Baron"))
}

impl HelperConfig {
    /// Defaults for Baron's setup: host from `F:\Space\Render Helper\helper.conf` when it
    /// exists (helper.sh re-finds the box by MAC and saves it there), else 10.0.0.9.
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
        HelperConfig {
            host,
            user,
            key: home().join(".ssh").join("render_helper"),
            ssh,
            root: "razor".into(),
            lock: "razor-helper.lock".into(),
        }
    }
}

/// Single-quote a string for the remote shell.
pub fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[derive(Clone)]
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

    /// Run a command, return its stdout. Fails on a non-zero exit with stderr in the message.
    pub fn run(&self, remote_cmd: &str) -> Result<String> {
        let out = self
            .command(remote_cmd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .with_context(|| format!("start {}", self.cfg.ssh.display()))?;
        if !out.status.success() {
            bail!("helper: `{}` failed ({}): {}", short(remote_cmd), out.status, String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Run a command feeding `input` on stdin.
    pub fn run_with_input(&self, remote_cmd: &str, input: &[u8]) -> Result<String> {
        let mut child = self
            .command(remote_cmd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("start {}", self.cfg.ssh.display()))?;
        child.stdin.take().unwrap().write_all(input)?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!("helper: `{}` failed ({}): {}", short(remote_cmd), out.status, String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Is the helper up (answers within the connect timeout)?
    pub fn ping(&self) -> bool {
        self.run("true").is_ok()
    }

    /// Free memory the kernel says is available, MB.
    pub fn mem_available_mb(&self) -> Result<u64> {
        let s = self.run("awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo")?;
        s.trim().parse().map_err(|e| anyhow!("meminfo: {e}"))
    }

    /// Size of a remote file, None when missing.
    pub fn remote_size(&self, path: &str) -> Result<Option<u64>> {
        let s = self.run(&format!("stat -c %s {} 2>/dev/null || echo missing", sq(path)))?;
        let s = s.trim();
        Ok(if s == "missing" { None } else { s.parse().ok() })
    }

    /// Copy a local file to `remote` (path relative to the helper home, or absolute).
    /// Writes to `remote.part` and renames, so an interrupted upload never looks complete.
    pub fn upload(&self, local: &Path, remote: &str, cancel: &AtomicBool, mut progress: impl FnMut(u64, u64)) -> Result<()> {
        let total = std::fs::metadata(local).with_context(|| format!("stat {}", local.display()))?.len();
        let dir = remote.rsplit_once('/').map(|(d, _)| d).unwrap_or(".");
        let part = format!("{remote}.part");
        let cmd = format!("mkdir -p {} && cat > {} && mv -f {} {}", sq(dir), sq(&part), sq(&part), sq(remote));
        let mut child = self.command(&cmd).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        let mut f = std::fs::File::open(local)?;
        let mut buf = vec![0u8; 1 << 20];
        let mut sent = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("cancelled");
            }
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if let Err(e) = stdin.write_all(&buf[..n]) {
                let _ = child.kill();
                let out = child.wait_with_output();
                let err = out.map(|o| String::from_utf8_lossy(&o.stderr).into_owned()).unwrap_or_default();
                bail!("upload {}: {e} {}", local.display(), err.trim());
            }
            sent += n as u64;
            progress(sent, total);
        }
        drop(stdin);
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!("upload {}: {}", local.display(), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    /// Copy a remote file to `local` (through `local.part`, renamed when complete).
    pub fn download(&self, remote: &str, local: &Path, cancel: &AtomicBool, mut progress: impl FnMut(u64, u64)) -> Result<()> {
        let total = self.remote_size(remote)?.ok_or_else(|| anyhow!("helper has no {remote}"))?;
        if let Some(d) = local.parent() {
            std::fs::create_dir_all(d)?;
        }
        let part = local.with_extension(format!("{}.part", local.extension().and_then(|e| e.to_str()).unwrap_or("")));
        let mut child = self.command(&format!("cat {}", sq(remote))).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let mut out = child.stdout.take().unwrap();
        let mut f = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&part)?);
        let mut buf = vec![0u8; 1 << 20];
        let mut got = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                drop(f);
                let _ = std::fs::remove_file(&part);
                bail!("cancelled");
            }
            let n = out.read(&mut buf)?;
            if n == 0 {
                break;
            }
            f.write_all(&buf[..n])?;
            got += n as u64;
            progress(got, total);
        }
        f.flush()?;
        drop(f);
        let status = child.wait()?;
        if !status.success() || got != total {
            let _ = std::fs::remove_file(&part);
            bail!("download {remote}: got {got} of {total} bytes ({status})");
        }
        std::fs::rename(&part, local)?;
        Ok(())
    }

    /// Run a command and hand each stdout line to `on_line` as it arrives. Returns the ssh exit
    /// code. When `cancel` turns true the ssh process is killed (the remote side keeps running
    /// unless the command itself dies with the connection) and this returns an error.
    pub fn stream(&self, remote_cmd: &str, cancel: &AtomicBool, mut on_line: impl FnMut(&str)) -> Result<i32> {
        let mut child: Child = self.command(remote_cmd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = crossbeam_channel::unbounded::<String>();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(line) => on_line(&line),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                bail!("cancelled");
            }
        }
        let _ = reader.join();
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let status = child.wait()?;
        let code = status.code().unwrap_or(-1);
        if code == 255 {
            bail!("ssh: {}", err.trim());
        }
        Ok(code)
    }
}

fn short(s: &str) -> String {
    let s = s.lines().next().unwrap_or("");
    if s.len() > 120 { format!("{}...", &s[..s.char_indices().take_while(|(i, _)| *i < 117).last().map(|(i, c)| i + c.len_utf8()).unwrap_or(0)]) } else { s.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sq("a b"), "'a b'");
        assert_eq!(sq("it's"), r"'it'\''s'");
    }
}
