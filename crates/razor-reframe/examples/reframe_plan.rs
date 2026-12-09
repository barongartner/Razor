//! Reframe a clip from a subject analysis through the real project path (a sequence, Auto
//! Reframe Sequence, the keyframes it writes) and dump the crop those keyframes show at every
//! frame, for `helper/reframe/preview.py` to render.
//!
//!   reframe_plan <analysis.json> <aspect 9:16|1:1|4:5> <default|sports|talking|tripod> <out.json> [start end]

use razor_core::ops::PlaceMode;
use razor_core::*;
use razor_reframe::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 5 {
        eprintln!("usage: reframe_plan <analysis.json> <aspect> <default|sports|talking|tripod> <out.json> [start end]");
        std::process::exit(2);
    }
    let a = SubjectAnalysis::load(std::path::Path::new(&args[1])).expect("analysis");
    let aspect = Aspect::parse(&args[2]).expect("aspect");
    let opts = match args[3].as_str() {
        "sports" => ReframeOptions::sports(),
        "talking" => ReframeOptions::talking_head(),
        "tripod" => ReframeOptions { mode: CameraMode::Tripod, ..Default::default() },
        _ => ReframeOptions::default(),
    };
    let rate = Rate::from_f64(a.fps);
    let start = args.get(5).and_then(|s| s.parse::<f64>().ok()).unwrap_or(a.start.secs());
    let end = args.get(6).and_then(|s| s.parse::<f64>().ok()).unwrap_or(a.end.secs() + 1.0 / a.sample_fps);

    let mut p = Project::new("reframe test");
    let seq = p.active_sequence.unwrap();
    p.sequence_mut(seq).unwrap().settings = SequenceSettings { width: a.width, height: a.height, rate, ..Default::default() };
    let m: MediaId = p.alloc();
    p.media.push(MediaItem {
        id: m,
        path: a.media.clone(),
        name: "clip".into(),
        bin: None,
        info: MediaInfo {
            kind: MediaKind::Video,
            duration: Time::from_secs(end + 1.0),
            video: Some(VideoInfo { width: a.width, height: a.height, rate, ..Default::default() }),
            audio: vec![],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        },
        proxy: None,
        label: Label::None,
        rating: Rating::None,
        notes: String::new(),
        analysis: Default::default(),
        offline: false,
        markers: vec![],
        audio_role: None,
    });
    let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
    let range = TimeRange::new(Time::from_secs(start).round_frame(rate), Time::from_secs(end).floor_frame(rate));
    p.add_clip(seq, m, Some(range), Time::ZERO, Some(v1), None, PlaceMode::Overwrite).expect("clip");

    let mut h = History::default();
    let t0 = std::time::Instant::now();
    let r = h
        .apply("Auto Reframe Sequence", &mut p, |p| reframe_sequence(p, seq, aspect, &opts, &|_, _| Some(a.clone())))
        .expect("reframe");
    let solve_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let s = p.sequence(r.sequence).unwrap();
    let it = &s.video_tracks[0].items[0];
    let tr = it.effect("razor.transform").unwrap();
    let crop = path::fill_crop((a.width, a.height), (s.settings.width, s.settings.height));
    let n = it.duration.frame(rate);
    let mut rects = Vec::new();
    for j in 0..n {
        let local = Time::from_frames(j, rate);
        let src = it.source_time(local).unwrap().secs();
        let c = crop_for(tr.get("position", local).unwrap().as_vec2(), tr.get("scale", local).unwrap().f(), crop, (false, false));
        rects.push(serde_json::json!([src, c[0], c[1], c[2], c[3]]));
    }
    let rep = &r.reframed[0];
    let keys: Vec<serde_json::Value> = tr
        .param("position")
        .unwrap()
        .keys
        .iter()
        .map(|k| serde_json::json!([k.t.secs(), k.v.as_vec2(), format!("{:?}", k.interp)]))
        .collect();
    let out = serde_json::json!({
        "keys": keys,
        "start": it.source_in().unwrap().secs(),
        "fps": rate.fps(),
        "canvas": [s.settings.width, s.settings.height],
        "rects": rects,
        "report": rep,
        "solve_ms": solve_ms,
    });
    std::fs::write(&args[4], out.to_string()).expect("write");
    println!(
        "{} {}x{}: {} position keys, {} scale keys over {} frames, max error {:.2} px, {} shots {:?}, subject seen {:.0}%, solved in {:.1} ms",
        aspect.label(),
        s.settings.width,
        s.settings.height,
        rep.position_keys,
        rep.scale_keys,
        n,
        rep.max_error_px,
        rep.shots,
        rep.picks,
        rep.coverage * 100.0,
        solve_ms
    );
}
