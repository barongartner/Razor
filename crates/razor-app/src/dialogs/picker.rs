//! The visual side of File > Import for folders and iCloud Photos: a thumbnail grid grouped by
//! day, and a mini player for the clip you click.
//!
//! Browsing never downloads anything from iCloud. Thumbnails come from Windows (the same ones
//! Explorer shows, which iCloud for Windows supplies for files that only live in iCloud), asked
//! for with "thumbnail only" so the shell never opens the file. Only files already on disk fall
//! back to decoding a frame. The mini player opens the file, so previewing an iCloud-only clip
//! downloads that one clip.

use super::task::Task;
use crate::theme;
use eframe::egui::{self, vec2, Color32, ColorImage, Rect, Sense, TextureHandle, TextureOptions, Ui};
use razor_core::{MediaInfo, Project, Time};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Longest side of a grid thumbnail, in pixels.
const THUMB_PX: u32 = 224;
/// Longest side of a preview frame.
const PREVIEW_PX: u32 = 720;

// ---- thumbnails ----------------------------------------------------------------------------

pub struct Thumb {
    pub image: ColorImage,
    /// Seconds, for videos, when the shell or the probe knows it.
    pub duration: Option<f64>,
}

/// The bytes aren't here: opening the file downloads them.
fn cloud_only(path: &Path) -> bool {
    razor_import::cloud::is_cloud_only(path)
}

/// The shell's cached thumbnail and the clip length, without opening the file.
#[cfg(windows)]
fn shell_thumb(path: &Path, px: u32) -> Option<Thumb> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::EnhancedStorage::PKEY_Media_Duration;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let name = HSTRING::from(path.as_os_str());
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&name, None).ok()?;
        let duration = SHCreateItemFromParsingName::<_, _, IShellItem2>(&name, None).ok().and_then(|i| i.GetUInt64(&PKEY_Media_Duration).ok()).filter(|d| *d > 0).map(|d| d as f64 / 1e7);
        let hbm = factory.GetImage(SIZE { cx: px as i32, cy: px as i32 }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let mut bm = BITMAP::default();
        let got = GetObjectW(hbm.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut _));
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        let mut out = None;
        if got != 0 && w > 0 && h > 0 {
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            let dc = GetDC(None);
            let lines = GetDIBits(dc, hbm, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            ReleaseDC(None, dc);
            if lines > 0 {
                // BGRA to RGBA. Most thumbnails leave alpha at zero: then it's opaque.
                let any_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
                for p in buf.chunks_exact_mut(4) {
                    p.swap(0, 2);
                    if !any_alpha {
                        p[3] = 255;
                    }
                }
                out = Some(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &buf));
            }
        }
        let _ = DeleteObject(hbm.into());
        out.map(|image| Thumb { image, duration })
    }
}

#[cfg(not(windows))]
fn shell_thumb(_path: &Path, _px: u32) -> Option<Thumb> {
    None
}

/// One decoded frame, fit inside `px` x `px`.
fn decoded_frame(path: &Path, px: u32, at: Option<Time>) -> Option<(ColorImage, MediaInfo)> {
    let info = razor_media::probe(path).ok()?;
    let (w, h) = fit(info.display_size()?, px);
    let mut dec = razor_media::VideoDecoder::open(path, &razor_media::DecoderOptions::default()).ok()?;
    let t = at.unwrap_or_else(|| if info.duration < Time::MAX { Time::from_secs((info.duration.secs() / 3.0).min(1.0)) } else { Time::ZERO });
    let f = dec.seek_fast(t).ok()?;
    let img = f.to_rgba(w, h).ok()?;
    Some((ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw()), info))
}

fn fit((w, h): (u32, u32), px: u32) -> (u32, u32) {
    let s = (px as f64 / w.max(h).max(1) as f64).min(1.0);
    (((w as f64 * s).round() as u32).max(2) & !1, ((h as f64 * s).round() as u32).max(2) & !1)
}

/// The grid thumbnail for one file: the shell's, or a decoded frame when the file is on disk.
pub fn load_thumb(path: &Path) -> Option<Thumb> {
    if let Some(t) = shell_thumb(path, THUMB_PX) {
        return Some(t);
    }
    if cloud_only(path) {
        return None;
    }
    let (image, info) = decoded_frame(path, THUMB_PX, None)?;
    let duration = (info.duration < Time::MAX && info.kind != razor_core::MediaKind::Image).then(|| info.duration.secs());
    Some(Thumb { image, duration })
}

enum ThumbState {
    Waiting,
    Ready(TextureHandle, Option<f64>),
    Failed,
}

/// Loads thumbnails on a few worker threads, newest request first (what's on screen now).
pub struct Thumbs {
    queue: Arc<Mutex<Vec<PathBuf>>>,
    results: crossbeam_channel::Receiver<(PathBuf, Option<Thumb>)>,
    tx: crossbeam_channel::Sender<(PathBuf, Option<Thumb>)>,
    state: HashMap<PathBuf, ThumbState>,
    workers: usize,
    stop: Arc<AtomicBool>,
}

impl Default for Thumbs {
    fn default() -> Self {
        let (tx, results) = crossbeam_channel::unbounded();
        Thumbs { queue: Arc::new(Mutex::new(Vec::new())), results, tx, state: HashMap::new(), workers: 0, stop: Arc::new(AtomicBool::new(false)) }
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Thumbs {
    fn start(&mut self, ctx: &egui::Context) {
        while self.workers < 3 {
            self.workers += 1;
            let (q, tx, stop, ctx) = (self.queue.clone(), self.tx.clone(), self.stop.clone(), ctx.clone());
            let _ = std::thread::Builder::new().name("import-thumbs".into()).spawn(move || {
                #[cfg(windows)]
                unsafe {
                    let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
                }
                while !stop.load(Ordering::Relaxed) {
                    let next = q.lock().ok().and_then(|mut v| v.pop());
                    match next {
                        Some(p) => {
                            let t = std::panic::catch_unwind(|| load_thumb(&p)).ok().flatten();
                            if tx.send((p, t)).is_err() {
                                break;
                            }
                            ctx.request_repaint();
                        }
                        None => std::thread::sleep(std::time::Duration::from_millis(30)),
                    }
                }
            });
        }
    }

    /// Ask for the thumbnails on screen this frame (older asks drop to the back).
    fn want(&mut self, paths: &[PathBuf], ctx: &egui::Context) {
        if paths.is_empty() {
            return;
        }
        self.start(ctx);
        let Ok(mut q) = self.queue.lock() else { return };
        // Keep the queue to what was on screen lately; the stack top is the newest ask.
        let fresh: Vec<&PathBuf> = paths.iter().filter(|p| !self.state.contains_key(*p)).collect();
        if fresh.is_empty() {
            return;
        }
        q.retain(|p| !fresh.contains(&p));
        q.truncate(200);
        for p in fresh.into_iter().rev() {
            q.push(p.clone());
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((p, t)) = self.results.try_recv() {
            let s = match t {
                Some(t) => ThumbState::Ready(ctx.load_texture(format!("import-thumb {}", p.display()), t.image, TextureOptions::LINEAR), t.duration),
                None => ThumbState::Failed,
            };
            self.state.insert(p, s);
        }
        let queued: HashSet<PathBuf> = self.queue.lock().map(|q| q.iter().cloned().collect()).unwrap_or_default();
        // Anything asked for but neither queued nor done is in a worker's hands: mark it so it
        // isn't asked for twice.
        for p in queued {
            self.state.entry(p).or_insert(ThumbState::Waiting);
        }
    }

    fn get(&self, p: &Path) -> Option<&ThumbState> {
        self.state.get(p)
    }
}

// ---- the mini player -----------------------------------------------------------------------

struct Opened {
    info: MediaInfo,
    project: Project,
    media: razor_core::MediaId,
}

/// Frames from the decode thread: (seek generation, frame time, picture).
type FrameMsg = (u64, Time, ColorImage);

struct Live {
    out: Option<razor_audio::AudioOutput>,
    dur: Time,
    still: bool,
    seek_tx: crossbeam_channel::Sender<(u64, Time)>,
    frames: crossbeam_channel::Receiver<FrameMsg>,
    epoch: u64,
    next: Option<(Time, ColorImage)>,
    /// Show the next frame of the current generation whatever the clock says (after a seek).
    show_next: bool,
    tex: Option<TextureHandle>,
    aspect: f32,
    stop: Arc<AtomicBool>,
    /// Clock when there's no audio output: playing since, from.
    wall: Option<(std::time::Instant, Time)>,
    paused_at: Time,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Live {
    fn start(path: &Path, o: Opened, ctx: &egui::Context) -> Live {
        let still = o.info.duration >= Time::MAX || o.info.kind == razor_core::MediaKind::Image;
        let dur = if still { Time::ZERO } else { o.info.duration };
        let (dw, dh) = o.info.display_size().unwrap_or((16, 9));
        let (w, h) = fit((dw, dh), PREVIEW_PX);
        let out = (!still && !o.info.audio.is_empty() && std::env::var_os("RAZOR_MUTE").is_none()).then(|| {
            let provider = razor_runtime::MediaAudio::new();
            let graph = razor_runtime::source_graph(&o.project, o.media);
            provider.set_project(Arc::new(o.project));
            let out = razor_audio::AudioOutput::start(provider, razor_audio::OutputConfig::default());
            out.set_graph(graph);
            out
        });
        let (seek_tx, seek_rx) = crossbeam_channel::unbounded::<(u64, Time)>();
        let (ftx, frames) = crossbeam_channel::bounded::<FrameMsg>(4);
        let stop = Arc::new(AtomicBool::new(false));
        let has_video = o.info.video.is_some();
        if has_video {
            let (p, stop2, ctx2) = (path.to_path_buf(), stop.clone(), ctx.clone());
            let _ = std::thread::Builder::new().name("import-preview".into()).spawn(move || decode_loop(&p, w, h, still, seek_rx, ftx, stop2, ctx2));
        }
        let _ = seek_tx.send((0, Time::ZERO));
        Live { out, dur, still, seek_tx, frames, epoch: 0, next: None, show_next: true, tex: None, aspect: dw as f32 / dh.max(1) as f32, stop, wall: None, paused_at: Time::ZERO }
    }

    fn clock(&self) -> Time {
        match (&self.out, self.wall) {
            (Some(o), _) => o.clock().time,
            (None, Some((since, from))) => from + Time::from_secs(since.elapsed().as_secs_f64()),
            (None, None) => self.paused_at,
        }
    }

    fn playing(&self) -> bool {
        match &self.out {
            Some(o) => o.is_playing(),
            None => self.wall.is_some(),
        }
    }

    fn play(&mut self) {
        if self.still {
            return;
        }
        let mut at = self.clock();
        if at >= self.dur {
            at = Time::ZERO;
            self.seek(at);
        }
        match &self.out {
            Some(o) => o.play(at, 1.0),
            None => self.wall = Some((std::time::Instant::now(), at)),
        }
    }

    fn pause(&mut self) {
        self.paused_at = self.clock().min(self.dur);
        match &self.out {
            Some(o) => {
                o.pause();
            }
            None => self.wall = None,
        }
    }

    fn seek(&mut self, t: Time) {
        let t = t.clamp(Time::ZERO, self.dur);
        self.epoch += 1;
        self.next = None;
        self.show_next = true;
        self.paused_at = t;
        let _ = self.seek_tx.send((self.epoch, t));
        match &self.out {
            Some(o) => o.seek(t),
            None => {
                if self.wall.is_some() {
                    self.wall = Some((std::time::Instant::now(), t));
                }
            }
        }
    }

    /// Pull the frame due now into the texture.
    fn tick(&mut self, ctx: &egui::Context) {
        if !self.still && self.playing() && self.clock() >= self.dur {
            self.pause();
            self.paused_at = self.dur;
        }
        let now = self.clock();
        loop {
            if self.next.is_none() {
                match self.frames.try_recv() {
                    Ok((g, t, img)) if g == self.epoch => self.next = Some((t, img)),
                    Ok(_) => continue,
                    Err(_) => break,
                }
            }
            let Some((t, _)) = &self.next else { break };
            if self.show_next || *t <= now {
                let (_, img) = self.next.take().unwrap();
                self.show_next = false;
                match &mut self.tex {
                    Some(tex) => tex.set(img, TextureOptions::LINEAR),
                    None => self.tex = Some(ctx.load_texture("import-preview", img, TextureOptions::LINEAR)),
                }
            } else {
                break;
            }
        }
        if self.playing() {
            ctx.request_repaint();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_loop(path: &Path, w: u32, h: u32, still: bool, seeks: crossbeam_channel::Receiver<(u64, Time)>, out: crossbeam_channel::Sender<FrameMsg>, stop: Arc<AtomicBool>, ctx: egui::Context) {
    let Ok(mut dec) = razor_media::VideoDecoder::open(path, &razor_media::DecoderOptions::default()) else { return };
    let mut epoch = 0u64;
    let mut seek: Option<Time> = None;
    let mut ended = false;
    while !stop.load(Ordering::Relaxed) {
        while let Ok((g, t)) = seeks.try_recv() {
            epoch = g;
            seek = Some(t);
        }
        let frame = match seek.take() {
            Some(t) => {
                ended = false;
                dec.seek_to(t).ok()
            }
            None if ended || still => {
                // Nothing to do until the next seek.
                match seeks.recv_timeout(std::time::Duration::from_millis(100)) {
                    Ok((g, t)) => {
                        epoch = g;
                        seek = Some(t);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                    Err(_) => {}
                }
                continue;
            }
            None => match dec.next_frame() {
                Ok(Some(f)) => Some(f),
                _ => {
                    ended = true;
                    None
                }
            },
        };
        let Some(f) = frame else { continue };
        let Ok(img) = f.to_rgba(w, h) else { continue };
        let mut msg = (epoch, f.pts, ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw()));
        // Wait for room, but drop the frame the moment a seek comes in.
        loop {
            if stop.load(Ordering::Relaxed) || !seeks.is_empty() {
                break;
            }
            match out.send_timeout(msg, std::time::Duration::from_millis(20)) {
                Ok(()) => {
                    ctx.request_repaint();
                    break;
                }
                Err(crossbeam_channel::SendTimeoutError::Timeout(m)) => msg = m,
                Err(_) => return,
            }
        }
    }
}

/// Plays one clip from the grid. Opening it downloads it first when it only lives in iCloud.
pub struct MiniPlayer {
    pub path: PathBuf,
    cloud: bool,
    /// Stops an iCloud download nobody is waiting for any more (another clip was clicked).
    cancel: razor_import::CancelToken,
    /// Playing a quick preview (low quality), not the clip itself.
    pub quick: bool,
    opening: Option<Task<(), Result<Opened, String>>>,
    live: Option<Live>,
    error: Option<String>,
    autoplay: bool,
    since: std::time::Instant,
}

impl Drop for MiniPlayer {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl MiniPlayer {
    pub fn open(path: PathBuf, ctx: &egui::Context, autoplay: bool) -> MiniPlayer {
        let cloud = cloud_only(&path);
        let p = path.clone();
        let cancel = razor_import::CancelToken::new();
        let stop = cancel.clone();
        let opening = Task::spawn("import-preview-open", Some(ctx.clone()), move |_| {
            // Download an iCloud-only clip before FFmpeg opens it: iCloud often times out on the
            // first read of a big clip, and FFmpeg would only say "Invalid argument".
            razor_import::cloud::download(&p, &stop, &mut |_| {}).map_err(|e| format!("{e:#}. Check iCloud for Windows is signed in and online, then click the clip again."))?;
            let info = razor_media::probe(&p).map_err(|e| e.to_string())?;
            let mut project = Project::new("preview");
            let media = project.import_media(&p.to_string_lossy(), info.clone(), None).map_err(|e| e.to_string())?;
            Ok(Opened { info, project, media })
        });
        MiniPlayer { path, cloud, cancel, quick: false, opening: Some(opening), live: None, error: None, autoplay, since: std::time::Instant::now() }
    }

    /// A player that only shows why the clip can't play.
    pub fn with_error(path: PathBuf, error: String) -> MiniPlayer {
        MiniPlayer { path, cloud: false, cancel: razor_import::CancelToken::new(), quick: false, opening: None, live: None, error: Some(error), autoplay: false, since: std::time::Instant::now() }
    }

    /// Play a quick preview (a small copy the import window made) in place of the clip.
    pub fn open_quick(preview: PathBuf, ctx: &egui::Context) -> MiniPlayer {
        let mut m = MiniPlayer::open(preview, ctx, true);
        m.quick = true;
        m
    }

    pub fn toggle(&mut self) {
        if let Some(l) = &mut self.live {
            if l.playing() {
                l.pause();
            } else {
                l.play();
            }
        }
    }

    pub fn describe(&self) -> String {
        match (&self.opening, &self.live, &self.error) {
            (Some(_), _, _) => "opening".into(),
            (_, _, Some(e)) => format!("error: {e}"),
            (_, Some(l), _) => format!("{} at {:.2}s of {:.2}s, frame {}", if l.playing() { "playing" } else { "paused" }, l.clock().secs(), l.dur.secs(), if l.tex.is_some() { "shown" } else { "pending" }),
            _ => "idle".into(),
        }
    }

    /// The player in a `size`-wide box: picture, then the transport.
    pub fn ui(&mut self, ui: &mut Ui, width: f32, max_h: f32) {
        let ctx = ui.ctx().clone();
        if let Some(t) = &mut self.opening {
            if t.poll() {
                match t.take() {
                    Some(Ok(o)) => {
                        let mut l = Live::start(&self.path, o, &ctx);
                        if self.autoplay {
                            l.play();
                        }
                        self.live = Some(l);
                    }
                    Some(Err(e)) => self.error = Some(e),
                    None => {}
                }
                self.opening = None;
            }
        }
        if let Some(l) = &mut self.live {
            l.tick(&ctx);
        }
        let aspect = self.live.as_ref().map(|l| l.aspect).unwrap_or(9.0 / 16.0);
        let h = (width / aspect).min(max_h);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, h), Sense::click());
        ui.painter().rect_filled(rect, 4.0, Color32::BLACK);
        match (&self.live, &self.error) {
            (_, Some(e)) => {
                let g = ui.painter().layout(format!("Can't play this file: {e}"), egui::FontId::proportional(12.0), theme::TEXT_DIM, width - 24.0);
                ui.painter().galley(rect.center() - g.size() / 2.0, g, theme::TEXT_DIM);
            }
            (Some(l), _) if l.tex.is_some() => {
                let tex = l.tex.as_ref().unwrap();
                let pic = fit_rect(rect, l.aspect);
                ui.painter().image(tex.id(), pic, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            }
            _ => {
                let secs = self.since.elapsed().as_secs();
                let msg = if self.cloud && self.live.is_none() { format!("Downloading from iCloud... {secs}s") } else { "Loading...".to_string() };
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(12.0), theme::TEXT_DIM);
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        if resp.clicked() {
            self.toggle();
        }
        // Transport: play button, scrub bar, time.
        let Some(l) = &mut self.live else { return };
        if l.still {
            return;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let playing = l.playing();
            let (r, b) = ui.allocate_exact_size(vec2(24.0, 20.0), Sense::click());
            let p = ui.painter();
            p.rect_filled(r, 3.0, if b.hovered() { theme::BG4 } else { theme::BG3 });
            let m = r.center();
            if playing {
                p.rect_filled(Rect::from_center_size(m - vec2(3.0, 0.0), vec2(3.0, 9.0)), 0.0, theme::TEXT);
                p.rect_filled(Rect::from_center_size(m + vec2(3.0, 0.0), vec2(3.0, 9.0)), 0.0, theme::TEXT);
            } else {
                p.add(egui::Shape::convex_polygon(vec![m + vec2(-3.5, -5.0), m + vec2(5.0, 0.0), m + vec2(-3.5, 5.0)], theme::TEXT, egui::Stroke::NONE));
            }
            if b.clicked() {
                if playing {
                    l.pause();
                } else {
                    l.play();
                }
            }
            let now = l.clock().min(l.dur);
            let label = format!("{} / {}", mmss(now.secs()), mmss(l.dur.secs()));
            let tw = 78.0;
            let bar_w = (ui.available_width() - tw - 6.0).max(40.0);
            let (bar, br) = ui.allocate_exact_size(vec2(bar_w, 20.0), Sense::click_and_drag());
            let track = Rect::from_center_size(bar.center(), vec2(bar.width(), 4.0));
            let p = ui.painter();
            p.rect_filled(track, 2.0, theme::BG4);
            let frac = if l.dur > Time::ZERO { (now.secs() / l.dur.secs()).clamp(0.0, 1.0) as f32 } else { 0.0 };
            let mut done = track;
            done.set_width(track.width() * frac);
            p.rect_filled(done, 2.0, theme::ACCENT);
            p.circle_filled(egui::pos2(track.left() + track.width() * frac, track.center().y), if br.hovered() || br.dragged() { 6.0 } else { 4.5 }, theme::TEXT);
            if let Some(pos) = br.interact_pointer_pos().filter(|_| br.clicked() || br.dragged()) {
                let f = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64;
                l.seek(Time::from_secs(f * l.dur.secs()));
            }
            ui.label(egui::RichText::new(label).size(11.0).monospace().color(theme::TEXT_DIM));
        });
    }
}

fn fit_rect(r: Rect, aspect: f32) -> Rect {
    let (w, h) = if r.width() / r.height() > aspect { (r.height() * aspect, r.height()) } else { (r.width(), r.width() / aspect) };
    Rect::from_center_size(r.center(), vec2(w, h))
}

pub fn mmss(s: f64) -> String {
    let s = s.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

// ---- the grid -------------------------------------------------------------------------------

/// One tile's data for the grid.
pub struct Tile {
    /// razor-import's item path (what a selection lists).
    pub key: String,
    /// The file on disk.
    pub file: PathBuf,
    pub video: bool,
    pub checked: bool,
}

/// A day header and its tiles.
pub struct Day {
    pub key: String,
    pub label: String,
    pub detail: String,
    pub tiles: Vec<Tile>,
}

/// What the person did in the grid this frame.
#[derive(Default)]
pub struct GridEvents {
    pub toggled: Vec<String>,
    pub day_all: Option<(String, bool)>,
    pub preview: Option<(String, PathBuf)>,
    /// The videos on screen, top to bottom (their quick previews are made first).
    pub visible: Vec<PathBuf>,
}

const TILE: f32 = 104.0;
const GAP: f32 = 4.0;
const HEADER: f32 = 30.0;

pub struct Grid {
    pub thumbs: Thumbs,
    /// The clips whose quick previews are being made: their tiles get a bar along the bottom.
    pub making: Vec<PathBuf>,
}

impl Default for Grid {
    fn default() -> Self {
        Grid { thumbs: Thumbs::default(), making: Vec::new() }
    }
}

impl Grid {
    /// Paint the visible part of the grid; ask for the thumbnails it shows.
    pub fn ui(&mut self, ui: &mut Ui, days: &[Day], previewing: Option<&str>, height: f32) -> GridEvents {
        let ctx = ui.ctx().clone();
        self.thumbs.poll(&ctx);
        let mut ev = GridEvents::default();
        let width = ui.available_width();
        let cols = (((width - 14.0 + GAP) / (TILE + GAP)).floor() as usize).max(1);
        let tile = ((width - 14.0 + GAP) / cols as f32 - GAP).floor();
        // Row layout: (y, height, day, first tile or None for the header).
        let mut rows: Vec<(f32, f32, usize, Option<usize>)> = Vec::new();
        let mut y = 0.0;
        for (di, d) in days.iter().enumerate() {
            rows.push((y, HEADER, di, None));
            y += HEADER;
            let mut i = 0;
            while i < d.tiles.len() {
                rows.push((y, tile + GAP, di, Some(i)));
                y += tile + GAP;
                i += cols;
            }
            y += 6.0;
        }
        let total = y;
        let mut want: Vec<PathBuf> = Vec::new();
        egui::ScrollArea::vertical().id_salt("import-grid").max_height(height).min_scrolled_height(height).auto_shrink([false, false]).show_viewport(ui, |ui, view| {
            let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), total), Sense::hover());
            let top = area.top();
            // A screen ahead so scrolling finds thumbnails ready.
            let ahead = view.expand2(vec2(0.0, view.height()));
            for &(ry, rh, di, first) in &rows {
                let row = Rect::from_min_size(egui::pos2(area.left(), top + ry), vec2(area.width(), rh));
                if !ahead.intersects(Rect::from_min_size(egui::pos2(view.left(), ry), vec2(view.width(), rh))) {
                    continue;
                }
                let visible = view.intersects(Rect::from_min_size(egui::pos2(view.left(), ry), vec2(view.width(), rh)));
                let d = &days[di];
                match first {
                    None => {
                        if visible {
                            self.header(ui, row, d, &mut ev);
                        }
                    }
                    Some(f) => {
                        for (c, t) in d.tiles.iter().skip(f).take(cols).enumerate() {
                            let r = Rect::from_min_size(egui::pos2(row.left() + c as f32 * (tile + GAP), row.top()), vec2(tile, tile));
                            if self.thumbs.get(&t.file).is_none() {
                                want.push(t.file.clone());
                            }
                            if visible {
                                self.tile(ui, r, t, previewing == Some(t.key.as_str()), &mut ev);
                                if t.video {
                                    ev.visible.push(t.file.clone());
                                }
                            }
                        }
                    }
                }
            }
        });
        // Visible first: they were pushed top to bottom, the stack pops the last pushed.
        self.thumbs.want(&want, &ctx);
        ev
    }

    fn header(&self, ui: &mut Ui, row: Rect, d: &Day, ev: &mut GridEvents) {
        let p = ui.painter();
        p.text(row.left_center() + vec2(0.0, 2.0), egui::Align2::LEFT_CENTER, &d.label, theme::semibold(13.0), theme::TEXT);
        let lw = ui.painter().layout_no_wrap(d.label.clone(), theme::semibold(13.0), theme::TEXT).size().x;
        p.text(row.left_center() + vec2(lw + 10.0, 2.0), egui::Align2::LEFT_CENTER, &d.detail, egui::FontId::proportional(11.0), theme::TEXT_FAINT);
        let all = d.tiles.iter().all(|t| t.checked);
        let txt = if all { "Deselect" } else { "Select" };
        let g = ui.painter().layout_no_wrap(txt.into(), egui::FontId::proportional(12.0), theme::ACCENT);
        let r = Rect::from_min_size(egui::pos2(row.right() - g.size().x - 18.0, row.center().y - 9.0), vec2(g.size().x + 8.0, 18.0));
        let resp = ui.interact(r, ui.scope_id().with(("day", &d.key)), Sense::click());
        ui.painter().text(r.center() + vec2(0.0, 1.0), egui::Align2::CENTER_CENTER, txt, egui::FontId::proportional(12.0), if resp.hovered() { theme::TEXT } else { theme::ACCENT });
        if resp.clicked() {
            ev.day_all = Some((d.key.clone(), !all));
        }
    }

    fn tile(&self, ui: &mut Ui, r: Rect, t: &Tile, previewing: bool, ev: &mut GridEvents) {
        let resp = ui.interact(r, ui.scope_id().with(("tile", &t.key)), Sense::click());
        let p = ui.painter();
        p.rect_filled(r, 3.0, theme::BG2);
        match self.thumbs.get(&t.file) {
            Some(ThumbState::Ready(tex, dur)) => {
                // Cover-crop to the square like Photos does.
                let [w, h] = tex.resolution();
                let a = w as f32 / h.max(1) as f32;
                let uv = if a > 1.0 {
                    let m = (1.0 - 1.0 / a) / 2.0;
                    Rect::from_min_max(egui::pos2(m, 0.0), egui::pos2(1.0 - m, 1.0))
                } else {
                    let m = (1.0 - a) / 2.0;
                    Rect::from_min_max(egui::pos2(0.0, m), egui::pos2(1.0, 1.0 - m))
                };
                let tint = if t.checked || previewing || resp.hovered() { Color32::WHITE } else { Color32::from_gray(225) };
                p.image(tex.id(), r, uv, tint);
                if let Some(d) = dur.filter(|_| t.video) {
                    let s = mmss(d);
                    let g = p.layout_no_wrap(s, egui::FontId::proportional(10.5), Color32::WHITE);
                    let br = Rect::from_min_size(r.right_bottom() - vec2(g.size().x + 10.0, 18.0), vec2(g.size().x + 6.0, 14.0));
                    p.rect_filled(br, 3.0, Color32::from_black_alpha(150));
                    p.galley(br.left_top() + vec2(3.0, 0.5), g, Color32::WHITE);
                }
            }
            Some(ThumbState::Failed) => {
                let name = t.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                p.text(r.center() - vec2(0.0, 6.0), egui::Align2::CENTER_CENTER, if t.video { "Video" } else { "Photo" }, egui::FontId::proportional(11.0), theme::TEXT_DIM);
                p.text(r.center() + vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, super::jobs::elide(&name, 16), egui::FontId::proportional(10.0), theme::TEXT_FAINT);
            }
            _ => {
                p.rect_filled(r.shrink(r.width() * 0.3), 3.0, theme::BG3);
            }
        }
        if self.making.contains(&t.file) {
            // Its quick preview is being made: a bar that slides along the bottom.
            let w = r.width() * 0.35;
            let phase = (ui.input(|i| i.time) * 0.8).fract() as f32;
            let x = r.left() + (r.width() + w) * phase - w;
            let bar = Rect::from_min_max(egui::pos2(x.max(r.left()), r.bottom() - 3.0), egui::pos2((x + w).min(r.right()), r.bottom()));
            p.rect_filled(bar, 1.0, theme::ACCENT);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }
        if previewing {
            p.rect_stroke(r, 3.0, egui::Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Inside);
        } else if resp.hovered() {
            p.rect_stroke(r, 3.0, egui::Stroke::new(1.0, theme::TEXT_DIM), egui::StrokeKind::Inside);
        }
        // The select circle, top right.
        let c = r.right_top() + vec2(-13.0, 13.0);
        let circle = Rect::from_center_size(c, vec2(24.0, 24.0));
        let hot = ui.rect_contains_pointer(circle);
        if t.checked {
            p.circle_filled(c, 9.0, theme::ACCENT);
            p.circle_stroke(c, 9.0, egui::Stroke::new(1.5, Color32::WHITE));
            p.line_segment([c + vec2(-4.0, 0.0), c + vec2(-1.0, 3.5)], egui::Stroke::new(2.0, theme::TEXT_ON_ACCENT));
            p.line_segment([c + vec2(-1.0, 3.5), c + vec2(4.5, -3.5)], egui::Stroke::new(2.0, theme::TEXT_ON_ACCENT));
        } else if hot || resp.hovered() {
            p.circle_filled(c, 9.0, Color32::from_black_alpha(90));
            p.circle_stroke(c, 9.0, egui::Stroke::new(1.5, Color32::WHITE));
        }
        if resp.clicked() {
            if hot || ui.input(|i| i.modifiers.ctrl || i.modifiers.command) {
                ev.toggled.push(t.key.clone());
            } else {
                ev.preview = Some((t.key.clone(), t.file.clone()));
            }
        }
        if resp.double_clicked() && !hot {
            ev.toggled.push(t.key.clone());
        }
        if !hot {
            resp.on_hover_text_at_pointer(t.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        }
    }
}

// ---- dates ------------------------------------------------------------------------------------

/// "Today", "Yesterday", "Tuesday Dec 8" this year, "Dec 8 2025" before.
pub fn day_label(key: &str, today: razor_import::Ymd) -> String {
    const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const WD: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let Some(d) = razor_import::Ymd::parse(key).filter(|_| key.len() == 10) else {
        return key.to_string();
    };
    if d == today {
        return "Today".into();
    }
    if d == today.add_days(-1) {
        return "Yesterday".into();
    }
    let m = MON[(d.month.clamp(1, 12) - 1) as usize];
    if d.year == today.year {
        format!("{} {m} {}", WD[weekday(d)], d.day)
    } else {
        format!("{m} {} {}", d.day, d.year)
    }
}

/// 0 is Monday.
fn weekday(d: razor_import::Ymd) -> usize {
    // Days since 1970-01-01 (a Thursday), Howard Hinnant's days_from_civil.
    let y = d.year as i64 - (d.month <= 2) as i64;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = d.month as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d.day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    (days + 3).rem_euclid(7) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_import::Ymd;

    #[test]
    fn day_labels_read_like_photos() {
        let today = Ymd::new(2026, 12, 10);
        assert_eq!(day_label("2026-12-10", today), "Today");
        assert_eq!(day_label("2026-12-09", today), "Yesterday");
        assert_eq!(day_label("2026-12-08", today), "Tuesday Dec 8");
        assert_eq!(day_label("2025-07-04", today), "Jul 4 2025");
        assert_eq!(day_label("2026-11", today), "2026-11");
        assert_eq!(weekday(Ymd::new(1970, 1, 1)), 3);
        assert_eq!(weekday(Ymd::new(2026, 12, 10)), 3);
    }

    #[test]
    fn times_and_fits() {
        assert_eq!(mmss(0.4), "0:00");
        assert_eq!(mmss(75.0), "1:15");
        assert_eq!(mmss(3725.0), "1:02:05");
        assert_eq!(fit((1080, 1920), 224), (126, 224));
        assert_eq!(fit((100, 50), 224), (100, 50));
    }

    /// Asks the shell for an iCloud-only file's thumbnail and checks it stayed in iCloud.
    /// `RAZOR_CLOUD_FILE=<a file Explorer shows with the cloud icon> cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn shell_thumbnail_does_not_download() {
        let Some(f) = std::env::var_os("RAZOR_CLOUD_FILE").map(PathBuf::from) else { return };
        assert!(cloud_only(&f), "{} is already downloaded", f.display());
        #[cfg(windows)]
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let t = load_thumb(&f);
        eprintln!("thumb: {:?}, duration {:?}", t.as_ref().map(|t| [t.image.width(), t.image.height()]), t.as_ref().and_then(|t| t.duration));
        assert!(t.is_some(), "no shell thumbnail");
        assert!(cloud_only(&f), "asking for the thumbnail downloaded the file");
    }
}
