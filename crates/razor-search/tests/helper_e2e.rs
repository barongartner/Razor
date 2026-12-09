//! Real run against the render helper: index the synthetic clips made by
//! `helper/vsearch/make_test_clips.sh` and check every query finds the right clip and stretch.
//! Needs the helper and the clips in `F:\Space\Razor\vsearch-test\synth`, so it's ignored by
//! default:
//!
//! ```text
//! cargo test -p razor-search --test helper_e2e -- --ignored --nocapture
//! ```

use razor_core::{MediaId, MediaInfo, MediaItem, MediaKind, Rate, Time, VideoInfo};
use razor_search::{HelperConfig, HelperTextEncoder, Index, Indexer, SearchOpts, Why};
use std::path::Path;

const DIR: &str = r"F:\Space\Razor\vsearch-test\synth";

fn item(id: u64, name: &str, secs: f64) -> MediaItem {
    let path = Path::new(DIR).join(format!("{name}.mp4"));
    MediaItem {
        id: MediaId(id),
        path: path.to_string_lossy().into_owned(),
        name: name.into(),
        bin: None,
        info: MediaInfo {
            kind: MediaKind::Video,
            duration: Time::from_secs(secs),
            video: Some(VideoInfo { width: 640, height: 360, rate: Rate::FPS_30, codec: "h264".into(), ..Default::default() }),
            audio: vec![],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
        },
        proxy: None,
        label: Default::default(),
        rating: Default::default(),
        notes: String::new(),
        analysis: Default::default(),
        offline: false,
        markers: vec![],
    }
}

#[test]
#[ignore]
fn synthetic_clips_are_found() {
    let items = [item(1, "Solid Red", 8.0), item(2, "Hockey Card", 8.0), item(3, "Yellow Circle", 8.0), item(4, "Three Shots", 12.0)];
    if items.iter().any(|i| i.info.file_size == 0) {
        panic!("make the clips first (helper/vsearch/make_test_clips.sh) and copy them to {DIR}");
    }
    let cache = std::env::temp_dir().join(format!("razor-search-e2e-{}", std::process::id()));
    let cfg = HelperConfig::default();
    let mut index = Index::new(&cache, &cfg.model);
    let refs: Vec<&MediaItem> = items.iter().collect();
    let report = Indexer { cfg: cfg.clone(), ..Indexer::default() }.run(&mut index, &refs, &mut |p| eprintln!("  {p:?}")).unwrap();
    assert_eq!(report.indexed.len(), 4, "{:?}", report.failed);

    // The three-shot clip should split into three shots from the embeddings alone.
    let three = index.entry(MediaId(4)).unwrap().emb.as_ref().unwrap();
    eprintln!("three shots: {:?}", three.meta.shots);
    assert_eq!(three.meta.shots.len(), 3);

    let mut enc = HelperTextEncoder::new(cfg);
    let cases: &[(&str, u64, Option<(f64, f64)>)] = &[
        ("a solid red screen", 1, None),
        ("the word HOCKEY", 2, None),
        ("a yellow circle on a blue background", 3, None),
        ("a plain green screen", 4, Some((0.0, 4.0))),
        ("the word GOAL in red letters", 4, Some((4.0, 8.0))),
        ("a white square on a black background", 4, Some((8.0, 12.0))),
    ];
    for (q, want, range) in cases {
        let hits = index.query(Some(&mut enc), q, &SearchOpts::default()).unwrap();
        eprintln!("{q:?}:");
        for h in &hits {
            eprintln!("    {:.3} {} {:.2}-{:.2}s {:?}", h.score, h.name, h.range.start.secs(), h.range.end.secs(), h.tags);
        }
        let top = hits.first().unwrap_or_else(|| panic!("no hits for {q:?}"));
        assert_eq!(top.media, MediaId(*want), "{q:?} found {}", top.name);
        assert_eq!(top.why, Why::Visual);
        if let Some((a, b)) = range {
            let (s, e) = (top.range.start.secs(), top.range.end.secs());
            assert!(s >= a - 0.6 && e <= b + 0.6 && e - s >= (b - a) * 0.5, "{q:?} range {s:.2}-{e:.2}, want {a}-{b}");
        }
    }
    enc.shutdown();
    let _ = std::fs::remove_dir_all(&cache);
}
