//! Small FFmpeg helpers shared by the decoders: init, errors, timestamp math, stable hashing.

use anyhow::{Result, anyhow};
use ffmpeg_next::ffi;
use razor_core::{FLICKS_PER_SECOND, Time};
use std::ffi::CStr;
use std::path::Path;
use std::sync::Once;

static INIT: Once = Once::new();

/// Quiets FFmpeg's logging. Expected failures (a hardware decoder refusing a codec before the
/// software fallback) log at error level, so only fatal messages print unless the environment
/// variable RAZOR_FFMPEG_LOG asks for more (error, warning, info, verbose, debug). Safe to call
/// any number of times.
pub fn ensure_init() {
    INIT.call_once(|| {
        let level = match std::env::var("RAZOR_FFMPEG_LOG").unwrap_or_default().to_ascii_lowercase().as_str() {
            "error" => ffi::AV_LOG_ERROR,
            "warning" => ffi::AV_LOG_WARNING,
            "info" => ffi::AV_LOG_INFO,
            "verbose" => ffi::AV_LOG_VERBOSE,
            "debug" => ffi::AV_LOG_DEBUG,
            _ => ffi::AV_LOG_FATAL,
        };
        unsafe { ffi::av_log_set_level(level) };
    });
}

/// Turns a negative FFmpeg return code into an error naming the call.
pub(crate) fn check(ret: i32, what: &str) -> Result<i32> {
    if ret < 0 { Err(anyhow!("{what}: {}", av_err(ret))) } else { Ok(ret) }
}

pub(crate) fn av_err(ret: i32) -> String {
    ffmpeg_next::Error::from(ret).to_string()
}

/// AVERROR(EAGAIN). EAGAIN is 11 on Windows (MSVCRT and mingw) and Linux.
pub(crate) const EAGAIN: i32 = -11;
pub(crate) const AVERROR_EOF: i32 = -0x2046_4F45; // FFERRTAG('E','O','F',' ')
pub(crate) const AVERROR_INVALIDDATA: i32 = -0x4144_4E49; // FFERRTAG('I','N','D','A')

pub(crate) fn cstr(p: *const std::os::raw::c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

pub(crate) fn path_cstring(path: &Path) -> Result<std::ffi::CString> {
    // FFmpeg on Windows takes UTF-8 paths and converts them to wide strings itself.
    let s = path.to_str().ok_or_else(|| anyhow!("path is not valid UTF-8: {}", path.display()))?;
    Ok(std::ffi::CString::new(s)?)
}

/// Stream timestamp to flicks, rounding up. Paired with `time_to_ts` (rounding down) a
/// timestamp survives the round trip exactly, so "frame pts <= requested time" never flips.
pub(crate) fn ts_to_time(ts: i64, tb: ffi::AVRational) -> Time {
    let n = ts as i128 * tb.num as i128 * FLICKS_PER_SECOND as i128;
    let d = tb.den as i128;
    Time(div_ceil(n, d) as i64)
}

/// Flicks to a stream timestamp, rounding down.
pub(crate) fn time_to_ts(t: Time, tb: ffi::AVRational) -> i64 {
    let n = t.0 as i128 * tb.den as i128;
    let d = tb.num as i128 * FLICKS_PER_SECOND as i128;
    n.div_euclid(d) as i64
}

fn div_ceil(n: i128, d: i128) -> i128 {
    -((-n).div_euclid(d))
}

/// FNV-1a 64. Stable across Rust versions and runs, unlike `DefaultHasher`, so it can name
/// files on disk.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Identity of a media file for cache and proxy names: its absolute path, size and modified
/// time. A changed or replaced file gets a new key, so stale caches are never used.
pub fn media_key(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let meta = std::fs::metadata(path).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let s = format!("{}|{size}|{mtime}", abs.to_string_lossy().to_lowercase());
    format!("{:016x}", fnv1a(s.as_bytes()))
}

/// Write a file atomically: temp file next to it, then rename over.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", path.extension().and_then(|e| e.to_str()).unwrap_or("")));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_round_trip() {
        for tb in [(1, 600), (1, 15360), (1, 90000), (1001, 30000), (1, 1000), (1, 44100), (1, 1)] {
            let tb = ffi::AVRational { num: tb.0, den: tb.1 };
            for ts in [-5i64, 0, 1, 2, 3, 7, 511, 512, 1_000_003, 123_456_789] {
                assert_eq!(time_to_ts(ts_to_time(ts, tb), tb), ts, "tb {}/{} ts {ts}", tb.num, tb.den);
            }
        }
    }

    #[test]
    fn exact_frames() {
        let tb = ffi::AVRational { num: 1, den: 15360 };
        assert_eq!(ts_to_time(512, tb), razor_core::Time::from_frames(1, razor_core::Rate::FPS_30));
        assert_eq!(time_to_ts(razor_core::Time::from_frames(30, razor_core::Rate::FPS_30), tb), 15360);
    }

    #[test]
    fn error_tags() {
        assert_eq!(av_err(AVERROR_EOF), ffmpeg_next::Error::Eof.to_string());
        assert_eq!(av_err(AVERROR_INVALIDDATA), ffmpeg_next::Error::InvalidData.to_string());
    }
}
