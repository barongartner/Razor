//! PNG still and PNG sequence export. Each frame goes through FFmpeg's PNG encoder and straight
//! to its own file, no muxer.
//!
//! Sequence files follow Baron's naming rule: `<name> 1.png`, `<name> 2.png`, ... starting at 1
//! with no leading zeros.

use crate::encode::{av_pix_fmt, sws_flags};
use crate::export::{CancelToken, ExportReport, ExportRequest, FrameSlot, Progress, ProgressMeter, Stage};
use crate::ff::{self, CodecCtx, Frame, Packet, Sws, check};
use crate::preset::{Container, PixFmt};
use crate::render::{FrameRenderer, PixelLayout};
use crate::timing::{Layout, Timing};
use crate::verify::{self, VerifyReport};
use anyhow::{Context, Result, anyhow, bail};
use ffmpeg_next::ffi::*;
use razor_core::Rate;
use std::os::raw::c_int;
use std::path::{Path, PathBuf};
use std::ptr;

pub struct PngWriter {
    enc: CodecCtx,
    sws: Sws,
    frame: Frame,
    pkt: Packet,
    height: u32,
}

impl PngWriter {
    pub fn new(w: u32, h: u32, src: PixelLayout, pix: PixFmt) -> Result<PngWriter> {
        let codec = ff::find_encoder("png").ok_or_else(|| anyhow!("no PNG encoder in this FFmpeg build"))?;
        let dst = av_pix_fmt(pix);
        let enc = CodecCtx::new(codec)?;
        {
            let c = enc.get_mut();
            c.width = w as c_int;
            c.height = h as c_int;
            c.pix_fmt = dst;
            c.time_base = ff::q(1, 25);
        }
        check(unsafe { avcodec_open2(enc.0, codec, ptr::null_mut()) }, "opening the PNG encoder")?;
        let sws = Sws::new(w, h, crate::encode::src_pix_fmt(src), w, h, dst, sws_flags())?;
        Ok(PngWriter { enc, sws, frame: Frame::video(dst, w, h)?, pkt: Packet::new(), height: h })
    }

    /// Encode the output-sized region of `src` and write it to `path`.
    pub fn write(&mut self, src: &[u8], offset: usize, stride: usize, path: &Path) -> Result<()> {
        self.frame.make_writable()?;
        unsafe {
            let sp = [src.as_ptr().add(offset), ptr::null(), ptr::null(), ptr::null()];
            let ss = [stride as c_int, 0, 0, 0];
            let f = &mut *self.frame.0;
            sws_scale(self.sws.0, sp.as_ptr(), ss.as_ptr(), 0, self.height as c_int, f.data.as_ptr(), f.linesize.as_ptr());
            f.pts = 0;
            check(avcodec_send_frame(self.enc.0, self.frame.0), "encoding a PNG")?;
            self.pkt.unref();
            check(avcodec_receive_packet(self.enc.0, self.pkt.0), "encoding a PNG")?;
        }
        let tmp = path.with_extension("png.part");
        std::fs::write(&tmp, self.pkt.data()).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// `<stem> <n>.png` next to `output`, n from 1.
pub fn sequence_path(output: &Path, n: u64) -> PathBuf {
    let stem = output.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Frame".into());
    output.with_file_name(format!("{stem} {n}.png"))
}

pub(crate) fn export_images(
    req: &ExportRequest,
    geom: Layout,
    rate: Rate,
    renderer: &mut (dyn FrameRenderer + '_),
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<ExportReport> {
    let p = &req.preset;
    let v = p.video.as_ref().unwrap();
    let still = p.container == Container::Png;
    let timing = Timing::new(req.range, rate, 48000, true);
    let frames = if still { 1 } else { timing.frames };
    if frames == 0 {
        bail!("the export range is empty");
    }
    let mut slot = FrameSlot::new(geom, PixelLayout::Rgba8);
    let mut png = PngWriter::new(geom.out_w, geom.out_h, PixelLayout::Rgba8, v.pix_fmt)?;
    let mut meter = ProgressMeter::new(Stage::Rendering, frames);
    let mut files = Vec::with_capacity(frames as usize);
    for k in 0..frames {
        if cancel.is_cancelled() {
            for f in &files {
                let _ = std::fs::remove_file(f);
            }
            bail!("cancelled");
        }
        let t = timing.frame_time(k);
        renderer.render(t, &mut slot.target()).with_context(|| format!("rendering frame {k} at {t}"))?;
        let path = if still { req.output.clone() } else { sequence_path(&req.output, k + 1) };
        png.write(&slot.buf, slot.enc_offset, slot.stride, &path)?;
        files.push(path.to_string_lossy().into_owned());
        meter.tick(k + 1, k + 1 == frames, progress);
    }
    let mut verify_report: Option<VerifyReport> = None;
    if let Some(opts) = &req.verify {
        verify_report = Some(verify::verify_images(&files, &timing, geom, renderer, opts)?);
    }
    progress(&ProgressMeter::new(Stage::Done, 1).at(1));
    Ok(ExportReport {
        output: req.output.to_string_lossy().into_owned(),
        preset: p.id.clone(),
        frames,
        samples: 0,
        duration_secs: if still { 0.0 } else { timing.duration().secs() },
        width: geom.out_w,
        height: geom.out_h,
        files: if still { Vec::new() } else { files },
        verify: verify_report,
        ..Default::default()
    })
}
