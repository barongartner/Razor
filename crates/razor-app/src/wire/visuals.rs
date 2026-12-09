//! Thumbnails and waveforms from razor-media's disk caches, built on one background thread
//! (local work: thumbnail sheets and peak files are light). The timeline (`ClipVisuals`) and
//! the bin (`FrameSource`) read the same cache; nothing here blocks the UI thread except
//! cropping a tile out of a sheet that's already in memory.

use crate::panels::hooks::{FrameSource, Picture};
use crate::timeline::visuals::{ClipVisuals, Thumb};
use eframe::egui;
use image::RgbaImage;
use parking_lot::Mutex;
use razor_core::{MediaId, MediaKind, Project, Time, TimeRange};
use razor_media::{ThumbIndex, ThumbSpec, Waveform};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

enum ThumbState {
    Pending,
    Ready { index: ThumbIndex, sheets: Vec<Option<Arc<RgbaImage>>> },
    Failed,
}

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
    known: HashSet<(MediaId, String)>,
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
                                let sheets = index.sheets.iter().map(|s| image::open(dir.join(s)).ok().map(|i| Arc::new(i.to_rgba8()))).collect();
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
            if m.offline || !g.known.insert((m.id, m.path.clone())) {
                continue;
            }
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

    fn tile(&self, media: MediaId, t: Time) -> Option<(egui::TextureId, [u32; 2])> {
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
                let sheet = sheets.get(tr.sheet)?.as_ref()?;
                if tr.x + tr.width > sheet.width() || tr.y + tr.height > sheet.height() {
                    return None;
                }
                let crop = image::imageops::crop_imm(sheet.as_ref(), tr.x, tr.y, tr.width, tr.height).to_image();
                (i, egui::ColorImage::from_rgba_unmultiplied([tr.width as usize, tr.height as usize], crop.as_raw()))
            }
            _ => return None,
        };
        if g.tiles.len() > 4000 {
            g.tiles.clear();
        }
        let size = [img.resolution()[0] as u32, img.resolution()[1] as u32];
        let h = self.ctx.load_texture(format!("thumb-{media}-{i}"), img, egui::TextureOptions::LINEAR);
        let id = h.id();
        g.tiles.insert((media, i), h);
        Some((id, size))
    }
}

impl ClipVisuals for Visuals {
    fn thumbnail(&mut self, media: MediaId, source_time: Time) -> Option<Thumb> {
        self.tile(media, source_time).map(|(texture, s)| Thumb { texture, size: egui::vec2(s[0] as f32, s[1] as f32) })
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
            None => Picture::Unavailable,
        }
    }
}
