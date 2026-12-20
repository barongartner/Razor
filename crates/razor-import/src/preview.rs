//! Quick previews for the import window: a small copy of a clip (short side 360 px, 30 fps at
//! most, low bitrate) made with ffmpeg and kept in a cache, so clicking a clip that only lives
//! in iCloud plays at once.
//!
//! iCloud for Windows only hands out the full original, and slowly: it downloads the HEVC
//! original and converts it to H.264 first, several seconds a clip. Apple's own small versions
//! are only on Apple's servers behind an Apple ID sign-in. So the import window makes these
//! ahead of time for the clips on screen, and gives each original back to iCloud afterwards
//! when it was cloud-only before, so browsing doesn't fill the disk. Imports still copy the
//! original.

use crate::hash::Cancelled;
use crate::{cloud, CancelToken};
use anyhow::Context as _;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How big the cache may get before the oldest previews go.
pub const CACHE_CAP: u64 = 3 << 30;

pub struct PreviewCache {
    dir: PathBuf,
    ffmpeg: PathBuf,
}

/// The cache name for a clip: its path and size. A placeholder iCloud hasn't sent yet shows an
/// estimated size; the first download sets the real one, which stays while the file goes back
/// and forth between the cloud and the disk. So previews are named after the download, and an
/// edit on the phone (a new size) gets a new preview.
pub fn key(path: &Path) -> Option<String> {
    let size = std::fs::metadata(path).ok()?.len();
    let mut h = crate::hash::Hasher::default();
    h.update(path.to_string_lossy().to_lowercase().as_bytes());
    h.update(&size.to_le_bytes());
    Some(h.finish().trim_start_matches("xxh3-128:").to_string())
}

/// ffmpeg.exe beside Razor.exe, else the main PC's toolchain copy, else on PATH.
pub fn find_ffmpeg() -> Option<PathBuf> {
    let mut tries = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        tries.push(exe.with_file_name("ffmpeg.exe"));
    }
    tries.push(PathBuf::from(r"F:\Space\Razor\Toolchain\FFmpeg\bin\ffmpeg.exe"));
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            tries.push(d.join("ffmpeg.exe"));
            tries.push(d.join("ffmpeg"));
        }
    }
    tries.into_iter().find(|p| p.is_file())
}

/// The ffmpeg arguments for one preview. The short side goes to 360 px (vertical clips stay
/// vertical: ffmpeg turns iPhone clips upright before scaling), a keyframe every 30 frames so
/// the preview scrubs, mono sound, and the index at the front so it opens at once.
pub fn ffmpeg_args(input: &Path, output: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = ["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"].iter().map(OsString::from).collect();
    a.push(input.as_os_str().to_owned());
    for s in [
        "-map", "0:v:0", "-map", "0:a:0?", "-vf", "scale=360:360:force_original_aspect_ratio=increase:force_divisible_by=2", "-fpsmax", "30", "-c:v", "libx264", "-preset", "veryfast",
        "-crf", "30", "-pix_fmt", "yuv420p", "-g", "30", "-threads", "2", "-c:a", "aac", "-b:a", "64k", "-ac", "1", "-movflags", "+faststart", "-f", "mp4",
    ] {
        a.push(s.into());
    }
    a.push(output.as_os_str().to_owned());
    a
}

impl PreviewCache {
    /// None when there's no ffmpeg to make previews with.
    pub fn new(dir: PathBuf) -> Option<PreviewCache> {
        Some(PreviewCache { dir, ffmpeg: find_ffmpeg()? })
    }

    pub fn with_ffmpeg(dir: PathBuf, ffmpeg: PathBuf) -> PreviewCache {
        PreviewCache { dir, ffmpeg }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The preview of `path`, when one was made before.
    pub fn cached(&self, path: &Path) -> Option<PathBuf> {
        let p = self.dir.join(format!("{}.mp4", key(path)?));
        p.is_file().then_some(p)
    }

    /// Make the preview of `path`: download it if it only lives in the cloud (with at most
    /// `retries` retries), shrink it with ffmpeg, then give the original back to the cloud if it
    /// was cloud-only.
    pub fn make(&self, path: &Path, cancel: &CancelToken, retries: usize) -> anyhow::Result<PathBuf> {
        if let Some(p) = self.cached(path) {
            return Ok(p);
        }
        std::fs::create_dir_all(&self.dir)?;
        let was_cloud = cloud::is_cloud_only(path);
        cloud::download_with(path, cancel, &mut |_| {}, retries)?;
        let key = key(path).with_context(|| format!("can't read {}", path.display()))?;
        let part = self.dir.join(format!("{key}.part"));
        let out = self.dir.join(format!("{key}.mp4"));
        let made = self.run_ffmpeg(path, &part, cancel);
        if was_cloud {
            cloud::release(path, Duration::from_secs(10));
        }
        if let Err(e) = made {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        std::fs::rename(&part, &out)?;
        Ok(out)
    }

    fn run_ffmpeg(&self, input: &Path, output: &Path, cancel: &CancelToken) -> anyhow::Result<()> {
        let mut cmd = std::process::Command::new(&self.ffmpeg);
        cmd.args(ffmpeg_args(input, output)).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW and BELOW_NORMAL_PRIORITY_CLASS: no console, and the editor stays smooth.
            cmd.creation_flags(0x0800_0000 | 0x0000_4000);
        }
        let mut child = cmd.spawn().with_context(|| format!("couldn't start {}", self.ffmpeg.display()))?;
        let mut stderr = child.stderr.take();
        let reader = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(e) = stderr.as_mut() {
                let _ = std::io::Read::read_to_string(e, &mut s);
            }
            s
        });
        loop {
            if cancel.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Cancelled.into());
            }
            if let Some(status) = child.try_wait()? {
                let err = reader.join().unwrap_or_default();
                if status.success() {
                    return Ok(());
                }
                let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no message").trim().to_string();
                anyhow::bail!("ffmpeg couldn't make a preview of {}: {last}", input.display());
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// Delete the oldest previews while the cache is over `cap` bytes, down to 80% of it.
    pub fn trim(&self, cap: u64) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                (m.is_file()).then(|| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), e.path()))
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= cap {
            return;
        }
        files.sort();
        for (_, len, p) in files {
            if total <= cap / 10 * 8 {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("razor-preview-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn keys_follow_the_path_and_the_size() {
        let d = scratch("keys");
        let a = d.join("IMG_0001.MOV");
        std::fs::write(&a, b"one").unwrap();
        let k1 = key(&a).unwrap();
        assert_eq!(key(&d.join("IMG_0002.MOV")), None, "a missing file has no key");
        std::fs::write(&a, b"one, edited").unwrap();
        assert_ne!(key(&a).unwrap(), k1, "an edit changes the size, so the preview is made again");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn previews_are_small_upright_and_open_fast() {
        let a: Vec<String> = ffmpeg_args(Path::new("in.MOV"), Path::new("out.part")).iter().map(|s| s.to_string_lossy().into_owned()).collect();
        let at = |flag: &str| a.iter().position(|x| x == flag).map(|i| a[i + 1].as_str());
        assert_eq!(at("-i"), Some("in.MOV"));
        assert!(at("-vf").unwrap().contains("force_original_aspect_ratio=increase"), "the short side is 360, not the height");
        assert_eq!(at("-fpsmax"), Some("30"));
        assert_eq!(at("-movflags"), Some("+faststart"));
        assert_eq!(at("-f"), Some("mp4"), "the .part name doesn't say mp4");
        assert_eq!(a.last().map(|s| s.as_str()), Some("out.part"));
        // Only the first video and (if there is one) the first sound: iPhone clips carry a
        // spatial audio track FFmpeg can't decode.
        assert!(a.windows(2).any(|w| w[0] == "-map" && w[1] == "0:a:0?"));
    }

    #[test]
    fn the_cache_trims_its_oldest_previews() {
        let d = scratch("trim");
        let c = PreviewCache::with_ffmpeg(d.clone(), PathBuf::from("ffmpeg"));
        for i in 0..10 {
            let p = d.join(format!("{i}.mp4"));
            std::fs::write(&p, vec![0u8; 100]).unwrap();
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + i as u64);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        }
        c.trim(2000);
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 10, "under the cap: nothing goes");
        c.trim(500);
        let left: Vec<String> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left.len(), 4, "down to 80% of the cap");
        assert!(left.contains(&"9.mp4".to_string()) && !left.contains(&"0.mp4".to_string()), "the oldest went first");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Makes a real preview of a cloud-only clip and checks it went back to the cloud:
    /// `RAZOR_PREVIEW_CLIP=<a file Explorer shows with the cloud icon> cargo test -p razor-import preview -- --ignored`.
    #[test]
    #[ignore]
    fn makes_a_preview_and_gives_the_original_back() {
        let Some(f) = std::env::var_os("RAZOR_PREVIEW_CLIP").map(PathBuf::from) else { return };
        let was_cloud = cloud::is_cloud_only(&f);
        let d = scratch("real");
        let c = PreviewCache::new(d.clone()).expect("ffmpeg on PATH");
        let t = std::time::Instant::now();
        let p = c.make(&f, &CancelToken::new(), 3).unwrap();
        let size = std::fs::metadata(&p).unwrap().len();
        eprintln!("preview {} bytes in {:.1} s (original {} bytes)", size, t.elapsed().as_secs_f64(), std::fs::metadata(&f).unwrap().len());
        assert!(size > 1000 && size < std::fs::metadata(&f).unwrap().len(), "a small, real file");
        assert_eq!(c.cached(&f), Some(p), "found again next time");
        if was_cloud {
            assert!(cloud::is_cloud_only(&f), "the original went back to iCloud");
        }
    }
}
