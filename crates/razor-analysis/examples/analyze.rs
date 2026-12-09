//! Run analysis on real files from the command line (and measure it).
//!
//! ```text
//! analyze local <file>                         silences, loudness, beats, color stats here
//! analyze sync <a> <b>                         audio offset of b against a
//! analyze job <cache dir> <kind> <file> [arg]  one job through the queue (helper jobs too)
//!     kinds: transcript [base.en|small.en], silences, loudness, beats, color, scenes,
//!            proxy, stabilize, subject, flow <start s> <end s> <fps>
//! ```

use razor_analysis::jobs::{JobKind, JobQueue, JobState};
use razor_analysis::{audio, beats, color, formats, helper, loudness, probe, silence, sync};
use razor_core::{Rate, Time, TimeRange};
use std::time::{Duration, Instant};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(|s| s.as_str()) {
        Some("local") => local(&a[1]),
        Some("sync") => {
            let t = Instant::now();
            let r = sync::sync_files(&a[1], &a[2], None, None)?;
            println!("{r:?} in {:.2}s", t.elapsed().as_secs_f64());
            Ok(())
        }
        Some("job") => job(&a[1], &a[2], &a[3], &a[4..]),
        _ => {
            eprintln!("usage: analyze local <file> | sync <a> <b> | job <cache> <kind> <file> [args]");
            Ok(())
        }
    }
}

fn local(path: &str) -> anyhow::Result<()> {
    let info = probe::probe(path)?;
    println!("{info:?}");
    if info.has_audio() {
        let t = Instant::now();
        let mut r = audio::AudioReader::open(path, None, None, 0)?;
        let (rate, ch) = (r.rate(), r.channels());
        let mut lv = silence::LevelMeter::new(rate, ch);
        let mut ld = loudness::LoudnessMeter::new(rate, ch);
        let mut bt = beats::OnsetDetector::new(rate, ch);
        r.run(None, |c| {
            lv.push(c);
            ld.push(c);
            bt.push(c);
            audio::Flow::Continue
        })?;
        let (s, l, b) = (lv.finish(None, silence::DEFAULT_MIN_DURATION), ld.finish(), bt.finish());
        println!("audio pass: {:.2}s for {:.1}s of audio", t.elapsed().as_secs_f64(), l.duration);
        println!("silences: threshold {} dB (floor {}, speech {}), {} ranges: {:?}", s.threshold_db, s.noise_floor_db, s.speech_level_db, s.ranges.len(), s.ranges.iter().take(8).map(|r| (r.start, r.end)).collect::<Vec<_>>());
        println!("loudness: integrated {:.2} LUFS, LRA {:.1} LU, sample peak {:.2} dBFS, true peak {:.2} dBTP", l.integrated, l.range, l.sample_peak_db, l.true_peak_db);
        println!("beats: {} bpm, confidence {:.2}, {} beats, {} downbeats, first {:?}", b.bpm, b.confidence, b.beats.len(), b.downbeats.len(), b.beats.iter().take(6).collect::<Vec<_>>());
    }
    if info.has_video() {
        let t = Instant::now();
        let c = color::color_stats(path, None)?;
        println!("color: Lab mean {:?} std {:?} ({} frames, {:.2}s)", c.mean, c.std, c.frames.len(), t.elapsed().as_secs_f64());
    }
    Ok(())
}

fn job(cache: &str, kind: &str, path: &str, rest: &[String]) -> anyhow::Result<()> {
    let item = probe::media_item(1, path)?;
    let kind = match kind {
        "transcript" => JobKind::Transcript { model: rest.first().cloned().unwrap_or_else(|| "base.en".into()) },
        "silences" => JobKind::Silences,
        "loudness" => JobKind::Loudness,
        "beats" => JobKind::Beats,
        "color" => JobKind::ColorStats,
        "scenes" => JobKind::Scenes,
        "proxy" => JobKind::Proxy,
        "stabilize" => JobKind::Stabilize,
        "subject" => JobKind::Subject,
        "flow" => {
            let s: f64 = rest[0].parse()?;
            let e: f64 = rest[1].parse()?;
            let f: u32 = rest[2].parse()?;
            JobKind::OpticalFlow { range: TimeRange::new(Time::from_secs(s), Time::from_secs(e)), fps: Rate::new(f, 1) }
        }
        k => anyhow::bail!("unknown kind {k}"),
    };
    let q = JobQueue::open(cache, Some(helper::HelperConfig::detect()))?;
    let t = Instant::now();
    let id = q.rerun(&item, kind);
    let ev = q.events();
    let mut last_state = None;
    loop {
        for e in ev.try_iter() {
            let razor_analysis::JobEvent::Changed(j) = e;
            if j.id == id && (last_state != Some(j.state) || j.progress >= 1.0) {
                println!("[{:6.1}s] {:?} {:.0}% {}", t.elapsed().as_secs_f64(), j.state, j.progress * 100.0, j.message);
                last_state = Some(j.state);
            }
        }
        let j = q.job(id).unwrap();
        if j.state.is_finished() {
            println!("{:?} in {:.1}s (work {:.1}s) -> {:?} {:?}", j.state, t.elapsed().as_secs_f64(), j.elapsed, j.output, j.error);
            if j.state == JobState::Done {
                if let Some(o) = &j.output {
                    if o.ends_with(".json") {
                        let s = std::fs::read_to_string(o)?;
                        println!("{}", &s[..s.len().min(1500)]);
                        if o.ends_with("transcript.json") {
                            let tr: formats::Transcript = formats::load(o)?;
                            println!("TEXT: {}", tr.text());
                        }
                    }
                }
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    q.shutdown();
    Ok(())
}
