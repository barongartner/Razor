//! The encoder razor-engine's render previews write with (Sequence > Render Previews). The
//! engine hands composited `GpuFrame`s in order; a worker per file reads each back as NV12 on
//! the GPU (razor-render, the way export does) and encodes it with razor-export: x264, every
//! frame a keyframe, CRF 12, in MKV, so seeking anywhere in a preview decodes one frame and
//! the picture matches the live render closely.

use razor_core::Rate;
use razor_engine::{PreviewEncoder, PreviewEncoderFactory};
use razor_export::encode::{Encoder, EncoderSetup};
use razor_export::preset::{Container, RateControl, VideoCodec, VideoSettings};
use razor_export::{PixelLayout, Preset};
use razor_gpu::Gpu;
use razor_render::frame::ColorMatrix;
use razor_runtime::GpuFrame;
use std::path::Path;

pub struct PreviewEncoders {
    pub gpu: Gpu,
}

/// The preset previews are written with.
pub fn preview_preset() -> Preset {
    let mut v = VideoSettings::new(VideoCodec::H264);
    v.rate_control = RateControl::Crf { crf: 12.0, max_kbps: None, buffer_kbps: None };
    v.keyframe_frames = Some(1);
    v.max_b_frames = Some(0);
    v.speed = Some("ultrafast".into());
    Preset { id: "razor_render_preview".into(), name: "Render preview".into(), group: String::new(), container: Container::Mkv, video: Some(v), audio: None, faststart: false, smart_render: false }
}

struct Enc {
    tx: Option<crossbeam_channel::Sender<GpuFrame>>,
    join: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
}

impl PreviewEncoderFactory<GpuFrame> for PreviewEncoders {
    fn create(&self, path: &Path, width: u32, height: u32, rate: Rate) -> anyhow::Result<Box<dyn PreviewEncoder<GpuFrame>>> {
        // Even sizes for 4:2:0.
        let (w, h) = (width & !1, height & !1);
        let preset = preview_preset();
        let enc = Encoder::open(&EncoderSetup { path, preset: &preset, width: w, height: h, rate, src_layout: PixelLayout::Nv12, audio_in: None, audio_samples: 0, seq_audio: (48000, 2) })?;
        // A short queue: the engine waits instead of pinning many pooled textures.
        let (tx, rx) = crossbeam_channel::bounded::<GpuFrame>(3);
        let gpu = self.gpu.clone();
        let join = std::thread::Builder::new().name("razor-preview-encode".into()).spawn(move || -> anyhow::Result<()> {
            let mut enc = enc;
            let mut r = crate::wire::render::new_renderer(&gpu);
            for f in rx {
                if f.width < w || f.height < h {
                    anyhow::bail!("preview frame {}x{} is smaller than the file's {w}x{h}", f.width, f.height);
                }
                let (fw, fh) = (f.width as usize, f.height as usize);
                let px = r.read_nv12(&f, ColorMatrix::Bt709, false)?;
                drop(f);
                // Tightly packed: the Y plane, then U,V at half height, both `fw` wide.
                enc.push_video(&px, [0, fw * fh], fw)?;
            }
            enc.finish()?;
            Ok(())
        })?;
        Ok(Box::new(Enc { tx: Some(tx), join: Some(join) }))
    }
    fn extension(&self) -> &'static str {
        "mkv"
    }
}

impl PreviewEncoder<GpuFrame> for Enc {
    fn push(&mut self, frame: &GpuFrame) -> anyhow::Result<()> {
        let tx = self.tx.as_ref().ok_or_else(|| anyhow::anyhow!("preview encoder closed"))?;
        if tx.send(frame.clone()).is_err() {
            // The worker stopped: its error comes out of `finish`.
            return self.join.take().map(|j| j.join().map_err(|_| anyhow::anyhow!("preview encoder panicked"))?).unwrap_or(Ok(())).and(Err(anyhow::anyhow!("preview encoder stopped")));
        }
        Ok(())
    }
    fn finish(mut self: Box<Self>) -> anyhow::Result<()> {
        drop(self.tx.take());
        match self.join.take() {
            Some(j) => j.join().map_err(|_| anyhow::anyhow!("preview encoder panicked"))?,
            None => Ok(()),
        }
    }
}
