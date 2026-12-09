//! Just enough WAV reading to check what came back from the helper and describe it to the bin
//! without FFmpeg: format, channels, rate, length.

use razor_core::{MediaInfo, Time};
use std::io::Read;
use std::path::Path;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    /// 1 = PCM, 3 = float.
    pub format: u16,
    pub frames: u64,
}

impl WavInfo {
    pub fn duration(&self) -> Time {
        Time::from_samples(self.frames as i64, self.sample_rate)
    }
    pub fn codec(&self) -> String {
        match (self.format, self.bits) {
            (3, 32) => "pcm_f32le".into(),
            (3, 64) => "pcm_f64le".into(),
            (_, 8) => "pcm_u8".into(),
            (_, b) => format!("pcm_s{b}le"),
        }
    }
}

fn u16le(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}
fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Parse a RIFF/WAVE header from the start of a file (`fmt ` and `data` chunks).
pub fn parse(bytes: &[u8]) -> Result<WavInfo, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let mut i = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let size = u32le(&bytes[i + 4..i + 8]) as usize;
        let body = i + 8;
        if id == b"fmt " {
            if body + 16 > bytes.len() {
                return Err("short fmt chunk".into());
            }
            let b = &bytes[body..];
            let mut format = u16le(&b[0..2]);
            // WAVE_FORMAT_EXTENSIBLE: the real format is the sub-format GUID's first two bytes.
            if format == 0xFFFE && size >= 40 && body + 26 <= bytes.len() {
                format = u16le(&b[24..26]);
            }
            fmt = Some((format, u16le(&b[2..4]), u32le(&b[4..8]), u16le(&b[14..16])));
        } else if id == b"data" {
            let (format, channels, sample_rate, bits) = fmt.ok_or("data before fmt")?;
            if channels == 0 || sample_rate == 0 || bits == 0 {
                return Err("bad fmt chunk".into());
            }
            let frame_bytes = channels as u64 * bits.div_ceil(8) as u64;
            // ffmpeg writes a placeholder size when it can't seek; take what the file holds then.
            let size = if size == 0 || size == u32::MAX as usize { (bytes.len() - body) as u64 } else { size as u64 };
            return Ok(WavInfo { sample_rate, channels, bits, format, frames: size / frame_bytes });
        }
        i = body + size + (size & 1);
    }
    Err("no data chunk".into())
}

/// Read a WAV file's header (the first 64 KB is plenty; the data size comes from the header).
pub fn read(path: &Path) -> Result<WavInfo, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut head = vec![0u8; 65536];
    let mut n = 0;
    while n < head.len() {
        match f.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    head.truncate(n);
    let mut info = parse(&head)?;
    // A header that claims more than the file holds (cut-off download) is an error.
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    let frame_bytes = info.channels as u64 * info.bits.div_ceil(8) as u64;
    let max_frames = len.saturating_sub(44) / frame_bytes;
    if info.frames > max_frames + 1 {
        return Err(format!("{} is cut off ({} of {} frames)", path.display(), max_frames, info.frames));
    }
    info.frames = info.frames.min(max_frames);
    Ok(info)
}

/// What `Project::add_voiceover` / `import_media` need to know about a WAV.
pub fn media_info(path: &Path) -> Result<MediaInfo, String> {
    let w = read(path)?;
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    Ok(MediaInfo::audio_file(w.duration(), w.sample_rate, w.channels, &w.codec(), "wav", size))
}

#[cfg(test)]
pub(crate) fn write_test_wav(path: &Path, secs: f64, sample_rate: u32) {
    let frames = (secs * sample_rate as f64) as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + frames * 2).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&sample_rate.to_le_bytes());
    b.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(frames * 2).to_le_bytes());
    for i in 0..frames {
        let v = ((i as f64 * 0.05).sin() * 8000.0) as i16;
        b.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_headers() {
        let dir = crate::test_dir("wav");
        let p = dir.join("t.wav");
        write_test_wav(&p, 1.5, 48000);
        let w = read(&p).unwrap();
        assert_eq!((w.sample_rate, w.channels, w.bits, w.format, w.frames), (48000, 1, 16, 1, 72000));
        assert_eq!(w.duration(), Time::from_secs(1.5));
        let m = media_info(&p).unwrap();
        assert_eq!(m.kind, razor_core::MediaKind::Audio);
        assert_eq!(m.audio[0].codec, "pcm_s16le");
        assert_eq!(m.duration, Time::from_secs(1.5));
        // A cut-off file is caught.
        let bytes = std::fs::read(&p).unwrap();
        std::fs::write(&p, &bytes[..bytes.len() / 2]).unwrap();
        assert!(read(&p).is_err());
        assert!(parse(b"RIFF....WAVX").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
