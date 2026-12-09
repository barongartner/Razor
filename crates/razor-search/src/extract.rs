//! Picking and pulling sample frames. Only small JPEGs (about 6 KB each) go to the embedder.
//!
//! Strategy, cheapest first:
//! 1. **Keyframes, here.** One ffmpeg pass with `-skip_frame nokey`: the decoder only decodes
//!    intra frames, which phones put every 0.5 to 2 s and encoders put on hard cuts, so it is
//!    naturally shot-aware. Frames closer than `interval * 0.75` to the previous one are dropped.
//!    Measured on this PC: 1 to 4 s wall for 30 s to 6 min 1080p clips, one thread.
//! 2. **Gap fill.** Wherever samples are still more than `1.5 * interval` apart (long-GOP exports,
//!    screen recordings), or a known shot (razor-analysis scene cuts) has no sample, more frames
//!    are needed. The decode that costs is estimated in 1080p-frame units:
//!    - within `local_budget`: accurate seeks here (`-ss` before `-i`, one tiny ffmpeg each);
//!    - else, with a helper: the file is streamed to the helper's RAM disk (or its stick when big),
//!      decoded there on 4 cores under the helper lock, and deleted. Measured on a 5.6 min 1080p
//!      export with 8 s GOPs: 2.5 s copy + 24 s decode there, against 167 s of one core here;
//!    - else a local scan when it is under 4x the budget, otherwise keyframes only.
//!
//! Frames come out upright (ffmpeg applies rotation side data), scaled so the long side is
//! `frame_px`, as JPEG. Local ffmpeg runs single-threaded at below-normal priority.

use crate::helper::HelperConfig;
use anyhow::{Context, Result, bail};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct SampleOpts {
    /// Seconds between samples inside a shot.
    pub interval: f64,
    /// Cap per media; very long media get a wider interval.
    pub max_samples: usize,
    /// Long side of the extracted JPEG.
    pub frame_px: u32,
    /// ffmpeg mjpeg quality, 2 (best) to 31.
    pub jpeg_q: u32,
    pub ffmpeg: PathBuf,
    /// Decoder threads (1 keeps this PC quiet).
    pub threads: u32,
    /// Gap-fill decode allowed on this PC, in 1080p-frame units (a 1080p frame decodes in about
    /// 6 to 16 ms on one core here, so 600 is roughly 4 to 10 s).
    pub local_budget: f64,
}

impl Default for SampleOpts {
    fn default() -> Self {
        SampleOpts { interval: 2.0, max_samples: 1500, frame_px: 320, jpeg_q: 4, ffmpeg: find_ffmpeg(), threads: 1, local_budget: 600.0 }
    }
}

/// ffmpeg next to the Razor toolchain, else whatever is on PATH.
pub fn find_ffmpeg() -> PathBuf {
    let tool = PathBuf::from(r"F:\Space\Razor\Toolchain\FFmpeg\bin\ffmpeg.exe");
    if tool.exists() { tool } else { PathBuf::from("ffmpeg") }
}

/// A sampled frame.
#[derive(Clone, Debug)]
pub struct Frame {
    pub t: f64,
    pub jpeg: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct ExtractStats {
    pub mode: String,
    pub secs: f64,
    pub keyframes: usize,
    pub seeks: usize,
    pub bytes: u64,
}

/// Times still needing a frame: gaps longer than `1.5 * interval` get evenly spaced fills, and
/// every shot without a sample gets one just after its cut.
pub fn gap_targets(have: &[f64], duration: f64, shots: &[(f64, f64)], interval: f64) -> Vec<f64> {
    let mut have: Vec<f64> = have.to_vec();
    have.sort_by(f64::total_cmp);
    let mut want = Vec::new();
    for &(a, b) in shots {
        if b - a < 0.05 {
            continue;
        }
        if !have.iter().any(|&t| t >= a && t < b) {
            let t = a + (b - a).min(1.0) * 0.3;
            want.push(t);
            have.push(t);
        }
    }
    have.sort_by(f64::total_cmp);
    let mut edges = vec![-interval * 0.5];
    edges.extend(have.iter().copied());
    edges.push(duration + interval * 0.5);
    for w in edges.windows(2) {
        let (a, b) = (w[0], w[1]);
        let gap = b - a;
        if gap > interval * 1.5 {
            let n = (gap / interval).round().max(2.0) as usize;
            for i in 1..n {
                let t = a + gap * i as f64 / n as f64;
                if t >= 0.0 && t < duration {
                    want.push(t);
                }
            }
        }
    }
    want.sort_by(f64::total_cmp);
    want
}

/// Effective interval so a long media stays under `max_samples`.
pub fn effective_interval(duration: f64, opts: &SampleOpts) -> f64 {
    if duration.is_finite() && duration > 0.0 && opts.max_samples > 0 {
        opts.interval.max(duration / opts.max_samples as f64)
    } else {
        opts.interval
    }
}

fn scale_filter(px: u32) -> String {
    format!("scale='if(gt(iw,ih),{px},-2)':'if(gt(iw,ih),-2,{px})':flags=bilinear")
}

fn quiet(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Split ffmpeg's image2pipe mjpeg output into separate JPEGs by walking the JPEG markers (entropy
/// data never contains a bare 0xFF marker byte, it is stuffed as FF 00).
pub fn split_jpegs(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < data.len() {
        if !(data[i] == 0xFF && data[i + 1] == 0xD8) {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i + 2;
        let mut end = None;
        let mut in_scan = false;
        while j + 1 < data.len() {
            if data[j] != 0xFF {
                j += 1;
                continue;
            }
            let m = data[j + 1];
            if in_scan {
                if m == 0x00 || (0xD0..=0xD7).contains(&m) || m == 0xFF {
                    j += if m == 0xFF { 1 } else { 2 };
                    continue;
                }
                in_scan = false;
            }
            match m {
                0xD9 => {
                    end = Some(j + 2);
                    break;
                }
                0xD8 | 0x01 | 0xD0..=0xD7 => j += 2,
                0xFF => j += 1,
                _ => {
                    if j + 3 >= data.len() {
                        break;
                    }
                    let len = u16::from_be_bytes([data[j + 2], data[j + 3]]) as usize;
                    if m == 0xDA {
                        in_scan = true;
                    }
                    j += 2 + len;
                }
            }
        }
        match end {
            Some(e) => {
                out.push(data[start..e].to_vec());
                i = e;
            }
            None => break,
        }
    }
    out
}

/// `pts_time:` values from ffmpeg's showinfo lines, in order.
pub fn parse_showinfo_times(stderr: &str) -> Vec<f64> {
    stderr
        .lines()
        .filter(|l| l.contains("Parsed_showinfo") && l.contains("pts_time:"))
        .filter_map(|l| l.split("pts_time:").nth(1)?.split_whitespace().next()?.parse::<f64>().ok())
        .collect()
}

/// Run ffmpeg producing a stream of JPEGs on stdout with showinfo on stderr.
fn run_jpeg_pipe(opts: &SampleOpts, pre_input: &[String], input: &Path, vf: &str, post: &[String]) -> Result<(Vec<Vec<u8>>, Vec<f64>)> {
    let mut args: Vec<String> = pre_input.to_vec();
    args.push("-i".into());
    args.push(input.to_string_lossy().into_owned());
    args.extend(["-an", "-sn", "-dn", "-map", "0:v:0", "-vf", vf].map(String::from));
    args.extend(post.iter().cloned());
    run_ffmpeg_jpegs(opts, &args, input)
}

/// ffmpeg with the given input/filter args, ending in a JPEG stream on stdout.
fn run_ffmpeg_jpegs(opts: &SampleOpts, args: &[String], input: &Path) -> Result<(Vec<Vec<u8>>, Vec<f64>)> {
    let mut cmd = Command::new(&opts.ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "info", "-threads", &opts.threads.to_string()]);
    cmd.args(args);
    cmd.args(["-f", "image2pipe", "-c:v", "mjpeg", "-q:v", &opts.jpeg_q.to_string(), "-pix_fmt", "yuvj420p", "pipe:1"]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    quiet(&mut cmd);
    let mut child = cmd.spawn().with_context(|| format!("starting {}", opts.ffmpeg.display()))?;
    let mut err = child.stderr.take().unwrap();
    let errt = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let mut data = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut data)?;
    let status = child.wait()?;
    let stderr = errt.join().unwrap_or_default();
    if !status.success() {
        let tail: Vec<&str> = stderr.lines().rev().take(4).collect();
        bail!("ffmpeg failed on {}: {}", input.display(), tail.into_iter().rev().collect::<Vec<_>>().join(" | "));
    }
    Ok((split_jpegs(&data), parse_showinfo_times(&stderr)))
}

/// Pass 1: keyframes only, thinned to `min_gap`.
pub fn keyframes(path: &Path, min_gap: f64, opts: &SampleOpts) -> Result<Vec<Frame>> {
    let vf = format!("select='isnan(prev_selected_t)+gte(t-prev_selected_t\\,{min_gap:.3})',{},showinfo", scale_filter(opts.frame_px));
    let (jpegs, times) = run_jpeg_pipe(opts, &["-skip_frame".into(), "nokey".into()], path, &vf, &["-fps_mode".into(), "passthrough".into()])?;
    Ok(jpegs.into_iter().zip(times).map(|(jpeg, t)| Frame { t, jpeg }).collect())
}

/// One accurate frame at `t` (input seek, decodes from the keyframe before `t`).
pub fn frame_at(path: &Path, t: f64, opts: &SampleOpts) -> Result<Option<Frame>> {
    let vf = format!("{},showinfo", scale_filter(opts.frame_px));
    let (jpegs, _) = run_jpeg_pipe(opts, &["-ss".into(), format!("{t:.3}")], path, &vf, &["-frames:v".into(), "1".into()])?;
    // Input seeking restarts timestamps at the seek point, and an accurate seek lands on `t`.
    Ok(jpegs.into_iter().next().map(|jpeg| Frame { t, jpeg }))
}

/// Accurate frames at many times with one ffmpeg per `SEEK_BATCH` times: each time is its own
/// seeked input, the first frame of each is concatenated into one JPEG stream. Starting ffmpeg
/// is the expensive part on a busy PC (about 1 s at normal priority under load, 5 s below
/// normal), so batching matters more than the decode.
pub fn frames_at(path: &Path, times: &[f64], opts: &SampleOpts) -> Result<Vec<Frame>> {
    const SEEK_BATCH: usize = 12;
    let mut out = Vec::new();
    for batch in times.chunks(SEEK_BATCH) {
        let mut args: Vec<String> = Vec::new();
        for t in batch {
            args.extend(["-ss".into(), format!("{t:.3}"), "-i".into(), path.to_string_lossy().into_owned()]);
        }
        let mut fc = String::new();
        for i in 0..batch.len() {
            fc.push_str(&format!("[{i}:v:0]trim=end_frame=1,setpts=PTS-STARTPTS,{},setsar=1,format=yuvj420p[v{i}];", scale_filter(opts.frame_px)));
        }
        for i in 0..batch.len() {
            fc.push_str(&format!("[v{i}]"));
        }
        fc.push_str(&format!("concat=n={}:v=1:a=0,showinfo[out]", batch.len()));
        args.extend(["-filter_complex".into(), fc, "-map".into(), "[out]".into(), "-fps_mode".into(), "passthrough".into()]);
        match run_ffmpeg_jpegs(opts, &args, path) {
            Ok((jpegs, _)) if jpegs.len() == batch.len() => out.extend(batch.iter().zip(jpegs).map(|(&t, jpeg)| Frame { t, jpeg })),
            // A seek past the last frame drops one and the order can't be trusted: one by one.
            _ => {
                for &t in batch {
                    if let Some(f) = frame_at(path, t, opts)? {
                        out.push(f);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// One sequential pass decoding every frame, keeping one every `spacing` seconds.
pub fn scan(path: &Path, spacing: f64, opts: &SampleOpts) -> Result<Vec<Frame>> {
    let vf = format!("select='isnan(prev_selected_t)+gte(t-prev_selected_t\\,{spacing:.3})',{},showinfo", scale_filter(opts.frame_px));
    let (jpegs, times) = run_jpeg_pipe(opts, &[], path, &vf, &["-fps_mode".into(), "passthrough".into()])?;
    Ok(jpegs.into_iter().zip(times).map(|(jpeg, t)| Frame { t, jpeg }).collect())
}

/// Stream `path` to the helper, decode one frame every `spacing` seconds there (all frames, or
/// keyframes only), and get the JPEGs back. The helper deletes its copy whatever happens.
pub fn remote_scan(cfg: &HelperConfig, path: &Path, spacing: f64, keyframes_only: bool, opts: &SampleOpts) -> Result<Vec<Frame>> {
    let size = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?.len();
    let ext: String = path.extension().and_then(|e| e.to_str()).unwrap_or("bin").chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let remote = format!(
        "bash ~/{}/remote_scan.sh {size} {} {spacing:.3} {} {} {} {}",
        cfg.home,
        if ext.is_empty() { "bin" } else { &ext },
        opts.frame_px,
        opts.jpeg_q,
        keyframes_only as u8,
        cfg.lock_wait_secs
    );
    let mut cmd = cfg.ssh_command(&remote);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().with_context(|| format!("starting {}", cfg.ssh.display()))?;
    let mut stdin = child.stdin.take().unwrap();
    let src = path.to_path_buf();
    let writer = std::thread::spawn(move || -> std::io::Result<u64> {
        let mut f = std::fs::File::open(&src)?;
        let n = std::io::copy(&mut f, &mut stdin)?;
        drop(stdin);
        Ok(n)
    });
    let mut err = child.stderr.take().unwrap();
    let errt = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let mut data = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut data)?;
    let status = child.wait()?;
    let sent = writer.join().map_err(|_| anyhow::anyhow!("upload thread panicked"))?;
    let stderr = errt.join().unwrap_or_default();
    if !status.success() {
        let tail: Vec<&str> = stderr.lines().rev().take(4).collect();
        bail!("helper scan failed ({status}): {}", tail.into_iter().rev().collect::<Vec<_>>().join(" | "));
    }
    sent.with_context(|| "sending the file to the helper")?;
    let (jpegs, times) = (split_jpegs(&data), parse_showinfo_times(&stderr));
    Ok(jpegs.into_iter().zip(times).map(|(jpeg, t)| Frame { t, jpeg }).collect())
}

/// Sample a video. `shots` are known shot spans in seconds (from scene analysis), may be empty.
/// `fps` and `pixels` (width * height) steer the cost estimate; `remote` allows the helper scan.
pub fn sample_video(
    path: &Path,
    duration: f64,
    shots: &[(f64, f64)],
    fps: f64,
    pixels: f64,
    remote: Option<&HelperConfig>,
    opts: &SampleOpts,
) -> Result<(Vec<Frame>, ExtractStats)> {
    let t0 = Instant::now();
    let interval = effective_interval(duration, opts);
    let mut frames = keyframes(path, interval * 0.75, opts)?;
    let keyframe_count = frames.len();
    let shots_full: Vec<(f64, f64)> = if shots.is_empty() { vec![(0.0, duration)] } else { shots.to_vec() };
    let want = gap_targets(&frames.iter().map(|f| f.t).collect::<Vec<_>>(), duration, &shots_full, interval);
    let mut mode = "keyframes".to_string();
    let mut seeks = 0;
    if !want.is_empty() {
        // Cost in 1080p-frame decodes. A seek decodes half a GOP on average plus startup.
        let mp = (pixels / (1920.0 * 1080.0)).max(0.05);
        let gop_secs = if keyframe_count > 1 { duration / keyframe_count as f64 } else { duration };
        let seek_cost = want.len() as f64 * (gop_secs * fps * 0.5 + 10.0) * mp;
        let scan_cost = duration * fps * mp;
        let have: Vec<f64> = frames.iter().map(|f| f.t).collect();
        let near = |t: f64| have.iter().any(|h| (h - t).abs() < interval * 0.6);
        let mut done = false;
        if seek_cost <= opts.local_budget {
            mode = "keyframes+seek".into();
            frames.extend(frames_at(path, &want, opts)?);
            seeks = want.len();
            done = true;
        } else if let Some(cfg) = remote {
            match remote_scan(cfg, path, interval, false, opts) {
                Ok(extra) => {
                    mode = "keyframes+helper-scan".into();
                    frames.extend(extra.into_iter().filter(|f| !near(f.t)));
                    done = true;
                }
                Err(e) => mode = format!("keyframes (helper scan failed: {e:#})"),
            }
        }
        if !done {
            if scan_cost <= opts.local_budget * 4.0 {
                mode = "keyframes+scan".into();
                frames.extend(scan(path, interval, opts)?.into_iter().filter(|f| !near(f.t)));
            } else if mode == "keyframes" {
                mode = "keyframes (sparse)".into();
            }
        }
    }
    frames.sort_by(|a, b| a.t.total_cmp(&b.t));
    frames.dedup_by(|a, b| (a.t - b.t).abs() < 0.04);
    let bytes = frames.iter().map(|f| f.jpeg.len() as u64).sum();
    Ok((frames, ExtractStats { mode, secs: t0.elapsed().as_secs_f64(), keyframes: keyframe_count, seeks, bytes }))
}

/// A still image: one frame at t = 0.
pub fn sample_image(path: &Path, opts: &SampleOpts) -> Result<(Vec<Frame>, ExtractStats)> {
    let t0 = Instant::now();
    let vf = format!("{},showinfo", scale_filter(opts.frame_px));
    let (jpegs, _) = run_jpeg_pipe(opts, &[], path, &vf, &["-frames:v".into(), "1".into()])?;
    let frames: Vec<Frame> = jpegs.into_iter().take(1).map(|jpeg| Frame { t: 0.0, jpeg }).collect();
    let bytes = frames.iter().map(|f| f.jpeg.len() as u64).sum();
    Ok((frames, ExtractStats { mode: "image".into(), secs: t0.elapsed().as_secs_f64(), keyframes: 0, seeks: 0, bytes }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_get_filled_and_shots_get_one() {
        // Keyframes every 0.5 s for 4 s: nothing missing.
        let have: Vec<f64> = (0..8).map(|i| i as f64 * 0.5).collect();
        assert!(gap_targets(&have, 4.0, &[(0.0, 4.0)], 2.0).is_empty());
        // Only one keyframe at 0 in a 10 s clip: fills every ~2 s.
        let w = gap_targets(&[0.0], 10.0, &[(0.0, 10.0)], 2.0);
        assert!(w.len() >= 4, "{w:?}");
        assert!(w.windows(2).all(|p| p[1] - p[0] <= 3.0));
        assert!(w.iter().all(|&t| t > 0.0 && t < 10.0));
        // A shot from 4 to 5 s with no keyframe gets a sample inside it.
        let w = gap_targets(&[0.0, 1.0, 2.0, 3.0, 5.5, 6.5], 7.0, &[(0.0, 4.0), (4.0, 5.0), (5.0, 7.0)], 2.0);
        assert!(w.iter().any(|&t| (4.0..5.0).contains(&t)), "{w:?}");
    }

    #[test]
    fn interval_grows_for_long_media() {
        let o = SampleOpts { max_samples: 100, ..SampleOpts::default() };
        assert_eq!(effective_interval(60.0, &o), 2.0);
        assert_eq!(effective_interval(1000.0, &o), 10.0);
        assert_eq!(effective_interval(f64::INFINITY, &o), 2.0);
    }

    #[test]
    fn splits_concatenated_jpegs() {
        // Two minimal marker streams: SOI, APP0 (len 4), SOS (len 2) + entropy with stuffed FF00
        // and a restart marker, EOI.
        let one: Vec<u8> = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x01, 0x02, 0xFF, 0xDA, 0x00, 0x02, 0x11, 0xFF, 0x00, 0x22, 0xFF, 0xD0, 0x33, 0xFF, 0xD9];
        let mut data = vec![0x00];
        data.extend(&one);
        data.extend(&one);
        let parts = split_jpegs(&data);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0], one);
        // Truncated stream: the complete one survives.
        let parts = split_jpegs(&data[..data.len() - 3]);
        assert_eq!(parts.len(), 1);
    }

    #[test]
    fn reads_showinfo() {
        let s = "[Parsed_showinfo_2 @ 0x1] n:   0 pts:      0 pts_time:0       duration:512\n\
                 [Parsed_showinfo_2 @ 0x1] n:   1 pts:  15360 pts_time:1.5     duration:512\n\
                 [Parsed_showinfo_2 @ 0x1] color_range:pc\n";
        assert_eq!(parse_showinfo_times(s), vec![0.0, 1.5]);
    }
}
