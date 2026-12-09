//! Tests against the real render helper. Ignored by default: they need the helper on the
//! network and take a minute or two each. Run them one at a time with:
//!
//!   cargo test -p razor-voice --test helper -- --ignored --nocapture --test-threads 1
//!
//! Each generated clip is transcribed back with faster-whisper (base.en in ~/cb on the helper)
//! and compared word for word with the script, and Kokoro's word timings are compared with
//! Whisper's.
//!
//! RAZOR_VOICE_IT_LOCK=<path on the helper> swaps the shared ~/razor-helper.lock for another
//! lock file, for when a stuck job elsewhere holds the shared one (check `free -m` first).

use razor_voice::helper::{Helper, HelperConfig, REMOTE_HOME};
use razor_voice::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const CHECK: &str = include_str!("../../../helper/voice/check_words.py");

fn config() -> HelperConfig {
    let mut c = HelperConfig::detect();
    if let Ok(l) = std::env::var("RAZOR_VOICE_IT_LOCK") {
        c.lock = l;
    }
    c
}

fn generator(cache: &Path) -> Generator {
    Generator::with_backend(cache, std::sync::Arc::new(HelperBackend::new(config())))
}

fn scratch(name: &str) -> PathBuf {
    let d = PathBuf::from(r"F:\Space\tmp\razor-voice-it").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn norm(w: &str) -> String {
    w.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

fn words_of(text: &str) -> Vec<String> {
    text.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect()
}

/// Word error rate of `hyp` against `reference`, and the matched (ref index, hyp index) pairs.
fn wer(reference: &[String], hyp: &[String]) -> (f64, Vec<(usize, usize)>) {
    let (n, m) = (reference.len(), hyp.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=m {
        d[0][j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let sub = d[i - 1][j - 1] + usize::from(reference[i - 1] != hyp[j - 1]);
            d[i][j] = sub.min(d[i - 1][j] + 1).min(d[i][j - 1] + 1);
        }
    }
    let mut pairs = Vec::new();
    let (mut i, mut j) = (n, m);
    while i > 0 && j > 0 {
        if reference[i - 1] == hyp[j - 1] && d[i][j] == d[i - 1][j - 1] {
            pairs.push((i - 1, j - 1));
            i -= 1;
            j -= 1;
        } else if d[i][j] == d[i - 1][j - 1] + 1 {
            i -= 1;
            j -= 1;
        } else if d[i][j] == d[i - 1][j] + 1 {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    pairs.reverse();
    (d[n][m] as f64 / n.max(1) as f64, pairs)
}

/// (start, end, text) for each word Whisper hears in each file.
fn whisper(wavs: &[&Path]) -> Vec<Vec<(f64, f64, String)>> {
    let cfg = config();
    let h = Helper::new(cfg.clone());
    let dir = format!("{REMOTE_HOME}/jobs/check-{}", std::process::id());
    h.run(&format!("mkdir -p {dir} && cat > {dir}/check_words.py"), Some(CHECK.replace("\r\n", "\n").as_bytes())).unwrap();
    let mut names = Vec::new();
    for (i, w) in wavs.iter().enumerate() {
        let name = format!("{i}.wav");
        h.run(&format!("cat > {dir}/{name}"), Some(&std::fs::read(w).unwrap())).unwrap();
        names.push(format!("{dir}/{name}"));
    }
    let out = h
        .run_text(&format!(
            "flock {} timeout --kill-after=10 {} env MKL_CBWR=AVX nice -n 5 $HOME/cb/bin/python {dir}/check_words.py {} 2>/dev/null; rm -rf {dir}",
            cfg.lock,
            60 + 20 * names.len(),
            names.join(" ")
        ))
        .unwrap();
    out.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|v| {
            v["words"]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| (w["start"].as_f64().unwrap(), w["end"].as_f64().unwrap(), w["text"].as_str().unwrap().to_string()))
                .collect()
        })
        .collect()
}

/// Wait for a job, printing each new stage, and return the result.
fn watch(job: &VoiceJob) -> Result<VoiceResult, VoiceError> {
    let mut last = String::new();
    loop {
        if let Some(r) = job.wait_timeout(Duration::from_millis(250)) {
            return r;
        }
        let p = job.progress();
        let d = format!("{} ({:.0}%)", p.describe(), p.fraction * 100.0);
        if d != last {
            println!("  {d}");
            last = d;
        }
    }
}

struct Check {
    wer: f64,
    mean_start_diff: f64,
    max_start_diff: f64,
    /// Kokoro minus Whisper, averaged with sign: a steady lead or lag shows up here.
    bias: f64,
    heard: String,
}

fn check_against_whisper(r: &VoiceResult, heard: &[(f64, f64, String)]) -> Check {
    let reference: Vec<String> = r.words.iter().map(|w| norm(&w.text)).collect();
    let hyp: Vec<String> = heard.iter().map(|w| norm(&w.2)).collect();
    let (e, pairs) = wer(&reference, &hyp);
    let signed: Vec<f64> = pairs.iter().map(|&(i, j)| r.words[i].start.secs() - heard[j].0).collect();
    let diffs: Vec<f64> = signed.iter().map(|d| d.abs()).collect();
    Check {
        wer: e,
        mean_start_diff: diffs.iter().sum::<f64>() / diffs.len().max(1) as f64,
        max_start_diff: diffs.iter().cloned().fold(0.0, f64::max),
        bias: signed.iter().sum::<f64>() / signed.len().max(1) as f64,
        heard: heard.iter().map(|w| w.2.as_str()).collect::<Vec<_>>().join(" "),
    }
}

#[test]
#[ignore]
fn speaks_two_sentences() {
    let dir = scratch("two");
    let g = generator(&dir);
    let text = "Razor turns your script into a natural voiceover in seconds. Pick a voice, press generate, and it lands right on the timeline.";
    let t0 = Instant::now();
    let r = watch(&g.generate(&VoiceRequest::new(text, "Heart", 1.0))).unwrap();
    let s = r.stats.clone().unwrap();
    println!(
        "two sentences: {:.2} s of audio, {} words, load {:.1} s, speak {:.2} s (RTF {:.2}), whole job {:.1} s, peak {:.0} MB",
        r.duration.secs(),
        r.words.len(),
        s.load_secs,
        s.synth_secs,
        s.rtf,
        t0.elapsed().as_secs_f64(),
        s.peak_mb
    );
    // Kokoro's words are exactly the script's words.
    assert_eq!(r.words.iter().map(|w| norm(&w.text)).collect::<Vec<_>>(), words_of(text));
    // 22 words at a normal pace: about 2.5 words a second, give or take.
    let secs = r.duration.secs();
    assert!((5.0..11.0).contains(&secs), "{secs}");
    assert!(r.words.windows(2).all(|w| w[0].start <= w[1].start && w[0].end <= w[1].start + razor_core::Time::from_millis(5)));
    assert!(r.words.last().unwrap().end <= r.duration);
    let info = r.media_info().unwrap();
    assert_eq!((info.audio[0].sample_rate, info.audio[0].channels), (48000, 1));

    // Faster rate, shorter clip, same words.
    let fast = watch(&g.generate(&VoiceRequest::new(text, "Heart", 1.4))).unwrap();
    let ratio = secs / fast.duration.secs();
    println!("rate 1.4: {:.2} s ({:.2}x shorter)", fast.duration.secs(), ratio);
    assert!((1.2..1.6).contains(&ratio), "{ratio}");
    assert_eq!(fast.words.len(), r.words.len());

    // Transcribe both back.
    let heard = whisper(&[&r.wav, &fast.wav]);
    for (name, res, h) in [("rate 1.0", &r, &heard[0]), ("rate 1.4", &fast, &heard[1])] {
        let c = check_against_whisper(res, h);
        println!(
            "{name}: Whisper heard \"{}\"\n  word error rate {:.1}%, Kokoro vs Whisper word starts: mean {:.0} ms, worst {:.0} ms, bias {:+.0} ms",
            c.heard,
            c.wer * 100.0,
            c.mean_start_diff * 1000.0,
            c.max_start_diff * 1000.0,
            c.bias * 1000.0
        );
        assert!(c.wer <= 0.1, "{name}: {:.2}", c.wer);
        assert!(c.mean_start_diff < 0.15, "{name}: {:.3}", c.mean_start_diff);
    }

    // Second ask is a cache hit.
    let again = g.generate(&VoiceRequest::new(text, "Heart", 1.0));
    assert!(again.is_finished() && again.wait().unwrap().cached);
}

#[test]
#[ignore]
fn markers_and_pitch() {
    let dir = scratch("markers");
    let g = generator(&dir);
    let text = "This is *your* editor. [pause 1s] Not **theirs**.\n\nBuilt for reels";
    let req = VoiceRequest { pitch: 2.0, ..VoiceRequest::new(text, "George", 1.0) };
    let r = watch(&g.generate(&req)).unwrap();
    let words: Vec<&str> = r.words.iter().map(|w| w.text.as_str()).collect();
    println!("markers: {:.2} s, words {words:?}", r.duration.secs());
    // Markup never reaches the words.
    assert_eq!(words, vec!["This", "is", "your", "editor.", "Not", "theirs.", "Built", "for", "reels"]);
    // The written pause is there: about a second of silence between "editor." and "Not". The
    // word-to-word gap reads a little under that, since Kokoro's word ends run into the tail of
    // the sound and its starts land a few tens of ms before the onset (measured 0.89 s here).
    let gap = (r.words[4].start - r.words[3].end).secs();
    let para = (r.words[6].start - r.words[5].end).secs();
    println!("  pause marker gap {gap:.2} s, paragraph gap {para:.2} s");
    assert!((0.8..1.6).contains(&gap), "{gap}");
    assert!((0.5..1.2).contains(&para), "{para}");
    let heard = whisper(&[&r.wav]);
    let c = check_against_whisper(&r, &heard[0]);
    println!("  pitch +2: Whisper heard \"{}\", WER {:.1}%", c.heard, c.wer * 100.0);
    assert!(c.wer <= 0.12);
}

#[test]
#[ignore]
fn realtime_factor_30s() {
    let dir = scratch("rtf");
    let g = generator(&dir);
    let text = "Meet Razor, the video editor that actually keeps up with you. Drop in your clips and it builds the timeline while you grab a coffee. \
                Want captions? Done. Need the dead air gone? One click, and every pause disappears without a single jump cut you can hear. \
                Type what you want in plain English, and Claude makes the edit right in front of you. It is fast, it is free, and it runs on the computer you already own. \
                So stop fighting your editor, and start finishing videos.";
    let t0 = Instant::now();
    let r = watch(&g.generate(&VoiceRequest::new(text, "Michael", 1.0))).unwrap();
    let s = r.stats.clone().unwrap();
    let whole = t0.elapsed().as_secs_f64();
    println!(
        "30 s script: {:.2} s of audio in {} chunks, load {:.1} s, speak {:.1} s, RTF {:.2}; whole job {:.1} s ({:.2}x realtime end to end), peak {:.0} MB",
        r.duration.secs(),
        JobPlan::new(&VoiceRequest::new(text, "Michael", 1.0)).unwrap().speech_chunks(),
        s.load_secs,
        s.synth_secs,
        s.rtf,
        whole,
        whole / r.duration.secs(),
        s.peak_mb
    );
    assert!((22.0..45.0).contains(&r.duration.secs()));
    assert!(s.rtf < 1.0, "slower than realtime: {}", s.rtf);
    let heard = whisper(&[&r.wav]);
    let c = check_against_whisper(&r, &heard[0]);
    println!(
        "  word error rate {:.1}%, word starts within {:.0} ms on average (worst {:.0} ms, bias {:+.0} ms)\n  Whisper heard: {}",
        c.wer * 100.0,
        c.mean_start_diff * 1000.0,
        c.max_start_diff * 1000.0,
        c.bias * 1000.0,
        c.heard
    );
    assert!(c.wer <= 0.1);
}

#[test]
#[ignore]
fn voice_previews() {
    // Into the real cache, so the app's voice picker has them.
    let g = generator(&default_cache_dir());
    let t0 = Instant::now();
    let list = watch_list(&g.previews(&[]));
    println!("previews: {} voices ready in {:.1} s", list.len(), t0.elapsed().as_secs_f64());
    let paths: Vec<&Path> = list.iter().map(|(_, p)| p.as_path()).collect();
    let heard = whisper(&paths);
    let name_of = |id: &str| voices::find(id).unwrap().name;
    // Scored by characters with spaces removed, so "voice over" for "voiceover" or "Hart" for
    // "Heart" (a name Whisper can't know) cost a letter or two, not whole words.
    let letters = |s: &str| -> Vec<String> { norm(s).chars().map(|c| c.to_string()).collect() };
    for ((id, p), h) in list.iter().zip(&heard) {
        let w = wav::read(p).unwrap();
        let said = format!("Hi, I'm {}. Type your script, pick a voice, and your voiceover lands right on the timeline.", name_of(id));
        let heard_text = h.iter().map(|w| w.2.as_str()).collect::<Vec<_>>().join(" ");
        let (cer, _) = wer(&letters(&said.replace(' ', "")), &letters(&heard_text.replace(' ', "")));
        println!("  {id:<12} {:.2} s  letters wrong {:>4.1}%  heard: {heard_text}", w.duration().secs(), cer * 100.0);
        assert!(cer <= 0.1, "{id}: {cer}");
    }
}

fn watch_list(job: &Job<Vec<(String, PathBuf)>>) -> Vec<(String, PathBuf)> {
    let mut last = String::new();
    loop {
        if let Some(r) = job.wait_timeout(Duration::from_millis(250)) {
            return r.unwrap();
        }
        let d = job.progress().describe();
        if d != last {
            println!("  {d}");
            last = d;
        }
    }
}

#[test]
#[ignore]
fn cancel_stops_the_helper() {
    let dir = scratch("cancel");
    let g = generator(&dir);
    let sentence = "This sentence is here only so the job runs long enough to be cancelled halfway through.";
    let text = vec![sentence; 10].join(" ");
    let job = g.generate(&VoiceRequest::new(&text, "Emma", 1.0));
    let key = JobPlan::new(&VoiceRequest::new(&text, "Emma", 1.0)).unwrap().key();
    let t0 = Instant::now();
    loop {
        let p = job.progress();
        if p.stage == Stage::Speaking && p.done >= 1 {
            println!("  cancelling at {} after {:.1} s", p.describe(), t0.elapsed().as_secs_f64());
            break;
        }
        assert!(!job.is_finished(), "{:?}", job.try_result());
        assert!(t0.elapsed() < Duration::from_secs(300));
        std::thread::sleep(Duration::from_millis(100));
    }
    let t1 = Instant::now();
    job.cancel();
    assert_eq!(job.wait(), Err(VoiceError::Cancelled));
    println!("  cancelled in {:.2} s", t1.elapsed().as_secs_f64());
    assert_eq!(job.progress().stage, Stage::Cancelled);
    // Nothing left running or lying around on the helper, nothing half-made here.
    std::thread::sleep(Duration::from_secs(1));
    let h = Helper::new(HelperConfig::detect());
    let left = h.run_text(&format!("pgrep -af razor_tts.py | grep -v pgrep; ls {REMOTE_HOME}/jobs | grep {key}; true")).unwrap();
    assert!(left.trim().is_empty(), "left on the helper: {left}");
    let here: Vec<_> = std::fs::read_dir(dir.join("Voice")).unwrap().collect();
    assert!(here.is_empty(), "{here:?}");
}
