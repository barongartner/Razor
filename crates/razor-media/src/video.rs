//! `VideoDecoder`: frame-accurate seeking, sequential decoding and fast keyframe seeks for
//! scrubbing, with optional D3D11VA hardware decoding and FFmpeg frame threading.

use crate::frame::{ColorInfo, FrameData, FramePool, PixelLayout, Scaler, VideoFrame, conversion_target, native_layout, pix_fmt};
use crate::hw::{DeviceKey, HwDecode, HwDevice, auto_device, codec_supports_d3d11, d3d11_device, get_format_d3d11};
use crate::input::{Input, stream_rotation};
use crate::probe::{is_still_path, stream_rate};
use crate::util::{AVERROR_EOF, EAGAIN, av_err, check, time_to_ts, ts_to_time};
use anyhow::{Result, anyhow};
use ffmpeg_next::ffi;
use razor_core::{Rate, Time};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct DecoderOptions {
    pub hw: HwDecode,
    /// Software decoding threads. 0 picks `default_threads()`.
    pub threads: usize,
    /// Marks every frame `from_proxy` (set when opening a proxy file).
    pub proxy: bool,
    /// Exact seeks skip decoding non-reference frames that show well before the target.
    pub skip_nonref: bool,
}

impl Default for DecoderOptions {
    fn default() -> Self {
        DecoderOptions { hw: HwDecode::Auto, threads: 0, proxy: false, skip_nonref: true }
    }
}

/// Threads per software decoder when not set: all logical cores, capped at 8. Frame threading
/// scales almost linearly on the i7-4790; several decoders at once share the cores anyway.
pub fn default_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8)
}

/// What a decoder found when it opened a stream.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamInfo {
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    pub rotation: i32,
    pub codec: String,
    pub still: bool,
    /// Length from the container (`Time::MAX` for stills).
    pub duration: Time,
}

/// Counters for benchmarks and tests.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct DecodeStats {
    pub frames_decoded: u64,
    pub seeks: u64,
    pub hw_frames: u64,
    /// Times hardware decoding failed and the decoder reopened in software.
    pub hw_fallbacks: u64,
}

#[derive(Clone)]
struct Decoded {
    frame: VideoFrame,
    ts: i64,
    dur: i64,
}

pub struct VideoDecoder {
    path: PathBuf,
    input: Input,
    stream: usize,
    tb: ffi::AVRational,
    origin_ts: i64,
    ctx: *mut ffi::AVCodecContext,
    pkt: *mut ffi::AVPacket,
    held_packet: bool,
    scratch: *mut ffi::AVFrame,
    info: StreamInfo,
    opts: DecoderOptions,
    hw_device: Option<Arc<HwDevice>>,
    hw_active: bool,
    download_pool: Option<FramePool>,
    convert: Option<(Scaler, FramePool)>,
    nominal_dur: i64,
    next_guess: Option<i64>,
    eof_sent: bool,
    drained: bool,
    last: Option<Decoded>,
    pending: Option<Decoded>,
    /// Set after a fast seek: the decoder sits after a lone keyframe, so continuing needs a
    /// real seek back to this timestamp first.
    resume_after: Option<i64>,
    still_frame: Option<VideoFrame>,
    has_index: bool,
    /// While seeking: packets with pts below this skip their non-reference frames (nothing
    /// depends on them and they show before the target), so a seek decodes far fewer frames.
    skip_before: Option<i64>,
    /// Highest pts whose frame may have been skipped in the current seek.
    skipped_max: Option<i64>,
    /// Keyframe presentation time minus its index timestamp (see `keyframe_before`).
    index_lead: i64,
    /// Why hardware decoding was dropped, if it was.
    hw_error: Option<String>,
    stats: DecodeStats,
}

// The raw FFmpeg pointers are owned by this struct and only touched through &mut self.
unsafe impl Send for VideoDecoder {}

impl VideoDecoder {
    pub fn open(path: &Path, opts: &DecoderOptions) -> Result<VideoDecoder> {
        let input = Input::open(path)?;
        let stream = input.best_video().ok_or_else(|| anyhow!("no video stream in {}", path.display()))?;
        let tb = input.time_base(stream);
        let origin_ts = input.origin_ts(stream);
        let par = input.par(stream);
        let rate = stream_rate(&input, stream);
        let still = is_still_path(path) || input.format_names().split(',').any(|n| n.ends_with("_pipe") || n == "image2");
        let info = StreamInfo {
            width: par.width.max(0) as u32,
            height: par.height.max(0) as u32,
            rate,
            rotation: stream_rotation(par),
            codec: crate::probe::codec_name(par.codec_id),
            still,
            duration: if still { Time::MAX } else { input.duration().unwrap_or(Time::MAX) },
        };
        let nominal_dur = time_to_ts(rate.frame_duration(), tb).max(1);
        let has_index = input.has_index(stream);
        let mut d = VideoDecoder {
            path: path.to_path_buf(),
            input,
            stream,
            tb,
            origin_ts,
            ctx: std::ptr::null_mut(),
            pkt: unsafe { ffi::av_packet_alloc() },
            held_packet: false,
            scratch: unsafe { ffi::av_frame_alloc() },
            info,
            opts: opts.clone(),
            hw_device: None,
            hw_active: false,
            download_pool: None,
            convert: None,
            nominal_dur,
            next_guess: None,
            eof_sent: false,
            drained: false,
            last: None,
            pending: None,
            resume_after: None,
            still_frame: None,
            has_index,
            skip_before: None,
            skipped_max: None,
            index_lead: 0,
            hw_error: None,
            stats: DecodeStats::default(),
        };
        // Only our stream gets demuxed.
        for i in 0..d.input.nb_streams() {
            if i != stream {
                unsafe { (*d.input.stream(i)).discard = ffi::AVDiscard::AVDISCARD_ALL };
            }
        }
        if d.pkt.is_null() || d.scratch.is_null() {
            return Err(anyhow!("out of memory"));
        }
        d.open_codec(true)?;
        d.learn_lead_at_open();
        Ok(d)
    }

    /// Read the first keyframe packet to learn the index lead, then rewind. Without this the
    /// first seek into a B-frame MP4 would land one keyframe late and have to step back.
    fn learn_lead_at_open(&mut self) {
        if !self.has_index || self.info.still {
            return;
        }
        unsafe {
            for _ in 0..64 {
                if ffi::av_read_frame(self.input.ctx, self.pkt) < 0 {
                    break;
                }
                let p = &*self.pkt;
                let ours = p.stream_index as usize == self.stream;
                let (key, pts) = (p.flags & ffi::AV_PKT_FLAG_KEY != 0, p.pts);
                ffi::av_packet_unref(self.pkt);
                if !ours {
                    continue;
                }
                if key && pts != ffi::AV_NOPTS_VALUE {
                    self.learn_index_lead(pts);
                }
                break;
            }
            let _ = ffi::avformat_seek_file(self.input.ctx, self.stream as i32, i64::MIN, i64::MIN, i64::MAX, 0);
        }
        self.reset_after_seek();
    }

    /// The hardware device this stream should try, if any.
    fn hw_device_for(&self, codec_id: ffi::AVCodecID) -> Option<Arc<HwDevice>> {
        if self.info.still {
            return None;
        }
        match self.opts.hw {
            HwDecode::Off => None,
            HwDecode::Auto => (codec_id == ffi::AVCodecID::AV_CODEC_ID_H264).then(auto_device).flatten(),
            HwDecode::D3d11va { adapter } => d3d11_device(DeviceKey::Adapter(adapter)),
            HwDecode::D3d11vaVendor { vendor_id } => d3d11_device(DeviceKey::Vendor(vendor_id)),
        }
    }

    fn open_codec(&mut self, allow_hw: bool) -> Result<()> {
        unsafe {
            if !self.ctx.is_null() {
                ffi::avcodec_free_context(&mut self.ctx);
            }
            let par = self.input.par(self.stream) as *const ffi::AVCodecParameters;
            let codec = ffi::avcodec_find_decoder((*par).codec_id);
            if codec.is_null() {
                return Err(anyhow!("no decoder for {}", self.info.codec));
            }
            let ctx = ffi::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(anyhow!("avcodec_alloc_context3 failed"));
            }
            self.ctx = ctx;
            check(ffi::avcodec_parameters_to_context(ctx, par), "codec parameters")?;
            (*ctx).pkt_timebase = self.tb;
            self.hw_device = None;
            if allow_hw && codec_supports_d3d11(codec) && let Some(dev) = self.hw_device_for((*par).codec_id) {
                (*ctx).hw_device_ctx = ffi::av_buffer_ref(dev.buf);
                (*ctx).get_format = Some(get_format_d3d11);
                self.hw_device = Some(dev);
            }
            if self.hw_device.is_some() {
                (*ctx).thread_count = 1;
            } else {
                let n = if self.opts.threads == 0 { default_threads() } else { self.opts.threads };
                (*ctx).thread_count = n as i32;
                (*ctx).thread_type = (ffi::FF_THREAD_FRAME | ffi::FF_THREAD_SLICE) as i32;
            }
            check(ffi::avcodec_open2(ctx, codec, std::ptr::null_mut()), "open decoder")?;
        }
        self.hw_active = false;
        self.eof_sent = false;
        self.drained = false;
        self.held_packet = false;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }
    pub fn stats(&self) -> DecodeStats {
        self.stats
    }
    /// True once a frame actually came off the hardware decoder.
    pub fn hw_active(&self) -> bool {
        self.hw_active
    }
    /// Hardware decoding was set up (it may still fall back on the first frame).
    pub fn hw_requested(&self) -> bool {
        self.hw_device.is_some()
    }
    /// The error that made this decoder drop hardware decoding, if one did.
    pub fn hw_error(&self) -> Option<&str> {
        self.hw_error.as_deref()
    }
    /// pts of the last frame handed out, if the decoder knows where it is.
    pub fn position(&self) -> Option<Time> {
        self.last.as_ref().map(|d| d.frame.pts)
    }

    /// Source time of the keyframe at or before `t`, from the container index. Exact once the
    /// decoder has seen a keyframe (MP4/MOV index decode times, which run ahead of the
    /// presentation time when there are B-frames; the decoder learns the gap).
    pub fn keyframe_before(&self, t: Time) -> Option<Time> {
        let ts = self.origin_ts + time_to_ts(t.max(Time::ZERO), self.tb);
        self.keyframe_ts_before(ts).map(|k| ts_to_time(k - self.origin_ts, self.tb))
    }

    /// Presentation timestamp of the index keyframe at or before `ts`.
    fn keyframe_ts_before(&self, ts: i64) -> Option<i64> {
        self.input.index_keyframe_before(self.stream, ts - self.index_lead).map(|k| k + self.index_lead)
    }

    /// Learn how far index timestamps run ahead of presentation for keyframes.
    fn learn_index_lead(&mut self, key_ts: i64) {
        if !self.has_index {
            return;
        }
        if let Some(e) = self.input.index_keyframe_before(self.stream, key_ts) {
            let lead = key_ts - e;
            if lead > self.index_lead && lead < time_to_ts(Time::from_secs(1.0), self.tb) {
                self.index_lead = lead;
            }
        }
    }

    /// Fix a frame's duration once the next frame's pts is known. Containers store decode-order
    /// durations, which are wrong for reordered frames in variable-rate video.
    fn settle(&self, d: &mut Decoded, next: &Decoded) {
        if next.ts > d.ts {
            d.dur = next.ts - d.ts;
            d.frame.duration = ts_to_time(next.ts - self.origin_ts, self.tb) - d.frame.pts;
        }
    }

    // ---- packet and frame plumbing ----

    fn reset_after_seek(&mut self) {
        unsafe { ffi::avcodec_flush_buffers(self.ctx) };
        if self.held_packet {
            unsafe { ffi::av_packet_unref(self.pkt) };
            self.held_packet = false;
        }
        self.eof_sent = false;
        self.drained = false;
        self.last = None;
        self.pending = None;
        self.next_guess = None;
        self.resume_after = None;
    }

    fn seek_ts(&mut self, ts: i64, max_ts: i64) -> Result<()> {
        self.stats.seeks += 1;
        self.input.seek_keyframe(self.stream, ts, max_ts)?;
        self.reset_after_seek();
        Ok(())
    }

    /// Send one packet of our stream (or end of stream) to the decoder.
    fn feed(&mut self) -> Result<()> {
        unsafe {
            if self.held_packet {
                self.apply_skip();
                let s = ffi::avcodec_send_packet(self.ctx, self.pkt);
                if s == EAGAIN {
                    return Ok(());
                }
                self.held_packet = false;
                ffi::av_packet_unref(self.pkt);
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
                self.apply_skip();
                let s = ffi::avcodec_send_packet(self.ctx, self.pkt);
                if s == EAGAIN {
                    self.held_packet = true;
                    return Ok(());
                }
                ffi::av_packet_unref(self.pkt);
                // A corrupt packet is skipped; the decoder conceals it.
                if s < 0 && s != crate::util::AVERROR_INVALIDDATA && s != AVERROR_EOF {
                    return Err(anyhow!("send packet: {}", av_err(s)));
                }
                return Ok(());
            }
        }
    }

    /// Set the decoder's frame skipping for the packet about to be sent.
    unsafe fn apply_skip(&mut self) {
        unsafe {
            let pts = (*self.pkt).pts;
            let skip = self.skip_before.is_some_and(|th| pts != ffi::AV_NOPTS_VALUE && pts < th);
            (*self.ctx).skip_frame = if skip { ffi::AVDiscard::AVDISCARD_NONREF } else { ffi::AVDiscard::AVDISCARD_DEFAULT };
            if skip {
                self.skipped_max = Some(self.skipped_max.map_or(pts, |m| m.max(pts)));
            }
        }
    }

    /// Next frame in presentation order, or None at the end of the stream.
    fn decode_next(&mut self) -> Result<Option<Decoded>> {
        loop {
            if self.drained {
                return Ok(None);
            }
            let r = unsafe { ffi::avcodec_receive_frame(self.ctx, self.scratch) };
            if r >= 0 {
                self.stats.frames_decoded += 1;
                return self.take_frame().map(Some);
            }
            if r == AVERROR_EOF {
                self.drained = true;
                return Ok(None);
            }
            if r != EAGAIN {
                return Err(anyhow!("decode: {}", av_err(r)));
            }
            if self.eof_sent {
                self.drained = true;
                return Ok(None);
            }
            self.feed()?;
        }
    }

    fn take_frame(&mut self) -> Result<Decoded> {
        unsafe {
            let s = self.scratch;
            let mut ts = (*s).best_effort_timestamp;
            if ts == ffi::AV_NOPTS_VALUE {
                ts = (*s).pts;
            }
            if ts == ffi::AV_NOPTS_VALUE {
                ts = self.next_guess.unwrap_or(self.origin_ts);
            }
            let dur = if (*s).duration > 0 { (*s).duration } else { self.nominal_dur };
            self.next_guess = Some(ts + dur);
            let keyframe = (*s).flags & ffi::AV_FRAME_FLAG_KEY != 0;
            let mut out = ffi::av_frame_alloc();
            if out.is_null() {
                return Err(anyhow!("av_frame_alloc failed"));
            }
            ffi::av_frame_move_ref(out, s);
            if (*out).format == ffi::AVPixelFormat::AV_PIX_FMT_D3D11 as i32 {
                let sw = self.download(out);
                ffi::av_frame_free(&mut out);
                out = sw?;
                self.hw_active = true;
                self.stats.hw_frames += 1;
            }
            let fmt = (*out).format;
            let jpeg_src = matches!(
                pix_fmt(fmt),
                ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P | ffi::AVPixelFormat::AV_PIX_FMT_YUVJ422P | ffi::AVPixelFormat::AV_PIX_FMT_YUVJ444P
            );
            let (data, layout, depth) = match native_layout(fmt) {
                Some((l, d, _)) => (FrameData::from_raw(out), l, d),
                None => {
                    let target = conversion_target(fmt);
                    let conv = self.convert_frame(out, target);
                    ffi::av_frame_free(&mut out);
                    let conv = conv?;
                    let depth = if matches!(target, PixelLayout::Yuv420p16 | PixelLayout::Yuv422p16 | PixelLayout::Yuv444p16 | PixelLayout::Gray16) { 16 } else { 8 };
                    (FrameData::from_raw(conv), target, depth)
                }
            };
            let r = &*data.as_ptr();
            let color = ColorInfo::from_av(r.colorspace, r.color_primaries, r.color_trc, r.color_range, layout, r.height as u32, jpeg_src);
            let pts = ts_to_time(ts - self.origin_ts, self.tb);
            let end = ts_to_time(ts + dur - self.origin_ts, self.tb);
            let frame = VideoFrame {
                pts,
                duration: end - pts,
                index: pts.frame_round(self.info.rate),
                rate: self.info.rate,
                width: r.width as u32,
                height: r.height as u32,
                layout,
                bit_depth: depth,
                color,
                rotation: self.info.rotation,
                keyframe,
                from_proxy: self.opts.proxy,
                data: Arc::new(data),
            };
            if keyframe {
                self.learn_index_lead(ts);
            }
            Ok(Decoded { frame, ts, dur })
        }
    }

    /// Copy a D3D11 surface into a pooled NV12/P010 frame.
    unsafe fn download(&mut self, hw: *mut ffi::AVFrame) -> Result<*mut ffi::AVFrame> {
        unsafe {
            let fctx = (*(*hw).hw_frames_ctx).data as *const ffi::AVHWFramesContext;
            let sw_fmt = (*fctx).sw_format;
            let (w, h) = ((*hw).width, (*hw).height);
            if !self.download_pool.as_ref().map(|p| p.matches(sw_fmt, w, h)).unwrap_or(false) {
                self.download_pool = Some(FramePool::new(sw_fmt, w, h)?);
            }
            let dst = self.download_pool.as_ref().unwrap().get()?;
            let r = ffi::av_hwframe_transfer_data(dst, hw, 0);
            if r < 0 {
                let mut d = dst;
                ffi::av_frame_free(&mut d);
                return Err(anyhow!("hardware frame download: {}", av_err(r)));
            }
            ffi::av_frame_copy_props(dst, hw);
            Ok(dst)
        }
    }

    /// swscale an unsupported pixel format into `target` (pooled).
    unsafe fn convert_frame(&mut self, src: *mut ffi::AVFrame, target: PixelLayout) -> Result<*mut ffi::AVFrame> {
        unsafe {
            let fmt = target.av_format();
            let (w, h) = ((*src).width, (*src).height);
            let ok = self.convert.as_ref().map(|(_, p)| p.matches(fmt, w, h)).unwrap_or(false);
            if !ok {
                self.convert = Some((Scaler::default(), FramePool::new(fmt, w, h)?));
            }
            let (scaler, pool) = self.convert.as_mut().unwrap();
            let dst = pool.get()?;
            let jpeg = matches!(pix_fmt((*src).format), ffi::AVPixelFormat::AV_PIX_FMT_YUVJ411P | ffi::AVPixelFormat::AV_PIX_FMT_YUVJ440P);
            let color = ColorInfo::from_av((*src).colorspace, (*src).color_primaries, (*src).color_trc, (*src).color_range, PixelLayout::Yuv420p, h as u32, jpeg);
            if let Err(e) = scaler.run(src, dst, color, crate::frame::SWS_POINT) {
                let mut d = dst;
                ffi::av_frame_free(&mut d);
                return Err(e);
            }
            ffi::av_frame_copy_props(dst, src);
            if !target.is_yuv() {
                (*dst).color_range = ffi::AVColorRange::AVCOL_RANGE_JPEG;
            } else if color.full_range {
                (*dst).color_range = ffi::AVColorRange::AVCOL_RANGE_JPEG;
            }
            Ok(dst)
        }
    }

    /// Software from here on, after a hardware failure.
    fn fall_back_to_software(&mut self) -> Result<()> {
        self.open_codec(false)?;
        self.last = None;
        self.pending = None;
        self.resume_after = None;
        Ok(())
    }

    /// Run a decode step; if it fails on the hardware path, reopen in software and retry once.
    fn with_fallback<T>(&mut self, mut f: impl FnMut(&mut Self) -> Result<T>) -> Result<T> {
        match f(self) {
            Ok(v) => Ok(v),
            Err(e) if self.hw_device.is_some() => {
                self.stats.hw_fallbacks += 1;
                self.hw_error = Some(format!("{e:#}"));
                self.fall_back_to_software().map_err(|e2| anyhow!("{e}; software fallback failed: {e2}"))?;
                f(self)
            }
            Err(e) => Err(e),
        }
    }

    // ---- public decoding ----

    fn still(&mut self) -> Result<VideoFrame> {
        if let Some(f) = &self.still_frame {
            return Ok(f.clone());
        }
        self.seek_ts(i64::MIN / 2, i64::MAX / 2).ok();
        let mut d = self.decode_next()?;
        if d.is_none() {
            // Demuxers without seeking: reopen and read from the top.
            *self = VideoDecoder::open(&self.path.clone(), &self.opts.clone())?;
            d = self.decode_next()?;
        }
        let mut f = d.ok_or_else(|| anyhow!("no picture in {}", self.path.display()))?.frame;
        f.pts = Time::ZERO;
        f.duration = Time::MAX;
        f.index = 0;
        self.still_frame = Some(f.clone());
        Ok(f)
    }

    fn target_ts(&self, t: Time) -> i64 {
        self.origin_ts + time_to_ts(t.max(Time::ZERO), self.tb)
    }

    /// The decoded frame on hand that covers `target`, if any.
    fn covering(&self, target: i64) -> Option<VideoFrame> {
        let l = self.last.as_ref()?;
        if l.ts > target {
            return None;
        }
        let covers = match &self.pending {
            Some(p) => target < p.ts,
            None => self.drained || target < l.ts + l.dur,
        };
        covers.then(|| l.frame.clone())
    }

    /// True when decoding forward from `pos` to `target` is cheaper than seeking.
    fn forward_is_cheaper(&self, pos: i64, target: i64) -> bool {
        if self.has_index {
            match self.keyframe_ts_before(target) {
                Some(kf) => kf <= pos,
                None => true,
            }
        } else {
            let two_secs = time_to_ts(Time::from_secs(2.0), self.tb);
            target - pos <= two_secs
        }
    }

    /// The frame showing at source time `t`: the frame with the greatest pts <= `t` (the first
    /// frame for times before it, the last frame for times after the end).
    pub fn seek_to(&mut self, t: Time) -> Result<VideoFrame> {
        self.seek_to_cancellable(t, &|| false)?.ok_or_else(|| anyhow!("cancelled"))
    }

    /// `seek_to` that checks `cancel` between frames and returns None if it fires.
    pub fn seek_to_cancellable(&mut self, t: Time, cancel: &dyn Fn() -> bool) -> Result<Option<VideoFrame>> {
        if self.info.still {
            return self.still().map(Some);
        }
        let target = self.target_ts(t);
        if let Some(f) = self.covering(target) {
            return Ok(Some(f));
        }
        self.with_fallback(|d| d.seek_exact(target, cancel))
    }

    fn seek_exact(&mut self, target: i64, cancel: &dyn Fn() -> bool) -> Result<Option<VideoFrame>> {
        // Frames more than three frame durations before the target can't be the answer in
        // constant-rate video; variable-rate gaps are caught below and redone without skipping.
        self.skip_before = self.opts.skip_nonref.then(|| target - 3 * self.nominal_dur);
        self.skipped_max = None;
        let r = self.seek_pass(target, cancel, false);
        self.skip_before = None;
        let Some(best) = r? else { return Ok(None) };
        if self.skipped_max.is_some_and(|m| m > best.ts && m <= target) {
            self.last = Some(best);
            let r = self.seek_pass(target, cancel, true)?;
            return Ok(r.map(|b| self.finish(b)));
        }
        Ok(Some(self.finish(best)))
    }

    fn finish(&mut self, best: Decoded) -> VideoFrame {
        let f = best.frame.clone();
        self.last = Some(best);
        f
    }

    /// Decode up to `target`. Returns the frame showing there (None if cancelled).
    fn seek_pass(&mut self, target: i64, cancel: &dyn Fn() -> bool, force_seek: bool) -> Result<Option<Decoded>> {
        let pos = if self.resume_after.is_some() || force_seek { None } else { self.pending.as_ref().or(self.last.as_ref()).map(|d| d.ts) };
        let forward = pos.is_some_and(|p| p <= target && self.forward_is_cheaper(p, target));
        let mut best: Option<Decoded> = None;
        if forward {
            if let Some(l) = self.last.take() && l.ts <= target {
                best = Some(l);
            }
        } else {
            // Container seeks compare against index timestamps, which run `index_lead` ahead of
            // a keyframe's presentation time in B-frame MOV/MP4. Without the shift a target up to
            // `index_lead` before a keyframe lands on that (later) keyframe.
            self.seek_ts(target - self.index_lead, target - self.index_lead)?;
        }
        let mut retries = 0;
        let mut landed: Option<i64> = None;
        loop {
            if cancel() {
                self.last = best;
                return Ok(None);
            }
            let d = match self.pending.take() {
                Some(p) => p,
                None => match self.decode_next()? {
                    Some(d) => d,
                    None => break,
                },
            };
            if d.ts <= target {
                best = Some(d);
                continue;
            }
            if best.is_none() {
                // The seek landed after the target (index timestamps are decode times, or the
                // keyframe's leading frames were dropped). Step back one keyframe and retry,
                // unless that doesn't move us: then the target is before the first frame.
                let moved = landed.is_none_or(|l| d.ts < l);
                if retries < 6 && moved {
                    retries += 1;
                    landed = Some(d.ts);
                    let kf = self.keyframe_ts_before(d.ts).unwrap_or(d.ts);
                    // Below that keyframe's index timestamp, or the seek finds it again.
                    let max = kf.min(d.ts) - self.index_lead - 1;
                    if self.seek_ts(target.min(max), max).is_ok() {
                        continue;
                    }
                }
                best = Some(d);
                break;
            }
            if let Some(b) = best.as_mut() {
                self.settle(b, &d);
            }
            self.pending = Some(d);
            break;
        }
        best.map(Some).ok_or_else(|| anyhow!("no frames in {}", self.path.display()))
    }

    /// Hand out `cur`, decoding one frame ahead so its duration is exact.
    fn emit(&mut self, mut cur: Decoded) -> Result<VideoFrame> {
        if self.pending.is_none() {
            self.pending = self.decode_next()?;
        }
        if let Some(next) = self.pending.take() {
            self.settle(&mut cur, &next);
            self.pending = Some(next);
        }
        Ok(self.finish(cur))
    }

    /// Next frame after the last one handed out, or None at the end.
    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        if self.info.still {
            return Ok(if self.last.is_none() {
                let f = self.still()?;
                self.last = Some(Decoded { frame: f.clone(), ts: 0, dur: 0 });
                Some(f)
            } else {
                None
            });
        }
        self.with_fallback(|d| d.next_inner())
    }

    fn next_inner(&mut self) -> Result<Option<VideoFrame>> {
        if let Some(after) = self.resume_after {
            self.seek_ts(after, after)?;
            loop {
                match self.decode_next()? {
                    Some(d) if d.ts <= after => continue,
                    Some(d) => return self.emit(d).map(Some),
                    None => return Ok(None),
                }
            }
        }
        let d = match self.pending.take() {
            Some(p) => p,
            None => match self.decode_next()? {
                Some(d) => d,
                None => return Ok(None),
            },
        };
        self.emit(d).map(Some)
    }

    /// Fast, inexact seek for scrubbing: the keyframe at or before `t` (or the frame already
    /// decoded nearest below `t` when that is closer). Decodes one frame.
    pub fn seek_fast(&mut self, t: Time) -> Result<VideoFrame> {
        if self.info.still {
            return self.still();
        }
        let target = self.target_ts(t);
        if let Some(f) = self.covering(target) {
            return Ok(f);
        }
        if self.resume_after.is_none()
            && let Some(l) = &self.last
            && l.ts <= target
            && self.keyframe_ts_before(target).is_some_and(|kf| kf <= l.ts)
        {
            return Ok(l.frame.clone());
        }
        self.with_fallback(|d| d.keyframe_at(target))
    }

    fn keyframe_at(&mut self, target: i64) -> Result<VideoFrame> {
        // In index time (see `seek_pass`), so the keyframe is at or before the target.
        self.seek_ts(target - self.index_lead, target - self.index_lead)?;
        // Send packets until the first frame comes out. Draining after the first packet gets
        // the keyframe out at once, even with frame threading.
        let mut sent = 0;
        let got = loop {
            let r = unsafe { ffi::avcodec_receive_frame(self.ctx, self.scratch) };
            if r >= 0 {
                self.stats.frames_decoded += 1;
                break Some(self.take_frame()?);
            }
            if r != EAGAIN || self.eof_sent {
                break None;
            }
            if sent >= 1 {
                unsafe { ffi::avcodec_send_packet(self.ctx, std::ptr::null()) };
                self.eof_sent = true;
                continue;
            }
            self.feed()?;
            if !self.held_packet {
                sent += 1;
            }
        };
        let Some(d) = got else {
            // Nothing came out of one packet (field pictures, a broken keyframe): do it properly.
            self.reset_after_seek();
            return self.seek_exact(target, &|| false)?.ok_or_else(|| anyhow!("no frame"));
        };
        unsafe { ffi::avcodec_flush_buffers(self.ctx) };
        self.eof_sent = false;
        self.drained = false;
        self.pending = None;
        let f = d.frame.clone();
        self.resume_after = Some(d.ts);
        self.last = Some(d);
        Ok(f)
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        unsafe {
            ffi::avcodec_free_context(&mut self.ctx);
            ffi::av_packet_free(&mut self.pkt);
            ffi::av_frame_free(&mut self.scratch);
        }
    }
}
