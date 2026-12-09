//! The engine's `DecodeService` on razor-media's `DecodePool`.
//!
//! One `DecodeHub` owns the pool, its frame cache and a forwarder thread. Each engine gets its
//! own `MediaDecoder` handle from the hub, because engine request ids are only unique within
//! one engine (two engines both start counting at 1).
//!
//! Mapping:
//! - Every engine request becomes one pool request in a lane of its own, so cancelling a
//!   request is `cancel_lane` on that lane: queued work is dropped, running work stops at the
//!   next frame. The lane number also carries the reply back to the right engine.
//! - `DecodeMode::Accurate` is `Accuracy::Exact`; `Fast` is `Accuracy::Fast` (the keyframe at
//!   or before the time, or a frame already decoded nearer). `exact` is always true for
//!   Accurate, and for Fast only when the frame returned shows at the requested time.
//! - `Priority::Now`, `Soon`, `Background` are pool priorities 2, 1, 0 (FIFO within each).
//! - Each engine is its own decoder group, so the source and program monitors reading one file
//!   use a decoder each.
//! - Proxy or original: the engine already picked the file (`razor_engine::choose_file`, from
//!   `MediaItem::proxy` and `ProjectSettings::proxy_mode`). The hub tells the two apart by path,
//!   so proxy frames are cached apart from original frames and come out with `from_proxy` set,
//!   and every frame carries the original's upright size for the compositor.
//! - Files the project doesn't list (render previews, a proxy the hub hasn't been told about)
//!   are cached under a stable made-up id from their path, never under a media's id.
//!
//! `submit` never blocks for more than a cache lookup and a queue push. Every request gets
//! exactly one `DecodeResult` unless it is cancelled first.

use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::{Mutex, RwLock};
use razor_core::{MediaId, MediaItem, Project, Time};
use razor_engine::{DecodeMode, DecodeRequest, DecodeResult, DecodeService, DecodedFrame, Priority, RequestId};
use razor_media::{Accuracy, DecodePool, FrameCache, FrameReply, FrameRequest, PoolConfig, VideoFrame};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;

/// A decoded picture as the compositor gets it: razor-media's `VideoFrame` (native layout, not
/// rotated, see razor-media's crate docs) plus what the compositor needs to place it.
#[derive(Clone, Debug)]
pub struct MediaFrame {
    pub video: VideoFrame,
    /// The bin item, None for render-preview files.
    pub media: Option<MediaId>,
    /// Upright size of the ORIGINAL file. A proxy frame is smaller (`video.from_proxy`); draw
    /// it at this size so proxy and original line up exactly.
    pub display_size: (u32, u32),
}

impl MediaFrame {
    pub fn from_proxy(&self) -> bool {
        self.video.from_proxy
    }
}

/// Media id for a file the project doesn't list (render previews): high bit set, so it never
/// meets a real id.
pub fn file_media_id(path: &str) -> MediaId {
    MediaId(razor_media::fnv1a(path.as_bytes()) | (1 << 63))
}

#[derive(Clone, Debug, PartialEq)]
struct FileFacts {
    media: MediaId,
    proxy: bool,
    display: (u32, u32),
}

/// What decides whether a media item's cached frames are still good.
#[derive(Clone, Debug, PartialEq)]
struct MediaFiles {
    path: String,
    file_size: u64,
    proxy: Option<String>,
}

impl MediaFiles {
    fn of(m: &MediaItem) -> MediaFiles {
        MediaFiles { path: m.path.clone(), file_size: m.info.file_size, proxy: m.proxy.as_ref().map(|p| p.path.clone()) }
    }
}

#[derive(Default)]
struct Files {
    by_path: HashMap<String, FileFacts>,
    media: HashMap<MediaId, MediaFiles>,
}

struct Pending {
    owner: u64,
    id: RequestId,
    mode: DecodeMode,
    time: Time,
    media: Option<MediaId>,
    display: Option<(u32, u32)>,
    reply: Sender<DecodeResult<MediaFrame>>,
}

#[derive(Default)]
struct Book {
    /// Pool lane to the engine request it answers.
    pending: HashMap<u64, Pending>,
    /// (decoder handle, engine request id) to pool lane.
    lanes: HashMap<(u64, RequestId), u64>,
}

struct HubInner {
    pool: DecodePool,
    files: RwLock<Files>,
    book: Mutex<Book>,
    reply_tx: Sender<FrameReply>,
    next_lane: AtomicU64,
    next_owner: AtomicU64,
    submitted: AtomicU64,
    delivered: AtomicU64,
}

/// The decode pool and everything shared by the engines' decoders.
pub struct DecodeHub {
    inner: Arc<HubInner>,
    _forwarder: JoinHandle<()>,
}

impl DecodeHub {
    pub fn new(cfg: PoolConfig, cache_bytes: usize) -> Arc<DecodeHub> {
        let cache = Arc::new(FrameCache::new(cache_bytes));
        let (reply_tx, reply_rx) = unbounded::<FrameReply>();
        let inner = Arc::new(HubInner {
            pool: DecodePool::new(cfg, cache),
            files: RwLock::new(Files::default()),
            book: Mutex::new(Book::default()),
            reply_tx,
            next_lane: AtomicU64::new(1),
            next_owner: AtomicU64::new(1),
            submitted: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
        });
        let fwd = {
            let inner = inner.clone();
            std::thread::Builder::new().name("razor-decode-replies".into()).spawn(move || forward(inner, reply_rx)).expect("spawn decode forwarder")
        };
        Arc::new(DecodeHub { inner, _forwarder: fwd })
    }

    /// A `DecodeService` for one engine.
    pub fn decoder(self: &Arc<Self>) -> Arc<MediaDecoder> {
        Arc::new(MediaDecoder { hub: self.clone(), owner: self.inner.next_owner.fetch_add(1, Ordering::Relaxed) })
    }

    /// Learn which paths are originals and which are proxies, and drop cached frames and idle
    /// decoders of files that changed (relinked, replaced, proxy remade). Call before the
    /// engines see the project.
    pub fn set_project(&self, p: &Project) {
        let mut by_path = HashMap::with_capacity(p.media.len() * 2);
        let mut media = HashMap::with_capacity(p.media.len());
        for m in &p.media {
            let display = m.info.display_size().unwrap_or((0, 0));
            by_path.insert(m.path.clone(), FileFacts { media: m.id, proxy: false, display });
            if let Some(px) = m.proxy.as_ref().filter(|px| !px.path.is_empty()) {
                by_path.insert(px.path.clone(), FileFacts { media: m.id, proxy: true, display });
            }
            media.insert(m.id, MediaFiles::of(m));
        }
        let mut stale: Vec<(MediaId, Vec<String>)> = Vec::new();
        {
            let mut f = self.inner.files.write();
            for (id, old) in &f.media {
                if media.get(id) != Some(old) {
                    let mut paths = vec![old.path.clone()];
                    paths.extend(old.proxy.clone());
                    stale.push((*id, paths));
                }
            }
            f.by_path = by_path;
            f.media = media;
        }
        for (id, paths) in stale {
            self.inner.pool.cache().remove_media(id);
            for p in paths {
                self.inner.pool.forget_file(Path::new(&p));
            }
        }
    }

    pub fn pool(&self) -> &DecodePool {
        &self.inner.pool
    }
    pub fn cache(&self) -> &Arc<FrameCache> {
        self.inner.pool.cache()
    }
    /// Requests submitted and results delivered so far (all engines).
    pub fn counts(&self) -> (u64, u64) {
        (self.inner.submitted.load(Ordering::Relaxed), self.inner.delivered.load(Ordering::Relaxed))
    }
    /// Requests waiting for a result right now.
    pub fn outstanding(&self) -> usize {
        self.inner.book.lock().pending.len()
    }
}

/// Moves pool replies to the engines that asked, in engine terms. Holds the hub weakly: it
/// exits once the hub (and with it the pool and the reply sender) is gone.
fn forward(inner: Arc<HubInner>, rx: Receiver<FrameReply>) {
    let weak = Arc::downgrade(&inner);
    drop(inner);
    loop {
        let r = match rx.recv_timeout(std::time::Duration::from_millis(500)) {
            Ok(r) => r,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if weak.strong_count() == 0 {
                    return;
                }
                continue;
            }
            Err(_) => return,
        };
        let Some(inner) = weak.upgrade() else { return };
        let p = {
            let mut b = inner.book.lock();
            let p = b.pending.remove(&r.lane);
            if let Some(p) = &p {
                b.lanes.remove(&(p.owner, p.id));
            }
            p
        };
        let Some(p) = p else { continue };
        inner.delivered.fetch_add(1, Ordering::Relaxed);
        if decode_log() {
            let how = if r.result.is_err() { "failed" } else if r.from_cache { "from the cache" } else { "decoded" };
            eprintln!("decode: engine {} gets {} at {:.3} s, {how}", p.owner, p.id, p.time.secs());
        }
        let result = r.result.map(|video| {
            let exact = match p.mode {
                DecodeMode::Accurate => true,
                DecodeMode::Fast => shows_at(&video, p.time),
            };
            let display = p.display.filter(|d| d.0 > 0 && d.1 > 0).unwrap_or_else(|| video.display_size());
            DecodedFrame { pts: video.pts, exact, frame: MediaFrame { video, media: p.media, display_size: display } }
        });
        let _ = p.reply.send(DecodeResult { id: p.id, result });
    }
}

/// `RAZOR_DECODE_LOG=1`: print every request and result (diagnosing playback).
fn decode_log() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RAZOR_DECODE_LOG").is_some())
}

/// True when `f` is the frame on screen at `t` (stills show at every time).
pub fn shows_at(f: &VideoFrame, t: Time) -> bool {
    if f.duration <= Time::ZERO || f.duration >= Time::MAX {
        return f.pts <= t;
    }
    f.pts <= t && t < f.pts + f.duration
}

fn priority(p: Priority) -> i32 {
    match p {
        Priority::Now => 2,
        Priority::Soon => 1,
        Priority::Background => 0,
    }
}

/// One engine's view of the decode pool.
pub struct MediaDecoder {
    hub: Arc<DecodeHub>,
    owner: u64,
}

impl MediaDecoder {
    pub fn hub(&self) -> &Arc<DecodeHub> {
        &self.hub
    }
}

impl DecodeService for MediaDecoder {
    type Frame = MediaFrame;

    fn submit(&self, req: DecodeRequest, reply: &Sender<DecodeResult<MediaFrame>>) {
        let inner = &self.hub.inner;
        // A path the project doesn't list (render previews, or a proxy the hub hasn't heard of
        // yet) caches under its own made-up id, so its frames can never stand in for the
        // media's original or proxy frames.
        let facts = inner.files.read().by_path.get(&*req.path).cloned();
        let (media, proxy, display) = match &facts {
            Some(f) => (f.media, f.proxy, Some(f.display)),
            None => (file_media_id(&req.path), false, None),
        };
        let lane = inner.next_lane.fetch_add(1, Ordering::Relaxed);
        {
            let mut b = inner.book.lock();
            b.pending.insert(
                lane,
                Pending { owner: self.owner, id: req.id, mode: req.mode, time: req.time, media: req.media, display, reply: reply.clone() },
            );
            b.lanes.insert((self.owner, req.id), lane);
        }
        inner.submitted.fetch_add(1, Ordering::Relaxed);
        if decode_log() {
            eprintln!("decode: engine {} asks {} at {:.3} s {:?} {:?} (lane {lane})", self.owner, req.id, req.time.secs(), req.mode, req.priority);
        }
        let accuracy = match req.mode {
            DecodeMode::Accurate => Accuracy::Exact,
            DecodeMode::Fast => Accuracy::Fast,
        };
        let fr = FrameRequest {
            media,
            path: PathBuf::from(&*req.path),
            proxy,
            time: req.time,
            accuracy,
            lane,
            priority: priority(req.priority),
            // Each engine decodes on its own decoders: two monitors on one clip never seek
            // one decoder back and forth between their two places.
            group: self.owner,
        };
        inner.pool.request(fr, &inner.reply_tx);
    }

    fn cancel(&self, ids: &[RequestId]) {
        let inner = &self.hub.inner;
        let mut lanes = Vec::with_capacity(ids.len());
        {
            let mut b = inner.book.lock();
            for id in ids {
                if let Some(lane) = b.lanes.remove(&(self.owner, *id)) {
                    b.pending.remove(&lane);
                    lanes.push(lane);
                }
            }
        }
        for lane in lanes {
            inner.pool.cancel_lane(lane);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_up_ids_stay_clear_of_real_ones() {
        let a = file_media_id(r"F:\Cache\Render Previews\Preview 3.mkv");
        assert!(a.0 >= 1 << 63);
        assert_eq!(a, file_media_id(r"F:\Cache\Render Previews\Preview 3.mkv"));
        assert_ne!(a, file_media_id(r"F:\Cache\Render Previews\Preview 4.mkv"));
        assert!(priority(Priority::Now) > priority(Priority::Soon));
        assert!(priority(Priority::Soon) > priority(Priority::Background));
    }
}
