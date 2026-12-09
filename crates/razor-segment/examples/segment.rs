//! Run an AI mask job from the command line (the same path the app uses).
//!
//!   segment person <media> <start s> <end s> [refine]
//!   segment object <media> <start s> <end s> <frame s> <x,y> [x,y,-] ... [--box x,y,w,h] [refine]
//!
//! Clicks and the box are normalized upright frame coordinates; a trailing `,-` makes a click
//! exclude. Refine flags: --temporal 0.5 --smooth 4 --grow 2 --feather 3 --clip 0.05,0.95
//! --invert. --cache <dir> picks the matte cache (default F:\Space\Razor\Segment\Cache).

use razor_core::{MattePoint, MattePrompt, MatteRefine, MediaId, Time, TimeRange};
use razor_segment::{HelperConfig, SegmentRequest, Stage, submit};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn num(s: &str) -> Result<f64, String> {
    s.parse::<f64>().map_err(|_| format!("not a number: {s}"))
}

fn run(args: &[String]) -> Result<(), String> {
    let usage = "segment person <media> <start> <end> | segment object <media> <start> <end> <frame> <x,y[,-]>... [--box x,y,w,h]";
    if args.len() < 4 {
        return Err(usage.into());
    }
    let kind = args[0].as_str();
    let media = &args[1];
    let range = TimeRange::new(Time::from_secs(num(&args[2])?), Time::from_secs(num(&args[3])?));
    let mut refine = MatteRefine::default();
    let mut cache = String::from(r"F:\Space\Razor\Segment\Cache");
    let mut points = Vec::new();
    let mut rect = None;
    let mut frame = range.start;
    let mut i = 4;
    if kind == "object" {
        frame = Time::from_secs(num(args.get(4).ok_or(usage)?)?);
        i = 5;
    }
    while i < args.len() {
        let a = args[i].as_str();
        let v = args.get(i + 1).map(|s| s.as_str()).unwrap_or("");
        match a {
            "--temporal" => refine.temporal = num(v)?,
            "--smooth" => refine.smooth = num(v)?,
            "--grow" => refine.grow = num(v)?,
            "--feather" => refine.feather = num(v)?,
            "--clip" => {
                let (lo, hi) = v.split_once(',').ok_or("--clip lo,hi")?;
                refine.clip_black = num(lo)?;
                refine.clip_white = num(hi)?;
            }
            "--invert" => {
                refine.invert = true;
                i += 1;
                continue;
            }
            "--cache" => cache = v.to_string(),
            "--box" => {
                let p: Vec<f64> = v.split(',').map(num).collect::<Result<_, _>>()?;
                rect = Some([p[0], p[1], p[2], p[3]]);
            }
            click => {
                let parts: Vec<&str> = click.split(',').collect();
                if parts.len() < 2 {
                    return Err(format!("bad click {click}"));
                }
                points.push(MattePoint { x: num(parts[0])?, y: num(parts[1])?, include: parts.get(2) != Some(&"-") });
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    let prompt = match kind {
        "person" => MattePrompt::person(MediaId(0), range),
        "object" => MattePrompt::object(MediaId(0), range, frame, points, rect),
        _ => return Err(usage.into()),
    };
    let cfg = HelperConfig::detect(&cache);
    let mut cfg = cfg;
    cfg.cache_dir = cache.into();
    let req = SegmentRequest::from_file(&cfg, media, prompt, refine).map_err(|e| e.to_string())?;
    println!("rate {}/{}, rotation {}, key {}", req.rate.num, req.rate.den, req.rotation, req.keys(std::fs::metadata(media).map(|m| m.len()).unwrap_or(0)).full);
    let job = submit(&cfg, req);
    let mut last = String::new();
    while !job.is_finished() {
        let p = job.progress();
        let line = format!(
            "{:?} {:.0}% {}/{}{}",
            p.stage,
            p.fraction * 100.0,
            p.frames_done,
            p.frames_total,
            p.sec_per_frame.map(|s| format!(" {s:.3} s/frame")).unwrap_or_default()
        );
        if line != last && (p.stage != Stage::Masking || p.frames_done % 25 == 0) {
            println!("{line}");
            last = line;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let r = job.wait().map_err(|e| e.to_string())?;
    let st = &r.matte.manifest.stats;
    println!(
        "done in {:.1}s{}: {} frames {}x{} in {}",
        r.seconds,
        if r.cached { " (cached)" } else { "" },
        r.matte.len(),
        r.matte.manifest.width,
        r.matte.manifest.height,
        r.dir.display()
    );
    println!("stats: {st}");
    println!("timings: {:?}", r.timings);
    Ok(())
}
