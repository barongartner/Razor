//! Waveform peaks: min/max per bucket of samples at several zoom levels, cached in one
//! binary file per audio stream.
//!
//! File format, little-endian:
//!
//! ```text
//! offset size  field
//! 0      4     magic "RZWF"
//! 4      4     u32 version (1)
//! 8      4     u32 sample rate (the source's own rate; peaks are never resampled)
//! 12     2     u16 channels
//! 14     2     u16 level count L
//! 16     8     u64 total sample frames per channel
//! 24     4     u32 samples per bucket at level 0 (256)
//! 28     4     u32 factor between levels (4)
//! 32     24*L  level table, one entry per level:
//!                u32 samples per bucket, u32 reserved (0), u64 bucket count,
//!                u64 byte offset of the level's data from the start of the file
//! ...          level data: for each bucket, for each channel, i16 min then i16 max
//!              (sample value * 32767, clamped). Bucket b, channel c of a level sits at
//!              offset + (b * channels + c) * 4.
//! ```
//!
//! Level k has `256 * 4^k` samples per bucket and stops once it would have fewer than 64
//! buckets, so a 30 minute 48 kHz stereo file takes about 3.6 MB.

use crate::audio::AudioDecoder;
use crate::util::{media_key, write_atomic};
use anyhow::{Result, anyhow};
use razor_core::{Time, TimeRange};
use std::path::{Path, PathBuf};

pub const WAVEFORM_MAGIC: &[u8; 4] = b"RZWF";
pub const WAVEFORM_VERSION: u32 = 1;
pub const BASE_BUCKET: u32 = 256;
pub const LEVEL_FACTOR: u32 = 4;
const MIN_BUCKETS: u64 = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct WaveLevel {
    pub samples_per_bucket: u32,
    /// `[min, max]` per bucket per channel, bucket-major.
    pub peaks: Vec<[i16; 2]>,
}

impl WaveLevel {
    pub fn buckets(&self, channels: u16) -> usize {
        self.peaks.len() / channels.max(1) as usize
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Waveform {
    pub sample_rate: u32,
    pub channels: u16,
    pub total_samples: u64,
    pub levels: Vec<WaveLevel>,
}

fn quant(v: f32) -> i16 {
    (v * 32767.0).round().clamp(-32768.0, 32767.0) as i16
}

impl Waveform {
    /// Decode `stream` of `media` (None: the main audio stream) and compute every level.
    pub fn build(media: &Path, stream: Option<u32>, cancel: &dyn Fn() -> bool) -> Result<Waveform> {
        // Open once to learn the source format, then decode at that rate and channel count.
        let probe = AudioDecoder::open(media, stream, 48_000, 2)?;
        let (rate, ch) = (probe.source_rate().max(1), probe.source_channels().max(1));
        drop(probe);
        let mut dec = AudioDecoder::open(media, stream, rate, ch)?;
        let chn = ch as usize;
        let mut base: Vec<[i16; 2]> = Vec::new();
        let mut acc_min = vec![f32::MAX; chn];
        let mut acc_max = vec![f32::MIN; chn];
        let mut in_bucket = 0u32;
        let mut total = 0u64;
        let mut buf = vec![0f32; 8192 * chn];
        loop {
            if cancel() {
                return Err(anyhow!("cancelled"));
            }
            let n = dec.read(&mut buf)?;
            if n == 0 {
                break;
            }
            for frame in buf[..n * chn].chunks_exact(chn) {
                for c in 0..chn {
                    acc_min[c] = acc_min[c].min(frame[c]);
                    acc_max[c] = acc_max[c].max(frame[c]);
                }
                in_bucket += 1;
                if in_bucket == BASE_BUCKET {
                    for c in 0..chn {
                        base.push([quant(acc_min[c]), quant(acc_max[c])]);
                        acc_min[c] = f32::MAX;
                        acc_max[c] = f32::MIN;
                    }
                    in_bucket = 0;
                }
            }
            total += n as u64;
        }
        if in_bucket > 0 {
            for c in 0..chn {
                base.push([quant(acc_min[c]), quant(acc_max[c])]);
            }
        }
        Ok(Waveform::from_base(rate, ch, total, base))
    }

    /// Build the coarser levels from level 0.
    pub fn from_base(sample_rate: u32, channels: u16, total_samples: u64, base: Vec<[i16; 2]>) -> Waveform {
        let chn = channels.max(1) as usize;
        let mut levels = vec![WaveLevel { samples_per_bucket: BASE_BUCKET, peaks: base }];
        loop {
            let prev = levels.last().unwrap();
            let nb = prev.buckets(channels) as u64;
            if nb.div_ceil(LEVEL_FACTOR as u64) < MIN_BUCKETS {
                break;
            }
            let mut peaks = Vec::with_capacity((nb as usize).div_ceil(LEVEL_FACTOR as usize) * chn);
            for group in prev.peaks.chunks(LEVEL_FACTOR as usize * chn) {
                for c in 0..chn {
                    let mut lo = i16::MAX;
                    let mut hi = i16::MIN;
                    for b in group.chunks_exact(chn) {
                        lo = lo.min(b[c][0]);
                        hi = hi.max(b[c][1]);
                    }
                    peaks.push([lo, hi]);
                }
            }
            let spb = prev.samples_per_bucket * LEVEL_FACTOR;
            levels.push(WaveLevel { samples_per_bucket: spb, peaks });
        }
        Waveform { sample_rate, channels, total_samples, levels }
    }

    pub fn duration(&self) -> Time {
        Time::from_samples(self.total_samples as i64, self.sample_rate)
    }

    /// The coarsest level whose buckets are no wider than `samples_per_pixel`.
    pub fn level_for(&self, samples_per_pixel: f64) -> &WaveLevel {
        self.levels.iter().rev().find(|l| l.samples_per_bucket as f64 <= samples_per_pixel).unwrap_or(&self.levels[0])
    }

    /// Min/max (-1..1) for `buckets` equal slices of `range`, channels merged, into `out`
    /// (cleared first). Slices past the end are (0, 0). This is what a clip on the timeline
    /// draws: one slice per pixel column.
    pub fn peaks(&self, range: TimeRange, buckets: usize, out: &mut Vec<(f32, f32)>) {
        out.clear();
        if buckets == 0 {
            return;
        }
        let chn = self.channels.max(1) as usize;
        let s0 = range.start.samples(self.sample_rate) as f64;
        let s1 = range.end.samples(self.sample_rate) as f64;
        let spp = ((s1 - s0) / buckets as f64).max(1e-9);
        let level = self.level_for(spp);
        let spb = level.samples_per_bucket as f64;
        let nb = level.buckets(self.channels) as i64;
        for i in 0..buckets {
            let a = s0 + spp * i as f64;
            let b = a + spp;
            let mut lo = i16::MAX;
            let mut hi = i16::MIN;
            let first = (a / spb).floor() as i64;
            let last = ((b / spb).ceil() as i64 - 1).max(first);
            for k in first.max(0)..=last.min(nb - 1) {
                for c in 0..chn {
                    let p = level.peaks[k as usize * chn + c];
                    lo = lo.min(p[0]);
                    hi = hi.max(p[1]);
                }
            }
            if lo > hi {
                out.push((0.0, 0.0));
            } else {
                out.push((lo as f32 / 32767.0, hi as f32 / 32767.0));
            }
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let header = 32 + 24 * self.levels.len();
        let data: usize = self.levels.iter().map(|l| l.peaks.len() * 4).sum();
        let mut b = Vec::with_capacity(header + data);
        b.extend_from_slice(WAVEFORM_MAGIC);
        b.extend_from_slice(&WAVEFORM_VERSION.to_le_bytes());
        b.extend_from_slice(&self.sample_rate.to_le_bytes());
        b.extend_from_slice(&self.channels.to_le_bytes());
        b.extend_from_slice(&(self.levels.len() as u16).to_le_bytes());
        b.extend_from_slice(&self.total_samples.to_le_bytes());
        b.extend_from_slice(&BASE_BUCKET.to_le_bytes());
        b.extend_from_slice(&LEVEL_FACTOR.to_le_bytes());
        let mut off = header as u64;
        for l in &self.levels {
            b.extend_from_slice(&l.samples_per_bucket.to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(&(l.buckets(self.channels) as u64).to_le_bytes());
            b.extend_from_slice(&off.to_le_bytes());
            off += l.peaks.len() as u64 * 4;
        }
        for l in &self.levels {
            for p in &l.peaks {
                b.extend_from_slice(&p[0].to_le_bytes());
                b.extend_from_slice(&p[1].to_le_bytes());
            }
        }
        b
    }

    pub fn from_bytes(b: &[u8]) -> Result<Waveform> {
        let rd = |o: usize, n: usize| -> Result<&[u8]> { b.get(o..o + n).ok_or_else(|| anyhow!("waveform file truncated")) };
        let u16_at = |o| -> Result<u16> { Ok(u16::from_le_bytes(rd(o, 2)?.try_into()?)) };
        let u32_at = |o| -> Result<u32> { Ok(u32::from_le_bytes(rd(o, 4)?.try_into()?)) };
        let u64_at = |o| -> Result<u64> { Ok(u64::from_le_bytes(rd(o, 8)?.try_into()?)) };
        if rd(0, 4)? != WAVEFORM_MAGIC {
            return Err(anyhow!("not a waveform file"));
        }
        if u32_at(4)? != WAVEFORM_VERSION {
            return Err(anyhow!("waveform version {} not supported", u32_at(4)?));
        }
        let sample_rate = u32_at(8)?;
        let channels = u16_at(12)?;
        let nlev = u16_at(14)? as usize;
        let total_samples = u64_at(16)?;
        let chn = channels.max(1) as u64;
        let mut levels = Vec::with_capacity(nlev);
        for i in 0..nlev {
            let e = 32 + 24 * i;
            let spb = u32_at(e)?;
            let count = u64_at(e + 8)?;
            let off = u64_at(e + 16)? as usize;
            let n = (count * chn) as usize;
            let raw = rd(off, n * 4)?;
            let peaks = raw.chunks_exact(4).map(|c| [i16::from_le_bytes([c[0], c[1]]), i16::from_le_bytes([c[2], c[3]])]).collect();
            levels.push(WaveLevel { samples_per_bucket: spb, peaks });
        }
        if levels.is_empty() {
            return Err(anyhow!("waveform file has no levels"));
        }
        Ok(Waveform { sample_rate, channels, total_samples, levels })
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, &self.to_bytes())
    }

    pub fn load(path: &Path) -> Result<Waveform> {
        Waveform::from_bytes(&std::fs::read(path)?)
    }
}

/// Cache file for a media file's audio stream.
pub fn waveform_path(media: &Path, stream: Option<u32>, cache_dir: &Path) -> PathBuf {
    let s = stream.map(|s| s.to_string()).unwrap_or_else(|| "main".into());
    cache_dir.join(format!("{}.{s}.wave", media_key(media)))
}

/// Cached waveform, building and saving it first if needed.
pub fn waveform(media: &Path, stream: Option<u32>, cache_dir: &Path, cancel: &dyn Fn() -> bool) -> Result<Waveform> {
    let p = waveform_path(media, stream, cache_dir);
    if let Ok(w) = Waveform::load(&p) {
        return Ok(w);
    }
    let w = Waveform::build(media, stream, cancel)?;
    w.save(&p)?;
    Ok(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic() -> Waveform {
        // 2 channels, 256 * 300 samples: channel 0 ramps, channel 1 is silent.
        let mut base = Vec::new();
        for b in 0..300 {
            let v = (b as f32 / 300.0) * 0.9;
            base.push([quant(-v), quant(v)]);
            base.push([0, 0]);
        }
        Waveform::from_base(48_000, 2, 256 * 300, base)
    }

    #[test]
    fn levels_and_round_trip() {
        let w = synthetic();
        assert_eq!(w.levels.len(), 2); // 300 buckets, then 75; 19 would be under 64
        assert_eq!(w.levels[1].samples_per_bucket, 1024);
        assert_eq!(w.levels[1].buckets(2), 75);
        let back = Waveform::from_bytes(&w.to_bytes()).unwrap();
        assert_eq!(back, w);
        assert!(Waveform::from_bytes(b"nope").is_err());
    }

    #[test]
    fn peaks_pick_level_and_merge_channels() {
        let w = synthetic();
        let mut out = Vec::new();
        let full = TimeRange::new(Time::ZERO, w.duration());
        w.peaks(full, 10, &mut out);
        assert_eq!(out.len(), 10);
        // Last slice holds the loudest part of the ramp.
        assert!((out[9].1 - 0.9).abs() < 0.01, "{:?}", out[9]);
        assert!(out[0].1 < 0.1);
        // Past the end reads as silence.
        w.peaks(TimeRange::new(w.duration(), w.duration() + Time::from_secs(1.0)), 4, &mut out);
        assert!(out.iter().all(|p| *p == (0.0, 0.0)));
    }
}
