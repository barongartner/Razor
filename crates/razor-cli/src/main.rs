//! `razor-cli`: Razor without the UI, for the render helper (Debian 13 box at 10.0.0.9,
//! HD 8570 over Vulkan). Exports, test renders and analysis run here with the same Rust code
//! as the app, so an export matches the preview. Installed to `~/razor/bin/razor-cli` by
//! `helper/deploy.sh`.
//!
//! # Usage
//!
//! ```text
//! razor-cli info [--backend vulkan|gl|all] [--adapter SPEC]
//!     List every GPU adapter, which one `--adapter` would pick, the linked FFmpeg and its
//!     encoders, and host RAM. One `info` event carries it all.
//!
//! razor-cli test-frame <out.png> [--adapter SPEC] [--size WxH]
//!     Clear plus a shader test pattern (color bars, ramp, ellipse), read back, checked pixel
//!     by pixel against the same pattern computed on the CPU, saved as PNG. Default 1280x720.
//!
//! razor-cli render-frame <project.razorproj> <seconds>[,<seconds>...] <out.png>
//!                        [--sequence ID] [--remap FROM=TO]... [--size WxH | --width W]
//!                        [--renderer auto|gpu|cpu|fallback] [--adapter SPEC]
//!     Frames of a sequence (the active one unless --sequence s3) at the frames containing
//!     each time, as PNGs, at the sequence size unless --size (or --width, height following
//!     the canvas). Several times (up to 64, comma-separated) need `{n}` in the output path:
//!     it becomes 1, 2, 3... For the AI `look` tool and thumbnails.
//!     --renderer auto (default): razor-render on the GPU (gpu_compositor.rs), or the CPU
//!     compositor with a warning when no GPU opens. gpu / cpu force one. The CPU compositor
//!     (cpu_compositor.rs) draws media, nested sequences, Color Mattes, transform, opacity
//!     and dissolves, and refuses anything else (titles, effects, masks...) with kind
//!     "unsupported" and a list. --renderer fallback: the GPU matte-only renderer
//!     (background and full-frame Color Mattes), to check the bare GPU path on its own.
//!
//! razor-cli export <job.json> [--renderer auto|gpu|cpu] [--adapter SPEC] [--dry-run]
//!     Render and encode a sequence. Job file (razor_core::helper::HelperExportJob):
//!       {"project": "/home/baron/razor/jobs/x/Reel.razorproj",
//!        "remap": [["C:\\Users\\Baron\\Videos", "/home/baron/razor/media/x"]],
//!        "preset": {...razorproj-export's preset, passed through untouched...},
//!        "range": [0.0, 30.0] or null,
//!        "output": "/home/baron/razor/jobs/x/Reel.mp4",
//!        "sequence": "s3" (optional)}
//!     project and output may be Windows paths; the remap applies to them too. range null
//!     means the sequence's in/out marks, else the whole sequence. Every media file the
//!     sequence uses (nested sequences and multicam angles included) must exist after
//!     remapping, or it stops with "missing_media" before rendering. --dry-run stops after
//!     those checks and reports the plan (frames, size, fps, media list). The job may carry
//!     razor-export's extras (razor_export::job::ExportJob: "verify", "captions", "version").
//!     Frames come from --renderer (as render-frame; razor-render reads NV12 back from the
//!     GPU for 8-bit 4:2:0 presets) and sound from razor-audio's mixer (see integrate.rs),
//!     encoded and verified by razor-export against the same renderer. With the CPU
//!     compositor every frame of the range is checked first, so a timeline it can't draw
//!     stops with "unsupported" before encoding. Progress stages: "preparing", "render"
//!     (render and encode run together), "mux", "verify". The done detail is razor-export's
//!     ExportReport (with `times`: render_video, render_audio, encode, pipeline, verify
//!     seconds) plus "renderer" ("gpu" or "cpu") and a key of that name with its own split
//!     (gpu: decode, upload, composite, readback; cpu: decode, convert, composite). A file
//!     that fails verification ends with a "verify" error.
//!
//! razor-cli analyze <kind> <media> [--out PATH] [--remap FROM=TO]...
//!     kind: transcript, silences, scenes, beats, loudness, waveform, thumbnails, stabilize,
//!     color_stats, subject. Result defaults to <media>.<kind>.json next to the media.
//!     Ends with "not_linked" until razor-analysis is linked.
//!
//! razor-cli bench [<project.razorproj> <seconds>] [--frames N] [--size WxH] [--adapter SPEC]
//!                 [--sequence ID] [--remap FROM=TO]...
//!     Render one frame N times (default 120) without a readback, then with one per frame in
//!     each readback mode (GPU-side 8-bit conversion, CPU half-float conversion), and report
//!     fps and bus MB/s. No project: the demo at t=3, 1080x1920. HD 8570, 2026-12-08: 493 fps
//!     render only, 85 fps with GPU readback, 22 fps with CPU readback. HD 7670 (GL): 2 fps.
//!
//! razor-cli demo <out.razorproj> [--with-media PATH]
//!     Write a small project the fallback can draw fully (see demo.rs), for smoke tests.
//!     --with-media adds that file (any path, Windows ones too) as a clip at 6 to 9 s, to
//!     exercise remapping and the missing-media checks.
//! ```
//!
//! SPEC: `auto` (default: best non-CPU adapter that can render Rgba16Float frames, Vulkan
//! first), `vulkan`, `gl`, `cpu` (llvmpipe, only when asked), `#N` / `N` from `info`, or part
//! of the adapter name (`OLAND`, `TURKS`). `RAZOR_ADAPTER` sets the default.
//!
//! The helper has 4 GB of RAM and runs one heavy job at a time: start export, analyze and
//! bench as `flock ~/razor-helper.lock ~/razor/bin/razor-cli ...` so they queue behind other
//! work. razor-cli doesn't take the lock itself (a caller already holding it would deadlock).
//!
//! Remap rules are `FROM=TO`, split at the last `=`; matching ignores case and slash
//! direction and only matches whole path components; the longest rule wins
//! (razor_core::helper::PathRemap).
//!
//! On the helper the HD 7670 (TeraScale, no Vulkan) is only reachable over GL, with the
//! HD 8570 hidden: `only7670 ~/razor/bin/razor-cli test-frame t.png --adapter gl`. Without
//! `only7670`, `--adapter gl` lands on the HD 8570 (radeonsi). `only7670` goes through sudo,
//! which drops environment variables (RAZOR_ADAPTER, RAZOR_QUIET), so pass options as flags.
//! wgpu's GL backend falls back to Mesa's surfaceless EGL by itself when there's no display.
//!
//! # Output
//!
//! stdout carries one JSON object per line (razor_core::helper::HelperEvent, tagged by
//! "event"); human-readable notes go to stderr (silence them with RAZOR_QUIET=1).
//!
//! ```text
//! {"event":"start","command":"export","version":"0.1.0","detail":{...}}     always first
//! {"event":"gpu","name":"AMD Radeon R7 200 Series (RADV OLAND)","backend":"vulkan",
//!  "device_type":"discrete_gpu","driver":"radv","driver_info":"Mesa 25.0.7-2+deb13u1"}
//! {"event":"info","data":{"adapters":[...],"selected":1,"ffmpeg":{...},"host":{...}}}  info only
//! {"event":"progress","stage":"render","done":120,"total":900,"fps":31.5,"eta_s":24.8}
//! {"event":"warn","message":"no remap rule for F:\\Space\\Razor\\Cache"}
//! {"event":"done","elapsed_s":28.61,"output":"/home/baron/razor/jobs/x/Reel.mp4","detail":{...}}
//! {"event":"error","kind":"missing_media","message":"missing on the helper: /home/..."}
//! ```
//!
//! Progress events come at most about 4 times a second per stage, plus one when done equals
//! total. The last line is always `done` or `error` (a panic also prints an `error` line with
//! kind "internal"). Error kinds: usage, io, project, gpu, unsupported, missing_media,
//! not_linked, export (render, mix or encode failed), verify (written but failed
//! verification), internal.
//!
//! Exit codes: 0 done, 1 error, 2 usage, 3 not linked yet, 101 panic.

use razor_cli::commands;
use razor_cli::progress::Progress;
use razor_core::helper::HelperEvent;

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let ev = HelperEvent::Error { kind: "internal".into(), message: format!("panic: {info}") };
        if let Ok(s) = serde_json::to_string(&ev) {
            println!("{s}");
        }
        eprintln!("razor-cli panicked: {info}");
    }));
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut out = Progress::stdout();
    out.echo = std::env::var("RAZOR_QUIET").map(|v| v != "1").unwrap_or(true);
    let code = match commands::run(&argv, &mut out) {
        Ok(()) => 0,
        Err(e) => {
            out.error(&e);
            e.exit_code()
        }
    };
    std::process::exit(code);
}
