//! Single-producer single-consumer ring of fixed-size audio blocks between the mixer thread
//! (producer) and the device callback (consumer). Wait-free on both sides, no allocation
//! after construction.
//!
//! Each block carries the timeline position of its first frame and how far the timeline moves
//! per frame, so the callback can tell exactly which timeline instant is coming out of the
//! speakers (the playback clock), even at shuttle speeds or in reverse.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Frames per block. About 5.3 ms at 48 kHz.
pub const BLOCK_FRAMES: usize = 256;
/// Blocks hold at most stereo (the device callback maps to the device's channels).
pub const BLOCK_CHANNELS: usize = 2;

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct BlockHeader {
    /// Transport epoch the block was rendered for. Blocks from an older epoch are skipped.
    pub epoch: u64,
    /// Sequence number, increasing across epochs. Indexes the meter history.
    pub seq: u64,
    /// Timeline time (flicks) of the first frame.
    pub time: i64,
    /// Timeline flicks per output frame (negative in reverse, 0 for silence).
    pub step: f64,
    pub frames: u32,
    pub channels: u32,
    /// Sample rate the block was rendered at; blocks that don't match the device are dropped.
    pub rate: u32,
}

#[derive(Clone)]
pub struct Block {
    pub header: BlockHeader,
    pub samples: [f32; BLOCK_FRAMES * BLOCK_CHANNELS],
}

impl Default for Block {
    fn default() -> Self {
        Block { header: BlockHeader::default(), samples: [0.0; BLOCK_FRAMES * BLOCK_CHANNELS] }
    }
}

pub struct BlockRing {
    slots: Box<[UnsafeCell<Block>]>,
    /// Next slot to read (consumer owns).
    head: AtomicUsize,
    /// Next slot to write (producer owns).
    tail: AtomicUsize,
    /// Frames of the head block already consumed (consumer owns; survives a stream rebuild).
    cursor: AtomicUsize,
    consumer_busy: AtomicBool,
}

// Slots are only touched by the side that owns them according to head/tail.
unsafe impl Sync for BlockRing {}
unsafe impl Send for BlockRing {}

impl BlockRing {
    pub fn new(capacity: usize) -> BlockRing {
        let cap = capacity.max(2) + 1;
        BlockRing {
            slots: (0..cap).map(|_| UnsafeCell::new(Block::default())).collect(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            cursor: AtomicUsize::new(0),
            consumer_busy: AtomicBool::new(false),
        }
    }

    /// Blocks the ring can hold.
    pub fn capacity(&self) -> usize {
        self.slots.len() - 1
    }

    /// Blocks currently queued.
    pub fn len(&self) -> usize {
        let h = self.head.load(Ordering::Acquire);
        let t = self.tail.load(Ordering::Acquire);
        (t + self.slots.len() - h) % self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Producer: the next free block to fill, or None when full. Call `push` after filling.
    ///
    /// # Safety
    /// Only the single producer thread may call `write_slot` and `push`.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn write_slot(&self) -> Option<&mut Block> {
        let t = self.tail.load(Ordering::Relaxed);
        let next = (t + 1) % self.slots.len();
        if next == self.head.load(Ordering::Acquire) {
            return None;
        }
        Some(unsafe { &mut *self.slots[t].get() })
    }

    /// Producer: publish the block returned by `write_slot`.
    ///
    /// # Safety
    /// Only the single producer thread, after filling the slot from `write_slot`.
    pub unsafe fn push(&self) {
        let t = self.tail.load(Ordering::Relaxed);
        self.tail.store((t + 1) % self.slots.len(), Ordering::Release);
    }

    /// Consumer: the oldest queued block.
    ///
    /// # Safety
    /// Only the single consumer (the device callback) may call `peek`, `pop` and the cursor
    /// methods. `AudioOutput` guarantees one stream exists at a time.
    pub unsafe fn peek(&self) -> Option<&Block> {
        let h = self.head.load(Ordering::Relaxed);
        if h == self.tail.load(Ordering::Acquire) {
            return None;
        }
        Some(unsafe { &*self.slots[h].get() })
    }

    /// Consumer: release the oldest block.
    ///
    /// # Safety
    /// See `peek`.
    pub unsafe fn pop(&self) {
        let h = self.head.load(Ordering::Relaxed);
        self.head.store((h + 1) % self.slots.len(), Ordering::Release);
        self.cursor.store(0, Ordering::Relaxed);
    }

    pub fn cursor(&self) -> usize {
        self.cursor.load(Ordering::Relaxed)
    }

    pub fn set_cursor(&self, c: usize) {
        self.cursor.store(c, Ordering::Relaxed);
    }

    /// Claim the consumer side (debug guard against two streams at once).
    pub fn claim_consumer(&self) -> bool {
        self.consumer_busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    pub fn release_consumer(&self) {
        self.consumer_busy.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn spsc_threads_keep_order() {
        let ring = Arc::new(BlockRing::new(8));
        let p = ring.clone();
        let producer = std::thread::spawn(move || {
            let mut seq = 0u64;
            while seq < 20000 {
                if let Some(b) = unsafe { p.write_slot() } {
                    b.header.seq = seq;
                    b.samples[0] = seq as f32;
                    unsafe { p.push() };
                    seq += 1;
                } else {
                    std::thread::yield_now();
                }
            }
        });
        let mut want = 0u64;
        while want < 20000 {
            if let Some(b) = unsafe { ring.peek() } {
                assert_eq!(b.header.seq, want);
                assert_eq!(b.samples[0], want as f32);
                unsafe { ring.pop() };
                want += 1;
            } else {
                std::thread::yield_now();
            }
        }
        producer.join().unwrap();
        assert!(ring.is_empty());
    }

    #[test]
    fn full_ring_refuses_writes() {
        let ring = BlockRing::new(3);
        for _ in 0..3 {
            assert!(unsafe { ring.write_slot() }.is_some());
            unsafe { ring.push() };
        }
        assert!(unsafe { ring.write_slot() }.is_none());
        assert_eq!(ring.len(), 3);
        unsafe { ring.pop() };
        assert!(unsafe { ring.write_slot() }.is_some());
    }
}
