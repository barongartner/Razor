//! End-to-end check of exports on the render helper, run from the Windows side:
//!
//! ```text
//! cargo run -p razor-cli --example helper_reel -- [OUT_DIR]
//! cargo run -p razor-cli --example helper_reel -- --job DIR
//! ```
//!
//! `--job DIR` only writes the project (`Helper Reel.razorproj`, media paths of this machine's
//! library) and a `razor-cli export` job (`job.json`, output `DIR/Helper Reel.mp4`) into DIR,
//! for running razor-cli by hand on the helper against its own library copy.
//!
//! Builds a 15 s cuts-only 9:16 reel from razor-testkit library clips (the iPhone HEVC 10-bit
//! HLG clip stored landscape with rotation, the iPhone H.264 60p clip with its SYNC flash and
//! beep every second, Scene Cuts filled, the Talking Head, Shaky Handheld at 1:1) plus the
//! 120 BPM WAV as a music bed, exports it to the Instagram Reel preset with
//! `razor_export::helper::export_on_helper` (upload, `razor-cli export` under the helper lock,
//! copy back, probe), and prints the report and where the wall time went.
//!
//! Output (default `F:\Space\Razor\TestMedia\helper-export`): `Helper Reel.mp4`,
//! `Helper Reel.razorproj` (the project), `Helper Reel.json` (the report and timings).
//!
//! Timeline (30 fps), what to look for in frames:
//! - 0 to 3 s: iPhone HEVC from 1.0 s, fit. Upright: the red TOP label at the top.
//! - 3 to 6 s: iPhone H.264 60p from 2.0 s, fit (letterboxed). The white SYNC box shows at
//!   3.0, 4.0 and 5.0 s for 3 frames, with a 1 kHz beep on the same frames.
//! - 6 to 9 s: Scene Cuts from 2.0 s, fill (center crop).
//! - 9 to 12 s: Talking Head from 10.0 s (already vertical).
//! - 12 to 15 s: Shaky Handheld from 1.0 s, fit none (1:1 pixels, center of the 1080p frame).

use razor_core::ops::PlaceMode;
use razor_core::{Project, Rate, Time, TimeRange, Value};
use razor_export::helper::{HelperConfig, export_on_helper};
use razor_export::job::ExportJob;
use razor_export::{CancelToken, ExportSpec, Stage, VerifyOptions, preset};
use razor_testkit::{add_media, id};
use std::path::PathBuf;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let job_only = args.first().map(|a| a == "--job").unwrap_or(false);
    let dir = if job_only { args.get(1).cloned() } else { args.first().cloned() };
    let out_dir = PathBuf::from(dir.unwrap_or_else(|| r"F:\Space\Razor\TestMedia\helper-export".into()));
    std::fs::create_dir_all(&out_dir)?;
    let project = reel()?;
    let project_path = out_dir.join("Helper Reel.razorproj");
    project.save(&project_path)?;

    let preset = preset::find(&preset::builtin(), "instagram_reel").expect("instagram_reel preset").clone();
    let mut spec = ExportSpec::new(preset.clone(), out_dir.join("Helper Reel.mp4"));
    // One check per clip and on both sides of two cuts.
    let verify = VerifyOptions { frames: 9, min_psnr: 30.0 };
    spec.verify = Some(verify.clone());

    if job_only {
        let mut job = ExportJob::new("Helper Reel", project_path.to_string_lossy(), &preset, out_dir.join("Helper Reel.mp4").to_string_lossy());
        job.verify = Some(verify);
        job.save(&out_dir.join("job.json"))?;
        println!("{}", out_dir.join("job.json").display());
        return Ok(());
    }

    let cfg = HelperConfig::default();
    let started = Instant::now();
    let mut stages: Vec<(Stage, f64)> = Vec::new();
    let mut last_print = 0.0;
    let report = export_on_helper(&cfg, &project, &spec, &CancelToken::new(), &mut |p| {
        let t = started.elapsed().as_secs_f64();
        if stages.last().map(|s| s.0) != Some(p.stage) {
            stages.push((p.stage, t));
            eprintln!("{t:7.2}s  {:?}", p.stage);
        } else if t - last_print > 2.0 {
            last_print = t;
            eprintln!("{t:7.2}s  {:?} {}/{} ({:.1}/s)", p.stage, p.done, p.total, p.fps);
        }
    })?;
    let total = started.elapsed().as_secs_f64();
    // Wall time per stage as seen from here: until the next stage started.
    let mut wall = serde_json::Map::new();
    for (i, (s, t)) in stages.iter().enumerate() {
        let end = stages.get(i + 1).map(|n| n.1).unwrap_or(total);
        let e = wall.entry(format!("{s:?}").to_lowercase()).or_insert(serde_json::json!(0.0));
        *e = serde_json::json!(((e.as_f64().unwrap_or(0.0) + end - t) * 100.0).round() / 100.0);
    }
    let summary = serde_json::json!({"total_s": (total * 100.0).round() / 100.0, "stage_wall_s": wall, "report": report});
    let text = serde_json::to_string_pretty(&summary)?;
    std::fs::write(out_dir.join("Helper Reel.json"), &text)?;
    println!("{text}");
    Ok(())
}

fn reel() -> anyhow::Result<Project> {
    let mut p = Project::new("Helper Reel");
    let seq = p.active_sequence.expect("new project has a sequence");
    {
        let s = p.sequence_mut(seq).unwrap();
        s.settings.width = 1080;
        s.settings.height = 1920;
        s.settings.rate = Rate::FPS_30;
    }
    let (v1, a1, a2) = {
        let s = p.sequence(seq).unwrap();
        (s.video_tracks[0].id, s.audio_tracks[0].id, s.audio_tracks[1].id)
    };
    let sec = |s: f64| Time::from_secs(s).round_frame(Rate::FPS_30);
    let clips: [(&str, f64, f64, Option<&str>); 5] = [
        (id::IPHONE_HEVC_4K_VERTICAL, 1.0, 0.0, None),
        (id::IPHONE_H264_1080P60, 2.0, 3.0, None),
        (id::SCENE_CUTS, 2.0, 6.0, Some("fill")),
        (id::TALKING_HEAD, 10.0, 9.0, None),
        (id::SHAKY, 1.0, 12.0, Some("none")),
    ];
    for (asset, src_in, at, fit) in clips {
        let m = add_media(&mut p, asset);
        let items = p.add_clip(seq, m, Some(TimeRange::at(Time::from_secs(src_in), sec(3.0))), sec(at), Some(v1), Some(a1), PlaceMode::Overwrite)?;
        if let Some(fit) = fit {
            let v = items[0];
            let e = p.sequence(seq).unwrap().item(v).and_then(|i| i.effect("razor.transform")).map(|e| e.id).expect("transform");
            p.set_param(seq, v, e, "fit", Value::Choice(fit.into()), None)?;
        }
    }
    let music = add_media(&mut p, id::MUSIC_120_WAV);
    let bed = p.add_clip(seq, music, Some(TimeRange::at(Time::from_secs(0.5), sec(15.0))), Time::ZERO, None, Some(a2), PlaceMode::Overwrite)?[0];
    let e = p.sequence(seq).unwrap().item(bed).and_then(|i| i.effect("razor.volume")).map(|e| e.id).expect("volume");
    p.set_param(seq, bed, e, "level", Value::Float(-8.0), None)?;
    for m in &p.media {
        if m.offline {
            anyhow::bail!("{} isn't on this machine ({})", m.name, m.path);
        }
    }
    Ok(p)
}
