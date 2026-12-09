//! Frame cache, decode pool, thumbnails and waveforms.

mod common;

use common::{media, out_dir};
use razor_core::{MediaId, Rate, Time, TimeRange};
use razor_media::*;
use std::sync::Arc;
use std::time::Duration;

fn frame_at(k: i64) -> VideoFrame {
    let r = Rate::FPS_30;
    VideoFrame::blank(PixelLayout::Yuv420p, 64, 64, Time::from_frames(k, r), r.frame_duration(), r).unwrap()
}

#[test]
fn cache_lru_and_lookups() {
    let one = frame_at(0).byte_size();
    let cache = FrameCache::new(one * 3);
    let m = MediaId(1);
    for k in 0..3 {
        cache.insert(m, frame_at(k));
    }
    assert_eq!(cache.len(), 3);
    // Use frame 0 so frame 1 becomes the oldest.
    assert!(cache.get(FrameKey { media: m, index: 0, proxy: false }).is_some());
    cache.insert(m, frame_at(3));
    assert_eq!(cache.len(), 3);
    assert!(cache.get(FrameKey { media: m, index: 1, proxy: false }).is_none(), "least recently used goes first");
    assert!(cache.get(FrameKey { media: m, index: 0, proxy: false }).is_some());
    assert!(cache.bytes() <= one * 3);
    // Coverage: anywhere inside frame 2's duration finds it, outside doesn't.
    let r = Rate::FPS_30;
    let mid = Time::from_frames(2, r) + Time::from_millis(10);
    assert_eq!(cache.get_at(m, false, mid).unwrap().index, 2);
    assert!(cache.get_at(m, true, mid).is_none(), "proxy frames are separate");
    assert!(cache.get_at(m, false, Time::from_frames(1, r)).is_none());
    assert!(cache.get_at(MediaId(2), false, mid).is_none());
    // Nearest falls back to the closest cached frame.
    assert_eq!(cache.nearest(m, false, Time::from_frames(1, r) + Time::from_millis(1)).unwrap().index, 0);
    assert_eq!(cache.nearest(m, false, Time::from_secs(10.0)).unwrap().index, 3);
    cache.remove_media(m);
    assert!(cache.is_empty());
    assert_eq!(cache.bytes(), 0);
    let s = cache.stats();
    assert!(s.hits >= 3 && s.evictions == 1);
    // Shrinking the budget evicts.
    for k in 0..3 {
        cache.insert(m, frame_at(k));
    }
    cache.set_budget(one);
    assert_eq!(cache.len(), 1);
}

#[test]
fn pool_decodes_caches_and_cancels() {
    let path = media("H264 1080p30.mp4");
    let cache = Arc::new(FrameCache::new(256 << 20));
    let pool = DecodePool::new(PoolConfig { workers: 2, max_decoders: 4, decoder: DecoderOptions { hw: HwDecode::Off, threads: 2, ..Default::default() }, ..Default::default() }, cache.clone());
    let (tx, rx) = crossbeam_channel::unbounded();
    let m = MediaId(7);
    let req = |t: Time, lane: u64| FrameRequest { media: m, path: path.clone(), proxy: false, time: t, accuracy: Accuracy::Exact, lane, priority: 0, group: 0 };

    let id = pool.request(req(Time::from_secs(4.0), 1), &tx);
    let r = rx.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!(r.id, id);
    let f = r.result.unwrap();
    assert_eq!(f.pts, Time::from_secs(4.0));
    assert!(!r.from_cache);
    // Same frame again: straight from the cache.
    pool.request(req(Time::from_secs(4.0) + Time::from_millis(5), 1), &tx);
    let r = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(r.from_cache);

    // Playback-style run: 30 frames in a row, each decoded once, in order on one decoder.
    let before = pool.decoded();
    for k in 0..30 {
        pool.request(req(Time::from_frames(150 + k, Rate::FPS_30), 2), &tx);
    }
    let mut got: Vec<Time> = (0..30).map(|_| rx.recv_timeout(Duration::from_secs(20)).unwrap().result.unwrap().pts).collect();
    got.sort();
    assert_eq!(got[0], Time::from_frames(150, Rate::FPS_30));
    assert_eq!(got[29], Time::from_frames(179, Rate::FPS_30));
    let decoded = pool.decoded() - before;
    assert!(decoded < 30 + 60, "decoded {decoded} frames for 30 sequential requests");

    // Scrubbing: a burst of requests in one lane, superseded by the last.
    for k in 0..20 {
        pool.request(req(Time::from_millis(200 + k * 400), 3), &tx);
    }
    let last = pool.replace_lane(req(Time::from_secs(9.0), 3), &tx);
    let mut replies = Vec::new();
    while let Ok(r) = rx.recv_timeout(Duration::from_secs(10)) {
        let done = r.id == last;
        replies.push(r);
        if done {
            break;
        }
    }
    assert_eq!(replies.last().unwrap().id, last);
    assert!(replies.len() < 21, "superseded requests were skipped ({} replies)", replies.len());
    assert_eq!(replies.last().unwrap().result.as_ref().unwrap().pts, Time::from_secs(9.0));

    // Bad file: an error reply, not a hang.
    pool.request(FrameRequest { path: out_dir().join("missing.mp4"), ..req(Time::ZERO, 4) }, &tx);
    let r = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(r.result.is_err());
    assert!(pool.open_decoders() <= 4);
}

#[test]
fn pool_caps_hardware_decoders() {
    let a = media("H264 1080p30.mp4");
    let b = media("Plain 360p.mp4");
    let cache = Arc::new(FrameCache::new(64 << 20));
    let pool = DecodePool::new(PoolConfig { workers: 2, max_decoders: 4, max_hw_decoders: 1, decoder: DecoderOptions::default() }, cache);
    let (tx, rx) = crossbeam_channel::unbounded();
    for (i, p) in [&a, &b, &a, &b].into_iter().enumerate() {
        pool.request(
            FrameRequest { media: MediaId(10 + (i % 2) as u64), path: p.clone(), proxy: false, time: Time::from_millis(500 + i as i64 * 100), accuracy: Accuracy::Exact, lane: 9, priority: 0, group: 0 },
            &tx,
        );
    }
    let mut layouts = Vec::new();
    for _ in 0..4 {
        let r = rx.recv_timeout(Duration::from_secs(20)).unwrap();
        layouts.push(r.result.unwrap().layout);
        assert!(pool.hw_decoders() <= 1, "{} hardware decoders open", pool.hw_decoders());
    }
    assert_eq!(pool.open_decoders(), 2);
    // At most one file decodes on the GPU (NV12); the other is software (YUV420P).
    assert!(layouts.contains(&PixelLayout::Yuv420p), "{layouts:?}");
}

#[test]
fn thumbnails_are_upright_and_cached() {
    let dir = out_dir().join("Thumbs");
    let _ = std::fs::remove_dir_all(&dir);
    let p = media("Rotated 360p.mp4");
    let spec = ThumbSpec { interval: Time::from_secs(1.0), height: 96 };
    let idx = thumbnails(&p, &dir, spec, &|| false).unwrap();
    assert_eq!(idx.count, 3);
    assert_eq!(idx.tile_height, 96);
    assert_eq!(idx.tile_width, 54, "vertical clip gives tall tiles");
    assert_eq!(idx.sheets.len(), 1);
    assert_eq!(idx.times[0], Time::ZERO);
    let sheet = image::open(dir.join(&idx.sheets[0])).unwrap();
    assert_eq!((sheet.width(), sheet.height()), (54 * 3, 96));
    assert_eq!(idx.tile(2), TileRef { sheet: 0, x: 108, y: 0, width: 54, height: 96 });
    assert_eq!(idx.index_at(Time::from_secs(2.5)), 2);
    // Second call loads the cache.
    let again = load_thumbnails(&p, &dir, spec).unwrap();
    assert_eq!(again, idx);

    let big = thumbnails(&media("H264 1080p30.mp4"), &dir, ThumbSpec { interval: Time::from_millis(500), height: 72 }, &|| false).unwrap();
    assert_eq!(big.count, 20);
    assert_eq!(big.tile_width, 128);
    let sheet = image::open(dir.join(&big.sheets[0])).unwrap();
    assert_eq!((sheet.width(), sheet.height()), (1280, 144));
    // The interval is 0.5 s but keyframes are 2 s apart: tiles show the keyframe before.
    assert_eq!(big.times[3], Time::ZERO);
    assert_eq!(big.times[4], Time::from_secs(2.0));
}

#[test]
fn waveform_builds_saves_and_reads() {
    let dir = out_dir().join("Waves");
    let _ = std::fs::remove_dir_all(&dir);
    let p = media("Sine 48k Stereo.m4a");
    let w = waveform(&p, None, &dir, &|| false).unwrap();
    assert_eq!(w.sample_rate, 48000);
    assert_eq!(w.channels, 2);
    assert!((w.duration().secs() - 5.0).abs() < 0.05, "{}", w.duration());
    // 937 buckets of 256, then 235 of 1024; a third level would be under 64 buckets.
    assert_eq!(w.levels.len(), 2);
    assert_eq!(w.levels[0].buckets(2) as u64, w.total_samples.div_ceil(256));
    let mut out = Vec::new();
    w.peaks(TimeRange::new(Time::from_secs(1.0), Time::from_secs(4.0)), 300, &mut out);
    assert_eq!(out.len(), 300);
    // The sine source is 1/8 full scale; `-ac 2` upmixed it at -3 dB per channel.
    let amp = 0.125 * std::f32::consts::FRAC_1_SQRT_2;
    for (lo, hi) in &out {
        assert!((hi - amp).abs() < 0.005 && (lo + amp).abs() < 0.005, "({lo}, {hi})");
    }
    let file = waveform_path(&p, None, &dir);
    assert!(file.exists());
    let loaded = Waveform::load(&file).unwrap();
    assert_eq!(loaded, w);
    let bytes = std::fs::read(&file).unwrap();
    assert_eq!(&bytes[..4], b"RZWF");
}
