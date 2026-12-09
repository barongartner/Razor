//! Enhance Speech through the real mixer: `MediaAudio::read_segment` swaps razor-enhance's
//! cached render in for a clip's decoded source, and plays the original until it exists.

use razor_audio::render_offline;
use razor_core::ops::PlaceMode;
use razor_core::*;
use razor_enhance::{Audio, CacheKey, Recipe};
use razor_runtime::MediaAudio;
use std::sync::Arc;

fn mean_abs(v: &[f32]) -> f32 {
    v.iter().map(|x| x.abs()).sum::<f32>() / v.len().max(1) as f32
}

#[test]
fn enhanced_audio_replaces_the_source_once_rendered() {
    let dir = std::env::temp_dir().join(format!("razor-runtime-ai-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Source: 4 s of a steady 0.5 level, stereo, 48 kHz.
    let src = dir.join("src.wav");
    Audio::new(48_000, 2, vec![0.5; 4 * 48_000 * 2]).write(&src).unwrap();
    let info = razor_media::probe(&src).expect("probe the test WAV");
    let mut p = Project::new("ai");
    let seq = p.active_sequence.unwrap();
    let m = p.import_media(&src.to_string_lossy(), info, None).unwrap();
    let a1 = p.sequence(seq).unwrap().audio_tracks[0].id;
    let ids = p.add_clip(seq, m, None, Time::ZERO, None, Some(a1), PlaceMode::Overwrite).unwrap();
    p.add_effect(seq, ids[0], "razor.audio.enhance_speech", None).unwrap();
    let stream = p.media(m).unwrap().info.audio[0].stream_index;

    let prov = MediaAudio::new();
    prov.set_ai_audio_cache(&dir);
    prov.set_project(Arc::new(p.clone()));
    let range = TimeRange::new(Time::from_secs(1.0), Time::from_secs(2.0));
    let graph = resolve_audio(&p, seq, range).unwrap();
    let before = render_offline(&graph, range, &*prov);
    assert!(mean_abs(&before) > 0.2, "the original plays while nothing is rendered: {}", mean_abs(&before));
    assert!(prov.ai_pending_blocks() > 0);

    // The helper's render: silence (all noise removed). Strength 80% leaves 20% of the original.
    let k = CacheKey::new(p.media(m).unwrap(), stream, &Recipe::enhance());
    for b in 0..k.block_count() {
        let (s, e) = k.block_frames(b);
        Audio::new(48_000, k.channels, vec![0.0; (e - s) as usize * k.channels as usize]).write(&k.path(&dir, b, None)).unwrap();
    }
    prov.reset_ai_audio();
    let after = render_offline(&graph, range, &*prov);
    let ratio = mean_abs(&after) / mean_abs(&before);
    assert!((ratio - 0.2).abs() < 0.02, "enhanced at 80% should be 0.2 of the original, got {ratio}");
    let _ = std::fs::remove_dir_all(&dir);
}
