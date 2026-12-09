//! Export presets. A preset is plain serde data, so the list Baron edits is just JSON
//! (`presets.json` next to the app settings). `builtin()` is the starting list; `load_or_init`
//! writes it out the first time and reads the user's copy after that.

use razor_core::Rate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Container {
    Mp4,
    Mov,
    Mkv,
    /// Audio only.
    Wav,
    Mp3,
    /// AAC in an MPEG-4 audio file.
    M4a,
    /// One PNG: the frame at the start of the range.
    Png,
    /// One PNG per frame: `<name> 1.png`, `<name> 2.png`, ...
    PngSequence,
    Gif,
    /// WebM (VP9 or AV1 with Opus).
    Webm,
    /// Audio only, lossless.
    Flac,
}

impl Container {
    pub fn extension(self) -> &'static str {
        match self {
            Container::Mp4 => "mp4",
            Container::Mov => "mov",
            Container::Mkv => "mkv",
            Container::Wav => "wav",
            Container::Mp3 => "mp3",
            Container::M4a => "m4a",
            Container::Png | Container::PngSequence => "png",
            Container::Gif => "gif",
            Container::Webm => "webm",
            Container::Flac => "flac",
        }
    }
    /// Every container, in the order the export settings list them.
    pub const ALL: [Container; 11] = [
        Container::Mp4,
        Container::Mov,
        Container::Mkv,
        Container::Webm,
        Container::Wav,
        Container::Mp3,
        Container::M4a,
        Container::Flac,
        Container::Png,
        Container::PngSequence,
        Container::Gif,
    ];
    /// What the export settings call it.
    pub fn label(self) -> &'static str {
        match self {
            Container::Mp4 => "MP4",
            Container::Mov => "QuickTime (MOV)",
            Container::Mkv => "Matroska (MKV)",
            Container::Webm => "WebM",
            Container::Wav => "WAV (audio only)",
            Container::Mp3 => "MP3 (audio only)",
            Container::M4a => "AAC / M4A (audio only)",
            Container::Flac => "FLAC (audio only)",
            Container::Png => "PNG still",
            Container::PngSequence => "PNG sequence",
            Container::Gif => "Animated GIF",
        }
    }
    /// FFmpeg muxer name. None for the PNG outputs (written frame by frame).
    pub fn muxer(self) -> Option<&'static str> {
        Some(match self {
            Container::Mp4 => "mp4",
            Container::Mov => "mov",
            Container::Mkv => "matroska",
            Container::Wav => "wav",
            Container::Mp3 => "mp3",
            Container::M4a => "ipod",
            Container::Gif => "gif",
            Container::Webm => "webm",
            Container::Flac => "flac",
            Container::Png | Container::PngSequence => return None,
        })
    }
    pub fn is_image(self) -> bool {
        matches!(self, Container::Png | Container::PngSequence)
    }
    pub fn has_video(self) -> bool {
        !matches!(self, Container::Wav | Container::Mp3 | Container::M4a | Container::Flac)
    }
    pub fn has_audio(self) -> bool {
        !matches!(self, Container::Png | Container::PngSequence | Container::Gif)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    /// x264.
    H264,
    /// AMD's hardware H.264 encoder. Only when picked on purpose, and never while FreeCast runs
    /// (two AMF sessions stall each other); export falls back to x264 then.
    H264Amf,
    /// x265.
    H265,
    /// prores_ks. The ProRes flavour comes from `profile` (proxy, lt, standard, hq, 4444, 4444xq).
    ProRes,
    /// SVT-AV1 (libaom-av1 if SVT isn't in the build).
    Av1,
    Png,
    Gif,
    /// libvpx-vp9.
    Vp9,
    /// Avid DNxHR (the `dnxhd` encoder). The flavour comes from `profile` (dnxhr_lb, dnxhr_sq,
    /// dnxhr_hq, dnxhr_hqx, dnxhr_444).
    Dnxhr,
}

impl VideoCodec {
    /// FFmpeg encoder names to try, best first.
    pub fn encoders(self) -> &'static [&'static str] {
        match self {
            VideoCodec::H264 => &["libx264"],
            VideoCodec::H264Amf => &["h264_amf"],
            VideoCodec::H265 => &["libx265"],
            VideoCodec::ProRes => &["prores_ks"],
            VideoCodec::Av1 => &["libsvtav1", "libaom-av1"],
            VideoCodec::Png => &["png"],
            VideoCodec::Gif => &["gif"],
            VideoCodec::Vp9 => &["libvpx-vp9"],
            VideoCodec::Dnxhr => &["dnxhd"],
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264",
            VideoCodec::H264Amf => "H.264 (AMD hardware)",
            VideoCodec::H265 => "H.265 / HEVC",
            VideoCodec::ProRes => "Apple ProRes",
            VideoCodec::Av1 => "AV1",
            VideoCodec::Png => "PNG",
            VideoCodec::Gif => "GIF",
            VideoCodec::Vp9 => "VP9",
            VideoCodec::Dnxhr => "Avid DNxHR",
        }
    }
    /// Quality comes from a CRF-style number (or a bitrate), not from the profile.
    pub fn has_rate_control(self) -> bool {
        matches!(self, VideoCodec::H264 | VideoCodec::H264Amf | VideoCodec::H265 | VideoCodec::Av1 | VideoCodec::Vp9)
    }
    /// Two-pass bitrate encoding (x264, x265).
    pub fn has_two_pass(self) -> bool {
        matches!(self, VideoCodec::H264 | VideoCodec::H265)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioCodec {
    Aac,
    Mp3,
    /// 16-bit PCM.
    Pcm16,
    /// 24-bit PCM.
    Pcm24,
    Flac,
    /// libopus (WebM, MKV, MP4).
    Opus,
}

impl AudioCodec {
    /// Every audio codec, in the order the export settings list them.
    pub const ALL: [AudioCodec; 6] = [AudioCodec::Aac, AudioCodec::Mp3, AudioCodec::Opus, AudioCodec::Pcm16, AudioCodec::Pcm24, AudioCodec::Flac];
    pub fn label(self) -> &'static str {
        match self {
            AudioCodec::Aac => "AAC",
            AudioCodec::Mp3 => "MP3",
            AudioCodec::Pcm16 => "PCM 16-bit",
            AudioCodec::Pcm24 => "PCM 24-bit",
            AudioCodec::Flac => "FLAC",
            AudioCodec::Opus => "Opus",
        }
    }
    /// Lossy codecs take a bitrate.
    pub fn has_bitrate(self) -> bool {
        matches!(self, AudioCodec::Aac | AudioCodec::Mp3 | AudioCodec::Opus)
    }
    pub fn encoder(self) -> &'static str {
        match self {
            AudioCodec::Aac => "aac",
            AudioCodec::Mp3 => "libmp3lame",
            AudioCodec::Pcm16 => "pcm_s16le",
            AudioCodec::Pcm24 => "pcm_s24le",
            AudioCodec::Flac => "flac",
            AudioCodec::Opus => "libopus",
        }
    }
}

/// Pixel format of the encoded picture.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixFmt {
    #[default]
    Yuv420p,
    Yuv420p10,
    /// 8-bit 4:2:2 (DNxHR LB, SQ, HQ).
    Yuv422p,
    Yuv422p10,
    Yuv444p10,
    /// ProRes 4444 with alpha.
    Yuva444p10,
    Rgb24,
    Rgba,
    /// GIF palette.
    Pal8,
}

impl PixFmt {
    pub fn bit_depth(self) -> u8 {
        match self {
            PixFmt::Yuv420p10 | PixFmt::Yuv422p10 | PixFmt::Yuv444p10 | PixFmt::Yuva444p10 => 10,
            _ => 8,
        }
    }
    pub fn is_yuv(self) -> bool {
        !matches!(self, PixFmt::Rgb24 | PixFmt::Rgba | PixFmt::Pal8)
    }
    pub fn has_alpha(self) -> bool {
        matches!(self, PixFmt::Yuva444p10 | PixFmt::Rgba)
    }
    /// Width and height must be multiples of these.
    pub fn alignment(self) -> (u32, u32) {
        match self {
            PixFmt::Yuv420p | PixFmt::Yuv420p10 => (2, 2),
            PixFmt::Yuv422p | PixFmt::Yuv422p10 => (2, 1),
            _ => (1, 1),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            PixFmt::Yuv420p => "yuv420p",
            PixFmt::Yuv420p10 => "yuv420p10le",
            PixFmt::Yuv422p => "yuv422p",
            PixFmt::Yuv422p10 => "yuv422p10le",
            PixFmt::Yuv444p10 => "yuv444p10le",
            PixFmt::Yuva444p10 => "yuva444p10le",
            PixFmt::Rgb24 => "rgb24",
            PixFmt::Rgba => "rgba",
            PixFmt::Pal8 => "pal8",
        }
    }
    /// What the export settings call it.
    pub fn label(self) -> &'static str {
        match self {
            PixFmt::Yuv420p => "8-bit 4:2:0",
            PixFmt::Yuv420p10 => "10-bit 4:2:0",
            PixFmt::Yuv422p => "8-bit 4:2:2",
            PixFmt::Yuv422p10 => "10-bit 4:2:2",
            PixFmt::Yuv444p10 => "10-bit 4:4:4",
            PixFmt::Yuva444p10 => "10-bit 4:4:4 + alpha",
            PixFmt::Rgb24 => "RGB 8-bit",
            PixFmt::Rgba => "RGBA 8-bit (alpha)",
            PixFmt::Pal8 => "256-color palette",
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Matrix {
    #[default]
    Bt709,
    Bt601,
    Bt2020,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Range {
    /// TV range (16..235). What every delivery platform expects.
    #[default]
    Limited,
    /// PC range (0..255).
    Full,
}

/// Color tags written into the stream, and the RGB to YUV math used to make the picture.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ColorTags {
    #[serde(default)]
    pub matrix: Matrix,
    #[serde(default)]
    pub range: Range,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RateControl {
    /// Constant quality. `crf` is x264/x265 CRF, or SVT-AV1 / libaom CRF. Optional VBV cap.
    Crf {
        crf: f32,
        #[serde(default)]
        max_kbps: Option<u32>,
        #[serde(default)]
        buffer_kbps: Option<u32>,
    },
    /// Average bitrate.
    Bitrate {
        kbps: u32,
        #[serde(default)]
        max_kbps: Option<u32>,
        #[serde(default)]
        buffer_kbps: Option<u32>,
    },
    /// Fixed quantizer (prores_ks qscale, AMF qp).
    Quantizer { q: u32 },
    /// Two-pass average bitrate (x264, x265): a first pass writes encoder statistics, the
    /// second encodes with them. Renders every frame twice.
    TwoPass {
        kbps: u32,
        #[serde(default)]
        max_kbps: Option<u32>,
    },
    /// The encoder's own default (ProRes picks quality from its profile, PNG and GIF have none).
    Default,
}

impl Default for RateControl {
    fn default() -> Self {
        RateControl::Default
    }
}

/// Output frame size.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum OutputSize {
    /// The sequence size.
    #[default]
    Sequence,
    Exact { width: u32, height: u32 },
    /// Keep the sequence aspect, short edge this long ("1080p" for any orientation).
    ShortEdge { pixels: u32 },
    /// Keep the sequence aspect, long edge this long.
    LongEdge { pixels: u32 },
}

/// What happens when an `Exact` size has a different aspect than the sequence.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// Whole picture, black bars.
    #[default]
    Letterbox,
    /// Fill the frame, crop the overflow (centered).
    Fill,
    /// Squash to fit.
    Stretch,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoSettings {
    pub codec: VideoCodec,
    #[serde(default)]
    pub size: OutputSize,
    #[serde(default)]
    pub fit: Fit,
    /// None keeps the sequence rate.
    #[serde(default)]
    pub rate: Option<Rate>,
    #[serde(default)]
    pub rate_control: RateControl,
    /// Keyframe every this many seconds (converted to frames at the output rate).
    #[serde(default)]
    pub keyframe_secs: Option<f64>,
    /// Keyframe every this many frames. Wins over `keyframe_secs`.
    #[serde(default)]
    pub keyframe_frames: Option<u32>,
    #[serde(default)]
    pub max_b_frames: Option<u32>,
    /// Encoder profile: x264 `high`, x265 `main10`, ProRes `hq`.
    #[serde(default)]
    pub profile: Option<String>,
    /// Encoder level: `4.1`, `5.1`.
    #[serde(default)]
    pub level: Option<String>,
    /// Encoder speed preset: x264/x265 `medium`, SVT-AV1 `8`, AMF `quality`.
    #[serde(default)]
    pub speed: Option<String>,
    #[serde(default)]
    pub pix_fmt: PixFmt,
    #[serde(default)]
    pub color: ColorTags,
    /// Four-character code for the stream (`hvc1` so Apple players open HEVC in MP4).
    #[serde(default)]
    pub tag: Option<String>,
    /// Extra encoder options passed straight to FFmpeg (`tune=film`, `x264-params=...`).
    #[serde(default)]
    pub options: BTreeMap<String, String>,
}

impl VideoSettings {
    pub fn new(codec: VideoCodec) -> VideoSettings {
        VideoSettings {
            codec,
            size: OutputSize::Sequence,
            fit: Fit::Letterbox,
            rate: None,
            rate_control: RateControl::Default,
            keyframe_secs: None,
            keyframe_frames: None,
            max_b_frames: None,
            profile: None,
            level: None,
            speed: None,
            pix_fmt: PixFmt::Yuv420p,
            color: ColorTags::default(),
            tag: None,
            options: BTreeMap::new(),
        }
    }
    /// GOP length in frames at `rate`.
    pub fn gop(&self, rate: Rate) -> Option<u32> {
        if let Some(f) = self.keyframe_frames {
            return Some(f.max(1));
        }
        self.keyframe_secs.map(|s| ((s * rate.fps()).round() as u32).max(1))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioSettings {
    pub codec: AudioCodec,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    /// None keeps the sequence rate.
    #[serde(default)]
    pub sample_rate: Option<u32>,
    /// None keeps the sequence channel count.
    #[serde(default)]
    pub channels: Option<u16>,
    /// Measure the mix's integrated loudness first, then apply one gain so the file lands on
    /// this target (capped so the peak stays under the ceiling).
    #[serde(default)]
    pub normalize: Option<LoudnessTarget>,
}

impl AudioSettings {
    pub fn new(codec: AudioCodec, bitrate_kbps: Option<u32>) -> AudioSettings {
        AudioSettings { codec, bitrate_kbps, sample_rate: None, channels: None, normalize: None }
    }
    /// Sample rate the file gets on a sequence at `seq_rate`. Opus only runs at 48, 24, 16, 12
    /// or 8 kHz, so anything else becomes 48 kHz.
    pub fn output_rate(&self, seq_rate: u32) -> u32 {
        let r = self.sample_rate.unwrap_or(seq_rate);
        if self.codec == AudioCodec::Opus && ![48000, 24000, 16000, 12000, 8000].contains(&r) { 48000 } else { r }
    }
}

/// Loudness normalization target (EBU R128 / ITU BS.1770 integrated loudness).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoudnessTarget {
    pub lufs: f64,
    /// Peak ceiling, dBFS. The gain never pushes the loudest sample above it.
    #[serde(default = "default_peak_ceiling")]
    pub peak_db: f64,
}

fn default_peak_ceiling() -> f64 {
    -1.0
}

impl LoudnessTarget {
    pub fn new(lufs: f64) -> LoudnessTarget {
        LoudnessTarget { lufs, peak_db: default_peak_ceiling() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    /// Stable id (`youtube_1080p`). The UI remembers the last one used by id.
    pub id: String,
    pub name: String,
    /// Groups in the preset menu: Social, Master, Audio, Image.
    #[serde(default)]
    pub group: String,
    pub container: Container,
    #[serde(default)]
    pub video: Option<VideoSettings>,
    #[serde(default)]
    pub audio: Option<AudioSettings>,
    /// Move the MP4/MOV index to the front so the file starts playing before it's downloaded.
    #[serde(default)]
    pub faststart: bool,
    /// Try stream-copying unchanged stretches (see `smart`). Falls back to a full encode when the
    /// sources don't match this preset exactly.
    #[serde(default)]
    pub smart_render: bool,
}

impl Preset {
    /// File name for `stem` with this preset's extension.
    pub fn file_name(&self, stem: &str) -> String {
        format!("{stem}.{}", self.container.extension())
    }

    /// Check that the parts fit together (codec in container, pixel format for the codec).
    pub fn validate(&self) -> anyhow::Result<()> {
        use anyhow::bail;
        let c = self.container;
        if c.has_video() && self.video.is_none() {
            bail!("{}: {:?} needs video settings", self.name, c);
        }
        if !c.has_video() && self.video.is_some() {
            bail!("{}: {:?} is audio only", self.name, c);
        }
        if !c.has_audio() && self.audio.is_some() {
            bail!("{}: {:?} can't carry audio", self.name, c);
        }
        if self.video.is_none() && self.audio.is_none() {
            bail!("{}: nothing to export", self.name);
        }
        if let Some(v) = &self.video {
            let ok = match (c, v.codec) {
                (Container::Png | Container::PngSequence, VideoCodec::Png) => true,
                (Container::Gif, VideoCodec::Gif) => true,
                (Container::Mp4, VideoCodec::H264 | VideoCodec::H264Amf | VideoCodec::H265 | VideoCodec::Av1 | VideoCodec::Vp9) => true,
                (Container::Mov, VideoCodec::H264 | VideoCodec::H264Amf | VideoCodec::H265 | VideoCodec::ProRes | VideoCodec::Dnxhr) => true,
                (
                    Container::Mkv,
                    VideoCodec::H264 | VideoCodec::H264Amf | VideoCodec::H265 | VideoCodec::Av1 | VideoCodec::ProRes | VideoCodec::Vp9 | VideoCodec::Dnxhr,
                ) => true,
                (Container::Webm, VideoCodec::Vp9 | VideoCodec::Av1) => true,
                _ => false,
            };
            if !ok {
                bail!("{}: {:?} can't go in {:?}", self.name, v.codec, c);
            }
            let pix_ok = match v.codec {
                VideoCodec::H264 => matches!(v.pix_fmt, PixFmt::Yuv420p | PixFmt::Yuv420p10 | PixFmt::Yuv422p | PixFmt::Yuv422p10 | PixFmt::Yuv444p10),
                VideoCodec::H264Amf => v.pix_fmt == PixFmt::Yuv420p,
                VideoCodec::H265 => matches!(v.pix_fmt, PixFmt::Yuv420p | PixFmt::Yuv420p10 | PixFmt::Yuv422p10 | PixFmt::Yuv444p10),
                VideoCodec::Vp9 => matches!(v.pix_fmt, PixFmt::Yuv420p | PixFmt::Yuv420p10),
                VideoCodec::Dnxhr => matches!(v.pix_fmt, PixFmt::Yuv422p | PixFmt::Yuv422p10 | PixFmt::Yuv444p10),
                VideoCodec::ProRes => matches!(v.pix_fmt, PixFmt::Yuv422p10 | PixFmt::Yuv444p10 | PixFmt::Yuva444p10),
                VideoCodec::Av1 => matches!(v.pix_fmt, PixFmt::Yuv420p | PixFmt::Yuv420p10),
                VideoCodec::Png => matches!(v.pix_fmt, PixFmt::Rgb24 | PixFmt::Rgba),
                VideoCodec::Gif => v.pix_fmt == PixFmt::Pal8,
            };
            if !pix_ok {
                bail!("{}: {:?} can't encode {}", self.name, v.codec, v.pix_fmt.name());
            }
            if matches!(v.rate_control, RateControl::TwoPass { .. }) && !v.codec.has_two_pass() {
                bail!("{}: two-pass encoding needs H.264 or H.265, not {}", self.name, v.codec.label());
            }
            if let Some(p) = v.profile.as_deref() {
                crate::custom::check_profile(v.codec, v.pix_fmt, p).map_err(|e| anyhow::anyhow!("{}: {e}", self.name))?;
            }
        }
        if let Some(a) = &self.audio {
            let ok = match (c, a.codec) {
                (Container::Wav, AudioCodec::Pcm16 | AudioCodec::Pcm24) => true,
                (Container::Mp3, AudioCodec::Mp3) => true,
                (Container::M4a, AudioCodec::Aac) => true,
                (Container::Flac, AudioCodec::Flac) => true,
                (Container::Mp4, AudioCodec::Aac | AudioCodec::Mp3 | AudioCodec::Opus) => true,
                (Container::Mov, AudioCodec::Aac | AudioCodec::Pcm16 | AudioCodec::Pcm24) => true,
                (Container::Webm, AudioCodec::Opus) => true,
                (Container::Mkv, _) => true,
                _ => false,
            };
            if !ok {
                bail!("{}: {:?} audio can't go in {:?}", self.name, a.codec, c);
            }
        }
        Ok(())
    }
}

fn h264(size: OutputSize, crf: f32, max_kbps: Option<u32>, level: &str) -> VideoSettings {
    VideoSettings {
        size,
        rate_control: RateControl::Crf { crf, max_kbps, buffer_kbps: max_kbps.map(|k| k * 2) },
        keyframe_secs: Some(2.0),
        max_b_frames: Some(2),
        profile: Some("high".into()),
        level: Some(level.into()),
        speed: Some("medium".into()),
        ..VideoSettings::new(VideoCodec::H264)
    }
}

fn social(id: &str, name: &str, video: VideoSettings) -> Preset {
    Preset {
        id: id.into(),
        name: name.into(),
        group: "Social".into(),
        container: Container::Mp4,
        video: Some(video),
        audio: Some(AudioSettings { sample_rate: Some(48000), ..AudioSettings::new(AudioCodec::Aac, Some(320)) }),
        faststart: true,
        smart_render: false,
    }
}

/// The presets Razor ships with.
pub fn builtin() -> Vec<Preset> {
    let exact = |width, height| OutputSize::Exact { width, height };
    let mut v = vec![
        social("youtube_1080p", "YouTube 1080p", h264(OutputSize::ShortEdge { pixels: 1080 }, 18.0, None, "4.2")),
        social("youtube_4k", "YouTube 4K", h264(OutputSize::ShortEdge { pixels: 2160 }, 18.0, None, "5.2")),
        social("instagram_reel", "Instagram Reel 1080x1920", h264(exact(1080, 1920), 19.0, Some(20_000), "4.2")),
        social("tiktok", "TikTok 1080x1920", h264(exact(1080, 1920), 19.0, Some(20_000), "4.2")),
        social("square_1080", "Square 1080x1080", h264(exact(1080, 1080), 19.0, Some(20_000), "4.2")),
        social("portrait_4x5", "4:5 1080x1350", h264(exact(1080, 1350), 19.0, Some(20_000), "4.2")),
    ];
    v.push(Preset {
        id: "prores_422_hq".into(),
        name: "ProRes 422 HQ master".into(),
        group: "Master".into(),
        container: Container::Mov,
        video: Some(VideoSettings {
            profile: Some("hq".into()),
            pix_fmt: PixFmt::Yuv422p10,
            ..VideoSettings::new(VideoCodec::ProRes)
        }),
        audio: Some(AudioSettings::new(AudioCodec::Pcm24, None)),
        faststart: false,
        smart_render: false,
    });
    v.push(Preset {
        id: "h265_hq".into(),
        name: "H.265 high quality".into(),
        group: "Master".into(),
        container: Container::Mp4,
        video: Some(VideoSettings {
            rate_control: RateControl::Crf { crf: 18.0, max_kbps: None, buffer_kbps: None },
            keyframe_secs: Some(2.0),
            profile: Some("main10".into()),
            speed: Some("medium".into()),
            pix_fmt: PixFmt::Yuv420p10,
            tag: Some("hvc1".into()),
            ..VideoSettings::new(VideoCodec::H265)
        }),
        audio: Some(AudioSettings::new(AudioCodec::Aac, Some(320))),
        faststart: true,
        smart_render: false,
    });
    v.push(Preset {
        id: "av1".into(),
        name: "AV1".into(),
        group: "Master".into(),
        container: Container::Mp4,
        video: Some(VideoSettings {
            rate_control: RateControl::Crf { crf: 30.0, max_kbps: None, buffer_kbps: None },
            keyframe_secs: Some(2.0),
            speed: Some("8".into()),
            pix_fmt: PixFmt::Yuv420p10,
            ..VideoSettings::new(VideoCodec::Av1)
        }),
        audio: Some(AudioSettings::new(AudioCodec::Aac, Some(320))),
        faststart: true,
        smart_render: false,
    });
    let audio = |id: &str, name: &str, container, settings| Preset {
        id: id.into(),
        name: name.into(),
        group: "Audio".into(),
        container,
        video: None,
        audio: Some(settings),
        faststart: container == Container::M4a,
        smart_render: false,
    };
    v.push(audio("wav", "Audio only WAV (24-bit)", Container::Wav, AudioSettings::new(AudioCodec::Pcm24, None)));
    v.push(audio("mp3", "Audio only MP3 320k", Container::Mp3, AudioSettings::new(AudioCodec::Mp3, Some(320))));
    v.push(audio("aac", "Audio only AAC 320k", Container::M4a, AudioSettings::new(AudioCodec::Aac, Some(320))));
    let image = |id: &str, name: &str, container, codec, pix_fmt, size, rate| Preset {
        id: id.into(),
        name: name.into(),
        group: "Image".into(),
        container,
        video: Some(VideoSettings { pix_fmt, size, rate, ..VideoSettings::new(codec) }),
        audio: None,
        faststart: false,
        smart_render: false,
    };
    v.push(image("png_still", "PNG still", Container::Png, VideoCodec::Png, PixFmt::Rgb24, OutputSize::Sequence, None));
    v.push(image("png_sequence", "PNG sequence", Container::PngSequence, VideoCodec::Png, PixFmt::Rgb24, OutputSize::Sequence, None));
    v.push(image(
        "gif",
        "GIF 480p 15 fps",
        Container::Gif,
        VideoCodec::Gif,
        PixFmt::Pal8,
        OutputSize::LongEdge { pixels: 480 },
        Some(Rate::new(15, 1)),
    ));
    v
}

pub fn find<'a>(presets: &'a [Preset], id: &str) -> Option<&'a Preset> {
    presets.iter().find(|p| p.id == id)
}

/// Read the user's preset list. Missing file: write the built-in list there and return it.
/// Built-in presets the file doesn't have yet (added in a newer Razor) get appended, so an old
/// file never hides new presets; presets the user edited keep their edits.
pub fn load_or_init(path: &Path) -> anyhow::Result<Vec<Preset>> {
    if !path.exists() {
        let list = builtin();
        save(path, &list)?;
        return Ok(list);
    }
    let text = std::fs::read_to_string(path)?;
    let mut list: Vec<Preset> = serde_json::from_str(&text)?;
    let mut added = false;
    for b in builtin() {
        if !list.iter().any(|p| p.id == b.id) {
            list.push(b);
            added = true;
        }
    }
    if added {
        save(path, &list)?;
    }
    Ok(list)
}

pub fn save(path: &Path, list: &[Preset]) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(list)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_presets_are_valid_and_unique() {
        let list = builtin();
        for p in &list {
            p.validate().unwrap();
        }
        let mut ids: Vec<_> = list.iter().map(|p| p.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), list.len());
        for want in ["youtube_1080p", "youtube_4k", "instagram_reel", "tiktok", "square_1080", "portrait_4x5", "prores_422_hq", "h265_hq", "av1", "wav", "mp3", "aac", "png_still", "png_sequence", "gif"] {
            assert!(find(&list, want).is_some(), "{want}");
        }
    }

    #[test]
    fn presets_round_trip_json() {
        let list = builtin();
        let s = serde_json::to_string_pretty(&list).unwrap();
        let back: Vec<Preset> = serde_json::from_str(&s).unwrap();
        assert_eq!(list, back);
    }

    #[test]
    fn hand_written_preset_parses_with_defaults() {
        let p: Preset = serde_json::from_str(
            r#"{"id":"mine","name":"Mine","container":"mp4",
                "video":{"codec":"h264","rate_control":{"mode":"bitrate","kbps":8000}},
                "audio":{"codec":"aac","bitrate_kbps":192}}"#,
        )
        .unwrap();
        p.validate().unwrap();
        let v = p.video.unwrap();
        assert_eq!(v.size, OutputSize::Sequence);
        assert_eq!(v.pix_fmt, PixFmt::Yuv420p);
        assert_eq!(v.gop(Rate::FPS_30), None);
    }

    #[test]
    fn bad_combinations_are_rejected() {
        let mut p = find(&builtin(), "youtube_1080p").unwrap().clone();
        p.container = Container::Wav;
        assert!(p.validate().is_err());
        let mut p = find(&builtin(), "prores_422_hq").unwrap().clone();
        p.video.as_mut().unwrap().pix_fmt = PixFmt::Yuv420p;
        assert!(p.validate().is_err());
    }

    #[test]
    fn user_file_gets_new_builtins_and_keeps_edits() {
        let dir = std::env::temp_dir().join(format!("razor-export-presets-{}", std::process::id()));
        let path = dir.join("presets.json");
        let _ = std::fs::remove_file(&path);
        let mut list = load_or_init(&path).unwrap();
        assert_eq!(list.len(), builtin().len());
        list.retain(|p| p.id != "gif");
        list[0].name = "My YouTube".into();
        save(&path, &list).unwrap();
        let again = load_or_init(&path).unwrap();
        assert_eq!(again[0].name, "My YouTube");
        assert!(find(&again, "gif").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gop_from_seconds() {
        let v = h264(OutputSize::Sequence, 18.0, None, "4.2");
        assert_eq!(v.gop(Rate::FPS_29_97), Some(60));
        assert_eq!(v.gop(Rate::FPS_24), Some(48));
    }
}
