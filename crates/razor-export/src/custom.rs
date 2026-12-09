//! The settings model behind the custom export settings: which choices are valid together,
//! sensible defaults when one changes, plain-language labels, validation messages, a file size
//! estimate, file name tokens and the user's own presets ("My Presets").
//!
//! The UI edits a `Preset` directly. After every change it calls the matching `set_*` here,
//! which keeps the rest of the preset valid (a new container picks a codec that fits it, a new
//! codec picks a pixel format and profile it can encode), then shows `issues()`.

use crate::preset::{AudioCodec, AudioSettings, Container, Fit, LoudnessTarget, OutputSize, PixFmt, Preset, RateControl, VideoCodec, VideoSettings};
use crate::timing::{self, SourceFormat};
use razor_core::Rate;

/// Group of the presets the user saved.
pub const MY_GROUP: &str = "My Presets";

pub fn is_user(p: &Preset) -> bool {
    p.group == MY_GROUP
}

// ---------------------------------------------------------------- valid combinations

/// Video codecs that fit `c`, best first. Empty for audio-only containers.
pub fn video_codecs(c: Container) -> Vec<VideoCodec> {
    let all = [
        VideoCodec::H264,
        VideoCodec::H265,
        VideoCodec::ProRes,
        VideoCodec::Dnxhr,
        VideoCodec::Vp9,
        VideoCodec::Av1,
        VideoCodec::H264Amf,
        VideoCodec::Png,
        VideoCodec::Gif,
    ];
    all.into_iter().filter(|&v| codec_fits(c, v)).collect()
}

/// The FFmpeg build has an encoder for `v` (VP9, DNxHR and AV1 aren't in every build).
pub fn video_available(v: VideoCodec) -> bool {
    crate::ff::init();
    v.encoders().iter().any(|e| crate::ff::has_encoder(e))
}

pub fn audio_available(a: AudioCodec) -> bool {
    crate::ff::init();
    crate::ff::has_encoder(a.encoder())
}

pub fn codec_fits(c: Container, v: VideoCodec) -> bool {
    use Container as C;
    use VideoCodec as V;
    match c {
        C::Mp4 => matches!(v, V::H264 | V::H264Amf | V::H265 | V::Av1 | V::Vp9),
        C::Mov => matches!(v, V::H264 | V::H264Amf | V::H265 | V::ProRes | V::Dnxhr),
        C::Mkv => matches!(v, V::H264 | V::H264Amf | V::H265 | V::Av1 | V::ProRes | V::Vp9 | V::Dnxhr),
        C::Webm => matches!(v, V::Vp9 | V::Av1),
        C::Png | C::PngSequence => v == V::Png,
        C::Gif => v == V::Gif,
        C::Wav | C::Mp3 | C::M4a | C::Flac => false,
    }
}

/// Audio codecs that fit `c`, best first. Empty when `c` can't carry audio.
pub fn audio_codecs(c: Container) -> Vec<AudioCodec> {
    use AudioCodec as A;
    use Container as C;
    match c {
        C::Mp4 => vec![A::Aac, A::Mp3, A::Opus],
        C::Mov => vec![A::Aac, A::Pcm24, A::Pcm16],
        C::Mkv => vec![A::Aac, A::Opus, A::Flac, A::Pcm24, A::Pcm16, A::Mp3],
        C::Webm => vec![A::Opus],
        C::Wav => vec![A::Pcm24, A::Pcm16],
        C::Mp3 => vec![A::Mp3],
        C::M4a => vec![A::Aac],
        C::Flac => vec![A::Flac],
        C::Png | C::PngSequence | C::Gif => vec![],
    }
}

/// Pixel formats `v` can encode, the usual one first.
pub fn pix_fmts(v: VideoCodec) -> Vec<PixFmt> {
    use PixFmt as P;
    match v {
        VideoCodec::H264 => vec![P::Yuv420p, P::Yuv420p10, P::Yuv422p, P::Yuv422p10, P::Yuv444p10],
        VideoCodec::H265 => vec![P::Yuv420p, P::Yuv420p10, P::Yuv422p10, P::Yuv444p10],
        VideoCodec::H264Amf => vec![P::Yuv420p],
        VideoCodec::Av1 | VideoCodec::Vp9 => vec![P::Yuv420p, P::Yuv420p10],
        VideoCodec::ProRes => vec![P::Yuv422p10, P::Yuv444p10, P::Yuva444p10],
        VideoCodec::Dnxhr => vec![P::Yuv422p, P::Yuv422p10, P::Yuv444p10],
        VideoCodec::Png => vec![P::Rgb24, P::Rgba],
        VideoCodec::Gif => vec![P::Pal8],
    }
}

/// Encoder speed presets, fastest first. Empty when the encoder has none.
pub fn speeds(v: VideoCodec) -> &'static [&'static str] {
    match v {
        VideoCodec::H264 | VideoCodec::H265 => &["ultrafast", "superfast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow"],
        VideoCodec::H264Amf => &["speed", "balanced", "quality"],
        // SVT-AV1 presets (higher is faster).
        // (10 and up make visibly broken frames; verification caught it at speed 12.)
        VideoCodec::Av1 => &["8", "6", "4", "2"],
        // libvpx cpu-used (higher is faster).
        VideoCodec::Vp9 => &["5", "4", "3", "2", "1"],
        _ => &[],
    }
}

/// Plain words for a speed preset.
pub fn speed_label(v: VideoCodec, s: &str) -> String {
    let hint = match (v, s) {
        (VideoCodec::Av1, "8") | (VideoCodec::Vp9, "5") => " (fastest)",
        (VideoCodec::Av1, "2") | (VideoCodec::Vp9, "1") => " (smallest file)",
        (VideoCodec::Av1, "6") | (VideoCodec::Vp9, "3") => " (balanced)",
        (VideoCodec::H264 | VideoCodec::H265, "medium") => " (balanced)",
        (VideoCodec::H264 | VideoCodec::H265, "ultrafast") => " (fastest, big file)",
        (VideoCodec::H264 | VideoCodec::H265, "veryslow") => " (smallest file)",
        _ => "",
    };
    format!("{s}{hint}")
}

/// Profiles for `v` that fit `pix`. The first is what a new preset gets. Empty: none to pick.
pub fn profiles(v: VideoCodec, pix: PixFmt) -> Vec<&'static str> {
    match v {
        VideoCodec::H264 => match pix {
            PixFmt::Yuv420p => vec!["high", "main", "baseline"],
            PixFmt::Yuv420p10 => vec!["high10"],
            PixFmt::Yuv422p | PixFmt::Yuv422p10 => vec!["high422"],
            _ => vec!["high444"],
        },
        VideoCodec::H265 => match pix {
            PixFmt::Yuv420p => vec!["main"],
            PixFmt::Yuv420p10 => vec!["main10"],
            PixFmt::Yuv422p | PixFmt::Yuv422p10 => vec!["main422-10"],
            _ => vec!["main444-10"],
        },
        VideoCodec::ProRes => match pix {
            PixFmt::Yuv422p10 => vec!["hq", "standard", "lt", "proxy"],
            _ => vec!["4444", "4444xq"],
        },
        VideoCodec::Dnxhr => match pix {
            PixFmt::Yuv422p => vec!["dnxhr_hq", "dnxhr_sq", "dnxhr_lb"],
            PixFmt::Yuv422p10 => vec!["dnxhr_hqx"],
            _ => vec!["dnxhr_444"],
        },
        _ => vec![],
    }
}

pub fn profile_label(p: &str) -> &str {
    match p {
        "hq" => "422 HQ",
        "standard" => "422",
        "lt" => "422 LT",
        "proxy" => "422 Proxy",
        "4444" => "4444",
        "4444xq" => "4444 XQ",
        "dnxhr_lb" => "LB (offline)",
        "dnxhr_sq" => "SQ",
        "dnxhr_hq" => "HQ",
        "dnxhr_hqx" => "HQX (10-bit)",
        "dnxhr_444" => "444",
        "high" => "High",
        "main" => "Main",
        "baseline" => "Baseline",
        "high10" => "High 10",
        "high422" => "High 4:2:2",
        "high444" => "High 4:4:4",
        "main10" => "Main 10",
        "main422-10" => "Main 4:2:2 10",
        "main444-10" => "Main 4:4:4 10",
        other => other,
    }
}

/// Profiles where the encoder decides the picture format (ProRes, DNxHR) must match the
/// pixel format; x264/x265 profiles must allow it.
pub fn check_profile(v: VideoCodec, pix: PixFmt, profile: &str) -> Result<(), String> {
    let list = profiles(v, pix);
    if list.is_empty() || list.contains(&profile) {
        return Ok(());
    }
    // x264 main/baseline are fine for 8-bit 4:2:0 (in the list already); anything else is a mismatch.
    Err(format!("profile {} can't carry {}", profile_label(profile), pix.label()))
}

/// Levels offered for `v` ("" = let the encoder pick).
pub fn levels(v: VideoCodec) -> &'static [&'static str] {
    match v {
        VideoCodec::H264 => &["3.1", "4.0", "4.1", "4.2", "5.0", "5.1", "5.2"],
        VideoCodec::H265 => &["4", "4.1", "5", "5.1", "5.2", "6"],
        _ => &[],
    }
}

/// CRF range and the usual value. None when the codec has no quality number.
pub fn crf_range(v: VideoCodec) -> Option<(f32, f32, f32)> {
    match v {
        VideoCodec::H264 => Some((0.0, 51.0, 18.0)),
        VideoCodec::H264Amf => Some((0.0, 51.0, 20.0)),
        VideoCodec::H265 => Some((0.0, 51.0, 22.0)),
        VideoCodec::Av1 => Some((0.0, 63.0, 30.0)),
        VideoCodec::Vp9 => Some((0.0, 63.0, 31.0)),
        _ => None,
    }
}

/// Plain words for a CRF value: what someone looking at the file would say.
pub fn quality_label(v: VideoCodec, crf: f32) -> &'static str {
    // Shift each scale onto x264's so one set of words fits all.
    let x264 = match v {
        VideoCodec::H265 => crf - 4.0,
        VideoCodec::Av1 => crf * 0.62,
        VideoCodec::Vp9 => crf * 0.62,
        _ => crf,
    };
    if x264 <= 14.0 {
        "Near lossless, very big file"
    } else if x264 <= 18.5 {
        "Visually lossless"
    } else if x264 <= 22.0 {
        "High quality"
    } else if x264 <= 26.0 {
        "Good, smaller file"
    } else if x264 <= 30.0 {
        "Medium, visible softening"
    } else {
        "Low, small file"
    }
}

/// Usual video bitrate (kbps) for a picture this big at this rate, for switching to bitrate mode.
pub fn suggested_kbps(v: VideoCodec, w: u32, h: u32, fps: f64) -> u32 {
    let bpp = match v {
        VideoCodec::H265 | VideoCodec::Av1 | VideoCodec::Vp9 => 0.06,
        _ => 0.1,
    };
    let k = (w as f64 * h as f64 * fps * bpp / 1000.0).round();
    ((k / 500.0).round() * 500.0).clamp(500.0, 200_000.0) as u32
}

// ---------------------------------------------------------------- defaults and coercion

/// Video settings a fresh pick of `codec` starts from.
pub fn default_video(codec: VideoCodec) -> VideoSettings {
    let mut v = VideoSettings::new(codec);
    v.pix_fmt = pix_fmts(codec)[0];
    v.profile = profiles(codec, v.pix_fmt).first().map(|s| s.to_string());
    if let Some((_, _, crf)) = crf_range(codec) {
        v.rate_control = RateControl::Crf { crf, max_kbps: None, buffer_kbps: None };
        v.keyframe_secs = Some(2.0);
    }
    v.speed = match codec {
        VideoCodec::H264 | VideoCodec::H265 => Some("medium".into()),
        VideoCodec::Av1 => Some("8".into()),
        VideoCodec::Vp9 => Some("3".into()),
        VideoCodec::H264Amf => Some("quality".into()),
        _ => None,
    };
    if codec == VideoCodec::H264 {
        v.max_b_frames = Some(2);
    }
    if codec == VideoCodec::H265 {
        v.tag = Some("hvc1".into());
    }
    v
}

pub fn default_audio(codec: AudioCodec) -> AudioSettings {
    let kbps = match codec {
        AudioCodec::Aac | AudioCodec::Mp3 => Some(320),
        AudioCodec::Opus => Some(192),
        _ => None,
    };
    AudioSettings::new(codec, kbps)
}

/// Switch the container, keeping as much of the rest as still fits.
pub fn set_container(p: &mut Preset, c: Container) {
    p.container = c;
    if c.has_video() {
        let codecs = video_codecs(c);
        match &mut p.video {
            Some(v) if codecs.contains(&v.codec) => {}
            Some(v) => {
                let keep_size = (v.size, v.fit, v.rate);
                *v = default_video(codecs[0]);
                (v.size, v.fit, v.rate) = keep_size;
            }
            None => p.video = Some(default_video(codecs[0])),
        }
    } else {
        p.video = None;
    }
    let acodecs = audio_codecs(c);
    if acodecs.is_empty() {
        p.audio = None;
    } else {
        match &mut p.audio {
            Some(a) if acodecs.contains(&a.codec) => {}
            Some(a) => {
                let keep = (a.sample_rate, a.channels, a.normalize);
                *a = default_audio(acodecs[0]);
                (a.sample_rate, a.channels, a.normalize) = keep;
            }
            // Audio-only containers always carry audio; a video container gets it back when
            // it had none (the UI has an "Include audio" switch to drop it again).
            None => p.audio = Some(default_audio(acodecs[0])),
        }
    }
    p.faststart = matches!(c, Container::Mp4 | Container::Mov | Container::M4a);
    if c == Container::Gif {
        if let Some(v) = &mut p.video {
            if v.rate.is_none() {
                v.rate = Some(Rate::new(15, 1));
            }
            if v.size == OutputSize::Sequence {
                v.size = OutputSize::LongEdge { pixels: 480 };
            }
        }
    }
}

/// Switch the video codec, keeping size, rate and keyframes.
pub fn set_video_codec(v: &mut VideoSettings, codec: VideoCodec) {
    if v.codec == codec {
        return;
    }
    let mut n = default_video(codec);
    n.size = v.size;
    n.fit = v.fit;
    n.rate = v.rate;
    if crf_range(codec).is_some() {
        if v.keyframe_secs.is_some() || v.keyframe_frames.is_some() {
            n.keyframe_secs = v.keyframe_secs;
            n.keyframe_frames = v.keyframe_frames;
        }
        // Keep a bitrate choice across codecs that take one.
        match v.rate_control {
            RateControl::Bitrate { .. } => n.rate_control = v.rate_control.clone(),
            RateControl::TwoPass { kbps, max_kbps } => {
                n.rate_control = if codec.has_two_pass() { v.rate_control.clone() } else { RateControl::Bitrate { kbps, max_kbps, buffer_kbps: None } }
            }
            _ => {}
        }
    }
    // Keep the bit depth when the new codec can do it.
    let fmts = pix_fmts(codec);
    if fmts.contains(&v.pix_fmt) {
        n.pix_fmt = v.pix_fmt;
        n.profile = profiles(codec, n.pix_fmt).first().map(|s| s.to_string());
    } else if v.pix_fmt.bit_depth() > 8 {
        if let Some(f) = fmts.iter().find(|f| f.bit_depth() > 8) {
            n.pix_fmt = *f;
            n.profile = profiles(codec, n.pix_fmt).first().map(|s| s.to_string());
        }
    }
    n.color = v.color;
    *v = n;
}

/// Switch the pixel format; the profile follows when the old one doesn't fit.
pub fn set_pix_fmt(v: &mut VideoSettings, pix: PixFmt) {
    v.pix_fmt = pix;
    let list = profiles(v.codec, pix);
    let fits = v.profile.as_deref().map(|p| list.contains(&p)).unwrap_or(list.is_empty());
    if !fits {
        v.profile = list.first().map(|s| s.to_string());
    }
}

/// Switch a ProRes or DNxHR profile; the pixel format follows (4444 needs 4:4:4, HQX 10-bit).
pub fn set_profile(v: &mut VideoSettings, profile: Option<String>) {
    if let Some(p) = profile.as_deref() {
        if !profiles(v.codec, v.pix_fmt).contains(&p) {
            if let Some(f) = pix_fmts(v.codec).into_iter().find(|f| profiles(v.codec, *f).contains(&p)) {
                v.pix_fmt = f;
            }
        }
    }
    v.profile = profile;
}

pub fn set_audio_codec(a: &mut AudioSettings, codec: AudioCodec) {
    if a.codec == codec {
        return;
    }
    let keep = (a.sample_rate, a.channels, a.normalize);
    *a = default_audio(codec);
    (a.sample_rate, a.channels, a.normalize) = keep;
}

// ---------------------------------------------------------------- validation

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Severity {
    /// The export can't run like this.
    Error,
    /// It runs, but probably not what you want.
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    pub text: String,
}

fn err(text: impl Into<String>) -> Issue {
    Issue { severity: Severity::Error, text: text.into() }
}
fn warn(text: impl Into<String>) -> Issue {
    Issue { severity: Severity::Warning, text: text.into() }
}

pub fn has_errors(issues: &[Issue]) -> bool {
    issues.iter().any(|i| i.severity == Severity::Error)
}

/// Everything wrong with `p` for a sequence of format `src`, errors first, in plain words.
pub fn issues(p: &Preset, src: &SourceFormat) -> Vec<Issue> {
    let mut out = Vec::new();
    if p.name.trim().is_empty() {
        out.push(err("The preset needs a name"));
    }
    if let Some(v) = &p.video {
        if !codec_fits(p.container, v.codec) {
            out.push(err(format!("{} can't go in {}", v.codec.label(), p.container.label())));
        }
        if !pix_fmts(v.codec).contains(&v.pix_fmt) {
            out.push(err(format!("{} can't encode {}", v.codec.label(), v.pix_fmt.label())));
        }
        if let Some(pr) = v.profile.as_deref() {
            if let Err(e) = check_profile(v.codec, v.pix_fmt, pr) {
                out.push(err(format!("{}: {e}", v.codec.label())));
            }
        }
        match v.size {
            OutputSize::Exact { width, height } => {
                if width < 16 || height < 16 {
                    out.push(err("The frame size is too small (16 x 16 at least)"));
                }
                if width > 8192 || height > 8192 {
                    out.push(err("The frame size is too big (8192 on a side at most)"));
                }
                let (ax, ay) = v.pix_fmt.alignment();
                if width % ax != 0 || height % ay != 0 {
                    out.push(warn(format!("{} needs an even size: {width} x {height} becomes {} x {}", v.pix_fmt.label(), width / ax * ax, height / ay * ay)));
                }
                let (sa, oa) = (src.width as f64 / src.height.max(1) as f64, width as f64 / height.max(1) as f64);
                if (sa - oa).abs() > 0.01 && v.fit == Fit::Stretch {
                    out.push(warn("Stretch squashes the picture: its shape differs from the sequence"));
                }
            }
            OutputSize::ShortEdge { pixels } | OutputSize::LongEdge { pixels } => {
                if !(16..=8192).contains(&pixels) {
                    out.push(err("The frame size must be between 16 and 8192"));
                }
            }
            OutputSize::Sequence => {}
        }
        if let Some((l, _)) = timing::output_layout(p, src) {
            if v.codec == VideoCodec::H264 && (l.out_w > 4096 || l.out_h > 4096) && v.level.as_deref().map(|x| x < "5.1").unwrap_or(false) {
                out.push(warn(format!("H.264 level {} is too low for {} x {}: pick 5.1 or Auto", v.level.as_deref().unwrap_or(""), l.out_w, l.out_h)));
            }
            if v.codec == VideoCodec::H264Amf && (l.out_w > 4096 || l.out_h > 4096) {
                out.push(err("The AMD encoder can't go above 4096 pixels"));
            }
            if l.out_w > src.width.max(src.height) * 2 && l.out_h > src.height {
                out.push(warn("The output is much bigger than the sequence: it gets upscaled"));
            }
        }
        if let Some(r) = v.rate {
            if r.num == 0 || r.den == 0 {
                out.push(err("The frame rate isn't valid"));
            } else if r.fps() > src.rate.fps() + 0.01 {
                out.push(warn(format!("{:.3} fps is faster than the sequence ({:.3} fps): frames repeat", r.fps(), src.rate.fps()).replace(".000", "")));
            }
        }
        match &v.rate_control {
            RateControl::Crf { crf, max_kbps, .. } => match crf_range(v.codec) {
                Some((lo, hi, _)) if *crf < lo || *crf > hi => out.push(err(format!("Quality must be between {lo} and {hi} for {}", v.codec.label()))),
                None => out.push(err(format!("{} has no quality number: use the encoder default", v.codec.label()))),
                _ => {
                    if *max_kbps == Some(0) {
                        out.push(err("The bitrate cap can't be 0"));
                    }
                }
            },
            RateControl::Bitrate { kbps, max_kbps, .. } | RateControl::TwoPass { kbps, max_kbps } => {
                if !v.codec.has_rate_control() {
                    out.push(err(format!("{} sets its bitrate from the profile", v.codec.label())));
                }
                if *kbps < 100 {
                    out.push(err("The video bitrate is too low (100 kbps at least)"));
                }
                if let Some(m) = max_kbps {
                    if m < kbps {
                        out.push(err("The maximum bitrate is below the target bitrate"));
                    }
                }
                if matches!(v.rate_control, RateControl::TwoPass { .. }) && !v.codec.has_two_pass() {
                    out.push(err(format!("Two-pass needs H.264 or H.265, not {}", v.codec.label())));
                }
            }
            RateControl::Quantizer { .. } | RateControl::Default => {}
        }
        if let Some(k) = v.keyframe_secs {
            if !(k > 0.0 && k <= 60.0) {
                out.push(err("The keyframe interval must be between 0 and 60 seconds"));
            } else if k > 10.0 {
                out.push(warn("Keyframes more than 10 s apart make seeking slow"));
            }
        }
        if v.color.matrix == crate::preset::Matrix::Bt2020 && v.pix_fmt.bit_depth() < 10 {
            out.push(warn("Rec.2020 is usually 10-bit: 8-bit can band"));
        }
        if v.color.range == crate::preset::Range::Full && matches!(p.container, Container::Mp4 | Container::Webm) {
            out.push(warn("Full range: web players and phones expect limited range"));
        }
        if v.codec == VideoCodec::H265 && p.container == Container::Mp4 && v.tag.as_deref() != Some("hvc1") {
            out.push(warn("Without the hvc1 tag Apple players won't open this HEVC file"));
        }
        if v.pix_fmt.has_alpha() && v.codec == VideoCodec::Png && p.container == Container::Png {
            // Fine: transparent stills.
        }
    } else if p.container.has_video() {
        out.push(err(format!("{} needs video settings", p.container.label())));
    }
    if let Some(a) = &p.audio {
        if !audio_codecs(p.container).contains(&a.codec) {
            out.push(err(format!("{} audio can't go in {}", a.codec.label(), p.container.label())));
        }
        if let Some(k) = a.bitrate_kbps {
            if a.codec.has_bitrate() && !(32..=512).contains(&k) {
                out.push(err("The audio bitrate must be between 32 and 512 kbps"));
            }
        }
        if a.codec.has_bitrate() && a.bitrate_kbps.is_none() {
            out.push(warn(format!("No audio bitrate: {} picks its own", a.codec.label())));
        }
        if let Some(sr) = a.sample_rate {
            if a.codec == AudioCodec::Opus && ![48000, 24000, 16000, 12000, 8000].contains(&sr) {
                out.push(warn(format!("Opus runs at 48 kHz: {} kHz becomes 48 kHz", sr as f64 / 1000.0)));
            } else if a.codec == AudioCodec::Mp3 && sr > 48000 {
                out.push(err("MP3 can't go above 48 kHz"));
            } else if a.codec == AudioCodec::Aac && sr > 96000 {
                out.push(err("AAC can't go above 96 kHz"));
            }
        }
        if let Some(c) = a.channels {
            if c == 0 || c > 2 {
                out.push(err("Audio channels must be mono or stereo"));
            }
        }
        if let Some(n) = a.normalize {
            if !(-40.0..=-5.0).contains(&n.lufs) {
                out.push(err("The loudness target must be between -40 and -5 LUFS"));
            }
            if !(-12.0..=0.0).contains(&n.peak_db) {
                out.push(err("The peak ceiling must be between -12 and 0 dB"));
            }
        }
    } else if !p.container.has_video() {
        out.push(err("Audio-only exports need audio settings"));
    }
    if p.audio.is_some() && !p.container.has_audio() {
        out.push(err(format!("{} can't carry audio", p.container.label())));
    }
    if let Err(e) = p.validate() {
        let t = e.to_string();
        let t = t.split_once(": ").map(|x| x.1.to_string()).unwrap_or(t);
        if !out.iter().any(|i| i.severity == Severity::Error) {
            out.push(err(t));
        }
    }
    out.sort_by_key(|i| if i.severity == Severity::Error { 0 } else { 1 });
    out
}

// ---------------------------------------------------------------- estimate

#[derive(Clone, Debug, PartialEq)]
pub struct Estimate {
    pub bytes: u64,
    pub video_kbps: f64,
    pub audio_kbps: f64,
    /// Constant quality: the real size depends on the picture.
    pub rough: bool,
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    /// Frames written (1 for a PNG still).
    pub frames: u64,
}

/// Bits per pixel per frame at a CRF for typical camera footage (x264 CRF 18 1080p30 lands near
/// 10 Mbps); each step of 6 (x264/x265) or 8 (AV1/VP9) halves it.
fn crf_bpp(v: VideoCodec, crf: f32) -> f64 {
    let c = crf as f64;
    match v {
        VideoCodec::H264 | VideoCodec::H264Amf => 0.17 * 2f64.powf((18.0 - c) / 6.0),
        VideoCodec::H265 => 0.075 * 2f64.powf((22.0 - c) / 6.0),
        VideoCodec::Av1 => 0.05 * 2f64.powf((30.0 - c) / 8.0),
        VideoCodec::Vp9 => 0.06 * 2f64.powf((31.0 - c) / 8.0),
        _ => 0.1,
    }
}

/// Bits per pixel per frame of the fixed-rate intermediates (Apple and Avid's published
/// bitrates at 1080p29.97).
fn intermediate_bpp(v: &VideoSettings) -> f64 {
    let mbps = match (v.codec, v.profile.as_deref().unwrap_or("")) {
        (VideoCodec::ProRes, "proxy") => 45.0,
        (VideoCodec::ProRes, "lt") => 102.0,
        (VideoCodec::ProRes, "standard") => 147.0,
        (VideoCodec::ProRes, "4444") => 330.0,
        (VideoCodec::ProRes, "4444xq") => 500.0,
        (VideoCodec::ProRes, _) => 220.0,
        (VideoCodec::Dnxhr, "dnxhr_lb") => 45.0,
        (VideoCodec::Dnxhr, "dnxhr_sq") => 145.0,
        (VideoCodec::Dnxhr, "dnxhr_444") => 440.0,
        (VideoCodec::Dnxhr, _) => 220.0,
        _ => 0.0,
    };
    mbps * 1e6 / (1920.0 * 1080.0 * 29.97)
}

/// Rough output size of `p` for `duration_secs` of a sequence of format `src`.
pub fn estimate(p: &Preset, src: &SourceFormat, duration_secs: f64) -> Estimate {
    let dur = duration_secs.max(0.0);
    let (mut width, mut height, mut rate) = (0, 0, src.rate);
    let mut video_kbps = 0.0;
    let mut rough = false;
    let mut frames = 0u64;
    let mut still_bytes = 0.0;
    if let (Some(v), Some((l, r))) = (&p.video, timing::output_layout(p, src)) {
        (width, height, rate) = (l.out_w, l.out_h, r);
        let px = l.out_w as f64 * l.out_h as f64;
        let fps = r.fps().max(0.001);
        frames = if p.container == Container::Png { 1 } else { (dur * fps).ceil() as u64 };
        match (v.codec, &v.rate_control) {
            (VideoCodec::Png, _) => {
                // PNG of video frames compresses to about half of raw RGB.
                let bpp = if v.pix_fmt.has_alpha() { 4.0 } else { 3.0 };
                still_bytes = px * bpp * 0.5 * frames as f64;
                rough = true;
            }
            (VideoCodec::Gif, _) => {
                still_bytes = px * 0.35 * frames as f64;
                rough = true;
            }
            (_, RateControl::Bitrate { kbps, .. } | RateControl::TwoPass { kbps, .. }) => video_kbps = *kbps as f64,
            (_, RateControl::Crf { crf, max_kbps, .. }) => {
                video_kbps = crf_bpp(v.codec, *crf) * px * fps / 1000.0;
                if v.pix_fmt.bit_depth() > 8 {
                    video_kbps *= 1.1;
                }
                if let Some(m) = max_kbps {
                    video_kbps = video_kbps.min(*m as f64);
                }
                rough = true;
            }
            (_, RateControl::Quantizer { q }) => {
                video_kbps = crf_bpp(v.codec, *q as f32) * px * fps / 1000.0;
                rough = true;
            }
            (VideoCodec::ProRes | VideoCodec::Dnxhr, RateControl::Default) => {
                video_kbps = intermediate_bpp(v) * px * fps / 1000.0;
            }
            (_, RateControl::Default) => {
                video_kbps = crf_bpp(v.codec, crf_range(v.codec).map(|c| c.2).unwrap_or(23.0)) * px * fps / 1000.0;
                rough = true;
            }
        }
    }
    let mut audio_kbps = 0.0;
    if let Some(a) = &p.audio {
        let sr = a.output_rate(src.sample_rate) as f64;
        let ch = a.channels.unwrap_or(src.channels).clamp(1, 2) as f64;
        audio_kbps = match a.codec {
            AudioCodec::Pcm16 => sr * ch * 16.0 / 1000.0,
            AudioCodec::Pcm24 => sr * ch * 24.0 / 1000.0,
            AudioCodec::Flac => {
                rough = true;
                sr * ch * 24.0 / 1000.0 * 0.55
            }
            _ => a.bitrate_kbps.unwrap_or(160) as f64,
        };
    }
    let bytes = ((video_kbps + audio_kbps) * 1000.0 / 8.0 * dur + still_bytes) as u64;
    Estimate { bytes, video_kbps, audio_kbps, rough, width, height, rate, frames }
}

/// "1.2 GB", "84 MB", "512 KB".
pub fn format_bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else {
        format!("{:.0} KB", (b / 1e3).max(1.0))
    }
}

// ---------------------------------------------------------------- summary

fn fps_text(r: Rate) -> String {
    let f = r.fps();
    if (f - f.round()).abs() < 0.001 { format!("{}", f.round() as i64) } else { format!("{f:.3}") }
}

/// One line describing what `p` makes on a sequence of format `src`, for the queue.
pub fn summary(p: &Preset, src: &SourceFormat) -> String {
    let mut parts = Vec::new();
    if let (Some(v), Some((l, r))) = (&p.video, timing::output_layout(p, src)) {
        let mut s = format!("{} {}x{} {} fps", v.codec.label(), l.out_w, l.out_h, fps_text(r));
        match &v.rate_control {
            RateControl::Crf { crf, .. } => s.push_str(&format!(" CRF {crf}")),
            RateControl::Bitrate { kbps, .. } => s.push_str(&format!(" {:.1} Mbps", *kbps as f64 / 1000.0)),
            RateControl::TwoPass { kbps, .. } => s.push_str(&format!(" 2-pass {:.1} Mbps", *kbps as f64 / 1000.0)),
            RateControl::Quantizer { q } => s.push_str(&format!(" q{q}")),
            RateControl::Default => {
                if let Some(pr) = v.profile.as_deref() {
                    s.push_str(&format!(" {}", profile_label(pr)));
                }
            }
        }
        if v.pix_fmt.bit_depth() > 8 {
            s.push_str(" 10-bit");
        }
        parts.push(s);
    }
    if let Some(a) = &p.audio {
        let mut s = a.codec.label().to_string();
        if let (true, Some(k)) = (a.codec.has_bitrate(), a.bitrate_kbps) {
            s.push_str(&format!(" {k}k"));
        }
        if let Some(sr) = a.sample_rate {
            s.push_str(&format!(" {} kHz", sr as f64 / 1000.0));
        }
        if let Some(n) = a.normalize {
            s.push_str(&format!(" {} LUFS", n.lufs));
        }
        parts.push(s);
    }
    parts.push(p.container.extension().to_uppercase());
    parts.join(", ")
}

// ---------------------------------------------------------------- file names

/// Values for the file name tokens.
#[derive(Clone, Debug, Default)]
pub struct NameTokens {
    pub sequence: String,
    pub preset: String,
    pub width: u32,
    pub height: u32,
    pub fps: String,
    pub codec: String,
    /// `YYYY-MM-DD` and `HH-MM`.
    pub date: String,
    pub time: String,
}

/// Tokens the file name field understands.
pub const TOKENS: [&str; 8] = ["{sequence}", "{preset}", "{date}", "{time}", "{width}", "{height}", "{fps}", "{codec}"];

/// Expand the tokens in `template` and drop characters Windows won't take in a file name.
pub fn expand_name(template: &str, t: &NameTokens) -> String {
    let s = template
        .replace("{sequence}", &t.sequence)
        .replace("{preset}", &t.preset)
        .replace("{date}", &t.date)
        .replace("{time}", &t.time)
        .replace("{width}", &t.width.to_string())
        .replace("{height}", &t.height.to_string())
        .replace("{fps}", &t.fps)
        .replace("{codec}", &t.codec);
    let clean: String = s.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { ' ' } else { c }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean.trim_end_matches('.').trim().to_string();
    if clean.is_empty() { "Export".into() } else { clean }
}

/// Tokens for `p` on a sequence named `seq` of format `src`, at local time `now` (seconds since
/// the Unix epoch, plus the UTC offset in seconds).
pub fn tokens_for(p: &Preset, seq: &str, src: &SourceFormat, now_secs: i64) -> NameTokens {
    let (w, h, rate) = timing::output_layout(p, src).map(|(l, r)| (l.out_w, l.out_h, r)).unwrap_or((0, 0, src.rate));
    let days = now_secs.div_euclid(86_400);
    let secs = now_secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    NameTokens {
        sequence: seq.to_string(),
        preset: p.name.clone(),
        width: w,
        height: h,
        fps: fps_text(rate),
        codec: p.video.as_ref().map(|v| v.codec.label().to_string()).or_else(|| p.audio.as_ref().map(|a| a.codec.label().to_string())).unwrap_or_default(),
        date: format!("{y:04}-{m:02}-{d:02}"),
        time: format!("{:02}-{:02}", secs / 3600, (secs / 60) % 60),
    }
}

/// Days since 1970-01-01 to (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---------------------------------------------------------------- my presets

/// An id for a new user preset named `name` that no preset in `list` has.
pub fn unique_id(list: &[Preset], name: &str) -> String {
    let slug: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let slug = slug.split('_').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("_");
    let base = format!("my_{}", if slug.is_empty() { "preset" } else { &slug });
    if !list.iter().any(|p| p.id == base) {
        return base;
    }
    (2..).map(|n| format!("{base}_{n}")).find(|id| !list.iter().any(|p| &p.id == id)).unwrap()
}

/// Save `p` as a user preset named `name`: replaces the user preset with that name, else adds a
/// new one. Returns its id.
pub fn save_user(list: &mut Vec<Preset>, p: &Preset, name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the preset a name".into());
    }
    let mut q = p.clone();
    q.name = name.to_string();
    q.group = MY_GROUP.to_string();
    q.validate().map_err(|e| e.to_string())?;
    if let Some(existing) = list.iter_mut().find(|x| is_user(x) && x.name.eq_ignore_ascii_case(name)) {
        q.id = existing.id.clone();
        *existing = q;
        return Ok(existing.id.clone());
    }
    if list.iter().any(|x| !is_user(x) && x.name.eq_ignore_ascii_case(name)) {
        return Err(format!("\"{name}\" is a built-in preset: pick another name"));
    }
    q.id = unique_id(list, name);
    let id = q.id.clone();
    list.push(q);
    Ok(id)
}

/// Rename a user preset. Built-in presets can't be renamed.
pub fn rename_user(list: &mut [Preset], id: &str, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the preset a name".into());
    }
    if list.iter().any(|x| x.id != id && x.name.eq_ignore_ascii_case(name)) {
        return Err(format!("There's already a preset called \"{name}\""));
    }
    let p = list.iter_mut().find(|p| p.id == id).ok_or_else(|| format!("no preset {id}"))?;
    if !is_user(p) {
        return Err("Built-in presets can't be renamed: save a copy under My Presets".into());
    }
    p.name = name.to_string();
    Ok(())
}

/// Delete a user preset. Built-in presets can't be deleted (they'd come back on the next start).
pub fn delete_user(list: &mut Vec<Preset>, id: &str) -> Result<(), String> {
    let i = list.iter().position(|p| p.id == id).ok_or_else(|| format!("no preset {id}"))?;
    if !is_user(&list[i]) {
        return Err("Built-in presets can't be deleted".into());
    }
    list.remove(i);
    Ok(())
}

/// Common loudness targets: (LUFS, what for).
pub const LOUDNESS_TARGETS: [(f64, &str); 5] = [(-14.0, "Streaming / social"), (-16.0, "Podcast"), (-19.0, "Mobile podcast (mono)"), (-23.0, "Broadcast (EBU R128)"), (-24.0, "Broadcast (ATSC A/85)")];

pub fn default_normalize() -> LoudnessTarget {
    LoudnessTarget::new(-14.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::{Matrix, builtin, find};

    fn src() -> SourceFormat {
        SourceFormat { width: 1920, height: 1080, rate: Rate::FPS_30, sample_rate: 48000, channels: 2 }
    }

    #[test]
    fn every_offered_combination_validates() {
        // Whatever the menus offer, together, must pass `validate`.
        for c in Container::ALL {
            let mut p = find(&builtin(), "youtube_1080p").unwrap().clone();
            set_container(&mut p, c);
            p.validate().unwrap_or_else(|e| panic!("{c:?}: {e}"));
            assert!(!has_errors(&issues(&p, &src())), "{c:?}: {:?}", issues(&p, &src()));
            for vc in video_codecs(c) {
                let mut q = p.clone();
                set_video_codec(q.video.as_mut().unwrap(), vc);
                for f in pix_fmts(vc) {
                    let mut r = q.clone();
                    set_pix_fmt(r.video.as_mut().unwrap(), f);
                    r.validate().unwrap_or_else(|e| panic!("{c:?} {vc:?} {f:?}: {e}"));
                    for pr in profiles(vc, f) {
                        let mut t = r.clone();
                        set_profile(t.video.as_mut().unwrap(), Some(pr.into()));
                        t.validate().unwrap_or_else(|e| panic!("{c:?} {vc:?} {f:?} {pr}: {e}"));
                    }
                }
            }
            for ac in audio_codecs(c) {
                let mut q = p.clone();
                set_audio_codec(q.audio.as_mut().unwrap(), ac);
                q.validate().unwrap_or_else(|e| panic!("{c:?} {ac:?}: {e}"));
            }
        }
    }

    #[test]
    fn container_switch_keeps_what_fits() {
        let mut p = find(&builtin(), "youtube_1080p").unwrap().clone();
        set_container(&mut p, Container::Mkv);
        assert_eq!(p.video.as_ref().unwrap().codec, VideoCodec::H264, "H.264 fits MKV, so it stays");
        assert!(!p.faststart);
        set_container(&mut p, Container::Webm);
        assert_eq!(p.video.as_ref().unwrap().codec, VideoCodec::Vp9);
        assert_eq!(p.audio.as_ref().unwrap().codec, AudioCodec::Opus);
        assert_eq!(p.video.as_ref().unwrap().size, OutputSize::ShortEdge { pixels: 1080 }, "size survives a codec change");
        set_container(&mut p, Container::Wav);
        assert!(p.video.is_none());
        assert_eq!(p.audio.as_ref().unwrap().codec, AudioCodec::Pcm24);
        set_container(&mut p, Container::Gif);
        assert!(p.audio.is_none());
        assert_eq!(p.video.as_ref().unwrap().pix_fmt, PixFmt::Pal8);
        set_container(&mut p, Container::Mov);
        assert_eq!(p.video.as_ref().unwrap().codec, VideoCodec::H264);
        assert!(p.audio.is_some(), "a video container gets audio back");
    }

    #[test]
    fn codec_switch_follows_bit_depth_and_profiles() {
        let mut v = default_video(VideoCodec::H265);
        set_pix_fmt(&mut v, PixFmt::Yuv420p10);
        assert_eq!(v.profile.as_deref(), Some("main10"));
        set_video_codec(&mut v, VideoCodec::ProRes);
        assert_eq!(v.pix_fmt, PixFmt::Yuv422p10);
        assert_eq!(v.profile.as_deref(), Some("hq"));
        assert_eq!(v.rate_control, RateControl::Default);
        set_profile(&mut v, Some("4444".into()));
        assert_eq!(v.pix_fmt, PixFmt::Yuv444p10, "4444 needs 4:4:4");
        set_video_codec(&mut v, VideoCodec::Dnxhr);
        assert_eq!(v.pix_fmt, PixFmt::Yuv444p10);
        assert_eq!(v.profile.as_deref(), Some("dnxhr_444"));
        set_profile(&mut v, Some("dnxhr_sq".into()));
        assert_eq!(v.pix_fmt, PixFmt::Yuv422p);
        // 10-bit H.264 needs High 10.
        let mut v = default_video(VideoCodec::H264);
        assert_eq!(v.profile.as_deref(), Some("high"));
        set_pix_fmt(&mut v, PixFmt::Yuv420p10);
        assert_eq!(v.profile.as_deref(), Some("high10"));
        // A bitrate choice survives a codec change; two-pass turns into one pass for AV1.
        v.rate_control = RateControl::TwoPass { kbps: 8000, max_kbps: None };
        set_video_codec(&mut v, VideoCodec::Av1);
        assert_eq!(v.rate_control, RateControl::Bitrate { kbps: 8000, max_kbps: None, buffer_kbps: None });
        assert_eq!(v.pix_fmt, PixFmt::Yuv420p10, "10-bit carried over");
    }

    #[test]
    fn impossible_combinations_are_explained() {
        let mut p = find(&builtin(), "youtube_1080p").unwrap().clone();
        p.video.as_mut().unwrap().codec = VideoCodec::ProRes;
        let i = issues(&p, &src());
        assert!(has_errors(&i));
        assert!(i[0].text.contains("ProRes can't go in MP4"), "{i:?}");

        let mut p = find(&builtin(), "youtube_1080p").unwrap().clone();
        p.video.as_mut().unwrap().pix_fmt = PixFmt::Yuv420p10;
        let i = issues(&p, &src());
        assert!(i.iter().any(|x| x.severity == Severity::Error && x.text.contains("High")), "profile mismatch: {i:?}");

        let mut p = find(&builtin(), "youtube_1080p").unwrap().clone();
        p.video.as_mut().unwrap().codec = VideoCodec::Av1;
        p.video.as_mut().unwrap().profile = None;
        p.video.as_mut().unwrap().rate_control = RateControl::TwoPass { kbps: 5000, max_kbps: None };
        assert!(issues(&p, &src()).iter().any(|x| x.text.contains("Two-pass")));
        assert!(p.validate().is_err());

        let mut p = find(&builtin(), "youtube_1080p").unwrap().clone();
        p.video.as_mut().unwrap().rate_control = RateControl::Bitrate { kbps: 8000, max_kbps: Some(4000), buffer_kbps: None };
        assert!(issues(&p, &src()).iter().any(|x| x.text.contains("maximum bitrate")));

        let mut p = find(&builtin(), "youtube_1080p").unwrap().clone();
        p.video.as_mut().unwrap().size = OutputSize::Exact { width: 1081, height: 1920 };
        let i = issues(&p, &src());
        assert!(!has_errors(&i));
        assert!(i.iter().any(|x| x.text.contains("1080 x 1920")), "{i:?}");

        let mut p = find(&builtin(), "mp3").unwrap().clone();
        p.audio.as_mut().unwrap().sample_rate = Some(96000);
        assert!(has_errors(&issues(&p, &src())));

        let mut p = find(&builtin(), "aac").unwrap().clone();
        p.audio.as_mut().unwrap().normalize = Some(LoudnessTarget::new(-60.0));
        assert!(has_errors(&issues(&p, &src())));

        let mut p = find(&builtin(), "youtube_1080p").unwrap().clone();
        p.video.as_mut().unwrap().color.matrix = Matrix::Bt2020;
        assert!(issues(&p, &src()).iter().any(|x| x.severity == Severity::Warning && x.text.contains("Rec.2020")));
    }

    #[test]
    fn builtins_have_no_errors() {
        for p in builtin() {
            let i = issues(&p, &src());
            assert!(!has_errors(&i), "{}: {i:?}", p.id);
        }
    }

    #[test]
    fn estimates_are_in_the_right_ballpark() {
        // A minute of YouTube 1080p (CRF 18 H.264 + AAC 320k): tens of MB, not KB or GB.
        let list = builtin();
        let p = find(&list, "youtube_1080p").unwrap();
        let e = estimate(p, &src(), 60.0);
        assert!(e.rough);
        assert!((50_000_000..150_000_000).contains(&e.bytes), "{}", format_bytes(e.bytes));
        assert_eq!((e.width, e.height), (1920, 1080));
        assert_eq!(e.frames, 1800);
        // Bitrate mode is exact: 8 Mbps + 320 kbps for 10 s.
        let mut q = p.clone();
        q.video.as_mut().unwrap().rate_control = RateControl::Bitrate { kbps: 8000, max_kbps: None, buffer_kbps: None };
        let e = estimate(&q, &src(), 10.0);
        assert!(!e.rough);
        assert_eq!(e.bytes, 10_400_000);
        // ProRes HQ at 1080p30 is about 220 Mbps.
        let e = estimate(find(&builtin(), "prores_422_hq").unwrap(), &src(), 1.0);
        assert!((e.video_kbps - 220_000.0).abs() < 2000.0, "{}", e.video_kbps);
        // Higher CRF, smaller file.
        let mut a = p.clone();
        let mut b = p.clone();
        a.video.as_mut().unwrap().rate_control = RateControl::Crf { crf: 20.0, max_kbps: None, buffer_kbps: None };
        b.video.as_mut().unwrap().rate_control = RateControl::Crf { crf: 26.0, max_kbps: None, buffer_kbps: None };
        assert!(estimate(&a, &src(), 10.0).bytes > estimate(&b, &src(), 10.0).bytes * 18 / 10);
        // WAV: exact PCM size.
        let e = estimate(find(&builtin(), "wav").unwrap(), &src(), 10.0);
        assert_eq!(e.bytes, 48000 * 2 * 3 * 10);
        // One PNG still is one frame.
        assert_eq!(estimate(find(&builtin(), "png_still").unwrap(), &src(), 10.0).frames, 1);
    }

    #[test]
    fn quality_words_follow_the_number() {
        assert_eq!(quality_label(VideoCodec::H264, 18.0), "Visually lossless");
        assert_eq!(quality_label(VideoCodec::H264, 23.0), "Good, smaller file");
        assert_eq!(quality_label(VideoCodec::H265, 26.0), "High quality");
        assert_eq!(quality_label(VideoCodec::H264, 40.0), "Low, small file");
    }

    #[test]
    fn names_expand_tokens() {
        let list = builtin();
        let p = find(&list, "tiktok").unwrap();
        // 2026-12-09 14:05 UTC.
        let now = 1_796_825_100;
        let t = tokens_for(p, "Game 3: Recap", &src(), now);
        assert_eq!(t.date, "2026-12-09");
        assert_eq!(t.time, "14-05");
        assert_eq!(expand_name("{sequence} {width}x{height} {date}", &t), "Game 3 Recap 1080x1920 2026-12-09");
        assert_eq!(expand_name("{preset}_{fps}fps", &t), "TikTok 1080x1920_30fps");
        assert_eq!(expand_name("  ", &t), "Export");
        assert_eq!(expand_name("{codec}", &t), "H.264");
    }

    #[test]
    fn my_presets_save_rename_delete() {
        let mut list = builtin();
        let mut p = find(&list, "youtube_1080p").unwrap().clone();
        p.video.as_mut().unwrap().rate_control = RateControl::Crf { crf: 26.0, max_kbps: None, buffer_kbps: None };
        let id = save_user(&mut list, &p, "Small YouTube").unwrap();
        assert_eq!(id, "my_small_youtube");
        let saved = find(&list, &id).unwrap();
        assert_eq!(saved.group, MY_GROUP);
        assert_eq!(saved.video, p.video);
        // Saving under the same name replaces it.
        p.video.as_mut().unwrap().rate_control = RateControl::Crf { crf: 28.0, max_kbps: None, buffer_kbps: None };
        assert_eq!(save_user(&mut list, &p, "small youtube").unwrap(), id);
        assert_eq!(list.iter().filter(|x| is_user(x)).count(), 1);
        // A built-in name is refused, and so is an empty one.
        assert!(save_user(&mut list, &p, "TikTok 1080x1920").is_err());
        assert!(save_user(&mut list, &p, "  ").is_err());
        // An invalid preset isn't saved.
        let mut bad = p.clone();
        bad.container = Container::Wav;
        assert!(save_user(&mut list, &bad, "Bad").is_err());
        rename_user(&mut list, &id, "Tiny YouTube").unwrap();
        assert_eq!(find(&list, &id).unwrap().name, "Tiny YouTube");
        assert!(rename_user(&mut list, "tiktok", "Mine").is_err());
        assert!(rename_user(&mut list, &id, "TikTok 1080x1920").is_err());
        assert!(delete_user(&mut list, "tiktok").is_err());
        delete_user(&mut list, &id).unwrap();
        assert!(find(&list, &id).is_none());
        // Ids never collide.
        let mut list = builtin();
        let a = save_user(&mut list, &p, "A b").unwrap();
        list.iter_mut().find(|x| x.id == a).unwrap().name = "renamed".into();
        let b = save_user(&mut list, &p, "A b").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn user_presets_persist_through_load_or_init() {
        let dir = std::env::temp_dir().join(format!("razor-export-custom-{}", std::process::id()));
        let path = dir.join("presets.json");
        let _ = std::fs::remove_dir_all(&dir);
        let mut list = crate::preset::load_or_init(&path).unwrap();
        let mut p = find(&list, "youtube_1080p").unwrap().clone();
        set_container(&mut p, Container::Mkv);
        set_video_codec(p.video.as_mut().unwrap(), VideoCodec::H265);
        p.audio.as_mut().unwrap().normalize = Some(LoudnessTarget::new(-16.0));
        let id = save_user(&mut list, &p, "HEVC MKV").unwrap();
        crate::preset::save(&path, &list).unwrap();
        let back = crate::preset::load_or_init(&path).unwrap();
        let q = find(&back, &id).unwrap();
        assert_eq!(q.container, Container::Mkv);
        assert_eq!(q.video.as_ref().unwrap().codec, VideoCodec::H265);
        assert_eq!(q.audio.as_ref().unwrap().normalize, Some(LoudnessTarget::new(-16.0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn summaries_read_well() {
        let s = summary(find(&builtin(), "youtube_1080p").unwrap(), &src());
        assert_eq!(s, "H.264 1920x1080 30 fps CRF 18, AAC 320k 48 kHz, MP4");
        let s = summary(find(&builtin(), "prores_422_hq").unwrap(), &src());
        assert_eq!(s, "Apple ProRes 1920x1080 30 fps 422 HQ 10-bit, PCM 24-bit, MOV");
    }
}
