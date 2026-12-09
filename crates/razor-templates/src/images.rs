//! Logos and other pictures for image fields. A template's image layer shows a file once it's
//! in the project's media; `import_image` puts a PNG or JPEG there without needing FFmpeg (it
//! reads the size from the file header).

use razor_core::{EditError, EditResult, MediaId, MediaInfo, MediaKind, Project, Rate, Time, VideoInfo};
use std::io::Read;

/// Width, height and whether the picture can be see-through, from a PNG or JPEG header.
pub fn image_size(path: &str) -> Option<(u32, u32, bool)> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = vec![0u8; 64 * 1024];
    let n = f.read(&mut head).ok()?;
    head.truncate(n);
    png_size(&head).or_else(|| jpeg_size(&head))
}

fn png_size(b: &[u8]) -> Option<(u32, u32, bool)> {
    if b.len() < 26 || &b[..8] != b"\x89PNG\r\n\x1a\n" || &b[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(b[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(b[20..24].try_into().ok()?);
    let color = b[25];
    // Gray+alpha, RGBA, or a palette (which may carry tRNS).
    Some((w, h, matches!(color, 3 | 4 | 6)))
}

fn jpeg_size(b: &[u8]) -> Option<(u32, u32, bool)> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = b[i + 1];
        if (0xC0..=0xCF).contains(&m) && m != 0xC4 && m != 0xC8 && m != 0xCC {
            let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
            let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
            return Some((w, h, false));
        }
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        i += 2 + len;
    }
    None
}

/// Media info for a still picture.
pub fn still_info(path: &str) -> Option<MediaInfo> {
    let (w, h, alpha) = image_size(path)?;
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    Some(MediaInfo {
        kind: MediaKind::Image,
        duration: Time::MAX,
        video: Some(VideoInfo { width: w, height: h, rate: Rate::FPS_30, codec: ext.clone(), has_alpha: alpha, bit_depth: 8, ..Default::default() }),
        audio: Vec::new(),
        container: ext,
        creation_time: None,
        timecode: None,
        file_size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
    })
}

/// Put a PNG or JPEG in the bin (or find it there).
pub fn import_image(p: &mut Project, path: &str) -> EditResult<MediaId> {
    if let Some((id, _)) = p.image_media(path) {
        return Ok(id);
    }
    let info = still_info(path).ok_or_else(|| EditError::Invalid(format!("{path} isn't a PNG or JPEG Razor can read")))?;
    p.import_media(path, info, None)
}
