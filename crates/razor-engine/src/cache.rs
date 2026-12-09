//! Composited-frame cache, keyed by (target, frame, preview scale) and validated by revision.
//!
//! Each entry remembers the project revision it was last valid at and the content fingerprint
//! it was rendered from. A lookup at the current revision is a plain hash hit. After an edit the
//! entry is stale until someone asks for it; the caller then re-resolves that one frame and
//! calls `revalidate` with the new fingerprint, which either moves the entry to the new revision
//! (the edit didn't touch this frame) or drops it. So edits never flush the whole cache, and
//! nothing walks every entry on the engine thread.

use crate::{FrameHandle, Target};
use std::collections::HashMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FrameKey {
    pub target: Target,
    pub frame: i64,
    /// Preview scale in thousandths (500 = half resolution).
    pub scale: u16,
}

struct Entry<O> {
    frame: O,
    fingerprint: u64,
    revision: u64,
    bytes: usize,
    used: u64,
}

pub(crate) enum Lookup<O> {
    Hit(O),
    /// Cached at an older revision with this fingerprint.
    Stale(u64),
    Miss,
}

pub(crate) struct FrameCache<O> {
    map: HashMap<FrameKey, Entry<O>>,
    bytes: usize,
    budget: usize,
    tick: u64,
}

impl<O: FrameHandle> FrameCache<O> {
    pub fn new(budget: usize) -> FrameCache<O> {
        FrameCache { map: HashMap::with_capacity(512), bytes: 0, budget, tick: 0 }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
        self.evict(None);
    }

    pub fn lookup(&mut self, key: &FrameKey, revision: u64) -> Lookup<O> {
        self.tick += 1;
        match self.map.get_mut(key) {
            Some(e) if e.revision == revision => {
                e.used = self.tick;
                Lookup::Hit(e.frame.clone())
            }
            Some(e) => Lookup::Stale(e.fingerprint),
            None => Lookup::Miss,
        }
    }

    /// Anything cached under `key`, at any revision.
    pub fn contains(&self, key: &FrameKey) -> bool {
        self.map.contains_key(key)
    }

    /// Hit at `revision` without touching LRU order.
    pub fn peek(&self, key: &FrameKey, revision: u64) -> Option<&O> {
        self.map.get(key).filter(|e| e.revision == revision).map(|e| &e.frame)
    }

    /// The entry under `key` was made from `fingerprint`'s content? Then it's valid at
    /// `revision`; otherwise it goes.
    pub fn revalidate(&mut self, key: &FrameKey, revision: u64, fingerprint: u64) -> Option<O> {
        self.tick += 1;
        let e = self.map.get_mut(key)?;
        if e.fingerprint == fingerprint {
            e.revision = revision;
            e.used = self.tick;
            return Some(e.frame.clone());
        }
        let e = self.map.remove(key).unwrap();
        self.bytes -= e.bytes;
        None
    }

    pub fn insert(&mut self, key: FrameKey, frame: O, fingerprint: u64, revision: u64) {
        self.tick += 1;
        let bytes = frame.byte_size();
        if let Some(old) = self.map.insert(key, Entry { frame, fingerprint, revision, bytes, used: self.tick }) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        self.evict(Some(key));
    }

    fn evict(&mut self, keep: Option<FrameKey>) {
        while self.bytes > self.budget && self.map.len() > keep.is_some() as usize {
            let victim = self
                .map
                .iter()
                .filter(|(k, _)| Some(**k) != keep)
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| *k);
            let Some(k) = victim else { break };
            let e = self.map.remove(&k).unwrap();
            self.bytes -= e.bytes;
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockOutput;
    use razor_core::SequenceId;
    use std::sync::Arc;

    fn key(f: i64) -> FrameKey {
        FrameKey { target: Target::Sequence(SequenceId(1)), frame: f, scale: 1000 }
    }
    fn frame(f: i64) -> Arc<MockOutput> {
        Arc::new(MockOutput { time: razor_core::Time(f), bytes: 100, ..Default::default() })
    }

    #[test]
    fn lru_respects_budget() {
        let mut c = FrameCache::new(350);
        for f in 0..3 {
            c.insert(key(f), frame(f), f as u64, 1);
        }
        assert!(matches!(c.lookup(&key(0), 1), Lookup::Hit(_)));
        c.insert(key(3), frame(3), 3, 1);
        assert_eq!(c.len(), 3);
        assert!(matches!(c.lookup(&key(1), 1), Lookup::Miss), "least recently used goes first");
        assert!(matches!(c.lookup(&key(0), 1), Lookup::Hit(_)));
        assert_eq!(c.bytes(), 300);
    }

    #[test]
    fn stale_entries_revalidate_by_fingerprint() {
        let mut c = FrameCache::new(10_000);
        c.insert(key(0), frame(0), 77, 1);
        c.insert(key(1), frame(1), 88, 1);
        assert!(matches!(c.lookup(&key(0), 2), Lookup::Stale(77)));
        assert!(c.revalidate(&key(0), 2, 77).is_some());
        assert!(matches!(c.lookup(&key(0), 2), Lookup::Hit(_)));
        assert!(c.revalidate(&key(1), 2, 99).is_none());
        assert!(matches!(c.lookup(&key(1), 2), Lookup::Miss));
        assert_eq!(c.bytes(), 100);
    }
}
