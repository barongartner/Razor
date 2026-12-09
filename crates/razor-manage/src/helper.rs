//! Exact trims on the render helper (10.0.0.9): upload a piece, run FFmpeg there under
//! `flock ~/razor-helper.lock` (so it queues behind any other heavy job), poll its progress,
//! download the result, and remove the job folder.
//!
//! Same conventions as `F:\Space\Render Helper\helper.sh` and razor-segment: key
//! `~/.ssh/render_helper`, Git's OpenSSH (it speaks the helper's post-quantum key exchange),
//! jobs in `~/jobs/<name>` with `.job.sh`, `.log`, `.pid` and `.exit`, so the helper's own
//! screen shows the trim like any other render. A dropped connection doesn't kill the job.

use crate::ctl::{Ctl, IoContext, ManageError, Result};
use crate::ff::no_window;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Helper {
    pub host: String,
    pub user: String,
    pub key: PathBuf,
    pub ssh: PathBuf,
    /// Seconds between progress polls.
    pub poll: Duration,
}

impl Helper {
    /// Settings for this PC: host from `F:\Space\Render Helper\helper.conf`, Git's ssh.
    pub fn detect() -> Helper {
        let mut host = "10.0.0.9".to_string();
        let mut user = "baron".to_string();
        if let Ok(conf) = std::fs::read_to_string(r"F:\Space\Render Helper\helper.conf") {
            for line in conf.lines() {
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
        let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| r"C:\Users\Baron".into());
        let ssh = [r"C:\Program Files\Git\usr\bin\ssh.exe", "/usr/bin/ssh"].iter().map(PathBuf::from).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("ssh"));
        Helper { host, user, key: PathBuf::from(home).join(".ssh").join("render_helper"), ssh, poll: Duration::from_millis(1500) }
    }

    fn ssh_cmd(&self) -> Command {
        let mut c = Command::new(&self.ssh);
        c.arg("-i")
            .arg(self.key.to_string_lossy().replace('\\', "/"))
            .args([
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
            ])
            .arg(format!("{}@{}", self.user, self.host));
        no_window(&mut c);
        c
    }

    /// Run a shell command there; its stdout. Fails on a non-zero exit.
    pub fn run(&self, cmd: &str) -> Result<String> {
        let out = self.ssh_cmd().arg(cmd).stdin(Stdio::null()).output().ctx(|| "starting ssh".into())?;
        if !out.status.success() {
            return Err(ManageError::Helper(format!("`{}` failed ({}): {}", cmd.chars().take(80).collect::<String>(), out.status, String::from_utf8_lossy(&out.stderr).trim())));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Copy a local file to `remote` (a path relative to the helper's home), counting bytes.
    pub fn upload(&self, local: &Path, remote: &str, ctl: &mut Ctl, mut on_bytes: impl FnMut(u64, &mut Ctl)) -> Result<()> {
        let mut src = std::fs::File::open(local).ctx(|| format!("opening {}", local.display()))?;
        let rq = shq(remote);
        let mut child = self
            .ssh_cmd()
            .arg(format!("cat > {rq}.part && mv {rq}.part {rq}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .ctx(|| "starting ssh".into())?;
        let mut stdin = child.stdin.take().unwrap();
        let mut buf = vec![0u8; 1 << 20];
        let mut cancelled = false;
        loop {
            if ctl.check().is_err() {
                cancelled = true;
                break;
            }
            let k = src.read(&mut buf).ctx(|| format!("reading {}", local.display()))?;
            if k == 0 {
                break;
            }
            if let Err(e) = stdin.write_all(&buf[..k]) {
                drop(stdin);
                let out = child.wait_with_output().ctx(|| "waiting for ssh".into())?;
                return Err(ManageError::Helper(format!("upload broke: {e} {}", String::from_utf8_lossy(&out.stderr).trim())));
            }
            on_bytes(k as u64, ctl);
        }
        drop(stdin);
        if cancelled {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ManageError::Cancelled);
        }
        let out = child.wait_with_output().ctx(|| "waiting for ssh".into())?;
        if !out.status.success() {
            return Err(ManageError::Helper(format!("upload of {} failed: {}", local.display(), String::from_utf8_lossy(&out.stderr).trim())));
        }
        Ok(())
    }

    /// Copy `remote` (relative to the helper's home) to `local` through `local.part`.
    pub fn download(&self, remote: &str, local: &Path, ctl: &mut Ctl, mut on_bytes: impl FnMut(u64, &mut Ctl)) -> Result<()> {
        if local.exists() {
            return Err(ManageError::Invalid(format!("{} already exists; not overwriting it", local.display())));
        }
        let part = crate::fsops::part_path(local);
        let _ = std::fs::remove_file(&part);
        let mut child = self
            .ssh_cmd()
            .arg(format!("cat {}", shq(remote)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ctx(|| "starting ssh".into())?;
        let mut out = child.stdout.take().unwrap();
        let res = (|| -> Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&part).ctx(|| format!("creating {}", part.display()))?;
            let mut buf = vec![0u8; 1 << 20];
            loop {
                ctl.check()?;
                let k = out.read(&mut buf).ctx(|| "reading from the helper".into())?;
                if k == 0 {
                    break;
                }
                f.write_all(&buf[..k]).ctx(|| format!("writing {}", part.display()))?;
                on_bytes(k as u64, ctl);
            }
            f.flush().ctx(|| format!("writing {}", part.display()))?;
            Ok(())
        })();
        if res.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().ctx(|| "waiting for ssh".into())?;
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        if let Err(e) = res {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        if !status.success() {
            let _ = std::fs::remove_file(&part);
            return Err(ManageError::Helper(format!("download of {remote} failed: {}", err.trim())));
        }
        std::fs::rename(&part, local).ctx(|| format!("finishing {}", local.display()))?;
        Ok(())
    }

    /// Start `script` (bash, run from the job folder) detached in `~/jobs/<name>`. The job
    /// folder must exist. Poll it with `wait_job`.
    pub fn start_job(&self, name: &str, script: &str) -> Result<()> {
        let jdir = format!("jobs/{name}");
        self.run_with_input(&format!("cat > {jdir}/.job.sh"), script.replace("\r\n", "\n").as_bytes())?;
        self.run(&format!(
            "cd {jdir} && rm -f .exit progress.txt && {{ setsid nohup bash -c '. /opt/render-env.sh 2>/dev/null; nice -n 5 bash .job.sh; echo $? > .exit' > .log 2>&1 < /dev/null & echo $! > .pid; }}"
        ))?;
        Ok(())
    }

    fn run_with_input(&self, cmd: &str, data: &[u8]) -> Result<()> {
        let mut child = self.ssh_cmd().arg(cmd).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().ctx(|| "starting ssh".into())?;
        {
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(data).ctx(|| "sending to the helper".into())?;
        }
        let out = child.wait_with_output().ctx(|| "waiting for ssh".into())?;
        if !out.status.success() {
            return Err(ManageError::Helper(String::from_utf8_lossy(&out.stderr).trim().to_string()));
        }
        Ok(())
    }

    /// Wait for a job started with `start_job`, passing FFmpeg's `out_time_us` (from its
    /// `-progress progress.txt`) to `on_time`. Cancel kills the job's process group.
    pub fn wait_job(&self, name: &str, ctl: &mut Ctl, mut on_time: impl FnMut(Duration, &mut Ctl)) -> Result<()> {
        let jdir = format!("jobs/{name}");
        let started = Instant::now();
        loop {
            if ctl.check().is_err() {
                let _ = self.run(&format!("p=$(cat {jdir}/.pid 2>/dev/null) && kill -TERM -- -$p 2>/dev/null; pkill -TERM -f 'jobs/{name}/' 2>/dev/null; true"));
                return Err(ManageError::Cancelled);
            }
            std::thread::sleep(self.poll);
            let out = self.run(&format!(
                "cd {jdir} && (grep out_time_us= progress.txt 2>/dev/null | tail -n 1); echo; (cat .exit 2>/dev/null || echo none); p=$(cat .pid 2>/dev/null); kill -0 $p 2>/dev/null && echo alive || echo dead"
            ))?;
            let lines: Vec<&str> = out.lines().map(str::trim).collect();
            if let Some(us) = lines.iter().find_map(|l| l.strip_prefix("out_time_us=")).and_then(|v| v.parse::<i64>().ok()) {
                on_time(Duration::from_micros(us.max(0) as u64), ctl);
            }
            let exit = lines.iter().rev().nth(1).copied().unwrap_or("none");
            let alive = lines.last().copied() == Some("alive");
            if exit != "none" {
                if exit == "0" {
                    return Ok(());
                }
                let log = self.run(&format!("tail -n 8 {jdir}/.log 2>/dev/null")).unwrap_or_default();
                return Err(ManageError::Helper(format!("job {name} failed (exit {exit}): {}", log.trim())));
            }
            if !alive && started.elapsed() > Duration::from_secs(10) {
                // Died without writing .exit (killed, helper rebooted).
                let again = self.run(&format!("cat {jdir}/.exit 2>/dev/null || echo none")).unwrap_or_default();
                if again.trim() == "0" {
                    return Ok(());
                }
                if again.trim() == "none" {
                    let log = self.run(&format!("tail -n 8 {jdir}/.log 2>/dev/null")).unwrap_or_default();
                    return Err(ManageError::Helper(format!("job {name} stopped without finishing: {}", log.trim())));
                }
            }
        }
    }

    /// Remove a job folder this module made (only `~/jobs/razor-manage-*`).
    pub fn remove_job(&self, name: &str) {
        if name.starts_with("razor-manage-") && !name.contains('/') && !name.contains("..") {
            let _ = self.run(&format!("rm -rf jobs/{name}"));
        }
    }

    pub fn reachable(&self) -> bool {
        self.run("true").is_ok()
    }
}

/// Single-quote for the helper's shell.
pub fn shq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Exit early with a readable error when the helper is down.
pub fn require(h: &Helper) -> Result<()> {
    h.run("mkdir -p jobs").map(|_| ()).map_err(|e| ManageError::Helper(format!("can't reach {} ({e})", h.host)))
}

#[allow(dead_code)]
fn _assert_io(_: io::Error) {}
