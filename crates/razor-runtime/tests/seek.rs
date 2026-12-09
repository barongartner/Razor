//! Random seeks through the `DecodeService` on the iPhone HEVC 4K clip and its proxy, checked
//! against the frame numbers burned into the pictures.
//!
//! `cargo test -p razor-runtime --test seek -- --nocapture` prints the numbers.

mod common;

use common::*;
use razor_core::{JobStatus, Proxy, Rate, Time};
use razor_engine::DecodeMode;
use razor_media::{DecoderOptions, HwDecode, PoolConfig, RgbaConverter, VideoDecoder};
use razor_runtime::DecodeHub;
use razor_testkit::{id, require_media};
use std::path::Path;
use std::time::Instant;

const FPS: Rate = Rate::FPS_30;
const FRAMES: i64 = 300;
const SEEKS: usize = 50;

/// Learn the digits from frames 0 to 9, then read every `check_every`th frame of a straight
/// decode: the reader and the file agree before any seek is judged.
fn learn(path: &Path, check_every: i64) -> FrameNumbers {
    let mut dec = VideoDecoder::open(path, &DecoderOptions { hw: HwDecode::Off, threads: 4, ..Default::default() }).unwrap();
    let mut conv = RgbaConverter::new();
    let mut ocr = FrameNumbers::new();
    let mut f = Some(dec.seek_to(Time::ZERO).unwrap());
    let mut k = 0i64;
    let mut checked = 0;
    while let Some(frame) = f {
        assert_eq!(frame.pts.frame_round(FPS), k, "straight decode frame {k} has pts {}", frame.pts);
        if k < 10 || k % check_every == 0 {
            let img = conv.convert(&frame, OCR_W, OCR_H).unwrap();
            if k == 0 {
                img.save(scratch().join(format!("{} frame 0.png", path.file_stem().unwrap().to_string_lossy()))).unwrap();
            }
            if k < 10 {
                ocr.learn(&img, k as usize);
            } else {
                assert_eq!(ocr.read(&img), Some(k), "{}: straight decode frame {k}", path.display());
                checked += 1;
            }
        }
        k += 1;
        f = dec.next_frame().unwrap();
    }
    assert_eq!(k, FRAMES, "{} has {FRAMES} frames", path.display());
    assert!(ocr.ready());
    println!("{}: reader learned on frames 0-9, read {checked} later frames correctly", path.file_name().unwrap().to_string_lossy());
    ocr
}

struct Outcome {
    exact_ok: usize,
    fast_ok: usize,
    fast_exact: usize,
    accurate_ms: Vec<f64>,
    fast_ms: Vec<f64>,
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

#[test]
fn random_seeks_land_on_the_burned_frame_numbers() {
    let original = require_media!(id::IPHONE_HEVC_4K_VERTICAL);
    let Some(proxy) = iphone_proxy() else {
        eprintln!("skipped: no proxy of the iPhone clip in {} (make it on the helper with razor_media::proxy_args)", scratch().display());
        return;
    };
    let mut p = razor_core::Project::new("Seek Test");
    let media = razor_testkit::add_media(&mut p, id::IPHONE_HEVC_4K_VERTICAL);
    p.media_mut(media).unwrap().proxy = Some(Proxy { path: proxy.to_string_lossy().into_owned(), width: 540, height: 960, status: JobStatus::Done });

    // Two workers and four decode threads: enough to prove it, light on Baron's PC.
    let hub = DecodeHub::new(PoolConfig { workers: 2, decoder: DecoderOptions { threads: 4, ..Default::default() }, ..Default::default() }, 256 << 20);
    hub.set_project(&p);
    let dec = hub.decoder();
    let mut conv = RgbaConverter::new();
    let mut id_ = 1u64;

    for (path, is_proxy, check_every) in [(proxy.as_path(), true, 1), (original.as_path(), false, 7)] {
        let ocr = learn(path, check_every);
        let path_s = path.to_string_lossy().into_owned();
        let mut out = Outcome { exact_ok: 0, fast_ok: 0, fast_exact: 0, accurate_ms: Vec::new(), fast_ms: Vec::new() };
        let mut rng = Lcg(if is_proxy { 7 } else { 11 });
        let mut bad: Vec<String> = Vec::new();
        for i in 0..SEEKS {
            // Accurate: any time, including frame boundaries and the last frame.
            let t = if i == 0 { Time::from_frames(FRAMES - 1, FPS) } else { Time::from_secs(rng.unit() * 10.0) };
            let want = t.frame(FPS).min(FRAMES - 1);
            let t0 = Instant::now();
            let d = decode_one(&dec, id_, media, &path_s, t, DecodeMode::Accurate);
            out.accurate_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            id_ += 1;
            assert_eq!(d.frame.video.from_proxy, is_proxy);
            assert_eq!(d.frame.display_size, (2160, 3840), "frames carry the original's upright size");
            assert!(d.exact, "accurate results are exact");
            let img = conv.convert(&d.frame.video, OCR_W, OCR_H).unwrap();
            let got = ocr.read(&img);
            if i == 25 {
                img.save(scratch().join(format!("{} seek {want}.png", if is_proxy { "Proxy" } else { "Original" }))).unwrap();
            }
            println!("{i:2} accurate {t} want {want} got {got:?} pts {} key {}", d.pts.frame_round(FPS), d.frame.video.keyframe);
            if got != Some(want) || d.pts != Time::from_frames(want, FPS) {
                bad.push(format!("accurate seek {i} to {t} (frame {want}) showed burned frame {got:?}, pts frame {}", d.pts.frame_round(FPS)));
            } else {
                out.exact_ok += 1;
            }

            // Fast at another random time: a keyframe at or before it (or a frame already
            // decoded nearer), with `exact` saying whether it is the frame at that time.
            let tf = Time::from_secs(rng.unit() * 10.0);
            let t0 = Instant::now();
            let d = decode_one(&dec, id_, media, &path_s, tf, DecodeMode::Fast);
            out.fast_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            id_ += 1;
            let img = conv.convert(&d.frame.video, OCR_W, OCR_H).unwrap();
            let got = ocr.read(&img).expect("number on fast frame");
            println!("{i:2} fast {tf} got {got} pts {} exact {} key {}", d.pts.frame_round(FPS), d.exact, d.frame.video.keyframe);
            if got != d.pts.frame_round(FPS) || d.pts > tf || d.exact != (got == tf.frame(FPS)) {
                bad.push(format!("fast seek {i} to {tf}: burned frame {got}, pts {} exact {}", d.pts, d.exact));
            } else {
                out.fast_ok += 1;
            }
            out.fast_exact += d.exact as usize;
        }
        let name = if is_proxy { "proxy 540x960 H.264" } else { "original 2160x3840 HEVC 10-bit" };
        println!(
            "{name}: {}/{SEEKS} accurate seeks on the right burned frame (median {:.0} ms, p95 {:.0} ms); {}/{SEEKS} fast seeks consistent, {} landed exact (median {:.0} ms)",
            out.exact_ok,
            pct(&mut out.accurate_ms, 0.5),
            pct(&mut out.accurate_ms, 0.95),
            out.fast_ok,
            out.fast_exact,
            pct(&mut out.fast_ms, 0.5),
        );
        assert!(bad.is_empty(), "{name}:\n{}", bad.join("\n"));
    }
    let (sub, del) = hub.counts();
    assert_eq!(sub, del, "every request answered once");
    assert_eq!(hub.outstanding(), 0);
}
