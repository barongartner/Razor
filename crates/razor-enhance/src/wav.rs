//! Interleaved f32 audio buffers and WAV files (any PCM or float WAV in, float32 WAV out).

use crate::Result;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Audio {
    pub rate: u32,
    pub channels: u16,
    /// Interleaved samples.
    pub samples: Vec<f32>,
}

impl Audio {
    pub fn new(rate: u32, channels: u16, samples: Vec<f32>) -> Audio {
        Audio { rate, channels: channels.max(1), samples }
    }
    pub fn silent(rate: u32, channels: u16, frames: usize) -> Audio {
        Audio::new(rate, channels, vec![0.0; frames * channels.max(1) as usize])
    }
    pub fn from_mono(rate: u32, mono: Vec<f32>) -> Audio {
        Audio::new(rate, 1, mono)
    }
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }
    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / self.rate.max(1) as f64
    }

    pub fn read(path: &Path) -> Result<Audio> {
        let mut r = hound::WavReader::open(path)?;
        let spec = r.spec();
        let samples: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => r.samples::<f32>().collect::<std::result::Result<_, _>>()?,
            hound::SampleFormat::Int => {
                let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
                r.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<std::result::Result<_, _>>()?
            }
        };
        Ok(Audio::new(spec.sample_rate, spec.channels, samples))
    }

    /// Writes float32, atomically (a `.part` file renamed over the target).
    pub fn write(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = part_path(path);
        {
            let spec = hound::WavSpec { channels: self.channels, sample_rate: self.rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
            let mut w = hound::WavWriter::create(&tmp, spec)?;
            for &s in &self.samples {
                w.write_sample(s)?;
            }
            w.finalize()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Average of all channels.
    pub fn mono(&self) -> Vec<f32> {
        let ch = self.channels.max(1) as usize;
        if ch == 1 {
            return self.samples.clone();
        }
        self.samples.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect()
    }

    /// Frames `a..b` (clamped), zero-padded to `b - a` frames when the buffer is shorter.
    pub fn slice_frames(&self, a: usize, b: usize) -> Audio {
        let ch = self.channels.max(1) as usize;
        let mut out = vec![0.0; (b.saturating_sub(a)) * ch];
        let have = self.frames();
        if a < have {
            let end = b.min(have);
            out[..(end - a) * ch].copy_from_slice(&self.samples[a * ch..end * ch]);
        }
        Audio::new(self.rate, self.channels, out)
    }

    /// Pad with silence or cut to exactly `frames` frames.
    pub fn fit(&mut self, frames: usize) {
        self.samples.resize(frames * self.channels.max(1) as usize, 0.0);
    }

    /// Channel `c` as its own buffer.
    pub fn channel(&self, c: usize) -> Vec<f32> {
        let ch = self.channels.max(1) as usize;
        self.samples.iter().skip(c.min(ch - 1)).step_by(ch).copied().collect()
    }
}

pub(crate) fn part_path(path: &Path) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    s.into()
}
