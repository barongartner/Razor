//! `FrameCache`: decoded frames kept in RAM, least recently used out first, under a byte
//! budget. Shared between the decode workers (which fill it) and the engine (which reads it).

use crate::frame::VideoFrame;
use parking_lot::Mutex;
use razor_core::{MediaId, Time};
use std::collections::{BTreeMap, HashMap};

/// Default budget: about 160 1080p frames, or 5 seconds of three stacked 1080p30 layers.
pub const DEFAULT_FRAME_CACHE_BYTES: usize = 512 << 20;

/// A cached frame's identity. `index` is the frame's number at its stream's nominal rate
/// (`VideoFrame::index`); `proxy` keeps proxy and original frames apart.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrameKey {
    pub media: MediaId,
    pub index: i64,
    pub proxy: bool,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub inserts: u64,
    pub evictions: u64,
}

type TimeKey = (MediaId, bool, Time);

struct Entry {
    frame: VideoFrame,
    tick: u64,
    bytes: usize,
}

struct Inner {
    budget: usize,
    bytes: usize,
    tick: u64,
    by_time: BTreeMap<TimeKey, Entry>,
    by_index: HashMap<FrameKey, Time>,
    lru: BTreeMap<u64, TimeKey>,
    stats: CacheStats,
}

pub struct FrameCache {
    inner: Mutex<Inner>,
}

impl Default for FrameCache {
    fn default() -> Self {
        FrameCache::new(DEFAULT_FRAME_CACHE_BYTES)
    }
}

impl Inner {
    fn touch(&mut self, k: TimeKey) {
        self.tick += 1;
        let t = self.tick;
        if let Some(e) = self.by_time.get_mut(&k) {
            self.lru.remove(&e.tick);
            e.tick = t;
            self.lru.insert(t, k);
        }
    }

    fn remove(&mut self, k: TimeKey) -> Option<Entry> {
        let e = self.by_time.remove(&k)?;
        self.lru.remove(&e.tick);
        self.by_index.remove(&FrameKey { media: k.0, index: e.frame.index, proxy: k.1 });
        self.bytes -= e.bytes;
        Some(e)
    }

    fn evict_to(&mut self, budget: usize, out: &mut Vec<VideoFrame>) {
        while self.bytes > budget {
            let Some((_, k)) = self.lru.pop_first() else { break };
            if let Some(e) = self.remove(k) {
                self.stats.evictions += 1;
                out.push(e.frame);
            }
        }
    }

    /// Cached frame of (media, proxy) showing at `t`.
    fn covering(&self, media: MediaId, proxy: bool, t: Time) -> Option<TimeKey> {
        let (k, e) = self.by_time.range(..=(media, proxy, t)).next_back()?;
        (k.0 == media && k.1 == proxy && t < e.frame.pts + e.frame.duration).then_some(*k)
    }
}

impl FrameCache {
    pub fn new(budget_bytes: usize) -> FrameCache {
        FrameCache {
            inner: Mutex::new(Inner {
                budget: budget_bytes,
                bytes: 0,
                tick: 0,
                by_time: BTreeMap::new(),
                by_index: HashMap::new(),
                lru: BTreeMap::new(),
                stats: CacheStats::default(),
            }),
        }
    }

    /// Add a frame of `media`. Replaces a frame with the same pts. Evicts least recently used
    /// frames past the budget (the evicted pixels are freed after the lock is released).
    pub fn insert(&self, media: MediaId, frame: VideoFrame) {
        let mut evicted = Vec::new();
        {
            let mut g = self.inner.lock();
            let k = (media, frame.from_proxy, frame.pts);
            if let Some(old) = g.remove(k) {
                evicted.push(old.frame);
            }
            let bytes = frame.byte_size();
            g.tick += 1;
            let tick = g.tick;
            g.by_index.insert(FrameKey { media, index: frame.index, proxy: frame.from_proxy }, frame.pts);
            g.by_time.insert(k, Entry { frame, tick, bytes });
            g.lru.insert(tick, k);
            g.bytes += bytes;
            g.stats.inserts += 1;
            let budget = g.budget;
            g.evict_to(budget, &mut evicted);
        }
        drop(evicted);
    }

    /// Frame by key.
    pub fn get(&self, key: FrameKey) -> Option<VideoFrame> {
        let mut g = self.inner.lock();
        let found = g.by_index.get(&key).map(|t| (key.media, key.proxy, *t));
        match found {
            Some(k) => {
                g.touch(k);
                g.stats.hits += 1;
                g.by_time.get(&k).map(|e| e.frame.clone())
            }
            None => {
                g.stats.misses += 1;
                None
            }
        }
    }

    /// The cached frame showing at source time `t` (pts <= t < pts + duration).
    pub fn get_at(&self, media: MediaId, proxy: bool, t: Time) -> Option<VideoFrame> {
        let mut g = self.inner.lock();
        match g.covering(media, proxy, t) {
            Some(k) => {
                g.touch(k);
                g.stats.hits += 1;
                g.by_time.get(&k).map(|e| e.frame.clone())
            }
            None => {
                g.stats.misses += 1;
                None
            }
        }
    }

    /// Does not count as a use.
    pub fn contains_at(&self, media: MediaId, proxy: bool, t: Time) -> bool {
        self.inner.lock().covering(media, proxy, t).is_some()
    }

    /// The cached frame of `media` closest to `t` (by distance to the time it shows), for
    /// showing something while the exact frame decodes (scrubbing). Does not count as a use.
    pub fn nearest(&self, media: MediaId, proxy: bool, t: Time) -> Option<VideoFrame> {
        let g = self.inner.lock();
        let below = g.by_time.range((media, proxy, Time(i64::MIN))..=(media, proxy, t)).next_back();
        let above = g.by_time.range((media, proxy, t)..=(media, proxy, Time(i64::MAX))).next();
        let pick = match (below, above) {
            (Some(b), Some(a)) => {
                let gap_below = (t - (b.1.frame.pts + b.1.frame.duration)).max(Time::ZERO);
                if gap_below <= a.0.2 - t { b } else { a }
            }
            (Some(b), None) => b,
            (None, Some(a)) => a,
            (None, None) => return None,
        };
        Some(pick.1.frame.clone())
    }

    /// Drop every frame of `media` (relinked or removed).
    pub fn remove_media(&self, media: MediaId) {
        let mut gone = Vec::new();
        {
            let mut g = self.inner.lock();
            let keys: Vec<TimeKey> = g
                .by_time
                .range((media, false, Time(i64::MIN))..=(media, true, Time(i64::MAX)))
                .map(|(k, _)| *k)
                .collect();
            for k in keys {
                if let Some(e) = g.remove(k) {
                    gone.push(e.frame);
                }
            }
        }
        drop(gone);
    }

    pub fn clear(&self) {
        let old = {
            let mut g = self.inner.lock();
            g.by_index.clear();
            g.lru.clear();
            g.bytes = 0;
            std::mem::take(&mut g.by_time)
        };
        drop(old);
    }

    pub fn set_budget(&self, bytes: usize) {
        let mut evicted = Vec::new();
        {
            let mut g = self.inner.lock();
            g.budget = bytes;
            g.evict_to(bytes, &mut evicted);
        }
        drop(evicted);
    }

    pub fn budget(&self) -> usize {
        self.inner.lock().budget
    }
    pub fn bytes(&self) -> usize {
        self.inner.lock().bytes
    }
    pub fn len(&self) -> usize {
        self.inner.lock().by_time.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn stats(&self) -> CacheStats {
        self.inner.lock().stats
    }
}
