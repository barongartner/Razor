//! End-to-end export tests with synthetic renderers: real FFmpeg encodes into
//! F:\Space\Razor\TestMedia\export, then the files are probed and decoded.

use razor_core::{Rate, Time, TimeRange};
use razor_export::decode::{VideoReader, decode_audio};
use razor_export::export::{CancelToken, ExportRequest, Stage, export};
use razor_export::preset::{self, Container, Fit, OutputSize, Preset, RateControl, VideoCodec};
use razor_export::testkit::{TestPattern, ToneRenderer, body_luma, onset, read_code};
use razor_export::timing::{SourceFormat, Timing};
use razor_export::verify::{self, VerifyOptions};
use std::path::PathBuf;

fn out_dir(name: &str) -> PathBuf {
    // RAZOR_TEST_MEDIA moves it (the helper runs these tests against its FFmpeg 7.1 too).
    let root = std::env::var("RAZOR_TEST_MEDIA").unwrap_or_else(|_| r"F:\Space\Razor\TestMedia".into());
    let d = PathBuf::from(root).join("export").join(name);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn seq() -> SourceFormat {
    SourceFormat { width: 320, height: 240, rate: Rate::FPS_30, sample_rate: 48000, channels: 2 }
}

/// A builtin preset made cheap for tests: fastest encoder speed, sizes scaled down 6x.
fn fast(id: &str) -> Preset {
    let mut p = preset::find(&preset::builtin(), id).unwrap().clone();
    if let Some(v) = &mut p.video {
        match v.codec {
            VideoCodec::H264 | VideoCodec::H265 => v.speed = Some("ultrafast".into()),
            // Keep the shipped speed: SVT-AV1 M10 and up makes visibly broken frames (verification
            // caught frame 7 at 21 dB with speed 12).
            VideoCodec::Av1 => {}
            _ => {}
        }
        v.size = match v.size {
            OutputSize::Exact { width, height } => OutputSize::Exact { width: width / 6 / 2 * 2, height: height / 6 / 2 * 2 },
            OutputSize::ShortEdge { pixels } => OutputSize::ShortEdge { pixels: pixels / 6 / 2 * 2 },
            OutputSize::LongEdge { pixels } => OutputSize::LongEdge { pixels: pixels / 2 },
            s => s,
        };
        // Level limits don't make sense at test sizes.
        v.level = None;
    }
    p
}

fn request(p: Preset, name: &str, secs: f64) -> ExportRequest {
    let file = out_dir("pipeline").join(p.file_name(name));
    ExportRequest {
        preset: p,
        output: file,
        range: TimeRange::new(Time::ZERO, Time::from_secs(secs)),
        source: seq(),
        verify: Some(VerifyOptions::default()),
    }
}

fn run(req: &ExportRequest, video: &mut TestPattern, audio: Option<&mut ToneRenderer>) -> razor_export::ExportReport {
    let mut stages = Vec::new();
    let r = export(req, Some(video), audio.map(|a| a as &mut dyn razor_export::AudioRenderer), &CancelToken::new(), &mut |p| {
        if stages.last() != Some(&p.stage) {
            stages.push(p.stage);
        }
    })
    .unwrap_or_else(|e| panic!("{}: {e:#}", req.preset.id));
    assert_eq!(stages.first(), Some(&Stage::Preparing));
    assert_eq!(stages.last(), Some(&Stage::Done));
    r
}

#[test]
fn exact_frames_and_timestamps() {
    let req = request(fast("youtube_1080p"), "Exact Frames", 2.0);
    let mut v = TestPattern::new(Rate::FPS_30);
    let mut a = ToneRenderer::sine(48000, 2);
    let r = run(&req, &mut v, Some(&mut a));
    assert_eq!(r.frames, 60);
    assert_eq!(r.samples, 96000);
    let ver = r.verify.as_ref().unwrap();
    assert!(ver.ok, "{:?}", ver.problems);
    assert_eq!(ver.probe.video().unwrap().packets, 60);
    // Every frame is the right one at the right time.
    let mut rd = VideoReader::open(&req.output).unwrap();
    let (w, h) = (rd.width, rd.height);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let mut k = 0;
    while let Some(t) = rd.next().unwrap() {
        rd.to_rgba(w, h, &mut buf, w as usize * 4).unwrap();
        assert_eq!(read_code(&buf, w as usize * 4, w, h), k, "frame {k}");
        assert!((t - k as f64 / 30.0).abs() < 1e-3, "frame {k} at {t}");
        k += 1;
    }
    assert_eq!(k, 60);
}

#[test]
fn av_sync_beep_on_flash_frame() {
    // Range starts at 1 s, so the flash at sequence frame 75 (2.5 s) is output frame 45 (1.5 s).
    let mut p = fast("youtube_1080p");
    p.id = "sync".into();
    let mut req = request(p, "AV Sync", 0.0);
    req.range = TimeRange::new(Time::from_secs(1.0), Time::from_secs(3.0));
    let mut v = TestPattern::new(Rate::FPS_30);
    v.flash = vec![75];
    let mut a = ToneRenderer::beeps(48000, 2, vec![(Time::from_frames(75, Rate::FPS_30), Time::from_millis(100))]);
    let r = run(&req, &mut v, Some(&mut a));
    assert!(r.verify.as_ref().unwrap().ok, "{:?}", r.verify.unwrap().problems);
    let mut rd = VideoReader::open(&req.output).unwrap();
    let (w, h) = (rd.width, rd.height);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let mut flash_t = None;
    while let Some(t) = rd.next().unwrap() {
        rd.to_rgba(w, h, &mut buf, w as usize * 4).unwrap();
        if body_luma(&buf, w as usize * 4, w, h) > 240.0 {
            flash_t = Some(t);
            break;
        }
    }
    let flash_t = flash_t.expect("no flash frame");
    assert!((flash_t - 1.5).abs() < 1e-3, "flash at {flash_t}");
    let au = decode_audio(&req.output).unwrap();
    let i = onset(&au.samples, au.channels, 0.3).expect("no beep");
    let beep_t = au.start_secs + i as f64 / au.sample_rate as f64;
    eprintln!("flash {flash_t:.4}s beep {beep_t:.4}s");
    assert!((beep_t - flash_t).abs() < 0.005, "beep {beep_t} vs flash {flash_t}");
}

#[test]
fn every_preset_produces_a_valid_file() {
    let expect = [
        // ShortEdge 1080 scaled to 180 on a 320x240 sequence.
        ("youtube_1080p", "h264", Some("aac"), (240, 180)),
        ("youtube_4k", "h264", Some("aac"), (480, 360)),
        ("instagram_reel", "h264", Some("aac"), (180, 320)),
        ("tiktok", "h264", Some("aac"), (180, 320)),
        ("square_1080", "h264", Some("aac"), (180, 180)),
        ("portrait_4x5", "h264", Some("aac"), (180, 224)),
        ("prores_422_hq", "prores", Some("pcm_s24le"), (320, 240)),
        ("h265_hq", "hevc", Some("aac"), (320, 240)),
        ("av1", "av1", Some("aac"), (320, 240)),
        ("wav", "", Some("pcm_s24le"), (0, 0)),
        ("mp3", "", Some("mp3"), (0, 0)),
        ("aac", "", Some("aac"), (0, 0)),
        ("png_still", "png", None, (320, 240)),
        ("gif", "gif", None, (240, 180)),
    ];
    for (id, vcodec, acodec, size) in expect {
        let p = fast(id);
        let req = request(p.clone(), &format!("Preset {id}"), 1.0);
        let mut v = TestPattern::new(Rate::FPS_30);
        v.rgba16 = true;
        let mut a = ToneRenderer::sine(48000, 2);
        let r = run(&req, &mut v, if p.audio.is_some() { Some(&mut a) } else { None });
        let ver = r.verify.as_ref().unwrap();
        assert!(ver.ok, "{id}: {:?}", ver.problems);
        let probe = verify::probe(&req.output).unwrap();
        assert!(probe.size_bytes > 0, "{id}");
        if vcodec.is_empty() {
            assert!(probe.video().is_none(), "{id}");
        } else {
            let vs = probe.video().unwrap_or_else(|| panic!("{id}: no video"));
            assert_eq!(vs.codec, vcodec, "{id}");
            assert_eq!((vs.width, vs.height), size, "{id}");
            if p.container != Container::Png {
                assert!(!ver.checks.is_empty(), "{id}: no frames compared");
            }
            for c in &ver.checks {
                eprintln!("{id}: frame {} psnr {:.1}", c.frame, c.psnr);
            }
        }
        match acodec {
            Some(c) if p.audio.is_some() => {
                let a = probe.audio().unwrap_or_else(|| panic!("{id}: no audio"));
                assert_eq!(a.codec, c, "{id}");
                assert_eq!(a.sample_rate, 48000, "{id}");
            }
            _ => assert!(probe.audio().is_none(), "{id}"),
        }
    }
}

#[test]
fn png_sequence_names_and_frames() {
    let mut p = fast("png_sequence");
    p.video.as_mut().unwrap().rate = Some(Rate::new(10, 1));
    let mut req = request(p, "Seq", 0.0);
    req.range = TimeRange::new(Time::from_secs(1.0), Time::from_secs(1.5));
    for f in std::fs::read_dir(req.output.parent().unwrap()).unwrap().flatten() {
        if f.file_name().to_string_lossy().starts_with("Seq ") {
            std::fs::remove_file(f.path()).unwrap();
        }
    }
    let mut v = TestPattern::new(Rate::FPS_30);
    let r = run(&req, &mut v, None);
    assert_eq!(r.frames, 5);
    assert!(r.verify.as_ref().unwrap().ok, "{:?}", r.verify.unwrap().problems);
    let names: Vec<String> = r.files.iter().map(|f| PathBuf::from(f).file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec!["Seq 1.png", "Seq 2.png", "Seq 3.png", "Seq 4.png", "Seq 5.png"]);
    // 10 fps out of a 30 fps sequence starting at 1 s: sequence frames 30, 33, 36, 39, 42.
    for (i, f) in r.files.iter().enumerate() {
        let mut rd = VideoReader::open(std::path::Path::new(f)).unwrap();
        rd.next().unwrap();
        let mut buf = vec![0u8; 320 * 240 * 4];
        rd.to_rgba(320, 240, &mut buf, 320 * 4).unwrap();
        assert_eq!(read_code(&buf, 320 * 4, 320, 240), 30 + 3 * i as u32);
    }
}

#[test]
fn psnr_check_catches_a_wrong_frame() {
    let req = request(fast("youtube_1080p"), "Tamper", 1.0);
    let mut v = TestPattern::new(Rate::FPS_30);
    let r = run(&req, &mut v, None);
    assert!(r.verify.as_ref().unwrap().ok);
    let timing = Timing::new(req.range, Rate::FPS_30, 48000, true);
    let (geom, rate) = razor_export::timing::output_layout(&req.preset, &req.source).unwrap();
    let exp = verify::Expected { container: req.preset.container, geom: Some(geom), rate, timing, has_audio: false, channels: 0, sample_rate: 48000 };
    // Same file, but the "preview" now draws frame 15 differently: verification must fail there.
    let mut wrong = TestPattern::new(Rate::FPS_30);
    wrong.tamper = Some(15);
    let rep = verify::verify_frames(&req.output, &exp, Some(&mut wrong), &VerifyOptions::default(), &[15]).unwrap();
    assert!(!rep.ok);
    let bad: Vec<u64> = rep.checks.iter().filter(|c| !c.ok).map(|c| c.frame).collect();
    assert_eq!(bad, vec![15], "{:?}", rep.checks);
    assert!(rep.problems.iter().any(|p| p.contains("frame 15")), "{:?}", rep.problems);
    // And a truncated file is caught by the frame count alone.
    let short = Timing::new(TimeRange::new(Time::ZERO, Time::from_secs(1.2)), Rate::FPS_30, 48000, true);
    let exp2 = verify::Expected { timing: short, ..exp };
    let rep = verify::verify(&req.output, &exp2, None, &VerifyOptions::default()).unwrap();
    assert!(rep.problems.iter().any(|p| p.contains("30 video frames, expected 36")), "{:?}", rep.problems);
}

#[test]
fn audio_only_exact_sample_count() {
    let mut req = request(fast("wav"), "Range Audio", 0.0);
    req.range = TimeRange::new(Time::from_millis(500), Time::from_millis(1250));
    let mut a = ToneRenderer::sine(48000, 2);
    let r = export(&req, None, Some(&mut a), &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!(r.samples, 36000);
    let au = decode_audio(&req.output).unwrap();
    assert_eq!(au.frames(), 36000);
    // The first sample is the tone at 0.5 s.
    let want = 0.2 * (std::f64::consts::TAU * 440.0 * 0.5).sin();
    assert!((au.samples[0] as f64 - want).abs() < 1e-4, "{} vs {want}", au.samples[0]);
    // Resampled MP3 at 44.1k still lands on the right length (within MP3 framing).
    let mut p = fast("mp3");
    p.audio.as_mut().unwrap().sample_rate = Some(44100);
    let mut req = request(p, "Range Audio 44k", 0.0);
    req.range = TimeRange::new(Time::from_millis(500), Time::from_millis(1250));
    let r = export(&req, None, Some(&mut a), &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!(r.samples, 33075);
    let au = decode_audio(&req.output).unwrap();
    assert_eq!(au.sample_rate, 44100);
    assert!((au.frames() as i64 - 33075).abs() <= 1152, "{}", au.frames());
}

#[test]
fn letterbox_bars_are_black() {
    let mut p = fast("instagram_reel");
    p.video.as_mut().unwrap().fit = Fit::Letterbox;
    let req = request(p, "Letterbox", 0.5);
    let mut v = TestPattern::new(Rate::FPS_30);
    let r = run(&req, &mut v, None);
    assert!(r.verify.as_ref().unwrap().ok, "{:?}", r.verify.unwrap().problems);
    let mut rd = VideoReader::open(&req.output).unwrap();
    rd.next().unwrap();
    let (w, h) = (rd.width, rd.height);
    assert_eq!((w, h), (180, 320));
    let mut buf = vec![0u8; (w * h * 4) as usize];
    rd.to_rgba(w, h, &mut buf, w as usize * 4).unwrap();
    // 320x240 into 180x320: picture is 180x136 in the middle, bars above and below.
    for (x, y) in [(10, 5), (170, 40), (90, 310)] {
        let i = (y * w as usize + x) * 4;
        assert!(buf[i] < 24 && buf[i + 1] < 24 && buf[i + 2] < 24, "bar pixel {x},{y} = {:?}", &buf[i..i + 3]);
    }
    let i = (160 * w as usize + 90) * 4;
    assert!(buf[i] > 24 || buf[i + 1] > 24 || buf[i + 2] > 24, "picture pixel is black");
    // Fill crops instead: no bars.
    let mut p = fast("square_1080");
    p.video.as_mut().unwrap().fit = Fit::Fill;
    let req = request(p, "Fill", 0.5);
    let r = run(&req, &mut v, None);
    assert!(r.verify.as_ref().unwrap().ok, "{:?}", r.verify.unwrap().problems);
}

#[test]
fn cancel_removes_the_partial_file() {
    let mut p = fast("youtube_1080p");
    p.id = "cancel".into();
    let req = request(p, "Cancelled", 20.0);
    let _ = std::fs::remove_file(&req.output);
    let mut v = TestPattern::new(Rate::FPS_30);
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let res = export(&req, Some(&mut v), None, &cancel, &mut |p| {
        if p.stage == Stage::Rendering && p.done >= 10 {
            c2.cancel();
        }
    });
    assert!(res.is_err());
    assert!(format!("{:#}", res.unwrap_err()).contains("cancelled"));
    assert!(!req.output.exists());
}

#[test]
fn ten_bit_master_from_rgba16() {
    let mut p = fast("prores_422_hq");
    p.audio = None;
    let req = request(p, "Ten Bit", 0.5);
    let mut v = TestPattern::new(Rate::FPS_30);
    v.rgba16 = true;
    let r = run(&req, &mut v, None);
    let ver = r.verify.unwrap();
    assert!(ver.ok, "{:?}", ver.problems);
    assert_eq!(ver.probe.video().unwrap().pix_fmt, "yuv422p10le");
    assert!(ver.checks.iter().all(|c| c.psnr > 40.0), "{:?}", ver.checks);
}

#[test]
fn bitrate_mode_and_keyframe_interval() {
    let mut p = fast("youtube_1080p");
    p.id = "bitrate".into();
    {
        let v = p.video.as_mut().unwrap();
        v.rate_control = RateControl::Bitrate { kbps: 800, max_kbps: Some(1000), buffer_kbps: Some(2000) };
        v.keyframe_frames = Some(10);
        v.keyframe_secs = None;
        v.options.insert("sc_threshold".into(), "0".into());
    }
    let req = request(p, "Bitrate", 2.0);
    let mut v = TestPattern::new(Rate::FPS_30);
    let r = run(&req, &mut v, None);
    assert!(r.verify.as_ref().unwrap().ok);
    // Keyframes exactly every 10 frames.
    let mut input = razor_export::ff::InputCtx::open(&req.output).unwrap();
    let mut pkt = razor_export::ff::Packet::new();
    let mut keys = Vec::new();
    let mut i = 0;
    let mut pts = Vec::new();
    while input.read(&mut pkt).unwrap() {
        if pkt.is_key() {
            keys.push(unsafe { (*pkt.0).pts });
        }
        pts.push(unsafe { (*pkt.0).pts });
        i += 1;
    }
    let tb = input.stream(0).time_base;
    let frames: Vec<i64> = keys.iter().map(|k| ((*k as f64) * tb.num as f64 / tb.den as f64 * 30.0).round() as i64).collect();
    assert_eq!(frames, vec![0, 10, 20, 30, 40, 50], "{i} packets");
    let size = std::fs::metadata(&req.output).unwrap().len() as f64;
    let kbps = size * 8.0 / 2.0 / 1000.0;
    assert!(kbps < 1300.0, "{kbps} kbps");
}

#[test]
fn other_containers_mkv_and_mov() {
    for (id, container, vcodec) in [
        ("youtube_1080p", Container::Mkv, "h264"),
        ("prores_422_hq", Container::Mkv, "prores"),
        ("h265_hq", Container::Mkv, "hevc"),
        ("youtube_1080p", Container::Mov, "h264"),
    ] {
        let mut p = fast(id);
        p.container = container;
        p.faststart = false;
        p.video.as_mut().unwrap().tag = None;
        p.id = format!("{id}_{}", container.extension());
        let req = request(p.clone(), &format!("Container {}", p.id), 1.0);
        // A beep on a flash frame: whatever the muxer does to the start, they stay together.
        let mut v = TestPattern::new(Rate::FPS_30);
        v.flash = vec![9];
        let mut a = ToneRenderer::beeps(48000, 2, vec![(Time::from_frames(9, Rate::FPS_30), Time::from_millis(100))]);
        let r = run(&req, &mut v, Some(&mut a));
        let ver = r.verify.unwrap();
        assert!(ver.ok, "{}: {:?}", p.id, ver.problems);
        eprintln!("{}: notes {:?}", p.id, ver.notes);
        assert_eq!(ver.probe.video().unwrap().codec, vcodec);
        assert!(ver.probe.audio().is_some());
        let mut rd = VideoReader::open(&req.output).unwrap();
        let (w, h) = (rd.width, rd.height);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut flash_t = None;
        while let Some(t) = rd.next().unwrap() {
            rd.to_rgba(w, h, &mut buf, w as usize * 4).unwrap();
            if body_luma(&buf, w as usize * 4, w, h) > 240.0 {
                flash_t = Some(t);
                break;
            }
        }
        let flash_t = flash_t.expect("no flash frame");
        let au = decode_audio(&req.output).unwrap();
        let beep_t = au.start_secs + onset(&au.samples, au.channels, 0.3).expect("no beep") as f64 / au.sample_rate as f64;
        assert!((beep_t - flash_t).abs() < 0.005, "{}: beep {beep_t:.4} vs flash {flash_t:.4}", p.id);
    }
}

#[test]
fn amf_is_never_opened_while_freecast_runs() {
    let mut warnings = Vec::new();
    let (name, codec) = razor_export::encode::pick_video_encoder(VideoCodec::H264Amf, &mut warnings).unwrap();
    if razor_export::encode::freecast_running() {
        assert_eq!((name, codec), ("libx264", VideoCodec::H264));
        assert!(warnings[0].contains("FreeCast"));
    } else if razor_export::ff::has_encoder("h264_amf") {
        assert_eq!(name, "h264_amf");
    }
    // Plain H.264 is always x264.
    assert_eq!(razor_export::encode::pick_video_encoder(VideoCodec::H264, &mut warnings).unwrap().0, "libx264");
}

#[test]
fn nv12_readback_path() {
    // The GPU-converted NV12 path: plain, letterboxed and cropped outputs.
    for (id, fit, name) in [
        ("youtube_1080p", Fit::Letterbox, "NV12 Plain"),
        ("instagram_reel", Fit::Letterbox, "NV12 Letterbox"),
        ("square_1080", Fit::Fill, "NV12 Fill"),
    ] {
        let mut p = fast(id);
        p.video.as_mut().unwrap().fit = fit;
        let req = request(p, name, 1.0);
        let mut v = TestPattern::new(Rate::FPS_30);
        v.nv12 = true;
        let r = run(&req, &mut v, None);
        let ver = r.verify.unwrap();
        assert!(ver.ok, "{name}: {:?}", ver.problems);
        for c in &ver.checks {
            assert!(c.psnr > 34.0, "{name}: {c:?}");
        }
        let mut rd = VideoReader::open(&req.output).unwrap();
        let (w, h) = (rd.width, rd.height);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut k = 0;
        while rd.next().unwrap().is_some() {
            rd.to_rgba(w, h, &mut buf, w as usize * 4).unwrap();
            if name == "NV12 Plain" {
                assert_eq!(read_code(&buf, w as usize * 4, w, h), k, "{name} frame {k}");
            }
            if name == "NV12 Letterbox" {
                let i = (5 * w as usize + 10) * 4;
                assert!(buf[i] < 24 && buf[i + 1] < 24 && buf[i + 2] < 24, "bar pixel {:?}", &buf[i..i + 3]);
            }
            k += 1;
        }
        assert_eq!(k, 30, "{name}");
    }
}
