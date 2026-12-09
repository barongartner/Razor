//! Meters: per-track and master peak/RMS with ballistics, loudness (EBU R128 momentary,
//! short-term, integrated, true peak), and the lock-free history the UI reads.
//!
//! The mixer thread renders ahead of the speakers, so meter values are stored per rendered
//! block in a small history, and the UI reads the entry for the block that is audible right
//! now. Meters line up with what you hear, not with what was just mixed.

use crate::mixer::{BlockLevel, Mixer};
use ebur128::{EbuR128, Mode};
use razor_core::TrackId;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Floor for every dB value the meters report.
pub const SILENCE_DB: f32 = -100.0;
/// Tracks beyond this many still play but have no meter.
pub const MAX_METER_TRACKS: usize = 64;
/// Blocks of meter history: twice the output ring, so the audible block is never overwritten.
const SLOTS: usize = 640;
/// Peak meters fall at this rate.
pub const PEAK_FALL_DB_PER_S: f32 = 24.0;
/// RMS meters integrate over roughly this time constant.
pub const RMS_WINDOW_S: f32 = 0.3;

#[inline]
fn to_db(g: f32) -> f32 {
    if g <= 1e-5 { SILENCE_DB } else { (20.0 * g.log10()).max(SILENCE_DB) }
}

#[inline]
fn clamp_db(v: f64) -> f32 {
    if v.is_finite() { (v as f32).max(SILENCE_DB) } else { SILENCE_DB }
}

/// EBU R128 loudness of a stream of interleaved samples. Used live on the master bus and
/// offline for `loudness` and normalize. Mono counts as dual mono (it is heard on two
/// speakers); 5.1 uses the BS.1770 weights in L, R, C, LFE, Ls, Rs order.
pub struct LoudnessMeter {
    ebu: EbuR128,
    channels: usize,
}

impl LoudnessMeter {
    pub fn new(rate: u32, channels: usize) -> LoudnessMeter {
        let mode = Mode::M | Mode::S | Mode::I | Mode::LRA | Mode::TRUE_PEAK | Mode::SAMPLE_PEAK | Mode::HISTOGRAM;
        let mut ebu = EbuR128::new(channels.max(1) as u32, rate, mode).expect("valid loudness meter config");
        if channels <= 1 {
            // Mono plays on both speakers (the output duplicates it, and so do players of mono
            // exports): measure it as dual mono, as loud as the same audio in both channels.
            let _ = ebu.set_channel(0, ebur128::Channel::DualMono);
        }
        LoudnessMeter { ebu, channels: channels.max(1) }
    }
    pub fn add(&mut self, interleaved: &[f32]) {
        let _ = self.ebu.add_frames_f32(interleaved);
    }
    pub fn reset(&mut self) {
        self.ebu.reset();
    }
    /// LUFS over the last 400 ms.
    pub fn momentary(&self) -> f64 {
        self.ebu.loudness_momentary().unwrap_or(f64::NEG_INFINITY)
    }
    /// LUFS over the last 3 s.
    pub fn short_term(&self) -> f64 {
        self.ebu.loudness_shortterm().unwrap_or(f64::NEG_INFINITY)
    }
    /// Gated LUFS since the last reset.
    pub fn integrated(&self) -> f64 {
        self.ebu.loudness_global().unwrap_or(f64::NEG_INFINITY)
    }
    /// Loudness range in LU.
    pub fn range(&self) -> f64 {
        self.ebu.loudness_range().unwrap_or(0.0)
    }
    /// Highest true peak (4x oversampled) since the last reset, in dBTP.
    pub fn true_peak_db(&self) -> f64 {
        let mut m = 0.0f64;
        for c in 0..self.channels {
            m = m.max(self.ebu.true_peak(c as u32).unwrap_or(0.0));
        }
        if m <= 0.0 { f64::NEG_INFINITY } else { 20.0 * m.log10() }
    }
    /// Highest sample peak since the last reset, in dBFS.
    pub fn sample_peak_db(&self) -> f64 {
        let mut m = 0.0f64;
        for c in 0..self.channels {
            m = m.max(self.ebu.sample_peak(c as u32).unwrap_or(0.0));
        }
        if m <= 0.0 { f64::NEG_INFINITY } else { 20.0 * m.log10() }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct ChannelMeter {
    /// Falling peak, dBFS, left and right (mono shows the same on both).
    pub peak_db: [f32; 2],
    /// RMS over about 300 ms, dBFS.
    pub rms_db: [f32; 2],
}

impl ChannelMeter {
    pub const SILENT: ChannelMeter = ChannelMeter { peak_db: [SILENCE_DB; 2], rms_db: [SILENCE_DB; 2] };
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TrackMeter {
    pub track: TrackId,
    pub meter: ChannelMeter,
}

/// Everything the mixer page shows, for the instant that's audible now.
#[derive(Clone, Debug, PartialEq)]
pub struct MeterSnapshot {
    pub playing: bool,
    pub tracks: Vec<TrackMeter>,
    pub master: ChannelMeter,
    pub momentary_lufs: f32,
    pub short_term_lufs: f32,
    pub integrated_lufs: f32,
    pub true_peak_db: f32,
    /// Gain reduction by the master safety limiter (0 when it's idle). Below zero means the
    /// mix is too hot.
    pub limiting_db: f32,
}

impl Default for MeterSnapshot {
    fn default() -> Self {
        MeterSnapshot {
            playing: false,
            tracks: Vec::new(),
            master: ChannelMeter::SILENT,
            momentary_lufs: SILENCE_DB,
            short_term_lufs: SILENCE_DB,
            integrated_lufs: SILENCE_DB,
            true_peak_db: SILENCE_DB,
            limiting_db: 0.0,
        }
    }
}

#[derive(Copy, Clone, Debug, Default)]
struct Ballistics {
    peak: [f32; 2],
    ms: [f32; 2],
}

impl Ballistics {
    fn update(&mut self, l: &BlockLevel, fall: f32, rms_a: f32) {
        if l.frames == 0 {
            return;
        }
        let n = l.frames as f32;
        let fall_n = fall.powf(n);
        let a_n = rms_a.powf(n);
        for c in 0..2 {
            self.peak[c] = l.peak[c].max(self.peak[c] * fall_n);
            self.ms[c] = self.ms[c] * a_n + (1.0 - a_n) * (l.sum_sq[c] / n);
        }
    }
    fn meter(&self) -> ChannelMeter {
        ChannelMeter {
            peak_db: [to_db(self.peak[0]), to_db(self.peak[1])],
            rms_db: [to_db(self.ms[0].sqrt()), to_db(self.ms[1].sqrt())],
        }
    }
}

/// Mixer-thread side: ballistics and loudness, written into the bank once per block.
pub struct MeterState {
    fall: f32,
    rms_a: f32,
    tracks: Vec<(TrackId, Ballistics)>,
    master: Ballistics,
    loud: LoudnessMeter,
    blocks: u64,
    m: f32,
    s: f32,
    i: f32,
    tp: f32,
    limiting: f32,
}

impl MeterState {
    pub fn new(rate: u32, channels: usize) -> MeterState {
        MeterState {
            fall: 10f32.powf(-PEAK_FALL_DB_PER_S / 20.0 / rate as f32),
            rms_a: (-1.0 / (RMS_WINDOW_S * rate as f32)).exp(),
            tracks: Vec::with_capacity(MAX_METER_TRACKS),
            master: Ballistics::default(),
            loud: LoudnessMeter::new(rate, channels),
            blocks: 0,
            m: SILENCE_DB,
            s: SILENCE_DB,
            i: SILENCE_DB,
            tp: SILENCE_DB,
            limiting: 0.0,
        }
    }

    pub fn reset_loudness(&mut self) {
        self.loud.reset();
        self.i = SILENCE_DB;
        self.tp = SILENCE_DB;
    }

    /// Fold the mixer's last block into the meters (`master` is that block, interleaved).
    pub fn on_block(&mut self, mixer: &mut Mixer, master: &[f32]) {
        let (fall, rms_a) = (self.fall, self.rms_a);
        // Keep ballistics per track id; tracks come and go with graph updates.
        let mut idx = 0;
        for (id, lvl) in mixer.track_levels() {
            if idx >= MAX_METER_TRACKS {
                break;
            }
            if idx >= self.tracks.len() {
                self.tracks.push((id, Ballistics::default()));
            } else if self.tracks[idx].0 != id {
                self.tracks[idx] = (id, Ballistics::default());
            }
            self.tracks[idx].1.update(&lvl, fall, rms_a);
            idx += 1;
        }
        self.tracks.truncate(idx);
        self.master.update(&mixer.master_level(), fall, rms_a);
        self.loud.add(master);
        self.blocks += 1;
        // Loudness windows are long; refreshing every few blocks is plenty.
        if self.blocks % 4 == 0 {
            self.m = clamp_db(self.loud.momentary());
            self.s = clamp_db(self.loud.short_term());
            self.tp = clamp_db(self.loud.true_peak_db());
        }
        if self.blocks % 20 == 0 {
            self.i = clamp_db(self.loud.integrated());
        }
        self.limiting = mixer.take_safety_reduction_db();
    }

    /// Store the current values as block `seq` in the bank.
    pub fn publish(&self, bank: &MeterBank, seq: u64) {
        let slot = &bank.slots[(seq % SLOTS as u64) as usize];
        slot.seq.store(u64::MAX, Ordering::Release);
        let n = self.tracks.len().min(MAX_METER_TRACKS);
        for (i, (id, b)) in self.tracks.iter().take(n).enumerate() {
            let m = b.meter();
            slot.track_ids[i].store(id.0, Ordering::Relaxed);
            let v = [m.peak_db[0], m.peak_db[1], m.rms_db[0], m.rms_db[1]];
            for k in 0..4 {
                slot.tracks[i][k].store(v[k].to_bits(), Ordering::Relaxed);
            }
        }
        slot.ntracks.store(n as u32, Ordering::Relaxed);
        let m = self.master.meter();
        let v = [m.peak_db[0], m.peak_db[1], m.rms_db[0], m.rms_db[1]];
        for k in 0..4 {
            slot.master[k].store(v[k].to_bits(), Ordering::Relaxed);
        }
        let l = [self.m, self.s, self.i, self.tp, self.limiting];
        for k in 0..5 {
            slot.loud[k].store(l[k].to_bits(), Ordering::Relaxed);
        }
        slot.seq.store(seq, Ordering::Release);
        bank.last_integrated.store(self.i.to_bits(), Ordering::Relaxed);
        bank.last_true_peak.store(self.tp.to_bits(), Ordering::Relaxed);
    }
}

struct Slot {
    seq: AtomicU64,
    ntracks: AtomicU32,
    track_ids: [AtomicU64; MAX_METER_TRACKS],
    tracks: [[AtomicU32; 4]; MAX_METER_TRACKS],
    master: [AtomicU32; 4],
    loud: [AtomicU32; 5],
}

impl Slot {
    fn new() -> Slot {
        Slot {
            seq: AtomicU64::new(u64::MAX),
            ntracks: AtomicU32::new(0),
            track_ids: std::array::from_fn(|_| AtomicU64::new(0)),
            tracks: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(SILENCE_DB.to_bits()))),
            master: std::array::from_fn(|_| AtomicU32::new(SILENCE_DB.to_bits())),
            loud: std::array::from_fn(|_| AtomicU32::new(SILENCE_DB.to_bits())),
        }
    }
}

/// Shared meter history: written by the mixer thread, read by the UI at any rate.
pub struct MeterBank {
    slots: Box<[Slot]>,
    /// Sequence number of the block audible now (u64::MAX when nothing is).
    pub audible: AtomicU64,
    last_integrated: AtomicU32,
    last_true_peak: AtomicU32,
}

impl Default for MeterBank {
    fn default() -> Self {
        Self::new()
    }
}

impl MeterBank {
    pub fn new() -> MeterBank {
        MeterBank {
            slots: (0..SLOTS).map(|_| Slot::new()).collect(),
            audible: AtomicU64::new(u64::MAX),
            last_integrated: AtomicU32::new(SILENCE_DB.to_bits()),
            last_true_peak: AtomicU32::new(SILENCE_DB.to_bits()),
        }
    }

    /// How many blocks of history the bank keeps (the ring must hold fewer).
    pub fn history() -> usize {
        SLOTS
    }

    /// Meters for the audible block. Allocates the track list (UI thread only).
    pub fn snapshot(&self) -> MeterSnapshot {
        let f = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
        let seq = self.audible.load(Ordering::Acquire);
        let mut snap = MeterSnapshot {
            integrated_lufs: f(&self.last_integrated),
            true_peak_db: f(&self.last_true_peak),
            ..MeterSnapshot::default()
        };
        if seq == u64::MAX {
            return snap;
        }
        let slot = &self.slots[(seq % SLOTS as u64) as usize];
        for _ in 0..3 {
            if slot.seq.load(Ordering::Acquire) != seq {
                return snap;
            }
            let n = (slot.ntracks.load(Ordering::Relaxed) as usize).min(MAX_METER_TRACKS);
            snap.tracks.clear();
            for i in 0..n {
                let t = &slot.tracks[i];
                snap.tracks.push(TrackMeter {
                    track: TrackId(slot.track_ids[i].load(Ordering::Relaxed)),
                    meter: ChannelMeter { peak_db: [f(&t[0]), f(&t[1])], rms_db: [f(&t[2]), f(&t[3])] },
                });
            }
            let m = &slot.master;
            snap.master = ChannelMeter { peak_db: [f(&m[0]), f(&m[1])], rms_db: [f(&m[2]), f(&m[3])] };
            let l = &slot.loud;
            snap.momentary_lufs = f(&l[0]);
            snap.short_term_lufs = f(&l[1]);
            snap.integrated_lufs = f(&l[2]);
            snap.true_peak_db = f(&l[3]);
            snap.limiting_db = f(&l[4]);
            snap.playing = true;
            // Torn read (slot rewritten meanwhile)? Try again.
            if slot.seq.load(Ordering::Acquire) == seq {
                return snap;
            }
        }
        snap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lufs_of_minus_20_dbfs_1k_stereo_sine() {
        // EBU Tech 3341: a 1 kHz sine at -20 dBFS peak in both channels reads about -20 LUFS
        // (the K-weighting adds ~+0.7 dB at 1 kHz and stereo adds +3 dB, which the -3.01 dB
        // sine RMS cancels). libebur128 reports -20.0 +- 0.1 for this signal.
        let rate = 48000;
        let amp = 10f64.powf(-20.0 / 20.0);
        let secs = 20;
        let mut buf = Vec::with_capacity(rate * secs * 2);
        for i in 0..rate * secs {
            let v = (amp * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / rate as f64).sin()) as f32;
            buf.push(v);
            buf.push(v);
        }
        let mut m = LoudnessMeter::new(rate as u32, 2);
        m.add(&buf);
        let i = m.integrated();
        assert!((i - (-20.0)).abs() < 0.1, "integrated {i}");
        assert!((m.momentary() - (-20.0)).abs() < 0.1);
        assert!((m.short_term() - (-20.0)).abs() < 0.1);
        assert!((m.true_peak_db() - (-20.0)).abs() < 0.1, "tp {}", m.true_peak_db());
    }

    #[test]
    fn ballistics_fall_and_integrate() {
        let mut b = Ballistics::default();
        let fall = 10f32.powf(-PEAK_FALL_DB_PER_S / 20.0 / 48000.0);
        let a = (-1.0 / (RMS_WINDOW_S * 48000.0)).exp();
        let full = BlockLevel { peak: [1.0, 0.5], sum_sq: [480.0, 120.0], frames: 480 };
        b.update(&full, fall, a);
        assert_eq!(b.meter().peak_db[0], 0.0);
        let quiet = BlockLevel { peak: [0.0, 0.0], sum_sq: [0.0, 0.0], frames: 48000 };
        b.update(&quiet, fall, a);
        // One second later the peak has fallen 24 dB.
        assert!((b.meter().peak_db[0] + 24.0).abs() < 0.01, "{}", b.meter().peak_db[0]);
        // A steady full-scale square reads 0 dB RMS after a few windows.
        let mut b = Ballistics::default();
        for _ in 0..1000 {
            b.update(&BlockLevel { peak: [1.0, 1.0], sum_sq: [256.0, 256.0], frames: 256 }, fall, a);
        }
        assert!(b.meter().rms_db[0].abs() < 0.01);
    }

    #[test]
    fn bank_round_trip() {
        let bank = MeterBank::new();
        assert!(!bank.snapshot().playing);
        let mut st = MeterState::new(48000, 2);
        st.tracks.push((TrackId(7), Ballistics { peak: [0.5, 0.25], ms: [0.25, 0.0] }));
        st.publish(&bank, 1000);
        bank.audible.store(1000, Ordering::Release);
        let s = bank.snapshot();
        assert!(s.playing);
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.tracks[0].track, TrackId(7));
        assert!((s.tracks[0].meter.peak_db[0] + 6.0206).abs() < 0.01);
        assert!((s.tracks[0].meter.rms_db[0] + 6.0206).abs() < 0.01);
        assert_eq!(s.tracks[0].meter.rms_db[1], SILENCE_DB);
        // A stale sequence number reads as not playing.
        bank.audible.store(1000 + SLOTS as u64, Ordering::Release);
        assert!(!bank.snapshot().playing);
    }

    #[test]
    fn mono_reads_as_it_sounds_on_two_speakers() {
        // A mono mix plays on both speakers (and mono exports do too), so it has to read as
        // loud as the same audio in both channels of a stereo mix (dual mono, +3 dB over a
        // single channel). Otherwise normalizing a mono sequence to -14 LUFS lands it 3 dB
        // louder than a stereo one.
        let rate = 48000;
        let mono: Vec<f32> = (0..rate * 10).map(|i| 0.1 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / rate as f32).sin()).collect();
        let stereo: Vec<f32> = mono.iter().flat_map(|v| [*v, *v]).collect();
        let (mut m1, mut m2) = (LoudnessMeter::new(rate as u32, 1), LoudnessMeter::new(rate as u32, 2));
        m1.add(&mono);
        m2.add(&stereo);
        assert!((m1.integrated() - m2.integrated()).abs() < 0.05, "mono {} vs stereo {}", m1.integrated(), m2.integrated());
        assert!((m1.momentary() - m2.momentary()).abs() < 0.05);
        assert!((m1.true_peak_db() - m2.true_peak_db()).abs() < 0.01);
        // 5.1 keeps the BS.1770 weights: LFE ignored, surrounds +1.5 dB.
        let lfe: Vec<f32> = mono.iter().flat_map(|v| [0.0, 0.0, 0.0, *v, 0.0, 0.0]).collect();
        let ls: Vec<f32> = mono.iter().flat_map(|v| [0.0, 0.0, 0.0, 0.0, *v, 0.0]).collect();
        let c: Vec<f32> = mono.iter().flat_map(|v| [0.0, 0.0, *v, 0.0, 0.0, 0.0]).collect();
        let lufs6 = |x: &[f32]| {
            let mut m = LoudnessMeter::new(rate as u32, 6);
            m.add(x);
            m.integrated()
        };
        assert_eq!(lufs6(&lfe), f64::NEG_INFINITY);
        assert!((lufs6(&ls) - lufs6(&c) - 1.5).abs() < 0.05);
        // Silence: no loudness at all, never NaN.
        let mut s = LoudnessMeter::new(rate as u32, 1);
        s.add(&vec![0.0; 48000]);
        assert_eq!(s.integrated(), f64::NEG_INFINITY);
        assert_eq!(s.true_peak_db(), f64::NEG_INFINITY);
    }
}
