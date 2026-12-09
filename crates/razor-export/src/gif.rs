//! GIF frames need a palette. A plain RGB to 256-color conversion bands badly, so GIF export
//! runs each frame through FFmpeg's palettegen + paletteuse filters (one palette per frame,
//! Sierra dithering), the same thing people do by hand with `ffmpeg -vf palettegen`.

use crate::encode::sws_flags;
use crate::ff::{self, Frame, Sws, check, cstr};
use anyhow::{Result, bail};
use ffmpeg_next::ffi::*;
use std::os::raw::c_int;
use std::ptr;

const GRAPH: &str = "split[a][b];[a]palettegen=stats_mode=single:max_colors=256[p];[b][p]paletteuse=new=1:dither=sierra2_4a,format=pal8";

pub struct GifPalette {
    graph: *mut AVFilterGraph,
    src: *mut AVFilterContext,
    sink: *mut AVFilterContext,
    rgba: Frame,
    out: Frame,
    sws: Sws,
    height: u32,
}

unsafe impl Send for GifPalette {}

impl GifPalette {
    pub fn new(w: u32, h: u32, src_fmt: AVPixelFormat, tb: AVRational) -> Result<GifPalette> {
        ff::init();
        unsafe {
            let graph = avfilter_graph_alloc();
            if graph.is_null() {
                bail!("avfilter_graph_alloc failed");
            }
            let mut me = GifPalette {
                graph,
                src: ptr::null_mut(),
                sink: ptr::null_mut(),
                rgba: Frame::video(AVPixelFormat::AV_PIX_FMT_RGBA, w, h)?,
                out: Frame::new(),
                sws: Sws::new(w, h, src_fmt, w, h, AVPixelFormat::AV_PIX_FMT_RGBA, sws_flags())?,
                height: h,
            };
            let args = cstr(&format!(
                "video_size={w}x{h}:pix_fmt={}:time_base={}/{}:pixel_aspect=1/1",
                AVPixelFormat::AV_PIX_FMT_RGBA as c_int,
                tb.num,
                tb.den
            ));
            let (bname, sname) = (cstr("buffer"), cstr("buffersink"));
            let (iname, oname) = (cstr("in"), cstr("out"));
            check(
                avfilter_graph_create_filter(&mut me.src, avfilter_get_by_name(bname.as_ptr()), iname.as_ptr(), args.as_ptr(), ptr::null_mut(), graph),
                "GIF filter source",
            )?;
            check(
                avfilter_graph_create_filter(&mut me.sink, avfilter_get_by_name(sname.as_ptr()), oname.as_ptr(), ptr::null(), ptr::null_mut(), graph),
                "GIF filter sink",
            )?;
            let mut outputs = avfilter_inout_alloc();
            let mut inputs = avfilter_inout_alloc();
            (*outputs).name = av_strdup(iname.as_ptr());
            (*outputs).filter_ctx = me.src;
            (*outputs).pad_idx = 0;
            (*outputs).next = ptr::null_mut();
            (*inputs).name = av_strdup(oname.as_ptr());
            (*inputs).filter_ctx = me.sink;
            (*inputs).pad_idx = 0;
            (*inputs).next = ptr::null_mut();
            let spec = cstr(GRAPH);
            let r = avfilter_graph_parse_ptr(graph, spec.as_ptr(), &mut inputs, &mut outputs, ptr::null_mut());
            avfilter_inout_free(&mut inputs);
            avfilter_inout_free(&mut outputs);
            check(r, "building the GIF palette filters")?;
            check(avfilter_graph_config(graph, ptr::null_mut()), "configuring the GIF palette filters")?;
            Ok(me)
        }
    }

    pub fn push(&mut self, src: &[u8], offset: usize, stride: usize, pts: i64) -> Result<()> {
        self.rgba.make_writable()?;
        unsafe {
            let sp = [src.as_ptr().add(offset), ptr::null(), ptr::null(), ptr::null()];
            let ss = [stride as c_int, 0, 0, 0];
            let f = &mut *self.rgba.0;
            sws_scale(self.sws.0, sp.as_ptr(), ss.as_ptr(), 0, self.height as c_int, f.data.as_ptr(), f.linesize.as_ptr());
            f.pts = pts;
            check(av_buffersrc_add_frame_flags(self.src, self.rgba.0, AV_BUFFERSRC_FLAG_KEEP_REF as c_int), "feeding the GIF palette filters")?;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> Result<()> {
        check(unsafe { av_buffersrc_add_frame_flags(self.src, ptr::null_mut(), 0) }, "flushing the GIF palette filters").map(|_| ())
    }

    /// Next palettized frame, if one is ready. Valid until the next call.
    pub fn pull(&mut self) -> Result<Option<*mut AVFrame>> {
        self.out.unref();
        let r = unsafe { av_buffersink_get_frame(self.sink, self.out.0) };
        if r == AVERROR(ff::EAGAIN) || r == AVERROR_EOF {
            return Ok(None);
        }
        check(r, "palettizing a GIF frame")?;
        Ok(Some(self.out.0))
    }
}

impl Drop for GifPalette {
    fn drop(&mut self) {
        unsafe { avfilter_graph_free(&mut self.graph) }
    }
}
