//! Exports of real `Project`s: smart rendering of a cut timeline, media trimming for the helper,
//! SRT sidecars, and the helper round trip (that one needs the render helper, so it's ignored
//! unless asked for: `cargo test -p razor-export -- --ignored helper`).

use razor_core::*;
use razor_export::decode::VideoReader;
use razor_export::export::{CancelToken, ExportRequest, Stage, export};
use razor_export::preset::{self, OutputSize, Preset};
use razor_export::sequence::{ExportSpec, export_sequence};
use razor_export::testkit::{CutsRenderer, TestPattern, ToneRenderer, read_code};
use razor_export::timing::SourceFormat;
use razor_export::verify::{self, VerifyOptions};
use razor_export::{CaptionExport, helper};
use std::path::{Path, PathBuf};

fn out_dir(name: &str) -> PathBuf {
    let root = std::env::var("RAZOR_TEST_MEDIA").unwrap_or_else(|_| r"F:\Space\Razor\TestMedia".into());
    let d = PathBuf::from(root).join("export").join(name);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// H.264 at the sequence size, IDR every 15 frames exactly, smart rendering on.
fn smart_preset() -> Preset {
    let mut p = preset::find(&preset::builtin(), "youtube_1080p").unwrap().clone();
    p.id = "smart_test".into();
    p.smart_render = true;
    let v = p.video.as_mut().unwrap();
    v.size = OutputSize::Sequence;
    v.speed = Some("ultrafast".into());
    v.level = None;
    v.keyframe_frames = Some(15);
    v.keyframe_secs = None;
    v.options.insert("sc_threshold".into(), "0".into());
    p
}

fn make_source(path: &Path, secs: f64, p: &Preset) {
    if path.exists() {
        std::fs::remove_file(path).unwrap();
    }
    let req = ExportRequest {
        preset: p.clone(),
        output: path.to_path_buf(),
        range: TimeRange::new(Time::ZERO, Time::from_secs(secs)),
        source: SourceFormat { width: 320, height: 240, rate: Rate::FPS_30, sample_rate: 48000, channels: 2 },
        verify: None,
    };
    let mut v = TestPattern::new(Rate::FPS_30);
    let mut a = ToneRenderer::sine(48000, 2);
    export(&req, Some(&mut v), Some(&mut a), &CancelToken::new(), &mut |_| {}).unwrap();
}

fn import(p: &mut Project, path: &Path) -> MediaId {
    let probe = verify::probe(path).unwrap();
    let v = probe.video().unwrap();
    let id: MediaId = p.alloc();
    p.media.push(MediaItem {
        id,
        path: path.to_string_lossy().into_owned(),
        name: path.file_stem().unwrap().to_string_lossy().into_owned(),
        bin: None,
        info: MediaInfo {
            kind: MediaKind::Video,
            duration: Time::from_secs(v.duration_secs),
            video: Some(VideoInfo {
                width: v.width,
                height: v.height,
                rate: Rate::from_f64(v.fps),
                rotation: 0,
                codec: v.codec.clone(),
                pix_fmt: v.pix_fmt.clone(),
                bit_depth: 8,
                has_alpha: false,
                color_primaries: "bt709".into(),
                color_transfer: "bt709".into(),
                color_matrix: "bt709".into(),
                full_range: false,
                stream_index: 0,
                // Square pixels and constant rate: the test renders its own clips.
                ..Default::default()
            }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
            container: probe.container.clone(),
            creation_time: None,
            timecode: None,
            file_size: probe.size_bytes,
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
    id
}

fn clip(p: &mut Project, media: MediaId, start: Time, dur: Time, source_in: Time) -> Item {
    Item {
        id: p.alloc(),
        name: "clip".into(),
        start,
        duration: dur,
        kind: ItemKind::Media { media, source_in, speed: Speed::default(), stream: Stream::Video },
        effects: p.intrinsic_effects(true, false),
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: vec![],
    }
}

fn f(n: i64) -> Time {
    Time::from_frames(n, Rate::FPS_30)
}

/// Two clips with jump cuts: output [0,87) shows source [0,87), output [87,144) shows source
/// [123,180) (to the end of the file).
fn cut_project(src: &Path) -> (Project, SequenceId) {
    let mut p = Project::new("Smart");
    let seq = p.active_sequence.unwrap();
    let m = import(&mut p, src);
    let a = clip(&mut p, m, f(0), f(87), f(0));
    let b = clip(&mut p, m, f(87), f(57), f(123));
    let s = p.sequence_mut(seq).unwrap();
    s.settings.width = 320;
    s.settings.height = 240;
    s.settings.rate = Rate::FPS_30;
    s.video_tracks[0].items = vec![a, b];
    (p, seq)
}

fn codes(path: &Path) -> Vec<u32> {
    let mut rd = VideoReader::open(path).unwrap();
    let (w, h) = (rd.width, rd.height);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let mut out = Vec::new();
    while rd.next().unwrap().is_some() {
        rd.to_rgba(w, h, &mut buf, w as usize * 4).unwrap();
        out.push(read_code(&buf, w as usize * 4, w, h));
    }
    out
}

#[test]
fn smart_render_copies_whole_gops_and_encodes_around_cuts() {
    let dir = out_dir("smart");
    let p = smart_preset();
    let src = dir.join("Smart Source.mp4");
    make_source(&src, 6.0, &p);
    let (project, seq) = cut_project(&src);
    let mut spec = ExportSpec::new(p.clone(), dir.join("Smart Cut.mp4"));
    spec.sequence = Some(seq);
    let mut v = CutsRenderer::new(project.clone(), seq);
    let mut a = ToneRenderer::sine(48000, 2);
    let mut stages = Vec::new();
    let r = export_sequence(&project, &spec, Some(&mut v), Some(&mut a), &CancelToken::new(), &mut |pr| {
        if stages.last() != Some(&pr.stage) {
            stages.push(pr.stage);
        }
    })
    .unwrap();
    let s = r.smart.clone().unwrap();
    eprintln!("{s:?} stages {stages:?}");
    assert_eq!(s.fallback, None);
    // GOPs 0-75 of the first clip and 135-180 of the second are copied; 75-87 and 123-135
    // (output 87-99) are encoded.
    assert_eq!(s.copied_frames, 75 + 45);
    assert_eq!(s.encoded_frames, 24);
    assert!(stages.contains(&Stage::Copying));
    let ver = r.verify.as_ref().unwrap();
    assert!(ver.ok, "{:?}", ver.problems);
    for c in &ver.checks {
        assert!(c.psnr > 30.0, "{c:?}");
    }
    let got = codes(Path::new(&r.output));
    let want: Vec<u32> = (0..144).map(|k| if k < 87 { k } else { 123 + (k - 87) }).collect();
    assert_eq!(got, want);
    // Audio is there and lasts as long as the picture.
    let probe = verify::probe(Path::new(&r.output)).unwrap();
    assert!((probe.audio().unwrap().duration_secs - 4.8).abs() < 0.05);
}

#[test]
fn smart_render_falls_back_when_the_source_doesnt_match() {
    let dir = out_dir("smart");
    let mut src_preset = smart_preset();
    src_preset.id = "smart_level".into();
    // A different level_idc: the SPS differs, so nothing may be copied. (A "main" profile
    // request isn't enough: ultrafast settings already come out as Main with an identical SPS.)
    src_preset.video.as_mut().unwrap().level = Some("3.0".into());
    let src = dir.join("Smart Source Level 3.mp4");
    make_source(&src, 6.0, &src_preset);
    let (project, seq) = cut_project(&src);
    let mut spec = ExportSpec::new(smart_preset(), dir.join("Smart Fallback.mp4"));
    spec.sequence = Some(seq);
    let mut v = CutsRenderer::new(project.clone(), seq);
    let r = export_sequence(&project, &spec, Some(&mut v), None, &CancelToken::new(), &mut |_| {}).unwrap();
    let s = r.smart.clone().unwrap();
    assert_eq!(s.copied_frames, 0);
    let why = s.fallback.unwrap();
    assert!(why.contains("SPS"), "{why}");
    assert!(r.verify.as_ref().unwrap().ok);
    let got = codes(Path::new(&r.output));
    assert_eq!(got.len(), 144);
    assert_eq!(got[86], 86);
    assert_eq!(got[87], 123);
}

#[test]
fn trimmed_media_lines_up_with_the_original() {
    let dir = out_dir("trim");
    let mut p = smart_preset();
    p.video.as_mut().unwrap().keyframe_frames = Some(30);
    let src = dir.join("Trim Source.mp4");
    make_source(&src, 10.0, &p);
    let dst = dir.join("Trim Out.mov");
    let t = helper::trim_media(&src, TimeRange::new(Time::from_secs(4.2), Time::from_secs(6.0)), &dst).unwrap();
    // Keyframe at or before 4.2 s is frame 120 (4.0 s).
    assert!((t.shift.secs() - 4.0).abs() < 1e-3, "shift {}", t.shift);
    assert!(t.duration.secs() > 2.0 && t.duration.secs() < 4.5, "duration {}", t.duration);
    let mut rd = VideoReader::open(&dst).unwrap();
    let (w, h) = (rd.width, rd.height);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    for secs in [0.0, 0.2, 1.0, 2.0] {
        rd.seek(secs).unwrap();
        rd.to_rgba(w, h, &mut buf, w as usize * 4).unwrap();
        let want = ((secs + t.shift.secs()) * 30.0).round() as u32;
        assert_eq!(read_code(&buf, w as usize * 4, w, h), want, "at {secs}");
    }
    let probe = verify::probe(&dst).unwrap();
    assert!(probe.audio().is_some());
    assert_eq!(t.streams.get(&1), Some(&1));
}

#[test]
fn trimming_iphone_hevc_keeps_rotation_and_audio() {
    // Made by ffmpeg: 3 s 1920x1080 HEVC 10-bit with a 90 degree display matrix, AAC audio.
    let src = PathBuf::from(r"F:\Space\Razor\TestMedia\export\media\iPhone HEVC 10bit Vertical.mov");
    if !src.exists() {
        eprintln!("skipping: {} missing", src.display());
        return;
    }
    let before = verify::probe(&src).unwrap();
    assert_ne!(before.video().unwrap().rotation, 0.0);
    let dst = out_dir("trim").join("iPhone Trim.mov");
    let t = helper::trim_media(&src, TimeRange::new(Time::from_secs(1.2), Time::from_secs(1.8)), &dst).unwrap();
    let after = verify::probe(&dst).unwrap();
    let v = after.video().unwrap();
    assert_eq!((v.codec.as_str(), v.width, v.height, v.pix_fmt.as_str()), ("hevc", 1920, 1080, "yuv420p10le"));
    assert_eq!(v.rotation, before.video().unwrap().rotation);
    assert!(after.audio().is_some());
    assert!(t.shift <= Time::from_secs(1.2), "{}", t.shift);
    // The frame at original time 1.5 s is the frame at 1.5 - shift in the trimmed file.
    let mut a = VideoReader::open(&src).unwrap();
    let mut b = VideoReader::open(&dst).unwrap();
    a.seek(1.5).unwrap();
    b.seek(1.5 - t.shift.secs()).unwrap();
    let (w, h) = (480, 270);
    let mut fa = vec![0u8; w * h * 4];
    let mut fb = vec![0u8; w * h * 4];
    a.to_rgba(w as u32, h as u32, &mut fa, w * 4).unwrap();
    b.to_rgba(w as u32, h as u32, &mut fb, w * 4).unwrap();
    assert_eq!(verify::psnr_rgba(&fa, w * 4, &fb, w * 4, w as u32, h as u32), 100.0);
}

#[test]
fn used_media_follows_speed_nesting_and_transitions() {
    let mut p = Project::new("Used");
    let seq = p.active_sequence.unwrap();
    // Its own file: the smart tests rewrite theirs while running in parallel.
    let src = out_dir("used").join("Used Source.mp4");
    if !src.exists() {
        make_source(&src, 6.0, &smart_preset());
    }
    let m = import(&mut p, &src);
    let n = import(&mut p, &src);
    let a = clip(&mut p, m, Time::from_secs(0.0), Time::from_secs(2.0), Time::from_secs(1.0));
    let mut b = clip(&mut p, n, Time::from_secs(2.0), Time::from_secs(2.0), Time::from_secs(0.5));
    if let ItemKind::Media { speed, .. } = &mut b.kind {
        speed.rate = 2.0;
    }
    let xid = p.alloc();
    let s = p.sequence_mut(seq).unwrap();
    s.video_tracks[0].items = vec![a, b];
    s.video_tracks[0].transitions.push(Transition {
        id: xid,
        kind: "razor.transition.cross_dissolve".into(),
        at: Time::from_secs(2.0),
        duration: Time::from_secs(1.0),
        align: TransitionAlign::Center,
        params: Default::default(),
    });
    let used = helper::used_media(&p, seq, TimeRange::new(Time::from_secs(0.5), Time::from_secs(3.0)));
    // Clip a: range 0.5..2.5 (transition handle) maps to source 1.5..3.5.
    assert_eq!(used[&m], TimeRange::new(Time::from_secs(1.5), Time::from_secs(3.5)));
    // Clip b at 2x: timeline 1.5..3.0 is local -0.5..1.0, source 0.5-1.0 .. 0.5+2.0.
    assert_eq!(used[&n], TimeRange::new(Time::from_secs(-0.5), Time::from_secs(2.5)));
}

#[test]
fn helper_copy_only_references_shipped_media() {
    let src = out_dir("used").join("Used Source.mp4");
    if !src.exists() {
        make_source(&src, 6.0, &smart_preset());
    }
    let mut p = Project::new("Prune");
    let seq = p.active_sequence.unwrap();
    let inside = import(&mut p, &src);
    let outside = import(&mut p, &src);
    let disabled = import(&mut p, &src);
    let hidden = import(&mut p, &src);
    let a = clip(&mut p, inside, Time::ZERO, Time::from_secs(2.0), Time::ZERO);
    let b = clip(&mut p, outside, Time::from_secs(5.0), Time::from_secs(1.0), Time::ZERO);
    let mut c = clip(&mut p, disabled, Time::from_secs(2.0), Time::from_secs(1.0), Time::ZERO);
    c.enabled = false;
    let d = clip(&mut p, hidden, Time::ZERO, Time::from_secs(1.0), Time::ZERO);
    let other = p.add_sequence("Unused", SequenceSettings::default());
    let s = p.sequence_mut(seq).unwrap();
    s.video_tracks[0].items = vec![a, c, b];
    s.video_tracks[1].items = vec![d];
    s.video_tracks[1].hidden = true;
    let range = TimeRange::new(Time::ZERO, Time::from_secs(3.0));
    let u = helper::usage(&p, seq, range);
    assert_eq!(u.media.keys().copied().collect::<Vec<_>>(), vec![inside]);
    let mut copy = p.clone();
    helper::prune(&mut copy, &u);
    assert!(copy.sequence(other).is_none());
    let s = copy.sequence(seq).unwrap();
    assert_eq!(s.video_tracks[0].items.len(), 1);
    assert!(s.video_tracks[1].items.is_empty());
    assert_eq!(copy.media.iter().map(|m| m.id).collect::<Vec<_>>(), vec![inside]);
    // Every media id the copy's items use is in the copy.
    for it in copy.sequences.iter().flat_map(|s| s.items()) {
        if let Some(m) = it.media() {
            assert!(copy.media(m).is_some());
        }
    }
}

#[test]
fn srt_sidecar_written_next_to_the_export() {
    let dir = out_dir("captions");
    let mut p = Project::new("Captions");
    let seq = p.active_sequence.unwrap();
    let gen_id = p.alloc();
    let item_id = p.alloc();
    let ct = p.alloc();
    let q = p.alloc();
    let s = p.sequence_mut(seq).unwrap();
    s.settings.width = 320;
    s.settings.height = 240;
    // A 2 second color matte so the sequence has a length.
    s.video_tracks[0].items.push(Item {
        id: item_id,
        name: "matte".into(),
        start: Time::ZERO,
        duration: Time::from_secs(2.0),
        kind: ItemKind::Generator(EffectInstance { id: gen_id, kind: "razor.generator.solid".into(), enabled: true, params: Default::default(), mask: None }),
        effects: vec![],
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: vec![],
    });
    s.captions.push(CaptionTrack {
        id: ct,
        name: "English".into(),
        language: "en".into(),
        style: TextStyle::default(),
        look: CaptionLook::Subtitle,
        highlight: None,
        position: [0.5, 0.85],
        cues: vec![Cue { id: q, start: Time::from_secs(0.5), end: Time::from_secs(1.5), text: "Hello there".into(), words: vec![] }],
        burn_in: false,
        enabled: true,
    });
    let mut pr = preset::find(&preset::builtin(), "youtube_1080p").unwrap().clone();
    pr.video.as_mut().unwrap().speed = Some("ultrafast".into());
    pr.video.as_mut().unwrap().level = None;
    let mut spec = ExportSpec::new(pr, dir.join("With Captions"));
    spec.captions = CaptionExport::NotBurned;
    spec.verify = Some(VerifyOptions::default());
    let mut v = TestPattern::new(Rate::FPS_30);
    let r = export_sequence(&p, &spec, Some(&mut v), None, &CancelToken::new(), &mut |_| {}).unwrap();
    assert!(r.output.ends_with("With Captions.mp4"));
    let srt = dir.join("With Captions.srt");
    assert!(r.files.iter().any(|f| f.ends_with("With Captions.srt")));
    assert_eq!(std::fs::read_to_string(srt).unwrap(), "1\n00:00:00,500 --> 00:00:01,500\nHello there\n\n");
}

/// Real footage from Baron's PC (read only): a ReLive game clip, cut twice and exported as an
/// Instagram Reel (16:10 letterboxed into 9:16). Ignored by default because the clip only exists
/// on his machine.
#[test]
#[ignore]
fn real_footage_reel_export() {
    let src = PathBuf::from(r"C:\Users\Baron\Videos\Clips\Revolver Snipe.mp4");
    assert!(src.exists());
    let mut p = Project::new("Real Footage");
    let seq = p.active_sequence.unwrap();
    let m = import(&mut p, &src);
    let a = clip(&mut p, m, Time::ZERO, Time::from_secs(1.0), Time::from_secs(0.2));
    let b = clip(&mut p, m, Time::from_secs(1.0), Time::from_secs(1.0), Time::from_secs(1.5));
    let s = p.sequence_mut(seq).unwrap();
    s.settings.width = 1920;
    s.settings.height = 1200;
    s.settings.rate = Rate::FPS_30;
    s.video_tracks[0].items = vec![a, b];
    let mut pr = preset::find(&preset::builtin(), "instagram_reel").unwrap().clone();
    pr.video.as_mut().unwrap().speed = Some("veryfast".into());
    let out = out_dir("real").join("Revolver Snipe Reel.mp4");
    let mut spec = ExportSpec::new(pr, &out);
    spec.sequence = Some(seq);
    let mut v = CutsRenderer::new(p.clone(), seq);
    let mut au = ToneRenderer::sine(48000, 2);
    let r = export_sequence(&p, &spec, Some(&mut v), Some(&mut au), &CancelToken::new(), &mut |_| {}).unwrap();
    let ver = r.verify.unwrap();
    for c in &ver.checks {
        eprintln!("frame {} psnr {:.1}", c.frame, c.psnr);
    }
    assert!(ver.ok, "{:?}", ver.problems);
    assert_eq!((r.width, r.height, r.frames), (1080, 1920, 60));
}

/// The real razor-cli on the helper reads the job this runner writes: it must get past parsing,
/// path remapping and its missing-media check. Until razor-export is linked into it, it stops
/// there with `not_linked`; after that, the export must come back verified.
#[test]
#[ignore]
fn helper_job_is_accepted_by_razor_cli() {
    let cfg = helper::HelperConfig::default();
    assert!(cfg.ping(), "helper not reachable");
    let src = out_dir("helper").join("Helper Source.mp4");
    if !src.exists() {
        make_source(&src, 3.0, &smart_preset());
    }
    let mut p = Project::new("Razor Cli Check");
    let seq = p.active_sequence.unwrap();
    let m = import(&mut p, &src);
    let a = clip(&mut p, m, Time::ZERO, Time::from_secs(1.0), Time::from_secs(0.5));
    let s = p.sequence_mut(seq).unwrap();
    s.settings.width = 320;
    s.settings.height = 240;
    s.video_tracks[0].items = vec![a];
    let mut pr = preset::find(&preset::builtin(), "youtube_1080p").unwrap().clone();
    pr.video.as_mut().unwrap().size = OutputSize::Sequence;
    let out = out_dir("helper").join("Razor Cli Check.mp4");
    let spec = ExportSpec::new(pr, &out);
    match helper::export_on_helper(&cfg, &p, &spec, &CancelToken::new(), &mut |_| {}) {
        Ok(r) => {
            eprintln!("razor-cli exported: {r:?}");
            assert_eq!(r.frames, 30);
            assert!(r.verify.map(|v| v.ok).unwrap_or(false));
        }
        Err(e) => {
            let msg = format!("{e:#}");
            eprintln!("{msg}");
            assert!(msg.contains("not_linked"), "razor-cli rejected the job: {msg}");
        }
    }
    assert_eq!(cfg.run("ls \"$HOME\"/razor/jobs | grep -c Razor_Cli_Check || true").unwrap().trim(), "0");
}

/// Ships a project to the real render helper and back, with a stand-in razor-cli (a bash script
/// that encodes with the helper's ffmpeg and prints RAZOR-EVENT lines), until razor-cli lands.
#[test]
#[ignore]
fn helper_round_trip_with_stand_in_cli() {
    let cfg0 = helper::HelperConfig::default();
    assert!(cfg0.ping(), "helper not reachable");
    let dir = out_dir("helper");
    let src = dir.join("Helper Source.mp4");
    if !src.exists() {
        make_source(&src, 3.0, &smart_preset());
    }
    let mut p = Project::new("Helper Test");
    let seq = p.active_sequence.unwrap();
    let m = import(&mut p, &src);
    let a = clip(&mut p, m, Time::ZERO, Time::from_secs(2.0), Time::from_secs(0.5));
    let s = p.sequence_mut(seq).unwrap();
    s.settings.width = 320;
    s.settings.height = 240;
    s.video_tracks[0].items = vec![a];
    let script = r#"#!/bin/bash
# Stand-in for razor-cli: checks the job and project the runner sent, encodes a test clip with
# the helper's ffmpeg, and reports with the same JSON lines razor-cli prints.
set -e
[ "$1" = export ] || exit 2
job="$2"
field() { python3 -c "import json,sys;j=json.load(open(sys.argv[1]));print(eval(sys.argv[2]))" "$job" "$1"; }
out=$(field "j['output']")
proj=$(field "j['project']")
media=$(field "j['remap'][0][1]")
echo '{"event":"start","command":"export","version":"stand-in","detail":{}}'
test -s "$media" || { echo '{"event":"error","kind":"missing_media","message":"media missing"}'; exit 1; }
grep -q '"name": "Helper Test"' "$proj"
grep -qF "$media" "$proj"
test "$(field "j['sequence']")" = s1
echo '{"event":"progress","stage":"render","done":0,"total":60,"fps":0.0,"eta_s":0.0}'
ffmpeg -v error -y -f lavfi -i testsrc2=size=320x240:rate=30 -frames:v 60 -c:v libx264 -preset ultrafast -pix_fmt yuv420p "$out"
echo '{"event":"progress","stage":"render","done":60,"total":60,"fps":60.0,"eta_s":0.0}'
echo "{\"event\":\"done\",\"elapsed_s\":1.0,\"output\":\"$out\",\"detail\":{\"output\":\"$out\",\"preset\":\"x\",\"frames\":60,\"samples\":0,\"duration_secs\":2.0,\"elapsed_secs\":1.0,\"width\":320,\"height\":240,\"encoders\":{\"video\":\"libx264\",\"audio\":null,\"warnings\":[]}}}"
"#;
    let cfg = helper::HelperConfig { cli: "razor/test-bin/razor-cli".into(), ..cfg0 };
    cfg.run(&format!("mkdir -p \"$HOME\"/razor/test-bin && cat > \"$HOME\"/razor/test-bin/razor-cli <<'EOF'\n{script}EOF\nchmod +x \"$HOME\"/razor/test-bin/razor-cli")).unwrap();
    let mut pr = preset::find(&preset::builtin(), "youtube_1080p").unwrap().clone();
    pr.audio = None;
    pr.video.as_mut().unwrap().size = OutputSize::Sequence;
    let out = dir.join("From Helper.mp4");
    let _ = std::fs::remove_file(&out);
    let mut spec = ExportSpec::new(pr, &out);
    spec.range = Some(TimeRange::new(Time::ZERO, Time::from_secs(2.0)));
    let mut stages = Vec::new();
    let mut uploaded = 0;
    let r = helper::export_on_helper(&cfg, &p, &spec, &CancelToken::new(), &mut |pr| {
        if pr.stage == Stage::Uploading {
            uploaded = uploaded.max(pr.total);
        }
        if stages.last() != Some(&pr.stage) {
            stages.push(pr.stage);
        }
    })
    .unwrap();
    eprintln!("stages {stages:?}, uploaded {uploaded} bytes, report {r:?}");
    assert!(r.helper);
    assert_eq!(r.frames, 60);
    assert!(out.exists());
    assert_eq!(verify::probe(&out).unwrap().video().unwrap().packets, 60);
    assert!(stages.contains(&Stage::Rendering) && stages.contains(&Stage::Downloading));
    // Second run: the media is cached on the helper, nothing to send.
    let mut uploaded2 = 0;
    helper::export_on_helper(&cfg, &p, &spec, &CancelToken::new(), &mut |pr| {
        if pr.stage == Stage::Uploading {
            uploaded2 = uploaded2.max(pr.total);
        }
    })
    .unwrap();
    assert_eq!(uploaded2, 0);
    let left = cfg.run("ls \"$HOME\"/razor/jobs | wc -l").unwrap();
    assert_eq!(left.trim(), "0", "job folders left behind");
}
