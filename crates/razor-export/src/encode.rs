//! The encode half of an export: converts rendered RGBA frames (swscale) and mixed audio
//! (swresample + FIFO) into encoder frames, encodes them and muxes the packets. Every buffer is
//! allocated once when the file opens; the per-frame path only converts, encodes and writes.
//!
//! Timestamps: video frames get pts = output frame index in a 1/rate time base, audio frames
//! pts = output sample index in a 1/sample_rate time base. The muxer rescales to its own time
//! bases, so frame k of the file sits at exactly k / rate seconds.

use crate::ff::{self, AudioFifo, CodecCtx, Frame, OutputCtx, Packet, Sws, Swr, check, cstr};
use crate::gif::GifPalette;
use crate::preset::{AudioCodec, AudioSettings, Matrix, PixFmt, Preset, Range, RateControl, VideoCodec, VideoSettings};
use crate::render::PixelLayout;
use anyhow::{Context, Result, anyhow, bail};
use ffmpeg_next::ffi::*;
use razor_core::Rate;
use std::os::raw::c_int;
use std::path::Path;
use std::ptr;

/// Which encoders an export actually used (after fallbacks), for the report.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EncoderInfo {
    pub video: Option<String>,
    pub audio: Option<String>,
    pub warnings: Vec<String>,
}

pub fn av_pix_fmt(p: PixFmt) -> AVPixelFormat {
    match p {
        PixFmt::Yuv420p => AVPixelFormat::AV_PIX_FMT_YUV420P,
        PixFmt::Yuv420p10 => AVPixelFormat::AV_PIX_FMT_YUV420P10LE,
        PixFmt::Yuv422p => AVPixelFormat::AV_PIX_FMT_YUV422P,
        PixFmt::Yuv422p10 => AVPixelFormat::AV_PIX_FMT_YUV422P10LE,
        PixFmt::Yuv444p10 => AVPixelFormat::AV_PIX_FMT_YUV444P10LE,
        PixFmt::Yuva444p10 => AVPixelFormat::AV_PIX_FMT_YUVA444P10LE,
        PixFmt::Rgb24 => AVPixelFormat::AV_PIX_FMT_RGB24,
        PixFmt::Rgba => AVPixelFormat::AV_PIX_FMT_RGBA,
        PixFmt::Pal8 => AVPixelFormat::AV_PIX_FMT_PAL8,
    }
}

pub fn src_pix_fmt(l: PixelLayout) -> AVPixelFormat {
    match l {
        PixelLayout::Rgba8 => AVPixelFormat::AV_PIX_FMT_RGBA,
        PixelLayout::Rgba16 => AVPixelFormat::AV_PIX_FMT_RGBA64LE,
        PixelLayout::Nv12 => AVPixelFormat::AV_PIX_FMT_NV12,
    }
}

pub fn sws_cs(m: Matrix) -> c_int {
    match m {
        Matrix::Bt709 => SWS_CS_ITU709 as c_int,
        Matrix::Bt601 => SWS_CS_ITU601 as c_int,
        Matrix::Bt2020 => SWS_CS_BT2020 as c_int,
    }
}

/// SWS_BICUBIC | SWS_FULL_CHR_H_INP | SWS_ACCURATE_RND. Spelled out: FFmpeg 8 turned these
/// #defines into `enum SwsFlags`, and the helper links FFmpeg 7.1, so neither binding name
/// builds on both. The values are the same in both.
pub fn sws_flags() -> c_int {
    const SWS_BICUBIC: c_int = 4;
    const SWS_FULL_CHR_H_INP: c_int = 0x4000;
    const SWS_ACCURATE_RND: c_int = 0x40000;
    SWS_BICUBIC | SWS_FULL_CHR_H_INP | SWS_ACCURATE_RND
}

/// True when FreeCast is running. It may hold the only AMF session the R7 can run, and a second
/// one stalls both, so export never opens h264_amf while it's up.
pub fn freecast_running() -> bool {
    if !cfg!(windows) {
        return false;
    }
    let out = std::process::Command::new("tasklist").args(["/FI", "IMAGENAME eq FreeCast.exe", "/NH"]).output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("freecast.exe"),
        // Can't tell: assume it is, so we never risk a second AMF session.
        Err(_) => true,
    }
}

/// Pick the FFmpeg encoder for a video codec, with the AMF guard and fallbacks.
pub fn pick_video_encoder(codec: VideoCodec, warnings: &mut Vec<String>) -> Result<(&'static str, VideoCodec)> {
    if codec == VideoCodec::H264Amf {
        if freecast_running() {
            warnings.push("FreeCast is running and may hold the AMF session; encoded with x264 instead of h264_amf".into());
            return Ok(("libx264", VideoCodec::H264));
        }
        if !ff::has_encoder("h264_amf") {
            warnings.push("h264_amf isn't in this FFmpeg build; encoded with x264".into());
            return Ok(("libx264", VideoCodec::H264));
        }
        return Ok(("h264_amf", codec));
    }
    for name in codec.encoders() {
        if ff::has_encoder(name) {
            return Ok((name, codec));
        }
    }
    bail!("no encoder for {codec:?} in this FFmpeg build (tried {})", codec.encoders().join(", "))
}

fn rate_q(rate: Rate) -> AVRational {
    ff::q(rate.num as i32, rate.den as i32)
}

pub fn time_base(rate: Rate) -> AVRational {
    ff::q(rate.den as i32, rate.num as i32)
}

/// Configure a video encoder context from preset settings (before open).
fn configure_video(
    c: &CodecCtx,
    name: &str,
    codec: VideoCodec,
    v: &VideoSettings,
    w: u32,
    h: u32,
    rate: Rate,
    global_header: bool,
) -> Result<()> {
    let ctx = c.get_mut();
    ctx.width = w as c_int;
    ctx.height = h as c_int;
    ctx.pix_fmt = av_pix_fmt(v.pix_fmt);
    ctx.time_base = time_base(rate);
    ctx.framerate = rate_q(rate);
    ctx.sample_aspect_ratio = ff::q(1, 1);
    if global_header {
        ctx.flags |= AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
    }
    if v.pix_fmt.is_yuv() {
        let (spc, pri, trc) = match v.color.matrix {
            Matrix::Bt709 => (AVColorSpace::AVCOL_SPC_BT709, AVColorPrimaries::AVCOL_PRI_BT709, AVColorTransferCharacteristic::AVCOL_TRC_BT709),
            Matrix::Bt601 => (
                AVColorSpace::AVCOL_SPC_SMPTE170M,
                AVColorPrimaries::AVCOL_PRI_SMPTE170M,
                AVColorTransferCharacteristic::AVCOL_TRC_SMPTE170M,
            ),
            Matrix::Bt2020 => (
                AVColorSpace::AVCOL_SPC_BT2020_NCL,
                AVColorPrimaries::AVCOL_PRI_BT2020,
                AVColorTransferCharacteristic::AVCOL_TRC_BT709,
            ),
        };
        ctx.colorspace = spc;
        ctx.color_primaries = pri;
        ctx.color_trc = trc;
        ctx.color_range = match v.color.range {
            Range::Limited => AVColorRange::AVCOL_RANGE_MPEG,
            Range::Full => AVColorRange::AVCOL_RANGE_JPEG,
        };
    }
    if let Some(g) = v.gop(rate) {
        ctx.gop_size = g as c_int;
    }
    if let Some(b) = v.max_b_frames {
        ctx.max_b_frames = b as c_int;
    }
    let obj = c.0 as *mut std::ffi::c_void;
    let vbv = |ctx: &mut AVCodecContext, max: Option<u32>, buf: Option<u32>| {
        if let Some(m) = max {
            ctx.rc_max_rate = m as i64 * 1000;
            ctx.rc_buffer_size = (buf.unwrap_or(m * 2) as i64 * 1000).min(i32::MAX as i64) as c_int;
        }
    };
    match (&v.rate_control, codec) {
        (RateControl::Crf { crf, max_kbps, buffer_kbps }, VideoCodec::H264Amf) => {
            vbv(ctx, *max_kbps, *buffer_kbps);
            let qp = crf.round().clamp(0.0, 51.0) as i32;
            ff::set_opt(obj, "rc", "cqp")?;
            for k in ["qp_i", "qp_p", "qp_b"] {
                ff::set_opt(obj, k, &qp.to_string())?;
            }
        }
        (RateControl::Crf { crf, max_kbps, buffer_kbps }, _) => {
            vbv(ctx, *max_kbps, *buffer_kbps);
            if name == "libaom-av1" || name == "libvpx-vp9" {
                // Constant quality: libaom and libvpx only honor crf with no target bitrate.
                ctx.bit_rate = 0;
            }
            ff::set_opt(obj, "crf", &format!("{crf}"))?;
        }
        (RateControl::TwoPass { kbps, max_kbps }, _) => {
            // The pass itself (flags and stats file) comes in through `options`, set by export.
            ctx.bit_rate = *kbps as i64 * 1000;
            vbv(ctx, *max_kbps, None);
        }
        (RateControl::Bitrate { kbps, max_kbps, buffer_kbps }, _) => {
            ctx.bit_rate = *kbps as i64 * 1000;
            vbv(ctx, *max_kbps, *buffer_kbps);
            if codec == VideoCodec::H264Amf {
                ff::set_opt(obj, "rc", if max_kbps.is_some() { "vbr_peak" } else { "cbr" })?;
            }
        }
        (RateControl::Quantizer { q }, VideoCodec::H264Amf) => {
            ff::set_opt(obj, "rc", "cqp")?;
            for k in ["qp_i", "qp_p", "qp_b"] {
                ff::set_opt(obj, k, &q.to_string())?;
            }
        }
        (RateControl::Quantizer { q }, VideoCodec::H264 | VideoCodec::H265) => {
            ff::set_opt(obj, "qp", &q.to_string())?;
        }
        (RateControl::Quantizer { q }, _) => {
            ctx.flags |= AV_CODEC_FLAG_QSCALE as c_int;
            ctx.global_quality = (*q as c_int) * FF_QP2LAMBDA as c_int;
        }
        (RateControl::Default, _) => {}
    }
    if let Some(p) = &v.profile {
        ff::set_opt(obj, "profile", p)?;
    }
    if let Some(l) = &v.level {
        // x265 takes its level through x265-params (below).
        if name != "libx265" {
            ff::set_opt(obj, "level", l)?;
        }
    }
    if let Some(s) = &v.speed {
        let key = if codec == VideoCodec::H264Amf {
            "quality"
        } else if name == "libaom-av1" || name == "libvpx-vp9" {
            "cpu-used"
        } else {
            "preset"
        };
        ff::set_opt(obj, key, s)?;
    }
    if name == "libvpx-vp9" {
        ff::set_opt(obj, "row-mt", "1")?;
        ff::set_opt(obj, "deadline", "good")?;
    }
    if name == "libx265" {
        ff::set_opt(obj, "x265-params", &x265_params(v))?;
    }
    if codec == VideoCodec::ProRes && !v.options.contains_key("vendor") {
        // Apple's vendor id makes Final Cut and QuickTime treat the file as their own.
        ff::set_opt(obj, "vendor", "apl0")?;
    }
    for (k, val) in &v.options {
        if name == "libx265" && k == "x265-params" {
            continue;
        }
        ff::set_opt(obj, k, val)?;
    }
    Ok(())
}

/// x265-params for a preset: quiet logging, the level, then the preset's own params.
pub fn x265_params(v: &VideoSettings) -> String {
    let mut parts = vec!["log-level=error".to_string()];
    if let Some(l) = v.level.as_deref().filter(|l| !l.is_empty()) {
        parts.push(format!("level-idc={l}"));
    }
    if let Some(extra) = v.options.get("x265-params").filter(|e| !e.is_empty()) {
        parts.push(extra.clone());
    }
    parts.join(":")
}

/// Smart rendering splices copied packets and several encoder runs into one stream, so their
/// own decode timestamps don't line up. With a restamp, every video packet gets
/// dts = (packet index in decode order - delay) frames instead; pts stays the frame index.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Restamp {
    pub next: i64,
    pub delay: i64,
}

impl Restamp {
    fn apply(&mut self, pkt: &mut Packet) -> Result<()> {
        let dts = self.next - self.delay;
        self.next += 1;
        unsafe {
            let p = &mut *pkt.0;
            if p.pts == AV_NOPTS_VALUE || p.pts < dts {
                bail!("packet pts {} is before its decode time {dts} (reorder delay {})", p.pts, self.delay);
            }
            p.dts = dts;
        }
        Ok(())
    }
}

/// How a video encoder was set up, so smart rendering can start a fresh one per segment.
struct VideoCfg {
    name: &'static str,
    codec: VideoCodec,
    settings: VideoSettings,
    width: u32,
    height: u32,
    rate: Rate,
    global: bool,
}

pub(crate) struct VideoOut {
    pub enc: CodecCtx,
    pub stream: usize,
    sws: Option<Sws>,
    frame: Frame,
    gif: Option<GifPalette>,
    src_fmt: AVPixelFormat,
    pub width: u32,
    pub height: u32,
    pub next_pts: i64,
    pub tb: AVRational,
    cfg: VideoCfg,
    /// Frames sent to the current encoder instance.
    used: bool,
    restamp: Option<Restamp>,
}

pub(crate) struct AudioOut {
    pub enc: CodecCtx,
    pub stream: usize,
    swr: Swr,
    fifo: AudioFifo,
    conv: Frame,
    conv_cap: usize,
    frame: Frame,
    frame_size: usize,
    /// Encoder accepts a short last frame (else the tail is padded with silence).
    small_last: bool,
    in_channels: u16,
    pub written: u64,
    pub target: u64,
    pub tb: AVRational,
    pub out_rate: u32,
}

/// An open output file with its encoders.
pub struct Encoder {
    out: OutputCtx,
    pub(crate) video: Option<VideoOut>,
    pub(crate) audio: Option<AudioOut>,
    pkt: Packet,
    pub info: EncoderInfo,
    /// Packets written per stream (video, audio).
    pub packets: [u64; 2],
}

/// Everything needed to open an output.
pub struct EncoderSetup<'a> {
    pub path: &'a Path,
    pub preset: &'a Preset,
    /// Encoded frame size and rate.
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    /// What the renderer writes.
    pub src_layout: PixelLayout,
    /// Renderer audio (sample rate, channels), when there is audio.
    pub audio_in: Option<(u32, u16)>,
    /// Exact number of output samples the file gets.
    pub audio_samples: u64,
    /// Sequence sample rate and channels (used when the preset doesn't override them).
    pub seq_audio: (u32, u16),
}

fn audio_fmt(codec: AudioCodec) -> AVSampleFormat {
    match codec {
        AudioCodec::Aac | AudioCodec::Mp3 => AVSampleFormat::AV_SAMPLE_FMT_FLTP,
        AudioCodec::Opus => AVSampleFormat::AV_SAMPLE_FMT_FLT,
        AudioCodec::Pcm16 => AVSampleFormat::AV_SAMPLE_FMT_S16,
        AudioCodec::Pcm24 => AVSampleFormat::AV_SAMPLE_FMT_S32,
        AudioCodec::Flac => AVSampleFormat::AV_SAMPLE_FMT_S32,
    }
}

impl Encoder {
    pub fn open(s: &EncoderSetup) -> Result<Encoder> {
        ff::init();
        let preset = s.preset;
        preset.validate()?;
        let muxer = preset.container.muxer().ok_or_else(|| anyhow!("{:?} isn't written through a muxer", preset.container))?;
        let mut out = OutputCtx::open(muxer, s.path)?;
        let global = out.needs_global_header();
        let mut info = EncoderInfo::default();
        let mut video = None;
        if let Some(v) = &preset.video {
            video = Some(open_video(&mut out, v, s, global, &mut info)?);
        }
        let mut audio = None;
        if let (Some(a), Some(input)) = (&preset.audio, s.audio_in) {
            audio = Some(open_audio(&mut out, a, s, input, global, &mut info)?);
        }
        out.open_io(s.path)?;
        let mut opts: *mut AVDictionary = ptr::null_mut();
        if preset.faststart {
            let (k, v) = (cstr("movflags"), cstr("+faststart"));
            unsafe { av_dict_set(&mut opts, k.as_ptr(), v.as_ptr(), 0) };
        }
        let r = unsafe { avformat_write_header(out.0, &mut opts) };
        unsafe { av_dict_free(&mut opts) };
        check(r, "writing the file header")?;
        Ok(Encoder { out, video, audio, pkt: Packet::new(), info, packets: [0, 0] })
    }

    /// Convert and encode one frame. `offsets[0]` is the top-left pixel of the output-sized
    /// region in `src` (`stride` bytes per row) in the renderer's layout; `offsets[1]` is the
    /// same for the U,V plane of NV12 (ignored for RGBA).
    pub fn push_video(&mut self, src: &[u8], offsets: [usize; 2], stride: usize) -> Result<()> {
        let v = self.video.as_mut().ok_or_else(|| anyhow!("no video stream"))?;
        let [offset, uv] = offsets;
        let (w, h) = (v.width as usize, v.height as usize);
        let needed = match v.src_fmt {
            AVPixelFormat::AV_PIX_FMT_RGBA => offset + (h - 1) * stride + w * 4,
            AVPixelFormat::AV_PIX_FMT_NV12 => (offset + (h - 1) * stride + w).max(uv + (h / 2 - 1) * stride + w),
            _ => offset + (h - 1) * stride + w * 8,
        };
        if src.len() < needed {
            bail!("frame buffer too small: {} < {needed}", src.len());
        }
        let pts = v.next_pts;
        v.next_pts += 1;
        v.used = true;
        if let Some(gif) = &mut v.gif {
            gif.push(src, offset, stride, pts)?;
            while let Some(f) = gif.pull()? {
                send_frame(&self.out, &v.enc, v.stream, v.tb, f, &mut self.pkt, &mut self.packets[0], v.restamp.as_mut())?;
            }
            return Ok(());
        }
        v.frame.make_writable()?;
        unsafe {
            let nv12 = v.src_fmt == AVPixelFormat::AV_PIX_FMT_NV12;
            let sp = [src.as_ptr().add(offset), if nv12 { src.as_ptr().add(uv) } else { ptr::null() }, ptr::null(), ptr::null()];
            let ss = [stride as c_int, if nv12 { stride as c_int } else { 0 }, 0, 0];
            let f = &mut *v.frame.0;
            sws_scale(v.sws.as_ref().unwrap().0, sp.as_ptr(), ss.as_ptr(), 0, v.height as c_int, f.data.as_ptr(), f.linesize.as_ptr());
            f.pts = pts;
        }
        send_frame(&self.out, &v.enc, v.stream, v.tb, v.frame.0, &mut self.pkt, &mut self.packets[0], v.restamp.as_mut())
    }

    /// Queue interleaved f32 samples at the renderer's rate and channel count. Encodes every
    /// full encoder frame that's ready. Never writes past the target sample count.
    pub fn push_audio(&mut self, samples: &[f32]) -> Result<()> {
        let a = self.audio.as_mut().ok_or_else(|| anyhow!("no audio stream"))?;
        let n = samples.len() / a.in_channels as usize;
        if n == 0 {
            return Ok(());
        }
        a.convert(Some(samples), n)?;
        a.drain(&self.out, &mut self.pkt, &mut self.packets[1], false)
    }

    pub fn has_video(&self) -> bool {
        self.video.is_some()
    }
    pub fn has_audio(&self) -> bool {
        self.audio.is_some()
    }

    /// Flush everything and write the trailer.
    pub fn finish(mut self) -> Result<EncoderInfo> {
        if let Some(v) = &mut self.video {
            if let Some(gif) = &mut v.gif {
                gif.flush()?;
                while let Some(f) = gif.pull()? {
                    send_frame(&self.out, &v.enc, v.stream, v.tb, f, &mut self.pkt, &mut self.packets[0], v.restamp.as_mut())?;
                }
            }
            if v.used {
                send_frame(&self.out, &v.enc, v.stream, v.tb, ptr::null_mut(), &mut self.pkt, &mut self.packets[0], v.restamp.as_mut())?;
            }
        }
        if let Some(a) = &mut self.audio {
            a.convert(None, 0)?;
            a.drain(&self.out, &mut self.pkt, &mut self.packets[1], true)?;
            send_frame(&self.out, &a.enc, a.stream, a.tb, ptr::null_mut(), &mut self.pkt, &mut self.packets[1], None)?;
        }
        check(unsafe { av_write_trailer(self.out.0) }, "writing the file trailer")?;
        Ok(std::mem::take(&mut self.info))
    }

    /// Smart rendering: restamp video dts from here on with this reorder delay (frames).
    pub(crate) fn set_restamp(&mut self, delay: i64) {
        if let Some(v) = &mut self.video {
            v.restamp = Some(Restamp { next: 0, delay });
        }
    }

    /// Frames the video encoder holds back for B-frame reordering.
    pub(crate) fn video_delay(&self) -> i64 {
        self.video.as_ref().map(|v| v.enc.get().has_b_frames as i64).unwrap_or(0)
    }

    pub(crate) fn video_extradata(&self) -> Vec<u8> {
        self.video.as_ref().map(|v| v.enc.extradata().to_vec()).unwrap_or_default()
    }

    pub(crate) fn video_codec_id(&self) -> Option<AVCodecID> {
        self.video.as_ref().map(|v| v.enc.get().codec_id)
    }

    /// Smart rendering: end the current encoded stretch (flush the encoder so its last GOP is
    /// complete) and start a fresh encoder for the next one. The next frame is an IDR.
    pub(crate) fn end_video_segment(&mut self) -> Result<()> {
        let v = self.video.as_mut().ok_or_else(|| anyhow!("no video stream"))?;
        if !v.used {
            return Ok(());
        }
        send_frame(&self.out, &v.enc, v.stream, v.tb, ptr::null_mut(), &mut self.pkt, &mut self.packets[0], v.restamp.as_mut())?;
        v.enc = open_video_codec(&v.cfg)?;
        v.used = false;
        Ok(())
    }

    /// Smart rendering: skip `n` frames of encoder input time (they were stream-copied).
    pub(crate) fn skip_video_frames(&mut self, n: i64) {
        if let Some(v) = &mut self.video {
            v.next_pts += n;
        }
    }

    /// Smart rendering: write a stream-copied packet showing output frame `frame`.
    pub(crate) fn write_copied(&mut self, pkt: &mut Packet, frame: i64) -> Result<()> {
        let v = self.video.as_mut().ok_or_else(|| anyhow!("no video stream"))?;
        unsafe {
            (*pkt.0).pts = frame;
            (*pkt.0).duration = 1;
            (*pkt.0).pos = -1;
        }
        if let Some(r) = v.restamp.as_mut() {
            r.apply(pkt)?;
        }
        write_packet(&self.out, v.stream, v.tb, pkt)?;
        self.packets[0] += 1;
        Ok(())
    }
}

fn write_packet(out: &OutputCtx, stream: usize, tb: AVRational, pkt: &mut Packet) -> Result<()> {
    unsafe {
        (*pkt.0).stream_index = stream as c_int;
        let st = out.stream(stream).time_base;
        av_packet_rescale_ts(pkt.0, tb, st);
        check(av_interleaved_write_frame(out.0, pkt.0), "writing a packet")?;
    }
    Ok(())
}

/// Send a frame (null = flush) and write every packet that comes out.
#[allow(clippy::too_many_arguments)]
fn send_frame(
    out: &OutputCtx,
    enc: &CodecCtx,
    stream: usize,
    tb: AVRational,
    frame: *mut AVFrame,
    pkt: &mut Packet,
    count: &mut u64,
    mut restamp: Option<&mut Restamp>,
) -> Result<()> {
    let r = unsafe { avcodec_send_frame(enc.0, frame) };
    if r != AVERROR_EOF {
        check(r, "sending a frame to the encoder")?;
    }
    loop {
        let r = unsafe { avcodec_receive_packet(enc.0, pkt.0) };
        if r == AVERROR(ff::EAGAIN) || r == AVERROR_EOF {
            return Ok(());
        }
        check(r, "encoding")?;
        if let Some(rs) = restamp.as_deref_mut() {
            rs.apply(pkt)?;
        }
        write_packet(out, stream, tb, pkt)?;
        *count += 1;
    }
}

fn open_video_codec(cfg: &VideoCfg) -> Result<CodecCtx> {
    let enc = ff::find_encoder(cfg.name).ok_or_else(|| anyhow!("no {} encoder", cfg.name))?;
    let c = CodecCtx::new(enc)?;
    configure_video(&c, cfg.name, cfg.codec, &cfg.settings, cfg.width, cfg.height, cfg.rate, cfg.global)
        .with_context(|| format!("setting up {}", cfg.name))?;
    check(unsafe { avcodec_open2(c.0, enc, ptr::null_mut()) }, &format!("opening {}", cfg.name))?;
    Ok(c)
}

fn open_video(out: &mut OutputCtx, v: &VideoSettings, s: &EncoderSetup, global: bool, info: &mut EncoderInfo) -> Result<VideoOut> {
    let (name, codec) = pick_video_encoder(v.codec, &mut info.warnings)?;
    let mut settings = v.clone();
    if codec != v.codec {
        // AMF fallback: AMF-only options don't apply to x264.
        settings.speed = Some("medium".into());
        settings.codec = codec;
    }
    let cfg = VideoCfg { name, codec, settings, width: s.width, height: s.height, rate: s.rate, global };
    let c = open_video_codec(&cfg).with_context(|| format!("for {}", s.preset.name))?;
    let st = unsafe { avformat_new_stream(out.0, ptr::null()) };
    if st.is_null() {
        bail!("adding the video stream");
    }
    let idx = unsafe { (*st).index as usize };
    unsafe {
        check(avcodec_parameters_from_context((*st).codecpar, c.0), "copying video parameters")?;
        (*st).time_base = c.get().time_base;
        (*st).avg_frame_rate = rate_q(s.rate);
        (*st).r_frame_rate = rate_q(s.rate);
        if let Some(tag) = v.tag.as_deref().and_then(ff::fourcc) {
            (*(*st).codecpar).codec_tag = tag;
        }
    }
    let src_fmt = src_pix_fmt(s.src_layout);
    let (sws, frame, gif) = if codec == VideoCodec::Gif {
        (None, Frame::new(), Some(GifPalette::new(s.width, s.height, src_fmt, time_base(s.rate))?))
    } else {
        let dst = av_pix_fmt(v.pix_fmt);
        let mut sws = Sws::new(s.width, s.height, src_fmt, s.width, s.height, dst, sws_flags())?;
        let full = v.color.range == Range::Full;
        if src_fmt == AVPixelFormat::AV_PIX_FMT_NV12 {
            // Already YUV in the output's matrix and range (the GPU converted it): just
            // de-interleave the chroma, no matrix or range change.
            sws.colorspace(sws_cs(v.color.matrix), full, sws_cs(v.color.matrix), full);
        } else if v.pix_fmt.is_yuv() {
            sws.colorspace(SWS_CS_DEFAULT as c_int, true, sws_cs(v.color.matrix), full);
        }
        let frame = Frame::video(dst, s.width, s.height)?;
        // Some encoders (prores_ks) write the frame's color tags into the bitstream, not the
        // context's, so every frame carries them. make_writable keeps frame properties.
        unsafe {
            let f = &mut *frame.0;
            let e = c.get();
            f.colorspace = e.colorspace;
            f.color_range = e.color_range;
            f.color_primaries = e.color_primaries;
            f.color_trc = e.color_trc;
        }
        (Some(sws), frame, None)
    };
    info.video = Some(name.to_string());
    Ok(VideoOut {
        tb: c.get().time_base,
        enc: c,
        stream: idx,
        sws,
        frame,
        gif,
        src_fmt,
        width: s.width,
        height: s.height,
        next_pts: 0,
        cfg,
        used: false,
        restamp: None,
    })
}

fn open_audio(out: &mut OutputCtx, a: &AudioSettings, s: &EncoderSetup, input: (u32, u16), global: bool, info: &mut EncoderInfo) -> Result<AudioOut> {
    let name = a.codec.encoder();
    let enc = ff::find_encoder(name).ok_or_else(|| anyhow!("no {name} encoder in this FFmpeg build"))?;
    let out_rate = a.output_rate(s.seq_audio.0);
    let out_ch = a.channels.unwrap_or(s.seq_audio.1).max(1);
    let fmt = audio_fmt(a.codec);
    let layout = ff::layout_for(out_ch);
    let c = CodecCtx::new(enc)?;
    {
        let ctx = c.get_mut();
        ctx.sample_fmt = fmt;
        ctx.sample_rate = out_rate as c_int;
        unsafe { check(av_channel_layout_copy(&mut ctx.ch_layout, &layout), "audio layout")? };
        ctx.time_base = ff::q(1, out_rate as i32);
        if let Some(k) = a.bitrate_kbps {
            ctx.bit_rate = k as i64 * 1000;
        }
        if matches!(a.codec, AudioCodec::Pcm24 | AudioCodec::Flac) {
            ctx.bits_per_raw_sample = 24;
        }
        if global {
            ctx.flags |= AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
        }
    }
    check(unsafe { avcodec_open2(c.0, enc, ptr::null_mut()) }, &format!("opening {name}"))?;
    let st = unsafe { avformat_new_stream(out.0, ptr::null()) };
    if st.is_null() {
        bail!("adding the audio stream");
    }
    let idx = unsafe { (*st).index as usize };
    unsafe {
        check(avcodec_parameters_from_context((*st).codecpar, c.0), "copying audio parameters")?;
        (*st).time_base = c.get().time_base;
    }
    let (in_rate, in_ch) = input;
    let in_layout = ff::layout_for(in_ch);
    let swr = Swr::new(&in_layout, AVSampleFormat::AV_SAMPLE_FMT_FLT, in_rate, &layout, fmt, out_rate)?;
    let caps = unsafe { (*enc).capabilities as u32 };
    let variable = caps & AV_CODEC_CAP_VARIABLE_FRAME_SIZE != 0 || c.get().frame_size <= 0;
    let frame_size = if variable { 4096 } else { c.get().frame_size as usize };
    let small_last = variable || caps & AV_CODEC_CAP_SMALL_LAST_FRAME != 0;
    // Room for one video frame's worth of audio at any sane rate; grown if a caller pushes more.
    let conv_cap = 16384;
    let conv = Frame::audio(fmt, &layout, out_rate, conv_cap)?;
    let frame = Frame::audio(fmt, &layout, out_rate, frame_size)?;
    let fifo = AudioFifo::new(fmt, out_ch, frame_size * 4 + conv_cap)?;
    info.audio = Some(name.to_string());
    Ok(AudioOut {
        tb: c.get().time_base,
        enc: c,
        stream: idx,
        swr,
        fifo,
        conv,
        conv_cap,
        frame,
        frame_size,
        small_last,
        in_channels: in_ch,
        written: 0,
        target: s.audio_samples,
        out_rate,
    })
}

impl AudioOut {
    /// Resample `samples` (None = flush the resampler) into the FIFO.
    fn convert(&mut self, samples: Option<&[f32]>, n: usize) -> Result<()> {
        let need = unsafe { swr_get_out_samples(self.swr.0, n as c_int) }.max(0) as usize + 64;
        if need > self.conv_cap {
            let layout = unsafe { (*self.conv.0).ch_layout };
            self.conv = Frame::audio(unsafe { std::mem::transmute::<c_int, AVSampleFormat>((*self.conv.0).format) }, &layout, self.out_rate, need)?;
            self.conv_cap = need;
        }
        let got = unsafe {
            let inp: [*const u8; 1] = [samples.map(|s| s.as_ptr() as *const u8).unwrap_or(ptr::null())];
            let in_ptr = if samples.is_some() { inp.as_ptr() } else { ptr::null() };
            check(
                swr_convert(self.swr.0, (*self.conv.0).extended_data, self.conv_cap as c_int, in_ptr as _, n as c_int),
                "resampling audio",
            )?
        };
        if got > 0 {
            let w = unsafe { av_audio_fifo_write(self.fifo.0, (*self.conv.0).extended_data as *const *mut std::ffi::c_void, got) };
            check(w, "queueing audio")?;
        }
        Ok(())
    }

    /// Encode full frames from the FIFO. With `last`, also the remainder, padded with silence or
    /// trimmed so the file gets exactly `target` samples.
    fn drain(&mut self, out: &OutputCtx, pkt: &mut Packet, count: &mut u64, last: bool) -> Result<()> {
        loop {
            let remaining = self.target.saturating_sub(self.written) as usize;
            if remaining == 0 {
                // Past the target: whatever the resampler still holds is surplus.
                unsafe { av_audio_fifo_reset(self.fifo.0) };
                return Ok(());
            }
            let avail = self.fifo.len();
            let n = if avail >= self.frame_size && remaining >= self.frame_size {
                self.frame_size
            } else if !last {
                return Ok(());
            } else {
                remaining.min(self.frame_size)
            };
            self.frame.make_writable()?;
            let f = self.frame.0;
            unsafe {
                let take = n.min(avail);
                if take > 0 {
                    check(av_audio_fifo_read(self.fifo.0, (*f).extended_data as *const *mut std::ffi::c_void, take as c_int), "reading queued audio")?;
                }
                let mut send_n = n;
                if take < n || (n < self.frame_size && !self.small_last) {
                    let total = if self.small_last { n } else { self.frame_size };
                    av_samples_set_silence(
                        (*f).extended_data,
                        take as c_int,
                        (total - take) as c_int,
                        (*f).ch_layout.nb_channels,
                        std::mem::transmute::<c_int, AVSampleFormat>((*f).format),
                    );
                    send_n = total;
                }
                (*f).nb_samples = send_n as c_int;
                (*f).pts = self.written as i64;
            }
            send_frame(out, &self.enc, self.stream, self.tb, f, pkt, count, None)?;
            self.written += n as u64;
        }
    }
}
