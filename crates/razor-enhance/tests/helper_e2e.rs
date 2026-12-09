//! End-to-end on the real render helper: ffmpeg extraction here, models there, results through
//! the cache and the engine substitution path, measured against the known clean signals.
//!
//! Needs the helper (10.0.0.9) and ffmpeg, so these are `#[ignore]`d. Run one at a time:
//!
//! ```text
//! cargo test -p razor-enhance --test helper_e2e -- --ignored --nocapture --test-threads 1
//! ```
//!
//! Test audio lives in `F:\Space\Razor\Test\Enhance` (speech is Windows SAPI TTS, made on demand).

use razor_core::*;
use razor_enhance::cache::*;
use razor_enhance::jobs::*;
use razor_enhance::metrics::{best_lag, si_sdr, snr};
use razor_enhance::substitute::Substitute;
use razor_enhance::testsig::{self, AmbienceStyle, MusicStyle, Rng, SfxStyle};
use razor_enhance::{Audio, extract, plan};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const SR: u32 = 48_000;

fn root() -> PathBuf {
    PathBuf::from(r"F:\Space\Razor\Test\Enhance")
}

const LINES: [(&str, &str); 4] = [
    ("Microsoft David Desktop", "Alright, so here is the plan for today. We drive up to the lake first thing in the morning, grab coffee on the way, and set up the cameras before the light gets too harsh. If the wind picks up we move everything behind the boat house and shoot the interview there instead."),
    ("Microsoft Zira Desktop", "The second period was a lot better. We kept the puck deep, we won most of the battles along the boards, and the power play finally clicked. Next week we play the top team in the league, so every practice between now and then matters."),
    ("Microsoft David Desktop", "Tap the plus button to add a stop, drag it to reorder the trip, and the route updates right away. When you are happy with it, hit share and everyone in the group gets the same plan on their phone."),
    ("Microsoft Zira Desktop", "Honestly the hardest part was the audio. The room had a fridge humming in the corner, a fan on the ceiling, and traffic outside the window, so every take needed cleanup before it sounded like a real studio recording."),
];

/// SAPI speech files 1..4, made with PowerShell if missing.
fn speech_files() -> Vec<PathBuf> {
    std::fs::create_dir_all(root()).unwrap();
    LINES
        .iter()
        .enumerate()
        .map(|(i, (voice, text))| {
            let p = root().join(format!("Speech {}.wav", i + 1));
            if !p.is_file() {
                let ps = format!(
                    "Add-Type -AssemblyName System.Speech; $s=New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.SelectVoice('{voice}'); $s.SetOutputToWaveFile('{}'); $s.Speak('{text}'); $s.Dispose()",
                    p.display()
                );
                let ok = Command::new("powershell.exe").args(["-NoProfile", "-Command", &ps]).status().unwrap().success();
                assert!(ok, "SAPI failed");
            }
            p
        })
        .collect()
}

fn ffmpeg() -> PathBuf {
    extract::default_ffmpeg()
}

/// Clean speech: the four lines back to back with 0.4 s gaps, 48 kHz mono, -23 dBFS RMS.
fn clean_speech() -> Vec<f32> {
    let work = root().join("Work");
    let mut out = Vec::new();
    for (i, f) in speech_files().iter().enumerate() {
        let frames = probe_frames(f);
        let a = extract::extract(&ffmpeg(), f, 0, 0, frames, 1, &work.join(format!("speech{i}.wav"))).unwrap();
        out.extend_from_slice(&a.samples);
        out.extend(std::iter::repeat_n(0.0, (0.4 * SR as f64) as usize));
    }
    testsig::normalize(&mut out, -23.0);
    out
}

fn probe_frames(f: &Path) -> i64 {
    let o = Command::new(ffmpeg().with_file_name("ffprobe.exe"))
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
        .arg(f)
        .output()
        .unwrap();
    let d: f64 = String::from_utf8_lossy(&o.stdout).trim().parse().unwrap();
    (d * SR as f64).ceil() as i64
}

/// A media item for a file we made, with its real duration and audio stream.
fn add_media(p: &mut Project, path: &Path, stream: u32, channels: u16, frames: i64) -> MediaId {
    let id: MediaId = p.alloc();
    p.media.push(MediaItem {
        id,
        path: path.to_string_lossy().into_owned(),
        name: path.file_stem().unwrap().to_string_lossy().into_owned(),
        bin: None,
        info: MediaInfo {
            kind: if stream == 0 { MediaKind::Audio } else { MediaKind::Video },
            duration: Time::from_samples(frames, SR),
            video: None,
            audio: vec![AudioInfo { stream_index: stream, sample_rate: SR, channels, codec: "x".into() }],
            container: "x".into(),
            creation_time: None,
            timecode: None,
            file_size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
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

/// Whole media on A1 with one AI effect, params set.
fn add_item(p: &mut Project, media: MediaId, stream: u32, start: f64, effect: &str, params: &[(&str, Value)]) -> ItemId {
    let seq = p.active_sequence.unwrap();
    let a1 = p.sequence(seq).unwrap().audio_tracks[0].id;
    let dur = p.media(media).unwrap().info.duration;
    let id: ItemId = p.alloc();
    let mut effects = p.intrinsic_effects(false, true);
    let mut e = p.new_effect(effect).unwrap();
    for (k, v) in params {
        e.params.insert(k.to_string(), Param::new(v.clone()));
    }
    effects.push(e);
    let t = p.sequence_mut(seq).unwrap().track_mut(a1).unwrap();
    t.items.push(Item {
        id,
        name: "x".into(),
        start: Time::from_secs(start),
        duration: dur,
        kind: ItemKind::Media { media, source_in: Time::ZERO, speed: Speed::default(), stream: Stream::Audio { index: stream } },
        effects,
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: vec![],
    });
    t.sort();
    id
}

/// What the engine would play for the whole item: source decoded, then `Substitute::apply` per
/// 4800-frame block, exactly the contract razor-audio follows.
fn play(p: &Project, cache: &Path, media: MediaId, stream: u32, item: ItemId, orig: &Audio) -> (Vec<f32>, usize) {
    let seq = p.active().unwrap();
    let effects = seq.item(item).unwrap().effects.clone();
    let mut sub = Substitute::new(cache);
    let ch = orig.channels as usize;
    let mut out = orig.samples.clone();
    let mut pending = 0;
    let block = 4800;
    let mut f = 0usize;
    while f < orig.frames() {
        let n = block.min(orig.frames() - f);
        let local = Time::from_samples(f as i64, SR);
        let st = sub.apply(p, media, stream, &effects, local, f as i64, orig.channels, &mut out[f * ch..(f + n) * ch]);
        if st != razor_enhance::Status::Applied {
            pending += 1;
        }
        f += n;
    }
    (Audio::new(SR, orig.channels, out).mono(), pending)
}

fn run_all(jobs: &Jobs, specs: Vec<JobSpec>) -> Vec<JobOutput> {
    let ids: Vec<JobId> = specs.into_iter().map(|s| jobs.submit(s)).collect();
    let mut outs = Vec::new();
    for id in ids {
        let mut last = String::new();
        let r = loop {
            if let Some(r) = jobs.wait(id, Duration::from_secs(5)) {
                break r;
            }
            let pr = jobs.progress(id).unwrap();
            let line = format!("  job {id}: {:>5.1}% {}", pr.fraction * 100.0, pr.stage);
            if line != last {
                eprintln!("{line}");
                last = line;
            }
        };
        outs.push(r.unwrap_or_else(|e| panic!("job {id} failed: {e}")));
    }
    outs
}

fn config(name: &str) -> EnhanceConfig {
    EnhanceConfig { work_dir: root().join("Work").join(name), ..Default::default() }
}

fn fresh_cache(name: &str) -> PathBuf {
    let c = root().join("Cache").join(name);
    let _ = std::fs::remove_dir_all(&c);
    c
}

#[test]
#[ignore]
fn enhance_speech_end_to_end() {
    let work = root().join("Work");
    std::fs::create_dir_all(&work).unwrap();
    let clean = clean_speech();
    let n = clean.len();
    eprintln!("clean speech: {:.1} s", n as f64 / SR as f64);
    let mut rng = Rng::new(7);
    let noise = testsig::room_noise(n, SR, &mut rng);
    let mut p = Project::new("enhance");
    let cache = fresh_cache("enhance");
    let mut cases = Vec::new();
    for snr_db in [0.0f32, 5.0, 10.0] {
        let mix = testsig::add(&clean, &testsig::at_snr(&clean, &noise, snr_db));
        let wav = work.join(format!("noisy {snr_db} dB.wav"));
        Audio::from_mono(SR, mix.clone()).write(&wav).unwrap();
        // The 5 dB case goes in an MP4 (video stream 0, AAC audio stream 1), like real footage.
        let (src, stream) = if snr_db == 5.0 {
            let mp4 = work.join("noisy 5 dB.mp4");
            let ok = Command::new(ffmpeg())
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=black:s=64x64:r=30"])
                .arg("-i")
                .arg(&wav)
                .args(["-map", "0:v", "-map", "1:a", "-t", &format!("{:.3}", n as f64 / SR as f64), "-c:v", "libx264", "-preset", "ultrafast", "-ac", "1", "-c:a", "aac", "-b:a", "256k"])
                .arg(&mp4)
                .status()
                .unwrap()
                .success();
            assert!(ok);
            (mp4, 1)
        } else {
            (wav, 0)
        };
        let m = add_media(&mut p, &src, stream, 1, n as i64);
        let item = add_item(&mut p, m, stream, cases.len() as f64 * 100.0, razor_enhance::cache::ENHANCE_SPEECH, &[("strength", Value::Float(100.0))]);
        cases.push((snr_db, m, stream, item, src, mix));
    }
    let needs = plan(&p, &cache);
    assert_eq!(needs.len(), 3);
    let jobs = Jobs::new(config("enhance"));
    let outs = run_all(&jobs, JobSpec::render_missing(&p, &cache));
    assert!(plan(&p, &cache).iter().all(|n| n.missing.is_empty()));
    eprintln!("\nEnhance Speech (DeepFilterNet 3), {:.1} s of speech per case", n as f64 / SR as f64);
    eprintln!("{:>8} {:>10} {:>10} {:>9} {:>9} {:>8} {:>6} {:>6}", "input", "SI-SDR in", "SI-SDR out", "SNR in", "SNR out", "RTF", "lag", "wall");
    for ((snr_db, m, stream, item, src, mix), out) in cases.iter().zip(&outs) {
        let JobOutput::Rendered { stats, .. } = out else { panic!() };
        // The engine's "decoded original": the same source cut the same way.
        let orig = extract::extract(&ffmpeg(), src, *stream, 0, n as i64, 1, &work.join("orig.wav")).unwrap();
        let (played, pending) = play(&p, &cache, *m, *stream, *item, &orig);
        assert_eq!(pending, 0);
        let lag_orig = best_lag(&clean, &orig.samples, 200, 96_000);
        let lag = best_lag(&clean, &played, 200, 96_000);
        eprintln!(
            "{:>6} dB {:>10.2} {:>10.2} {:>9.2} {:>9.2} {:>8.3} {:>6} {:>5.0}s",
            snr_db,
            si_sdr(&clean, &orig.samples),
            si_sdr(&clean, &played),
            snr(&clean, &orig.samples),
            snr(&clean, &played),
            stats.rtf(),
            lag,
            stats.wall_seconds
        );
        assert_eq!(lag_orig, 0, "extraction misaligned");
        assert_eq!(lag, 0, "cache misaligned");
        assert!(si_sdr(&clean, &played) > si_sdr(&clean, mix) + 4.0);
        // Seam check: the output around the 30 s block boundary has no click (no jump bigger
        // than the largest jump elsewhere in the clean speech).
        let b = BLOCK_FRAMES as usize;
        let jump = (played[b] - played[b - 1]).abs();
        let max_clean_jump = clean.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(jump <= max_clean_jump, "seam jump {jump} > {max_clean_jump}");
    }
    // Strength 50 sits between the original and the cleaned audio.
    let (_, m, stream, item, src, _) = &cases[1];
    let orig = extract::extract(&ffmpeg(), src, *stream, 0, n as i64, 1, &work.join("orig.wav")).unwrap();
    let mut p50 = p.clone();
    let seq = p50.active_sequence.unwrap();
    let eid = p50.sequence(seq).unwrap().item(*item).unwrap().effect(razor_enhance::cache::ENHANCE_SPEECH).unwrap().id;
    p50.set_param(seq, *item, eid, "strength", Value::Float(50.0), None).unwrap();
    let (half, _) = play(&p50, &cache, *m, *stream, *item, &orig);
    eprintln!("strength 50%: SI-SDR {:.2} dB", si_sdr(&clean, &half));
}

#[test]
#[ignore]
fn isolate_voice_end_to_end() {
    let work = root().join("Work");
    std::fs::create_dir_all(&work).unwrap();
    let clean = clean_speech();
    let n = clean.len();
    let mut rng = Rng::new(11);
    let music = testsig::at_snr(&clean, &testsig::music(n, SR, MusicStyle::Band, &mut rng), 0.0);
    let noise = testsig::at_snr(&clean, &testsig::room_noise(n, SR, &mut rng), 10.0);
    let background: Vec<f32> = testsig::add(&music, &noise);
    let mix = testsig::add(&clean, &background);
    let src = work.join("speech music noise.wav");
    Audio::from_mono(SR, mix.clone()).write(&src).unwrap();
    let cache = fresh_cache("isolate");
    let mut p = Project::new("isolate");
    let m = add_media(&mut p, &src, 0, 1, n as i64);
    let mut items = Vec::new();
    for (k, q) in ["fast", "best"].iter().enumerate() {
        let it = add_item(
            &mut p,
            m,
            0,
            k as f64 * 100.0,
            razor_enhance::cache::ISOLATE_VOICE,
            &[("quality", Value::Choice(q.to_string())), ("voice", Value::Float(0.0)), ("background", Value::Float(-96.0))],
        );
        items.push((q.to_string(), it));
    }
    let jobs = Jobs::new(config("isolate"));
    let outs = run_all(&jobs, JobSpec::render_missing(&p, &cache));
    let orig = Audio::from_mono(SR, mix.clone());
    eprintln!("\nIsolate Voice: speech + music (0 dB) + room noise (10 dB), {:.1} s", n as f64 / SR as f64);
    eprintln!("mixture SI-SDR: speech {:.2}, music {:.2}, background {:.2}", si_sdr(&clean, &mix), si_sdr(&music, &mix), si_sdr(&background, &mix));
    for ((q, item), out) in items.iter().zip(&outs) {
        let JobOutput::Rendered { key, stats, .. } = out else { panic!() };
        let mut r = CacheReader::new(&cache);
        let mut stem = |s: Stem| {
            let mut v = vec![0.0f32; n];
            assert!(r.read(key, Some(s), 0, &mut v));
            v
        };
        let (d, mu, o) = (stem(Stem::Dialogue), stem(Stem::Music), stem(Stem::Other));
        let sum: Vec<f32> = (0..n).map(|i| d[i] + mu[i] + o[i]).collect();
        let bg: Vec<f32> = (0..n).map(|i| mu[i] + o[i]).collect();
        let (played, pending) = play(&p, &cache, m, 0, *item, &orig);
        assert_eq!(pending, 0);
        eprintln!(
            "{q:>5}: dialogue {:>6.2} dB (SNR {:>6.2}) | music {:>6.2} | background {:>6.2} | other vs noise {:>6.2} | stems sum {:>6.1} dB | RTF {:.3} | peak {:.0} MB | lag {} | wall {:.0}s",
            si_sdr(&clean, &d),
            snr(&clean, &d),
            si_sdr(&music, &mu),
            si_sdr(&background, &bg),
            si_sdr(&noise, &o),
            snr(&mix, &sum),
            stats.rtf(),
            stats.peak_rss_mb,
            best_lag(&clean, &d, 200, 96_000),
            stats.wall_seconds
        );
        assert!(snr(&mix, &sum) > 60.0, "stems must sum to the mix");
        assert!(si_sdr(&clean, &played) > si_sdr(&clean, &mix) + 6.0);
        assert_eq!(best_lag(&clean, &d, 200, 96_000), 0);
    }
}

#[test]
#[ignore]
fn tagging_accuracy() {
    let work = root().join("Work").join("tags");
    std::fs::create_dir_all(&work).unwrap();
    let cache = fresh_cache("tags");
    let mut clips: Vec<(String, Option<AudioRole>, PathBuf, u32)> = Vec::new();
    // Dialogue: each SAPI line alone, and two over light noise or a quiet music bed.
    let clean = clean_speech();
    let mut rng = Rng::new(5);
    for (i, f) in speech_files().iter().enumerate() {
        clips.push((format!("dialogue sapi {}", i + 1), Some(AudioRole::dialogue()), f.clone(), 0));
    }
    let seg = &clean[..20 * SR as usize];
    let noisy = testsig::add(seg, &testsig::at_snr(seg, &testsig::room_noise(seg.len(), SR, &mut rng), 15.0));
    let bed = testsig::add(seg, &testsig::at_snr(seg, &testsig::music(seg.len(), SR, MusicStyle::Pad, &mut rng), 12.0));
    for (name, x) in [("dialogue + noise 15 dB", noisy), ("dialogue + music bed 12 dB", bed)] {
        let p = work.join(format!("{name}.wav"));
        Audio::from_mono(SR, x).write(&p).unwrap();
        clips.push((name.into(), Some(AudioRole::dialogue()), p, 0));
    }
    let n = 10 * SR as usize;
    let mut make = |name: String, role: AudioRole, mut x: Vec<f32>| {
        testsig::normalize(&mut x, -23.0);
        let p = work.join(format!("{name}.wav"));
        Audio::from_mono(SR, x).write(&p).unwrap();
        clips.push((name, Some(role), p, 0));
    };
    let mut rng = Rng::new(42);
    for s in [MusicStyle::Band, MusicStyle::Pad, MusicStyle::Arp, MusicStyle::Drums] {
        make(format!("music {s:?}"), AudioRole::music(), testsig::music(n, SR, s, &mut rng));
    }
    for s in [SfxStyle::Impacts, SfxStyle::Beeps, SfxStyle::Whooshes, SfxStyle::Clanks, SfxStyle::Shots] {
        make(format!("sfx {s:?}"), AudioRole::effects(), testsig::sfx(n, SR, s, &mut rng));
    }
    for s in [AmbienceStyle::Pink, AmbienceStyle::Rumble, AmbienceStyle::Rain, AmbienceStyle::Wind, AmbienceStyle::Room] {
        make(format!("ambience {s:?}"), AudioRole::ambience(), testsig::ambience(n, SR, s, &mut rng));
    }
    // Real files, if they're on this PC (no ground truth for the ads; printed, not scored).
    let real: [(&str, Option<AudioRole>); 5] = [
        (r"C:\Users\Baron\Videos\NEW\Heritage Deli Ad Landscape No Music.mp4", None),
        (r"C:\Users\Baron\Videos\NEW\Heritage Deli Ad Landscape Chill 1.mp4", None),
        (r"C:\Users\Baron\Videos\NEW\DFM-001 Seed Oils FINAL.mp4", None),
        (r"F:\Music\01 Kids.mp3", Some(AudioRole::music())),
        (r"F:\Music\02 Harmony Hall.mp3", Some(AudioRole::music())),
    ];
    for (f, role) in real {
        let p = PathBuf::from(f);
        if p.is_file() {
            let stream = if f.ends_with(".mp3") { 0 } else { 1 };
            clips.push((format!("real {}", p.file_stem().unwrap().to_string_lossy()), role, p, stream));
        }
    }
    let mut proj = Project::new("tags");
    let mut ids = Vec::new();
    for (_, _, path, stream) in &clips {
        let frames = probe_frames(path).min(120 * SR as i64);
        ids.push(add_media(&mut proj, path, *stream, 1, frames));
    }
    let jobs = Jobs::new(config("tags"));
    for backend in [TagBackend::Helper, TagBackend::Heuristic] {
        // The whole set in one job: one helper lock, one model load.
        let streams: Vec<(MediaId, u32)> = clips.iter().zip(&ids).map(|((_, _, _, s), m)| (*m, *s)).collect();
        let outs = run_all(&jobs, vec![JobSpec::tag_many(&proj, &streams, backend, &cache).unwrap()]);
        let JobOutput::TaggedMany { results, stats } = &outs[0] else { panic!() };
        assert_eq!(results.len(), clips.len());
        let (mut right, mut scored, mut win_right, mut win_total) = (0, 0, 0, 0);
        // CNN14 on its own (no heuristic fallback), for comparison.
        let (mut right_model, mut win_right_model, mut win_total_model) = (0, 0, 0);
        let (secs, audio) = (stats.helper_seconds, stats.audio_seconds);
        eprintln!("\nTagging with {backend:?}");
        for ((name, truth, _, _), res) in clips.iter().zip(results) {
            let (tags, role) = (&res.tags, &res.role);
            let model = tags.model_only();
            let model_role = model.dominant();
            let sh = tags.shares();
            let top = tags.windows.get(tags.windows.len() / 2).map(|w| w.top.iter().take(3).map(|(l, p)| format!("{l} {p:.2}")).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            eprintln!(
                "{:<40} -> {:<8} (model alone {:<8}) (d {:.2} m {:.2} s {:.2} a {:.2}) {}{}",
                name,
                role.as_ref().map(|r| r.label()).unwrap_or_else(|| "none".into()),
                model_role.as_ref().map(|r| r.label()).unwrap_or_else(|| "none".into()),
                sh.dialogue,
                sh.music,
                sh.sfx,
                sh.ambience,
                top,
                match truth {
                    Some(t) if role.as_ref() == Some(t) => "  ok",
                    Some(_) => "  WRONG",
                    None => "",
                }
            );
            if let Some(t) = truth {
                scored += 1;
                right += (role.as_ref() == Some(t)) as i32;
                right_model += (model_role.as_ref() == Some(t)) as i32;
                if !name.starts_with("dialogue +") {
                    // Every window that isn't silence counts; "no role" counts as wrong.
                    for (w, m) in tags.windows.iter().zip(&model.windows).filter(|(w, _)| w.level_db >= razor_enhance::tags::SILENT_DB) {
                        win_total += 1;
                        win_right += (w.role().as_ref() == Some(t)) as i32;
                        win_total_model += 1;
                        win_right_model += (m.role().as_ref() == Some(t)) as i32;
                    }
                }
            }
        }
        eprintln!(
            "{backend:?}: clips {right}/{scored} ({:.0}%), non-silent windows {win_right}/{win_total} ({:.0}%), {:.2} s per minute of audio",
            100.0 * right as f64 / scored as f64,
            100.0 * win_right as f64 / win_total.max(1) as f64,
            60.0 * secs / audio.max(1e-9)
        );
        if backend == TagBackend::Helper {
            eprintln!(
                "CNN14 alone: clips {right_model}/{scored} ({:.0}%), windows {win_right_model}/{win_total_model} ({:.0}%)",
                100.0 * right_model as f64 / scored as f64,
                100.0 * win_right_model as f64 / win_total_model.max(1) as f64
            );
        }
        if backend == TagBackend::Helper {
            assert!(right as f64 >= 0.85 * scored as f64);
        }
    }
}

#[test]
#[ignore]
fn cancel_stops_the_helper() {
    let work = root().join("Work");
    std::fs::create_dir_all(&work).unwrap();
    let mut rng = Rng::new(3);
    let n = 240 * SR as usize;
    let x = testsig::add(&testsig::music(n, SR, MusicStyle::Band, &mut rng), &testsig::room_noise(n, SR, &mut rng));
    let src = work.join("long.wav");
    Audio::from_mono(SR, x).write(&src).unwrap();
    let cache = fresh_cache("cancel");
    let mut p = Project::new("cancel");
    let m = add_media(&mut p, &src, 0, 1, n as i64);
    add_item(&mut p, m, 0, 0.0, razor_enhance::cache::ISOLATE_VOICE, &[("quality", Value::Choice("best".into()))]);
    let jobs = Jobs::new(config("cancel"));
    let id = jobs.submit(JobSpec::render_missing(&p, &cache).remove(0));
    // Wait until the model is running on the helper.
    loop {
        let pr = jobs.progress(id).unwrap();
        if pr.stage.contains("htdemucs") || pr.stage.contains("mrx") {
            eprintln!("running: {:.1}% {}", pr.fraction * 100.0, pr.stage);
            break;
        }
        assert!(!matches!(pr.state, JobState::Failed(_)), "{pr:?}");
        std::thread::sleep(Duration::from_millis(500));
    }
    // This job's run folder on the helper (other tests may have their own there) and the
    // process group the remote shell recorded.
    let prefix = format!("{}-{}-", std::process::id(), id);
    let dir = jobs.helper().exec(&format!("ls -d razor/enhance/jobs/{prefix}*")).unwrap().trim().to_string();
    let pid = jobs.helper().exec(&format!("cat {dir}/pid")).unwrap().trim().to_string();
    assert!(!pid.is_empty());
    let alive = |pid: &str| jobs.helper().exec(&format!("pgrep -g {pid} | wc -l")).unwrap().trim().parse::<u32>().unwrap();
    assert!(alive(&pid) >= 2, "flock and python should be running");
    let t0 = std::time::Instant::now();
    assert!(jobs.cancel(id));
    let r = jobs.wait(id, Duration::from_secs(60)).expect("cancel finishes");
    assert_eq!(r.unwrap_err(), "cancelled");
    assert_eq!(jobs.progress(id).unwrap().state, JobState::Cancelled);
    eprintln!("cancelled in {:.1} s", t0.elapsed().as_secs_f64());
    // Nothing left running or lying around on the helper.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(alive(&pid), 0, "process group {pid} still running");
    let left = jobs.helper().exec(&format!("ls -d razor/enhance/jobs/{prefix}* 2>/dev/null || true")).unwrap();
    assert!(left.trim().is_empty(), "{left}");
    // No half-written cache files either.
    let partial = std::fs::read_dir(cache.join("ai_audio")).map(|d| d.flatten().flat_map(|m| std::fs::read_dir(m.path()).unwrap().flatten()).filter(|f| f.path().to_string_lossy().ends_with(".part")).count()).unwrap_or(0);
    assert_eq!(partial, 0);
}
