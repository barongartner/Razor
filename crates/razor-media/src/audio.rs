//! `AudioDecoder`: decodes one audio stream to interleaved f32 at the rate and channel count
//! the mixer wants, with sample-accurate seeking.

use crate::input::Input;
use crate::util::{AVERROR_EOF, EAGAIN, av_err, check, time_to_ts, ts_to_time};
use anyhow::{Result, anyhow};
use ffmpeg_next::ffi;
use razor_core::{Time, TimeRange};
use std::path::Path;

/// Lossy codecs need a few frames of history after a seek before their output matches a
/// straight decode (MDCT overlap), so seeks start this far early and throw the extra away.
const PREROLL: Time = Time(705_600_000 / 10);

pub struct AudioDecoder {
    input: Input,
    stream: usize,
    tb: ffi::AVRational,
    origin: Time,
    ctx: *mut ffi::AVCodecContext,
    pkt: *mut ffi::AVPacket,
    frame: *mut ffi::AVFrame,
    held_packet: bool,
    eof_sent: bool,
    drained: bool,
    swr: *mut ffi::SwrContext,
    swr_key: Option<(i32, i32, i32)>,
    swr_flushed: bool,
    out_rate: u32,
    out_channels: u16,
    /// Mono sources play at full level on every output channel (swresample would drop them
    /// 3 dB), so they resample as mono and get copied out.
    mono_dup: bool,
    /// Decoded, converted samples not read yet: interleaved, `out_channels` wide.
    buf: Vec<f32>,
    /// Frames of `buf` already consumed.
    buf_pos: usize,
    /// Output sample index (from the origin) of `buf[buf_pos]`, None until the first frame
    /// after a seek says where it is.
    buf_start: Option<i64>,
    /// Sample index the next `read` returns.
    pos: i64,
    duration: Time,
    source_rate: u32,
    source_channels: u16,
}

unsafe impl Send for AudioDecoder {}

impl AudioDecoder {
    /// Open `stream` (an index into the file's streams; None picks the main audio stream).
    pub fn open(path: &Path, stream: Option<u32>, out_rate: u32, out_channels: u16) -> Result<AudioDecoder> {
        if out_rate == 0 || out_channels == 0 {
            return Err(anyhow!("output rate and channels must be non-zero"));
        }
        let input = Input::open(path)?;
        let stream = match stream {
            Some(s) => s as usize,
            None => input.best_audio().ok_or_else(|| anyhow!("no audio stream in {}", path.display()))?,
        };
        if stream >= input.nb_streams() || input.par(stream).codec_type != ffi::AVMediaType::AVMEDIA_TYPE_AUDIO {
            return Err(anyhow!("stream {stream} is not audio"));
        }
        for i in 0..input.nb_streams() {
            if i != stream {
                unsafe { (*input.stream(i)).discard = ffi::AVDiscard::AVDISCARD_ALL };
            }
        }
        let tb = input.time_base(stream);
        let origin = input.origin();
        let duration = input.duration().unwrap_or(Time::MAX);
        let par = input.par(stream) as *const ffi::AVCodecParameters;
        let (source_rate, source_channels) = unsafe { ((*par).sample_rate.max(0) as u32, (*par).ch_layout.nb_channels.max(0) as u16) };
        let ctx = unsafe {
            let codec = ffi::avcodec_find_decoder((*par).codec_id);
            if codec.is_null() {
                return Err(anyhow!("no decoder for audio stream {stream}"));
            }
            let ctx = ffi::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(anyhow!("avcodec_alloc_context3 failed"));
            }
            let mut guard = CtxGuard(ctx);
            check(ffi::avcodec_parameters_to_context(ctx, par), "audio codec parameters")?;
            (*ctx).pkt_timebase = tb;
            check(ffi::avcodec_open2(ctx, codec, std::ptr::null_mut()), "open audio decoder")?;
            guard.0 = std::ptr::null_mut();
            ctx
        };
        Ok(AudioDecoder {
            input,
            stream,
            tb,
            origin,
            ctx,
            pkt: unsafe { ffi::av_packet_alloc() },
            frame: unsafe { ffi::av_frame_alloc() },
            held_packet: false,
            eof_sent: false,
            drained: false,
            swr: std::ptr::null_mut(),
            swr_key: None,
            swr_flushed: false,
            out_rate,
            out_channels,
            mono_dup: source_channels == 1 && out_channels > 1,
            buf: Vec::with_capacity(out_rate as usize * out_channels as usize / 4),
            buf_pos: 0,
            buf_start: None,
            pos: 0,
            duration,
            source_rate,
            source_channels,
        })
    }

    pub fn rate(&self) -> u32 {
        self.out_rate
    }
    pub fn channels(&self) -> u16 {
        self.out_channels
    }
    pub fn source_rate(&self) -> u32 {
        self.source_rate
    }
    pub fn source_channels(&self) -> u16 {
        self.source_channels
    }
    pub fn duration(&self) -> Time {
        self.duration
    }
    /// Source time of the next sample `read` returns.
    pub fn position(&self) -> Time {
        Time::from_samples(self.pos, self.out_rate)
    }

    /// Move to source time `t`, sample-accurately.
    pub fn seek(&mut self, t: Time) -> Result<()> {
        let target = t.max(Time::ZERO).samples(self.out_rate);
        if target == self.pos {
            return Ok(());
        }
        let ahead = target - self.pos;
        if ahead > 0 && ahead < self.out_rate as i64 / 2 && !self.drained {
            // Close ahead: decode through instead of seeking (cheaper, keeps decoder history).
            self.skip(ahead)?;
            return Ok(());
        }
        let start = Time::from_samples(target, self.out_rate) - PREROLL;
        let ts = time_to_ts(start + self.origin, self.tb);
        self.input.seek_keyframe(self.stream, ts, ts)?;
        unsafe { ffi::avcodec_flush_buffers(self.ctx) };
        if self.held_packet {
            unsafe { ffi::av_packet_unref(self.pkt) };
            self.held_packet = false;
        }
        unsafe { ffi::swr_free(&mut self.swr) };
        self.swr_key = None;
        self.swr_flushed = false;
        self.eof_sent = false;
        self.drained = false;
        self.buf.clear();
        self.buf_pos = 0;
        self.buf_start = None;
        self.pos = target;
        Ok(())
    }

    fn skip(&mut self, mut frames: i64) -> Result<()> {
        let ch = self.out_channels as usize;
        let mut scratch = [0f32; 4096];
        let per = (scratch.len() / ch) as i64;
        while frames > 0 {
            let n = frames.min(per) as usize;
            let got = self.read(&mut scratch[..n * ch])?;
            if got == 0 {
                break;
            }
            frames -= got as i64;
        }
        Ok(())
    }

    /// Fill `out` (interleaved, a whole number of frames) from the current position. Returns
    /// frames written; fewer than asked only at the end of the stream. Gaps in the source read
    /// as silence.
    pub fn read(&mut self, out: &mut [f32]) -> Result<usize> {
        let ch = self.out_channels as usize;
        let want = out.len() / ch;
        let mut done = 0;
        while done < want {
            let avail = self.buf.len() / ch - self.buf_pos;
            if avail == 0 || self.buf_start.is_none() {
                if !self.fill()? {
                    break;
                }
                continue;
            }
            let start = self.buf_start.unwrap();
            if start > self.pos {
                // Silence up to the next decoded sample.
                let n = ((start - self.pos) as usize).min(want - done);
                out[done * ch..(done + n) * ch].fill(0.0);
                done += n;
                self.pos += n as i64;
                continue;
            }
            if start < self.pos {
                // Samples before the position (seek preroll): drop them.
                let n = ((self.pos - start) as usize).min(avail);
                self.buf_pos += n;
                self.buf_start = Some(start + n as i64);
                continue;
            }
            let n = avail.min(want - done);
            let from = self.buf_pos * ch;
            out[done * ch..(done + n) * ch].copy_from_slice(&self.buf[from..from + n * ch]);
            self.buf_pos += n;
            self.buf_start = Some(start + n as i64);
            done += n;
            self.pos += n as i64;
        }
        Ok(done)
    }

    /// Samples covering `range` (source time) into `out`, interleaved: exactly as many frames
    /// as the range spans at the output rate, silence past the end of the media.
    pub fn read_range(&mut self, range: TimeRange, out: &mut Vec<f32>) -> Result<()> {
        let ch = self.out_channels as usize;
        let s0 = range.start.samples(self.out_rate);
        let s1 = range.end.samples(self.out_rate).max(s0);
        let n = (s1 - s0) as usize;
        out.clear();
        out.resize(n * ch, 0.0);
        if s0 < 0 {
            // Before the start: leading silence, then the media from zero.
            let lead = ((-s0) as usize).min(n);
            self.seek(Time::ZERO)?;
            self.read(&mut out[lead * ch..])?;
            return Ok(());
        }
        self.seek(Time::from_samples(s0, self.out_rate))?;
        self.read(out)?;
        Ok(())
    }

    /// Decode one more frame into `buf`. False at the end of the stream.
    fn fill(&mut self) -> Result<bool> {
        // Compact consumed samples so `buf` doesn't grow.
        let ch = self.out_channels as usize;
        if self.buf_pos > 0 {
            let used = self.buf_pos * ch;
            self.buf.copy_within(used.., 0);
            self.buf.truncate(self.buf.len() - used);
            self.buf_pos = 0;
        }
        loop {
            if self.drained {
                return self.flush_swr();
            }
            let r = unsafe { ffi::avcodec_receive_frame(self.ctx, self.frame) };
            if r >= 0 {
                let ok = self.convert_frame();
                unsafe { ffi::av_frame_unref(self.frame) };
                ok?;
                return Ok(true);
            }
            if r == AVERROR_EOF {
                self.drained = true;
                continue;
            }
            if r != EAGAIN {
                return Err(anyhow!("audio decode: {}", av_err(r)));
            }
            if self.eof_sent {
                self.drained = true;
                continue;
            }
            self.feed()?;
        }
    }

    fn feed(&mut self) -> Result<()> {
        unsafe {
            if self.held_packet {
                if ffi::avcodec_send_packet(self.ctx, self.pkt) != EAGAIN {
                    self.held_packet = false;
                    ffi::av_packet_unref(self.pkt);
                }
                return Ok(());
            }
            loop {
                let r = ffi::av_read_frame(self.input.ctx, self.pkt);
                if r < 0 {
                    ffi::avcodec_send_packet(self.ctx, std::ptr::null());
                    self.eof_sent = true;
                    return Ok(());
                }
                if (*self.pkt).stream_index as usize != self.stream {
                    ffi::av_packet_unref(self.pkt);
                    continue;
                }
                let s = ffi::avcodec_send_packet(self.ctx, self.pkt);
                if s == EAGAIN {
                    self.held_packet = true;
                    return Ok(());
                }
                ffi::av_packet_unref(self.pkt);
                return Ok(());
            }
        }
    }

    fn ensure_swr(&mut self) -> Result<()> {
        unsafe {
            let f = &*self.frame;
            let key = (f.format, f.sample_rate, f.ch_layout.nb_channels);
            if self.swr_key == Some(key) && !self.swr.is_null() {
                return Ok(());
            }
            ffi::swr_free(&mut self.swr);
            let mut in_layout: ffi::AVChannelLayout = std::mem::zeroed();
            if f.ch_layout.order == ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC {
                ffi::av_channel_layout_default(&mut in_layout, f.ch_layout.nb_channels);
            } else {
                check(ffi::av_channel_layout_copy(&mut in_layout, &f.ch_layout), "copy channel layout")?;
            }
            let mut out_layout: ffi::AVChannelLayout = std::mem::zeroed();
            let out_ch = if self.mono_dup { 1 } else { self.out_channels as i32 };
            ffi::av_channel_layout_default(&mut out_layout, out_ch);
            let r = ffi::swr_alloc_set_opts2(
                &mut self.swr,
                &out_layout,
                ffi::AVSampleFormat::AV_SAMPLE_FMT_FLT,
                self.out_rate as i32,
                &in_layout,
                std::mem::transmute::<i32, ffi::AVSampleFormat>(f.format),
                f.sample_rate,
                0,
                std::ptr::null_mut(),
            );
            ffi::av_channel_layout_uninit(&mut in_layout);
            ffi::av_channel_layout_uninit(&mut out_layout);
            check(r, "swr_alloc_set_opts2")?;
            check(ffi::swr_init(self.swr), "swr_init")?;
            self.swr_key = Some(key);
            Ok(())
        }
    }

    /// Resample the frame in `self.frame` onto the end of `buf`.
    fn convert_frame(&mut self) -> Result<()> {
        self.ensure_swr()?;
        let (n_in, ts) = unsafe {
            let f = &*self.frame;
            let ts = if f.best_effort_timestamp != ffi::AV_NOPTS_VALUE { f.best_effort_timestamp } else { f.pts };
            (f.nb_samples, ts)
        };
        if self.buf_start.is_none() {
            // First frame after a seek: its timestamp says where we are.
            let start = if ts == ffi::AV_NOPTS_VALUE {
                self.pos
            } else {
                let t = ts_to_time(ts, self.tb) - self.origin;
                t.samples(self.out_rate)
            };
            self.buf_start = Some(start);
        }
        let data = unsafe { (*self.frame).extended_data as *const *const u8 };
        self.run_swr(data, n_in)
    }

    fn run_swr(&mut self, data: *const *const u8, n_in: i32) -> Result<()> {
        let ch = self.out_channels as usize;
        let max = unsafe { ffi::swr_get_out_samples(self.swr, n_in) }.max(0) as usize + 32;
        let conv_ch = if self.mono_dup { 1 } else { ch };
        let old = self.buf.len();
        self.buf.resize(old + max * ch, 0.0);
        let dst = unsafe { self.buf.as_mut_ptr().add(old) as *mut u8 };
        let dst_arr = [dst];
        let got = unsafe { ffi::swr_convert(self.swr, dst_arr.as_ptr() as _, max as i32, data as _, n_in) };
        if got < 0 {
            self.buf.truncate(old);
            return Err(anyhow!("resample: {}", av_err(got)));
        }
        let got = got as usize;
        if conv_ch != ch {
            // Spread mono samples out to every channel, back to front so nothing is overwritten.
            let base = &mut self.buf[old..];
            for i in (0..got).rev() {
                let v = base[i];
                for c in 0..ch {
                    base[i * ch + c] = v;
                }
            }
        }
        self.buf.truncate(old + got * ch);
        Ok(())
    }

    /// At the end of the stream, pull the resampler's last samples. False when there are none.
    fn flush_swr(&mut self) -> Result<bool> {
        if self.swr.is_null() || self.swr_flushed {
            return Ok(false);
        }
        self.swr_flushed = true;
        let before = self.buf.len();
        self.run_swr(std::ptr::null(), 0)?;
        Ok(self.buf.len() > before)
    }
}

struct CtxGuard(*mut ffi::AVCodecContext);
impl Drop for CtxGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ffi::avcodec_free_context(&mut self.0) };
        }
    }
}

impl Drop for AudioDecoder {
    fn drop(&mut self) {
        unsafe {
            ffi::swr_free(&mut self.swr);
            ffi::avcodec_free_context(&mut self.ctx);
            ffi::av_packet_free(&mut self.pkt);
            ffi::av_frame_free(&mut self.frame);
        }
    }
}
