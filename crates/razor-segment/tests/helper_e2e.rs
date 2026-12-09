//! End to end on the real render helper: cut here, run on the helper, copy back, read frames.
//! Needs the helper online and the test clip from `helper/segment/make_test_clip.sh` at
//! `F:\Space\Razor\Segment\Test\Moving Disk.mp4`, so it's ignored by default:
//!
//!   cargo test -p razor-segment --test helper_e2e -- --ignored --nocapture

use razor_core::{MattePoint, MattePrompt, MatteRefine, MediaId, Time, TimeRange};
use razor_segment::{HelperConfig, SegmentRequest, Stage, submit};
use std::path::Path;
use std::time::Duration;

const CLIP: &str = r"F:\Space\Razor\Segment\Test\Moving Disk.mp4";

/// Center of the disk at time t, normalized (matches make_test_clip.sh).
fn disk_center(t: f64) -> (f64, f64) {
    ((200.0 + 120.0 * t + 150.0) / 1920.0, (500.0 + 250.0 * (1.2 * t).sin() + 150.0) / 1080.0)
}

fn config() -> HelperConfig {
    let mut c = HelperConfig::detect(r"F:\Space\Razor\Segment\Cache");
    c.cache_dir = r"F:\Space\Razor\Segment\Cache\E2E".into();
    c
}

#[test]
#[ignore]
fn object_mask_follows_the_disk() {
    if !Path::new(CLIP).is_file() {
        eprintln!("no test clip, skipping");
        return;
    }
    let cfg = config();
    let _ = std::fs::remove_dir_all(&cfg.cache_dir);
    let range = TimeRange::new(Time::from_secs(4.0), Time::from_secs(5.0));
    let (cx, cy) = disk_center(4.5);
    let prompt = MattePrompt::object(MediaId(1), range, Time::from_secs(4.5), vec![MattePoint { x: cx, y: cy, include: true }], None);
    let req = SegmentRequest::from_file(&cfg, CLIP, prompt, MatteRefine { temporal: 0.3, smooth: 3.0, ..MatteRefine::default() }).unwrap();
    // Start clean on the helper too, so the model really runs.
    let raw = req.keys(std::fs::metadata(CLIP).unwrap().len()).raw;
    cfg.run(&format!("rm -rf jobs/razor-seg-{raw}")).unwrap();
    let job = submit(&cfg, req.clone());
    let mut stages = Vec::new();
    while !job.is_finished() {
        let p = job.progress();
        if stages.last() != Some(&p.stage) {
            eprintln!("{:?} {:.0}%", p.stage, p.fraction * 100.0);
            stages.push(p.stage.clone());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let r = job.wait().expect("job runs");
    assert!(!r.cached);
    assert!(stages.contains(&Stage::Masking), "{stages:?}");
    assert_eq!(r.matte.len(), 30, "one matte frame per source frame");
    assert_eq!((r.matte.manifest.width, r.matte.manifest.height), (1920, 1080));
    // Inside the disk is masked, a point well outside isn't, at every frame.
    for i in 0..r.matte.len() {
        let t = r.matte.manifest.frame_times[i].secs();
        assert_eq!(r.matte.frame_at(r.matte.manifest.frame_times[i]), Some(i));
        let f = r.matte.load(i).unwrap();
        let (x, y) = disk_center(t);
        assert!(f.sample(x, y) > 0.9, "frame {} center {}", i + 1, f.sample(x, y));
        assert!(f.sample((x + 0.2).min(0.99), y) < 0.1, "frame {} outside", i + 1);
        // The disk is 300 px across: about 3.4% of the frame.
        let cov = f.coverage();
        assert!((0.025..0.05).contains(&cov), "frame {} coverage {cov}", i + 1);
    }
    // Second run with the same settings comes straight from the cache.
    let again = submit(&cfg, req.clone()).wait().unwrap();
    assert!(again.cached);
    // Re-refining reuses the raw matte on the helper (no new upload or model run).
    let mut req2 = req;
    req2.refine = MatteRefine { grow: 10.0, ..MatteRefine::default() };
    let grown = submit(&cfg, req2).wait().unwrap();
    assert_eq!(grown.keys.raw, r.keys.raw);
    assert!(grown.matte.load(5).unwrap().coverage() > r.matte.load(5).unwrap().coverage());
    eprintln!("first run {:.1}s {:?}", r.seconds, r.timings);
    eprintln!("refine-only {:.1}s {:?}", grown.seconds, grown.timings);
}

#[test]
#[ignore]
fn cancel_stops_the_helper() {
    if !Path::new(CLIP).is_file() {
        return;
    }
    let cfg = config();
    let range = TimeRange::new(Time::from_secs(0.0), Time::from_secs(8.0));
    let req = SegmentRequest::from_file(&cfg, CLIP, MattePrompt::person(MediaId(1), range), MatteRefine::default()).unwrap();
    let job = submit(&cfg, req);
    while job.progress().stage != Stage::Masking && !job.is_finished() {
        std::thread::sleep(Duration::from_millis(200));
    }
    job.cancel();
    let t = std::time::Instant::now();
    let r = job.wait();
    assert!(matches!(r, Err(razor_segment::SegmentError::Cancelled)), "{r:?}");
    assert!(t.elapsed() < Duration::from_secs(20));
}
