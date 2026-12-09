//! Thumbnails and waveforms from razor-media's disk caches, built on one background thread
//! (local work: thumbnail sheets and peak files are light). The timeline (`ClipVisuals`) and
//! the bin (`FrameSource`) read the same cache; nothing here blocks the UI thread.
//!
//! `sheet_thumbnail` hands out tiles as cells of whole sheet textures (a texture per sheet, cut
//! to the rows it uses), so a screen of thumbnails is a handful of textures and draw calls
//! rather than one of each per tile. `thumbnail` and the bin get single-tile textures. Sheets
//! are decoded and turned into egui images on the worker; the UI thread starts at most about
//! 2 MB of new textures per frame (dozens of tiles, or one sheet) and asks for another frame
//! for the rest.

use crate::panels::hooks::{FrameSource, Picture};
use crate::timeline::visuals::{ClipVisuals, Thumb};
use eframe::egui;
use image::RgbaImage;
use parking_lot::Mutex;
use razor_core::{MediaId, MediaKind, Project, Time, TimeRange};
use razor_media::{ThumbIndex, ThumbSpec, Waveform};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

enum ThumbState {
    Pending,
    Ready { index: ThumbIndex, sheets: Vec<Option<Arc<egui::ColorImage>>> },
    Failed,
}

/// Pixels of new textures started per UI pass (about 2 MB): dozens of single tiles or one
/// sheet. The first upload of a pass always goes, whatever its size.
const UPLOAD_PIXELS_PER_FRAME: usize = 512 * 1024;

enum WaveState {
    Pending,
    Ready(Arc<Waveform>),
    Failed,
}

#[derive(Default)]
struct Inner {
    thumbs: HashMap<MediaId, ThumbState>,
    waves: HashMap<(MediaId, u32), WaveState>,
    tiles: HashMap<(MediaId, usize), egui::TextureHandle>,
    sheet_tex: HashMap<(MediaId, usize), egui::TextureHandle>,
    /// Media already queued, by the path it was queued for.
    known: HashMap<MediaId, String>,
    /// (egui pass, pixels of new textures started in it).
    budget: (u64, usize),
}

impl Inner {
    /// True if a new texture of `pixels` fits in this frame's upload budget (and counts it).
    fn take_upload(&mut self, pass: u64, pixels: usize) -> bool {
        if self.budget.0 != pass {
            self.budget = (pass, 0);
        }
        if self.budget.1 > 0 && self.budget.1 + pixels > UPLOAD_PIXELS_PER_FRAME {
            return false;
        }
        self.budget.1 += pixels;
        true
    }
}

/// A sheet as an egui image, cut to the rows its tiles use (a short clip's sheet is one row).
fn sheet_image(img: &RgbaImage, index: &ThumbIndex, sheet: usize) -> egui::ColorImage {
    let per = index.per_sheet();
    let tiles = index.count.saturating_sub(sheet * per).min(per) as u32;
    let rows = tiles.div_ceil(index.columns.max(1)).max(1);
    let h = (rows * index.tile_height).min(img.height()).max(1);
    let w = img.width().max(1);
    let raw = &img.as_raw()[..(w * h * 4) as usize];
    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], raw)
}

/// One tile out of a sheet image.
fn crop(img: &egui::ColorImage, x: u32, y: u32, w: u32, h: u32) -> Option<egui::ColorImage> {
    let [iw, ih] = img.size();
    let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
    if x + w > iw || y + h > ih {
        return None;
    }
    let mut px = Vec::with_capacity(w * h);
    for row in y..y + h {
        px.extend_from_slice(&img.pixels()[row * iw + x..row * iw + x + w]);
    }
    Some(egui::ColorImage::new([w, h], px))
}

enum Job {
    Thumbs { id: MediaId, path: PathBuf },
    Wave { id: MediaId, stream: u32, path: PathBuf },
}

/// Cheap to clone; every clone shares the cache.
#[derive(Clone)]
pub struct Visuals {
    inner: Arc<Mutex<Inner>>,
    tx: Sender<(Job, PathBuf)>,
    ctx: egui::Context,
}

impl Visuals {
    pub fn new(ctx: egui::Context) -> Visuals {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let (tx, rx) = channel::<(Job, PathBuf)>();
        let (i2, c2) = (inner.clone(), ctx.clone());
        let _ = std::thread::Builder::new().name("razor-visuals".into()).spawn(move || {
            for (job, cache) in rx {
                let _ = std::fs::create_dir_all(&cache);
                match job {
                    Job::Thumbs { id, path } => {
                        let st = match razor_media::thumbnails(&path, &cache, ThumbSpec::default(), &|| false) {
                            Ok(index) => {
                                let dir = razor_media::thumbs::index_path(&path, &cache, ThumbSpec::default()).parent().map(|p| p.to_path_buf()).unwrap_or_else(|| cache.clone());
                                let sheets = index.sheets.iter().enumerate().map(|(n, s)| image::open(dir.join(s)).ok().map(|i| Arc::new(sheet_image(&i.to_rgba8(), &index, n)))).collect();
                                ThumbState::Ready { index, sheets }
                            }
                            Err(e) => {
                                eprintln!("Razor: thumbnails for {} failed: {e}", path.display());
                                ThumbState::Failed
                            }
                        };
                        i2.lock().thumbs.insert(id, st);
                    }
                    Job::Wave { id, stream, path } => {
                        let st = match razor_media::waveform(&path, Some(stream), &cache, &|| false) {
                            Ok(w) => WaveState::Ready(Arc::new(w)),
                            Err(e) => {
                                eprintln!("Razor: waveform for {} failed: {e}", path.display());
                                WaveState::Failed
                            }
                        };
                        i2.lock().waves.insert((id, stream), st);
                    }
                }
                c2.request_repaint();
            }
        });
        Visuals { inner, tx, ctx }
    }

    /// Queue thumbnails and waveforms for media the cache hasn't seen (call after imports and
    /// whenever the project changes; already-known files cost a hash lookup).
    pub fn sync(&self, p: &Project, cache: &std::path::Path) {
        let mut g = self.inner.lock();
        for m in &p.media {
            // Runs on every revision: no allocation for media it already knows.
            if m.offline || g.known.get(&m.id).map(|k| *k == m.path).unwrap_or(false) {
                continue;
            }
            g.known.insert(m.id, m.path.clone());
            let path = PathBuf::from(&m.path);
            if m.info.video.is_some() && matches!(m.info.kind, MediaKind::Video | MediaKind::Image) {
                g.thumbs.insert(m.id, ThumbState::Pending);
                let _ = self.tx.send((Job::Thumbs { id: m.id, path: path.clone() }, cache.to_path_buf()));
            }
            for a in &m.info.audio {
                g.waves.insert((m.id, a.stream_index), WaveState::Pending);
                let _ = self.tx.send((Job::Wave { id: m.id, stream: a.stream_index, path: path.clone() }, cache.to_path_buf()));
            }
        }
    }

    /// Thumbnail and waveform jobs not finished yet.
    pub fn pending(&self) -> usize {
        let g = self.inner.lock();
        g.thumbs.values().filter(|s| matches!(s, ThumbState::Pending)).count() + g.waves.values().filter(|s| matches!(s, WaveState::Pending)).count()
    }

    /// The tile nearest `t` as a texture of its own (the bin). None while it isn't ready or
    /// this frame's upload is spent (asks for another frame).
    fn tile(&self, media: MediaId, t: Time) -> Option<(egui::TextureId, [u32; 2])> {
        let pass = self.ctx.cumulative_pass_nr();
        let mut g = self.inner.lock();
        let (i, img) = match g.thumbs.get(&media)? {
            ThumbState::Ready { index, sheets } => {
                if index.count == 0 {
                    return None;
                }
                let i = index.index_at(t);
                let tr = index.tile(i);
                if let Some(h) = g.tiles.get(&(media, i)) {
                    return Some((h.id(), [tr.width, tr.height]));
                }
                let sheet = sheets.get(tr.sheet)?.clone()?;
                if !g.take_upload(pass, (tr.width * tr.height) as usize) {
                    self.ctx.request_repaint();
                    return None;
                }
                (i, crop(&sheet, tr.x, tr.y, tr.width, tr.height)?)
            }
            _ => return None,
        };
        if g.tiles.len() > 4000 {
            g.tiles.clear();
        }
        let size = [img.size()[0] as u32, img.size()[1] as u32];
        let h = self.ctx.load_texture(format!("thumb-{media}-{i}"), img, egui::TextureOptions::LINEAR);
        let id = h.id();
        g.tiles.insert((media, i), h);
        Some((id, size))
    }

    /// The tile nearest `t` as a part of its sheet's texture (the timeline).
    fn sheet_tile(&self, media: MediaId, t: Time) -> Option<Thumb> {
        let pass = self.ctx.cumulative_pass_nr();
        let mut g = self.inner.lock();
        let (tr, img) = match g.thumbs.get(&media)? {
            ThumbState::Ready { index, sheets } => {
                if index.count == 0 {
                    return None;
                }
                let tr = index.tile(index.index_at(t));
                let img = sheets.get(tr.sheet)?.clone()?;
                (tr, img)
            }
            _ => return None,
        };
        let [w, h] = [img.size()[0] as f32, img.size()[1] as f32];
        if tr.x + tr.width > img.size()[0] as u32 || tr.y + tr.height > img.size()[1] as u32 {
            return None;
        }
        let id = match g.sheet_tex.get(&(media, tr.sheet)) {
            Some(h) => h.id(),
            None => {
                if !g.take_upload(pass, img.size()[0] * img.size()[1]) {
                    self.ctx.request_repaint();
                    return None;
                }
                let h = self.ctx.load_texture(format!("thumbs-{media}-{}", tr.sheet), img, egui::TextureOptions::LINEAR);
                let id = h.id();
                g.sheet_tex.insert((media, tr.sheet), h);
                id
            }
        };
        // Half a texel in from the tile's edge so linear filtering never reads the neighbour.
        let uv = egui::Rect::from_min_max(
            egui::pos2((tr.x as f32 + 0.5) / w, (tr.y as f32 + 0.5) / h),
            egui::pos2((tr.x + tr.width) as f32 / w - 0.5 / w, (tr.y + tr.height) as f32 / h - 0.5 / h),
        );
        Some(Thumb { texture: id, size: egui::vec2(tr.width as f32, tr.height as f32), uv })
    }
}

impl ClipVisuals for Visuals {
    fn thumbnail(&mut self, media: MediaId, source_time: Time) -> Option<Thumb> {
        let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        self.tile(media, source_time).map(|(texture, s)| Thumb { texture, size: egui::vec2(s[0] as f32, s[1] as f32), uv: full })
    }

    fn sheet_thumbnail(&mut self, media: MediaId, source_time: Time) -> Option<Thumb> {
        self.sheet_tile(media, source_time)
    }

    fn peaks(&mut self, media: MediaId, stream: u32, source: TimeRange, columns: usize, out: &mut Vec<(f32, f32)>) -> bool {
        let w = match self.inner.lock().waves.get(&(media, stream)) {
            Some(WaveState::Ready(w)) => w.clone(),
            _ => return false,
        };
        w.peaks(source, columns, out);
        true
    }
}

impl FrameSource for Visuals {
    fn picture(&self, media: MediaId, at: Time, _max_width: u32) -> Picture {
        match self.inner.lock().thumbs.get(&media) {
            None | Some(ThumbState::Failed) => return Picture::Unavailable,
            Some(ThumbState::Pending) => return Picture::Pending,
            Some(ThumbState::Ready { .. }) => {}
        }
        match self.tile(media, at) {
            Some((texture, size)) => Picture::Ready { texture, size },
            // This frame's upload is spent; the next frame gets it.
            None => Picture::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_budget_per_frame() {
        let mut g = Inner::default();
        // Many small tiles fit in one frame, then the budget is spent.
        let tile = 128 * 72;
        let fit = UPLOAD_PIXELS_PER_FRAME / tile;
        for _ in 0..fit {
            assert!(g.take_upload(1, tile));
        }
        assert!(!g.take_upload(1, tile));
        // A new frame starts over, and its first upload goes even when it's bigger than the budget.
        assert!(g.take_upload(2, UPLOAD_PIXELS_PER_FRAME * 2));
        assert!(!g.take_upload(2, 1));
    }
}
