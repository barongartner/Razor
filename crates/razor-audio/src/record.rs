//! Voiceover recording: a cpal input stream into a 32-bit float WAV, with a count-in and a live
//! input level meter.
//!
//! The input callback converts to f32, meters, and pushes into a lock-free sample ring; a
//! writer thread drains the ring to disk. Nothing in the callback allocates or locks.

use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use razor_core::Time;
use std::cell::UnsafeCell;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct RecordOptions {
    /// Folder the take goes in (created if missing).
    pub folder: PathBuf,
    /// Base file name: takes are "<name> 1.wav", "<name> 2.wav", ...
    pub name: String,
    /// Input device: None uses the system default; Some picks the first device whose name
    /// contains this text (case-insensitive), e.g. "Seiren".
    pub device: Option<String>,
    /// Silence before the take starts (the UI shows 3, 2, 1). Audio during it is metered but
    /// not recorded.
    pub count_in: Duration,
}

impl Default for RecordOptions {
    fn default() -> Self {
        RecordOptions {
            folder: PathBuf::from(r"F:\Space\Razor\Voiceover"),
            name: "Voiceover".into(),
            device: None,
            count_in: Duration::from_secs(3),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub path: PathBuf,
    pub duration: Time,
    pub sample_rate: u32,
    pub channels: u16,
    /// When the first recorded sample was captured (after the count-in). The engine maps
    /// this to the timeline position playing at that moment.
    pub started_at: Instant,
    /// Samples lost because the disk writer fell behind (should be 0).
    pub dropped_frames: u64,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum RecordState {
    CountIn { remaining: Duration },
    Recording { elapsed: Duration },
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct InputLevel {
    /// Falling peak, dBFS.
    pub peak_db: f32,
    /// RMS over about 300 ms, dBFS.
    pub rms_db: f32,
    /// Hit full scale since the take started.
    pub clipped: bool,
}

/// Input device names.
pub fn input_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|it| it.map(|d| d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| d.to_string())).collect())
        .unwrap_or_default()
}

/// SPSC ring of f32 samples.
struct SampleRing {
    buf: Box<[UnsafeCell<f32>]>,
    head: AtomicUsize,
    tail: AtomicUsize,
}

unsafe impl Sync for SampleRing {}
unsafe impl Send for SampleRing {}

impl SampleRing {
    fn new(cap: usize) -> SampleRing {
        SampleRing { buf: (0..cap + 1).map(|_| UnsafeCell::new(0.0)).collect(), head: AtomicUsize::new(0), tail: AtomicUsize::new(0) }
    }
    /// Producer only. Pushes as many as fit; returns how many.
    fn push(&self, xs: &[f32]) -> usize {
        let n = self.buf.len();
        let t = self.tail.load(Ordering::Relaxed);
        let h = self.head.load(Ordering::Acquire);
        let free = (h + n - t - 1) % n;
        let k = xs.len().min(free);
        for (i, x) in xs[..k].iter().enumerate() {
            unsafe { *self.buf[(t + i) % n].get() = *x };
        }
        self.tail.store((t + k) % n, Ordering::Release);
        k
    }
    /// Consumer only. Pops up to `out.len()`; returns how many.
    fn pop(&self, out: &mut [f32]) -> usize {
        let n = self.buf.len();
        let h = self.head.load(Ordering::Relaxed);
        let t = self.tail.load(Ordering::Acquire);
        let avail = (t + n - h) % n;
        let k = out.len().min(avail);
        for (i, o) in out[..k].iter_mut().enumerate() {
            *o = unsafe { *self.buf[(h + i) % n].get() };
        }
        self.head.store((h + k) % n, Ordering::Release);
        k
    }
}

struct RecShared {
    ring: SampleRing,
    count_in_frames: u64,
    /// Frames seen by the callback (count-in included).
    seen: AtomicU64,
    recorded: AtomicU64,
    dropped: AtomicU64,
    peak_bits: AtomicU32,
    ms_bits: AtomicU32,
    clipped: AtomicBool,
    first_ns: AtomicU64,
    stop: AtomicBool,
    error: parking_lot::Mutex<Option<String>>,
}

pub struct Recorder {
    sh: Arc<RecShared>,
    stream: Option<cpal::Stream>,
    writer: Option<std::thread::JoinHandle<Result<u64>>>,
    path: PathBuf,
    rate: u32,
    channels: u16,
    origin: Instant,
    count_in: Duration,
}

/// Next free "<name> N.wav" in `folder` (N from 1, no leading zeros).
pub fn next_take_path(folder: &Path, name: &str) -> PathBuf {
    (1..).map(|n| folder.join(format!("{name} {n}.wav"))).find(|p| !p.exists()).unwrap()
}

impl Recorder {
    /// Open the input and start the count-in. Recording starts by itself after it.
    pub fn start(opts: RecordOptions) -> Result<Recorder> {
        std::fs::create_dir_all(&opts.folder).with_context(|| format!("creating {}", opts.folder.display()))?;
        let host = cpal::default_host();
        let device = match &opts.device {
            None => host.default_input_device(),
            Some(want) => {
                let want = want.to_lowercase();
                host.input_devices()?
                    .find(|d| d.description().map(|x| x.name().to_lowercase().contains(&want)).unwrap_or(false))
                    .or_else(|| host.default_input_device())
            }
        }
        .ok_or_else(|| anyhow!("no input device"))?;
        let supported = device.default_input_config()?;
        let config: cpal::StreamConfig = supported.config();
        let rate = config.sample_rate;
        let channels = config.channels;
        let path = next_take_path(&opts.folder, &opts.name);
        let origin = Instant::now();
        let sh = Arc::new(RecShared {
            ring: SampleRing::new(rate as usize * channels as usize * 4),
            count_in_frames: (opts.count_in.as_secs_f64() * rate as f64) as u64,
            seen: AtomicU64::new(0),
            recorded: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            peak_bits: AtomicU32::new(0),
            ms_bits: AtomicU32::new(0),
            clipped: AtomicBool::new(false),
            first_ns: AtomicU64::new(u64::MAX),
            stop: AtomicBool::new(false),
            error: parking_lot::Mutex::new(None),
        });
        let file = File::create(&path).with_context(|| format!("creating {}", path.display()))?;
        let mut wav = WavWriter::new(BufWriter::with_capacity(1 << 20, file), rate, channels)?;
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => build_input::<f32>(&device, config, sh.clone(), origin, rate),
            cpal::SampleFormat::I16 => build_input::<i16>(&device, config, sh.clone(), origin, rate),
            cpal::SampleFormat::I32 => build_input::<i32>(&device, config, sh.clone(), origin, rate),
            cpal::SampleFormat::I24 => build_input::<cpal::I24>(&device, config, sh.clone(), origin, rate),
            cpal::SampleFormat::U16 => build_input::<u16>(&device, config, sh.clone(), origin, rate),
            cpal::SampleFormat::F64 => build_input::<f64>(&device, config, sh.clone(), origin, rate),
            f => return Err(anyhow!("unsupported input format {f}")),
        }?;
        stream.play()?;
        let wsh = sh.clone();
        let writer = std::thread::Builder::new().name("razor-voiceover-writer".into()).spawn(move || -> Result<u64> {
            let mut buf = vec![0.0f32; 1 << 14];
            loop {
                let stopping = wsh.stop.load(Ordering::Acquire);
                let n = wsh.ring.pop(&mut buf);
                if n > 0 {
                    wav.write(&buf[..n])?;
                } else if stopping {
                    break;
                } else {
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            wav.finish()
        })?;
        Ok(Recorder { sh, stream: Some(stream), writer: Some(writer), path, rate, channels, origin, count_in: opts.count_in })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn state(&self) -> RecordState {
        let seen = self.sh.seen.load(Ordering::Relaxed);
        if seen < self.sh.count_in_frames {
            let left = (self.sh.count_in_frames - seen) as f64 / self.rate as f64;
            // Before the device delivers anything, count from the wall clock.
            let wall = self.count_in.saturating_sub(self.origin.elapsed());
            return RecordState::CountIn { remaining: Duration::from_secs_f64(left).min(wall.max(Duration::from_millis(1))) };
        }
        RecordState::Recording { elapsed: Duration::from_secs_f64(self.sh.recorded.load(Ordering::Relaxed) as f64 / self.rate as f64) }
    }

    /// Frames the input has delivered so far (count-in included). Zero until the device
    /// actually starts, which can take a moment after `start`.
    pub fn frames_seen(&self) -> u64 {
        self.sh.seen.load(Ordering::Relaxed)
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    pub fn level(&self) -> InputLevel {
        let p = f32::from_bits(self.sh.peak_bits.load(Ordering::Relaxed));
        let ms = f32::from_bits(self.sh.ms_bits.load(Ordering::Relaxed));
        let db = |g: f32| if g <= 1e-5 { crate::meters::SILENCE_DB } else { 20.0 * g.log10() };
        InputLevel { peak_db: db(p), rms_db: db(ms.sqrt()), clipped: self.sh.clipped.load(Ordering::Relaxed) }
    }

    /// Stop and finalize the WAV.
    pub fn stop(mut self) -> Result<Recording> {
        self.stream.take();
        self.sh.stop.store(true, Ordering::Release);
        let frames = self.writer.take().unwrap().join().map_err(|_| anyhow!("writer thread panicked"))??;
        if let Some(e) = self.sh.error.lock().take() {
            return Err(anyhow!("input stream error: {e}"));
        }
        let first = self.sh.first_ns.load(Ordering::Relaxed);
        Ok(Recording {
            path: self.path.clone(),
            duration: Time::from_samples(frames as i64, self.rate),
            sample_rate: self.rate,
            channels: self.channels,
            started_at: if first == u64::MAX { Instant::now() } else { self.origin + Duration::from_nanos(first) },
            dropped_frames: self.sh.dropped.load(Ordering::Relaxed),
        })
    }

    /// Stop and delete the take.
    pub fn cancel(self) {
        let path = self.path.clone();
        let _ = self.stop();
        let _ = std::fs::remove_file(path);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stream.take();
        self.sh.stop.store(true, Ordering::Release);
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}

fn build_input<T: SizedSample + Sample + Send + 'static>(device: &cpal::Device, config: cpal::StreamConfig, sh: Arc<RecShared>, origin: Instant, rate: u32) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let ch = config.channels as usize;
    let mut conv = vec![0.0f32; 1 << 16];
    let fall = 10f32.powf(-24.0 / 20.0 / rate as f32);
    let rms_a = (-1.0 / (0.3 * rate as f32)).exp();
    let mut peak = 0.0f32;
    let mut ms = 0.0f32;
    let esh = sh.clone();
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _info: &cpal::InputCallbackInfo| {
            let mut off = 0;
            while off < data.len() {
                let n = (data.len() - off).min(conv.len() / ch * ch);
                for (o, s) in conv[..n].iter_mut().zip(&data[off..off + n]) {
                    *o = f32::from_sample(*s);
                }
                let frames = n / ch;
                // Meter (all channels, count-in included so levels can be set before the take).
                for f in conv[..n].chunks(ch) {
                    let mut p = 0.0f32;
                    let mut sq = 0.0f32;
                    for v in f {
                        p = p.max(v.abs());
                        sq += v * v;
                    }
                    peak = p.max(peak * fall);
                    ms = ms * rms_a + (1.0 - rms_a) * (sq / ch as f32);
                    if p >= 0.999 && sh.seen.load(Ordering::Relaxed) >= sh.count_in_frames {
                        sh.clipped.store(true, Ordering::Relaxed);
                    }
                }
                sh.peak_bits.store(peak.to_bits(), Ordering::Relaxed);
                sh.ms_bits.store(ms.to_bits(), Ordering::Relaxed);
                // Skip the count-in, record the rest.
                let seen = sh.seen.load(Ordering::Relaxed);
                let skip = sh.count_in_frames.saturating_sub(seen).min(frames as u64) as usize;
                if skip < frames {
                    if sh.first_ns.load(Ordering::Relaxed) == u64::MAX {
                        sh.first_ns.store(origin.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    }
                    let rec = &conv[skip * ch..n];
                    let pushed = sh.ring.push(rec);
                    sh.recorded.fetch_add((pushed / ch) as u64, Ordering::Relaxed);
                    if pushed < rec.len() {
                        sh.dropped.fetch_add(((rec.len() - pushed) / ch) as u64, Ordering::Relaxed);
                    }
                }
                sh.seen.store(seen + frames as u64, Ordering::Relaxed);
                off += n;
            }
        },
        move |e: cpal::Error| {
            if !matches!(e.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied) {
                *esh.error.lock() = Some(e.to_string());
            }
        },
        None,
    )?;
    Ok(stream)
}

/// Streaming WAV writer: IEEE float 32-bit, header patched on `finish`.
pub struct WavWriter<W: Write + Seek> {
    w: W,
    channels: u16,
    data_bytes: u64,
}

impl<W: Write + Seek> WavWriter<W> {
    pub fn new(mut w: W, rate: u32, channels: u16) -> Result<WavWriter<W>> {
        let block_align = channels as u32 * 4;
        w.write_all(b"RIFF")?;
        w.write_all(&0u32.to_le_bytes())?;
        w.write_all(b"WAVE")?;
        w.write_all(b"fmt ")?;
        w.write_all(&18u32.to_le_bytes())?;
        w.write_all(&3u16.to_le_bytes())?; // WAVE_FORMAT_IEEE_FLOAT
        w.write_all(&channels.to_le_bytes())?;
        w.write_all(&rate.to_le_bytes())?;
        w.write_all(&(rate * block_align).to_le_bytes())?;
        w.write_all(&(block_align as u16).to_le_bytes())?;
        w.write_all(&32u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?; // cbSize
        w.write_all(b"fact")?;
        w.write_all(&4u32.to_le_bytes())?;
        w.write_all(&0u32.to_le_bytes())?;
        w.write_all(b"data")?;
        w.write_all(&0u32.to_le_bytes())?;
        Ok(WavWriter { w, channels, data_bytes: 0 })
    }

    pub fn write(&mut self, interleaved: &[f32]) -> Result<()> {
        for s in interleaved {
            self.w.write_all(&s.to_le_bytes())?;
        }
        self.data_bytes += interleaved.len() as u64 * 4;
        Ok(())
    }

    /// Patch the sizes and flush. Returns frames written.
    pub fn finish(mut self) -> Result<u64> {
        let frames = self.data_bytes / (self.channels as u64 * 4);
        let data = self.data_bytes.min(u32::MAX as u64 - 64) as u32;
        // Header: RIFF(12) + fmt(8 + 18) + fact(8 + 4) + data(8) = 58 bytes.
        self.w.seek(SeekFrom::Start(4))?;
        self.w.write_all(&(50 + data).to_le_bytes())?;
        self.w.seek(SeekFrom::Start(46))?;
        self.w.write_all(&(frames.min(u32::MAX as u64) as u32).to_le_bytes())?;
        self.w.seek(SeekFrom::Start(54))?;
        self.w.write_all(&data.to_le_bytes())?;
        self.w.flush()?;
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn wav_header_is_valid() {
        let mut cur = Cursor::new(Vec::new());
        let mut w = WavWriter::new(&mut cur, 48000, 2).unwrap();
        let samples: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.01).sin()).collect();
        w.write(&samples).unwrap();
        assert_eq!(w.finish().unwrap(), 1000);
        let b = cur.into_inner();
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize, b.len() - 8);
        assert_eq!(&b[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([b[20], b[21]]), 3);
        assert_eq!(u16::from_le_bytes([b[22], b[23]]), 2);
        assert_eq!(u32::from_le_bytes(b[24..28].try_into().unwrap()), 48000);
        assert_eq!(&b[38..42], b"fact");
        assert_eq!(u32::from_le_bytes(b[46..50].try_into().unwrap()), 1000);
        assert_eq!(&b[50..54], b"data");
        assert_eq!(u32::from_le_bytes(b[54..58].try_into().unwrap()) as usize, 8000);
        assert_eq!(f32::from_le_bytes(b[58 + 4 * 7..58 + 4 * 8].try_into().unwrap()), samples[7]);
    }

    #[test]
    fn take_names_count_up_from_one() {
        let dir = std::env::temp_dir().join(format!("razor-take-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(next_take_path(&dir, "Voiceover").file_name().unwrap(), "Voiceover 1.wav");
        std::fs::write(dir.join("Voiceover 1.wav"), b"x").unwrap();
        assert_eq!(next_take_path(&dir, "Voiceover").file_name().unwrap(), "Voiceover 2.wav");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sample_ring_wraps() {
        let r = SampleRing::new(10);
        let mut out = [0.0f32; 8];
        for round in 0..50 {
            let xs: Vec<f32> = (0..7).map(|i| (round * 7 + i) as f32).collect();
            assert_eq!(r.push(&xs), 7);
            assert_eq!(r.pop(&mut out), 7);
            assert_eq!(&out[..7], &xs[..]);
        }
        assert_eq!(r.push(&[1.0; 20]), 10);
    }

    /// Lists devices (opens nothing). `cargo test -p razor-audio -- --ignored list_devices --nocapture`
    #[test]
    #[ignore]
    fn list_devices() {
        println!("inputs: {:?}", input_devices());
        println!("outputs: {:?}", crate::AudioOutput::devices());
        assert!(!input_devices().is_empty());
    }

    /// Records 2 seconds from the default input (the Seiren on Baron's PC). Ignored by
    /// default: `cargo test -p razor-audio -- --ignored real_device_record`.
    #[test]
    #[ignore]
    fn real_device_record() {
        let opts = RecordOptions {
            folder: PathBuf::from(r"F:\Space\Razor\TestMedia\audio"),
            name: "Voiceover Test".into(),
            device: Some("Seiren".into()),
            count_in: Duration::from_millis(500),
        };
        let r = Recorder::start(opts).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(matches!(r.state(), RecordState::CountIn { .. }));
        std::thread::sleep(Duration::from_millis(2300));
        println!("{:?} {:?}", r.state(), r.level());
        let rec = r.stop().unwrap();
        println!("{rec:?}");
        assert!((rec.duration.secs() - 2.0).abs() < 0.3);
        assert_eq!(rec.dropped_frames, 0);
    }
}
