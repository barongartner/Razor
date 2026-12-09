//! Export with custom settings onto the app's export queue (the Export page's queue), and a
//! look at the presets and jobs. razor-ai checks the request's shape (names, ranges, which
//! codec goes in which container, never AMD's AMF encoder); the host builds the razor-export
//! preset from it, validates it again and queues it, on the render helper unless the person
//! asked for this PC.

use super::*;
use crate::host::ExportSpec;

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ContainerArg {
    Mp4,
    Mov,
    Mkv,
    Webm,
    Gif,
    Png,
    Wav,
    Mp3,
    M4a,
    Flac,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum VCodecArg {
    H264,
    H265,
    Prores,
    Dnxhr,
    Vp9,
    Av1,
    Gif,
    Png,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ACodecArg {
    Aac,
    Mp3,
    Opus,
    Pcm16,
    Pcm24,
    Flac,
    None,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FitArg {
    Letterbox,
    Fill,
    Stretch,
}

fn name<T: serde::Serialize>(v: T) -> String {
    serde_json::to_value(v).ok().and_then(|x| x.as_str().map(str::to_string)).unwrap_or_default()
}

impl serde::Serialize for ContainerArg {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{self:?}").to_ascii_lowercase())
    }
}
impl serde::Serialize for VCodecArg {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{self:?}").to_ascii_lowercase())
    }
}
impl serde::Serialize for ACodecArg {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{self:?}").to_ascii_lowercase())
    }
}
impl serde::Serialize for FitArg {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{self:?}").to_ascii_lowercase())
    }
}

/// Video codecs each container carries (razor-export's `codec_fits`, without AMF).
fn fits(c: ContainerArg, v: VCodecArg) -> bool {
    use ContainerArg as C;
    use VCodecArg as V;
    match c {
        C::Mp4 => matches!(v, V::H264 | V::H265 | V::Av1 | V::Vp9),
        C::Mov => matches!(v, V::H264 | V::H265 | V::Prores | V::Dnxhr),
        C::Mkv => matches!(v, V::H264 | V::H265 | V::Av1 | V::Prores | V::Vp9 | V::Dnxhr),
        C::Webm => matches!(v, V::Vp9 | V::Av1),
        C::Png => v == V::Png,
        C::Gif => v == V::Gif,
        C::Wav | C::Mp3 | C::M4a | C::Flac => false,
    }
}

fn audio_fits(c: ContainerArg, a: ACodecArg) -> bool {
    use ACodecArg as A;
    use ContainerArg as C;
    match c {
        C::Mp4 => matches!(a, A::Aac | A::Mp3 | A::Opus),
        C::Mov => matches!(a, A::Aac | A::Pcm16 | A::Pcm24),
        C::Mkv => matches!(a, A::Aac | A::Mp3 | A::Opus | A::Pcm16 | A::Pcm24 | A::Flac),
        C::Webm => a == A::Opus,
        C::Wav => matches!(a, A::Pcm16 | A::Pcm24),
        C::Mp3 => a == A::Mp3,
        C::M4a => a == A::Aac,
        C::Flac => a == A::Flac,
        C::Gif | C::Png => false,
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct QueueExport {
    /// Start from this preset id (export_queue lists them), e.g. "youtube_1080p". Default: the H.264 MP4 preset.
    #[serde(default)]
    preset: Option<String>,
    /// mp4, mov, mkv, webm, gif, png (one frame), wav, mp3, m4a, flac.
    #[serde(default)]
    container: Option<ContainerArg>,
    /// h264, h265, prores, dnxhr, vp9, av1, gif, png.
    #[serde(default)]
    video_codec: Option<VCodecArg>,
    /// Output width, px (with height). Default: the sequence size.
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    /// letterbox (default), fill or stretch when the size has another shape.
    #[serde(default)]
    fit: Option<FitArg>,
    /// Frame rate. Default: the sequence's.
    #[serde(default)]
    fps: Option<f64>,
    /// Constant quality (h264/h265 0..51, lower is better; av1 0..63).
    #[serde(default)]
    crf: Option<f64>,
    /// Average video bitrate instead of crf, kbps.
    #[serde(default)]
    video_kbps: Option<u32>,
    /// aac, mp3, opus, pcm16, pcm24, flac, or none for no sound.
    #[serde(default)]
    audio_codec: Option<ACodecArg>,
    #[serde(default)]
    audio_kbps: Option<u32>,
    /// 44100, 48000 or 96000.
    #[serde(default)]
    sample_rate: Option<u32>,
    /// 1 or 2.
    #[serde(default)]
    channels: Option<u16>,
    /// Normalize the mix to this integrated loudness, e.g. -14.
    #[serde(default)]
    loudness_lufs: Option<f64>,
    /// Timeline seconds [start, end]. Default: the whole sequence.
    #[serde(default)]
    range: Option<[f64; 2]>,
    /// Output file path. Default: the export folder, named after the sequence.
    #[serde(default)]
    path: Option<String>,
    /// Render on this PC. Only when the person asks for it; default is the render helper.
    #[serde(default)]
    local: bool,
    /// true burns every caption track in, false none. Default: each track's setting.
    #[serde(default)]
    burn_in_captions: Option<bool>,
    /// Also write an SRT next to the file.
    #[serde(default)]
    caption_sidecar: bool,
    #[serde(default)]
    sequence: Option<String>,
}

fn check(a: &QueueExport) -> Result<(), String> {
    if let Some(p) = &a.preset {
        if p.trim().is_empty() || p.len() > 80 {
            return Err("preset must be a preset id from export_queue".into());
        }
    }
    match (a.width, a.height) {
        (Some(w), Some(h)) => {
            for v in [w, h] {
                if !(16..=8192).contains(&v) || v % 2 != 0 {
                    return Err("width and height must be even numbers from 16 to 8192".into());
                }
            }
        }
        (None, None) => {}
        _ => return Err("give width and height together".into()),
    }
    if a.fit.is_some() && a.width.is_none() {
        return Err("fit goes with width and height".into());
    }
    if let Some(f) = a.fps {
        if !(1.0..=240.0).contains(&f) {
            return Err("fps must be 1 to 240".into());
        }
    }
    if a.crf.is_some() && a.video_kbps.is_some() {
        return Err("give crf or video_kbps, not both".into());
    }
    if let Some(c) = a.crf {
        let max = if a.video_codec == Some(VCodecArg::Av1) { 63.0 } else { 51.0 };
        if !(0.0..=max).contains(&c) {
            return Err(format!("crf must be 0 to {max} for that codec"));
        }
        if matches!(a.video_codec, Some(VCodecArg::Prores | VCodecArg::Dnxhr | VCodecArg::Gif | VCodecArg::Png)) {
            return Err("prores, dnxhr, gif and png have no crf; their quality comes from the codec profile".into());
        }
    }
    if let Some(k) = a.video_kbps {
        if !(100..=400_000).contains(&k) {
            return Err("video_kbps must be 100 to 400000".into());
        }
    }
    if let Some(k) = a.audio_kbps {
        if !(32..=1024).contains(&k) {
            return Err("audio_kbps must be 32 to 1024".into());
        }
        if matches!(a.audio_codec, Some(ACodecArg::Pcm16 | ACodecArg::Pcm24 | ACodecArg::Flac | ACodecArg::None)) {
            return Err("audio_kbps is for aac, mp3 and opus".into());
        }
    }
    if let Some(r) = a.sample_rate {
        if ![44100, 48000, 96000].contains(&r) {
            return Err("sample_rate must be 44100, 48000 or 96000".into());
        }
    }
    if let Some(c) = a.channels {
        if !(1..=2).contains(&c) {
            return Err("channels must be 1 or 2".into());
        }
    }
    if let Some(l) = a.loudness_lufs {
        if !(-36.0..=-5.0).contains(&l) {
            return Err("loudness_lufs must be -36 to -5".into());
        }
    }
    if let Some(c) = a.container {
        let audio_only = matches!(c, ContainerArg::Wav | ContainerArg::Mp3 | ContainerArg::M4a | ContainerArg::Flac);
        if let Some(v) = a.video_codec {
            if !fits(c, v) {
                return Err(format!("{} can't carry {}; pick another container or codec", name(c), name(v)));
            }
        }
        if audio_only && (a.width.is_some() || a.crf.is_some() || a.video_kbps.is_some() || a.fps.is_some()) {
            return Err(format!("{} is audio only; leave out the video settings", name(c)));
        }
        if let Some(ac) = a.audio_codec {
            if ac == ACodecArg::None && audio_only {
                return Err(format!("{} is audio only, so it needs sound", name(c)));
            }
            if ac != ACodecArg::None && !audio_fits(c, ac) {
                return Err(format!("{} can't carry {} audio", name(c), name(ac)));
            }
        }
    }
    if let Some(p) = &a.path {
        if p.trim().is_empty() {
            return Err("path is empty".into());
        }
    }
    Ok(())
}

pub(crate) fn queue_export(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: QueueExport = parse("queue_export", args)?;
    check(&a)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let s = p.seq(seq).map_err(e2s)?;
    let len = s.duration();
    if len <= Time::ZERO {
        return Err("the sequence is empty; nothing to export".into());
    }
    let range = match a.range {
        Some([x, y]) => {
            if !(y > x) || x < 0.0 {
                return Err("range must be [start, end] with end after start".into());
            }
            let r = TimeRange::new(at(&p, seq, x)?, at(&p, seq, y)?.min(len));
            if r.start >= len || r.is_empty() {
                return Err(format!("range is outside the sequence (it is {:.2}s long)", len.secs()));
            }
            Some(r)
        }
        None => None,
    };
    if a.burn_in_captions == Some(true) && s.captions.is_empty() {
        return Err("this sequence has no captions to burn in".into());
    }
    let spec = ExportSpec {
        sequence: seq,
        range,
        preset: a.preset.clone().map(|x| x.trim().to_string()),
        output: a.path.as_deref().map(|x| std::path::PathBuf::from(x.trim())),
        container: a.container.map(name),
        video_codec: a.video_codec.map(name),
        size: a.width.zip(a.height),
        fit: a.fit.map(name),
        fps: a.fps,
        crf: a.crf,
        video_kbps: a.video_kbps,
        audio_codec: a.audio_codec.map(name),
        audio_kbps: a.audio_kbps,
        sample_rate: a.sample_rate,
        channels: a.channels,
        loudness_lufs: a.loudness_lufs,
        local: a.local,
        burn_in_captions: a.burn_in_captions,
        caption_sidecar: a.caption_sidecar,
    };
    let q = ctx.host.queue_export(spec)?;
    let mut out = json!({"ok": true, "job": q.job, "path": q.output.to_string_lossy(), "settings": q.summary, "where": if a.local { "this PC" } else { "render helper" }});
    if !q.warnings.is_empty() {
        out["warnings"] = json!(q.warnings);
    }
    Ok(Reply::json(out))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportQueueArgs {}

pub(crate) fn export_queue(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let _: ExportQueueArgs = parse("export_queue", args)?;
    Ok(Reply::json(ctx.host.export_queue()?))
}
