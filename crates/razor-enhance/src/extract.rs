//! Cuts just the audio a job needs out of a media file, on this PC, with the ffmpeg CLI: one
//! audio stream, one source range, decoded to 48 kHz float32 WAV. Video is never decoded or
//! copied, so a job sends the helper a few MB instead of the whole file.

use crate::cache::CACHE_RATE;
use crate::helper::quiet;
use crate::wav::Audio;
use crate::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// ffmpeg to use: Razor's toolchain copy when it's there, else whatever is on PATH.
pub fn default_ffmpeg() -> PathBuf {
    let t = PathBuf::from(r"F:\Space\Razor\Toolchain\FFmpeg\bin\ffmpeg.exe");
    if t.is_file() { t } else { PathBuf::from("ffmpeg") }
}

/// Decode source frames `[start, start + frames)` (48 kHz frame numbers, source time 0 = the
/// start of the file) of container stream `stream` into `out` as 48 kHz float32 with `channels`
/// channels. The result always has exactly `frames` frames: past the end of the stream is
/// silence. Runs ffmpeg at below-normal priority.
pub fn extract(ffmpeg: &Path, src: &Path, stream: u32, start: i64, frames: i64, channels: u16, out: &Path) -> Result<Audio> {
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    let ss = format!("{:.6}", start.max(0) as f64 / CACHE_RATE as f64);
    let t = format!("{:.6}", frames as f64 / CACHE_RATE as f64 + 0.05);
    let mut c = Command::new(ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "error", "-y", "-ss", &ss, "-t", &t, "-i"])
        .arg(src)
        .args(["-map", &format!("0:{stream}"), "-vn", "-sn", "-dn", "-ac", &channels.to_string(), "-ar", &CACHE_RATE.to_string()])
        .args(["-af", "aresample=first_pts=0", "-c:a", "pcm_f32le", "-f", "wav"])
        .arg(out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    quiet(&mut c, true);
    let o = c.output().map_err(|e| Error::Ffmpeg(format!("can't run {}: {e}", ffmpeg.display())))?;
    if !o.status.success() {
        return Err(Error::Ffmpeg(String::from_utf8_lossy(&o.stderr).trim().to_string()));
    }
    let mut a = Audio::read(out)?;
    a.fit(frames.max(0) as usize);
    // Rewrite at the exact length so what the helper gets lines up with the cache grid.
    a.write(out)?;
    Ok(a)
}
