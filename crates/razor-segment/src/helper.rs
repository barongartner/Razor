//! Talking to the render helper: ssh commands, file upload through ssh's stdin, a tar stream
//! back for results, and keeping the helper's copy of the segment runtime current.
//!
//! Same conventions as `F:\Space\Render Helper\helper.sh`: key `~/.ssh/render_helper`,
//! post-quantum key exchange only (needs Git's OpenSSH 10, Windows' own 9.5 can't), jobs in
//! `~/jobs/<name>` with `.job.sh`, `.log`, `.pid` and `.exit`, so the helper's screen shows a
//! segment job like any other render. Heavy work waits on `flock ~/razor-helper.lock`.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The helper runtime this build expects; uploaded when the helper's copy differs.
pub const SEGMENT_PY: &str = include_str!("../../../helper/segment/segment.py");
pub const SETUP_SH: &str = include_str!("../../../helper/segment/setup.sh");

#[derive(Clone, Debug)]
pub struct HelperConfig {
    pub host: String,
    pub user: String,
    /// Private key for the helper.
    pub key: PathBuf,
    /// OpenSSH client. Git's (OpenSSH 10) speaks the helper's post-quantum key exchange.
    pub ssh: PathBuf,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    /// Runtime folder on the helper, relative to its home: venv, models, segment.py.
    pub remote_root: String,
    /// Finished mattes land in `<cache_dir>/<key>/`.
    pub cache_dir: PathBuf,
    /// Local scratch for cut sources before upload.
    pub work_dir: PathBuf,
    /// Seconds between progress polls.
    pub poll_secs: f32,
    /// Helper job folders older than this many days get deleted when a new job starts.
    pub keep_days: u32,
}

impl HelperConfig {
    /// Settings for this PC: host from `F:\Space\Render Helper\helper.conf`, Git's ssh, the
    /// toolchain's FFmpeg, mattes under `<project cache>\Mattes`.
    pub fn detect(project_cache_dir: impl AsRef<Path>) -> HelperConfig {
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
        let ssh = [r"C:\Program Files\Git\usr\bin\ssh.exe", "/usr/bin/ssh"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("ssh"));
        let tool = |name: &str| {
            let p = PathBuf::from(format!(r"F:\Space\Razor\Toolchain\FFmpeg\bin\{name}.exe"));
            if p.is_file() { p } else { PathBuf::from(name) }
        };
        HelperConfig {
            host,
            user,
            key: PathBuf::from(home).join(".ssh").join("render_helper"),
            ssh,
            ffmpeg: tool("ffmpeg"),
            ffprobe: tool("ffprobe"),
            remote_root: "razor/segment".into(),
            cache_dir: project_cache_dir.as_ref().join("Mattes"),
            work_dir: PathBuf::from(r"F:\Space\Razor\Segment\Work"),
            poll_secs: 1.5,
            keep_days: 7,
        }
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

    /// Run a shell command on the helper and return its stdout. Fails on a non-zero exit.
    pub fn run(&self, cmd: &str) -> io::Result<String> {
        let out = self.ssh_cmd().arg(cmd).stdin(Stdio::null()).output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "helper command failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Run a command with `data` on its stdin (upload: `cat > file`).
    pub fn run_with_input(&self, cmd: &str, mut data: impl Read) -> io::Result<String> {
        let mut child = self.ssh_cmd().arg(cmd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        {
            let mut stdin = child.stdin.take().expect("piped");
            io::copy(&mut data, &mut stdin)?;
            stdin.flush()?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "helper command failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Copy a local file to a path on the helper (relative to its home).
    pub fn upload(&self, local: &Path, remote: &str) -> io::Result<()> {
        let f = std::fs::File::open(local)?;
        self.run_with_input(&format!("cat > {remote}.part && mv {remote}.part {remote}"), io::BufReader::new(f))?;
        Ok(())
    }

    pub fn upload_bytes(&self, bytes: &[u8], remote: &str) -> io::Result<()> {
        self.run_with_input(&format!("cat > {remote}.part && mv {remote}.part {remote}"), bytes)?;
        Ok(())
    }

    /// Copy every file in a helper folder into `dest` (created). Returns the file count.
    pub fn download_dir(&self, remote_dir: &str, dest: &Path) -> io::Result<usize> {
        std::fs::create_dir_all(dest)?;
        let mut child: Child = self
            .ssh_cmd()
            .arg(format!("tar -C {remote_dir} --format=ustar -cf - ."))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let n = untar(io::BufReader::with_capacity(1 << 20, child.stdout.take().expect("piped")), dest);
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!("download failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
        }
        n
    }

    /// Make sure the helper has this build's segment.py and setup.sh, a venv and the models.
    /// The first run on a fresh helper installs everything (a couple of minutes).
    pub fn ensure_runtime(&self) -> io::Result<()> {
        let root = &self.remote_root;
        let py = SEGMENT_PY.replace("\r\n", "\n");
        let sh = SETUP_SH.replace("\r\n", "\n");
        let want = format!("{}  {}", sha256_hex(py.as_bytes()), sha256_hex(sh.as_bytes()));
        let check = format!(
            "mkdir -p {root} && cd {root} && echo \"$(sha256sum segment.py 2>/dev/null | cut -d' ' -f1)  $(sha256sum setup.sh 2>/dev/null | cut -d' ' -f1)\" && \
             (test -x venv/bin/python && test -s models/rvm_mobilenetv3_fp32.onnx && test -s models/mobile_sam_image_encoder.onnx && test -s models/sam_mask_decoder_multi.onnx && echo ok || echo missing)"
        );
        let out = self.run(&check)?;
        let mut lines = out.lines();
        let have = lines.next().unwrap_or("").trim().to_string();
        let ready = lines.next().unwrap_or("").trim() == "ok";
        if have != want {
            self.upload_bytes(py.as_bytes(), &format!("{root}/segment.py"))?;
            self.upload_bytes(sh.as_bytes(), &format!("{root}/setup.sh"))?;
        }
        if !ready {
            self.run(&format!("bash {root}/setup.sh"))?;
        }
        Ok(())
    }
}

/// Hide the console window ssh and ffmpeg would flash when Razor.exe (a GUI app) runs them.
pub(crate) fn no_window(c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = c;
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Unpack a ustar stream of plain files into `dest`. Only flat names are accepted (no folders,
/// no `..`), which is all the helper ever sends. Returns the number of files written.
pub fn untar(mut r: impl Read, dest: &Path) -> io::Result<usize> {
    let mut hdr = [0u8; 512];
    let mut files = 0;
    loop {
        if let Err(e) = r.read_exact(&mut hdr) {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                break;
            }
            return Err(e);
        }
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let field = |a: usize, b: usize| {
            let s = &hdr[a..b];
            let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
            String::from_utf8_lossy(&s[..end]).into_owned()
        };
        let size = u64::from_str_radix(field(124, 136).trim(), 8).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad tar size"))?;
        let kind = hdr[156];
        let mut name = field(0, 100);
        let prefix = field(345, 500);
        if !prefix.is_empty() {
            name = format!("{prefix}/{name}");
        }
        let name = name.trim_start_matches("./").to_string();
        let padded = size.div_ceil(512) * 512;
        let is_file = kind == b'0' || kind == 0;
        if is_file && !name.is_empty() {
            if name.contains('/') || name.contains('\\') || name.contains("..") || name.contains(':') {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected path in tar: {name}")));
            }
            let mut f = io::BufWriter::new(std::fs::File::create(dest.join(&name))?);
            let copied = io::copy(&mut (&mut r).take(size), &mut f)?;
            if copied != size {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tar stream ended early"));
            }
            f.flush()?;
            files += 1;
            io::copy(&mut (&mut r).take(padded - size), &mut io::sink())?;
        } else {
            io::copy(&mut (&mut r).take(padded), &mut io::sink())?;
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_entry(name: &str, data: &[u8], kind: u8) -> Vec<u8> {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        let size = format!("{:011o}\0", data.len());
        h[124..136].copy_from_slice(size.as_bytes());
        h[156] = kind;
        h[257..263].copy_from_slice(b"ustar\0");
        let mut v = h.to_vec();
        v.extend_from_slice(data);
        v.resize(v.len().div_ceil(512) * 512, 0);
        v
    }

    #[test]
    fn untar_flat_files() {
        let dir = std::env::temp_dir().join(format!("razor-segment-untar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut t = tar_entry("./", b"", b'5');
        t.extend(tar_entry("./1.png", &[1, 2, 3], b'0'));
        t.extend(tar_entry("./manifest.json", &vec![b'x'; 700], b'0'));
        t.extend([0u8; 1024]);
        assert_eq!(untar(&t[..], &dir).unwrap(), 2);
        assert_eq!(std::fs::read(dir.join("1.png")).unwrap(), vec![1, 2, 3]);
        assert_eq!(std::fs::read(dir.join("manifest.json")).unwrap().len(), 700);
        // Paths that climb out are refused.
        let evil = tar_entry("../x", b"a", b'0');
        assert!(untar(&evil[..], &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_scripts_are_embedded() {
        assert!(SEGMENT_PY.contains("def run_person"));
        assert!(SETUP_SH.contains("fetch-models"));
    }
}
