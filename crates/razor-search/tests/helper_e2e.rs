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
        audio_role: None,
    }
}

/// Copies of real clips from `C:\Users\Baron\Videos` in `F:\Space\Razor\vsearch-test\real`, plus a
/// faster-whisper transcript of the talking-head one, searched by what's on screen and what's said.
#[test]
#[ignore]
fn real_clips_are_found() {
    const REAL: &str = r"F:\Space\Razor\vsearch-test\real";
    let names = [
        ("Heritage Deli Ad Landscape Chill 1", 29.3),
        ("Heritage Bakery Ad", 37.5),
        ("Toxicity Cover Vertical Uncropped", 60.0),
        ("DFM-001 Short - Seed Oils Hook", 39.12),
        ("Double Shotgun Kill", 6.4),
    ];
    let mut items: Vec<MediaItem> = names
        .iter()
        .enumerate()
        .map(|(i, (n, d))| {
            let mut it = item(i as u64 + 1, n, *d);
            it.path = Path::new(REAL).join(format!("{n}.mp4")).to_string_lossy().into_owned();
            it.info.file_size = std::fs::metadata(&it.path).map(|m| m.len()).unwrap_or(0);
            it
        })
        .collect();
    if items.iter().any(|i| i.info.file_size == 0) {
        panic!("copy the real clips to {REAL} first");
    }
    items[3].analysis.insert(
        razor_core::AnalysisKind::Transcript,
        razor_core::AnalysisEntry { path: r"F:\Space\Razor\vsearch-test\seedoils.transcript.json".into(), status: razor_core::JobStatus::Done, error: None },
    );
    let cache = r"F:\Space\Razor\vsearch-test\cache-e2e-real";
    let cfg = HelperConfig::default();
    let mut index = Index::new(cache, &cfg.model);
    let refs: Vec<&MediaItem> = items.iter().collect();
    let report = Indexer { cfg: cfg.clone(), ..Indexer::default() }.run(&mut index, &refs, &mut |_| {}).unwrap();
    eprintln!("indexed {:?}, failed {:?}", report.indexed, report.failed);
    assert!(report.failed.is_empty());

    let mut enc = HelperTextEncoder::new(cfg);
    // (query, media, required range inside, why)
    let cases: &[(&str, u64, Option<(f64, f64)>, Why)] = &[
        ("dumplings", 1, None, Why::Visual),
        ("a polish flag", 1, Some((21.0, 24.0)), Why::Visual),
        ("cabbage rolls in tomato sauce", 1, Some((15.0, 20.0)), Why::Visual),
        ("text on a brown background", 2, None, Why::Visual),
        ("someone playing electric guitar", 3, None, Why::Visual),
        ("a concert crowd", 3, None, Why::Visual),
        ("a woman talking to the camera", 4, None, Why::Visual),
        ("a video game", 5, None, Why::Visual),
        ("a person shooting a gun", 5, None, Why::Visual),
        // Said at 0.9 s and 12 s; at 12 s the burned-in caption also shows it, so that one wins.
        ("doctor", 4, Some((10.5, 13.5)), Why::Said),
        ("what she was cooking with", 4, Some((34.0, 36.5)), Why::Said),
    ];
    for (q, want, range, why) in cases {
        let hits = index.query(Some(&mut enc), q, &SearchOpts::default()).unwrap();
        eprintln!("{q:?}:");
        for h in hits.iter().take(3) {
            eprintln!("    {:.3} {:6} {} {:.2}-{:.2}s {:?}", h.score, h.why.as_str(), h.name, h.range.start.secs(), h.range.end.secs(), h.text);
        }
        let top = hits.first().unwrap_or_else(|| panic!("no hits for {q:?}"));
        assert_eq!(top.media, MediaId(*want), "{q:?} found {}", top.name);
        // A spoken match can also be on screen (burned-in captions read "doctor" there), which
        // makes it "both".
        if *why == Why::Said {
            assert!(matches!(top.why, Why::Said | Why::Both) && top.text.is_some(), "{q:?} {:?}", top.why);
        } else {
            assert_eq!(top.why, *why, "{q:?}");
        }
        if let Some((a, b)) = range {
            let (s, e) = (top.range.start.secs(), top.range.end.secs());
            assert!(s >= a - 0.5 && e <= b + 0.5, "{q:?} range {s:.2}-{e:.2}, want inside {a}-{b}");
        }
    }
    // Nothing about hockey in there.
    assert!(index.query(Some(&mut enc), "a goalie making a save", &SearchOpts::default()).unwrap().iter().all(|h| h.score < 0.5));
    // The Ask AI tool's answer.
    let out = razor_search::tool::run(&mut index, Some(&mut enc), &serde_json::json!({"query": "dumplings", "limit": 2})).unwrap();
    eprintln!("{}", serde_json::to_string_pretty(&out).unwrap());
    assert_eq!(out["results"][0]["media"], "m1");
    enc.shutdown();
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
