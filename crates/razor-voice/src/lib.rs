//! Razor's Speech Generator: type a script, get a natural voiceover clip on the timeline, like
//! Resolve 21's. Kokoro-82M speaks it on the render helper; the clip comes back as a 48 kHz WAV
//! with word timings, so captions and text-based editing work on it like on any recording.
//!
//! ```no_run
//! let job = razor_voice::generate("Meet Razor. It edits while you sleep.", "Heart", 1.0);
//! // UI: poll job.progress() each frame, job.cancel() on Stop.
//! let vo = job.wait().unwrap();
//! # let (mut project, seq) = (razor_core::Project::new("x"), razor_core::SequenceId(0));
//! let opts = razor_core::ops::VoiceoverOptions::at(razor_core::Time::ZERO).with_captions(razor_core::ops::CueRules::social());
//! vo.place(&mut project, seq, &opts).unwrap();
//! ```
//!
//! Modules:
//! - `voices`: the shipped voices (American and British, female and male)
//! - `script`: markers (pauses, emphasis, pronunciations) and sentence chunking
//! - `plan`: a request to the plan the helper runs, and its cache key
//! - `job`: background jobs with progress and cancel
//! - `helper`: SSH to the helper, the job runner, first-use install
//! - `wav`, `transcript`: reading the result, and writing it as a razor-analysis transcript
//!
//! Files land in `<project cache>/Voice/`: `<key>.wav`, `<key>.json` (the result), and
//! `<key>.transcript.json`. Voice previews are `<project cache>/Voice/Previews/<voice>.wav`.

pub mod helper;
pub mod job;
pub mod plan;
pub mod script;
pub mod transcript;
pub mod voices;
pub mod wav;

pub use helper::{Backend, HelperBackend, HelperConfig};
pub use job::{Job, JobCtx, Progress, Stage};
pub use plan::{JobPlan, VoiceRequest};
pub use voices::Voice;

use razor_core::ops::{VoiceoverOptions, VoiceoverPlaced};
use razor_core::{EditError, EditResult, MediaInfo, Project, SequenceId, Time, Word};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum VoiceError {
    #[error("the script has nothing to say")]
    Empty,
    #[error("there's no voice called {0}")]
    UnknownVoice(String),
    #[error("{0}")]
    Invalid(String),
    #[error("render helper: {0}")]
    Helper(String),
    #[error("{0}")]
    Io(String),
    #[error("cancelled")]
    Cancelled,
}

/// What the helper measured making a clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SynthStats {
    /// Model load, seconds.
    pub load_secs: f64,
    /// Speaking only, seconds.
    pub synth_secs: f64,
    /// `synth_secs / duration`: under 1 is faster than realtime.
    pub rtf: f64,
    pub peak_mb: f64,
    /// The whole job as seen from here, connect to copied back.
    pub total_secs: f64,
}

/// A finished voiceover clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceResult {
    pub key: String,
    pub wav: PathBuf,
    /// razor-analysis format transcript of the clip (see `transcript`).
    pub transcript: PathBuf,
    pub duration: Time,
    pub sample_rate: u32,
    /// Word timings in the clip's own time.
    pub words: Vec<Word>,
    pub voice: String,
    pub rate: f32,
    /// Bin name: "Heart: Meet Razor, the video editor...".
    pub name: String,
    /// What was said, markers removed.
    pub text: String,
    pub stats: Option<SynthStats>,
    /// True when it came from the cache without a helper run.
    #[serde(default)]
    pub cached: bool,
}

impl VoiceResult {
    pub fn media_info(&self) -> Result<MediaInfo, VoiceError> {
        wav::media_info(&self.wav).map_err(VoiceError::Io)
    }

    /// Import the clip and put it on the timeline (see `Project::add_voiceover`). The bin name
    /// defaults to `name`. Run it inside a `History` transaction like any edit.
    pub fn place(&self, project: &mut Project, seq: SequenceId, opts: &VoiceoverOptions) -> EditResult<VoiceoverPlaced> {
        let info = self.media_info().map_err(|e| EditError::Invalid(e.to_string()))?;
        let mut opts = opts.clone();
        if opts.name.is_none() {
            opts.name = Some(self.name.clone());
        }
        project.add_voiceover(seq, &self.wav.to_string_lossy(), info, &self.words, Some(&self.transcript.to_string_lossy()), &opts)
    }
}

pub type VoiceJob = Job<VoiceResult>;

/// Makes voiceovers into one cache folder through one backend.
#[derive(Clone)]
pub struct Generator {
    pub cache_dir: PathBuf,
    backend: Arc<dyn Backend>,
}

/// The project default cache folder (`F:\Space\Razor\Cache`).
pub fn default_cache_dir() -> PathBuf {
    PathBuf::from(razor_core::ProjectSettings::default().cache_dir)
}

fn io(e: impl std::fmt::Display, p: &Path) -> VoiceError {
    VoiceError::Io(format!("{}: {e}", p.display()))
}

impl Generator {
    /// On the render helper.
    pub fn new(cache_dir: impl Into<PathBuf>) -> Generator {
        Generator::with_backend(cache_dir, Arc::new(HelperBackend::default()))
    }

    pub fn for_project(project: &Project) -> Generator {
        Generator::new(&project.settings.cache_dir)
    }

    pub fn with_backend(cache_dir: impl Into<PathBuf>, backend: Arc<dyn Backend>) -> Generator {
        Generator { cache_dir: cache_dir.into(), backend }
    }

    pub fn voice_dir(&self) -> PathBuf {
        self.cache_dir.join("Voice")
    }

    fn paths(&self, key: &str) -> (PathBuf, PathBuf, PathBuf) {
        let d = self.voice_dir();
        (d.join(format!("{key}.wav")), d.join(format!("{key}.json")), d.join(format!("{key}.transcript.json")))
    }

    /// A clip already made for this plan, when its files are all still there.
    pub fn cached(&self, plan: &JobPlan) -> Option<VoiceResult> {
        let key = plan.key();
        let (wav, json, tr) = self.paths(&key);
        if !wav.exists() || !tr.exists() {
            return None;
        }
        let mut r: VoiceResult = serde_json::from_slice(&std::fs::read(&json).ok()?).ok()?;
        // The folder may have moved since: trust the key, not the stored paths.
        (r.wav, r.transcript, r.cached) = (wav, tr, true);
        (r.key == key).then_some(r)
    }

    /// Start making a voiceover. Returns at once; a cached clip comes back already finished.
    pub fn generate(&self, req: &VoiceRequest) -> VoiceJob {
        let plan = match JobPlan::new(req) {
            Ok(p) => p,
            Err(e) => return Job::ready(Err(e)),
        };
        if let Some(r) = self.cached(&plan) {
            return Job::ready(Ok(r));
        }
        let this = self.clone();
        Job::spawn(move |ctx| this.run(&plan, ctx))
    }

    fn run(&self, plan: &JobPlan, ctx: &JobCtx) -> Result<VoiceResult, VoiceError> {
        let t0 = std::time::Instant::now();
        let key = plan.key();
        let dir = self.voice_dir();
        std::fs::create_dir_all(&dir).map_err(|e| io(e, &dir))?;
        let (wav, json, tr) = self.paths(&key);
        let tmp = dir.join(format!("{key}.{}.tmp.wav", std::process::id()));
        let out = match self.backend.synth(plan, &tmp, ctx) {
            Ok(o) => o,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        // Check what came back before trusting it.
        let info = wav::read(&tmp).map_err(VoiceError::Io)?;
        let duration = info.duration();
        if (duration.secs() - out.duration).abs() > 0.05 || info.sample_rate != plan.sample_rate {
            let _ = std::fs::remove_file(&tmp);
            return Err(VoiceError::Helper(format!(
                "the WAV ({:.2} s at {} Hz) doesn't match what the helper reported ({:.2} s)",
                duration.secs(),
                info.sample_rate,
                out.duration
            )));
        }
        let words: Vec<Word> = out
            .words
            .iter()
            .map(|w| {
                let start = Time::from_secs(w.start).clamp(Time::ZERO, duration);
                Word { start, end: Time::from_secs(w.end).clamp(start, duration), text: w.text.clone() }
            })
            .collect();
        std::fs::rename(&tmp, &wav).map_err(|e| io(e, &wav))?;
        let t = transcript::Transcript::from_words(&words, duration, &out.model, out.synth_secs);
        std::fs::write(&tr, serde_json::to_vec(&t).expect("transcript serializes")).map_err(|e| io(e, &tr))?;
        let result = VoiceResult {
            key,
            wav,
            transcript: tr,
            duration,
            sample_rate: info.sample_rate,
            words,
            voice: plan.voice.clone(),
            rate: plan.rate,
            name: plan.clip_name(),
            text: plan.plain_text(),
            stats: Some(SynthStats { load_secs: out.load_secs, synth_secs: out.synth_secs, rtf: out.rtf, peak_mb: out.peak_mb, total_secs: t0.elapsed().as_secs_f64() }),
            cached: false,
        };
        std::fs::write(&json, serde_json::to_vec_pretty(&result).expect("result serializes")).map_err(|e| io(e, &json))?;
        Ok(result)
    }

    pub fn preview_dir(&self) -> PathBuf {
        self.voice_dir().join("Previews")
    }

    /// Where a voice's picker sample lives (it may not be made yet).
    pub fn preview_path(&self, voice: &Voice) -> PathBuf {
        self.preview_dir().join(format!("{}.wav", voice.id))
    }

    /// Make the picker samples that don't exist yet (all shipped voices when `ids` is empty), in
    /// one helper run. The result lists every asked-for voice with its sample.
    pub fn previews(&self, ids: &[&str]) -> Job<Vec<(String, PathBuf)>> {
        let mut want: Vec<&'static Voice> = Vec::new();
        if ids.is_empty() {
            want.extend(voices::all());
        } else {
            for id in ids {
                match voices::find(id) {
                    Some(v) => want.push(v),
                    None => return Job::ready(Err(VoiceError::UnknownVoice(id.to_string()))),
                }
            }
        }
        let all: Vec<(String, PathBuf)> = want.iter().map(|v| (v.id.to_string(), self.preview_path(v))).collect();
        let missing: Vec<&'static Voice> = want.into_iter().filter(|v| wav::read(&self.preview_path(v)).is_err()).collect();
        if missing.is_empty() {
            return Job::ready(Ok(all));
        }
        let (backend, dir) = (self.backend.clone(), self.preview_dir());
        Job::spawn(move |ctx| {
            backend.previews(&missing, &dir, ctx)?;
            for v in &missing {
                let p = dir.join(format!("{}.wav", v.id));
                wav::read(&p).map_err(VoiceError::Io)?;
            }
            Ok(all)
        })
    }
}

/// Make a voiceover with the default cache folder on the render helper.
pub fn generate(text: &str, voice: &str, rate: f32) -> VoiceJob {
    Generator::new(default_cache_dir()).generate(&VoiceRequest::new(text, voice, rate))
}

/// A scratch folder for tests, on F: (C: is full), emptied first.
#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> PathBuf {
    let base = if Path::new(r"F:\Space").exists() { PathBuf::from(r"F:\Space\tmp\razor-voice-tests") } else { std::env::temp_dir().join("razor-voice-tests") };
    let d = base.join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use helper::{HelperOutput, HelperWord};
    use razor_core::ops::CueRules;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Pretends to be the helper: writes a WAV as long as the words it makes up.
    struct Fake {
        runs: AtomicU32,
    }

    impl Backend for Fake {
        fn synth(&self, plan: &JobPlan, wav_path: &Path, ctx: &JobCtx) -> Result<HelperOutput, VoiceError> {
            self.runs.fetch_add(1, Ordering::Relaxed);
            ctx.stage(Stage::Speaking);
            let mut words = Vec::new();
            let mut t = 0.05;
            let total = plan.chunks.len() as u32;
            for (i, c) in plan.chunks.iter().enumerate() {
                ctx.check()?;
                match c {
                    script::Chunk::Speech { text } => {
                        for w in script::plain_text(text).split_whitespace() {
                            words.push(HelperWord { start: t, end: t + 0.3, text: w.to_string() });
                            t += 0.35;
                        }
                    }
                    script::Chunk::Pause { secs } => t += secs,
                }
                ctx.progress(i as u32 + 1, total);
            }
            let duration = ((t + 0.1) * 48000.0).round() / 48000.0;
            wav::write_test_wav(wav_path, duration, 48000);
            Ok(HelperOutput {
                duration,
                sample_rate: 48000,
                words,
                voice: plan.voice.clone(),
                rate: plan.rate,
                model: "fake".into(),
                load_secs: 0.0,
                synth_secs: 0.1,
                rtf: 0.1,
                peak_mb: 1.0,
            })
        }
        fn previews(&self, voices: &[&'static Voice], dir: &Path, _ctx: &JobCtx) -> Result<(), VoiceError> {
            std::fs::create_dir_all(dir).unwrap();
            for v in voices {
                wav::write_test_wav(&dir.join(format!("{}.wav", v.id)), 1.0, 48000);
            }
            self.runs.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    #[test]
    fn generate_cache_and_place() {
        let dir = test_dir("gen");
        let fake = Arc::new(Fake { runs: AtomicU32::new(0) });
        let g = Generator::with_backend(&dir, fake.clone());
        let req = VoiceRequest::new("Meet Razor. It edits while you sleep.\n\nCaptions? Done.", "Bella", 1.0);
        let r = g.generate(&req).wait().unwrap();
        assert!(!r.cached);
        assert_eq!(r.voice, "af_bella");
        assert_eq!(r.words.len(), 9);
        assert_eq!(r.words[0].text, "Meet");
        assert!(r.wav.starts_with(dir.join("Voice")));
        assert_eq!(wav::read(&r.wav).unwrap().duration(), r.duration);
        assert!(r.words.iter().all(|w| w.end <= r.duration && w.start <= w.end));
        assert_eq!(r.name, "Bella: Meet Razor. It edits while you...");
        // The transcript file reads back as the same words.
        let t: transcript::Transcript = serde_json::from_slice(&std::fs::read(&r.transcript).unwrap()).unwrap();
        assert_eq!(t.words(), r.words);
        assert_eq!(t.segments.len(), 4);

        // Same request: straight from the cache, no helper run.
        let again = g.generate(&req);
        assert!(again.is_finished());
        let again = again.wait().unwrap();
        assert!(again.cached);
        assert_eq!(again.words, r.words);
        assert_eq!(fake.runs.load(Ordering::Relaxed), 1);

        // On the timeline with captions.
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let placed = r.place(&mut p, seq, &VoiceoverOptions::at(Time::from_secs(3.0)).with_captions(CueRules::social())).unwrap();
        let m = p.media(placed.media).unwrap();
        assert_eq!(m.name, r.name);
        assert_eq!(m.info.duration, r.duration);
        let ct = p.sequence(seq).unwrap().captions.iter().find(|c| Some(c.id) == placed.captions).unwrap();
        assert_eq!(ct.cues[0].start, Time::from_secs(3.05));
        assert_eq!(ct.cues.iter().map(|c| c.words.len()).sum::<usize>(), 9);
        p.validate().unwrap();

        // Refused requests finish at once with the reason.
        assert_eq!(g.generate(&VoiceRequest::new("", "Heart", 1.0)).wait(), Err(VoiceError::Empty));
        assert!(matches!(g.generate(&VoiceRequest::new("Hi.", "Heart", 9.0)).wait(), Err(VoiceError::Invalid(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_cleans_up() {
        struct Slow;
        impl Backend for Slow {
            fn synth(&self, _: &JobPlan, wav_path: &Path, ctx: &JobCtx) -> Result<HelperOutput, VoiceError> {
                std::fs::write(wav_path, b"partial").unwrap();
                ctx.stage(Stage::Speaking);
                loop {
                    ctx.check()?;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            fn previews(&self, _: &[&'static Voice], _: &Path, _: &JobCtx) -> Result<(), VoiceError> {
                Ok(())
            }
        }
        let dir = test_dir("cancel");
        let g = Generator::with_backend(&dir, Arc::new(Slow));
        let job = g.generate(&VoiceRequest::new("This never finishes.", "Heart", 1.0));
        // Cancel once the half-written file exists.
        let t0 = std::time::Instant::now();
        while job.progress().stage != Stage::Speaking {
            assert!(t0.elapsed() < std::time::Duration::from_secs(10));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        job.cancel();
        assert_eq!(job.wait(), Err(VoiceError::Cancelled));
        // No half-written files left behind.
        let left: Vec<_> = std::fs::read_dir(dir.join("Voice")).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn previews_only_make_whats_missing() {
        let dir = test_dir("previews");
        let fake = Arc::new(Fake { runs: AtomicU32::new(0) });
        let g = Generator::with_backend(&dir, fake.clone());
        let all = g.previews(&[]).wait().unwrap();
        assert_eq!(all.len(), voices::all().len());
        assert!(all.iter().all(|(_, p)| p.exists()));
        assert_eq!(fake.runs.load(Ordering::Relaxed), 1);
        // Second time: nothing to do.
        let job = g.previews(&["Heart", "bm_george"]);
        assert!(job.is_finished());
        assert_eq!(job.wait().unwrap()[1].0, "bm_george");
        assert_eq!(fake.runs.load(Ordering::Relaxed), 1);
        assert!(g.previews(&["Santa"]).wait().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
