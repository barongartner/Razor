//! Probe and decode tests against generated media (see common/mod.rs).

mod common;

use common::{media, optional, out_dir};
use razor_core::{MediaKind, Rate, Sar, Time, TimeRange};
use razor_media::*;

fn sw() -> DecoderOptions {
    DecoderOptions { hw: HwDecode::Off, threads: 4, ..Default::default() }
}

/// Every frame of a file in order: (pts, duration, pixel hash).
fn sequential(path: &std::path::Path, opts: &DecoderOptions) -> Vec<(Time, Time, u64)> {
    let mut d = VideoDecoder::open(path, opts).unwrap();
    let mut v = Vec::new();
    let first = d.seek_to(Time::ZERO).unwrap();
    v.push((first.pts, first.duration, first.pixel_hash()));
    while let Some(f) = d.next_frame().unwrap() {
        v.push((f.pts, f.duration, f.pixel_hash()));
    }
    v
}

/// The frame showing at `t` according to a sequential decode.
fn expected_at(seq: &[(Time, Time, u64)], t: Time) -> usize {
    match seq.iter().rposition(|f| f.0 <= t) {
        Some(i) => i,
        None => 0,
    }
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

#[test]
fn probe_h264_with_audio() {
    let i = probe(&media("H264 1080p30.mp4")).unwrap();
    assert_eq!(i.kind, MediaKind::Video);
    assert_eq!(i.container, "mp4");
    let v = i.video.as_ref().unwrap();
    assert_eq!((v.width, v.height), (1920, 1080));
    assert_eq!(v.rate, Rate::FPS_30);
    assert_eq!(v.codec, "h264");
    assert_eq!(v.pix_fmt, "yuv420p");
    assert_eq!(v.bit_depth, 8);
    assert_eq!(v.rotation, 0);
    assert!(!v.has_alpha);
    assert_eq!(i.audio.len(), 1);
    assert_eq!(i.audio[0].sample_rate, 48000);
    assert_eq!(i.audio[0].channels, 2);
    assert_eq!(i.audio[0].codec, "aac");
    assert!((i.duration.secs() - 10.0).abs() < 0.1, "{}", i.duration);
    assert!(i.file_size > 1000);
    assert!(!needs_proxy(&i));
    // Constant rate, square pixels, measured from the MP4 sample table.
    assert_eq!(v.sar, Sar::SQUARE);
    assert!(!v.vfr);
    assert!((v.avg_fps - 30.0).abs() < 0.05, "{}", v.avg_fps);
    assert!((v.max_fps - 30.0).abs() < 0.05, "{}", v.max_fps);
}

#[test]
fn probe_sar_and_variable_rate() {
    let i = probe(&media("Anamorphic 360p.mp4")).unwrap();
    let v = i.video.as_ref().unwrap();
    assert_eq!(v.sar, Sar::new(4, 3));
    assert_eq!(v.display_size(), (640, 360));
    // 30 frames at 30 fps, then 15 at 15 fps: 45 frames over 2 s.
    let i = probe(&media("VFR 360p.mp4")).unwrap();
    let v = i.video.as_ref().unwrap();
    assert!(v.vfr);
    assert!((v.max_fps - 30.0).abs() < 0.5, "{}", v.max_fps);
    assert!(v.avg_fps > 20.0 && v.avg_fps < 24.0, "{}", v.avg_fps);
    assert_eq!(v.sar, Sar::SQUARE);
}

#[test]
fn probe_rotation_and_hevc10() {
    let r = probe(&media("Rotated 360p.mp4")).unwrap();
    // -display_rotation 90 is 90 degrees counter-clockwise, so 270 clockwise to show upright.
    assert_eq!(r.video.as_ref().unwrap().rotation, 270);
    assert_eq!(r.display_size(), Some((360, 640)));

    let h = probe(&media("HEVC10 Vertical.mov")).unwrap();
    let v = h.video.as_ref().unwrap();
    assert_eq!(v.codec, "hevc");
    assert_eq!(v.rotation, 90);
    assert_eq!(v.bit_depth, 10);
    assert_eq!(v.pix_fmt, "yuv420p10le");
    assert_eq!(h.display_size(), Some((1080, 1920)));
    assert_eq!(h.container, "mov");
    assert!(needs_proxy(&h));
}

#[test]
fn probe_real_iphone_clip() {
    let Some(p) = optional("iPhone HEVC.mov") else { return };
    let i = probe(&p).unwrap();
    let v = i.video.as_ref().unwrap();
    assert_eq!(v.codec, "hevc");
    assert_eq!(v.rotation, 90);
    assert_eq!(v.rate, Rate::FPS_59_94);
    assert_eq!(v.color_primaries, "bt709");
    assert!(!v.full_range);
    assert_eq!(i.display_size(), Some((1080, 1920)));
    assert!(i.creation_time.is_some());
    assert!(needs_proxy(&i));
}

#[test]
fn probe_stills_and_audio() {
    for (name, alpha, full) in [("Bars.png", false, true), ("Bars.jpg", false, true), ("Bars.webp", false, false), ("Alpha.png", true, true)] {
        let i = probe(&media(name)).unwrap();
        assert_eq!(i.kind, MediaKind::Image, "{name}");
        assert_eq!(i.duration, Time::MAX, "{name}");
        let v = i.video.as_ref().unwrap();
        assert_eq!(v.has_alpha, alpha, "{name}");
        if name.ends_with("jpg") {
            assert!(v.full_range == full, "{name}");
        }
    }
    let a = probe(&media("Sine 44k Mono.wav")).unwrap();
    assert_eq!(a.kind, MediaKind::Audio);
    assert!(a.video.is_none());
    assert_eq!((a.audio[0].sample_rate, a.audio[0].channels), (44100, 1));
    assert!((a.duration.secs() - 3.0).abs() < 0.01);
}

#[test]
fn exact_seek_matches_sequential_decode() {
    let p = media("H264 1080p30.mp4");
    let seq = sequential(&p, &sw());
    assert_eq!(seq.len(), 300);
    for (k, f) in seq.iter().enumerate() {
        assert_eq!(f.0, Time::from_frames(k as i64, Rate::FPS_30), "frame {k} pts");
    }
    let mut d = VideoDecoder::open(&p, &sw()).unwrap();
    let mut rng = Lcg(7);
    let dur = Rate::FPS_30.frame_duration().0;
    for n in 0..40 {
        let k = (rng.next() % 300) as i64;
        let off = (rng.next() as i64) % dur;
        let t = Time(Time::from_frames(k, Rate::FPS_30).0 + off);
        let f = d.seek_to(t).unwrap();
        let want = expected_at(&seq, t);
        assert_eq!(f.pts, seq[want].0, "seek {n} to {t}");
        assert_eq!(f.pixel_hash(), seq[want].2, "seek {n} to {t}: pixels differ from sequential frame {want}");
        assert_eq!(f.index, want as i64);
    }
    // Stepping forward frame by frame continues without seeking.
    let seeks = d.stats().seeks;
    let f0 = d.seek_to(Time::from_frames(100, Rate::FPS_30)).unwrap();
    let s0 = d.stats().seeks;
    for k in 101..130 {
        let f = d.seek_to(Time::from_frames(k, Rate::FPS_30)).unwrap();
        assert_eq!(f.pixel_hash(), seq[k as usize].2);
    }
    assert_eq!(d.stats().seeks, s0, "stepping forward must not seek");
    assert!(s0 >= seeks);
    assert_eq!(f0.pts, seq[100].0);
    // Past the end holds the last frame; before the start gives the first.
    assert_eq!(d.seek_to(Time::from_secs(60.0)).unwrap().pixel_hash(), seq[299].2);
    assert_eq!(d.seek_to(Time::from_secs(-1.0)).unwrap().pixel_hash(), seq[0].2);
}

#[test]
fn vfr_seeks_follow_real_timestamps() {
    let p = media("VFR 360p.mp4");
    let info = probe(&p).unwrap();
    // A clip that switches from 30 to 15 fps has no single true rate: FFmpeg 8.1 reports a
    // base rate of 30, FFmpeg 7.1 (the helper) 24. Either way it must be a standard rate in
    // range; seeking below uses the real timestamps, not the rate.
    let rate = info.video.as_ref().unwrap().rate;
    assert!(rate.den == 1 || rate.den == 1001, "{rate:?}");
    assert!((15.0..=30.0).contains(&rate.fps()), "{rate:?}");
    let seq = sequential(&p, &sw());
    assert_eq!(seq.len(), 45);
    // First second at 30 fps, then 15 fps (frames last twice as long).
    assert_eq!(seq[1].0, Time::from_frames(1, Rate::FPS_30));
    assert_eq!(seq[31].0 - seq[30].0, Time::from_frames(1, Rate::FPS_30) + Time::from_frames(1, Rate::FPS_30));
    assert_eq!(seq[30].1, Time::from_frames(2, Rate::FPS_30), "duration of a 15 fps frame");
    let mut d = VideoDecoder::open(&p, &sw()).unwrap();
    for ms in [0i64, 15, 999, 1000, 1050, 1066, 1067, 1500, 1700, 1899, 600, 1234, 40] {
        let t = Time::from_millis(ms);
        let f = d.seek_to(t).unwrap();
        let want = expected_at(&seq, t);
        assert_eq!(f.pixel_hash(), seq[want].2, "t = {ms} ms");
        assert!(f.pts <= t || want == 0);
        assert!(t < f.pts + f.duration || want == seq.len() - 1, "frame at {} lasting {} must cover {ms} ms", f.pts, f.duration);
    }
}

#[test]
fn fast_seek_gives_keyframes_and_recovers() {
    let p = media("H264 1080p30.mp4");
    let seq = sequential(&p, &sw());
    let mut d = VideoDecoder::open(&p, &sw()).unwrap();
    // Keyframes every 2 s. MP4 indexes decode times (2 frames early with B-frames); the
    // decoder corrects for that from the first packet.
    assert_eq!(d.keyframe_before(Time::from_secs(4.0)), Some(Time::from_secs(4.0)));
    assert_eq!(d.keyframe_before(Time::from_secs(3.99)), Some(Time::from_secs(2.0)));
    let t = Time::from_secs(5.5);
    let kf = d.keyframe_before(t).unwrap();
    let before = d.stats().frames_decoded;
    let f = d.seek_fast(t).unwrap();
    assert!(f.keyframe);
    assert!(f.pts <= t);
    assert_eq!(f.pts, kf);
    assert_eq!(d.stats().frames_decoded - before, 1, "a fast seek decodes one frame");
    let k = seq.iter().position(|s| s.0 == f.pts).unwrap();
    assert_eq!(f.pixel_hash(), seq[k].2);
    // Sequential decoding after a fast seek picks up right after the keyframe.
    let n = d.next_frame().unwrap().unwrap();
    assert_eq!(n.pixel_hash(), seq[k + 1].2);
    // And an exact seek afterwards is still exact.
    let e = d.seek_to(t).unwrap();
    assert_eq!(e.pixel_hash(), seq[expected_at(&seq, t)].2);
}

#[test]
fn hardware_decode_matches_its_own_sequential_decode() {
    let p = media("H264 1080p30.mp4");
    let hw = DecoderOptions { hw: HwDecode::Auto, threads: 0, ..Default::default() };
    let mut d = VideoDecoder::open(&p, &hw).unwrap();
    let f = d.seek_to(Time::from_secs(2.0)).unwrap();
    eprintln!("hw requested {}, active {}, layout {:?}", d.hw_requested(), d.hw_active(), f.layout);
    if !d.hw_active() {
        eprintln!("no D3D11VA decoder here; software fallback worked");
        return;
    }
    assert_eq!(f.layout, PixelLayout::Nv12);
    // Sequential reference, also on the hardware.
    let mut r = VideoDecoder::open(&p, &hw).unwrap();
    let mut seq = vec![r.seek_to(Time::ZERO).map(|f| (f.pts, f.duration, f.pixel_hash())).unwrap()];
    while let Some(f) = r.next_frame().unwrap() {
        seq.push((f.pts, f.duration, f.pixel_hash()));
    }
    assert_eq!(seq.len(), 300);
    if r.stats().hw_fallbacks > 0 {
        // The GPU is shared with every other test on this machine; a driver error mid-run
        // switches to software, which is the designed behaviour but makes hashes incomparable.
        eprintln!("reference decoder fell back to software: {:?}", r.hw_error());
        return;
    }
    let mut rng = Lcg(99);
    for _ in 0..15 {
        let t = Time::from_frames((rng.next() % 300) as i64, Rate::FPS_30);
        let f = d.seek_to(t).unwrap();
        if d.stats().hw_fallbacks > 0 {
            eprintln!("fell back to software mid-test: {:?}", d.hw_error());
            assert_eq!(f.layout, PixelLayout::Yuv420p);
            return;
        }
        assert_eq!(f.layout, PixelLayout::Nv12);
        assert_eq!(f.pixel_hash(), seq[expected_at(&seq, t)].2, "hardware seek to {t}");
    }
    // Hardware and software pictures agree to within decoder rounding.
    let mut s = VideoDecoder::open(&p, &sw()).unwrap();
    let a = d.seek_to(Time::from_secs(3.0)).unwrap().to_rgba(320, 180).unwrap();
    let b = s.seek_to(Time::from_secs(3.0)).unwrap().to_rgba(320, 180).unwrap();
    let diff: f64 = a.as_raw().iter().zip(b.as_raw()).map(|(x, y)| (*x as f64 - *y as f64).abs()).sum::<f64>() / a.as_raw().len() as f64;
    assert!(diff < 2.0, "mean difference {diff}");
}

#[test]
fn rotation_reaches_frames_and_rgba() {
    let p = media("Rotated 360p.mp4");
    let mut d = VideoDecoder::open(&p, &sw()).unwrap();
    let f = d.seek_to(Time::from_secs(1.0)).unwrap();
    assert_eq!(f.rotation, 270);
    assert_eq!((f.width, f.height), (640, 360));
    assert_eq!(f.display_size(), (360, 640));
    let img = f.to_rgba(360, 640).unwrap();
    assert_eq!(img.dimensions(), (360, 640));
    img.save(out_dir().join("Rotated 360p Frame.png")).unwrap();

    let v = media("HEVC10 Vertical.mov");
    let mut d = VideoDecoder::open(&v, &sw()).unwrap();
    let f = d.seek_to(Time::from_secs(1.0)).unwrap();
    assert_eq!(f.layout, PixelLayout::Yuv420p16);
    assert_eq!(f.bit_depth, 10);
    assert!((f.sample_scale() - 65535.0 / 1023.0).abs() < 1e-3);
    assert_eq!(f.rotation, 90);
    assert_eq!(f.plane(0).format, PlaneFormat::R16);
    assert_eq!(f.plane(1).width, 960);
    f.to_rgba(270, 480).unwrap().save(out_dir().join("HEVC10 Vertical Frame.png")).unwrap();

    if let Some(ip) = optional("iPhone HEVC.mov") {
        let mut d = VideoDecoder::open(&ip, &sw()).unwrap();
        let f = d.seek_to(Time::from_secs(3.0)).unwrap();
        assert_eq!(f.rotation, 90);
        f.to_rgba(270, 480).unwrap().save(out_dir().join("iPhone HEVC Frame.png")).unwrap();
    }
}

/// The proxy the helper made with `proxy_args` (see the report) must line up with the original
/// frame for frame and come out upright.
#[test]
fn helper_proxy_matches_original_timing() {
    let (Some(orig), Some(prox)) = (optional("iPhone HEVC.mov"), optional("iPhone HEVC Proxy.mp4")) else { return };
    let pi = probe(&prox).unwrap();
    let v = pi.video.as_ref().unwrap();
    assert_eq!((v.width, v.height, v.rotation), (540, 960, 0));
    assert_eq!(v.codec, "h264");
    assert!(!needs_proxy(&pi));
    let mut a = VideoDecoder::open(&orig, &sw()).unwrap();
    let mut b = VideoDecoder::open(&prox, &DecoderOptions { proxy: true, ..sw() }).unwrap();
    let mut fa = vec![a.seek_to(Time::ZERO).unwrap()];
    let mut fb = vec![b.seek_to(Time::ZERO).unwrap()];
    for _ in 0..90 {
        fa.push(a.next_frame().unwrap().unwrap());
        fb.push(b.next_frame().unwrap().unwrap());
    }
    for (x, y) in fa.iter().zip(&fb) {
        assert_eq!(x.pts, y.pts, "proxy frame times follow the original");
        assert_eq!(x.duration, y.duration);
    }
    assert!(fb[0].from_proxy && !fa[0].from_proxy);
    assert_eq!(fb[0].rotation, 0);
    // Same picture: the original turned upright and shrunk matches the proxy closely.
    let t = Time::from_secs(4.0);
    let x = a.seek_to(t).unwrap().to_rgba(135, 240).unwrap();
    let y = b.seek_to(t).unwrap().to_rgba(135, 240).unwrap();
    let diff: f64 = x.as_raw().iter().zip(y.as_raw()).map(|(p, q)| (*p as f64 - *q as f64).abs()).sum::<f64>() / x.as_raw().len() as f64;
    assert!(diff < 6.0, "mean difference {diff}");
}

#[test]
fn stills_decode_once() {
    let mut d = VideoDecoder::open(&media("Bars.png"), &sw()).unwrap();
    assert!(d.info().still);
    let a = d.seek_to(Time::from_secs(3.0)).unwrap();
    let b = d.seek_to(Time::ZERO).unwrap();
    assert_eq!(a.pixel_hash(), b.pixel_hash());
    assert_eq!(a.duration, Time::MAX);
    assert_eq!(d.stats().frames_decoded, 1);
    assert_eq!(a.layout, PixelLayout::Rgba, "rgb24 PNG converts to RGBA");
    let j = VideoDecoder::open(&media("Bars.jpg"), &sw()).unwrap().seek_to(Time::ZERO).unwrap();
    assert!(j.color.full_range);
    assert!(j.layout.is_yuv());
    let w = VideoDecoder::open(&media("Bars.webp"), &sw()).unwrap().seek_to(Time::ZERO).unwrap();
    assert_eq!((w.width, w.height), (1280, 720));
    let al = VideoDecoder::open(&media("Alpha.png"), &sw()).unwrap().seek_to(Time::ZERO).unwrap();
    assert_eq!(al.layout, PixelLayout::Rgba);
    let px = al.plane(0).row(10)[..4].to_vec();
    assert_eq!(px[0], 255);
    assert!((px[3] as i32 - 128).abs() <= 1, "alpha {px:?}");
    // Picture check: bars come out with the right colors.
    let img = j.to_rgba(320, 180).unwrap();
    img.save(out_dir().join("Bars Jpeg.png")).unwrap();
    let p = img.get_pixel(20, 40); // first bar: 75% gray
    assert!(p[0] > 170 && p[0] < 215 && (p[0] as i32 - p[2] as i32).abs() < 12, "{p:?}");
}

#[test]
fn audio_resamples_mono_to_stereo() {
    let p = media("Sine 44k Mono.wav");
    let mut a = AudioDecoder::open(&p, None, 48000, 2).unwrap();
    assert_eq!((a.source_rate(), a.source_channels()), (44100, 1));
    let mut all = Vec::new();
    let mut buf = vec![0f32; 4096 * 2];
    loop {
        let n = a.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        all.extend_from_slice(&buf[..n * 2]);
    }
    let frames = all.len() / 2;
    assert!((frames as i64 - 144_000).abs() <= 2, "{frames} frames");
    // Mono plays at full level on both channels.
    assert!(all.chunks_exact(2).all(|c| c[0] == c[1]));
    let peak = all.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!((peak - 0.125).abs() < 0.01, "peak {peak}");
    // 1 kHz: about 2000 zero crossings a second.
    let mono: Vec<f32> = all.chunks_exact(2).map(|c| c[0]).collect();
    let crossings = mono[48000..96000].windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
    assert!((crossings as i64 - 2000).abs() <= 4, "{crossings}");

    let mut out = Vec::new();
    a.read_range(TimeRange::new(Time::from_secs(1.0), Time::from_secs(1.5)), &mut out).unwrap();
    assert_eq!(out.len(), 24000 * 2);
    let max_err = out.iter().zip(&all[96000..96000 + 48000]).map(|(x, y)| (x - y).abs()).fold(0f32, f32::max);
    assert!(max_err < 2e-3, "seeked range differs from sequential by {max_err}");
    // Past the end pads with silence to the exact length.
    a.read_range(TimeRange::new(Time::from_secs(2.9), Time::from_secs(3.2)), &mut out).unwrap();
    assert_eq!(out.len(), 14400 * 2);
    assert!(out[out.len() - 100..].iter().all(|v| *v == 0.0));
}

#[test]
fn audio_seek_is_sample_accurate_on_aac() {
    let p = media("Sine 48k Stereo.m4a");
    let mut a = AudioDecoder::open(&p, None, 48000, 2).unwrap();
    let mut all = Vec::new();
    a.read_range(TimeRange::new(Time::ZERO, Time::from_secs(5.0)), &mut all).unwrap();
    assert_eq!(all.len(), 240_000 * 2);
    for start in [1.0, 2.345, 0.02, 4.5] {
        let mut b = AudioDecoder::open(&p, None, 48000, 2).unwrap();
        let mut out = Vec::new();
        let s = Time::from_secs(start);
        b.read_range(TimeRange::new(s, s + Time::from_millis(100)), &mut out).unwrap();
        let i0 = s.samples(48000) as usize * 2;
        let err = out.iter().zip(&all[i0..i0 + out.len()]).map(|(x, y)| (x - y).abs()).fold(0f32, f32::max);
        assert!(err < 1e-4, "at {start}s: max error {err}");
    }
    // Audio from a video file.
    let mut v = AudioDecoder::open(&media("H264 1080p30.mp4"), None, 48000, 2).unwrap();
    let mut out = Vec::new();
    v.read_range(TimeRange::new(Time::from_secs(3.0), Time::from_secs(3.1)), &mut out).unwrap();
    assert_eq!(out.len(), 4800 * 2);
    assert!(out.iter().any(|x| x.abs() > 0.05));
}
