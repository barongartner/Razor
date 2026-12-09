//! What runs on the helper for each heavy job: the bash body, how much free memory it needs,
//! and which files come back. Plus the `run.sh` wrapper every job runs inside and the parser
//! for the log lines it prints.
//!
//! Layout on the helper (all under `~/razor/analysis`):
//! - `bin/`: scripts from this repo's `helper/analysis/` (uploaded when they change)
//! - `media/<key>.<ext>`: uploaded originals, reused by every job on that media; pruned
//!   oldest-first past `MEDIA_CACHE_BYTES`
//! - `media/<key>.proxy.mp4`: the proxy, kept so scenes, stabilize and subject jobs decode the
//!   small file instead of the original
//! - `luts/<hash>.cube`: the color conversions HDR and wide-gamut proxies bake in, one per
//!   conversion (named by content), copied into the job folder as `razor.cube`
//! - `jobs/<id>/`: one folder per job: `run.sh`, `log`, `pid`, `exit`, outputs. Deleted once
//!   the outputs are home.
//!
//! `run.sh` takes `flock ~/razor-helper.lock` (the lock export and every other Razor helper
//! job share), checks `MemAvailable` against the job's need (waiting up to 10 minutes for
//! memory to free up), runs the body at `nice 5`, and finishes with `RAZOR_EXIT <code>`.

use crate::formats::{FORMAT_VERSION, SceneCut, Scenes, pick_cuts};
use crate::proxy::ProxySpec;

pub const ROOT: &str = "razor/analysis";
pub const MEDIA_CACHE_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// Scripts shipped inside the binary and uploaded to `bin/` on first use.
pub const SCRIPTS: &[(&str, &str)] = &[
    ("transcribe.py", include_str!("../../../helper/analysis/transcribe.py")),
    ("subject.py", include_str!("../../../helper/analysis/subject.py")),
];

pub fn media_dir() -> String {
    format!("{ROOT}/media")
}
pub fn lut_dir() -> String {
    format!("{ROOT}/luts")
}
pub fn job_dir(tag: &str) -> String {
    format!("{ROOT}/jobs/{tag}")
}

/// One job's work on the helper.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteJob {
    /// Bash run inside the job folder with `set -e`.
    pub body: String,
    /// Free memory (MB) needed before starting.
    pub mem_mb: u64,
    /// Files in the job folder to bring back.
    pub outputs: Vec<String>,
    /// Number of `RAZOR_STAGE` steps, for overall progress.
    pub stages: u32,
}

fn q(s: &str) -> String {
    crate::helper::sq(s)
}

const FF: &str = "nice -n 5 ffmpeg -hide_banner -nostdin -loglevel error -y";

/// Time limit (seconds) for a step expected to take about `work`: generous, but a hung process
/// can't sit on the shared helper lock forever.
fn limit(work: f64, floor: f64) -> u64 {
    work.max(floor).ceil() as u64
}

/// Proxy of `media` from `input` (path relative to the helper home). `lut` is the helper path
/// of `ProxySpec::lut` for this media's color space (uploaded beforehand), None for Rec.709
/// sources. Output `proxy.mp4`.
pub fn proxy_job(input: &str, spec: &ProxySpec, media: &crate::jobs::MediaRef, lut: Option<&str>) -> RemoteJob {
    let color = media.color_space();
    let args: Vec<String> = spec.ffmpeg_args(media.width, media.height, &color, "razor.cube", "proxy.mp4").iter().map(|a| q(a)).collect();
    let copy_lut = lut.map(|l| format!("cp \"$HOME\"/{} razor.cube\n", q(l))).unwrap_or_default();
    let dur = media.duration;
    RemoteJob {
        body: format!("echo 'RAZOR_STAGE 0 1'\n{copy_lut}razor_run {} {FF} -i \"$HOME\"/{} {}\n", limit(dur * 6.0, 600.0), q(input), args.join(" ")),
        mem_mb: 700,
        outputs: vec!["proxy.mp4".into()],
        stages: 1,
    }
}

/// Scene scores for every frame from `scdet` at 320 px; keeps candidates over
/// `Scenes::CANDIDATE_MIN` in `scenes.txt` (`<time> <score>` lines, then `frames <n>`).
pub fn scenes_job(input: &str, dur: f64) -> RemoteJob {
    let body = format!(
        "echo 'RAZOR_STAGE 0 1'\nrazor_run {lim} {FF} -i \"$HOME\"/{} -map 0:v:0 -an -fps_mode passthrough -vf 'scale=w=320:h=320:force_original_aspect_ratio=decrease:force_divisible_by=2,scdet=threshold={min},metadata=mode=print:file=scd.txt' -f null - -progress pipe:1 -nostats\n\
awk '/^frame:/{{for(i=1;i<=NF;i++) if ($i ~ /^pts_time:/) t=substr($i,10); n++}} /^lavfi.scd.score=/{{s=substr($0,17)+0; if (s>={min}) print t, s}} END{{print \"frames\", n}}' scd.txt > scenes.txt\nrm -f scd.txt\n",
        q(input),
        min = Scenes::CANDIDATE_MIN,
        lim = limit(dur * 2.0, 300.0)
    );
    RemoteJob { body, mem_mb: 400, outputs: vec!["scenes.txt".into()], stages: 1 }
}

/// Parse `scenes.txt` into `Scenes` with the default threshold.
pub fn parse_scenes(text: &str, duration: f64, threshold: f32) -> Scenes {
    let mut cands = Vec::new();
    let mut frames = 0;
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(a), Some(b)) = (it.next(), it.next()) else { continue };
        if a == "frames" {
            frames = b.parse().unwrap_or(0);
            continue;
        }
        if let (Ok(t), Ok(s)) = (a.parse::<f64>(), b.parse::<f32>()) {
            cands.push(SceneCut { t: (t * 1e6).round() / 1e6, score: s });
        }
    }
    cands.sort_by(|a, b| a.t.total_cmp(&b.t));
    let cuts = pick_cuts(&cands, threshold, 0.25);
    Scenes { version: FORMAT_VERSION, threshold, cuts, candidates: cands, duration, frames }
}

/// Analysis size for stabilize and subject: long side at most this.
pub const ANALYSIS_LONG_SIDE: u32 = 960;

/// vid.stab motion detection at up to 960 px, then the global motions through
/// `vidstabtransform`'s debug output (it writes them while configuring, so one frame is
/// enough). Outputs `global_motions.trf`, `pts.txt` (presentation times) and `size.txt`.
pub fn stabilize_job(input: &str, dur: f64) -> RemoteJob {
    let l = ANALYSIS_LONG_SIDE;
    // Never upscale (the input may already be the 540 px proxy).
    let scale = format!("scale=w=min({l}\\,iw):h=min({l}\\,ih):force_original_aspect_ratio=decrease:force_divisible_by=2");
    let body = format!(
        "IN=\"$HOME\"/{inp}\n\
nice -n 5 ffprobe -v error -select_streams v:0 -show_entries packet=pts_time -of csv=p=0 \"$IN\" > pts.txt\n\
nice -n 5 ffprobe -v error -show_entries format=start_time -of csv=p=0 \"$IN\" > start.txt\n\
echo 'RAZOR_STAGE 0 1'\n\
razor_run {lim} {FF} -i \"$IN\" -map 0:v:0 -an -fps_mode passthrough -vf '{scale},vidstabdetect=shakiness=6:accuracy=15:stepsize=6:result=t.trf' -f null - -progress pipe:1 -nostats\n\
rm -f global_motions.trf\n\
razor_run 300 nice -n 5 ffmpeg -hide_banner -nostdin -y -i \"$IN\" -map 0:v:0 -an -vf '{scale},vidstabtransform=input=t.trf:debug=1,showinfo' -frames:v 1 -f null - 2> info.txt\n\
grep -o ' s:[0-9]*x[0-9]*' info.txt | head -1 | tr -d ' s:' > size.txt\n\
rm -f t.trf info.txt\n",
        inp = q(input),
        lim = limit(dur * 4.0, 600.0)
    );
    RemoteJob { body, mem_mb: 500, outputs: vec!["global_motions.trf".into(), "pts.txt".into(), "start.txt".into(), "size.txt".into()], stages: 1 }
}

/// Motion-interpolated render of `[start, start + dur)` seconds of `input` at `fps`
/// ("120/1"), capped at 1920 px on the long side. Output `flow.mp4`, exactly `dur` long.
///
/// minterpolate can only make frames between two real ones, so it reads 0.25 s past the end
/// and the output is cut back to `dur`. Speed on the helper (inside the lock): about 14 output
/// frames a second at 640x360 and 5.5 at 960x540; 1080p is roughly 1.5.
pub fn flow_job(input: &str, start: f64, dur: f64, fps: razor_core::Rate) -> RemoteJob {
    let body = format!(
        "echo 'RAZOR_STAGE 0 1'\nrazor_run {lim} {FF} -ss {start:.6} -t {read:.6} -i \"$HOME\"/{} -map 0:v:0 -an -vf 'scale=w=min(1920\\,iw):h=min(1920\\,ih):force_original_aspect_ratio=decrease:force_divisible_by=2,minterpolate=fps={num}/{den}:mi_mode=mci:mc_mode=aobmc:me_mode=bidir:vsbmc=1,format=yuv420p' -t {dur:.6} -c:v libx264 -preset veryfast -crf 16 -g 12 -bf 0 -tune fastdecode -movflags +faststart -progress pipe:1 -nostats flow.mp4\n",
        q(input),
        read = dur + 0.25,
        num = fps.num,
        den = fps.den,
        // About 2 s per output frame is the worst case expected (1080p on a busy helper).
        lim = limit(2.0 * dur * fps.fps(), 1800.0)
    );
    RemoteJob { body, mem_mb: 900, outputs: vec!["flow.mp4".into()], stages: 1 }
}

/// faster-whisper on an uploaded 16 kHz WAV (`speech.wav` in the job folder).
pub fn transcript_job(model: &str, dur: f64) -> RemoteJob {
    // Measured peaks: small.en int8 894 MB, base.en 641 MB.
    let mem = if model.starts_with("small") { 1400 } else if model.starts_with("medium") { 2600 } else { 900 };
    RemoteJob {
        body: format!(
            "echo 'RAZOR_STAGE 0 1'\nrazor_run {} nice -n 5 \"$HOME\"/cb/bin/python \"$HOME\"/{ROOT}/bin/transcribe.py speech.wav transcript.json --model {} --threads 4\nrm -f speech.wav\n",
            limit(dur * 2.0, 600.0),
            q(model)
        ),
        mem_mb: mem,
        outputs: vec!["transcript.json".into()],
        stages: 1,
    }
}

/// Subject boxes for auto reframe (`helper/analysis/subject.py`). Output `subject.json`.
pub fn subject_job(input: &str, dur: f64) -> RemoteJob {
    RemoteJob {
        body: format!(
            "echo 'RAZOR_STAGE 0 1'\nrazor_run {} nice -n 5 \"$HOME\"/cb/bin/python \"$HOME\"/{ROOT}/bin/subject.py \"$HOME\"/{} subject.json\n",
            limit(dur, 300.0),
            q(input)
        ),
        mem_mb: 500,
        outputs: vec!["subject.json".into()],
        stages: 1,
    }
}

/// The full `run.sh` for a job.
pub fn run_script(id: u64, label: &str, lock: &str, job: &RemoteJob) -> String {
    format!(
        r#"#!/bin/bash
# Razor analysis job {id}: {label}
cd "$(dirname "$0")"
mkdir -p "$HOME/tmp"; export TMPDIR="$HOME/tmp"
echo "RAZOR_STATE waiting"
exec 9>>"$HOME/{lock}"
flock 9
echo "RAZOR_STATE running"
need={mem}
avail=0
for i in $(seq 1 24); do
  avail=$(awk '/MemAvailable/{{print int($2/1024)}}' /proc/meminfo)
  [ "$avail" -ge "$need" ] && break
  [ "$i" = 1 ] && echo "RAZOR_INFO waiting for memory: $avail MB free, this job needs $need MB"
  sleep 5
done
if [ "$avail" -lt "$need" ]; then
  echo "RAZOR_ERROR only $avail MB free on the helper, this job needs $need MB"
  echo 75 > exit; echo "RAZOR_EXIT 75"; exit 75
fi
echo "RAZOR_INFO $avail MB free"
# Run a step with a time limit. `timeout --foreground` keeps it in this process group, so
# cancelling the job still kills it. Retry up to twice when it dies by SIGILL, SIGABRT, SIGBUS,
# SIGFPE or SIGSEGV: the MKL in ~/cb has been seen running AVX-512 code on this AVX-only CPU.
# Never retried: normal errors, timeouts (124) and kills (137, 143).
razor_run() {{
  local lim=$1; shift
  local rc=0 attempt
  for attempt in 1 2 3; do
    rc=0
    timeout --foreground -k 10 "$lim" "$@" || rc=$?
    case $rc in
      132|134|135|136|139) echo "RAZOR_INFO step died by signal $((rc - 128)), retrying";;
      *) break;;
    esac
  done
  [ $rc = 124 ] && echo "RAZOR_ERROR step took over $lim s and was stopped"
  return $rc
}}
(
set -e
{body}
)
rc=$?
echo $rc > exit
echo "RAZOR_EXIT $rc"
"#,
        mem = job.mem_mb,
        body = job.body
    )
}

/// Start command: writes `run.sh` from stdin and launches it detached (survives the SSH
/// connection and Razor quitting), recording its pid (also its process group, via setsid).
pub fn start_command(tag: &str) -> String {
    let d = job_dir(tag);
    format!("mkdir -p {d} && cat > {d}/run.sh && cd {d} && rm -f exit log && (setsid nohup bash run.sh > log 2>&1 < /dev/null & echo $! > pid)")
}

/// Follow a job's log from the start until it ends (replays everything when re-attaching
/// after a restart).
pub fn attach_command(tag: &str) -> String {
    let d = job_dir(tag);
    format!("cd {d} 2>/dev/null || {{ echo 'RAZOR_GONE'; exit 0; }}; if [ -f exit ]; then cat log; elif kill -0 $(cat pid 2>/dev/null) 2>/dev/null; then tail -n +1 -F log --pid=$(cat pid) 2>/dev/null; else cat log; echo 'RAZOR_DIED'; fi")
}

/// Kill a job's whole process group (ffmpeg, python, the flock waiter).
pub fn kill_command(tag: &str) -> String {
    let d = job_dir(tag);
    format!("cd {d} 2>/dev/null && p=$(cat pid 2>/dev/null) && {{ kill -TERM -- -$p 2>/dev/null; sleep 1; kill -KILL -- -$p 2>/dev/null; echo 130 > exit; }}; true")
}

pub fn cleanup_command(tag: &str) -> String {
    format!("rm -rf {}", job_dir(tag))
}

/// Delete the oldest cached uploads until the cache fits in `max_bytes`, and job folders
/// nobody has touched for a week (their Razor never came back for the results).
pub fn prune_command(max_bytes: u64) -> String {
    format!(
        "find {ROOT}/jobs -mindepth 1 -maxdepth 1 -type d -mtime +7 -exec rm -rf {{}} + 2>/dev/null; cd {} 2>/dev/null && ls -1t | while read f; do s=$(stat -c %s \"$f\"); t=$((${{t:-0}}+s)); [ $t -gt {max_bytes} ] && rm -f \"$f\"; done; true",
        media_dir()
    )
}

/// A parsed log line.
#[derive(Clone, Debug, PartialEq)]
pub enum LogLine {
    Waiting,
    Running,
    Stage(u32, u32),
    /// 0..1 within the current stage.
    Progress(f64),
    /// FFmpeg `out_time_us`, seconds.
    OutTime(f64),
    Info(String),
    Error(String),
    Exit(i32),
    /// The job folder is gone (cleaned up, or the helper was rebuilt).
    Gone,
    /// The job's process isn't running and never wrote an exit code (helper rebooted).
    Died,
    Other(String),
}

pub fn parse_log_line(line: &str) -> LogLine {
    let l = line.trim();
    if l == "RAZOR_STATE waiting" {
        return LogLine::Waiting;
    }
    if l == "RAZOR_STATE running" {
        return LogLine::Running;
    }
    if l == "RAZOR_GONE" {
        return LogLine::Gone;
    }
    if l == "RAZOR_DIED" {
        return LogLine::Died;
    }
    if let Some(r) = l.strip_prefix("RAZOR_STAGE ") {
        let mut it = r.split_whitespace().filter_map(|v| v.parse().ok());
        if let (Some(a), Some(b)) = (it.next(), it.next()) {
            return LogLine::Stage(a, b);
        }
    }
    if let Some(r) = l.strip_prefix("RAZOR_EXIT ") {
        if let Ok(c) = r.trim().parse() {
            return LogLine::Exit(c);
        }
    }
    if let Some(r) = l.strip_prefix("RAZOR_INFO ") {
        return LogLine::Info(r.to_string());
    }
    if let Some(r) = l.strip_prefix("RAZOR_ERROR ") {
        return LogLine::Error(r.to_string());
    }
    if let Some(r) = l.strip_prefix("PROGRESS ") {
        if let Ok(p) = r.trim().parse() {
            return LogLine::Progress(p);
        }
    }
    if let Some(r) = l.strip_prefix("out_time_us=") {
        if let Ok(us) = r.trim().parse::<f64>() {
            return LogLine::OutTime(us / 1e6);
        }
    }
    LogLine::Other(l.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines() {
        assert_eq!(parse_log_line("RAZOR_STATE running"), LogLine::Running);
        assert_eq!(parse_log_line("RAZOR_EXIT 0"), LogLine::Exit(0));
        assert_eq!(parse_log_line("RAZOR_STAGE 1 2"), LogLine::Stage(1, 2));
        assert_eq!(parse_log_line("out_time_us=2500000"), LogLine::OutTime(2.5));
        assert_eq!(parse_log_line("PROGRESS 0.5"), LogLine::Progress(0.5));
        assert!(matches!(parse_log_line("frame=12"), LogLine::Other(_)));
    }

    #[test]
    fn scenes_parse() {
        let t = "0.033 3.5\n2 28.7\n2.033 4.0\n4 20.8\n6 28.4\nframes 240\n";
        let s = parse_scenes(t, 8.0, 10.0);
        assert_eq!(s.frames, 240);
        assert_eq!(s.cut_times().len(), 3);
        assert_eq!(s.cuts[0].t, 2.0);
        assert_eq!(s.shots().len(), 4);
        assert_eq!(s.candidates.len(), 5);
    }

    fn media_ref(primaries: &str, transfer: &str, matrix: &str) -> crate::jobs::MediaRef {
        crate::jobs::MediaRef {
            id: razor_core::MediaId(1),
            path: "abc.mov".into(),
            key: "abc".into(),
            duration: 60.0,
            has_video: true,
            has_audio: true,
            audio_stream: Some(1),
            width: 1920,
            height: 1080,
            fps: 30.0,
            transfer: transfer.into(),
            still: false,
            video: Some(razor_core::VideoInfo {
                width: 1920,
                height: 1080,
                codec: "hevc".into(),
                pix_fmt: "yuv420p10le".into(),
                bit_depth: 10,
                color_primaries: primaries.into(),
                color_transfer: transfer.into(),
                color_matrix: matrix.into(),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn script_has_lock_and_body() {
        let m = media_ref("bt709", "bt709", "bt709");
        let j = proxy_job("razor/analysis/media/abc.mov", &ProxySpec::default(), &m, None);
        assert!(!j.body.contains("razor.cube"), "Rec.709 needs no LUT");
        assert!(j.body.contains("scale=960:540:flags=bicubic,format=yuv420p"));
        let hlg = media_ref("bt2020", "arib-std-b67", "bt2020nc");
        let hdr = proxy_job("razor/analysis/media/abc.mov", &ProxySpec::default(), &hlg, Some("razor/analysis/luts/0123.cube"));
        assert!(hdr.body.contains("cp \"$HOME\"/'razor/analysis/luts/0123.cube' razor.cube\n"));
        assert!(hdr.body.contains("lut3d=file=razor.cube:interp=tetrahedral"));
        assert!(hdr.body.contains("'-color_trc' 'bt709'") && !hdr.body.contains("arib"), "{}", hdr.body);
        let s = run_script(7, "proxy", "razor-helper.lock", &j);
        assert!(s.contains("flock 9"));
        assert!(s.contains("libx264"));
        assert!(s.contains("need=700"));
        assert!(s.contains("razor_run 600 nice -n 5 ffmpeg"), "proxy step runs under the time limit");
        assert!(start_command("ab-7").contains("razor/analysis/jobs/ab-7"));
        assert!(flow_job("m.mov", 1.0, 2.0, razor_core::Rate::new(120, 1)).body.contains("minterpolate=fps=120/1:"));
    }
}
