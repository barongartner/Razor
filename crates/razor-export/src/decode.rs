//! Minimal decoding for checking exports (and for test renderers): seek to a time, decode one
//! frame, convert it to RGBA with the file's own color tags; decode a whole audio stream.
//! Playback decoding is razor-media's job; this only has to be correct, not fast.

use crate::ff::{self, CodecCtx, Frame, InputCtx, Packet, Sws, Swr, check};
use anyhow::{Result, anyhow, bail};
use ffmpeg_next::ffi::*;
use std::os::raw::c_int;
use std::path::Path;
use std::ptr;

fn open_decoder(input: &InputCtx, stream: usize, threads: i32) -> Result<CodecCtx> {
    let par = input.params(stream);
    let codec = unsafe { avcodec_find_decoder(par.codec_id) };
    if codec.is_null() {
        bail!("no decoder for {}", ff::codec_name(par.codec_id));
    }
    let dec = CodecCtx::new(codec)?;
    unsafe {
        check(avcodec_parameters_to_context(dec.0, par), "decoder parameters")?;
        (*dec.0).pkt_timebase = input.stream(stream).time_base;
        (*dec.0).thread_count = threads;
        check(avcodec_open2(dec.0, codec, ptr::null_mut()), "opening the decoder")?;
    }
    Ok(dec)
}

fn container_start(input: &InputCtx) -> f64 {
    let s = unsafe { (*input.0).start_time };
    if s == AV_NOPTS_VALUE { 0.0 } else { s as f64 / AV_TIME_BASE as f64 }
}

pub struct VideoReader {
    input: InputCtx,
    stream: usize,
    dec: CodecCtx,
    pkt: Packet,
    frame: Frame,
    tb: f64,
    start: f64,
    fps: f64,
    have: bool,
    eof: bool,
    sws: Option<(Sws, (u32, u32, c_int))>,
    pub width: u32,
    pub height: u32,
}

impl VideoReader {
    pub fn open(path: &Path) -> Result<VideoReader> {
        let input = InputCtx::open(path)?;
        let stream = input.first(AVMediaType::AVMEDIA_TYPE_VIDEO).ok_or_else(|| anyhow!("{} has no video", path.display()))?;
        let dec = open_decoder(&input, stream, 2)?;
        let st = input.stream(stream);
        let tb = st.time_base.num as f64 / st.time_base.den.max(1) as f64;
        let fr = if st.avg_frame_rate.num > 0 { st.avg_frame_rate } else { st.r_frame_rate };
        let fps = if fr.num > 0 && fr.den > 0 { fr.num as f64 / fr.den as f64 } else { 25.0 };
        let par = input.params(stream);
        let (width, height) = (par.width as u32, par.height as u32);
        let start = container_start(&input);
        Ok(VideoReader { input, stream, dec, pkt: Packet::new(), frame: Frame::new(), tb, start, fps, have: false, eof: false, sws: None, width, height })
    }

    pub fn fps(&self) -> f64 {
        self.fps
    }

    /// Presentation time of the current frame, from the start of the file.
    pub fn time(&self) -> Option<f64> {
        if !self.have {
            return None;
        }
        let ts = unsafe { (*self.frame.0).best_effort_timestamp };
        let ts = if ts == AV_NOPTS_VALUE { unsafe { (*self.frame.0).pts } } else { ts };
        Some(ts as f64 * self.tb - self.start)
    }

    /// Decode the next frame in presentation order. None at the end.
    pub fn next(&mut self) -> Result<Option<f64>> {
        loop {
            let r = unsafe { avcodec_receive_frame(self.dec.0, self.frame.0) };
            if r == 0 {
                self.have = true;
                return Ok(self.time());
            }
            if r == AVERROR_EOF {
                return Ok(None);
            }
            if r != AVERROR(ff::EAGAIN) {
                check(r, "decoding video")?;
            }
            if self.eof {
                return Ok(None);
            }
            loop {
                if !self.input.read(&mut self.pkt)? {
                    self.eof = true;
                    unsafe { avcodec_send_packet(self.dec.0, ptr::null()) };
                    break;
                }
                if unsafe { (*self.pkt.0).stream_index } as usize != self.stream {
                    continue;
                }
                let r = unsafe { avcodec_send_packet(self.dec.0, self.pkt.0) };
                if r < 0 && r != AVERROR(ff::EAGAIN) && r != AVERROR_INVALIDDATA {
                    check(r, "decoding video")?;
                }
                break;
            }
        }
    }

    /// Make the current frame the one on screen at `secs` (nearest frame). Returns its time.
    pub fn seek(&mut self, secs: f64) -> Result<f64> {
        let half = 0.5 / self.fps;
        let cur = self.time();
        let far = cur.map(|c| secs + half < c || secs > c + 2.0).unwrap_or(true);
        if far {
            let st = self.input.stream(self.stream);
            let ts = ((secs + self.start - 1.0 / self.fps).max(0.0) / self.tb) as i64;
            let ts = if st.start_time != AV_NOPTS_VALUE { ts.max(st.start_time) } else { ts };
            unsafe {
                let r = av_seek_frame(self.input.0, self.stream as c_int, ts, AVSEEK_FLAG_BACKWARD as c_int);
                if r < 0 {
                    // Some files (single images) can't seek; reopen-style rewind.
                    av_seek_frame(self.input.0, -1, i64::MIN, AVSEEK_FLAG_BACKWARD as c_int);
                }
                avcodec_flush_buffers(self.dec.0);
            }
            self.have = false;
            self.eof = false;
        }
        loop {
            if let Some(t) = self.time() {
                if t >= secs - half {
                    return Ok(t);
                }
            }
            if self.next()?.is_none() {
                return self.time().ok_or_else(|| anyhow!("no frame at {secs:.3}s"));
            }
        }
    }

    /// Convert the current frame to RGBA8 (`out_w` x `out_h`, `stride` bytes per row) using
    /// the color matrix and range the file is tagged with.
    pub fn to_rgba(&mut self, out_w: u32, out_h: u32, out: &mut [u8], stride: usize) -> Result<()> {
        if !self.have {
            bail!("no decoded frame");
        }
        let f = unsafe { &*self.frame.0 };
        let key = (f.width as u32, f.height as u32, f.format);
        if self.sws.as_ref().map(|s| s.1 != key).unwrap_or(true) {
            let fmt: AVPixelFormat = unsafe { std::mem::transmute::<c_int, AVPixelFormat>(f.format) };
            let mut s = Sws::new(key.0, key.1, fmt, out_w, out_h, AVPixelFormat::AV_PIX_FMT_RGBA, crate::encode::sws_flags())?;
            // Frame tags first, then the container's, then a guess by size.
            let par = self.input.params(self.stream);
            let space = if f.colorspace == AVColorSpace::AVCOL_SPC_UNSPECIFIED { par.color_space } else { f.colorspace };
            let range = if f.color_range == AVColorRange::AVCOL_RANGE_UNSPECIFIED { par.color_range } else { f.color_range };
            let cs = match space {
                AVColorSpace::AVCOL_SPC_BT709 => SWS_CS_ITU709 as c_int,
                AVColorSpace::AVCOL_SPC_BT2020_NCL | AVColorSpace::AVCOL_SPC_BT2020_CL => SWS_CS_BT2020 as c_int,
                AVColorSpace::AVCOL_SPC_SMPTE170M | AVColorSpace::AVCOL_SPC_BT470BG => SWS_CS_ITU601 as c_int,
                // Untagged HD video is 709 in practice.
                _ if key.1 >= 720 => SWS_CS_ITU709 as c_int,
                _ => SWS_CS_ITU601 as c_int,
            };
            let full = range == AVColorRange::AVCOL_RANGE_JPEG;
            s.colorspace(cs, full, SWS_CS_DEFAULT as c_int, true);
            self.sws = Some((s, key));
        }
        if out.len() < (out_h as usize - 1) * stride + out_w as usize * 4 {
            bail!("RGBA buffer too small");
        }
        unsafe {
            let dst = [out.as_mut_ptr(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut()];
            let ds = [stride as c_int, 0, 0, 0];
            sws_scale(self.sws.as_ref().unwrap().0.0, f.data.as_ptr() as *const *const u8, f.linesize.as_ptr(), 0, f.height, dst.as_ptr(), ds.as_ptr());
        }
        Ok(())
    }

    /// Count frames by decoding everything (slow; tests only).
    pub fn count_frames(path: &Path) -> Result<u64> {
        let mut r = VideoReader::open(path)?;
        let mut n = 0;
        while r.next()?.is_some() {
            n += 1;
        }
        Ok(n)
    }
}

/// A whole audio stream, interleaved f32.
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
    /// Time of the first sample from the start of the file.
    pub start_secs: f64,
}

impl DecodedAudio {
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }
}

/// Decode the first audio stream of `path`, honouring encoder priming (edit lists).
pub fn decode_audio(path: &Path) -> Result<DecodedAudio> {
    let mut input = InputCtx::open(path)?;
    let stream = input.first(AVMediaType::AVMEDIA_TYPE_AUDIO).ok_or_else(|| anyhow!("{} has no audio", path.display()))?;
    let dec = open_decoder(&input, stream, 1)?;
    let st_tb = input.stream(stream).time_base;
    let tb = st_tb.num as f64 / st_tb.den.max(1) as f64;
    let start = container_start(&input);
    let (rate, ch) = unsafe { ((*dec.0).sample_rate as u32, (*dec.0).ch_layout.nb_channels as u16) };
    let layout = unsafe { (*dec.0).ch_layout };
    let swr = Swr::new(&layout, unsafe { (*dec.0).sample_fmt }, rate, &layout, AVSampleFormat::AV_SAMPLE_FMT_FLT, rate)?;
    let mut pkt = Packet::new();
    let frame = Frame::new();
    let mut out = Vec::new();
    let mut first: Option<f64> = None;
    let mut buf: Vec<f32> = Vec::new();
    let mut eof = false;
    loop {
        let r = unsafe { avcodec_receive_frame(dec.0, frame.0) };
        if r == 0 {
            let f = unsafe { &*frame.0 };
            if first.is_none() {
                let ts = if f.best_effort_timestamp != AV_NOPTS_VALUE { f.best_effort_timestamp } else { f.pts };
                first = Some(if ts == AV_NOPTS_VALUE { 0.0 } else { ts as f64 * tb - start });
            }
            let n = f.nb_samples as usize;
            buf.resize((n + 256) * ch as usize, 0.0);
            let got = unsafe {
                let mut o = [buf.as_mut_ptr() as *mut u8];
                check(swr_convert(swr.0, o.as_mut_ptr(), (n + 256) as c_int, f.extended_data as *const *const u8 as _, n as c_int), "converting audio")?
            };
            out.extend_from_slice(&buf[..got as usize * ch as usize]);
            continue;
        }
        if r == AVERROR_EOF {
            break;
        }
        if r != AVERROR(ff::EAGAIN) {
            check(r, "decoding audio")?;
        }
        if eof {
            break;
        }
        loop {
            if !input.read(&mut pkt)? {
                eof = true;
                unsafe { avcodec_send_packet(dec.0, ptr::null()) };
                break;
            }
            if unsafe { (*pkt.0).stream_index } as usize != stream {
                continue;
            }
            check(unsafe { avcodec_send_packet(dec.0, pkt.0) }, "decoding audio")?;
            break;
        }
    }
    Ok(DecodedAudio { sample_rate: rate, channels: ch, samples: out, start_secs: first.unwrap_or(0.0) })
}
