//! The render helper over ssh: run commands, copy files, and keep `razor_enhance.py` and
//! `install.sh` (both compiled into this crate from `helper/enhance/`) current on it.

use crate::cache::fnv_hex;
use crate::{Error, Result};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

pub const SCRIPT: &str = include_str!("../../../helper/enhance/razor_enhance.py");
pub const INSTALL: &str = include_str!("../../../helper/enhance/install.sh");

#[derive(Clone, Debug)]
pub struct HelperConfig {
    pub host: String,
    pub user: String,
    /// Private key (`~/.ssh/render_helper`).
    pub key: PathBuf,
    /// ssh client. Git's OpenSSH by default: the helper only accepts post-quantum key exchange,
    /// which the OpenSSH 8.1 that ships with Windows 10 can't do.
    pub ssh: PathBuf,
    /// Install dir on the helper, relative to the user's home.
    pub root: String,
    /// Python with torch, numpy, scipy and soundfile (the helper's `~/cb` venv), relative to home.
    pub python: String,
    /// The helper's shared lock file: every heavy job runs under `flock` on it, one at a time.
    pub lock: String,
}

impl Default for HelperConfig {
    fn default() -> Self {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        let git_ssh = PathBuf::from(r"C:\Program Files\Git\usr\bin\ssh.exe");
        // helper.sh keeps the helper's current address here.
        let host = std::fs::read_to_string(r"F:\Space\Render Helper\helper.conf")
            .ok()
            .and_then(|s| s.lines().find_map(|l| l.strip_prefix("HOST=").map(|h| h.trim().to_string())))
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "10.0.0.9".into());
        let host = razor_core::helper::helper_host_override().unwrap_or(host);
        HelperConfig {
            host,
            user: "baron".into(),
            key: home.join(".ssh").join("render_helper"),
            ssh: if git_ssh.is_file() { git_ssh } else { PathBuf::from("ssh") },
            root: "razor/enhance".into(),
            python: "cb/bin/python".into(),
            lock: "razor-helper.lock".into(),
        }
    }
}

/// `'...'` for a remote shell. Paths and ids Razor builds never contain a single quote, but
/// escape them anyway.
pub fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(windows)]
pub(crate) fn quiet(c: &mut Command, low_priority: bool) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    c.creation_flags(CREATE_NO_WINDOW | if low_priority { BELOW_NORMAL_PRIORITY_CLASS } else { 0 });
}
#[cfg(not(windows))]
pub(crate) fn quiet(_c: &mut Command, _low_priority: bool) {}

pub struct Helper {
    pub cfg: HelperConfig,
    ready: Mutex<bool>,
}

impl Helper {
    pub fn new(cfg: HelperConfig) -> Helper {
        Helper { cfg, ready: Mutex::new(false) }
    }

    /// `root/<rel>` on the helper.
    pub fn path(&self, rel: &str) -> String {
        format!("{}/{}", self.cfg.root, rel)
    }

    /// An ssh command that will run `script` with the remote user's shell, in their home.
    pub fn command(&self, script: &str) -> Command {
        let mut c = Command::new(&self.cfg.ssh);
        c.arg("-i").arg(&self.cfg.key);
        for o in [
            "BatchMode=yes",
            "ConnectTimeout=8",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=4",
            "StrictHostKeyChecking=accept-new",
            "KexAlgorithms=mlkem768x25519-sha256,sntrup761x25519-sha512",
        ] {
            c.arg("-o").arg(o);
        }
        c.arg(format!("{}@{}", self.cfg.user, self.cfg.host)).arg(script);
        quiet(&mut c, false);
        c
    }

    fn finish(&self, child: Child, what: &str) -> Result<String> {
        let out = child.wait_with_output()?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(Error::Helper(format!("{what}: {}", err.trim().chars().rev().take(600).collect::<String>().chars().rev().collect::<String>())))
        }
    }

    /// Run a short command and return its stdout.
    pub fn exec(&self, script: &str) -> Result<String> {
        let child = self.command(script).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        self.finish(child, script)
    }

    /// Copy a local file to `remote` (relative to home). Written to `.part` and renamed.
    pub fn upload(&self, local: &Path, remote: &str) -> Result<()> {
        let f = std::fs::File::open(local)?;
        let script = format!("mkdir -p \"$(dirname {r})\" && cat > {p} && mv -f {p} {r}", r = sq(remote), p = sq(&format!("{remote}.part")));
        let child = self.command(&script).stdin(Stdio::from(f)).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        self.finish(child, "upload").map(|_| ())
    }

    pub fn upload_bytes(&self, bytes: &[u8], remote: &str) -> Result<()> {
        use std::io::Write;
        let script = format!("mkdir -p \"$(dirname {r})\" && cat > {p} && mv -f {p} {r}", r = sq(remote), p = sq(&format!("{remote}.part")));
        let mut child = self.command(&script).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        child.stdin.take().expect("stdin").write_all(bytes)?;
        self.finish(child, "upload").map(|_| ())
    }

    /// Copy `remote` to a local file (via `.part`, renamed when complete).
    pub fn download(&self, remote: &str, local: &Path) -> Result<()> {
        if let Some(d) = local.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = crate::wav::part_path(local);
        let f = std::fs::File::create(&tmp)?;
        let child = self.command(&format!("cat {}", sq(remote))).stdin(Stdio::null()).stdout(Stdio::from(f)).stderr(Stdio::piped()).spawn()?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Helper(format!("download {remote}: {}", String::from_utf8_lossy(&out.stderr).trim())));
        }
        std::fs::rename(&tmp, local)?;
        Ok(())
    }

    /// Start a long command with stdout and stderr piped.
    pub fn spawn(&self, script: &str) -> Result<Child> {
        Ok(self.command(script).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?)
    }

    /// Make sure the helper has the current script and every model. Uploads `razor_enhance.py`
    /// and `install.sh` when they changed and runs the installer (it fetches only what's
    /// missing). Checked once per `Helper`.
    pub fn ensure_ready(&self) -> Result<()> {
        let mut ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
        if *ready {
            return Ok(());
        }
        // A Windows checkout with autocrlf would give bash and python CRLF line ends.
        let (script, install) = (SCRIPT.replace("\r\n", "\n"), INSTALL.replace("\r\n", "\n"));
        let rev = fnv_hex(&format!("{script}\n{install}"));
        let have = self.exec(&format!("cat {} 2>/dev/null || true", sq(&self.path(".rev"))))?;
        if have.trim() != rev {
            self.upload_bytes(script.as_bytes(), &self.path("razor_enhance.py"))?;
            self.upload_bytes(install.as_bytes(), &self.path("install.sh"))?;
            self.exec(&format!(
                "RAZOR_ENHANCE_HOME=\"$HOME/{root}\" RAZOR_PYTHON=\"$HOME/{py}\" bash {inst} >/dev/null && echo {rev} > {revf}",
                root = self.cfg.root,
                py = self.cfg.python,
                inst = sq(&self.path("install.sh")),
                revf = sq(&self.path(".rev")),
            ))?;
        }
        let info = self.exec(&format!("{} {} info", sq(&self.cfg.python), sq(&self.path("razor_enhance.py"))))?;
        let line = info.lines().rev().find_map(|l| l.strip_prefix("RESULT ")).ok_or_else(|| Error::Helper(format!("bad info output: {info}")))?;
        let v: serde_json::Value = serde_json::from_str(line)?;
        let models = v.get("models").and_then(|m| m.as_object()).cloned().unwrap_or_default();
        if let Some((name, _)) = models.iter().find(|(_, ok)| ok.as_bool() != Some(true)) {
            return Err(Error::Helper(format!("helper is missing {name}; run helper/enhance/install.sh on it")));
        }
        *ready = true;
        Ok(())
    }

    /// Reads a child's stderr on a thread so a chatty process never blocks on a full pipe.
    pub fn drain_stderr(child: &mut Child) -> std::thread::JoinHandle<String> {
        let mut err = child.stderr.take();
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(e) = err.as_mut() {
                let _ = e.read_to_string(&mut s);
            }
            s
        })
    }
}
