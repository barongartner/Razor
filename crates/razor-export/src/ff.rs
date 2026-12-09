//! Thin owned wrappers over the FFmpeg C structs export uses. ffmpeg-next's safe types don't
//! expose everything an encoder pipeline needs (frame reuse, codec tags, extradata, audio FIFOs),
//! so export holds raw pointers through these and frees them on drop.

#![allow(clippy::missing_safety_doc)]

use anyhow::{Result, anyhow, bail};
use ffmpeg_next::ffi::*;
use std::ffi::{CStr, CString};
use std::os::raw::c_int;
use std::ptr;

pub use ffmpeg_next::util::error::EAGAIN;

/// Initialise FFmpeg once and keep its log quiet (errors only).
pub fn init() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = ffmpeg_next::init();
        unsafe { av_log_set_level(AV_LOG_ERROR as c_int) };
    });
}

pub fn err_string(code: c_int) -> String {
    let mut buf = [0 as std::os::raw::c_char; 256];
    unsafe {
        av_strerror(code, buf.as_mut_ptr(), buf.len());
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

pub fn check(ret: c_int, what: &str) -> Result<c_int> {
    if ret < 0 { Err(anyhow!("{what}: {} ({ret})", err_string(ret))) } else { Ok(ret) }
}

pub fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).expect("no nul")
}

pub fn q(num: i32, den: i32) -> AVRational {
    AVRational { num, den }
}

pub fn rescale(v: i64, from: AVRational, to: AVRational) -> i64 {
    unsafe { av_rescale_q(v, from, to) }
}

pub struct Frame(pub *mut AVFrame);
unsafe impl Send for Frame {}

impl Frame {
    pub fn new() -> Frame {
        let f = unsafe { av_frame_alloc() };
        assert!(!f.is_null(), "av_frame_alloc");
        Frame(f)
    }
    /// A video frame with its own buffers.
    pub fn video(fmt: AVPixelFormat, w: u32, h: u32) -> Result<Frame> {
        let f = Frame::new();
        unsafe {
            (*f.0).format = fmt as c_int;
            (*f.0).width = w as c_int;
            (*f.0).height = h as c_int;
            check(av_frame_get_buffer(f.0, 0), "allocating a video frame")?;
        }
        Ok(f)
    }
    /// An audio frame with room for `samples`.
    pub fn audio(fmt: AVSampleFormat, layout: &AVChannelLayout, rate: u32, samples: usize) -> Result<Frame> {
        let f = Frame::new();
        unsafe {
            (*f.0).format = fmt as c_int;
            check(av_channel_layout_copy(&mut (*f.0).ch_layout, layout), "copying a channel layout")?;
            (*f.0).sample_rate = rate as c_int;
            (*f.0).nb_samples = samples as c_int;
            check(av_frame_get_buffer(f.0, 0), "allocating an audio frame")?;
        }
        Ok(f)
    }
    /// Make sure no encoder still holds this frame's buffers before writing into it. A no-op
    /// (no allocation) when nobody else holds a reference.
    pub fn make_writable(&mut self) -> Result<()> {
        check(unsafe { av_frame_make_writable(self.0) }, "making a frame writable").map(|_| ())
    }
    pub fn unref(&mut self) {
        unsafe { av_frame_unref(self.0) }
    }
    pub fn as_ref(&self) -> &AVFrame {
        unsafe { &*self.0 }
    }
}

impl Default for Frame {
    fn default() -> Self {
        Frame::new()
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { av_frame_free(&mut self.0) }
    }
}

pub struct Packet(pub *mut AVPacket);
unsafe impl Send for Packet {}

impl Packet {
    pub fn new() -> Packet {
        let p = unsafe { av_packet_alloc() };
        assert!(!p.is_null(), "av_packet_alloc");
        Packet(p)
    }
    pub fn unref(&mut self) {
        unsafe { av_packet_unref(self.0) }
    }
    pub fn data(&self) -> &[u8] {
        unsafe {
            let p = &*self.0;
            if p.data.is_null() || p.size <= 0 { &[] } else { std::slice::from_raw_parts(p.data, p.size as usize) }
        }
    }
    pub fn is_key(&self) -> bool {
        unsafe { (*self.0).flags & AV_PKT_FLAG_KEY as c_int != 0 }
    }
}

impl Default for Packet {
    fn default() -> Self {
        Packet::new()
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        unsafe { av_packet_free(&mut self.0) }
    }
}

pub struct CodecCtx(pub *mut AVCodecContext);
unsafe impl Send for CodecCtx {}

impl CodecCtx {
    pub fn new(codec: *const AVCodec) -> Result<CodecCtx> {
        let c = unsafe { avcodec_alloc_context3(codec) };
        if c.is_null() {
            bail!("avcodec_alloc_context3 failed");
        }
        Ok(CodecCtx(c))
    }
    pub fn get(&self) -> &AVCodecContext {
        unsafe { &*self.0 }
    }
    #[allow(clippy::mut_from_ref)]
    pub fn get_mut(&self) -> &mut AVCodecContext {
        unsafe { &mut *self.0 }
    }
    pub fn extradata(&self) -> &[u8] {
        unsafe {
            let c = &*self.0;
            if c.extradata.is_null() || c.extradata_size <= 0 {
                &[]
            } else {
                std::slice::from_raw_parts(c.extradata, c.extradata_size as usize)
            }
        }
    }
}

impl Drop for CodecCtx {
    fn drop(&mut self) {
        unsafe { avcodec_free_context(&mut self.0) }
    }
}

/// An output file: format context plus its open AVIO.
pub struct OutputCtx(pub *mut AVFormatContext);
unsafe impl Send for OutputCtx {}

impl OutputCtx {
    pub fn open(muxer: &str, path: &std::path::Path) -> Result<OutputCtx> {
        let name = cstr(muxer);
        let file = cstr(&path.to_string_lossy());
        let mut ctx = ptr::null_mut();
        check(
            unsafe { avformat_alloc_output_context2(&mut ctx, ptr::null(), name.as_ptr(), file.as_ptr()) },
            "creating the output",
        )?;
        Ok(OutputCtx(ctx))
    }
    pub fn needs_global_header(&self) -> bool {
        unsafe { (*(*self.0).oformat).flags & AVFMT_GLOBALHEADER as c_int != 0 }
    }
    pub fn open_io(&mut self, path: &std::path::Path) -> Result<()> {
        unsafe {
            if (*(*self.0).oformat).flags & AVFMT_NOFILE as c_int == 0 {
                let file = cstr(&path.to_string_lossy());
                check(avio_open(&mut (*self.0).pb, file.as_ptr(), AVIO_FLAG_WRITE as c_int), &format!("opening {}", path.display()))?;
            }
        }
        Ok(())
    }
    pub fn stream(&self, i: usize) -> &mut AVStream {
        unsafe { &mut **(*self.0).streams.add(i) }
    }
}

impl Drop for OutputCtx {
    fn drop(&mut self) {
        unsafe {
            if !(*self.0).pb.is_null() && (*(*self.0).oformat).flags & AVFMT_NOFILE as c_int == 0 {
                avio_closep(&mut (*self.0).pb);
            }
            avformat_free_context(self.0);
        }
    }
}

/// An open input file.
pub struct InputCtx(pub *mut AVFormatContext);
unsafe impl Send for InputCtx {}

impl InputCtx {
    pub fn open(path: &std::path::Path) -> Result<InputCtx> {
        init();
        let file = cstr(&path.to_string_lossy());
        let mut ctx = ptr::null_mut();
        check(
            unsafe { avformat_open_input(&mut ctx, file.as_ptr(), ptr::null(), ptr::null_mut()) },
            &format!("opening {}", path.display()),
        )?;
        let me = InputCtx(ctx);
        check(unsafe { avformat_find_stream_info(me.0, ptr::null_mut()) }, "reading stream info")?;
        Ok(me)
    }
    pub fn nb_streams(&self) -> usize {
        unsafe { (*self.0).nb_streams as usize }
    }
    pub fn stream(&self, i: usize) -> &AVStream {
        unsafe { &**(*self.0).streams.add(i) }
    }
    pub fn params(&self, i: usize) -> &AVCodecParameters {
        unsafe { &*self.stream(i).codecpar }
    }
    /// Index of the first stream of `kind`, skipping cover art.
    pub fn first(&self, kind: AVMediaType) -> Option<usize> {
        (0..self.nb_streams()).find(|&i| {
            let s = self.stream(i);
            unsafe { (*s.codecpar).codec_type == kind && s.disposition & AV_DISPOSITION_ATTACHED_PIC as c_int == 0 }
        })
    }
    /// Read the next packet. False at the end of the file.
    pub fn read(&mut self, pkt: &mut Packet) -> Result<bool> {
        pkt.unref();
        let r = unsafe { av_read_frame(self.0, pkt.0) };
        if r == AVERROR_EOF {
            return Ok(false);
        }
        check(r, "reading a packet")?;
        Ok(true)
    }
    /// Duration in AV_TIME_BASE units (microseconds), if known.
    pub fn duration_us(&self) -> Option<i64> {
        let d = unsafe { (*self.0).duration };
        (d != AV_NOPTS_VALUE && d > 0).then_some(d)
    }
}

impl Drop for InputCtx {
    fn drop(&mut self) {
        unsafe { avformat_close_input(&mut self.0) }
    }
}

pub struct Sws(pub *mut SwsContext);
unsafe impl Send for Sws {}

impl Sws {
    pub fn new(sw: u32, sh: u32, sf: AVPixelFormat, dw: u32, dh: u32, df: AVPixelFormat, flags: c_int) -> Result<Sws> {
        let c = unsafe { sws_getContext(sw as c_int, sh as c_int, sf, dw as c_int, dh as c_int, df, flags, ptr::null_mut(), ptr::null_mut(), ptr::null()) };
        if c.is_null() {
            bail!("swscale can't convert {sf:?} {sw}x{sh} to {df:?} {dw}x{dh}");
        }
        Ok(Sws(c))
    }
    /// Set the YUV matrix and ranges. `src_cs`/`dst_cs` are SWS_CS_* values.
    pub fn colorspace(&mut self, src_cs: c_int, src_full: bool, dst_cs: c_int, dst_full: bool) {
        unsafe {
            sws_setColorspaceDetails(
                self.0,
                sws_getCoefficients(src_cs),
                src_full as c_int,
                sws_getCoefficients(dst_cs),
                dst_full as c_int,
                0,
                1 << 16,
                1 << 16,
            );
        }
    }
}

impl Drop for Sws {
    fn drop(&mut self) {
        unsafe { sws_freeContext(self.0) }
    }
}

pub struct Swr(pub *mut SwrContext);
unsafe impl Send for Swr {}

impl Swr {
    pub fn new(
        in_layout: &AVChannelLayout,
        in_fmt: AVSampleFormat,
        in_rate: u32,
        out_layout: &AVChannelLayout,
        out_fmt: AVSampleFormat,
        out_rate: u32,
    ) -> Result<Swr> {
        let mut s = ptr::null_mut();
        unsafe {
            check(
                swr_alloc_set_opts2(&mut s, out_layout, out_fmt, out_rate as c_int, in_layout, in_fmt, in_rate as c_int, 0, ptr::null_mut()),
                "setting up the resampler",
            )?;
            let me = Swr(s);
            check(swr_init(me.0), "starting the resampler")?;
            Ok(me)
        }
    }
}

impl Drop for Swr {
    fn drop(&mut self) {
        unsafe { swr_free(&mut self.0) }
    }
}

pub struct AudioFifo(pub *mut AVAudioFifo);
unsafe impl Send for AudioFifo {}

impl AudioFifo {
    pub fn new(fmt: AVSampleFormat, channels: u16, capacity: usize) -> Result<AudioFifo> {
        let f = unsafe { av_audio_fifo_alloc(fmt, channels as c_int, capacity as c_int) };
        if f.is_null() {
            bail!("av_audio_fifo_alloc failed");
        }
        Ok(AudioFifo(f))
    }
    pub fn len(&self) -> usize {
        unsafe { av_audio_fifo_size(self.0) as usize }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Drop for AudioFifo {
    fn drop(&mut self) {
        unsafe { av_audio_fifo_free(self.0) }
    }
}

pub fn layout_for(channels: u16) -> AVChannelLayout {
    unsafe {
        let mut l: AVChannelLayout = std::mem::zeroed();
        av_channel_layout_default(&mut l, channels as c_int);
        l
    }
}

pub fn find_encoder(name: &str) -> Option<*const AVCodec> {
    init();
    let n = cstr(name);
    let c = unsafe { avcodec_find_encoder_by_name(n.as_ptr()) };
    (!c.is_null()).then_some(c)
}

pub fn has_encoder(name: &str) -> bool {
    find_encoder(name).is_some()
}

/// Set an option on a codec context or its private options. Unknown options are an error, so a
/// typo in a hand-edited preset fails loudly instead of being ignored.
pub fn set_opt(obj: *mut std::ffi::c_void, key: &str, value: &str) -> Result<()> {
    let k = cstr(key);
    let v = cstr(value);
    check(unsafe { av_opt_set(obj, k.as_ptr(), v.as_ptr(), AV_OPT_SEARCH_CHILDREN as c_int) }, &format!("encoder option {key}={value}"))
        .map(|_| ())
}

/// MKTAG for a four-character code.
pub fn fourcc(s: &str) -> Option<u32> {
    let b = s.as_bytes();
    (b.len() == 4).then(|| b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16 | (b[3] as u32) << 24)
}

pub fn pix_fmt_name(f: c_int) -> String {
    unsafe {
        let p = av_get_pix_fmt_name(std::mem::transmute::<c_int, AVPixelFormat>(f));
        if p.is_null() { format!("pix_fmt {f}") } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }
}

pub fn codec_name(id: AVCodecID) -> String {
    unsafe {
        let p = avcodec_get_name(id);
        if p.is_null() { "unknown".into() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }
}
