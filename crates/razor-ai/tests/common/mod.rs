//! Test fixtures: a fake EditorHost over a generated project with two talking clips (a
//! transcript with filler words and pauses, a silence file for one of them), a music file
//! with beats, and a tiny PNG encoder for synthetic `look` frames.
#![allow(dead_code)]

use razor_ai::{Applied, EditFn, EditorHost, RenderedFrame};
use razor_core::ops::PlaceMode;
use razor_core::*;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct FakeHost {
    pub project: Mutex<Project>,
    pub history: Mutex<History>,
    pub applied: Mutex<Vec<Applied>>,
    pub renders: Mutex<Vec<(SequenceId, Vec<Time>, u32)>>,
}

impl FakeHost {
    pub fn new(p: Project) -> Arc<FakeHost> {
        Arc::new(FakeHost { project: Mutex::new(p), history: Mutex::new(History::default()), applied: Mutex::new(Vec::new()), renders: Mutex::new(Vec::new()) })
    }
    /// What the app does when a message starts / finishes / is stopped.
    pub fn begin(&self, label: &str) {
        let p = self.project.lock().unwrap();
        self.history.lock().unwrap().begin(label, &p);
    }
    pub fn commit(&self) -> bool {
        let mut p = self.project.lock().unwrap();
        self.history.lock().unwrap().commit(&mut p)
    }
    pub fn abort(&self) {
        let mut p = self.project.lock().unwrap();
        self.history.lock().unwrap().abort(&mut p);
    }
    pub fn undo(&self) -> bool {
        let mut p = self.project.lock().unwrap();
        self.history.lock().unwrap().undo(&mut p)
    }
    pub fn snapshot(&self) -> Project {
        self.project.lock().unwrap().clone()
    }
    pub fn duration(&self) -> f64 {
        let p = self.project.lock().unwrap();
        p.active().unwrap().duration().secs()
    }
}

impl EditorHost for FakeHost {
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
    fn render_frames(&self, seq: SequenceId, times: &[Time], width: u32) -> Result<Vec<RenderedFrame>, String> {
        let p = self.project.lock().unwrap();
        self.renders.lock().unwrap().push((seq, times.to_vec(), width));
        let s = p.sequence(seq).ok_or("no sequence")?;
        let height = ((width as u64 * s.settings.height as u64) / s.settings.width as u64).max(1) as u32;
        let mut out = Vec::new();
        for &t in times {
            let g = resolve_frame(&p, seq, t).ok_or("resolve failed")?;
            out.push(RenderedFrame { time: t, mime: "image/png".into(), data: synthetic_frame(&g, width, height) });
        }
        Ok(out)
    }
}

/// A frame that shows which items are visible: each layer paints a band in a color derived
/// from its item id (bottom layer fills the frame, titles a box in the middle), plus a white
/// progress bar for the time.
pub fn synthetic_frame(g: &FrameGraph, w: u32, h: u32) -> Vec<u8> {
    let mut px = vec![0u8; (w * h * 3) as usize];
    let color = |id: u64| -> [u8; 3] {
        let x = id.wrapping_mul(2654435761) as u32;
        [(x >> 16) as u8 | 0x40, (x >> 8) as u8 | 0x40, x as u8 | 0x40]
    };
    let mut fill = |x0: u32, y0: u32, x1: u32, y1: u32, c: [u8; 3]| {
        for y in y0.min(h)..y1.min(h) {
            for x in x0.min(w)..x1.min(w) {
                let i = ((y * w + x) * 3) as usize;
                px[i..i + 3].copy_from_slice(&c);
            }
        }
    };
    for (n, l) in g.layers.iter().enumerate() {
        let c = color(l.item.0);
        match &l.source {
            LayerSource::Title { .. } => fill(w / 8, h * 2 / 5, w * 7 / 8, h * 3 / 5, [255, 255, 255]),
            _ if n == 0 => fill(0, 0, w, h, c),
            _ => fill(w / 4, h / 4, w * 3 / 4, h * 3 / 4, c),
        }
    }
    let frac = (g.time.secs() / 40.0).clamp(0.0, 1.0);
    fill(0, h - h / 20, (w as f64 * frac) as u32, h, [255, 255, 255]);
    png_rgb(w, h, &px)
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// Uncompressed (stored deflate) RGB PNG. Small frames only.
pub fn png_rgb(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w * 3 + 1) as usize * h as usize);
    for y in 0..h as usize {
        raw.push(0);
        raw.extend_from_slice(&rgb[y * w as usize * 3..(y + 1) * w as usize * 3]);
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push(if i + 1 == chunks.len() { 1 } else { 0 });
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

pub fn media(p: &Project, name: &str, len: f64, video: bool, audio: bool) -> MediaItem {
    MediaItem {
        id: p.alloc(),
        path: format!("F:/Space/Razor/TestMedia/ai/{name}"),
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
            file_size: 1_000_000,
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

fn set_analysis(m: &mut MediaItem, kind: AnalysisKind, path: &Path) {
    m.analysis.insert(kind, AnalysisEntry { path: path.to_string_lossy().into_owned(), status: JobStatus::Done, error: None });
}

pub struct Fixture {
    pub host: Arc<FakeHost>,
    pub seq: SequenceId,
    pub talk1: MediaId,
    pub talk2: MediaId,
    pub song: MediaId,
    /// V1/A1 items of the two clips: (video, audio).
    pub clip1: (ItemId, ItemId),
    pub clip2: (ItemId, ItemId),
    pub dir: PathBuf,
}

/// Talk 1 (20 s) at 0 and Talk 2 (12 s) at 20 on V1/A1, a 60 s song in the bin.
///
/// Talk 1 transcript (seconds): speech 0.5 to 5.0 with "um" at 2.0, silence 5.0 to 7.0,
/// speech 7.0 to 12.0 with "uh" at 9.0, silence 12.0 to 13.5, speech 13.5 to 18.5, then
/// silence to 20. A silence file lists those three silences.
/// Talk 2 has a faster-whisper style transcript (segments with words), no silence file:
/// speech 0.2 to 4.0 ("you know" at 3.0), pause 4.0 to 6.0, speech 6.0 to 11.0.
pub fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("razor-ai-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut p = Project::new("AI Test");
    p.settings.cache_dir = dir.to_string_lossy().into_owned();
    let seq = p.active_sequence.unwrap();

    let mut t1 = media(&p, "Talk 1.mp4", 20.0, true, true);
    let mut words = Vec::new();
    let mut say = |start: f64, end: f64, text: &str| {
        let ws: Vec<&str> = text.split_whitespace().collect();
        let step = (end - start) / ws.len() as f64;
        for (i, w) in ws.iter().enumerate() {
            words.push(json!({"start": start + step * i as f64, "end": start + step * (i as f64 + 0.9), "text": w}));
        }
    };
    say(0.5, 2.0, "So today we are");
    say(2.0, 2.4, "um");
    say(2.5, 5.0, "going to cut this video down.");
    say(7.0, 9.0, "The first thing is");
    say(9.0, 9.4, "uh");
    say(9.5, 12.0, "finding the dead air in it.");
    say(13.5, 18.5, "Then we tighten every cut on the beat.");
    std::fs::write(dir.join("talk1.transcript.json"), json!({"language": "en", "words": words}).to_string()).unwrap();
    std::fs::write(dir.join("talk1.silences.json"), json!({"silences": [{"start": 5.0, "end": 7.0}, {"start": 12.0, "end": 13.5}, {"start": 18.5, "end": 20.0}]}).to_string()).unwrap();
    set_analysis(&mut t1, AnalysisKind::Transcript, &dir.join("talk1.transcript.json"));
    set_analysis(&mut t1, AnalysisKind::Silences, Path::new("talk1.silences.json")); // relative to cache_dir
    let talk1 = t1.id;
    p.media.push(t1);

    let mut t2 = media(&p, "Talk 2.mp4", 12.0, true, true);
    let seg = |s: f64, e: f64, text: &str| {
        let ws: Vec<&str> = text.split_whitespace().collect();
        let step = (e - s) / ws.len() as f64;
        let words: Vec<_> = ws.iter().enumerate().map(|(i, w)| json!({"start": s + step * i as f64, "end": s + step * (i as f64 + 0.9), "word": format!(" {w}")})).collect();
        json!({"start": s, "end": e, "text": format!(" {text}"), "words": words})
    };
    let t2json = json!({"language": "en", "segments": [seg(0.2, 3.0, "And that is how"), seg(3.0, 4.0, "you know"), seg(6.0, 11.0, "the reel ends with a title card.")]});
    std::fs::write(dir.join("talk2.transcript.json"), t2json.to_string()).unwrap();
    set_analysis(&mut t2, AnalysisKind::Transcript, &dir.join("talk2.transcript.json"));
    let talk2 = t2.id;
    p.media.push(t2);

    let mut song = media(&p, "Song.mp3", 60.0, false, true);
    let beats: Vec<f64> = (0..120).map(|i| 0.25 + i as f64 * 0.5).collect();
    std::fs::write(dir.join("song.beats.json"), json!({"bpm": 120.0, "beats": beats, "downbeats": beats.iter().step_by(4).collect::<Vec<_>>()}).to_string()).unwrap();
    std::fs::write(dir.join("song.loudness.json"), json!({"integrated_lufs": -9.5, "lra": 5.0, "true_peak": -0.8, "short_term": (0..600).map(|i| -10.0 - (i % 7) as f64).collect::<Vec<_>>()}).to_string()).unwrap();
    set_analysis(&mut song, AnalysisKind::Beats, &dir.join("song.beats.json"));
    set_analysis(&mut song, AnalysisKind::Loudness, &dir.join("song.loudness.json"));
    let song_id = song.id;
    p.media.push(song);

    let (v1, a1) = {
        let s = p.sequence(seq).unwrap();
        (s.video_tracks[0].id, s.audio_tracks[0].id)
    };
    let c1 = p.add_clip(seq, talk1, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    let c2 = p.add_clip(seq, talk2, None, Time::from_secs(20.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    Fixture { host: FakeHost::new(p), seq, talk1, talk2, song: song_id, clip1: (c1[0], c1[1]), clip2: (c2[0], c2[1]), dir }
}
