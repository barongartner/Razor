//! The matte files the compositor samples.
//!
//! A finished matte is a folder in the project cache, `<cache_dir>\Mattes\<key>\`:
//!
//! - `manifest.json`: [`MatteManifest`].
//! - `1.png`, `2.png`, ... one 8-bit grayscale PNG per source frame in the range, in order
//!   (`manifest.frame_times[i]` is the source time of `{i + 1}.png`). 255 is fully inside the
//!   mask, 0 fully outside.
//!
//! Every frame is upright (the media's rotation is already applied) and covers the whole
//! picture, at `width` x `height` (the source size, capped at 1920 on the long side). Sample it
//! with the same normalized coordinates as the layer's upright source picture, so proxies and
//! scaled layers line up for free.
//!
//! Frames are keyed to source (media) time, not timeline time, so a matte keeps working when the
//! clip is moved, trimmed or slipped inside the range: the compositor takes the layer's source
//! time (`LayerSource::Media { time }`, or [`MatteSet::frame_at_local`] from item-local time) and
//! asks [`MatteSet::frame_at`] for the frame. Source time follows razor-core's convention: 0 is
//! the first frame of the media's video stream (pts minus the stream's start time).
//!
//! The folder name is the cache key (see [`crate::key`]): media id, source range in
//! milliseconds, kind, a hash of everything that made the raw matte and a hash of the refine.

use razor_core::{Item, MatteKind, MatteRefine, Rate, Time};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "manifest.json";
pub const FORMAT: &str = "razor-matte";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatteManifest {
    /// Always "razor-matte".
    pub format: String,
    pub version: u32,
    /// The folder's cache key.
    pub key: String,
    pub kind: MatteKind,
    #[serde(default)]
    pub media_path: String,
    pub width: u32,
    pub height: u32,
    /// Degrees clockwise that were applied to make the frames upright.
    #[serde(default)]
    pub rotation: i32,
    /// Source range asked for.
    pub start: Time,
    pub end: Time,
    pub rate: Rate,
    /// Source time of each frame, ascending.
    pub frame_times: Vec<Time>,
    /// File name pattern, `{n}.png` with n starting at 1.
    pub files: String,
    /// Refinement baked into the frames.
    #[serde(default)]
    pub refine: MatteRefine,
    /// The object prompt as the helper received it (None for person mattes).
    #[serde(default)]
    pub prompt: Option<serde_json::Value>,
    /// Timings and counts from the helper: model seconds per frame, peak memory, flicker.
    #[serde(default)]
    pub stats: serde_json::Value,
}

/// An opened matte folder.
#[derive(Clone, Debug)]
pub struct MatteSet {
    pub dir: PathBuf,
    pub manifest: MatteManifest,
}

/// One decoded matte frame, 8-bit, row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct MatteFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl MatteFrame {
    /// Bilinear sample at normalized (u, v), 0..1.
    pub fn sample(&self, u: f64, v: f64) -> f32 {
        let (w, h) = (self.width as usize, self.height as usize);
        let x = (u * w as f64 - 0.5).clamp(0.0, (w - 1) as f64);
        let y = (v * h as f64 - 0.5).clamp(0.0, (h - 1) as f64);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
        let p = |x: usize, y: usize| self.data[y * w + x] as f32 / 255.0;
        let top = p(x0, y0) * (1.0 - fx) + p(x1, y0) * fx;
        let bot = p(x0, y1) * (1.0 - fx) + p(x1, y1) * fx;
        top * (1.0 - fy) + bot * fy
    }
    /// Mean of the whole frame, 0..1 (how much of the picture is inside the mask).
    pub fn coverage(&self) -> f64 {
        if self.data.is_empty() {
            return 0.0;
        }
        self.data.iter().map(|&v| v as u64).sum::<u64>() as f64 / (255.0 * self.data.len() as f64)
    }
}

impl MatteSet {
    pub fn open(dir: impl AsRef<Path>) -> io::Result<MatteSet> {
        let dir = dir.as_ref().to_path_buf();
        let text = std::fs::read_to_string(dir.join(MANIFEST))?;
        let manifest: MatteManifest = serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if manifest.format != FORMAT {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("not a matte folder: format {}", manifest.format)));
        }
        Ok(MatteSet { dir, manifest })
    }

    /// Open and check every frame file is there.
    pub fn open_checked(dir: impl AsRef<Path>) -> io::Result<MatteSet> {
        let m = MatteSet::open(dir)?;
        for i in 0..m.len() {
            if !m.frame_path(i).is_file() {
                return Err(io::Error::new(io::ErrorKind::NotFound, format!("matte frame {} missing", i + 1)));
            }
        }
        Ok(m)
    }

    pub fn len(&self) -> usize {
        self.manifest.frame_times.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Matte frame shown at source time `t`: the last frame starting at or before `t` (a
    /// quarter frame of slack for rounding), like a decoder holding a frame until the next one.
    /// None outside the matte's range; treat that as "nothing masked" (the clip was extended
    /// past what was analysed), or use [`MatteSet::frame_at_clamped`] to hold the end frames.
    pub fn frame_at(&self, t: Time) -> Option<usize> {
        let times = &self.manifest.frame_times;
        let (first, last) = (*times.first()?, *times.last()?);
        let frame = self.manifest.rate.frame_duration();
        let slack = Time(frame.0 / 4);
        if t + slack < first || t >= last + frame {
            return None;
        }
        let i = times.partition_point(|&ft| ft <= t + slack);
        Some(i.saturating_sub(1))
    }

    /// Like `frame_at`, but holds the first or last frame outside the range.
    pub fn frame_at_clamped(&self, t: Time) -> Option<usize> {
        let times = &self.manifest.frame_times;
        if times.is_empty() {
            return None;
        }
        Some(self.frame_at(t).unwrap_or(if t < times[0] { 0 } else { times.len() - 1 }))
    }

    /// Frame for an item at item-local time (after speed, reverse and remapping).
    pub fn frame_at_local(&self, item: &Item, local: Time) -> Option<usize> {
        self.frame_at(item.source_time(local)?)
    }

    pub fn frame_path(&self, i: usize) -> PathBuf {
        self.dir.join(self.manifest.files.replace("{n}", &(i + 1).to_string()))
    }

    /// Decode frame `i`.
    pub fn load(&self, i: usize) -> io::Result<MatteFrame> {
        load_png_gray(&self.frame_path(i))
    }
}

/// Read an 8-bit PNG as one gray channel (the first channel of color files).
pub fn load_png_gray(path: &Path) -> io::Result<MatteFrame> {
    let f = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut dec = png::Decoder::new(f);
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().map_err(bad)?;
    let size = reader.output_buffer_size().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "png too big"))?;
    let mut buf = vec![0u8; size];
    let info = reader.next_frame(&mut buf).map_err(bad)?;
    let (w, h) = (info.width as usize, info.height as usize);
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => 3,
    };
    let data = if channels == 1 && info.line_size == w {
        buf.truncate(w * h);
        buf
    } else {
        let mut out = Vec::with_capacity(w * h);
        for row in buf.chunks(info.line_size).take(h) {
            out.extend(row.chunks(channels).take(w).map(|px| px[0]));
        }
        out
    };
    Ok(MatteFrame { width: info.width, height: info.height, data })
}

/// Write an 8-bit gray PNG (tests and tools; the helper writes the real ones).
pub fn save_png_gray(path: &Path, frame: &MatteFrame) -> io::Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(f, frame.width, frame.height);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(bad)?;
    w.write_image_data(&frame.data).map_err(bad)?;
    Ok(())
}

fn bad(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{ItemKind, Label, MediaId, Speed, Stream};

    fn fake_set(dir: &Path, n: usize, rate: Rate, start: Time) -> MatteSet {
        std::fs::create_dir_all(dir).unwrap();
        let fd = rate.frame_duration();
        let times: Vec<Time> = (0..n as i64).map(|i| start + Time(fd.0 * i)).collect();
        for i in 0..n {
            // Frame i: left i*10 percent white.
            let (w, h) = (20u32, 10u32);
            let data = (0..h).flat_map(|_| (0..w).map(move |x| if (x as usize) < i * 2 { 255 } else { 0 })).collect();
            save_png_gray(&dir.join(format!("{}.png", i + 1)), &MatteFrame { width: w, height: h, data }).unwrap();
        }
        let m = MatteManifest {
            format: FORMAT.into(),
            version: 1,
            key: "test".into(),
            kind: MatteKind::Person,
            media_path: String::new(),
            width: 20,
            height: 10,
            rotation: 0,
            start,
            end: start + Time(fd.0 * n as i64),
            rate,
            frame_times: times,
            files: "{n}.png".into(),
            refine: MatteRefine::default(),
            prompt: None,
            stats: serde_json::Value::Null,
        };
        std::fs::write(dir.join(MANIFEST), serde_json::to_string(&m).unwrap()).unwrap();
        MatteSet::open_checked(dir).unwrap()
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("razor-segment-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn frame_lookup_by_source_time() {
        let d = tmp("lookup");
        let rate = Rate::FPS_29_97;
        let start = Time::from_secs(2.0).round_frame(rate);
        let set = fake_set(&d, 10, rate, start);
        let fd = rate.frame_duration();
        assert_eq!(set.frame_at(start), Some(0));
        assert_eq!(set.frame_at(start + Time(fd.0 * 3)), Some(3));
        // Mid-frame holds the frame that started before it.
        assert_eq!(set.frame_at(start + Time(fd.0 * 3 + fd.0 / 2)), Some(3));
        // A few flicks early still lands on the frame (rounding slack).
        assert_eq!(set.frame_at(start + Time(fd.0 * 5 - 100)), Some(5));
        assert_eq!(set.frame_at(start - fd), None);
        assert_eq!(set.frame_at(start + Time(fd.0 * 11)), None);
        assert_eq!(set.frame_at_clamped(start + Time(fd.0 * 50)), Some(9));
        assert_eq!(set.frame_at_clamped(Time::ZERO), Some(0));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn frames_load_and_sample() {
        let d = tmp("load");
        let set = fake_set(&d, 6, Rate::FPS_30, Time::ZERO);
        let f = set.load(5).unwrap();
        assert_eq!((f.width, f.height), (20, 10));
        assert!(f.sample(0.1, 0.5) > 0.99 && f.sample(0.9, 0.5) < 0.01);
        assert!((f.coverage() - 0.5).abs() < 1e-9);
        assert_eq!(set.load(0).unwrap().coverage(), 0.0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn local_time_follows_the_item() {
        let d = tmp("local");
        let rate = Rate::FPS_30;
        let set = fake_set(&d, 30, rate, Time::from_secs(4.0));
        let item = Item {
            id: razor_core::ItemId(1),
            name: "c".into(),
            start: Time::from_secs(100.0),
            duration: Time::from_secs(0.5),
            kind: ItemKind::Media { media: MediaId(1), source_in: Time::from_secs(4.2), speed: Speed::default(), stream: Stream::Video },
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        };
        // Item-local 0.1 s = source 4.3 s = frame 9.
        assert_eq!(set.frame_at_local(&item, Time::from_secs(0.1)), Some(9));
        let _ = std::fs::remove_dir_all(&d);
    }
}
