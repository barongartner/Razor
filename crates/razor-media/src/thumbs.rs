//! Filmstrip thumbnails, cached as JPEG sheets.
//!
//! File format (all under the cache dir, `<key>` = `media_key(path)` plus the tile height and
//! interval, so a changed file or a different spec never reuses old images):
//!
//! - `<key>.thumbs.json`: the `ThumbIndex` below, as JSON.
//! - `<key>.thumbs.<n>.jpg`: sheet n, a grid of `columns` x `rows` tiles, each
//!   `tile_width` x `tile_height`, left to right then top to bottom. The last sheet may be
//!   shorter (only as many rows as it needs). Tiles are upright (rotation applied).
//!
//! Thumbnail i is sampled at `i * interval`; it shows the keyframe at or before that time,
//! whose real pts is `times[i]`. Sheet of thumbnail i: `i / (columns * rows)`; its tile is
//! `j = i % (columns * rows)` at column `j % columns`, row `j / columns`.

use crate::frame::{RgbaConverter, fit_size};
use crate::util::{media_key, write_atomic};
use crate::video::{DecoderOptions, VideoDecoder};
use crate::hw::HwDecode;
use anyhow::{Result, anyhow};
use razor_core::Time;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const THUMB_COLUMNS: u32 = 10;
pub const THUMB_ROWS: u32 = 10;
/// A strip never holds more than this many thumbnails; long files sample less often.
pub const MAX_THUMBS: usize = 2000;
pub const THUMB_JPEG_QUALITY: u8 = 80;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ThumbSpec {
    /// Time between thumbnails.
    pub interval: Time,
    /// Tile height in pixels; the width follows the picture's upright aspect ratio.
    pub height: u32,
}

impl Default for ThumbSpec {
    fn default() -> Self {
        ThumbSpec { interval: Time::from_secs(1.0), height: 72 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThumbIndex {
    pub version: u32,
    /// Interval actually used (bigger than asked when the file is long), flicks.
    pub interval: Time,
    pub count: usize,
    pub tile_width: u32,
    pub tile_height: u32,
    pub columns: u32,
    pub rows: u32,
    /// Sheet file names, relative to the index file's folder.
    pub sheets: Vec<String>,
    /// pts of the frame shown in each tile.
    pub times: Vec<Time>,
}

/// Where a tile is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileRef {
    pub sheet: usize,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl ThumbIndex {
    pub fn per_sheet(&self) -> usize {
        (self.columns * self.rows) as usize
    }

    /// Thumbnail to show at source time `t`.
    pub fn index_at(&self, t: Time) -> usize {
        if self.count == 0 {
            return 0;
        }
        ((t.max(Time::ZERO).0 / self.interval.0.max(1)) as usize).min(self.count - 1)
    }

    pub fn tile(&self, i: usize) -> TileRef {
        let per = self.per_sheet();
        let j = (i % per) as u32;
        TileRef {
            sheet: i / per,
            x: (j % self.columns) * self.tile_width,
            y: (j / self.columns) * self.tile_height,
            width: self.tile_width,
            height: self.tile_height,
        }
    }
}

fn base_name(media: &Path, spec: ThumbSpec) -> String {
    format!("{}-{}-{}", media_key(media), spec.height, spec.interval.millis())
}

pub fn index_path(media: &Path, cache_dir: &Path, spec: ThumbSpec) -> PathBuf {
    cache_dir.join(format!("{}.thumbs.json", base_name(media, spec)))
}

/// The cached strip, if it was built before.
pub fn load_thumbnails(media: &Path, cache_dir: &Path, spec: ThumbSpec) -> Option<ThumbIndex> {
    let p = index_path(media, cache_dir, spec);
    let idx: ThumbIndex = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
    let all_there = idx.sheets.iter().all(|s| cache_dir.join(s).exists());
    (idx.version == 1 && all_there).then_some(idx)
}

/// Cached strip, building it first if needed.
pub fn thumbnails(media: &Path, cache_dir: &Path, spec: ThumbSpec, cancel: &dyn Fn() -> bool) -> Result<ThumbIndex> {
    if let Some(i) = load_thumbnails(media, cache_dir, spec) {
        return Ok(i);
    }
    build_thumbnails(media, cache_dir, spec, cancel)
}

/// Decode and write the strip. Uses fast keyframe seeks (one decoded frame per thumbnail)
/// and two decode threads, so it stays light in the background.
pub fn build_thumbnails(media: &Path, cache_dir: &Path, spec: ThumbSpec, cancel: &dyn Fn() -> bool) -> Result<ThumbIndex> {
    let mut dec = VideoDecoder::open(media, &DecoderOptions { hw: HwDecode::Off, threads: 2, ..Default::default() })?;
    let info = dec.info().clone();
    let (dw, dh) = if info.rotation.rem_euclid(180) == 90 { (info.height, info.width) } else { (info.width, info.height) };
    let tile_h = spec.height.max(8);
    let (tile_w, _) = fit_size(dw, dh, u32::MAX / 2, tile_h);
    let tile_w = tile_w.max(1);
    let mut interval = spec.interval.max(Time::from_millis(40));
    let count = if info.still || info.duration == Time::MAX {
        1
    } else {
        let mut n = (info.duration.0 + interval.0 - 1) / interval.0;
        if n as usize > MAX_THUMBS {
            interval = Time((info.duration.0 + MAX_THUMBS as i64 - 1) / MAX_THUMBS as i64);
            n = (info.duration.0 + interval.0 - 1) / interval.0;
        }
        n.max(1) as usize
    };
    let per = (THUMB_COLUMNS * THUMB_ROWS) as usize;
    let base = base_name(media, spec);
    let mut conv = RgbaConverter::new();
    let mut times = Vec::with_capacity(count);
    let mut sheets = Vec::new();
    let mut sheet: Option<image::RgbImage> = None;
    let mut last: Option<(Time, image::RgbaImage)> = None;
    for i in 0..count {
        if cancel() {
            return Err(anyhow!("cancelled"));
        }
        let j = i % per;
        if j == 0 {
            let left = (count - i).min(per) as u32;
            let rows = left.div_ceil(THUMB_COLUMNS);
            let cols = if rows == 1 { left } else { THUMB_COLUMNS };
            sheet = Some(image::RgbImage::new(cols * tile_w, rows * tile_h));
        }
        let t = Time(interval.0 * i as i64);
        let f = dec.seek_fast(t)?;
        let tile = match &last {
            Some((pts, img)) if *pts == f.pts => img.clone(),
            _ => conv.convert(&f, tile_w, tile_h)?,
        };
        times.push(f.pts);
        let s = sheet.as_mut().unwrap();
        let (x, y) = ((j as u32 % THUMB_COLUMNS) * tile_w, (j as u32 / THUMB_COLUMNS) * tile_h);
        for (px, py, p) in tile.enumerate_pixels() {
            s.put_pixel(x + px, y + py, image::Rgb([p[0], p[1], p[2]]));
        }
        last = Some((f.pts, tile));
        if j == per - 1 || i == count - 1 {
            let name = format!("{base}.thumbs.{}.jpg", sheets.len());
            let mut bytes = Vec::new();
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, THUMB_JPEG_QUALITY);
            sheet.take().unwrap().write_with_encoder(enc)?;
            write_atomic(&cache_dir.join(&name), &bytes)?;
            sheets.push(name);
        }
    }
    let idx = ThumbIndex { version: 1, interval, count, tile_width: tile_w, tile_height: tile_h, columns: THUMB_COLUMNS, rows: THUMB_ROWS, sheets, times };
    write_atomic(&index_path(media, cache_dir, spec), serde_json::to_string_pretty(&idx)?.as_bytes())?;
    Ok(idx)
}
