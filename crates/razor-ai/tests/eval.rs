//! Eval of the Ask AI tools added for templates, voiceover, footage search, smart edits, Auto
//! Reframe, AI masks, audio finishing, captions and export, over a realistic generated project:
//!
//! - "Interview.mp4" (45 s talking head) on V1/A1, with a word-level transcript full of
//!   fillers (um, uh, "you know,") and long pauses, a silence analysis and a loudness curve.
//! - "Music Bed.wav" (120 s, 100 bpm) on A2 under the interview, with beats and a loudness
//!   curve that gets loud in the chorus.
//! - Four B-roll clips on V2 over the interview (one with scene cuts inside it).
//! - A second sequence with a three-angle multicam podcast (two speakers and a wide) whose
//!   mics take turns.
//!
//! The host is a fake `EditorHost` like the app's: it applies edits to one project under a
//! lock inside a History transaction, and its `Services` stand in for the render helper (a
//! fake voice backend behind the real razor-voice generator, the real razor-search index over
//! transcripts, synthetic mattes and subject analyses, razor-enhance's real render planner).
//! Its audio provider plays a 1 kHz tone per media file, so loudness is measured for real.
//! Every check ends with `Project::validate`.

use razor_ai::services::Services;
use razor_ai::tools::{self, Ctx};
use razor_ai::{Applied, EditFn, EditGate, EditorHost, RenderedFrame};
use razor_core::ops::PlaceMode;
use razor_core::*;
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------- fake helper ----

/// Writes a 16-bit mono PCM WAV of `secs` seconds (a quiet tone).
fn write_wav(path: &Path, secs: f64, rate: u32) {
    let n = (secs * rate as f64).round() as usize;
    let mut data = Vec::with_capacity(n * 2);
    for i in 0..n {
        let v = ((i as f64 / rate as f64 * 440.0 * std::f64::consts::TAU).sin() * 3000.0) as i16;
        data.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, out).unwrap();
}

/// Kokoro stand-in: 0.3 s per word, 0.05 s between words.
struct FakeVoice {
    runs: AtomicUsize,
}

impl razor_voice::Backend for FakeVoice {
    fn synth(&self, plan: &razor_voice::JobPlan, wav: &Path, _ctx: &razor_voice::JobCtx) -> Result<razor_voice::helper::HelperOutput, razor_voice::VoiceError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let mut words = Vec::new();
        let mut t = 0.1;
        for w in plan.plain_text().split_whitespace() {
            words.push(razor_voice::helper::HelperWord { start: t, end: t + 0.3, text: w.to_string() });
            t += 0.35;
        }
        let duration = ((t + 0.15) * plan.sample_rate as f64).round() / plan.sample_rate as f64;
        write_wav(wav, duration, plan.sample_rate);
        Ok(razor_voice::helper::HelperOutput {
            duration,
            sample_rate: plan.sample_rate,
            words,
            voice: plan.voice.clone(),
            rate: plan.rate,
            model: "fake-kokoro".into(),
            load_secs: 0.0,
            synth_secs: 0.1,
            rtf: 0.05,
            peak_mb: 1.0,
        })
    }
    fn previews(&self, _: &[&'static razor_voice::Voice], _: &Path, _: &razor_voice::JobCtx) -> Result<(), razor_voice::VoiceError> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeServices {
    voice: Option<Arc<FakeVoice>>,
    mattes: Mutex<Vec<(MediaId, MatteKind, usize)>>,
    detections: AtomicUsize,
    ai_audio_needs: Mutex<Vec<usize>>,
}

impl Services for FakeServices {
    fn voiceover(&self, project: &Project, req: &razor_voice::VoiceRequest) -> Result<razor_voice::VoiceResult, String> {
        let backend = self.voice.clone().expect("voice backend");
        razor_voice::Generator::with_backend(&project.settings.cache_dir, backend).generate(req).wait().map_err(|e| e.to_string())
    }

    fn search_footage(&self, project: &Project, args: &J) -> Result<J, String> {
        // The real index and ranking, without the helper's text encoder: what is said only.
        let mut ix = razor_search::Index::new(Path::new(&project.settings.cache_dir).join("vsearch"), "toy");
        for m in &project.media {
            ix.add_media(m);
        }
        razor_search::tool::run(&mut ix, None, args).map_err(|e| e.to_string())
    }

    fn segment(&self, project: &Project, req: razor_segment::SegmentRequest) -> Result<PathBuf, String> {
        let mut g = self.mattes.lock().unwrap();
        let dir = Path::new(&project.settings.cache_dir).join("Mattes").join(format!("fake-{}", g.len()));
        std::fs::create_dir_all(&dir).unwrap();
        g.push((req.prompt.media, req.prompt.kind, req.prompt.points.len()));
        Ok(dir)
    }

    fn subject(&self, project: &Project, media: MediaId) -> Result<(razor_reframe::SubjectAnalysis, Option<PathBuf>), String> {
        self.detections.fetch_add(1, Ordering::SeqCst);
        let m = project.media(media).ok_or("no media")?;
        let v = m.info.video.as_ref().ok_or("no picture")?;
        let dur = m.info.duration.secs();
        // One person walking from the left third to the right third.
        let frames = (0..=(dur * 5.0) as usize)
            .map(|i| {
                let t = i as f64 / 5.0;
                let cx = 0.3 + 0.4 * (t / dur);
                razor_reframe::SubjectFrame {
                    t: Time::from_secs(t),
                    boxes: vec![razor_reframe::PersonBox { x: cx - 0.08, y: 0.2, w: 0.16, h: 0.7, conf: 0.9, head: Some([cx, 0.3]) }],
                    sal: None,
                }
            })
            .collect();
        let a = razor_reframe::SubjectAnalysis {
            version: 1,
            media: m.path.clone(),
            width: v.width,
            height: v.height,
            fps: 30.0,
            decode_fps: 30.0,
            sample_fps: 5.0,
            start: Time::ZERO,
            end: m.info.duration,
            detector: "fake".into(),
            frames,
            cuts: vec![],
            stats: Default::default(),
        };
        let path = Path::new(&project.settings.cache_dir).join(format!("subject-{media}.json"));
        a.save(&path).map_err(|e| e.to_string())?;
        Ok((a, Some(path)))
    }

    fn render_ai_audio(&self, project: &Project) -> Result<usize, String> {
        // razor-enhance's real planner: what the engine would need rendered.
        let n = razor_enhance::JobSpec::render_missing(project, Path::new(&project.settings.cache_dir)).len();
        self.ai_audio_needs.lock().unwrap().push(n);
        Ok(n)
    }
}

/// Plays a 1 kHz tone per media file at its level (dBFS peak), so loudness is easy to predict.
struct ToneProvider {
    levels: HashMap<MediaId, f64>,
}

impl razor_audio::AudioProvider for ToneProvider {
    fn read(&self, source: &AudioSource, source_time: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
        let AudioSource::Media { media, .. } = source else { return 0 };
        let Some(db) = self.levels.get(media) else { return 0 };
        let a = 10f64.powf(db / 20.0);
        let t0 = source_time.secs();
        for i in 0..frames {
            let v = (a * ((t0 + i as f64 / rate as f64) * 1000.0 * std::f64::consts::TAU).sin()) as f32;
            for c in 0..channels as usize {
                out[i * channels as usize + c] = v;
            }
        }
        frames
    }
}

// ---------------------------------------------------------------- host ----

struct EvalHost {
    project: Mutex<Project>,
    history: Mutex<History>,
    services: Arc<FakeServices>,
    levels: HashMap<MediaId, f64>,
    applied: Mutex<Vec<Applied>>,
    /// Light (linear RGB) and exposure each video file was shot under, for the color tools.
    lights: HashMap<MediaId, ([f32; 3], f32)>,
}

impl EditorHost for EvalHost {
    fn project(&self) -> Arc<Project> {
        Arc::new(self.project.lock().unwrap().clone())
    }
    fn apply(&self, _label: &str, edit: EditFn) -> Result<Applied, String> {
        let mut p = self.project.lock().unwrap();
        let r = edit(&mut p);
        if let Ok(a) = &r {
            self.applied.lock().unwrap().push(a.clone());
        }
        r
    }
    fn render_frames(&self, _seq: SequenceId, _times: &[Time], _width: u32) -> Result<Vec<RenderedFrame>, String> {
        Err("no renderer in the eval".into())
    }
    fn services(&self) -> Arc<dyn Services> {
        self.services.clone()
    }
    fn audio_provider(&self, _project: Arc<Project>) -> Option<Arc<dyn razor_audio::AudioProvider>> {
        Some(Arc::new(ToneProvider { levels: self.levels.clone() }))
    }
    fn color_frames(&self, project: Arc<Project>) -> Option<Box<dyn razor_color::auto::FrameSource + Send>> {
        Some(Box::new(SceneFrames { project, lights: self.lights.clone() }))
    }
}

/// The color tools' frames: a rink (ice, boards, jerseys, faces, dark stands) lit by each
/// file's light; clips drawn graded show their Basic Correction (razor-color's CPU twin of
/// the GPU pass).
struct SceneFrames {
    project: Arc<Project>,
    lights: HashMap<MediaId, ([f32; 3], f32)>,
}

impl SceneFrames {
    fn frame(light: [f32; 3], gain: f32, grade: &razor_color::auto::BasicParams) -> razor_color::auto::Rgba8 {
        let (w, h) = (160u32, 90u32);
        let m = razor_color::auto::BasicModel::new(grade);
        let enc = |l: f32| if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let refl: [f32; 3] = if y < 22 {
                    [0.05, 0.045, 0.042]
                } else if y < 30 {
                    if x % 40 < 14 { [0.45, 0.05, 0.05] } else { [0.8, 0.8, 0.8] }
                } else if (x / 12) % 9 == 3 && y > 45 {
                    [0.45, 0.06, 0.05]
                } else if (x / 12) % 9 == 6 && y > 45 {
                    [0.05, 0.1, 0.42]
                } else if (x / 12) % 9 == 3 && y > 38 {
                    [0.5, 0.33, 0.24]
                } else if y > 85 {
                    [0.02, 0.02, 0.02]
                } else {
                    [0.7, 0.7, 0.7]
                };
                let shade = 0.75 + 0.3 * (((x * 7 + y * 13) % 17) as f32 / 16.0);
                let d = [0, 1, 2].map(|k| enc((refl[k] * light[k] * gain * shade).clamp(0.0, 1.0)));
                let g = m.apply(d);
                data.extend(g.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
                data.push(255);
            }
        }
        razor_color::auto::Rgba8 { width: w, height: h, data }
    }
}

impl razor_color::auto::FrameSource for SceneFrames {
    fn clip_frames(&mut self, seq: SequenceId, item: ItemId, times: &[Time], graded: bool) -> Result<Vec<razor_color::auto::Rgba8>, String> {
        let it = self.project.sequence(seq).and_then(|s| s.item(item)).ok_or("no clip")?;
        let ItemKind::Media { media, .. } = it.kind else { return Err("not media".into()) };
        let (l, g) = *self.lights.get(&media).ok_or("no picture")?;
        let grade = if graded { it.effect("razor.color.basic").map(razor_color::auto::BasicParams::of_effect).unwrap_or_default() } else { Default::default() };
        Ok(times.iter().map(|_| SceneFrames::frame(l, g, &grade)).collect())
    }
    fn media_frames(&mut self, media: MediaId, times: &[Time]) -> Result<Vec<razor_color::auto::Rgba8>, String> {
        let (l, g) = *self.lights.get(&media).ok_or("no picture")?;
        Ok(times.iter().map(|_| SceneFrames::frame(l, g, &Default::default())).collect())
    }
}

impl EvalHost {
    fn begin(&self, label: &str) {
        let p = self.project.lock().unwrap();
        self.history.lock().unwrap().begin(label, &p);
    }
    fn commit(&self) -> bool {
        let mut p = self.project.lock().unwrap();
        self.history.lock().unwrap().commit(&mut p)
    }
    fn undo(&self) -> bool {
        let mut p = self.project.lock().unwrap();
        self.history.lock().unwrap().undo(&mut p)
    }
    fn snap(&self) -> Project {
        self.project.lock().unwrap().clone()
    }
}

// ---------------------------------------------------------------- the project ----

struct Eval {
    host: Arc<EvalHost>,
    ctx: Ctx,
    seq: SequenceId,
    podcast: SequenceId,
    interview: MediaId,
    bed: MediaId,
    broll: Vec<MediaId>,
    /// Interview (video, audio).
    talk: (ItemId, ItemId),
    music: ItemId,
    /// B-roll items on V2.
    b_items: Vec<ItemId>,
    multicam_item: ItemId,
    dir: PathBuf,
    /// Seconds of the interview's planted pauses and fillers.
    pauses: Vec<(f64, f64)>,
}

fn media(p: &Project, dir: &Path, name: &str, len: f64, video: bool, audio: bool) -> MediaItem {
    MediaItem {
        id: p.alloc(),
        path: dir.join(name).to_string_lossy().into_owned(),
        name: name.into(),
        bin: None,
        info: MediaInfo {
            kind: if video { MediaKind::Video } else { MediaKind::Audio },
            duration: Time::from_secs(len),
            video: video.then(|| VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, codec: "h264".into(), ..Default::default() }),
            audio: if audio { vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }] } else { vec![] },
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 50_000_000,
        },
        proxy: None,
        label: Label::None,
        rating: Rating::None,
        notes: String::new(),
        analysis: Default::default(),
        offline: false,
        markers: vec![],
        audio_role: None,
    }
}

fn analysis(m: &mut MediaItem, kind: AnalysisKind, dir: &Path, file: &str, v: J) {
    let path = dir.join(file);
    std::fs::write(&path, v.to_string()).unwrap();
    m.analysis.insert(kind, AnalysisEntry { path: path.to_string_lossy().into_owned(), status: JobStatus::Done, error: None });
}

/// Loudness curve at 0.1 s steps from a level function.
fn curve(len: f64, f: impl Fn(f64) -> f64) -> J {
    json!({"integrated_lufs": -18.0, "lra": 6.0, "true_peak": -1.5, "interval": 0.1, "short_term": (0..(len * 10.0) as usize).map(|i| f(i as f64 / 10.0)).collect::<Vec<_>>()})
}

fn build(name: &str) -> Eval {
    let dir = std::env::temp_dir().join(format!("razor-ai-eval-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut p = Project::new("Eval");
    p.settings.cache_dir = dir.to_string_lossy().into_owned();
    let seq = p.active_sequence.unwrap();

    // Interview: speech with fillers and long pauses. (start, end, words)
    let script: &[(f64, f64, &str)] = &[
        (0.4, 3.6, "Hi I'm Dana and um I run the"),
        (3.6, 6.0, "coffee roastery down on Fifth Street."),
        (8.2, 11.8, "We started uh five years ago with one"),
        (11.8, 14.0, "tiny roaster in a garage."),
        (16.5, 20.5, "And you know, the hardest part was"),
        (20.5, 23.0, "finding beans we could trust."),
        (25.6, 29.4, "So um every bag we sell now is"),
        (29.4, 32.0, "traceable to the farm that grew it."),
        (34.8, 38.6, "Uh come by and try a cup, the"),
        (38.6, 42.5, "first one is on us. Dead air is gone."),
    ];
    let mut words = Vec::new();
    for (s, e, text) in script {
        let ws: Vec<&str> = text.split_whitespace().collect();
        let step = (e - s) / ws.len() as f64;
        for (i, w) in ws.iter().enumerate() {
            words.push(json!({"start": s + step * i as f64, "end": s + step * (i as f64 + 0.85), "text": w}));
        }
    }
    let pauses = vec![(6.0, 8.2), (14.0, 16.5), (23.0, 25.6), (32.0, 34.8), (42.5, 45.0)];
    let in_pause = |t: f64| pauses.iter().any(|(a, b)| t >= *a && t < *b);
    let mut iv = media(&p, &dir, "Interview.mp4", 45.0, true, true);
    analysis(&mut iv, AnalysisKind::Transcript, &dir, "interview.transcript.json", json!({"language": "en", "words": words}));
    analysis(&mut iv, AnalysisKind::Silences, &dir, "interview.silences.json", json!({"silences": pauses.iter().map(|(a, b)| json!({"start": a, "end": b})).collect::<Vec<_>>()}));
    analysis(&mut iv, AnalysisKind::Loudness, &dir, "interview.loudness.json", curve(45.0, |t| if in_pause(t) { -55.0 } else if (30.0..32.0).contains(&t) { -12.0 } else { -20.0 }));
    let interview = iv.id;
    p.media.push(iv);

    // Music bed at 100 bpm, chorus 40 to 80 s.
    let mut bed = media(&p, &dir, "Music Bed.wav", 120.0, false, true);
    let beats: Vec<f64> = (0..200).map(|i| 0.3 + i as f64 * 0.6).filter(|b| *b < 120.0).collect();
    analysis(&mut bed, AnalysisKind::Beats, &dir, "bed.beats.json", json!({"bpm": 100.0, "beats": beats, "downbeats": beats.iter().step_by(4).collect::<Vec<_>>()}));
    analysis(&mut bed, AnalysisKind::Loudness, &dir, "bed.loudness.json", curve(120.0, |t| if (40.0..80.0).contains(&t) { -9.0 } else { -16.0 }));
    // Background analysis finds the song's quiet bars too; tagging knows it's music.
    analysis(&mut bed, AnalysisKind::Silences, &dir, "bed.silences.json", json!({"silences": [{"start": 0.0, "end": 1.8}, {"start": 19.0, "end": 20.5}]}));
    bed.audio_role = Some(AudioRole::music());
    let bed_id = bed.id;
    p.media.push(bed);

    // B-roll (no sound). The coffee shot has two scene cuts inside it.
    let mut broll = Vec::new();
    for (name, len) in [("Broll Street.mp4", 8.0), ("Broll Hands.mp4", 6.0), ("Broll Coffee.mp4", 10.0), ("Broll Roaster.mp4", 7.0)] {
        let mut m = media(&p, &dir, name, len, true, false);
        if name.contains("Coffee") {
            analysis(&mut m, AnalysisKind::Scenes, &dir, "coffee.scenes.json", json!({"cuts": [3.2, 6.8]}));
        }
        broll.push(m.id);
        p.media.push(m);
    }

    // Podcast angles: A talks 0-10 and 20-30, B talks 10-20, the wide mic hears both softly.
    let mut angles = Vec::new();
    for (name, f) in [("Cam A.mp4", 0usize), ("Cam B.mp4", 1), ("Wide.mp4", 2)] {
        let mut m = media(&p, &dir, name, 30.0, true, true);
        let c = curve(30.0, move |t| {
            let a_talks = !(10.0..20.0).contains(&t);
            match f {
                0 => if a_talks { -18.0 } else { -50.0 },
                1 => if a_talks { -50.0 } else { -18.0 },
                _ => -35.0,
            }
        });
        analysis(&mut m, AnalysisKind::Loudness, &dir, &format!("angle{f}.loudness.json"), c);
        angles.push(m.id);
        p.media.push(m);
    }

    // A 16:9 edit on the default tracks: interview V1/A1, music A2, B-roll V2.
    {
        let st = &mut p.sequence_mut(seq).unwrap().settings;
        st.width = 1920;
        st.height = 1080;
    }
    let (v1, v2, a1, a2) = {
        let s = p.sequence(seq).unwrap();
        (s.video_tracks[0].id, s.video_tracks[1].id, s.audio_tracks[0].id, s.audio_tracks[1].id)
    };
    let talk = p.add_clip(seq, interview, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    let music = p.add_clip(seq, bed_id, Some(TimeRange::new(Time::ZERO, Time::from_secs(45.0))), Time::ZERO, None, Some(a2), PlaceMode::Overwrite).unwrap()[0];
    let mut b_items = Vec::new();
    for (m, at, len) in [(broll[0], 4.0, 4.0), (broll[1], 12.0, 4.0), (broll[2], 21.0, 9.0), (broll[3], 36.0, 5.0)] {
        let ids = p.add_clip(seq, m, Some(TimeRange::new(Time::ZERO, Time::from_secs(len))), Time::from_secs(at), Some(v2), None, PlaceMode::Overwrite).unwrap();
        b_items.push(ids[0]);
    }

    // Podcast sequence with the multicam clip.
    let podcast = p.add_sequence("Podcast", p.sequence(seq).unwrap().settings.clone());
    let mc = p.create_multicam("Podcast", angles.iter().map(|m| (*m, Time::ZERO)).collect()).unwrap();
    let (pv, pa) = {
        let s = p.sequence(podcast).unwrap();
        (s.video_tracks.first().map(|t| t.id), s.audio_tracks.first().map(|t| t.id))
    };
    let mci = p.add_multicam_clip(podcast, mc, None, Time::ZERO, pv, pa, 2, Some(2), PlaceMode::Overwrite).unwrap();
    let multicam_item = mci[0];
    p.active_sequence = Some(seq);
    p.validate().unwrap_or_else(|e| panic!("the generated project is invalid: {e:?}"));

    let mut levels = HashMap::new();
    levels.insert(interview, -14.0);
    levels.insert(bed_id, -26.0);
    for a in &angles {
        levels.insert(*a, -20.0);
    }
    let services = Arc::new(FakeServices { voice: Some(Arc::new(FakeVoice { runs: AtomicUsize::new(0) })), ..Default::default() });
    // Interview under clean light; B-roll under cool arena LEDs a stop under, sodium, green
    // fluorescent, and clean but bright.
    let mut lights = HashMap::new();
    lights.insert(interview, ([1.0f32, 1.0, 1.0], 1.1f32));
    for (m, l) in broll.iter().zip([([0.82f32, 1.0, 1.25], 0.45f32), ([1.6, 1.0, 0.3], 0.8), ([0.9, 1.1, 0.88], 0.9), ([1.0, 1.0, 1.0], 1.3)]) {
        lights.insert(*m, l);
    }
    let host = Arc::new(EvalHost { project: Mutex::new(p), history: Mutex::new(History::default()), services, levels, applied: Mutex::new(Vec::new()), lights });
    let ctx = Ctx::new(host.clone(), EditGate::default());
    Eval { host, ctx, seq, podcast, interview, bed: bed_id, broll, talk: (talk[0], talk[1]), music, b_items, multicam_item, dir, pauses }
}

// ---------------------------------------------------------------- helpers ----

impl Eval {
    fn call(&self, name: &str, args: J) -> J {
        let r = tools::call(&self.ctx, name, args.clone()).unwrap_or_else(|e| panic!("{name} {args} failed: {e}"));
        let t = r.text_content();
        serde_json::from_str(&t).unwrap_or(J::String(t))
    }
    fn fails(&self, name: &str, args: J) -> String {
        match tools::call(&self.ctx, name, args.clone()) {
            Ok(r) => panic!("{name} {args} should fail, got {}", r.text_content()),
            Err(e) => e,
        }
    }
    fn p(&self) -> Project {
        self.host.snap()
    }
    fn valid(&self) {
        let p = self.p();
        p.validate().unwrap_or_else(|e| panic!("project invalid: {e:?}"));
        for s in &p.sequences {
            let notes = p.smart_check(s.id);
            assert!(notes.is_empty(), "smart_check on {}: {notes:?}", s.name);
        }
    }
    fn s(&self) -> Sequence {
        self.p().sequence(self.seq).unwrap().clone()
    }
    fn duration(&self) -> f64 {
        self.s().duration().secs()
    }
}

fn id(x: impl std::fmt::Display) -> String {
    x.to_string()
}

fn near(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

const NEW_TOOLS: &[&str] = &[
    "list_templates",
    "add_template",
    "update_template",
    "list_voices",
    "generate_voiceover",
    "search_footage",
    "remove_silences_and_fillers",
    "remix_music",
    "cut_to_beat",
    "highlights_reel",
    "multicam_auto_switch",
    "trim_to_speech",
    "remove_gaps",
    "split_at_scene_cuts",
    "reframe_sequence",
    "reframe_clip",
    "mask_person",
    "mask_object",
    "normalize_loudness",
    "enhance_speech",
    "isolate_voice",
    "restyle_captions",
    "export_timeline",
];

// ---------------------------------------------------------------- evals ----

#[test]
fn tools_list_stays_compact() {
    let list = tools::mcp_tools();
    let bytes = serde_json::to_string(&json!({"tools": list})).unwrap().len();
    let new_bytes: usize = list.iter().filter(|t| NEW_TOOLS.contains(&t.name.as_ref())).map(|t| serde_json::to_string(t).unwrap().len()).sum();
    println!("tools/list: {} tools, {bytes} bytes ({} new tools, {new_bytes} bytes)", list.len(), NEW_TOOLS.len());
    for n in NEW_TOOLS {
        assert!(tools::find(n).is_some(), "{n} is missing");
    }
    // Was 34,534 bytes for 39 tools before these (43,129 for 62 after). The gap tools after
    // them have their own budget in eval_gaps.rs.
    assert!(new_bytes < 13_000, "new tools take {new_bytes} bytes");
    assert!(bytes < 64_000, "tools/list is {bytes} bytes");
}

#[test]
fn templates_add_and_update() {
    let e = build("templates");
    let all = e.call("list_templates", json!({}));
    let all = all.as_str().unwrap();
    assert!(all.lines().count() > 20, "{all}");
    assert!(all.contains("lower-third-glass") && all.contains("name="), "{all}");
    let lt = e.call("list_templates", json!({"query": "lower third"}));
    let lt = lt.as_str().unwrap();
    for id in ["lower-third-glass", "lower-third-jcut", "lower-third-tape"] {
        assert!(lt.contains(id), "{lt}");
    }
    assert!(!lt.contains("score-bug") && !lt.contains("credits-roll"), "{lt}");
    let one = e.call("list_templates", json!({"id": "lower-third-glass"}));
    assert_eq!(one["id"], "lower-third-glass");
    assert!(one["fields"].as_array().unwrap().iter().any(|f| f["id"] == "name"));

    e.host.begin("Ask AI: name plate");
    let r = e.call("add_template", json!({"template": "lower-third-glass", "at": 2.0, "duration": 4.0, "fields": {"name": "Dana Ruiz", "role": "Owner, Fifth Street Roasters", "accent": "#F2A93B"}}));
    assert!(e.host.commit());
    assert_eq!(r["fields"]["name"], "Dana Ruiz");
    assert_eq!(r["fields"]["role"], "Owner, Fifth Street Roasters");
    let items = r["items"].as_array().unwrap();
    assert!(!items.is_empty());
    // Above the interview and the B-roll (V1, V2).
    for it in items {
        let t = it["track"].as_str().unwrap();
        assert!(t != "V1" && t != "V2", "template landed on {t}");
        assert!(near(it["start"].as_f64().unwrap(), 2.0, 0.6), "{it}");
    }
    let first: ItemId = items[0]["id"].as_str().unwrap().parse().unwrap();
    let inst = e.p().template_instance(e.seq, first).expect("instance");
    assert_eq!(inst.template, "lower-third-glass");
    assert_eq!(inst.fields["name"], "Dana Ruiz");
    assert!(near(inst.end.secs(), 6.0, 0.05), "{:?}", inst.end);
    e.valid();

    let u = e.call("update_template", json!({"item": id(first), "fields": {"name": "Dana R. Ruiz", "_scale": 120}}));
    assert_eq!(u["fields"]["name"], "Dana R. Ruiz");
    assert_eq!(e.p().template_instance(e.seq, first).unwrap().fields["_scale"], "120");
    e.valid();

    assert!(e.fails("add_template", json!({"template": "nope", "at": 0})).contains("list_templates"));
    assert!(e.fails("add_template", json!({"template": "lower-third-glass", "at": 0, "fields": {"bogus": "x"}})).contains("no field bogus"));
    assert!(e.fails("update_template", json!({"item": id(e.talk.0), "fields": {"name": "x"}})).contains("not part of a template"));
}

#[test]
fn voiceover_is_placed_and_captioned() {
    let e = build("voice");
    let voices = e.call("list_voices", json!({}));
    assert!(voices.as_str().unwrap().contains("Heart"), "{voices}");

    let before = e.p().media.len();
    e.host.begin("Ask AI: voiceover");
    let text = "Fifth Street Roasters. Small batches, roasted every morning.";
    let r = e.call("generate_voiceover", json!({"text": text, "voice": "Heart", "at": 50.0, "captions": "highlight"}));
    assert!(e.host.commit());
    let p = e.p();
    assert_eq!(p.media.len(), before + 1);
    let m: MediaId = r["media"].as_str().unwrap().parse().unwrap();
    let mi = p.media(m).unwrap();
    assert!(mi.analysis_done(AnalysisKind::Transcript).is_some(), "voiceover transcript recorded");
    assert_eq!(r["words"], 8);
    // Placed at 50 s on an audio track, as long as the clip.
    let items = r["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert!(near(items[0]["start"].as_f64().unwrap(), 50.0, 0.04));
    assert!(near(items[0]["end"].as_f64().unwrap() - 50.0, r["duration"].as_f64().unwrap(), 0.04));
    // Captioned with the highlight look.
    let ct = r["caption_track"].as_str().unwrap();
    let s = e.s();
    let track = s.captions.iter().find(|c| c.id.to_string() == ct).expect("caption track");
    assert_eq!(track.look, CaptionLook::Highlight);
    assert!(track.highlight.is_some() && track.style.uppercase);
    let said: Vec<String> = track.cues.iter().flat_map(|c| c.words.iter().map(|w| w.text.clone())).collect();
    assert_eq!(said.len(), 8, "{said:?}");
    assert!(track.cues.iter().all(|c| c.start.secs() >= 49.99), "cues are in timeline time");
    e.valid();
    // The transcript tool now reads the voiceover like any recording.
    let tr = e.call("transcript", json!({"start": 49.0}));
    assert!(tr.to_string().contains("Roasters"), "{tr}");

    // Same script again comes from the cache: no second helper run.
    let runs = |e: &Eval| e.host.services.voice.as_ref().unwrap().runs.load(Ordering::SeqCst);
    assert_eq!(runs(&e), 1);
    e.call("generate_voiceover", json!({"text": text, "voice": "Heart", "at": 60.0, "captions": "word_pop"}));
    assert_eq!(runs(&e), 1);
    let s = e.s();
    let wp = s.captions.iter().find(|c| c.look == CaptionLook::WordPop).expect("word pop track");
    assert!(wp.cues.iter().all(|c| c.text.split_whitespace().count() == 1), "word_pop is one word per cue");
    e.valid();
    assert!(e.fails("generate_voiceover", json!({"text": "hi", "voice": "Nobody", "at": 0})).contains("list_voices"));
}

#[test]
fn search_footage_finds_what_is_said() {
    let e = build("search");
    let r = e.call("search_footage", json!({"query": "\"coffee roastery\""}));
    let hits = r["results"].as_array().unwrap();
    assert!(!hits.is_empty(), "{r}");
    assert_eq!(hits[0]["media"], id(e.interview));
    assert_eq!(hits[0]["why"], "said");
    assert!(near(hits[0]["start"].as_f64().unwrap(), 3.6, 1.5), "{r}");
    assert_eq!(r["searched"]["with_transcript"], 1);
    assert!(e.fails("search_footage", json!({"query": " "})).contains("empty"));
}

#[test]
fn silences_and_fillers_dry_run_then_cut() {
    let e = build("silences");
    let before = e.duration();
    let dry = e.call("remove_silences_and_fillers", json!({"dry_run": true}));
    assert_eq!(dry["dry_run"], true);
    assert!(near(e.duration(), before, 1e-9), "a dry run changes nothing");
    assert!(dry["fillers"].as_u64().unwrap() >= 4, "{dry}");
    assert!(dry["silences"].as_u64().unwrap() >= 4, "{dry}");
    let fw = &dry["filler_words"];
    assert!(fw.get("um").is_some() && fw.get("uh").is_some(), "{dry}");
    let removed = dry["removed_seconds"].as_f64().unwrap();
    // The planted pauses total 12.8 s; padding keeps a breath on each side of each.
    let planted: f64 = e.pauses.iter().map(|(a, b)| b - a).sum();
    assert!(removed > planted * 0.6 && removed < planted + 3.0, "removed {removed} of {planted}");

    e.host.begin("Ask AI: tighten");
    let r = e.call("remove_silences_and_fillers", json!({}));
    assert!(e.host.commit());
    assert!(near(r["removed_seconds"].as_f64().unwrap(), removed, 0.05), "{r} vs {dry}");
    assert!(near(e.duration(), before - removed, 0.05), "{} vs {}", e.duration(), before - removed);
    // The fillers are gone from what's said on the timeline, every other word is still there.
    let tr = e.call("transcript", json!({"words": true})).to_string().to_lowercase();
    for f in [" um", " uh"] {
        assert!(!tr.contains(&format!("{f}\\n")) && !tr.contains(&format!("{f} ")), "{f} still in {tr}");
    }
    for w in ["dana", "roastery", "garage", "traceable", "cup"] {
        assert!(tr.contains(w), "{w} was cut: {tr}");
    }
    // No pause over a second is left between words.
    let s = e.s();
    let p = e.p();
    let iv = s.audio_tracks[0].items.iter().filter(|i| i.media() == Some(e.interview)).count();
    assert!(iv > 5, "the interview was cut into pieces");
    let dry2 = e.call("remove_silences_and_fillers", json!({"dry_run": true, "fillers": false, "aggressiveness": "gentle"}));
    assert_eq!(dry2["silences"], 0, "no long silence left: {dry2}");
    // The B-roll moved with it (ripple on every track): the last shot (36 s, after every
    // planted pause but the last) starts earlier by exactly the time cut before it.
    let ranges: Vec<(f64, f64)> = dry["ranges"].as_array().unwrap().iter().map(|r| (r[0].as_f64().unwrap(), r[1].as_f64().unwrap())).collect();
    // The song's quiet bars are not dead air.
    assert!(ranges.iter().all(|r| r.1 <= 0.0 + 1e-9 || r.0 >= 1.8 || r.1 <= 0.4), "cut the music's intro: {ranges:?}");
    assert!(!ranges.iter().any(|r| r.0 < 20.5 && r.1 > 19.0), "cut the music's quiet bar: {ranges:?}");
    let cut_before: f64 = ranges.iter().filter(|r| r.1 <= 36.0).map(|r| r.1 - r.0).sum();
    assert!(ranges.iter().all(|r| r.1 <= 36.0 || r.0 >= 41.0), "nothing is cut inside the last shot: {ranges:?}");
    let last = p.sequence(e.seq).unwrap().item(e.b_items[3]).unwrap();
    assert!(near(last.start.secs(), 36.0 - cut_before, 0.04), "{} vs {}", last.start.secs(), 36.0 - cut_before);
    // The music bed stays under the speech: as long as the interview again.
    let a2_end = s.audio_tracks[1].items.iter().map(|i| i.end().secs()).fold(0.0, f64::max);
    assert!(near(a2_end, before - removed, 0.05), "music ends at {a2_end}");
    e.valid();
    // One undo takes the whole cut back.
    assert!(e.host.undo());
    assert!(near(e.duration(), before, 1e-6));
}

#[test]
fn music_remix_hits_the_length() {
    let e = build("remix");
    let r = e.call("remix_music", json!({"item": id(e.music), "target_seconds": 30.0}));
    let s = e.s();
    let a2 = &s.audio_tracks[1];
    let pieces: Vec<&Item> = a2.items.iter().filter(|i| i.media() == Some(e.bed)).collect();
    assert!(pieces.len() >= 2, "remix is made of pieces: {r}");
    let start = pieces.first().unwrap().start.secs();
    let end = pieces.iter().map(|i| i.end().secs()).fold(0.0, f64::max);
    assert!(near(start, 0.0, 1e-6));
    // Whole bars of 2.4 s: within half a bar of the target, and it says by how much.
    assert!(near(end - start, 30.0, 1.25), "remix runs {} s: {r}", end - start);
    assert!(near(r["duration"].as_f64().unwrap(), end - start, 0.04));
    assert!(near(r["off_by"].as_f64().unwrap(), end - start - 30.0, 0.04), "{r}");
    // Joins are crossfaded.
    assert!(!a2.transitions.is_empty(), "no crossfade on the remix joins");
    assert!(s.item(e.music).is_none() || pieces.len() > 1);
    e.valid();
    assert!(e.fails("remix_music", json!({"item": id(e.talk.1), "target_seconds": 20})).contains("beat analysis"));
}

#[test]
fn cut_to_beat_montage_and_snap() {
    let e = build("beat");
    let beat_times: Vec<f64> = (0..200).map(|i| 0.3 + i as f64 * 0.6).collect();
    let on_beat = |t: f64| beat_times.iter().any(|b| near(*b, t, 0.034));
    let refs: Vec<String> = e.b_items.iter().map(|i| id(*i)).collect();
    let r = e.call("cut_to_beat", json!({"items": refs, "every_n_beats": 2}));
    let s = e.s();
    // The originals are replaced by shots on V2, each starting on a beat (after the first).
    for b in &e.b_items {
        assert!(s.item(*b).is_none(), "original {b} stays");
    }
    let shots: Vec<&Item> = s.video_tracks[1].items.iter().collect();
    assert!(shots.len() >= 6, "{} shots: {r}", shots.len());
    assert!(near(shots[0].start.secs(), 4.0, 0.04), "montage starts where the first clip was");
    for sh in shots.iter().skip(1) {
        assert!(on_beat(sh.start.secs()), "shot at {} is off the beat", sh.start.secs());
        assert!(near(sh.duration.secs(), 1.2, 0.04) || sh.end() == shots.last().unwrap().end(), "2 beats at 100 bpm is 1.2 s, got {}", sh.duration.secs());
    }
    e.valid();

    // Snap mode: cuts on V1 after a split at 10.1 s roll onto the beat at 10.5.
    let e = build("snap");
    e.call("split", json!({"at": 10.1, "tracks": ["V1", "A1"]}));
    let r = e.call("cut_to_beat", json!({"track": "V1"}));
    let s = e.s();
    let cut = s.video_tracks[0].items[1].start.secs();
    assert!(on_beat(cut), "cut at {cut}: {r}");
    // The linked sound cut moved with it.
    assert!(near(s.audio_tracks[0].items[1].start.secs(), cut, 1e-6));
    e.valid();
}

#[test]
fn highlights_reel_is_assembled() {
    let e = build("highlights");
    let end = e.duration();
    let r = e.call("highlights_reel", json!({"sources": [id(e.talk.0), id(e.broll[2])], "target_seconds": 12.0, "order": "hook_first", "keywords": ["traceable"]}));
    let picks = r["picks"].as_array().unwrap();
    assert!(!picks.is_empty(), "{r}");
    // The reel lands after everything on V1/A1, about as long as asked.
    let s = e.s();
    let reel: Vec<&Item> = s.video_tracks[0].items.iter().filter(|i| i.start.secs() >= end - 1e-6).collect();
    assert_eq!(reel.len(), picks.len());
    let len: f64 = reel.iter().map(|i| i.duration.secs()).sum();
    assert!(len > 6.0 && len <= 12.5, "reel is {len} s");
    // The keyword moment ("traceable", about 29.4 s in the interview) is the hook.
    let src = picks[0]["source"].as_array().unwrap();
    assert!(src[0].as_f64().unwrap() <= 30.0 && src[1].as_f64().unwrap() >= 29.0, "hook {picks:?}");
    e.valid();
}

#[test]
fn multicam_switches_to_the_speaker() {
    let e = build("multicam");
    let r = e.call("multicam_auto_switch", json!({"item": id(e.multicam_item)}));
    let p = e.p();
    let s = p.sequence(e.podcast).unwrap();
    let angle_at = |t: f64| {
        s.video_tracks[0].items.iter().find(|i| i.start.secs() <= t && i.end().secs() > t).and_then(|i| match &i.kind {
            ItemKind::Multicam { angle, .. } => Some(*angle),
            _ => None,
        })
    };
    assert!(s.video_tracks[0].items.len() >= 3, "{r}");
    // Opens wide, then A (0-10), B (10-20), A (20-30); a long turn gets a reaction shot of
    // the listener in the middle, so check away from those.
    assert_eq!(angle_at(0.5), Some(2), "opens on the wide: {r}");
    assert_eq!(angle_at(6.0), Some(0), "{r}");
    assert_eq!(angle_at(12.0), Some(1), "{r}");
    assert_eq!(angle_at(18.0), Some(1), "{r}");
    assert_eq!(angle_at(22.0), Some(0), "{r}");
    assert_eq!(angle_at(28.0), Some(0), "{r}");
    e.valid();
    assert!(e.fails("multicam_auto_switch", json!({"item": id(e.talk.0)})).contains("not a multicam"));
}

#[test]
fn cleanup_tools() {
    // trim_to_speech: the interview's head (0.4 s) and tail (2.5 s of air) go.
    let e = build("cleanup");
    let before = e.duration();
    let r = e.call("trim_to_speech", json!({"items": [id(e.talk.0)], "padding": 0.2}));
    let p = e.p();
    let s = p.sequence(e.seq).unwrap();
    let it = s.item(e.talk.0).unwrap();
    assert!(near(it.source_in().unwrap().secs(), 0.2, 0.04), "{r}");
    assert!(near(it.duration.secs(), 42.4 + 0.2 - 0.2, 0.3), "{} {r}", it.duration.secs());
    assert!(e.duration() <= before);
    e.valid();

    // remove_gaps: lift a B-roll clip and close nothing on V2 alone (other tracks hold it),
    // then lift the whole 10-12 s of every track and close it.
    let e = build("gaps");
    e.call("delete", json!({"items": [id(e.b_items[1])]}));
    let r = e.call("remove_gaps", json!({"tracks": ["V2"], "min_gap": 0.5}));
    assert!(r["did"].as_str().unwrap().contains("closed"), "{r}");
    let s = e.s();
    let v2: Vec<f64> = s.video_tracks[1].items.iter().map(|i| i.start.secs()).collect();
    assert!(near(v2[0], 0.0, 1e-6) && near(v2[1], 4.0, 1e-6), "V2 closed up: {v2:?}");
    e.valid();

    // split_at_scene_cuts: the coffee shot (21 s on the timeline, cuts at 3.2 and 6.8 inside).
    let e = build("scenes");
    let r = e.call("split_at_scene_cuts", json!({}));
    let s = e.s();
    let starts: Vec<f64> = s.video_tracks[1].items.iter().map(|i| i.start.secs()).collect();
    assert!(starts.iter().any(|t| near(*t, 24.2, 0.04)) && starts.iter().any(|t| near(*t, 27.8, 0.04)), "{starts:?} {r}");
    e.valid();
}

#[test]
fn reframe_sequence_and_clip() {
    let e = build("reframe");
    let r = e.call("reframe_sequence", json!({"aspect": "9:16", "mode": "follow"}));
    let p = e.p();
    let new: SequenceId = r["sequence"].as_str().unwrap().parse().unwrap();
    assert_eq!(p.active_sequence, Some(new));
    let s = p.sequence(new).unwrap();
    assert_eq!((s.settings.width, s.settings.height), (1080, 1920));
    // The original is untouched.
    assert_eq!(p.sequence(e.seq).unwrap().settings.width, 1920);
    // The interview copy follows its subject: animated position.
    let it = s.video_tracks[0].items.iter().find(|i| i.media() == Some(e.interview)).unwrap();
    let pos = it.effect("razor.transform").unwrap().param("position").unwrap();
    assert!(pos.animated(), "position keys on the reframed clip");
    let xs: Vec<f64> = pos.keys.iter().map(|k| match &k.v {
        Value::Vec2([x, _]) => *x,
        _ => 0.5,
    }).collect();
    assert!(xs.first().unwrap() > xs.last().unwrap(), "the crop pans right as the subject walks right: {xs:?}");
    // Subject detection ran once per file and was recorded as the media's analysis.
    assert_eq!(e.host.services.detections.load(Ordering::SeqCst), 5);
    assert!(p.media(e.interview).unwrap().analysis_done(AnalysisKind::Subject).is_some());
    e.valid();

    // reframe_clip on a 1:1 canvas change.
    let e = build("reframe-clip");
    let r = e.call("reframe_clip", json!({"item": id(e.talk.0), "aspect": "1:1", "mode": "tripod"}));
    assert_eq!(r["canvas"], json!([1080, 1080]));
    let s = e.s();
    assert_eq!((s.settings.width, s.settings.height), (1080, 1080));
    assert!(s.item(e.talk.0).unwrap().effect("razor.transform").unwrap().param("position").is_some());
    e.valid();
    assert!(e.fails("reframe_sequence", json!({"aspect": "wat"})).contains("9:16"));
}

#[test]
fn ai_masks() {
    let e = build("masks");
    // Default: the person cut out through the clip's opacity, from the audio side too.
    let r = e.call("mask_person", json!({"item": id(e.talk.1)}));
    let s = e.s();
    let it = s.item(e.talk.0).unwrap();
    let op = it.effect("razor.opacity").unwrap();
    assert_eq!(r["effect"], id(op.id));
    let sh = &op.mask.as_ref().unwrap().shapes[0];
    assert_eq!(sh.kind, MaskKind::Matte);
    assert_eq!(sh.matte_prompt.as_ref().unwrap().kind, MatteKind::Person);
    assert!(sh.matte.as_ref().unwrap().contains("fake-0"));
    e.valid();

    // Object: blur everything but the cup the points are on.
    let r = e.call("mask_object", json!({"item": id(e.b_items[2]), "at": 22.0, "points": [[0.5, 0.6]], "exclude": [[0.1, 0.1]], "effect": "razor.blur.gaussian", "invert": true}));
    let s = e.s();
    let it = s.item(e.b_items[2]).unwrap();
    let eff: EffectId = r["effect"].as_str().unwrap().parse().unwrap();
    let blur = it.effects.iter().find(|x| x.id == eff).unwrap();
    assert_eq!(blur.kind, "razor.blur.gaussian");
    let sh = &blur.mask.as_ref().unwrap().shapes[0];
    assert!(sh.invert);
    let pr = sh.matte_prompt.as_ref().unwrap();
    assert_eq!((pr.kind, pr.points.len()), (MatteKind::Object, 2));
    // The click frame is in source time: 1 s into the clip.
    assert!(near(pr.frame.secs(), 1.0, 0.04), "{:?}", pr.frame);
    assert_eq!(e.host.services.mattes.lock().unwrap().len(), 2);
    e.valid();
    assert!(e.fails("mask_object", json!({"item": id(e.b_items[2]), "at": 2.0, "points": [[0.5, 0.5]]})).contains("outside"));
    assert!(e.fails("mask_person", json!({"item": id(e.music)})).contains("no picture"));
}

#[test]
fn loudness_enhance_and_isolate() {
    let e = build("audio");
    // Interview tone at -14 dBFS peak, bed at -26: measured, then the master brings it to -16.
    let r = e.call("normalize_loudness", json!({"target_lufs": -16.0}));
    let measured = r["measured_lufs"].as_f64().unwrap();
    assert!(measured.is_finite() && measured > -30.0 && measured < -5.0, "{r}");
    let master = e.s().master_volume_db as f64;
    assert!(near(master, r["master_db"].as_f64().unwrap(), 1e-3));
    assert!(near(master, -16.0 - measured, 0.01) || r.get("note").is_some(), "{r}");
    // Measuring again lands on the target: the gain is applied to the mix.
    let again = e.call("normalize_loudness", json!({"target_lufs": -16.0}));
    assert!(near(again["measured_lufs"].as_f64().unwrap(), -16.0, 0.3), "{again}");
    assert!(near(again["gain_db"].as_f64().unwrap(), 0.0, 0.3), "{again}");
    e.valid();
    // Past what the peaks allow (a -9 dBTP ceiling with a -5 LUFS target): a master limiter
    // makes up the rest, the fader goes to 0, and measuring again finds it louder than the
    // fader alone could get it, with the ceiling kept.
    let r = e.call("normalize_loudness", json!({"target_lufs": -5.0, "true_peak": -9.0}));
    assert!(r["limiter"].is_string(), "{r}");
    let lim = e.s().master_effects.iter().find(|x| x.kind == "razor.audio.limiter").expect("limiter on the master").clone();
    assert!(lim.param("input").unwrap().value.f() > 0.0);
    assert_eq!(lim.param("ceiling").unwrap().value.f(), -9.0);
    assert_eq!(e.s().master_volume_db, 0.0);
    let check = e.call("normalize_loudness", json!({"target_lufs": -5.0, "true_peak": -9.0, "limit": false}));
    assert!(check["true_peak_db"].as_f64().unwrap() <= -8.8, "{check}");
    assert!(near(check["measured_lufs"].as_f64().unwrap(), r["reached_lufs"].as_f64().unwrap(), 0.5), "{r} {check}");
    assert!(check["measured_lufs"].as_f64().unwrap() > -10.5, "louder than the fader alone: {check}");
    // A second run reuses that limiter.
    e.call("normalize_loudness", json!({"target_lufs": -5.0, "true_peak": -9.0}));
    assert_eq!(e.s().master_effects.iter().filter(|x| x.kind == "razor.audio.limiter").count(), 1);
    e.valid();

    let r = e.call("enhance_speech", json!({"items": [id(e.talk.0)], "strength": 65}));
    let it = e.s().item(e.talk.1).unwrap().clone();
    let en = it.effect("razor.audio.enhance_speech").expect("enhance on the sound");
    assert_eq!(en.param("strength").unwrap().value.f(), 65.0);
    assert!(r["render"].as_str().unwrap().contains("queued"), "{r}");
    // razor-enhance's planner saw the new effect and wants blocks rendered.
    assert!(*e.host.services.ai_audio_needs.lock().unwrap().last().unwrap() > 0);
    // Running it again reuses the effect.
    e.call("enhance_speech", json!({"items": [id(e.talk.1)], "strength": 90}));
    let it = e.s().item(e.talk.1).unwrap().clone();
    assert_eq!(it.effects.iter().filter(|x| x.kind == "razor.audio.enhance_speech").count(), 1);

    e.call("isolate_voice", json!({"items": [id(e.music)], "voice_db": -96, "background_db": 0, "quality": "best"}));
    let it = e.s().item(e.music).unwrap().clone();
    let iso = it.effect("razor.audio.isolate_voice").unwrap();
    assert_eq!(iso.param("voice").unwrap().value.f(), -96.0);
    assert_eq!(iso.param("background").unwrap().value.f(), 0.0);
    assert_eq!(iso.param("quality").unwrap().value, Value::Choice("best".into()));
    e.valid();
    assert!(e.fails("enhance_speech", json!({"items": [id(e.b_items[0])]})).contains("sound"));
}

#[test]
fn captions_and_restyle() {
    let e = build("captions");
    let r = e.call("add_captions", json!({"look": "subtitle"}));
    let n0 = r["cues"].as_u64().unwrap();
    assert!(n0 >= 8, "{r}");
    let s = e.s();
    assert_eq!(s.captions.len(), 1);
    let words: usize = s.captions[0].cues.iter().map(|c| c.words.len()).sum();
    e.valid();

    let r = e.call("restyle_captions", json!({"look": "word_pop", "color": "#ffffff", "size": 96, "position": [0.5, 0.7]}));
    let s = e.s();
    let t = &s.captions[0];
    assert_eq!(t.look, CaptionLook::WordPop);
    assert_eq!(t.cues.len(), words, "word_pop is one cue per word: {r}");
    assert!(t.cues.iter().all(|c| c.text.split_whitespace().count() == 1));
    assert_eq!((t.style.size, t.style.uppercase, t.position), (96.0, true, [0.5, 0.7]));
    e.valid();
    let r = e.call("restyle_captions", json!({"track": "Captions", "burn_in": false, "highlight_color": "#ff3b30"}));
    let t = &e.s().captions[0];
    assert!(!t.burn_in && t.highlight == Rgba::hex("#ff3b30"), "{r}");
    assert!(e.fails("restyle_captions", json!({"track": "Nope"})).contains("no caption track"));
}

#[test]
fn export_every_format() {
    let e = build("export");
    e.call("add_captions", json!({}));
    for (fmt, needle) in [("fcpxml", "<fcpxml"), ("edl", "FCM:"), ("otio", "OTIO_SCHEMA"), ("xmeml", "<xmeml"), ("srt", "-->"), ("vtt", "WEBVTT")] {
        let r = e.call("export_timeline", json!({"format": fmt}));
        let path = PathBuf::from(r["path"].as_str().unwrap());
        assert!(path.starts_with(&e.dir), "{r}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(needle), "{fmt} export: {}", &text[..text.len().min(300)]);
        assert_eq!(r["bytes"].as_u64().unwrap() as usize, text.len());
    }
    // A path without an extension gets the format's.
    let r = e.call("export_timeline", json!({"format": "srt", "path": e.dir.join("Out").join("reel").to_string_lossy()}));
    assert!(r["path"].as_str().unwrap().ends_with("reel.srt"), "{r}");
    // Exporting is not an edit.
    assert!(e.host.applied.lock().unwrap().len() == 1);
    let e = build("export-empty");
    assert!(e.fails("export_timeline", json!({"format": "srt"})).contains("no captions"));
}

#[test]
fn dry_runs_stay_out_of_batches() {
    let e = build("batch");
    let err = e.fails("batch", json!({"calls": [{"tool": "remove_silences_and_fillers", "args": {"dry_run": true}}]}));
    assert!(err.contains("dry run"), "{err}");
    let before = e.duration();
    let r = e.call("batch", json!({"calls": [
        {"tool": "remove_silences_and_fillers", "args": {"aggressiveness": "gentle", "fillers": false}},
        {"tool": "remove_gaps", "args": {}}
    ]}));
    assert!(e.duration() < before - 5.0, "{r}");
    e.valid();

    // Later calls plan from what earlier calls did: lift a B-roll shot, then close V2 up.
    let e = build("batch-live");
    e.call("batch", json!({"calls": [
        {"tool": "delete", "args": {"items": [id(e.b_items[1])]}},
        {"tool": "remove_gaps", "args": {"tracks": ["V2"], "min_gap": 0.5}}
    ]}));
    let starts: Vec<f64> = e.s().video_tracks[1].items.iter().map(|i| i.start.secs()).collect();
    assert_eq!(starts.len(), 3);
    assert!(near(starts[0], 0.0, 1e-6) && near(starts[1], 4.0, 1e-6) && near(starts[2], 13.0, 1e-6), "{starts:?}");
    e.valid();
}

#[test]
fn panel_summaries() {
    let sum = |n: &str, v: J| tools::summarize_call(n, &v);
    assert_eq!(sum("mcp__razor__remove_silences_and_fillers", json!({"dry_run": true})), "preview cuts of silences and fillers");
    assert_eq!(sum("remove_silences_and_fillers", json!({"items": ["c1"]})), "cut silences and fillers in 1 items");
    assert_eq!(sum("add_template", json!({"template": "lower-third-glass", "at": 2.0})), "template lower-third-glass at 2.00s");
    assert_eq!(sum("remix_music", json!({"item": "c4", "target_seconds": 30})), "remix c4 to 30.00s");
    assert_eq!(sum("cut_to_beat", json!({})), "snap cuts to the beat");
    assert_eq!(sum("reframe_sequence", json!({"aspect": "9:16"})), "reframe to 9:16");
    assert_eq!(sum("mask_person", json!({"item": "c9"})), "mask person c9");
    assert_eq!(sum("export_timeline", json!({"format": "fcpxml"})), "export fcpxml");
    assert_eq!(sum("normalize_loudness", json!({})), "normalize to -14 LUFS");
}

#[test]
fn auto_duck_by_speech_level() {
    // The tone provider makes the interview audible from 0 to 45 s, pauses included, so level
    // detection ducks straight through the pauses that transcript ducking leaves alone.
    let e = build("ducklevel");
    let before = e.p();
    e.host.begin("Ask AI: duck");
    let r = e.call("duck_music", json!({"music": [id(e.music)], "detect": "level", "threshold_db": -40}));
    assert!(e.host.commit());
    e.valid();
    assert!(r["did"].as_str().unwrap().contains("speech level"), "{r}");
    let lvl = e.s().item(e.music).unwrap().effect("razor.volume").unwrap().param("level").unwrap().clone();
    let at = |t: f64| lvl.eval(Time::from_secs(t)).f();
    assert_eq!(at(7.0), -12.0, "ducked through a pause: the mic is still live");
    assert_eq!(at(30.0), -12.0);
    assert!(e.host.undo());
    assert_eq!(e.p().sequence(e.seq), before.sequence(e.seq), "one undo restores the sequence");
}

#[test]
fn one_message_is_one_undo_step() {
    // A whole "make me a reel" message: tighten, caption, name plate, remix, normalize.
    let e = build("message");
    let before = e.p();
    e.host.begin("Ask AI: make it a reel");
    e.call("remove_silences_and_fillers", json!({"aggressiveness": "tight"}));
    e.call("add_captions", json!({"look": "highlight"}));
    e.call("add_template", json!({"template": "lower-third-jcut", "at": 1.0, "fields": {"name": "Dana Ruiz"}}));
    let len = e.duration();
    e.call("remix_music", json!({"item": id(e.music), "target_seconds": len.min(30.0)}));
    e.call("normalize_loudness", json!({}));
    assert!(e.host.commit());
    e.valid();
    assert!(e.host.undo());
    let after = e.p();
    assert_eq!(after.sequence(e.seq), before.sequence(e.seq), "one undo restores the sequence");
}

// ---------------------------------------------------------------- color ----

fn basic(e: &Eval, item: ItemId) -> Option<razor_color::auto::BasicParams> {
    e.p().sequence(e.seq).unwrap().item(item).unwrap().effect("razor.color.basic").map(razor_color::auto::BasicParams::of_effect)
}

#[test]
fn auto_color_fixes_a_cool_dark_arena_clip() {
    let e = build("autocolor");
    let clip = e.b_items[0];
    // A dry run reports and changes nothing.
    let before = e.p();
    let r = e.call("auto_color", json!({"items": [id(clip)], "dry_run": true}));
    assert_eq!(r["dry_run"], true);
    assert!(e.p() == before);
    let g = &r["grades"][0];
    println!("auto_color dry run: {g}");
    assert!(g["basic"]["temperature"].as_f64().unwrap() > 10.0, "a blue cast is warmed: {g}");
    assert!(g["basic"]["exposure"].as_f64().unwrap() > 0.5, "a dark clip is brought up: {g}");
    assert!(g["before"]["cast"].as_f64().unwrap() > 0.02 && g["after"]["cast"].as_f64().unwrap() < 0.012, "{g}");
    assert!(g["after"]["white"].as_f64().unwrap() > 0.88, "{g}");

    e.host.begin("Ask AI: auto color");
    let r = e.call("auto_color", json!({"items": [id(clip), id(e.b_items[1])], "at": 5.0}));
    assert!(e.host.commit());
    assert_eq!(r["grades"].as_array().unwrap().len(), 2);
    let b = basic(&e, clip).expect("Basic Correction on the clip");
    assert!(b.temperature > 10.0 && b.exposure > 0.5, "{b:?}");
    // Sodium: corrected as far as the slider goes, said so, not boosted.
    let sodium = basic(&e, e.b_items[1]).unwrap();
    assert!(sodium.temperature <= -80.0 && sodium.saturation <= 100.0, "{sodium:?}");
    assert!(r["grades"][1]["notes"].to_string().contains("warm"), "{r}");
    e.valid();
    // One undo step takes both back.
    assert!(e.host.undo());
    assert!(basic(&e, clip).is_none() && basic(&e, e.b_items[1]).is_none());

    // Things that can't be measured say why.
    assert!(e.fails("auto_color", json!({"items": [id(e.talk.1)]})).contains("video track"));
    assert!(e.fails("auto_color", json!({"items": []})).contains("items"));
}

#[test]
fn match_color_shot_matches_the_reel_to_the_interview() {
    let e = build("matchcolor");
    e.host.begin("Ask AI: match the b-roll to the interview");
    let r = e.call("match_color", json!({"reference": id(e.talk.0), "all": true}));
    assert!(e.host.commit());
    let grades = r["grades"].as_array().unwrap();
    assert_eq!(grades.len(), 4, "every B-roll clip, not the interview itself: {r}");
    let s = e.s();
    assert!(s.item(e.talk.0).unwrap().effect("razor.color.basic").is_none(), "the reference is left alone");
    for g in grades {
        println!("match_color: {g}");
        let (b, a) = (&g["before"], &g["after"]);
        assert!(a["cast"].as_f64().unwrap() < 0.015, "{g}");
        assert!((a["median"].as_f64().unwrap() - grades[3]["after"]["median"].as_f64().unwrap()).abs() < 0.08, "brightness lines up: {g}");
        let _ = b;
    }
    // The dark clip came up, the bright one went down.
    assert!(basic(&e, e.b_items[0]).unwrap().exposure > 0.5);
    assert!(basic(&e, e.b_items[3]).unwrap().exposure < 0.0);
    e.valid();
    assert!(e.host.undo());
    assert!(e.b_items.iter().all(|i| basic(&e, *i).is_none()));

    // One clip to a still in the bin works too; a bad reference fails cleanly.
    e.host.begin("Ask AI: match to a still");
    e.call("match_color", json!({"items": [id(e.b_items[2])], "reference": id(e.interview)}));
    assert!(e.host.commit());
    assert!(basic(&e, e.b_items[2]).is_some());
    assert!(e.fails("match_color", json!({"items": [id(e.b_items[2])], "reference": "c99999"})).contains("c99999"));
    assert!(e.fails("match_color", json!({"reference": id(e.talk.0)})).contains("all"));
}
