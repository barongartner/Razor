//! The `DecodeService` contract on real files: one result per request, nothing for cancelled
//! requests, Fast mode and its `exact` flag, engines sharing a pool, proxy and render-preview
//! paths.

mod common;

use common::*;
use crossbeam_channel::unbounded;
use razor_core::{JobStatus, Proxy, Rate, Time};
use razor_engine::{DecodeMode, DecodeRequest, DecodeResult, DecodeService, Priority};
use razor_media::{DecoderOptions, PoolConfig};
use razor_runtime::{DecodeHub, MediaFrame, file_media_id, shows_at};
use razor_testkit::{id, require_media};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

fn hub(workers: usize) -> Arc<DecodeHub> {
    DecodeHub::new(PoolConfig { workers, decoder: DecoderOptions { threads: 2, ..Default::default() }, ..Default::default() }, 128 << 20)
}

#[test]
fn cancelled_requests_stay_silent_and_the_rest_answer_once() {
    let path = require_media!(id::CAM_A);
    let mut p = razor_core::Project::new("t");
    let m = razor_testkit::add_media(&mut p, id::CAM_A);
    let h = hub(1);
    h.set_project(&p);
    let dec = h.decoder();
    let path: Arc<str> = Arc::from(path.to_string_lossy().as_ref());
    let (tx, rx) = unbounded::<DecodeResult<MediaFrame>>();
    // One worker, 40 requests far apart: most are still queued when the cancel lands.
    for i in 1..=40u64 {
        let req = DecodeRequest { id: i, media: Some(m), path: path.clone(), time: Time::from_secs(i as f64 * 1.1), mode: DecodeMode::Accurate, priority: Priority::Background };
        dec.submit(req, &tx);
    }
    let cancelled: Vec<u64> = (6..=40).collect();
    dec.cancel(&cancelled);
    let mut got: HashMap<u64, usize> = HashMap::new();
    let t0 = std::time::Instant::now();
    while let Ok(r) = rx.recv_timeout(Duration::from_secs(10)) {
        println!("result {} after {:?}", r.id, t0.elapsed());
        assert!(r.result.is_ok(), "{:?}", r.result.err());
        *got.entry(r.id).or_default() += 1;
    }
    for i in 1..=5 {
        assert_eq!(got.get(&i), Some(&1), "request {i} answered exactly once");
    }
    for i in &cancelled {
        assert!(!got.contains_key(i), "cancelled request {i} answered");
    }
    assert_eq!(h.outstanding(), 0);
    println!("40 submitted, 35 cancelled at once: {} answered, pool decoded {} frames", got.len(), h.pool().decoded());
}

#[test]
fn fast_mode_lands_on_keyframes_and_says_when_it_is_exact() {
    let path = require_media!(id::CAM_B);
    let mut p = razor_core::Project::new("t");
    let m = razor_testkit::add_media(&mut p, id::CAM_B);
    let h = hub(2);
    h.set_project(&p);
    let dec = h.decoder();
    let ps = path.to_string_lossy().into_owned();
    let fps = Rate::FPS_30;

    let t = Time::from_frames(45, fps) + Time::from_millis(5);
    let f = decode_one(&dec, 1, m, &ps, t, DecodeMode::Fast);
    assert!(f.pts <= t && f.frame.video.keyframe, "fast gives the keyframe at or before: {}", f.pts);
    assert_eq!(f.exact, shows_at(&f.frame.video, t));
    assert!(!f.exact, "frame 45 is not a keyframe in a 60-frame GOP");

    let a = decode_one(&dec, 2, m, &ps, t, DecodeMode::Accurate);
    assert!(a.exact);
    assert_eq!(a.pts, Time::from_frames(45, fps));
    // Now decoded: fast is served from the cache, exact.
    let f2 = decode_one(&dec, 3, m, &ps, t, DecodeMode::Fast);
    assert!(f2.exact && f2.pts == a.pts);
    // Time zero is a keyframe: fast is exact there.
    let z = decode_one(&dec, 4, m, &ps, Time::ZERO, DecodeMode::Fast);
    assert!(z.exact && z.pts == Time::ZERO);
    assert_eq!(z.frame.display_size, (1920, 1080));
    assert_eq!(z.frame.media, Some(m));
}

#[test]
fn engines_share_the_pool_without_mixing_up_ids() {
    let path = require_media!(id::CAM_C);
    let mut p = razor_core::Project::new("t");
    let m = razor_testkit::add_media(&mut p, id::CAM_C);
    let h = hub(2);
    h.set_project(&p);
    let (a, b) = (h.decoder(), h.decoder());
    let path: Arc<str> = Arc::from(path.to_string_lossy().as_ref());
    let (ta, ra) = unbounded::<DecodeResult<MediaFrame>>();
    let (tb, rb) = unbounded::<DecodeResult<MediaFrame>>();
    // Both engines use request id 1 (each engine counts from 1).
    let req = |t: f64| DecodeRequest { id: 1, media: Some(m), path: path.clone(), time: Time::from_secs(t), mode: DecodeMode::Accurate, priority: Priority::Now };
    a.submit(req(2.0), &ta);
    b.submit(req(4.0), &tb);
    // Cancelling id 1 on engine B must not touch engine A's id 1.
    b.cancel(&[1]);
    let ra1 = ra.recv_timeout(Duration::from_secs(20)).expect("engine A's result");
    assert_eq!(ra1.result.unwrap().pts, Time::from_secs(2.0));
    assert!(rb.recv_timeout(Duration::from_millis(1500)).is_err(), "engine B cancelled its request");
    b.submit(req(4.0), &tb);
    assert_eq!(rb.recv_timeout(Duration::from_secs(20)).unwrap().result.unwrap().pts, Time::from_secs(4.0));
}

#[test]
fn proxy_and_preview_paths() {
    let original = require_media!(id::IPHONE_HEVC_4K_VERTICAL);
    let Some(proxy) = iphone_proxy() else {
        eprintln!("skipped: no iPhone proxy in {}", scratch().display());
        return;
    };
    let mut p = razor_core::Project::new("t");
    let m = razor_testkit::add_media(&mut p, id::IPHONE_HEVC_4K_VERTICAL);
    let h = hub(1);
    h.set_project(&p);
    let dec = h.decoder();
    let px = proxy.to_string_lossy().into_owned();

    // Before the project lists the proxy, its frames still decode (as a plain file).
    let early = decode_one(&dec, 1, m, &px, Time::from_secs(1.0), DecodeMode::Accurate);
    assert!(!early.frame.video.from_proxy);
    assert_eq!(early.frame.video.display_size(), (540, 960));

    // Proxy finished: frames come out marked, cached apart, sized as the original.
    p.media_mut(m).unwrap().proxy = Some(Proxy { path: px.clone(), width: 540, height: 960, status: JobStatus::Done });
    h.set_project(&p);
    let f = decode_one(&dec, 2, m, &px, Time::from_secs(1.0), DecodeMode::Accurate);
    assert!(f.frame.video.from_proxy && f.frame.from_proxy());
    assert_eq!(f.frame.video.rotation, 0, "proxies are stored upright");
    assert_eq!(f.frame.display_size, (2160, 3840));
    assert_eq!(f.pts, Time::from_secs(1.0));
    assert!(h.cache().contains_at(m, true, Time::from_secs(1.0)));
    assert!(!h.cache().contains_at(m, false, Time::from_secs(1.0)), "proxy frames never stand in for originals");

    // A render-preview file: no media id, a made-up stable one for the cache.
    let (tx, rx) = unbounded::<DecodeResult<MediaFrame>>();
    let op: Arc<str> = Arc::from(original.to_string_lossy().as_ref());
    dec.submit(DecodeRequest { id: 3, media: None, path: op.clone(), time: Time::from_secs(0.5), mode: DecodeMode::Accurate, priority: Priority::Now }, &tx);
    let r = rx.recv_timeout(Duration::from_secs(60)).unwrap().result.unwrap();
    assert_eq!(r.frame.media, None);
    assert_eq!(r.frame.display_size, (2160, 3840));
    assert_eq!(r.frame.video.rotation, 90);
    // The original path is in the project, so it's cached under the media; a file the project
    // doesn't know goes under its path's id.
    assert!(h.cache().contains_at(m, false, Time::from_secs(0.5)));
    let unknown = file_media_id(r"F:\nowhere\Preview 1.mkv");
    assert!(unknown.0 >= 1 << 63);
}
