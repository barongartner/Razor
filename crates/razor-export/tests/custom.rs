//! Custom export settings end to end: every new codec, container, two-pass and loudness
//! normalization go through real FFmpeg, then the files are probed and checked against what
//! the settings asked for.

use razor_core::{Rate, Time, TimeRange};
use razor_export::custom::{self, set_container, set_pix_fmt, set_profile, set_video_codec};
use razor_export::decode::decode_audio;
use razor_export::export::{CancelToken, ExportRequest, export};
use razor_export::loudness::Meter;
use razor_export::preset::{self, AudioCodec, ColorTags, Container, LoudnessTarget, Matrix, OutputSize, PixFmt, Preset, Range, RateControl, VideoCodec};
use razor_export::testkit::{TestPattern, ToneRenderer};
use razor_export::timing::SourceFormat;
use razor_export::verify::{self, VerifyOptions};
use std::path::PathBuf;

fn out_dir() -> PathBuf {
    let root = std::env::var("RAZOR_TEST_MEDIA").unwrap_or_else(|_| r"F:\Space\Razor\TestMedia".into());
    let d = PathBuf::from(root).join("export").join("custom");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn seq() -> SourceFormat {
    SourceFormat { width: 320, height: 240, rate: Rate::FPS_30, sample_rate: 48000, channels: 2 }
}

fn base() -> Preset {
    preset::find(&preset::builtin(), "youtube_1080p").unwrap().clone()
}

fn run(p: &Preset, name: &str, secs: f64, audio: &mut ToneRenderer) -> (ExportRequest, razor_export::ExportReport) {
    p.validate().unwrap_or_else(|e| panic!("{name}: {e}"));
    let req = ExportRequest {
        preset: p.clone(),
        output: out_dir().join(p.file_name(name)),
        range: TimeRange::new(Time::ZERO, Time::from_secs(secs)),
        source: seq(),
        verify: Some(VerifyOptions::default()),
    };
    let mut v = TestPattern::new(Rate::FPS_30);
    let a = if p.audio.is_some() { Some(audio as &mut dyn razor_export::AudioRenderer) } else { None };
    let video = if p.video.is_some() { Some(&mut v as &mut dyn razor_export::FrameRenderer) } else { None };
    let r = export(&req, video, a, &CancelToken::new(), &mut |_| {}).unwrap_or_else(|e| panic!("{name}: {e:#}"));
    if let Some(ver) = &r.verify {
        assert!(ver.ok, "{name}: {:?}", ver.problems);
    }
    (req, r)
}

#[test]
fn hevc_720p_crf_mkv() {
    let mut p = base();
    set_container(&mut p, Container::Mkv);
    let v = p.video.as_mut().unwrap();
    set_video_codec(v, VideoCodec::H265);
    v.size = OutputSize::Exact { width: 1280, height: 720 };
    v.rate_control = RateControl::Crf { crf: 26.0, max_kbps: None, buffer_kbps: None };
    v.speed = Some("ultrafast".into());
    v.keyframe_secs = Some(1.0);
    v.level = Some("4.1".into());
    let (req, _) = run(&p, "HEVC 720p CRF26", 1.0, &mut ToneRenderer::sine(48000, 2));
    let pr = verify::probe(&req.output).unwrap();
    let vs = pr.video().unwrap();
    assert_eq!(pr.container, "matroska,webm");
    assert_eq!(vs.codec, "hevc");
    assert_eq!((vs.width, vs.height), (1280, 720));
    assert_eq!(pr.audio().unwrap().codec, "aac");
}

#[test]
fn vp9_opus_webm_and_av1_webm() {
    for (codec, name) in [(VideoCodec::Vp9, "vp9"), (VideoCodec::Av1, "av1")] {
        if !custom::video_available(codec) || !custom::audio_available(AudioCodec::Opus) {
            eprintln!("skipping {name}: not in this FFmpeg build");
            continue;
        }
        let mut p = base();
        set_container(&mut p, Container::Webm);
        set_video_codec(p.video.as_mut().unwrap(), codec);
        p.video.as_mut().unwrap().size = OutputSize::Sequence;
        if codec == VideoCodec::Vp9 {
            p.video.as_mut().unwrap().speed = Some("5".into());
        }
        // 44.1 kHz sequence: Opus resamples to 48 kHz.
        let mut tone = ToneRenderer::sine(48000, 2);
        let (req, _) = run(&p, &format!("WebM {name}"), 1.0, &mut tone);
        let pr = verify::probe(&req.output).unwrap();
        assert_eq!(pr.video().unwrap().codec, name);
        assert_eq!(pr.audio().unwrap().codec, "opus");
        assert_eq!(pr.audio().unwrap().sample_rate, 48000);
    }
}

#[test]
fn dnxhr_and_prores_4444_mov() {
    if custom::video_available(VideoCodec::Dnxhr) {
        let mut p = base();
        set_container(&mut p, Container::Mov);
        set_video_codec(p.video.as_mut().unwrap(), VideoCodec::Dnxhr);
        p.video.as_mut().unwrap().size = OutputSize::Sequence;
        set_profile(p.video.as_mut().unwrap(), Some("dnxhr_hqx".into()));
        assert_eq!(p.video.as_ref().unwrap().pix_fmt, PixFmt::Yuv422p10);
        set_container(&mut p, Container::Mov);
        let audio = p.audio.as_mut().unwrap();
        custom::set_audio_codec(audio, AudioCodec::Pcm24);
        let (req, _) = run(&p, "DNxHR HQX", 0.5, &mut ToneRenderer::sine(48000, 2));
        let pr = verify::probe(&req.output).unwrap();
        let vs = pr.video().unwrap();
        assert_eq!(vs.codec, "dnxhd");
        assert_eq!(vs.pix_fmt, "yuv422p10le");
        assert_eq!(pr.audio().unwrap().codec, "pcm_s24le");
    }
    let mut p = base();
    set_container(&mut p, Container::Mov);
    set_video_codec(p.video.as_mut().unwrap(), VideoCodec::ProRes);
    p.video.as_mut().unwrap().size = OutputSize::Sequence;
    set_profile(p.video.as_mut().unwrap(), Some("4444".into()));
    let (req, _) = run(&p, "ProRes 4444", 0.5, &mut ToneRenderer::sine(48000, 2));
    let vs = verify::probe(&req.output).unwrap().video().unwrap().clone();
    assert_eq!(vs.codec, "prores");
    // The ProRes decoder reports 4444 as 12-bit.
    assert!(vs.pix_fmt.starts_with("yuv444p"), "{}", vs.pix_fmt);
}

#[test]
fn color_tags_and_ten_bit_h264() {
    let mut p = base();
    let v = p.video.as_mut().unwrap();
    v.size = OutputSize::Sequence;
    v.speed = Some("ultrafast".into());
    v.level = None;
    set_pix_fmt(v, PixFmt::Yuv420p10);
    v.color = ColorTags { matrix: Matrix::Bt2020, range: Range::Full };
    let (req, _) = run(&p, "H264 10bit 2020 full", 0.5, &mut ToneRenderer::sine(48000, 2));
    let vs = verify::probe(&req.output).unwrap().video().unwrap().clone();
    assert_eq!(vs.pix_fmt, "yuv420p10le");
    assert_eq!(vs.color_space, "bt2020nc");
    assert_eq!(vs.color_range, "pc");
}

#[test]
fn two_pass_hits_the_bitrate() {
    for codec in [VideoCodec::H264, VideoCodec::H265] {
        let mut p = base();
        let v = p.video.as_mut().unwrap();
        set_video_codec(v, codec);
        v.size = OutputSize::Sequence;
        v.speed = Some("ultrafast".into());
        v.level = None;
        v.rate_control = RateControl::TwoPass { kbps: 600, max_kbps: None };
        p.audio = None;
        let (req, r) = run(&p, &format!("Two pass {codec:?}"), 4.0, &mut ToneRenderer::sine(48000, 2));
        assert!(r.two_pass);
        let pr = verify::probe(&req.output).unwrap();
        let kbps = pr.size_bytes as f64 * 8.0 / 1000.0 / 4.0;
        eprintln!("{codec:?} two-pass: {kbps:.0} kbps for a 600 kbps target");
        assert!((400.0..800.0).contains(&kbps), "{codec:?}: {kbps} kbps");
        // The statistics files are gone.
        let stats = razor_export::export::stats_path(&req.output);
        let dir = stats.parent().unwrap();
        let stem = stats.file_name().unwrap().to_string_lossy().into_owned();
        let left: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(&stem) || n.contains(".pass1.")).collect();
        assert!(left.is_empty(), "left behind: {left:?}");
    }
}

#[test]
fn loudness_normalization_lands_on_target() {
    for (container, codec) in [(Container::Wav, AudioCodec::Pcm24), (Container::Flac, AudioCodec::Flac)] {
        let mut p = base();
        set_container(&mut p, container);
        let a = p.audio.as_mut().unwrap();
        assert_eq!(a.codec, codec);
        a.normalize = Some(LoudnessTarget::new(-16.0));
        // 440 Hz at 0.2 amplitude is about -17 LUFS: quiet sine, so the gain is small and positive.
        let mut tone = ToneRenderer::sine(48000, 2);
        tone.amp = 0.05;
        let (req, r) = run(&p, &format!("Normalized {container:?}"), 5.0, &mut tone);
        let n = r.loudness.expect("normalization report");
        eprintln!("{container:?}: measured {:.2} LUFS, gain {:+.2} dB", n.measured_lufs, n.gain_db);
        assert!(n.gain_db > 5.0);
        let au = decode_audio(&req.output).unwrap();
        let mut m = Meter::new(au.sample_rate, au.channels as usize);
        m.add(&au.samples);
        assert!((m.integrated() + 16.0).abs() < 0.3, "{container:?}: {} LUFS", m.integrated());
    }
}
