//! FFmpeg and ffprobe as command-line tools: probing a file into `MediaInfo`, listing keyframes,
//! cutting a range by stream copy, and decoding small gray frames to compare pictures.
//!
//! Source time follows razor-core: 0 is the first frame of the video stream (its pts minus the
//! stream's start), for audio-only files the first audio sample. Everything here converts
//! FFmpeg's timestamps to that.

use crate::ctl::{Ctl, IoContext, ManageError, Result};
use crate::fsops::Meter;
use razor_core::{AudioInfo, FLICKS_PER_SECOND, MediaInfo, MediaKind, Rate, Sar, Time, VideoInfo};
use serde_json::Value as J;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

impl Tools {
    /// The toolchain's FFmpeg on F:, else whatever is on PATH.
    pub fn detect() -> Tools {
        let tool = |name: &str| {
            let p = PathBuf::from(format!(r"F:\Space\Razor\Toolchain\FFmpeg\bin\{name}.exe"));
            if cfg!(windows) && p.is_file() { p } else { PathBuf::from(name) }
        };
        Tools { ffmpeg: tool("ffmpeg"), ffprobe: tool("ffprobe") }
    }

    /// FFmpeg tools run at below-normal priority with two threads, so checks and cuts never
    /// get in the way of the app (or anything else Baron is doing).
    pub(crate) fn cmd(&self, exe: &Path) -> Command {
        let mut c = Command::new(exe);
        no_window(&mut c);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000 | 0x0000_4000);
        }
        c
    }

    pub fn available(&self) -> bool {
        self.cmd(&self.ffprobe).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
    }
}

/// Hide the console window FFmpeg and ssh would flash when Razor.exe (a GUI app) runs them.
pub(crate) fn no_window(c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = c;
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
    Other,
}

/// A rational time base, `num/den` seconds per tick.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Tb {
    pub num: i64,
    pub den: i64,
}

impl Tb {
    pub fn parse(s: &str) -> Option<Tb> {
        let (a, b) = s.split_once('/')?;
        let (num, den) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        (num > 0 && den > 0).then_some(Tb { num, den })
    }
    /// Ticks to flicks, rounded.
    pub fn time(self, ticks: i64) -> Time {
        let n = ticks as i128 * FLICKS_PER_SECOND as i128 * self.num as i128;
        let d = self.den as i128;
        Time((2 * n + d).div_euclid(2 * d) as i64)
    }
}

#[derive(Clone, Debug)]
pub struct StreamProbe {
    pub index: u32,
    pub kind: StreamKind,
    pub codec: String,
    pub tb: Tb,
    /// First timestamp in `tb` ticks (0 when FFmpeg doesn't say).
    pub start_pts: i64,
    pub duration: Option<Time>,
    pub has_b_frames: u32,
    pub attached_pic: bool,
}

impl StreamProbe {
    pub fn start(&self) -> Time {
        self.tb.time(self.start_pts)
    }
}

#[derive(Clone, Debug)]
pub struct Probe {
    pub info: MediaInfo,
    /// The container's start time (FFmpeg adds it to `-ss`).
    pub format_start: Time,
    pub format_name: String,
    pub streams: Vec<StreamProbe>,
}

impl Probe {
    pub fn stream(&self, index: u32) -> Option<&StreamProbe> {
        self.streams.iter().find(|s| s.index == index)
    }
    pub fn video(&self) -> Option<&StreamProbe> {
        self.info.video.as_ref().and_then(|v| self.stream(v.stream_index))
    }
    /// Where source time 0 sits on FFmpeg's clock (video start, or the first audio stream's).
    pub fn zero(&self) -> Time {
        self.video()
            .or_else(|| self.info.audio.first().and_then(|a| self.stream(a.stream_index)))
            .map(|s| s.start())
            .unwrap_or(self.format_start)
    }
    /// `-ss` value (seconds) that lands on source time `t`. FFmpeg adds the container start.
    pub fn seek_arg(&self, t: Time) -> f64 {
        (self.zero() - self.format_start + t).secs().max(0.0)
    }
}

fn s<'a>(v: &'a J, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

fn f(v: &J, k: &str) -> Option<f64> {
    match v.get(k)? {
        J::String(x) => x.parse().ok(),
        J::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn i(v: &J, k: &str) -> Option<i64> {
    match v.get(k)? {
        J::String(x) => x.parse().ok(),
        J::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn tag(v: &J, k: &str) -> Option<String> {
    v.get("tags")?.as_object()?.iter().find(|(key, _)| key.eq_ignore_ascii_case(k)).and_then(|(_, x)| x.as_str()).map(str::to_string)
}

fn rate_of(v: &J) -> Rate {
    for k in ["avg_frame_rate", "r_frame_rate"] {
        if let Some((a, b)) = s(v, k).split_once('/') {
            if let (Ok(a), Ok(b)) = (a.parse::<f64>(), b.parse::<f64>()) {
                if a > 0.0 && b > 0.0 {
                    return Rate::from_f64(a / b);
                }
            }
        }
    }
    Rate::FPS_30
}

/// A `num/den` rate from ffprobe, 0 when missing or `0/0`.
fn ratio_of(v: &J, key: &str) -> f64 {
    match s(v, key).split_once('/').map(|(a, b)| (a.parse::<f64>(), b.parse::<f64>())) {
        Some((Ok(a), Ok(b))) if a > 0.0 && b > 0.0 => a / b,
        _ => 0.0,
    }
}

/// Measured timing from ffprobe's stream fields (no packets read): average rate, and variable
/// rate when the average and the base rate disagree (phones). The base rate is then the
/// fastest the stream runs.
fn timing_of(v: &J) -> (bool, f64, f64) {
    let (avg, base) = (ratio_of(v, "avg_frame_rate"), ratio_of(v, "r_frame_rate"));
    let vfr = avg > 0.0 && base > 0.0 && (avg - base).abs() / base > 0.01;
    (vfr, avg, if vfr { base.max(avg) } else { 0.0 })
}

const IMAGE_FORMATS: [&str; 8] = ["image2", "png_pipe", "jpeg_pipe", "webp_pipe", "bmp_pipe", "tiff_pipe", "gif", "jpegxl_pipe"];

/// Probe a file. `kind`, `duration`, picture, sound, container, tags and size, plus the
/// timestamps the cutter needs.
pub fn probe(tools: &Tools, path: &Path) -> Result<Probe> {
    let out = tools
        .cmd(&tools.ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .ctx(|| format!("running ffprobe on {}", path.display()))?;
    if !out.status.success() {
        return Err(ManageError::Tool(format!("ffprobe couldn't read {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim())));
    }
    let j: J = serde_json::from_slice(&out.stdout).map_err(|e| ManageError::Tool(format!("ffprobe output for {}: {e}", path.display())))?;
    parse_probe(&j, std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
}

pub(crate) fn parse_probe(j: &J, file_size: u64) -> Result<Probe> {
    let fmt = j.get("format").cloned().unwrap_or(J::Null);
    let format_name = s(&fmt, "format_name").split(',').next().unwrap_or("").to_string();
    let mut streams = Vec::new();
    let mut video: Option<VideoInfo> = None;
    let mut audio = Vec::new();
    let mut v_duration = None;
    let mut a_duration = None;
    for st in j.get("streams").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
        let index = i(&st, "index").unwrap_or(0) as u32;
        let kind = match s(&st, "codec_type") {
            "video" => StreamKind::Video,
            "audio" => StreamKind::Audio,
            _ => StreamKind::Other,
        };
        let tb = Tb::parse(s(&st, "time_base")).unwrap_or(Tb { num: 1, den: 1_000_000 });
        let attached_pic = st.get("disposition").and_then(|d| i(d, "attached_pic")).unwrap_or(0) == 1;
        let duration = i(&st, "duration_ts").map(|d| tb.time(d)).or_else(|| f(&st, "duration").map(Time::from_secs));
        let sp = StreamProbe {
            index,
            kind,
            codec: s(&st, "codec_name").to_string(),
            tb,
            start_pts: i(&st, "start_pts").unwrap_or(0),
            duration,
            has_b_frames: i(&st, "has_b_frames").unwrap_or(0) as u32,
            attached_pic,
        };
        match kind {
            StreamKind::Video if video.is_none() && !attached_pic => {
                let pix = s(&st, "pix_fmt").to_string();
                let depth = i(&st, "bits_per_raw_sample").filter(|d| *d > 0).unwrap_or(if pix.contains("12") {
                    12
                } else if pix.contains("10") {
                    10
                } else {
                    8
                }) as u8;
                let mut rotation = 0;
                if let Some(sd) = st.get("side_data_list").and_then(|x| x.as_array()) {
                    for d in sd {
                        if let Some(r) = f(d, "rotation") {
                            // ffprobe reports counterclockwise degrees; razor-core wants clockwise.
                            rotation = (-(r.round() as i32)).rem_euclid(360);
                        }
                    }
                }
                if rotation == 0 {
                    if let Some(r) = tag(&st, "rotate").and_then(|r| r.parse::<i32>().ok()) {
                        rotation = r.rem_euclid(360);
                    }
                }
                let (vfr, avg_fps, max_fps) = timing_of(&st);
                video = Some(VideoInfo {
                    width: i(&st, "width").unwrap_or(0) as u32,
                    height: i(&st, "height").unwrap_or(0) as u32,
                    rate: rate_of(&st),
                    rotation,
                    codec: sp.codec.clone(),
                    has_alpha: pix.starts_with("yuva") || pix.contains("rgba") || pix.contains("argb") || pix.contains("bgra") || pix.starts_with("gbrap") || pix == "ya8",
                    pix_fmt: pix,
                    bit_depth: depth,
                    color_primaries: s(&st, "color_primaries").to_string(),
                    color_transfer: s(&st, "color_transfer").to_string(),
                    color_matrix: s(&st, "color_space").to_string(),
                    full_range: s(&st, "color_range") == "pc",
                    stream_index: index,
                    sar: Sar::parse(s(&st, "sample_aspect_ratio")).unwrap_or_default(),
                    vfr,
                    avg_fps,
                    max_fps,
                });
                v_duration = duration;
            }
            StreamKind::Audio => {
                audio.push(AudioInfo {
                    stream_index: index,
                    sample_rate: i(&st, "sample_rate").unwrap_or(48000) as u32,
                    channels: i(&st, "channels").unwrap_or(2) as u16,
                    codec: sp.codec.clone(),
                });
                if a_duration.is_none() {
                    a_duration = duration;
                }
            }
            _ => {}
        }
        streams.push(sp);
    }
    let format_duration = f(&fmt, "duration").map(Time::from_secs);
    let image = video.is_some() && (IMAGE_FORMATS.contains(&format_name.as_str()) || (audio.is_empty() && v_duration.is_none() && format_duration.is_none()));
    let kind = if image {
        MediaKind::Image
    } else if video.is_some() {
        MediaKind::Video
    } else if !audio.is_empty() {
        MediaKind::Audio
    } else {
        return Err(ManageError::Tool("no picture or sound in the file".into()));
    };
    let duration = match kind {
        MediaKind::Image => Time::MAX,
        MediaKind::Video => v_duration.or(format_duration).unwrap_or(Time::ZERO),
        MediaKind::Audio => a_duration.or(format_duration).unwrap_or(Time::ZERO),
    };
    let timecode = tag(&fmt, "timecode").or_else(|| j.get("streams").and_then(|x| x.as_array()).and_then(|a| a.iter().find_map(|st| tag(st, "timecode"))));
    Ok(Probe {
        info: MediaInfo {
            kind,
            duration,
            video,
            audio,
            container: format_name.clone(),
            creation_time: tag(&fmt, "creation_time"),
            timecode,
            file_size: if file_size > 0 { file_size } else { i(&fmt, "size").unwrap_or(0) as u64 },
        },
        format_start: f(&fmt, "start_time").map(Time::from_secs).unwrap_or(Time::ZERO),
        format_name,
        streams,
    })
}

/// Frame (presentation) times and keyframe times of one stream, in source time, ascending.
#[derive(Clone, Debug, Default)]
pub struct Packets {
    pub frames: Vec<Time>,
    pub keyframes: Vec<Time>,
}

/// Read every packet's timestamp and keyframe flag (no decoding, so it's quick).
pub fn packets(tools: &Tools, path: &Path, pr: &Probe, stream: u32) -> Result<Packets> {
    let st = pr.stream(stream).ok_or_else(|| ManageError::Tool(format!("no stream {stream}")))?;
    let out = tools
        .cmd(&tools.ffprobe)
        .args(["-v", "error", "-select_streams", &stream.to_string(), "-show_entries", "packet=pts,dts,flags", "-of", "csv=p=0"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .ctx(|| format!("running ffprobe on {}", path.display()))?;
    if !out.status.success() {
        return Err(ManageError::Tool(format!("ffprobe couldn't list packets of {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim())));
    }
    let zero = pr.zero();
    let mut p = Packets::default();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut it = line.split(',');
        let (pts, dts, flags) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().unwrap_or(""));
        let Some(ts) = pts.trim().parse::<i64>().ok().or_else(|| dts.trim().parse::<i64>().ok()) else { continue };
        if flags.contains('D') {
            continue; // discarded packets never show
        }
        let t = st.tb.time(ts) - zero;
        p.frames.push(t);
        if flags.starts_with('K') {
            p.keyframes.push(t);
        }
    }
    p.frames.sort();
    p.frames.dedup();
    p.keyframes.sort();
    p.keyframes.dedup();
    Ok(p)
}

/// Run FFmpeg with `-progress pipe:1`, feeding `on_size` the output's bytes so far. Kills it
/// on cancel. Errors carry FFmpeg's last lines.
pub fn run_ffmpeg(tools: &Tools, args: &[String], ctl: &mut Ctl, mut on_size: impl FnMut(u64, &mut Ctl)) -> Result<()> {
    let mut child = tools
        .cmd(&tools.ffmpeg)
        .args(["-hide_banner", "-nostdin", "-v", "error", "-nostats", "-progress", "pipe:1"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ctx(|| "starting ffmpeg".into())?;
    let mut err = child.stderr.take().unwrap();
    let errs = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let out = BufReader::new(child.stdout.take().unwrap());
    let mut cancelled = false;
    for line in out.lines() {
        let Ok(line) = line else { break };
        if ctl.check().is_err() {
            let _ = child.kill();
            cancelled = true;
            break;
        }
        if let Some(v) = line.strip_prefix("total_size=") {
            if let Ok(n) = v.trim().parse::<u64>() {
                on_size(n, ctl);
            }
        }
    }
    let status = child.wait().ctx(|| "waiting for ffmpeg".into())?;
    let errs = errs.join().unwrap_or_default();
    if cancelled {
        return Err(ManageError::Cancelled);
    }
    if !status.success() {
        let tail: Vec<&str> = errs.lines().rev().take(6).collect();
        return Err(ManageError::Tool(format!("ffmpeg failed ({status}): {}", tail.into_iter().rev().collect::<Vec<_>>().join(" | "))));
    }
    Ok(())
}

/// `-f` muxer for an output extension.
pub fn muxer_for(ext: &str) -> Option<&'static str> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "mov" | "qt" => "mov",
        "mp4" | "m4v" => "mp4",
        "m4a" => "ipod",
        "mkv" => "matroska",
        "webm" => "webm",
        _ => return None,
    })
}

/// Seconds as FFmpeg reads them, to the microsecond.
pub fn secs_arg(s: f64) -> String {
    format!("{:.6}", s.max(0.0))
}

/// Stream copy `streams` of `src` from the keyframe at source time `key` for `len` into `dst`
/// (written as `dst.part`, renamed when done). The first frame of the result is the keyframe.
pub fn cut_copy(tools: &Tools, src: &Path, pr: &Probe, key: Time, len: Time, streams: &[u32], timecode: Option<&str>, dst: &Path, ctl: &mut Ctl, meter: &mut Meter) -> Result<()> {
    let ext = dst.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let mux = muxer_for(&ext).ok_or_else(|| ManageError::Invalid(format!("can't stream copy into .{ext}")))?;
    let part = crate::fsops::part_path(dst);
    let _ = std::fs::remove_file(&part);
    // Half a millisecond past the keyframe: FFmpeg seeks to the last keyframe at or before -ss,
    // so rounding can never land on the keyframe before.
    let mut args: Vec<String> = vec!["-ss".into(), secs_arg(pr.seek_arg(key) + 0.0005), "-i".into(), src.to_string_lossy().into_owned(), "-t".into(), secs_arg(len.secs())];
    for s in streams {
        args.push("-map".into());
        args.push(format!("0:{s}"));
    }
    args.extend(["-c", "copy", "-map_metadata", "0", "-avoid_negative_ts", "make_zero"].map(String::from));
    if let Some(tc) = timecode {
        args.extend(["-timecode".to_string(), tc.to_string()]);
    }
    if mux == "mov" || mux == "mp4" {
        args.extend(["-movflags", "+faststart"].map(String::from));
    }
    args.extend(["-f".to_string(), mux.to_string(), part.to_string_lossy().into_owned()]);
    let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let base = meter.done;
    let r = run_ffmpeg(tools, &args, ctl, |n, ctl| {
        meter.done = base + n;
        meter.report(ctl, &name, false);
    });
    if let Err(e) = r {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    if dst.exists() {
        let _ = std::fs::remove_file(&part);
        return Err(ManageError::Invalid(format!("{} appeared while cutting; not overwriting it", dst.display())));
    }
    std::fs::rename(&part, dst).ctx(|| format!("finishing {}", dst.display()))?;
    meter.done = base + std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    meter.files_done += 1;
    meter.report(ctl, &name, true);
    Ok(())
}

/// A decoded frame shrunk to `THUMB_W` x `THUMB_H` gray, for comparing pictures.
#[derive(Clone, Debug)]
pub struct Thumb {
    /// Source time of the frame.
    pub t: Time,
    pub pixels: Vec<u8>,
}

pub const THUMB_W: usize = 128;
pub const THUMB_H: usize = 72;

impl Thumb {
    pub fn hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in &self.pixels {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    }
    /// Mean absolute difference, 0 to 255.
    pub fn diff(&self, o: &Thumb) -> f64 {
        let n = self.pixels.len().min(o.pixels.len()).max(1);
        self.pixels.iter().zip(&o.pixels).map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64).sum::<u64>() as f64 / n as f64
    }
}

/// Decode `count` frames of the video stream from source time `from`. Frames come out upright
/// (rotation applied) and in display order.
///
/// FFmpeg seeks by decode time, so with B-frames and open GOPs it can land on the keyframe
/// whose leading frames (shown just before it) can't be decoded, and the first frames asked for
/// never come out. When that happens this seeks two seconds earlier and decodes through.
pub fn thumbs(tools: &Tools, path: &Path, pr: &Probe, from: Time, count: usize) -> Result<Vec<Thumb>> {
    let frame = pr.info.video.as_ref().map(|v| v.rate.frame_duration()).unwrap_or(Time::from_millis(33));
    let first = thumbs_once(tools, path, pr, from, count)?;
    let late = first.first().map(|f| f.t > from + frame).unwrap_or(true);
    if !late || from <= Time::ZERO {
        return Ok(first);
    }
    let back = Time::from_secs(2.0).min(from);
    let extra = (back.secs() / frame.secs().max(1e-6)).ceil() as usize + 1;
    thumbs_once(tools, path, pr, from - back, count + extra)
}

fn thumbs_once(tools: &Tools, path: &Path, pr: &Probe, from: Time, count: usize) -> Result<Vec<Thumb>> {
    let v = pr.video().ok_or_else(|| ManageError::Tool(format!("{} has no picture", path.display())))?;
    let args: Vec<String> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-v".into(),
        "info".into(),
        "-threads".into(),
        "2".into(),
        "-copyts".into(),
        "-ss".into(),
        secs_arg(pr.seek_arg(from)),
        "-i".into(),
        path.to_string_lossy().into_owned(),
        "-map".into(),
        format!("0:{}", v.index),
        "-an".into(),
        "-frames:v".into(),
        count.to_string(),
        "-vf".into(),
        format!("scale={THUMB_W}:{THUMB_H}:flags=area,format=gray,showinfo"),
        "-fps_mode".into(),
        "passthrough".into(),
        "-f".into(),
        "rawvideo".into(),
        "-".into(),
    ];
    let mut child = tools
        .cmd(&tools.ffmpeg)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ctx(|| "starting ffmpeg".into())?;
    let mut err = child.stderr.take().unwrap();
    let errs = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let mut raw = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut raw).ctx(|| "reading ffmpeg output".into())?;
    let status = child.wait().ctx(|| "waiting for ffmpeg".into())?;
    let log = errs.join().unwrap_or_default();
    if !status.success() {
        return Err(ManageError::Tool(format!("ffmpeg couldn't decode {}: {}", path.display(), log.lines().rev().take(3).collect::<Vec<_>>().join(" | "))));
    }
    let mut tb = v.tb;
    let mut pts = Vec::new();
    for line in log.lines() {
        if !line.contains("showinfo") {
            continue;
        }
        if let Some(i) = line.find("time_base:") {
            if let Some(t) = line[i + 10..].split(',').next().and_then(|x| Tb::parse(x.trim())) {
                tb = t;
            }
        }
        if let Some(i) = line.find(" pts:") {
            if let Some(p) = line[i + 5..].split_whitespace().next().and_then(|x| x.parse::<i64>().ok()) {
                pts.push(p);
            }
        }
    }
    let size = THUMB_W * THUMB_H;
    let n = raw.len() / size;
    // The filter can see one frame more than the encoder writes with -frames:v.
    pts.truncate(n);
    if pts.len() != n {
        return Err(ManageError::Tool(format!("ffmpeg gave {n} frames but {} timestamps for {}", pts.len(), path.display())));
    }
    let zero = pr.zero();
    Ok((0..n).map(|k| Thumb { t: tb.time(pts[k]) - zero, pixels: raw[k * size..(k + 1) * size].to_vec() }).collect())
}

/// The frame showing at source time `t`: the last decoded frame at or before it.
pub fn frame_at(frames: &[Thumb], t: Time) -> Option<&Thumb> {
    let tol = Time(1000);
    frames.iter().filter(|f| f.t <= t + tol).max_by_key(|f| f.t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timebases_to_flicks() {
        let tb = Tb::parse("1/15360").unwrap();
        assert_eq!(tb.time(512), Time::from_frames(1, Rate::FPS_30));
        assert_eq!(Tb::parse("1001/30000").unwrap().time(1), Time::from_frames(1, Rate::FPS_29_97));
        assert_eq!(Tb::parse("1/600").unwrap().time(-20), Time::from_millis(-33) - Time(705600000 / 3000));
        assert!(Tb::parse("0/1").is_none());
    }

    #[test]
    fn probe_json_to_media_info() {
        let j: J = serde_json::from_str(
            r#"{"streams":[
                {"index":0,"codec_type":"video","codec_name":"hevc","width":1920,"height":1080,"pix_fmt":"yuv420p10le",
                 "avg_frame_rate":"2997/100","time_base":"1/600","start_pts":0,"duration_ts":6000,"has_b_frames":2,
                 "color_range":"tv","color_space":"bt2020nc","color_transfer":"arib-std-b67","color_primaries":"bt2020",
                 "side_data_list":[{"side_data_type":"Display Matrix","rotation":-90}],"tags":{"creation_time":"x"}},
                {"index":1,"codec_type":"audio","codec_name":"aac","sample_rate":"44100","channels":1,"time_base":"1/44100","start_pts":0},
                {"index":2,"codec_type":"data","codec_name":"none","time_base":"1/600"},
                {"index":3,"codec_type":"video","codec_name":"mjpeg","disposition":{"attached_pic":1},"time_base":"1/90000"}],
              "format":{"format_name":"mov,mp4,m4a,3gp,3g2,mj2","start_time":"0.000000","duration":"10.01","size":"123",
                        "tags":{"creation_time":"2026-11-30T19:20:00.000000Z","com.apple.quicktime.make":"Apple"}}}"#,
        )
        .unwrap();
        let p = parse_probe(&j, 0).unwrap();
        let v = p.info.video.as_ref().unwrap();
        assert_eq!((p.info.kind, v.rotation, v.bit_depth, v.rate, v.stream_index), (MediaKind::Video, 90, 10, Rate::FPS_29_97, 0));
        assert_eq!(p.info.display_size(), Some((1080, 1920)));
        assert_eq!(p.info.duration, Time::from_secs(10.0));
        assert_eq!(p.info.audio.len(), 1);
        assert_eq!((p.info.file_size, p.info.container.as_str()), (123, "mov"));
        assert_eq!(p.info.creation_time.as_deref(), Some("2026-11-30T19:20:00.000000Z"));
        let still: J = serde_json::from_str(r#"{"streams":[{"index":0,"codec_type":"video","codec_name":"png","width":10,"height":10,"time_base":"1/25"}],"format":{"format_name":"png_pipe"}}"#).unwrap();
        assert_eq!(parse_probe(&still, 5).unwrap().info.duration, Time::MAX);
    }
}
