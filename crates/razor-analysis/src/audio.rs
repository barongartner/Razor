//! Streaming audio decode for analysis: any FFmpeg-readable file in, interleaved `f32` at a
//! chosen rate and channel count out, a chunk at a time, so an hour of audio never sits in RAM.
//! Video packets are skipped without decoding, so reading the audio of a 4K HEVC file costs
//! about as much as reading an MP3.

use anyhow::{Context as _, Result, anyhow};
use ffmpeg_next as ff;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

/// Initialise FFmpeg once and keep its log quiet (analysis runs in the background).
pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = ff::init();
        ff::util::log::set_level(ff::util::log::Level::Error);
    });
}

pub struct AudioReader {
    ictx: ff::format::context::Input,
    stream_index: usize,
    decoder: ff::decoder::Audio,
    swr: *mut ff::ffi::SwrContext,
    swr_in: Option<(i32, i32, u64, i32)>,
    out_rate: u32,
    out_channels: u16,
    frame: ff::frame::Audio,
    buf: Vec<f32>,
    /// Seconds of silence to emit before the first decoded sample, so sample 0 is media time 0.
    lead_in: f64,
    /// Media duration in seconds (container duration).
    pub duration: f64,
    /// Native sample rate and channel count of the stream.
    pub native_rate: u32,
    pub native_channels: u16,
    pub codec: String,
}

// The SwrContext pointer is owned and only touched through &mut self.
unsafe impl Send for AudioReader {}

impl Drop for AudioReader {
    fn drop(&mut self) {
        if !self.swr.is_null() {
            unsafe { ff::ffi::swr_free(&mut self.swr) };
        }
    }
}

/// Whether the closure wants more audio.
pub enum Flow {
    Continue,
    Stop,
}

impl AudioReader {
    /// Open `path`. `stream` is the absolute stream index (`AudioInfo.stream_index`) or None for
    /// the best audio stream. `out_rate` None keeps the native rate. `out_channels` is 1
    /// (downmix), 2 (stereo; mono sources are duplicated, surround is downmixed) or 0 (mono
    /// stays mono, anything else becomes stereo: what loudness measurement wants).
    pub fn open(path: impl AsRef<Path>, stream: Option<u32>, out_rate: Option<u32>, out_channels: u16) -> Result<AudioReader> {
        init();
        let path = path.as_ref();
        let ictx = ff::format::input(path).with_context(|| format!("open {}", path.display()))?;
        let st = match stream {
            Some(i) => ictx.stream(i as usize).ok_or_else(|| anyhow!("no stream {i}"))?,
            None => ictx.streams().best(ff::media::Type::Audio).ok_or_else(|| anyhow!("{} has no audio", path.display()))?,
        };
        if st.parameters().medium() != ff::media::Type::Audio {
            return Err(anyhow!("stream {} is not audio", st.index()));
        }
        let stream_index = st.index();
        let tb = st.time_base();
        let st_start = st.start_time();
        let fmt_start = unsafe { (*ictx.as_ptr()).start_time };
        let st_start_s = if st_start == ff::ffi::AV_NOPTS_VALUE { 0.0 } else { st_start as f64 * f64::from(tb) };
        let fmt_start_s = if fmt_start == ff::ffi::AV_NOPTS_VALUE { 0.0 } else { fmt_start as f64 / ff::ffi::AV_TIME_BASE as f64 };
        let lead_in = (st_start_s - fmt_start_s).max(0.0);
        let mut ctx = ff::codec::context::Context::from_parameters(st.parameters())?;
        // One decoder thread: analysis must never compete with playback.
        unsafe { (*ctx.as_mut_ptr()).thread_count = 1 };
        let decoder = ctx.decoder().audio()?;
        let native_rate = decoder.rate();
        let native_channels = unsafe { (*decoder.as_ptr()).ch_layout.nb_channels } as u16;
        let codec = decoder.codec().map(|c| c.name().to_string()).unwrap_or_default();
        let dur = ictx.duration();
        let duration = if dur > 0 { dur as f64 / ff::ffi::AV_TIME_BASE as f64 } else { 0.0 };
        Ok(AudioReader {
            ictx,
            stream_index,
            decoder,
            swr: std::ptr::null_mut(),
            swr_in: None,
            out_rate: out_rate.unwrap_or(native_rate.max(1)),
            out_channels: if out_channels == 0 { native_channels.clamp(1, 2) } else { out_channels.clamp(1, 2) },
            frame: ff::frame::Audio::empty(),
            buf: Vec::new(),
            lead_in,
            duration,
            native_rate,
            native_channels,
            codec,
        })
    }

    pub fn rate(&self) -> u32 {
        self.out_rate
    }
    pub fn channels(&self) -> u16 {
        self.out_channels
    }

    /// Decode everything, calling `f` with chunks of interleaved samples. Stops early when `f`
    /// returns `Flow::Stop` or `cancel` becomes true (returns an error in that case).
    pub fn run(&mut self, cancel: Option<&AtomicBool>, mut f: impl FnMut(&[f32]) -> Flow) -> Result<()> {
        // Lead-in silence so sample 0 is media time 0.
        let lead = (self.lead_in * self.out_rate as f64).round() as usize * self.out_channels as usize;
        if lead > 0 {
            let z = vec![0.0f32; lead.min(1 << 20)];
            let mut left = lead;
            while left > 0 {
                let n = left.min(z.len());
                if let Flow::Stop = f(&z[..n]) {
                    return Ok(());
                }
                left -= n;
            }
        }
        let si = self.stream_index;
        let mut stopped = false;
        let mut iter_err = None;
        let mut bad_reads = 0;
        loop {
            let mut pkt = ff::Packet::empty();
            match pkt.read(&mut self.ictx) {
                Ok(()) => bad_reads = 0,
                Err(ff::Error::Eof) => break,
                Err(e) => {
                    // A damaged packet mid-file: keep going like players do, unless the
                    // file is unreadable from here on.
                    bad_reads += 1;
                    if bad_reads > 1000 {
                        iter_err = Some(e);
                        break;
                    }
                    continue;
                }
            }
            if pkt.stream() != si {
                continue;
            }
            if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
                return Err(anyhow!("cancelled"));
            }
            if self.decoder.send_packet(&pkt).is_err() {
                continue;
            }
            if self.drain(&mut f)? {
                stopped = true;
                break;
            }
        }
        if let Some(e) = iter_err {
            return Err(anyhow!("read: {e}"));
        }
        if stopped {
            return Ok(());
        }
        let _ = self.decoder.send_eof();
        if self.drain(&mut f)? {
            return Ok(());
        }
        // Flush the resampler.
        if !self.swr.is_null() {
            loop {
                let n = self.convert(std::ptr::null(), 0)?;
                if n == 0 {
                    break;
                }
                let len = n * self.out_channels as usize;
                if let Flow::Stop = f(&self.buf[..len]) {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Pull decoded frames, convert, hand to `f`. Returns true when `f` asked to stop.
    fn drain(&mut self, f: &mut impl FnMut(&[f32]) -> Flow) -> Result<bool> {
        while self.decoder.receive_frame(&mut self.frame).is_ok() {
            self.ensure_swr()?;
            let in_ptr = unsafe { (*self.frame.as_ptr()).extended_data as *const *const u8 };
            let n = self.convert(in_ptr, self.frame.samples() as i32)?;
            if n == 0 {
                continue;
            }
            let len = n * self.out_channels as usize;
            if let Flow::Stop = f(&self.buf[..len]) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn ensure_swr(&mut self) -> Result<()> {
        let fr = unsafe { &*self.frame.as_ptr() };
        let nch = fr.ch_layout.nb_channels;
        let mask = if fr.ch_layout.order == ff::ffi::AVChannelOrder::AV_CHANNEL_ORDER_NATIVE { unsafe { fr.ch_layout.u.mask } } else { 0 };
        let key = (fr.format, fr.sample_rate, mask, nch);
        if self.swr_in == Some(key) && !self.swr.is_null() {
            return Ok(());
        }
        if !self.swr.is_null() {
            unsafe { ff::ffi::swr_free(&mut self.swr) };
        }
        unsafe {
            let mut in_layout: ff::ffi::AVChannelLayout = std::mem::zeroed();
            if mask != 0 {
                ff::ffi::av_channel_layout_from_mask(&mut in_layout, mask);
            } else {
                ff::ffi::av_channel_layout_default(&mut in_layout, nch.max(1));
            }
            let mut out_layout: ff::ffi::AVChannelLayout = std::mem::zeroed();
            ff::ffi::av_channel_layout_default(&mut out_layout, self.out_channels as i32);
            let mut swr: *mut ff::ffi::SwrContext = std::ptr::null_mut();
            let in_fmt: ff::ffi::AVSampleFormat = std::mem::transmute(fr.format);
            let e = ff::ffi::swr_alloc_set_opts2(
                &mut swr,
                &out_layout,
                ff::ffi::AVSampleFormat::AV_SAMPLE_FMT_FLT,
                self.out_rate as i32,
                &in_layout,
                in_fmt,
                fr.sample_rate,
                0,
                std::ptr::null_mut(),
            );
            ff::ffi::av_channel_layout_uninit(&mut in_layout);
            ff::ffi::av_channel_layout_uninit(&mut out_layout);
            if e < 0 || swr.is_null() {
                return Err(anyhow!("swr_alloc_set_opts2 failed ({e})"));
            }
            let e = ff::ffi::swr_init(swr);
            if e < 0 {
                ff::ffi::swr_free(&mut swr);
                return Err(anyhow!("swr_init failed ({e})"));
            }
            self.swr = swr;
        }
        self.swr_in = Some(key);
        Ok(())
    }

    /// Convert `in_count` samples (null input flushes). Returns output samples per channel
    /// written to `self.buf`.
    fn convert(&mut self, input: *const *const u8, in_count: i32) -> Result<usize> {
        unsafe {
            let max_out = ff::ffi::swr_get_out_samples(self.swr, in_count).max(0) as usize + 32;
            let need = max_out * self.out_channels as usize;
            if self.buf.len() < need {
                self.buf.resize(need, 0.0);
            }
            let mut out_ptr = self.buf.as_mut_ptr() as *mut u8;
            let n = ff::ffi::swr_convert(self.swr, &mut out_ptr as *mut *mut u8 as _, max_out as i32, input as _, in_count);
            if n < 0 {
                return Err(anyhow!("swr_convert failed ({n})"));
            }
            Ok(n as usize)
        }
    }
}

/// Decode a whole file to mono at `rate`. Only for bounded inputs (tests, short clips); long
/// media should stream through `AudioReader::run`.
pub fn decode_mono(path: impl AsRef<Path>, rate: u32) -> Result<Vec<f32>> {
    let mut r = AudioReader::open(path, None, Some(rate), 1)?;
    let mut out = Vec::with_capacity((r.duration.max(1.0) * rate as f64) as usize + rate as usize);
    r.run(None, |s| {
        out.extend_from_slice(s);
        Flow::Continue
    })?;
    Ok(out)
}

/// 16-bit PCM WAV writer that streams to disk and patches the header on `finish`.
pub struct WavWriter {
    file: std::io::BufWriter<std::fs::File>,
    channels: u16,
    rate: u32,
    frames: u64,
}

impl WavWriter {
    pub fn create(path: impl AsRef<Path>, rate: u32, channels: u16) -> Result<WavWriter> {
        let file = std::fs::File::create(path.as_ref()).with_context(|| format!("create {}", path.as_ref().display()))?;
        let mut w = WavWriter { file: std::io::BufWriter::with_capacity(1 << 16, file), channels, rate, frames: 0 };
        w.header(0)?;
        Ok(w)
    }
    fn header(&mut self, data_bytes: u32) -> Result<()> {
        let ba = self.channels as u32 * 2;
        let f = &mut self.file;
        f.write_all(b"RIFF")?;
        f.write_all(&(36 + data_bytes).to_le_bytes())?;
        f.write_all(b"WAVEfmt ")?;
        f.write_all(&16u32.to_le_bytes())?;
        f.write_all(&1u16.to_le_bytes())?;
        f.write_all(&self.channels.to_le_bytes())?;
        f.write_all(&self.rate.to_le_bytes())?;
        f.write_all(&(self.rate * ba).to_le_bytes())?;
        f.write_all(&(ba as u16).to_le_bytes())?;
        f.write_all(&16u16.to_le_bytes())?;
        f.write_all(b"data")?;
        f.write_all(&data_bytes.to_le_bytes())?;
        Ok(())
    }
    /// Interleaved samples, -1..1.
    pub fn write(&mut self, samples: &[f32]) -> Result<()> {
        let mut tmp = [0u8; 2048];
        for chunk in samples.chunks(1024) {
            for (i, &s) in chunk.iter().enumerate() {
                let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                tmp[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
            }
            self.file.write_all(&tmp[..chunk.len() * 2])?;
        }
        self.frames += (samples.len() / self.channels as usize) as u64;
        Ok(())
    }
    pub fn finish(mut self) -> Result<u64> {
        let bytes = (self.frames * self.channels as u64 * 2).min(u32::MAX as u64 - 64) as u32;
        self.file.flush()?;
        self.file.seek(SeekFrom::Start(0))?;
        self.header(bytes)?;
        self.file.flush()?;
        Ok(self.frames)
    }
}

/// The audio Whisper wants: 16 kHz mono 16-bit WAV, written locally from any media file.
/// That's 32 KB per second (1.9 MB a minute), smaller than the AAC track it came from and
/// already in the format faster-whisper decodes to, so the helper does no decode work.
/// Returns the seconds written.
pub fn extract_speech_wav(media: impl AsRef<Path>, stream: Option<u32>, out: impl AsRef<Path>, cancel: Option<&AtomicBool>) -> Result<f64> {
    let mut r = AudioReader::open(media, stream, Some(16_000), 1)?;
    let mut w = WavWriter::create(out, 16_000, 1)?;
    let mut err = None;
    r.run(cancel, |s| match w.write(s) {
        Ok(()) => Flow::Continue,
        Err(e) => {
            err = Some(e);
            Flow::Stop
        }
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    let frames = w.finish()?;
    Ok(frames as f64 / 16_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_writer_header() {
        let dir = std::env::temp_dir().join("razor-analysis-wav-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.wav");
        let mut w = WavWriter::create(&p, 16_000, 1).unwrap();
        w.write(&vec![0.5f32; 16_000]).unwrap();
        assert_eq!(w.finish().unwrap(), 16_000);
        let b = std::fs::read(&p).unwrap();
        assert_eq!(b.len(), 44 + 32_000);
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()), 32_000);
        assert_eq!(i16::from_le_bytes(b[44..46].try_into().unwrap()), 16384);
        // Round trip through FFmpeg.
        let back = decode_mono(&p, 16_000).unwrap();
        assert!((back.len() as i64 - 16_000).abs() < 64, "{}", back.len());
        assert!((back[8000] - 0.5).abs() < 0.01);
    }
}
