//! Importing: a `MediaProber` reads what's in a file, a background thread probes a batch, and
//! the results land in the bin (and on the timeline when files were dropped there) as one undo
//! step.
//!
//! razor-media's in-process prober replaces `FfprobeProber` after the merge (implement
//! `MediaProber` for it in the app and pass it to `RazorApp`). The ffprobe one is real, not a
//! stub: it runs the ffprobe.exe that ships with Razor's FFmpeg.

use crate::ctx::AppCtx;
use crossbeam_channel::{unbounded, Receiver, Sender};
use razor_core::ops::PlaceMode;
use razor_core::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub trait MediaProber: Send + Sync {
    fn name(&self) -> &str;
    fn probe(&self, path: &Path) -> Result<MediaInfo, String>;
}

const MEDIA_EXT: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mxf", "mts", "m2ts", "ts", "wmv", "flv", "3gp", "hevc", "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif", "heic", "wav",
    "mp3", "aac", "m4a", "flac", "ogg", "opus", "aif", "aiff", "wma",
];

pub fn is_media(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).map(|e| MEDIA_EXT.contains(&e.to_ascii_lowercase().as_str())).unwrap_or(false)
}

/// Files stay as given; folders expand to the media files inside (one level deep).
pub fn expand_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(p) {
                let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|f| f.is_file() && is_media(f)).collect();
                v.sort();
                out.extend(v);
            }
        } else {
            out.push(p.clone());
        }
    }
    out
}

pub struct FfprobeProber {
    exe: PathBuf,
}

impl FfprobeProber {
    pub fn find() -> Option<FfprobeProber> {
        let bundled = PathBuf::from(r"F:\Space\Razor\Toolchain\FFmpeg\bin\ffprobe.exe");
        if bundled.is_file() {
            return Some(FfprobeProber { exe: bundled });
        }
        if let Ok(exe) = std::env::current_exe() {
            let side = exe.with_file_name("ffprobe.exe");
            if side.is_file() {
                return Some(FfprobeProber { exe: side });
            }
        }
        let path = std::env::var_os("PATH")?;
        // `ffprobe` too, for test runs on Linux.
        std::env::split_paths(&path).flat_map(|d| [d.join("ffprobe.exe"), d.join("ffprobe")]).find(|p| p.is_file()).map(|exe| FfprobeProber { exe })
    }
}

impl MediaProber for FfprobeProber {
    fn name(&self) -> &str {
        "ffprobe"
    }
    fn probe(&self, path: &Path) -> Result<MediaInfo, String> {
        let mut cmd = std::process::Command::new(&self.exe);
        cmd.args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"]).arg(path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let out = cmd.output().map_err(|e| format!("can't run ffprobe: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(err.lines().next().unwrap_or("ffprobe failed").to_string());
        }
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        parse_ffprobe(&String::from_utf8_lossy(&out.stdout), size)
    }
}

fn num(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn ratio(s: &str) -> Option<f64> {
    let (a, b) = s.split_once('/')?;
    let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
    (a > 0.0 && b > 0.0).then_some(a / b)
}

fn s(v: &serde_json::Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// Turn `ffprobe -show_format -show_streams` JSON into a `MediaInfo`.
pub fn parse_ffprobe(json: &str, file_size: u64) -> Result<MediaInfo, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("bad ffprobe output: {e}"))?;
    let format = v.get("format").cloned().unwrap_or_default();
    let streams = v.get("streams").and_then(|s| s.as_array()).cloned().unwrap_or_default();
    let format_name = s(&format, "format_name");
    let mut video: Option<VideoInfo> = None;
    let mut audio = Vec::new();
    let still = format_name.contains("image2") || format_name.ends_with("_pipe");
    for st in &streams {
        let kind = s(st, "codec_type");
        let index = st.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as u32;
        if kind == "video" && video.is_none() {
            let attached = st.get("disposition").and_then(|d| d.get("attached_pic")).and_then(num).unwrap_or(0.0) > 0.0;
            if attached {
                continue;
            }
            let codec = s(st, "codec_name");
            let pix_fmt = s(st, "pix_fmt");
            let fps = ratio(&s(st, "avg_frame_rate")).or_else(|| ratio(&s(st, "r_frame_rate"))).unwrap_or(30.0);
            // Variable rate when the average is off the base rate (ffprobe reads no packets here).
            let (avg, base) = (ratio(&s(st, "avg_frame_rate")).unwrap_or(0.0), ratio(&s(st, "r_frame_rate")).unwrap_or(0.0));
            let vfr = avg > 0.0 && base > 0.0 && (avg - base).abs() / base > 0.01;
            let (avg_fps, max_fps) = (avg, if vfr { base.max(avg) } else { 0.0 });
            // Display matrix rotation is counter-clockwise; MediaInfo wants clockwise.
            let mut rotation = 0i32;
            if let Some(list) = st.get("side_data_list").and_then(|l| l.as_array()) {
                for sd in list {
                    if let Some(r) = sd.get("rotation").and_then(num) {
                        rotation = (-(r.round() as i32)).rem_euclid(360);
                    }
                }
            }
            if rotation == 0 {
                if let Some(r) = st.get("tags").and_then(|t| t.get("rotate")).and_then(num) {
                    rotation = (r.round() as i32).rem_euclid(360);
                }
            }
            let bits = st
                .get("bits_per_raw_sample")
                .and_then(num)
                .map(|b| b as u8)
                .unwrap_or_else(|| if pix_fmt.contains("12") { 12 } else if pix_fmt.contains("10") { 10 } else { 8 });
            let alpha = ["yuva", "rgba", "bgra", "argb", "abgr", "gbrap", "ya8", "ya16", "pal8"].iter().any(|a| pix_fmt.contains(a));
            video = Some(VideoInfo {
                width: st.get("width").and_then(num).unwrap_or(0.0) as u32,
                height: st.get("height").and_then(num).unwrap_or(0.0) as u32,
                rate: Rate::from_f64(fps),
                rotation,
                codec,
                pix_fmt,
                bit_depth: bits,
                has_alpha: alpha,
                color_primaries: s(st, "color_primaries"),
                color_transfer: s(st, "color_transfer"),
                color_matrix: s(st, "color_space"),
                full_range: s(st, "color_range") == "pc",
                stream_index: index,
                sar: razor_core::Sar::parse(&s(st, "sample_aspect_ratio")).unwrap_or_default(),
                vfr,
                avg_fps,
                max_fps,
            });
        } else if kind == "audio" {
            audio.push(AudioInfo {
                stream_index: index,
                sample_rate: st.get("sample_rate").and_then(num).unwrap_or(48000.0) as u32,
                channels: st.get("channels").and_then(num).unwrap_or(2.0) as u16,
                codec: s(st, "codec_name"),
            });
        }
    }
    if video.is_none() && audio.is_empty() {
        return Err("no video or audio streams".into());
    }
    let still = still && audio.is_empty() && video.is_some();
    let kind = if still {
        MediaKind::Image
    } else if video.is_some() {
        MediaKind::Video
    } else {
        MediaKind::Audio
    };
    let duration = if still {
        Time::MAX
    } else {
        let d = format.get("duration").and_then(num).or_else(|| streams.iter().filter_map(|st| st.get("duration").and_then(num)).reduce(f64::max));
        Time::from_secs(d.ok_or("no duration")?)
    };
    let tags = format.get("tags").cloned().unwrap_or_default();
    let creation = tags.get("creation_time").and_then(|t| t.as_str()).map(|t| t.to_string());
    let timecode = tags.get("timecode").and_then(|t| t.as_str()).map(|t| t.to_string());
    Ok(MediaInfo {
        kind,
        duration,
        video,
        audio,
        container: format_name.split(',').next().unwrap_or("").to_string(),
        creation_time: creation,
        timecode,
        file_size: format.get("size").and_then(num).map(|x| x as u64).unwrap_or(file_size),
    })
}

/// Where dropped files go on the timeline.
#[derive(Copy, Clone, Debug)]
pub struct Placement {
    pub video: Option<TrackId>,
    pub audio: Option<TrackId>,
    pub at: Time,
}

pub struct ImportDone {
    pub results: Vec<(PathBuf, Result<MediaInfo, String>)>,
    pub place: Option<Placement>,
}

pub struct Importer {
    tx: Sender<ImportDone>,
    rx: Receiver<ImportDone>,
    pending: usize,
}

impl Default for Importer {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        Importer { tx, rx, pending: 0 }
    }
}

impl Importer {
    pub fn busy(&self) -> bool {
        self.pending > 0
    }

    /// Probe in the background (up to four files at once) and wake the UI when done.
    pub fn start(&mut self, prober: Arc<dyn MediaProber>, paths: Vec<PathBuf>, place: Option<Placement>, ctx: eframe::egui::Context) {
        if paths.is_empty() {
            return;
        }
        self.pending += 1;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            // Folders expand here, not on the UI thread (a dropped folder on a slow drive is a
            // stat per file).
            let paths = expand_paths(&paths);
            let n = paths.len();
            if n == 0 {
                let _ = tx.send(ImportDone { results: Vec::new(), place });
                ctx.request_repaint();
                return;
            }
            let workers = n.clamp(1, 4);
            let mut slots: Vec<Option<Result<MediaInfo, String>>> = (0..n).map(|_| None).collect();
            std::thread::scope(|sc| {
                let chunks: Vec<(usize, &mut [Option<Result<MediaInfo, String>>])> = {
                    let size = n.div_ceil(workers);
                    slots.chunks_mut(size).enumerate().map(|(i, c)| (i * size, c)).collect()
                };
                for (start, chunk) in chunks {
                    let prober = prober.clone();
                    let paths = &paths;
                    sc.spawn(move || {
                        for (k, slot) in chunk.iter_mut().enumerate() {
                            *slot = Some(prober.probe(&paths[start + k]));
                        }
                    });
                }
            });
            let results = paths.into_iter().zip(slots).map(|(p, r)| (p, r.unwrap_or_else(|| Err("not probed".into())))).collect();
            let _ = tx.send(ImportDone { results, place });
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self) -> Vec<ImportDone> {
        let v: Vec<ImportDone> = self.rx.try_iter().collect();
        self.pending = self.pending.saturating_sub(v.len());
        v
    }
}

/// Put probed files in the bin (and on the timeline) as one undo step. Returns the new media.
pub fn apply(cx: &mut AppCtx, done: ImportDone) -> Vec<MediaId> {
    let mut ok: Vec<(String, MediaInfo)> = Vec::new();
    let mut failed = Vec::new();
    for (p, r) in done.results {
        let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        match r {
            Ok(info) => ok.push((p.to_string_lossy().to_string(), info)),
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    if ok.is_empty() {
        if !failed.is_empty() {
            cx.status(format!("Import failed. {}", failed.join("; ")));
        }
        return Vec::new();
    }
    let seq = cx.seq;
    let n = ok.len();
    let label = if done.place.is_some() { "Import and Place" } else { "Import" };
    let place = done.place;
    let ids = cx.edit(label, |p| {
        let mut ids = Vec::new();
        for (path, info) in ok {
            ids.push(p.import_media(&path, info, None)?);
        }
        if let Some(pl) = place {
            // A fresh sequence takes the first moving picture's shape before anything is
            // measured in frames, so the clips are cut on the rate they'll play at.
            if let Some(first) = ids.iter().copied().find(|id| p.first_clip_settings(seq, *id).is_some()) {
                p.shape_from_first_clip(seq, first)?;
            }
            let rate = p.seq(seq)?.settings.rate;
            place_files(p, seq, &ids, pl, rate)?;
        }
        Ok(ids)
    });
    let ids = ids.unwrap_or_default();
    let mut msg = format!("Imported {n} file{}", if n == 1 { "" } else { "s" });
    if !failed.is_empty() {
        msg.push_str(&format!(". Skipped {}: {}", failed.len(), failed.join("; ")));
    }
    cx.status(msg);
    cx.selection.media = selection_after_import(&ids);
    ids
}

/// What the bin selects after an import: only the last item brought in, like Premiere, so the
/// next drag out of the bin takes one clip, not the whole batch.
fn selection_after_import(ids: &[MediaId]) -> Vec<MediaId> {
    ids.last().copied().into_iter().collect()
}

/// Import and Place (files dropped on the timeline). Pictures (clips and stills) go one after
/// another from the drop point on the video track, their sound linked on the audio track under
/// it. Files with only sound go one after another from the drop point too, but on their own
/// audio track when pictures came with them (the first one below that's free there, or a new
/// one): a song dropped with the shots lands as the bed under them, not after the last one.
/// Everything is cut to whole frames, so each clip starts on a frame (a 20.04 s song would put
/// every clip after it between frames).
fn place_files(p: &mut Project, seq: SequenceId, ids: &[MediaId], pl: Placement, rate: Rate) -> razor_core::EditResult<()> {
    let range_of = |p: &Project, id: MediaId| {
        let len = p.media(id).map(|m| m.info.duration).unwrap_or(Time::MAX);
        (len < Time::MAX && len.floor_frame(rate) > Time::ZERO).then(|| TimeRange::new(Time::ZERO, len.floor_frame(rate)))
    };
    let sound_only = |p: &Project, id: MediaId| p.media(id).map(|m| m.info.video.is_none()).unwrap_or(false);
    let (pictures, sounds): (Vec<MediaId>, Vec<MediaId>) = ids.iter().partition(|id| !sound_only(p, **id));
    let mut at = pl.at;
    for id in &pictures {
        let placed = p.add_clip(seq, *id, range_of(p, *id), at, pl.video, pl.audio, PlaceMode::Overwrite)?;
        if let Some(end) = placed.iter().filter_map(|i| p.seq(seq).ok().and_then(|s| s.item(*i)).map(|it| it.end())).max() {
            at = end;
        }
    }
    if sounds.is_empty() {
        return Ok(());
    }
    let mut track = pl.audio;
    if !pictures.is_empty() {
        // The music's own track: below the pictures' sound, free from the drop point on.
        let len = sounds.iter().filter_map(|id| range_of(p, *id)).map(|r| r.duration()).fold(Time::ZERO, |a, b| a + b);
        let span = TimeRange::new(pl.at, pl.at + len.max(Time::from_frames(1, rate)));
        let s = p.seq(seq)?;
        let below = s.audio_tracks.iter().position(|t| Some(t.id) == pl.audio).map(|i| i + 1).unwrap_or(0);
        let free = s.audio_tracks.iter().skip(below).find(|t| !t.locked && t.items.iter().all(|it| !it.range().overlaps(span))).map(|t| t.id);
        track = Some(match free {
            Some(t) => t,
            None => p.add_track(seq, TrackKind::Audio, None)?,
        });
    }
    let mut at = pl.at;
    for id in &sounds {
        let placed = p.add_clip(seq, *id, range_of(p, *id), at, None, track, PlaceMode::Overwrite)?;
        if let Some(end) = placed.iter().filter_map(|i| p.seq(seq).ok().and_then(|s| s.item(*i)).map(|it| it.end())).max() {
            at = end;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn import_selects_only_the_last_item() {
        let ids: Vec<razor_core::MediaId> = (1..=3).map(razor_core::MediaId).collect();
        assert_eq!(super::selection_after_import(&ids), vec![ids[2]]);
        assert!(super::selection_after_import(&[]).is_empty());
    }

    use super::*;

    const IPHONE: &str = r#"{
        "streams": [
            {"index": 0, "codec_name": "hevc", "codec_type": "video", "width": 1920, "height": 1080,
             "pix_fmt": "yuv420p10le", "avg_frame_rate": "30000/1001", "r_frame_rate": "30/1",
             "color_primaries": "bt2020", "color_transfer": "arib-std-b67", "color_space": "bt2020nc", "color_range": "tv",
             "side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}]},
            {"index": 1, "codec_name": "aac", "codec_type": "audio", "sample_rate": "44100", "channels": 2}
        ],
        "format": {"format_name": "mov,mp4,m4a,3gp,3g2,mj2", "duration": "12.345", "size": "1000",
                   "tags": {"creation_time": "2026-11-20T19:00:00.000000Z"}}
    }"#;

    #[test]
    fn iphone_rotation_and_rate() {
        let m = parse_ffprobe(IPHONE, 0).unwrap();
        let v = m.video.as_ref().unwrap();
        assert_eq!(m.kind, MediaKind::Video);
        assert_eq!(v.rotation, 90);
        assert_eq!(m.display_size(), Some((1080, 1920)));
        assert_eq!(v.rate, Rate::FPS_29_97);
        assert_eq!(v.bit_depth, 10);
        assert_eq!(v.color_transfer, "arib-std-b67");
        assert_eq!(m.audio[0].sample_rate, 44100);
        assert_eq!(m.container, "mov");
        assert_eq!(m.duration, Time::from_secs(12.345));
        assert!(m.creation_time.is_some());
    }

    #[test]
    fn stills_and_audio() {
        let png = r#"{"streams":[{"index":0,"codec_name":"png","codec_type":"video","width":800,"height":600,"pix_fmt":"rgba","r_frame_rate":"25/1"}],
                      "format":{"format_name":"png_pipe"}}"#;
        let m = parse_ffprobe(png, 5).unwrap();
        assert_eq!(m.kind, MediaKind::Image);
        assert_eq!(m.duration, Time::MAX);
        assert!(m.video.unwrap().has_alpha);
        let wav = r#"{"streams":[{"index":0,"codec_name":"pcm_s16le","codec_type":"audio","sample_rate":"48000","channels":1}],
                      "format":{"format_name":"wav","duration":"3.0"}}"#;
        let m = parse_ffprobe(wav, 5).unwrap();
        assert_eq!(m.kind, MediaKind::Audio);
        assert_eq!(m.audio[0].channels, 1);
        assert!(parse_ffprobe(r#"{"streams":[],"format":{}}"#, 0).is_err());
    }

    /// Probes the generated test clips for real when they and ffprobe are present.
    #[test]
    fn probes_test_media() {
        let dir = Path::new(r"F:\Space\Razor\TestMedia\shell");
        let Some(p) = FfprobeProber::find() else { return };
        let rotated = dir.join("Iphone Hevc 10bit Vertical.mov");
        if rotated.is_file() {
            let m = p.probe(&rotated).unwrap();
            let v = m.video.as_ref().unwrap();
            assert_eq!(v.codec, "hevc");
            assert_eq!(v.bit_depth, 10);
            assert_eq!(v.rotation, 90);
            assert_eq!(m.display_size(), Some((1080, 1920)));
        }
        let bars = dir.join("Bars And Tone.mp4");
        if bars.is_file() {
            let m = p.probe(&bars).unwrap();
            assert_eq!(m.kind, MediaKind::Video);
            assert_eq!(m.audio.len(), 1);
            assert!((m.duration.secs() - 10.0).abs() < 0.1);
        }
        assert!(p.probe(Path::new(r"F:\Space\Razor\TestMedia\shell\missing.mp4")).is_err());
    }

    #[test]
    fn placed_clips_start_on_frames() {
        let mut cx = AppCtx::new(Project::new("t"));
        let song = MediaInfo {
            kind: MediaKind::Audio,
            duration: Time::from_secs(20.04),
            video: None,
            audio: vec![AudioInfo { stream_index: 0, sample_rate: 48000, channels: 2, codec: "mp3".into() }],
            container: "mp3".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        };
        let clip = MediaInfo { kind: MediaKind::Video, video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }), audio: Vec::new(), container: "mp4".into(), ..song.clone() };
        let (v, a) = (cx.sequence().video_tracks[0].id, cx.sequence().audio_tracks[0].id);
        let done = ImportDone { results: vec![("song.mp3".into(), Ok(song)), ("a.mp4".into(), Ok(clip.clone())), ("b.mp4".into(), Ok(clip))], place: Some(Placement { video: Some(v), audio: Some(a), at: Time::ZERO }) };
        apply(&mut cx, done);
        let rate = cx.rate();
        for it in cx.sequence().items() {
            assert_eq!(it.start, it.start.round_frame(rate), "{} starts between frames", it.name);
            assert_eq!(it.end(), it.end().round_frame(rate), "{} ends between frames", it.name);
        }
    }

    #[test]
    fn several_files_place_shots_in_order_and_the_song_under_them() {
        let mut cx = AppCtx::new(Project::new("t"));
        let song = MediaInfo {
            kind: MediaKind::Audio,
            duration: Time::from_secs(40.0),
            video: None,
            audio: vec![AudioInfo { stream_index: 0, sample_rate: 48000, channels: 2, codec: "mp3".into() }],
            container: "mp3".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        };
        let clip = MediaInfo { kind: MediaKind::Video, duration: Time::from_secs(6.0), video: Some(VideoInfo { width: 1080, height: 1920, ..Default::default() }), container: "mp4".into(), ..song.clone() };
        let still = MediaInfo { kind: MediaKind::Image, duration: Time::MAX, audio: Vec::new(), container: "png".into(), ..clip.clone() };
        let (v, a) = (cx.sequence().video_tracks[0].id, cx.sequence().audio_tracks[0].id);
        // The QA order: clips, the song, then a still.
        let done = ImportDone {
            results: vec![("a.mp4".into(), Ok(clip.clone())), ("song.mp3".into(), Ok(song)), ("b.mp4".into(), Ok(clip)), ("still.png".into(), Ok(still))],
            place: Some(Placement { video: Some(v), audio: Some(a), at: Time::ZERO }),
        };
        apply(&mut cx, done);
        let s = cx.sequence();
        let starts = |t: &razor_core::Track| t.items.iter().map(|i| (i.name.clone(), i.start.secs())).collect::<Vec<_>>();
        // Shots and the still in order on V1 with no gap; their sound on A1.
        assert_eq!(starts(&s.video_tracks[0]), vec![("a".into(), 0.0), ("b".into(), 6.0), ("still".into(), 12.0)]);
        assert_eq!(starts(&s.audio_tracks[0]), vec![("a".into(), 0.0), ("b".into(), 6.0)]);
        // The song from the drop point on its own track.
        assert_eq!(starts(&s.audio_tracks[1]), vec![("song".into(), 0.0)]);
    }
}
