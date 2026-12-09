//! Sequence audio for exports on the helper: razor-audio's `Mixer` (the same one playback
//! uses) fed by razor-media's `AudioDecoder`, behind razor-export's `AudioRenderer`.
//!
//! - [`MediaAudio`] is the `AudioProvider`: it keeps a few decoders per (media, stream, rate,
//!   channels) so two segments reading the same file at different places (a crossfade inside
//!   one clip, the same music on two tracks) don't seek each other to death. Reads are
//!   contiguous in steady state, so a decoder only seeks after a cut. Nested sequences are
//!   mixed with their own `Mixer`, through this same provider.
//! - [`MixRenderer`] is the `AudioRenderer`: the sequence's `AudioGraph` mixed at the
//!   sequence's sample rate and channel count (1 or 2). The mixer handles seeks itself, so the
//!   contract's "a non-contiguous start is a seek" holds.
//!
//! A file that won't open or decode doesn't turn into silent audio: the next `render` fails
//! with what went wrong.

use anyhow::{Result, anyhow};
use razor_audio::{AudioProvider, Mixer};
use razor_core::{AudioSource, MediaId, Project, SequenceId, Time, TimeRange, resolve_audio};
use razor_export::AudioRenderer;
use razor_media::AudioDecoder;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

/// Decoders kept per (media, stream, rate, channels).
const DECODERS_PER_SOURCE: usize = 3;
/// Deepest nesting followed (razor-core resolves frames to the same depth).
const MAX_NEST: u32 = 8;

type Key = (MediaId, u32, u32, u16);

struct Dec {
    key: Key,
    dec: AudioDecoder,
    used: u64,
}

pub struct MediaAudio {
    project: Project,
    paths: HashMap<MediaId, PathBuf>,
    decoders: Mutex<Vec<Dec>>,
    nested: Mutex<HashMap<(SequenceId, u32, u16), Mixer>>,
    depth: AtomicU32,
    clock: AtomicU64,
    errors: Mutex<Vec<String>>,
    /// Nanoseconds spent decoding.
    decode_ns: AtomicU64,
}

impl MediaAudio {
    pub fn new(project: Project) -> MediaAudio {
        let paths = project.media.iter().map(|m| (m.id, PathBuf::from(&m.path))).collect();
        MediaAudio {
            project,
            paths,
            decoders: Mutex::new(Vec::new()),
            nested: Mutex::new(HashMap::new()),
            depth: AtomicU32::new(0),
            clock: AtomicU64::new(0),
            errors: Mutex::new(Vec::new()),
            decode_ns: AtomicU64::new(0),
        }
    }

    /// The first decode error since the last call, if any.
    pub fn take_error(&self) -> Option<String> {
        let mut e = self.errors.lock().unwrap_or_else(|p| p.into_inner());
        if e.is_empty() { None } else { Some(std::mem::take(&mut *e).join("; ")) }
    }

    pub fn decode_s(&self) -> f64 {
        self.decode_ns.load(Ordering::Relaxed) as f64 / 1e9
    }

    fn fail(&self, msg: String) {
        let mut e = self.errors.lock().unwrap_or_else(|p| p.into_inner());
        if !e.contains(&msg) {
            e.push(msg);
        }
    }

    fn read_media(&self, media: MediaId, stream: u32, source_time: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
        let ch = channels as usize;
        let mut start = source_time.samples(rate);
        let mut done = 0usize;
        if start < 0 {
            let lead = ((-start) as usize).min(frames);
            out[..lead * ch].fill(0.0);
            done = lead;
            start += lead as i64;
        }
        if done >= frames {
            return frames;
        }
        let Some(path) = self.paths.get(&media) else {
            self.fail(format!("media {media} isn't in the project"));
            return done;
        };
        let key: Key = (media, stream, rate, channels);
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);
        let t0 = Instant::now();
        let mut decs = self.decoders.lock().unwrap_or_else(|p| p.into_inner());
        // Prefer a decoder already sitting at `start`, then one just behind it (it decodes
        // through), then a fresh one, then the least recently used of this source.
        let pos = |d: &Dec| d.dec.position().samples(rate);
        let pick = decs
            .iter()
            .enumerate()
            .filter(|(_, d)| d.key == key)
            .min_by_key(|(_, d)| {
                let p = pos(d);
                if p == start {
                    0
                } else if p < start && start - p < rate as i64 / 2 {
                    1 + (start - p)
                } else {
                    // Least recently used first.
                    i64::MAX / 2 + d.used as i64
                }
            })
            .map(|(i, d)| (i, pos(d)));
        let count = decs.iter().filter(|d| d.key == key).count();
        let idx = match pick {
            Some((i, p)) if p == start || (p < start && start - p < rate as i64 / 2) || count >= DECODERS_PER_SOURCE => i,
            _ => match AudioDecoder::open(path, Some(stream), rate, channels) {
                Ok(dec) => {
                    decs.push(Dec { key, dec, used: tick });
                    decs.len() - 1
                }
                Err(e) => {
                    self.fail(format!("opening audio stream {stream} of {}: {e:#}", path.display()));
                    return done;
                }
            },
        };
        let d = &mut decs[idx];
        d.used = tick;
        let got = d.dec.seek(Time::from_samples(start, rate)).and_then(|_| d.dec.read(&mut out[done * ch..frames * ch]));
        self.decode_ns.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        match got {
            Ok(n) => done + n,
            Err(e) => {
                self.fail(format!("decoding audio of {} at {source_time}: {e:#}", path.display()));
                done
            }
        }
    }

    fn read_nested(&self, seq: SequenceId, source_time: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
        if self.depth.load(Ordering::Relaxed) >= MAX_NEST {
            return 0;
        }
        let key = (seq, rate, channels);
        // Take the mixer out while it renders: it calls back into this provider.
        let taken = self.nested.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        let mut mixer = match taken {
            Some(m) => m,
            None => {
                let Some(graph) = resolve_audio(&self.project, seq, TimeRange::new(Time::ZERO, Time::MAX)) else {
                    self.fail(format!("nested sequence {seq} isn't in the project"));
                    return 0;
                };
                let mut m = Mixer::new(rate, channels as usize);
                m.set_graph(&graph);
                m
            }
        };
        let ch = mixer.channels();
        if ch != channels as usize {
            return 0;
        }
        self.depth.fetch_add(1, Ordering::Relaxed);
        mixer.render(self, source_time.samples(rate), frames, &mut out[..frames * ch]);
        self.depth.fetch_sub(1, Ordering::Relaxed);
        self.nested.lock().unwrap_or_else(|p| p.into_inner()).insert(key, mixer);
        frames
    }
}

impl AudioProvider for MediaAudio {
    fn read(&self, source: &AudioSource, source_time: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
        match source {
            AudioSource::Media { media, stream } => self.read_media(*media, *stream, source_time, frames, rate, channels, out),
            AudioSource::Nested { sequence } => self.read_nested(*sequence, source_time, frames, rate, channels, out),
        }
    }
}

/// razor-export's `AudioRenderer` over the mixer.
pub struct MixRenderer {
    mixer: Mixer,
    provider: MediaAudio,
    rate: u32,
    channels: u16,
    /// Seconds spent inside `render` (decode and mix).
    pub render_s: f64,
}

impl MixRenderer {
    pub fn new(project: Project, sequence: SequenceId) -> Result<MixRenderer> {
        let graph = resolve_audio(&project, sequence, TimeRange::new(Time::ZERO, Time::MAX)).ok_or_else(|| anyhow!("sequence {sequence} isn't in the project"))?;
        // Extra audio effects (pitch, multiband, sidechain ducking, ...) for every mixer.
        razor_audio_extra::install();
        let mut mixer = Mixer::new(graph.sample_rate, graph.channels as usize);
        mixer.set_graph(&graph);
        let channels = mixer.channels() as u16;
        Ok(MixRenderer { mixer, provider: MediaAudio::new(project), rate: graph.sample_rate, channels, render_s: 0.0 })
    }

    pub fn decode_s(&self) -> f64 {
        self.provider.decode_s()
    }
}

impl AudioRenderer for MixRenderer {
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn render(&mut self, start: i64, out: &mut [f32]) -> Result<()> {
        let t0 = Instant::now();
        let frames = out.len() / self.channels as usize;
        self.mixer.render(&self.provider, start, frames, out);
        self.render_s += t0.elapsed().as_secs_f64();
        match self.provider.take_error() {
            Some(e) => Err(anyhow!("{e}")),
            None => Ok(()),
        }
    }
}
