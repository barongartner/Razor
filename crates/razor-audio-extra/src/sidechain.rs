//! Sidechain ducking. The mixer publishes every track's block level to a [`SidechainBus`]
//! (lock-free: a fixed open-addressing table of atomics); `razor.audio.sidechain_duck` on
//! another track reads its source's level and turns its own track down while the source plays.
//!
//! # Mixer hook
//!
//! After a track's effects, fader and pan, once per block:
//!
//! ```ignore
//! let lvl = BlockLevel::measure(&buf);
//! let rms = ((lvl.sum_sq[0] + lvl.sum_sq[1]) / (2 * lvl.frames.max(1)) as f32).sqrt();
//! bus.publish(track.id.0, if audible { rms } else { 0.0 }, block_start_sample);
//! ```
//!
//! `block_start_sample` is the sequence-time sample the block starts at (the same clock as
//! the track effects' `Ctx::t`). A ducker ignores a level more than half a second away from
//! its own block, so a seek, a stopped source or a deleted track never leaves it stuck down.
//! Call [`SidechainBus::clear`] on a new graph if track ids get reused.
//!
//! Publishing is a few relaxed atomic stores and never blocks; the first publish for a new
//! track claims a slot with one compare-and-swap. The table holds [`SLOTS`] tracks.

use crate::util::*;
use razor_core::{EffectInstance, Time};
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

pub const SLOTS: usize = 256;

struct Slot {
    /// Track id + 1 (0 is empty).
    key: AtomicU64,
    level: AtomicU32,
    stamp: AtomicI64,
}

impl Slot {
    const fn new() -> Slot {
        Slot {
            key: AtomicU64::new(0),
            level: AtomicU32::new(0),
            stamp: AtomicI64::new(i64::MIN),
        }
    }
}

pub struct SidechainBus {
    slots: [Slot; SLOTS],
}

impl Default for SidechainBus {
    fn default() -> Self {
        SidechainBus::new()
    }
}

impl SidechainBus {
    pub const fn new() -> SidechainBus {
        SidechainBus {
            slots: [const { Slot::new() }; SLOTS],
        }
    }

    #[inline]
    fn home(track: u64) -> usize {
        (track.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize % SLOTS
    }

    fn find(&self, track: u64, claim: bool) -> Option<&Slot> {
        let key = track.wrapping_add(1);
        let h = Self::home(track);
        for i in 0..SLOTS {
            let s = &self.slots[(h + i) % SLOTS];
            let k = s.key.load(Ordering::Acquire);
            if k == key {
                return Some(s);
            }
            if k == 0 {
                if !claim {
                    return None;
                }
                match s
                    .key
                    .compare_exchange(0, key, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => return Some(s),
                    Err(k2) if k2 == key => return Some(s),
                    Err(_) => continue,
                }
            }
        }
        None
    }

    /// Publish a track's RMS level (linear) for the block starting at sequence sample `at`.
    /// Returns false only when the table is full.
    pub fn publish(&self, track: u64, rms: f32, at: i64) -> bool {
        match self.find(track, true) {
            Some(s) => {
                s.level.store(rms.max(0.0).to_bits(), Ordering::Relaxed);
                s.stamp.store(at, Ordering::Release);
                true
            }
            None => false,
        }
    }

    /// Last published (RMS, sample stamp) for `track`.
    pub fn level(&self, track: u64) -> Option<(f32, i64)> {
        let s = self.find(track, false)?;
        let at = s.stamp.load(Ordering::Acquire);
        Some((f32::from_bits(s.level.load(Ordering::Relaxed)), at))
    }

    /// Forget every level (keeps the slots claimed, so it stays lock-free and allocation-free).
    pub fn clear(&self) {
        for s in &self.slots {
            s.level.store(0, Ordering::Relaxed);
            s.stamp.store(i64::MIN, Ordering::Release);
        }
    }
}

/// The bus the playback mixer publishes to and [`crate::make`] wires duckers to.
pub fn global() -> Arc<SidechainBus> {
    static G: OnceLock<Arc<SidechainBus>> = OnceLock::new();
    G.get_or_init(|| Arc::new(SidechainBus::new())).clone()
}

/// `razor.audio.sidechain_duck`.
pub struct SidechainDuck {
    rate: f64,
    bus: Arc<SidechainBus>,
    source: Option<u64>,
    source_hash: u64,
    /// Current gain change in dB (<= 0).
    gr: f32,
    hold_left: usize,
    held_target: f32,
}

impl SidechainDuck {
    pub fn new(rate: f64, bus: Arc<SidechainBus>) -> SidechainDuck {
        SidechainDuck {
            rate,
            bus,
            source: None,
            source_hash: u64::MAX,
            gr: 0.0,
            hold_left: 0,
            held_target: 0.0,
        }
    }
    fn update_source(&mut self, e: &EffectInstance) {
        let text = ps(e, "source", "");
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for b in text.bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
        if h != self.source_hash {
            self.source_hash = h;
            self.source = parse_u64(text);
        }
    }
    /// Current gain reduction in dB (for a meter).
    pub fn reduction_db(&self) -> f32 {
        self.gr
    }
}

impl Processor for SidechainDuck {
    fn configure(&mut self, e: &EffectInstance) {
        self.update_source(e);
    }
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        self.update_source(e);
        let t = ctx.t;
        let thr = pf(e, "threshold", t, -35.0) as f32;
        let depth = pf(e, "depth", t, -12.0).min(0.0) as f32;
        let att = time_coef(pf(e, "attack", t, 30.0), self.rate) as f32;
        let rel = time_coef(pf(e, "release", t, 400.0), self.rate) as f32;
        let hold = (pf(e, "hold", t, 200.0).max(0.0) * 0.001 * self.rate) as usize;
        let now = t.samples(ctx.sample_rate());
        let stale = (self.rate * 0.5) as i64;
        let level_db = match self.source.and_then(|s| self.bus.level(s)) {
            Some((rms, at)) if at != i64::MIN && (now - at).abs() <= stale => lin_to_db(rms),
            _ => -160.0,
        };
        // Soft knee 6 dB wide centered on the threshold (RMS reads lower than peaks).
        let frac = ((level_db - thr + 3.0) / 6.0).clamp(0.0, 1.0);
        let target = depth * frac;
        if self.gr == 0.0 && self.held_target == 0.0 && target == 0.0 {
            return;
        }
        let ch = buf.channels;
        for i in 0..buf.frames {
            // Peak-hold on the target: deeper takes over at once, shallower waits out the hold.
            if target <= self.held_target {
                self.held_target = target;
                self.hold_left = hold;
            } else if self.hold_left > 0 {
                self.hold_left -= 1;
            } else {
                self.held_target = target;
            }
            let goal = self.held_target;
            let c = if goal < self.gr { att } else { rel };
            self.gr = goal + (self.gr - goal) * c;
            if goal == 0.0 && self.gr > -1e-4 {
                self.gr = 0.0;
            }
            let g = db_to_lin(self.gr);
            for k in 0..ch {
                buf.ch_mut(k)[i] *= g;
            }
        }
    }
    fn reset(&mut self) {
        self.gr = 0.0;
        self.hold_left = 0;
        self.held_target = 0.0;
    }
}

/// Sequence sample of a block start, for callers publishing levels.
pub fn stamp(t: Time, rate: u32) -> i64 {
    t.samples(rate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::testing::*;
    use razor_core::Value;

    #[test]
    fn bus_is_shared_across_threads() {
        let bus = Arc::new(SidechainBus::new());
        let b2 = bus.clone();
        std::thread::spawn(move || {
            for id in 0..200u64 {
                assert!(b2.publish(id * 977, id as f32 * 0.001, 5));
            }
        })
        .join()
        .unwrap();
        for id in 0..200u64 {
            assert_eq!(bus.level(id * 977), Some((id as f32 * 0.001, 5)));
        }
        assert_eq!(bus.level(3), None);
        bus.clear();
        assert_eq!(bus.level(977), Some((0.0, i64::MIN)));
    }

    #[test]
    fn ducks_while_source_plays_and_recovers() {
        let bus = Arc::new(SidechainBus::new());
        let mut e = inst("razor.audio.sidechain_duck");
        set(&mut e, "source", Value::Text("7".into()));
        let mut p = SidechainDuck::new(RATE, bus.clone());
        p.configure(&e);
        let block = 480;
        let mut buf = Planar::new(1, block);
        let mut levels = Vec::new();
        // 2 s of voice at -20 dBFS RMS, then 2 s of silence.
        for b in 0..400 {
            let at = (b * block) as i64;
            bus.publish(7, if b < 200 { 0.1 } else { 0.0 }, at);
            buf.set_len(1, block);
            buf.ch_mut(0).fill(0.5);
            p.process(
                &e,
                &Ctx {
                    rate: RATE,
                    t: Time::from_samples(at, 48000),
                },
                &mut buf,
            );
            levels.push(gain_to_db(buf.ch(0)[block - 1] as f64 / 0.5));
        }
        // Ducked by the full depth (-12 dB) within the first half second of voice.
        assert!((levels[60] + 12.0).abs() < 0.2, "{}", levels[60]);
        assert!((levels[199] + 12.0).abs() < 0.1);
        // Still held right after the voice stops, back within 0.2 dB of unity (4.5 release
        // time constants) two seconds later.
        assert!(levels[202] < -11.0, "{}", levels[202]);
        assert!(levels[399].abs() < 0.2, "{}", levels[399]);
    }

    #[test]
    fn stale_or_missing_source_does_nothing() {
        let bus = Arc::new(SidechainBus::new());
        bus.publish(2, 1.0, 0);
        let mut e = inst("razor.audio.sidechain_duck");
        set(&mut e, "source", Value::Text("2".into()));
        let mut p = SidechainDuck::new(RATE, bus.clone());
        p.configure(&e);
        // Ten seconds later the level is stale.
        let x = vec![vec![0.5f32; 4800]];
        let mut buf = Planar::new(1, 4800);
        buf.set_len(1, 4800);
        buf.ch_mut(0).copy_from_slice(&x[0]);
        p.process(
            &e,
            &Ctx {
                rate: RATE,
                t: Time::from_secs(10.0),
            },
            &mut buf,
        );
        assert!(buf.ch(0).iter().all(|v| *v == 0.5));
        let y = run_id(&inst("razor.audio.sidechain_duck"), &x);
        assert_eq!(y, x);
    }
}
