//! Opening each copy with ffprobe: does it open, what codec, how long, when was it shot. The
//! result is a `razor_core::MediaInfo`, so the ingest op can add the file without probing it
//! again. `Prober` is a trait so the app can plug razor-media's in-process probe in instead.

use crate::date::{utc_to_local, LocalDateTime};
use crate::device::ItemKind;
use anyhow::{bail, Context};
use razor_core::{AudioInfo, MediaInfo, MediaKind, Rate, Sar, Time, VideoInfo};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What a probe found.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeInfo {
    pub info: MediaInfo,
    /// The picture's codec, else the first sound stream's (`hevc`, `h264`, `aac`).
    pub codec: Option<String>,
    /// Seconds; None for stills.
    pub duration: Option<f64>,
    /// Capture time from the container, local to where it was shot.
    pub created: Option<LocalDateTime>,
    /// "Apple iPhone 17" when the file says.
    pub camera: Option<String>,
}

pub trait Prober {
    fn probe(&self, path: &Path, kind: ItemKind) -> anyhow::Result<ProbeInfo>;
}

/// The ffprobe command line tool.
#[derive(Clone, Debug)]
pub struct FfprobeCli {
    pub exe: PathBuf,
    /// Kill ffprobe if one file takes longer than this.
    pub timeout: Duration,
}

impl FfprobeCli {
    pub fn new(exe: impl Into<PathBuf>) -> FfprobeCli {
        FfprobeCli { exe: exe.into(), timeout: Duration::from_secs(60) }
    }

    /// `RAZOR_FFPROBE`, then next to this exe, then Razor's toolchain on F:, then PATH.
    pub fn find() -> Option<FfprobeCli> {
        let name = if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" };
        let mut tries: Vec<PathBuf> = Vec::new();
        if let Some(p) = std::env::var_os("RAZOR_FFPROBE") {
            tries.push(p.into());
        }
        if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
            tries.push(dir.join(name));
        }
        tries.push(PathBuf::from(r"F:\Space\Razor\Toolchain\FFmpeg\bin").join(name));
        if let Some(path) = std::env::var_os("PATH") {
            tries.extend(std::env::split_paths(&path).map(|d| d.join(name)));
        }
        tries.into_iter().find(|p| p.is_file()).map(FfprobeCli::new)
    }

    /// ffprobe's JSON for a file (format and streams).
    pub fn json(&self, path: &Path) -> anyhow::Result<Value> {
        let mut cmd = Command::new(&self.exe);
        cmd.args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().with_context(|| format!("starting {}", self.exe.display()))?;
        let mut out = child.stdout.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut s = Vec::new();
            let _ = out.read_to_end(&mut s);
            s
        });
        let err_reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            s
        });
        let start = Instant::now();
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break st;
            }
            if start.elapsed() > self.timeout {
                let _ = child.kill();
                let _ = child.wait();
                bail!("ffprobe took over {} s on {}", self.timeout.as_secs(), path.display());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let stdout = reader.join().unwrap_or_default();
        let stderr = err_reader.join().unwrap_or_default();
        if !status.success() {
            let msg = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("it exited with an error").trim().to_string();
            bail!("ffprobe can't open it: {msg}");
        }
        Ok(serde_json::from_slice(&stdout).context("reading ffprobe's output")?)
    }
}

impl Prober for FfprobeCli {
    fn probe(&self, path: &Path, kind: ItemKind) -> anyhow::Result<ProbeInfo> {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        parse(&self.json(path)?, kind, size)
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str()
}

fn num(v: &Value, k: &str) -> Option<f64> {
    match v.get(k)? {
        Value::String(s) => s.trim().parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn ratio(r: &str) -> Option<(u32, u32)> {
    let (a, b) = r.split_once('/')?;
    let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (a > 0 && b > 0 && (a as f64 / b as f64) <= 480.0).then_some((a, b))
}

fn tag<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get("tags")?.as_object()?.iter().find(|(name, _)| name.eq_ignore_ascii_case(k)).and_then(|(_, x)| x.as_str())
}

/// Capture time from QuickTime tags: Apple's local `creationdate` first, else `creation_time`
/// (UTC) turned into this PC's local time. Zeroed or 1904/1970 dates are ignored.
fn created(format: &Value, streams: &[Value]) -> Option<LocalDateTime> {
    let mut srcs = vec![format];
    srcs.extend(streams.iter());
    let sane = |t: LocalDateTime| (t.year >= 1990).then_some(t);
    for v in &srcs {
        if let Some((t, _)) = tag(v, "com.apple.quicktime.creationdate").and_then(LocalDateTime::parse_iso) {
            if let Some(t) = sane(t) {
                return Some(t);
            }
        }
    }
    for v in &srcs {
        if let Some((t, utc)) = tag(v, "creation_time").and_then(LocalDateTime::parse_iso) {
            if let Some(t) = sane(t) {
                return Some(if utc { utc_to_local(t) } else { t });
            }
        }
    }
    None
}

/// ffprobe's JSON to a `ProbeInfo`. `kind` is what the file name says it is (a photo stays a
/// still even when FFmpeg reads it as a one-frame video).
pub fn parse(j: &Value, kind: ItemKind, file_size: u64) -> anyhow::Result<ProbeInfo> {
    let empty = Value::Null;
    let format = j.get("format").unwrap_or(&empty);
    let streams: Vec<Value> = j.get("streams").and_then(|s| s.as_array()).cloned().unwrap_or_default();
    let video = streams.iter().find(|st| {
        s(st, "codec_type") == Some("video") && st.get("disposition").and_then(|d| d.get("attached_pic")).and_then(|a| a.as_i64()) != Some(1)
    });
    let audio: Vec<AudioInfo> = streams
        .iter()
        .filter(|st| s(st, "codec_type") == Some("audio"))
        .map(|st| AudioInfo {
            stream_index: num(st, "index").unwrap_or(0.0) as u32,
            sample_rate: num(st, "sample_rate").unwrap_or(0.0) as u32,
            channels: num(st, "channels").unwrap_or(0.0) as u16,
            codec: s(st, "codec_name").unwrap_or("").to_string(),
        })
        .collect();
    if video.is_none() && audio.is_empty() {
        bail!("no picture or sound in it");
    }
    let format_name = s(format, "format_name").unwrap_or("");
    let still_format = format_name.contains("image2") || format_name.ends_with("_pipe") || format_name == "webp_pipe";
    let mkind = if kind == ItemKind::Photo || (still_format && video.is_some()) {
        MediaKind::Image
    } else if video.is_some() {
        MediaKind::Video
    } else {
        MediaKind::Audio
    };
    let dur = num(format, "duration").or_else(|| streams.iter().filter_map(|st| num(st, "duration")).reduce(f64::max));
    let duration = match mkind {
        MediaKind::Image => Time::MAX,
        _ => match dur {
            Some(d) if d > 0.0 => Time::from_secs(d),
            _ => bail!("ffprobe found no length"),
        },
    };
    let vinfo = video.map(|v| {
        let pix = s(v, "pix_fmt").unwrap_or("").to_string();
        let depth = num(v, "bits_per_raw_sample").map(|b| b as u8).filter(|b| *b > 0).unwrap_or_else(|| {
            if pix.contains("16") {
                16
            } else if pix.contains("12") {
                12
            } else if pix.contains("10") {
                10
            } else {
                8
            }
        });
        // A still's "frame rate" is whatever the demuxer made up; give it a normal one.
        let rate = s(v, "r_frame_rate")
            .and_then(ratio)
            .or_else(|| s(v, "avg_frame_rate").and_then(ratio))
            .map(|(a, b)| a as f64 / b as f64)
            .filter(|fps| mkind != MediaKind::Image && *fps >= 1.0)
            .map(Rate::from_f64)
            .unwrap_or(Rate::FPS_30);
        // Variable frame rate: the average rate is off the nominal (r_frame_rate) one by more
        // than half a percent. Phones do this; stills never do.
        let nominal = s(v, "r_frame_rate").and_then(ratio).map(|(a, b)| a as f64 / b as f64).unwrap_or(0.0);
        let avg_fps = s(v, "avg_frame_rate").and_then(ratio).map(|(a, b)| a as f64 / b as f64).unwrap_or(0.0);
        let vfr = mkind != MediaKind::Image && nominal > 0.0 && avg_fps > 0.0 && (nominal - avg_fps).abs() / nominal > 0.005;
        let max_fps = if mkind == MediaKind::Image { 0.0 } else { nominal };
        let rot = v
            .get("side_data_list")
            .and_then(|l| l.as_array())
            .and_then(|l| l.iter().find_map(|sd| num(sd, "rotation")))
            .or_else(|| tag(v, "rotate").and_then(|r| r.parse::<f64>().ok().map(|r| -r)))
            .unwrap_or(0.0);
        // ffprobe gives counterclockwise degrees; the model wants clockwise, in quarter turns.
        let rotation = ((-rot / 90.0).round() as i32 * 90).rem_euclid(360);
        VideoInfo {
            width: num(v, "width").unwrap_or(0.0) as u32,
            height: num(v, "height").unwrap_or(0.0) as u32,
            rate,
            rotation,
            codec: s(v, "codec_name").unwrap_or("").to_string(),
            has_alpha: ["yuva", "rgba", "bgra", "argb", "abgr", "gbrap", "ya8", "ya16", "pal8"].iter().any(|a| pix.starts_with(a)),
            full_range: s(v, "color_range") == Some("pc") || pix.starts_with("yuvj"),
            pix_fmt: pix,
            bit_depth: depth,
            color_primaries: s(v, "color_primaries").unwrap_or("").to_string(),
            color_transfer: s(v, "color_transfer").unwrap_or("").to_string(),
            color_matrix: s(v, "color_space").unwrap_or("").to_string(),
            stream_index: num(v, "index").unwrap_or(0.0) as u32,
            sar: s(v, "sample_aspect_ratio").and_then(Sar::parse).unwrap_or_default(),
            vfr,
            avg_fps,
            max_fps,
        }
    });
    let codec = vinfo.as_ref().map(|v| v.codec.clone()).or_else(|| audio.first().map(|a| a.codec.clone())).filter(|c| !c.is_empty());
    let created = created(format, &streams);
    let make = tag(format, "com.apple.quicktime.make").or_else(|| tag(format, "make"));
    let model = tag(format, "com.apple.quicktime.model").or_else(|| tag(format, "model"));
    let camera = match (make, model) {
        (Some(a), Some(b)) if b.starts_with(a) => Some(b.to_string()),
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (a, b) => a.or(b).map(String::from),
    };
    let timecode = tag(format, "timecode").or_else(|| streams.iter().find_map(|st| tag(st, "timecode"))).map(String::from);
    let info = MediaInfo {
        kind: mkind,
        duration,
        video: vinfo,
        audio: if mkind == MediaKind::Image { vec![] } else { audio },
        container: format_name.split(',').next().unwrap_or("").to_string(),
        creation_time: created.map(|t| t.to_string()),
        timecode,
        file_size: num(format, "size").map(|x| x as u64).unwrap_or(file_size),
    };
    Ok(ProbeInfo { duration: if mkind == MediaKind::Image { None } else { dur }, info, codec, created, camera })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_iphone_clip() {
        // Trimmed ffprobe output of a real iPhone clip (vertical HEVC, display matrix -90).
        let j: Value = serde_json::from_str(
            r#"{"streams":[
              {"index":0,"codec_name":"hevc","codec_type":"video","width":1920,"height":1080,"pix_fmt":"yuv420p10le",
               "color_range":"tv","color_space":"bt2020nc","color_transfer":"arib-std-b67","color_primaries":"bt2020",
               "r_frame_rate":"60000/1001","avg_frame_rate":"220800/3683","duration":"6.136667",
               "side_data_list":[{"side_data_type":"Display Matrix","rotation":-90}]},
              {"index":1,"codec_name":"aac","codec_type":"audio","sample_rate":"48000","channels":2},
              {"index":2,"codec_type":"data"}],
             "format":{"format_name":"mov,mp4,m4a,3gp,3g2,mj2","duration":"6.136667","size":"15266038",
               "tags":{"creation_time":"2026-11-07T01:52:10.000000Z","com.apple.quicktime.make":"Apple",
                       "com.apple.quicktime.model":"iPhone 17","com.apple.quicktime.creationdate":"2026-11-06T19:52:10-0600"}}}"#,
        )
        .unwrap();
        let p = parse(&j, ItemKind::Video, 0).unwrap();
        let v = p.info.video.as_ref().unwrap();
        assert_eq!((v.width, v.height, v.rotation, v.bit_depth), (1920, 1080, 90, 10));
        assert_eq!(p.info.display_size(), Some((1080, 1920)));
        assert_eq!(v.rate, Rate::FPS_59_94);
        assert_eq!(p.codec.as_deref(), Some("hevc"));
        assert_eq!(p.info.kind, MediaKind::Video);
        assert_eq!(p.info.audio.len(), 1);
        assert_eq!(p.info.container, "mov");
        assert_eq!(p.info.file_size, 15266038);
        assert_eq!(p.created.unwrap().to_string(), "2026-11-06T19:52:10");
        assert_eq!(p.camera.as_deref(), Some("Apple iPhone 17"));
        assert!((p.duration.unwrap() - 6.136667).abs() < 1e-6);
    }

    #[test]
    fn photos_are_stills_and_empty_files_fail() {
        let j: Value = serde_json::from_str(
            r#"{"streams":[{"index":0,"codec_name":"hevc","codec_type":"video","width":4032,"height":3024,"pix_fmt":"yuvj420p"}],
                "format":{"format_name":"mov,mp4,m4a,3gp,3g2,mj2","size":"5906821"}}"#,
        )
        .unwrap();
        let p = parse(&j, ItemKind::Photo, 0).unwrap();
        assert_eq!(p.info.kind, MediaKind::Image);
        assert_eq!(p.info.duration, Time::MAX);
        assert!(p.duration.is_none());
        assert!(p.info.video.unwrap().full_range);
        assert!(parse(&serde_json::json!({"streams":[], "format":{}}), ItemKind::Video, 0).is_err());
        let no_len = serde_json::json!({"streams":[{"index":0,"codec_type":"video","codec_name":"hevc"}], "format":{}});
        assert!(parse(&no_len, ItemKind::Video, 0).is_err());
    }

    #[test]
    fn real_ffprobe_on_test_media() {
        // Runs when ffprobe and razor's test library are on this PC.
        let Some(ff) = FfprobeCli::find() else { return };
        let lib = Path::new(r"F:\Space\Razor\TestMedia\Library");
        let clip = lib.join(r"video\iPhone HEVC 4K Vertical.mov");
        if clip.exists() {
            let p = ff.probe(&clip, ItemKind::Video).unwrap();
            assert_eq!(p.codec.as_deref(), Some("hevc"));
            assert_eq!(p.info.display_size(), Some((2160, 3840)));
            assert_eq!(p.created.unwrap().date().to_string(), "2026-11-19");
        }
        let heic = lib.join(r"stills\Photo 12MP.heic");
        if heic.exists() {
            let p = ff.probe(&heic, ItemKind::Photo).unwrap();
            assert_eq!(p.info.kind, MediaKind::Image);
        }
        let dir = crate::testutil::scratch("probe");
        let junk = dir.join("junk.mov");
        std::fs::write(&junk, b"not a movie at all").unwrap();
        assert!(ff.probe(&junk, ItemKind::Video).is_err());
    }
}
