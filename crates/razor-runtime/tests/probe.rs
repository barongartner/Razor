//! `MediaProber` behind razor-interchange's `MediaProbe` and razor-import's `Prober`.

use razor_core::{MediaKind, Rate, Time};
use razor_import::Prober;
use razor_import::device::ItemKind;
use razor_interchange::MediaProbe;
use razor_runtime::MediaProber;
use razor_testkit::{asset, id, require_media};

#[test]
fn interchange_probe_matches_the_manifest() {
    let path = require_media!(id::CAM_A);
    let info = MediaProbe::probe(&MediaProber, &path.to_string_lossy()).expect("probe");
    let want = &asset(id::CAM_A).unwrap().media_info;
    assert_eq!(info.kind, MediaKind::Video);
    assert_eq!(info.video.as_ref().unwrap().rate, Rate::FPS_30);
    assert_eq!(info.display_size(), want.display_size());
    assert_eq!(info.audio, want.audio);
    assert!((info.duration.secs() - want.duration.secs()).abs() < 0.05, "{} vs {}", info.duration, want.duration);
    assert!(MediaProbe::probe(&MediaProber, r"F:\nowhere\missing.mov").is_none());
}

#[test]
fn import_probe_reads_camera_and_capture_time() {
    let path = require_media!(id::IPHONE_HEVC_4K_VERTICAL);
    let p = Prober::probe(&MediaProber, &path, ItemKind::Video).unwrap();
    println!("{:?} {:?} {:?} {:?}", p.codec, p.camera, p.created, p.duration);
    assert_eq!(p.codec.as_deref(), Some("hevc"));
    assert_eq!(p.camera.as_deref(), Some("Apple iPhone 17"));
    assert_eq!(p.info.display_size(), Some((2160, 3840)));
    assert_eq!(p.info.video.as_ref().unwrap().rotation, 90);
    assert_eq!(p.created.unwrap().date().to_string(), "2026-11-19");
    assert!((p.duration.unwrap() - 10.0).abs() < 0.05);

    if let Some(heic) = razor_testkit::media_path(id::PHOTO_HEIC) {
        let s = Prober::probe(&MediaProber, &heic, ItemKind::Photo).unwrap();
        assert_eq!(s.info.kind, MediaKind::Image);
        assert_eq!(s.info.duration, Time::MAX);
        assert_eq!(s.duration, None);
    }
    assert!(Prober::probe(&MediaProber, std::path::Path::new(r"F:\nowhere\missing.mov"), ItemKind::Video).is_err());
}
