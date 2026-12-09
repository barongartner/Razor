//! Analysis on generated media files in `F:\Space\Razor\TestMedia\analysis` (made with ffmpeg
//! and Windows SAPI; see the report). Each test skips with a note when its file is missing.
//!
//! Helper tests (transcript, scenes, proxy, stabilize, flow, subject) also need the render
//! helper and only run with `RAZOR_HELPER_TESTS=1`.

use razor_analysis::jobs::{JobKind, JobQueue, JobState};
use razor_analysis::{audio, beats, color, formats, helper, loudness, probe, silence, sync};
use razor_core::{AnalysisKind, JobStatus, Project, Rate, Time, TimeRange};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn media(name: &str) -> Option<PathBuf> {
    let p = Path::new(r"F:\Space\Razor\TestMedia\analysis").join(name);
    if p.exists() {
        Some(p)
    } else {
        eprintln!("skipping: {} missing", p.display());
        None
    }
}

fn helper_tests() -> bool {
    std::env::var("RAZOR_HELPER_TESTS").map(|v| v == "1").unwrap_or(false)
}

fn cache(name: &str) -> PathBuf {
    let p = Path::new(r"F:\Space\Razor\Cache\analysis-tests").join(name);
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// Run the three streaming audio analyses on a file like the queue does.
fn audio_pass(path: &Path) -> (formats::Silences, formats::Loudness, formats::Beats) {
    let mut r = audio::AudioReader::open(path, None, None, 0).unwrap();
    let (rate, ch) = (r.rate(), r.channels());
    let mut lv = silence::LevelMeter::new(rate, ch);
    let mut ld = loudness::LoudnessMeter::new(rate, ch);
    let mut bt = beats::OnsetDetector::new(rate, ch);
    r.run(None, |c| {
        lv.push(c);
        ld.push(c);
        bt.push(c);
        audio::Flow::Continue
    })
    .unwrap();
    (lv.finish(None, silence::DEFAULT_MIN_DURATION), ld.finish(), bt.finish())
}

#[test]
fn sine_with_gaps_silences() {
    // 440 Hz at -6 dBFS: on for 2 s, off for 1 s, four times.
    let Some(p) = media("Sine Gaps.wav") else { return };
    let (s, l, _) = audio_pass(&p);
    assert_eq!(s.ranges.len(), 4, "{:?}", s.ranges);
    for (i, r) in s.ranges.iter().enumerate() {
        let want = 2.0 + 3.0 * i as f64;
        assert!((r.start - want).abs() <= 0.021 && (r.end - (want + 1.0)).abs() <= 0.021, "{r:?}");
    }
    assert!((s.duration - 12.0).abs() < 0.01);
    // Tone at amplitude 0.5 is -6.02 dBFS peak and -9.03 dB mean square (mono, -9.7 LUFS
    // steady); the 400 ms blocks straddling each gap pull the gated mean down a little more.
    assert!((l.sample_peak_db + 6.02).abs() < 0.05, "{}", l.sample_peak_db);
    assert!(l.integrated < -9.5 && l.integrated > -11.0, "{}", l.integrated);
    assert!(l.max_momentary > -10.0 && l.max_momentary < -9.2, "{}", l.max_momentary);
}

#[test]
fn loudness_matches_ffmpeg_ebur128() {
    // Cross-check against FFmpeg's own R128 meter on the same file.
    let Some(p) = media("Speech Clip.mp4") else { return };
    let (_, l, _) = audio_pass(&p);
    let out = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-nostats", "-i"])
        .arg(&p)
        .args(["-af", "ebur128=peak=true", "-f", "null", "-"])
        .output();
    let Ok(out) = out else {
        eprintln!("skipping: no ffmpeg on PATH");
        return;
    };
    let log = String::from_utf8_lossy(&out.stderr);
    let summary = &log[log.rfind("Summary:").expect("ebur128 summary")..];
    let grab = |key: &str| -> f64 {
        let i = summary.find(key).unwrap() + key.len();
        summary[i..].split_whitespace().next().unwrap().parse().unwrap()
    };
    let (i, lra, tp) = (grab("I:"), grab("LRA:"), grab("Peak:"));
    eprintln!("ours: I {:.2} LRA {:.2} TP {:.2}; ffmpeg: I {i} LRA {lra} TP {tp}", l.integrated, l.range, l.true_peak_db);
    assert!((l.integrated - i).abs() < 0.2, "integrated {} vs ffmpeg {i}", l.integrated);
    assert!((l.range - lra).abs() < 1.0, "LRA {} vs ffmpeg {lra}", l.range);
    assert!((l.true_peak_db - tp).abs() < 0.5, "true peak {} vs ffmpeg {tp}", l.true_peak_db);
}

#[test]
fn click_track_file_beats() {
    // 128 BPM, accented low click on every bar start, from t = 0.
    let Some(p) = media("Click 128.wav") else { return };
    let (_, _, b) = audio_pass(&p);
    assert!((b.bpm - 128.0).abs() < 0.3, "{}", b.bpm);
    let period = 60.0 / 128.0;
    for &t in &b.beats {
        let k = (t / period).round();
        assert!((t - k * period).abs() < 0.015, "beat {t} off the grid");
    }
    assert!(b.beats.len() >= 60, "{}", b.beats.len());
    for &d in &b.downbeats {
        let k = (d / period).round() as i64;
        assert_eq!(k % 4, 0, "downbeat {d} is beat {k}");
    }
}

#[test]
fn noise_copies_sync_at_1_234() {
    // B is A's pink noise from 1.234 s on, quieter, with extra white noise, both AAC.
    let (Some(a), Some(b)) = (media("Noise A.m4a"), media("Noise B.m4a")) else { return };
    let t = std::time::Instant::now();
    let r = sync::sync_files(&a, &b, None, None).unwrap();
    eprintln!("{r:?} in {:.2}s", t.elapsed().as_secs_f64());
    assert!((r.offset_secs - 1.234).abs() < 0.002, "{r:?}");
    assert!(r.confidence > 0.6, "{r:?}");
    let back = sync::sync_files(&b, &a, None, None).unwrap();
    assert!((back.offset_secs + 1.234).abs() < 0.002, "{back:?}");
}

#[test]
fn hevc_vertical_probe_and_color() {
    let Some(p) = media("iPhone HEVC Vertical.mov") else { return };
    let info = probe::probe(&p).unwrap();
    let v = info.video.as_ref().unwrap();
    assert_eq!((v.width, v.height, v.rotation, v.bit_depth), (1920, 1080, 90, 10));
    assert_eq!(info.display_size(), Some((1080, 1920)));
    assert_eq!(v.color_transfer, "arib-std-b67");
    assert!(razor_analysis::proxy::ProxySpec::needed(&info));
    let c = color::color_stats(&p, None).unwrap();
    assert_eq!(c.frames.len(), color::SAMPLE_FRAMES);
    assert!(c.mean[0] > 20.0 && c.mean[0] < 90.0 && c.std[0] > 5.0, "{c:?}");
}

#[test]
fn hard_cuts_color_differs_per_shot() {
    // Four 2 s shots: testsrc2, SMPTE bars, a dark red matte, testsrc.
    let Some(p) = media("Hard Cuts.mp4") else { return };
    let c = color::color_stats(&p, None).unwrap();
    // Frames 4 and 5 land in the red matte (4.5 s and 5.5 s): flat, so tiny std, a > 0.
    let red: Vec<_> = c.frames.iter().filter(|f| f.t > 4.0 && f.t < 6.0).collect();
    assert_eq!(red.len(), 2, "{:?}", c.frames.iter().map(|f| f.t).collect::<Vec<_>>());
    for f in red {
        assert!(f.std[0] < 1.0 && f.mean[1] > 20.0, "{f:?}");
    }
}

#[test]
fn queue_runs_local_jobs_and_syncs_project() {
    let Some(p) = media("Sine Gaps.wav") else { return };
    let dir = cache("queue-local");
    let item = probe::media_item(1, &p).unwrap();
    let mut project = Project::new("t");
    project.media.push(item.clone());
    {
        let q = JobQueue::open(&dir, None).unwrap();
        let ids = q.submit_import(&item);
        // Audio-only: silences, loudness, beats, transcript (waits for a helper that isn't
        // configured here).
        assert_eq!(ids.len(), 4);
        let t0 = std::time::Instant::now();
        while q.jobs().iter().filter(|j| j.kind != JobKind::transcript()).any(|j| !j.state.is_finished()) {
            assert!(t0.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(q.sync_project(&mut project));
        let m = &project.media[0];
        for k in [AnalysisKind::Silences, AnalysisKind::Loudness, AnalysisKind::Beats] {
            let path = m.analysis_done(k).unwrap_or_else(|| panic!("{k:?} not done: {:?}", m.analysis.get(&k)));
            assert!(Path::new(path).exists());
        }
        assert_eq!(m.analysis[&AnalysisKind::Transcript].status, JobStatus::Pending);
        let s: formats::Silences = formats::load(m.analysis_done(AnalysisKind::Silences).unwrap()).unwrap();
        assert_eq!(s.ranges.len(), 4);
        // Same work again: already done, same job ids come back, nothing re-runs.
        let again = q.submit(&item, JobKind::Silences);
        assert_eq!(again, ids[0]);
        assert!(!q.sync_project(&mut project), "second sync changes nothing");
        // Undo-proof: an older snapshot without the entries gets them back.
        let mut older = project.clone();
        older.media[0].analysis.clear();
        assert!(q.sync_project(&mut older));
        assert_eq!(older.media[0].analysis, project.media[0].analysis);
        q.cancel(ids[3]);
        assert_eq!(q.job(ids[3]).unwrap().state, JobState::Cancelled);
    }
    // Reopen: state survived, finished jobs still apply.
    let q = JobQueue::open(&dir, None).unwrap();
    assert_eq!(q.jobs().iter().filter(|j| j.state == JobState::Done).count(), 3);
    let mut fresh = Project::new("t2");
    fresh.media.push(item);
    assert!(q.sync_project(&mut fresh));
    assert!(fresh.media[0].analysis_done(AnalysisKind::Beats).is_some());
}

// ---------------------------------------------------------------------------------------------
// Through the helper

fn run_on_helper(cache_name: &str, file: &str, kind: JobKind, minutes: u64) -> Option<(razor_analysis::Job, razor_core::MediaItem)> {
    if !helper_tests() {
        eprintln!("skipping helper test (set RAZOR_HELPER_TESTS=1)");
        return None;
    }
    let p = media(file)?;
    let dir = cache(cache_name);
    let item = probe::media_item(1, &p).unwrap();
    let q = JobQueue::open(&dir, Some(helper::HelperConfig::detect())).unwrap();
    let id = q.rerun(&item, kind);
    let j = q.wait(id, Duration::from_secs(60 * minutes)).unwrap();
    eprintln!("{:?} {} {:?} work {:.1}s -> {:?} {:?}", j.kind, j.state == JobState::Done, j.state, j.elapsed, j.output, j.error);
    assert_eq!(j.state, JobState::Done, "{:?}", j.error);
    Some((j, item))
}

#[test]
fn helper_transcript_of_generated_speech() {
    let Some((j, _)) = run_on_helper("transcript", "Speech Clip.mp4", JobKind::transcript(), 10) else { return };
    let t: formats::Transcript = formats::load(j.output.as_ref().unwrap()).unwrap();
    let text = t.text().to_lowercase();
    for w in ["mustangs", "power play", "goalie", "championships", "hot chocolate", "arena"] {
        assert!(text.contains(w), "missing {w:?} in {text}");
    }
    let words = t.to_core_words();
    assert!(words.len() > 110, "{}", words.len());
    // Speech starts 3 s in (adelay) and the clip ends with about 3 s of silence.
    assert!(words[0].start > Time::from_secs(2.5) && words[0].start < Time::from_secs(3.6), "{:?}", words[0]);
    assert!(words.last().unwrap().end < Time::from_secs(58.0));
    assert!(words.windows(2).all(|w| w[0].start <= w[1].start));
    let mut ix = razor_analysis::TranscriptIndex::new();
    ix.add(razor_core::MediaId(1), &t);
    let hits = ix.search("hot chocolate", 5);
    assert_eq!(hits.len(), 1);
    assert!(hits[0].range.start > Time::from_secs(40.0), "{:?}", hits[0]);
}

#[test]
fn helper_scenes_on_hard_cuts() {
    let Some((j, _)) = run_on_helper("scenes", "Hard Cuts.mp4", JobKind::Scenes, 5) else { return };
    let s: formats::Scenes = formats::load(j.output.as_ref().unwrap()).unwrap();
    let cuts: Vec<f64> = s.cuts.iter().map(|c| c.t).collect();
    assert_eq!(cuts.len(), 3, "{:?}", s.cuts);
    for (c, want) in cuts.iter().zip([2.0, 4.0, 6.0]) {
        assert!((c - want).abs() < 0.02, "{cuts:?}");
    }
    assert_eq!(s.frames, 240);
}

#[test]
fn helper_proxy_of_vertical_hevc() {
    let Some((j, _)) = run_on_helper("proxy", "iPhone HEVC Vertical.mov", JobKind::Proxy, 10) else { return };
    let out = j.output.unwrap();
    let info = probe::probe(&out).unwrap();
    let v = info.video.unwrap();
    // Upright, 540 on the long side, rotation baked in, H.264 8-bit, same length.
    assert_eq!((v.width, v.height, v.rotation, v.codec.as_str(), v.bit_depth), (304, 540, 0, "h264", 8), "{v:?}");
    assert!((info.duration.secs() - 6.0).abs() < 0.1);
    assert_eq!(info.audio.len(), 1);
}

#[test]
fn helper_flow_render() {
    let range = TimeRange::new(Time::from_secs(1.0), Time::from_secs(2.0));
    let Some((j, _)) = run_on_helper("flow", "Hard Cuts.mp4", JobKind::OpticalFlow { range, fps: Rate::new(120, 1) }, 15) else { return };
    let info = probe::probe(j.output.unwrap()).unwrap();
    let v = info.video.unwrap();
    assert_eq!(v.rate, Rate::new(120, 1));
    assert!((info.duration.secs() - 1.0).abs() < 0.05, "{:?}", info.duration);
}

#[test]
fn helper_job_survives_restart_and_cancel() {
    if !helper_tests() {
        return;
    }
    let Some(p) = media("Speech Clip.mp4") else { return };
    let dir = cache("restart");
    let item = probe::media_item(1, &p).unwrap();
    let id;
    {
        let q = JobQueue::open(&dir, Some(helper::HelperConfig::detect())).unwrap();
        id = q.rerun(&item, JobKind::Transcript { model: "base.en".into() });
        // Quit Razor as soon as the job is launched on the helper.
        let t0 = std::time::Instant::now();
        while !q.job(id).unwrap().remote_started {
            assert!(t0.elapsed() < Duration::from_secs(120), "never launched: {:?}", q.job(id));
            std::thread::sleep(Duration::from_millis(100));
        }
        q.shutdown();
        assert!(q.job(id).unwrap().state.is_active());
    }
    // Start again: it re-attaches to the job still running on the helper and collects it.
    let q = JobQueue::open(&dir, Some(helper::HelperConfig::detect())).unwrap();
    let j = q.wait(id, Duration::from_secs(600)).unwrap();
    assert_eq!(j.state, JobState::Done, "{:?}", j.error);
    let t: formats::Transcript = formats::load(j.output.unwrap()).unwrap();
    assert!(t.text().to_lowercase().contains("goalie"));
    // Cancel a running helper job: it dies on the helper and reports Cancelled.
    let id2 = q.rerun(&item, JobKind::Transcript { model: "small.en".into() });
    let t0 = std::time::Instant::now();
    while q.job(id2).unwrap().state != JobState::Running {
        assert!(t0.elapsed() < Duration::from_secs(300), "{:?}", q.job(id2));
        std::thread::sleep(Duration::from_millis(100));
    }
    q.cancel(id2);
    let j2 = q.wait(id2, Duration::from_secs(60)).unwrap();
    assert_eq!(j2.state, JobState::Cancelled);
    let h = razor_analysis::helper::Helper::new(helper::HelperConfig::detect());
    std::thread::sleep(Duration::from_secs(2));
    let left = h.run(&format!("ls -d {} 2>/dev/null; pgrep -f '[r]azor/analysis/bin/transcribe.py' || true", razor_analysis::remote::job_dir(&q.job(id2).unwrap().tag()))).unwrap();
    assert!(left.trim().is_empty(), "left on the helper: {left}");
}

#[test]
fn helper_run_script_retries_signal_and_times_out() {
    // run.sh itself on the helper: a step that dies by SIGILL once is retried and succeeds;
    // a step that hangs is stopped by its time limit and the job reports exit 124.
    if !helper_tests() {
        return;
    }
    use razor_analysis::remote::{self, LogLine, RemoteJob};
    let h = razor_analysis::helper::Helper::new(helper::HelperConfig::detect());
    let run = |tag: &str, body: &str| -> (Option<i32>, Vec<String>) {
        let job = RemoteJob { body: body.into(), mem_mb: 50, outputs: vec![], stages: 1 };
        let script = remote::run_script(0, "test", &h.cfg.lock, &job);
        h.run_with_input(&remote::start_command(tag), script.as_bytes()).unwrap();
        let (mut exit, mut lines) = (None, Vec::new());
        let stop = std::sync::atomic::AtomicBool::new(false);
        h.stream(&remote::attach_command(tag), &stop, |l| {
            if let LogLine::Exit(c) = remote::parse_log_line(l) {
                exit = Some(c);
            }
            lines.push(l.to_string());
        })
        .unwrap();
        h.run(&remote::cleanup_command(tag)).unwrap();
        (exit, lines)
    };
    let (exit, lines) = run("test-sigill", "razor_run 30 bash -c 'if [ ! -f once ]; then touch once; kill -ILL $$; fi; echo fine'\n");
    assert_eq!(exit, Some(0), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("died by signal 4")), "{lines:?}");
    assert!(lines.iter().any(|l| l == "fine"), "{lines:?}");
    let (exit, lines) = run("test-timeout", "razor_run 2 sleep 30\necho never\n");
    assert_eq!(exit, Some(124), "{lines:?}");
    assert!(!lines.iter().any(|l| l == "never"), "{lines:?}");
}

#[test]
fn helper_stabilize_known_shake() {
    // A 960x540 window moved over a still photo: x = 160 + 40 sin(2 pi 1.3 t),
    // y = 90 + 25 sin(2 pi 0.7 t + 1), whole pixels.
    let Some((j, _)) = run_on_helper("stabilize", "Shaky.mp4", JobKind::Stabilize, 10) else { return };
    let got: Vec<formats::StabFrame> = formats::load(j.output.as_ref().unwrap()).unwrap();
    assert_eq!(got.len(), 180);
    let win = |t: f64| ((160.0 + 40.0 * (2.0 * std::f64::consts::PI * 1.3 * t).sin()).floor(), (90.0 + 25.0 * (2.0 * std::f64::consts::PI * 0.7 * t + 1.0).sin()).floor());
    let mut ideal = vec![razor_analysis::stabilize::Motion::default(); 180];
    for i in 1..180 {
        let (a, b) = (win((i - 1) as f64 / 30.0), win(i as f64 / 30.0));
        ideal[i].x = b.0 - a.0;
        ideal[i].y = b.1 - a.1;
    }
    let want = razor_analysis::stabilize::corrections(&ideal, &[], 30.0, 960, 540, 960, 540, 0.33, 1.3);
    let mut worst: f64 = 0.0;
    for i in 15..165 {
        worst = worst.max((got[i].dx - want[i].dx).abs()).max((got[i].dy - want[i].dy).abs());
        assert!((got[i].t - i as f64 / 30.0).abs() < 0.002, "frame {i} at {}", got[i].t);
    }
    eprintln!("worst correction error vs ground truth: {worst:.2} px");
    assert!(worst < 2.0, "{worst}");
    // What the viewer sees: the camera path after correction moves smoothly on every frame,
    // edges included (the shake moves it up to 11 px a frame).
    let p0 = win(0.0);
    let seen: Vec<(f64, f64)> = (0..180).map(|i| {
        let w = win(i as f64 / 30.0);
        (w.0 - p0.0 - got[i].dx, w.1 - p0.1 - got[i].dy)
    }).collect();
    let jerk = seen.windows(2).map(|w| (w[1].0 - w[0].0).abs().max((w[1].1 - w[0].1).abs())).fold(0.0, f64::max);
    eprintln!("largest frame-to-frame move after correction: {jerk:.2} px");
    assert!(jerk < 2.5, "{jerk}");
    assert!(got[90].zoom > 1.0 && got[90].zoom < 1.3);
}

#[test]
fn helper_subject_follows_box() {
    // An orange 200x260 box sliding right at 160 px/s across a dimmed photo, 1280x720.
    let Some((j, _)) = run_on_helper("subject", "Moving Subject.mp4", JobKind::Subject, 10) else { return };
    let t: formats::SubjectTrack = formats::load(j.output.as_ref().unwrap()).unwrap();
    assert_eq!(t.rate, 5.0);
    for s in [2.0, 3.0, 4.0, 5.0] {
        let b = t.at(s).unwrap();
        let truth = (200.0 + 160.0 * s) / 1280.0;
        assert!((b.center()[0] - truth).abs() < 0.12, "t {s}: {} vs {truth}", b.center()[0]);
    }
}
