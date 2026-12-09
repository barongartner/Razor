//! Command-line driver for razor-search, used for real runs against the helper.
//!
//! ```text
//! vsearch check
//! vsearch index --cache DIR [--force] [--interval S] [--views 1|3] FILE...
//! vsearch query --cache DIR [-k N] [--visual|--said] [--debug] [--transcript FILE=JSON]... "TEXT" FILE...
//! vsearch bench-text [N]
//! ```
//! Files are probed with ffprobe here only to build `MediaItem`s (razor-media does that in the app).

use anyhow::{Context, Result, bail};
use razor_core::{AnalysisEntry, AnalysisKind, JobStatus, MediaId, MediaInfo, MediaItem, MediaKind, Rate, Time, VideoInfo};
use razor_search::{HelperConfig, HelperTextEncoder, Index, Indexer, Progress, SearchOpts, TextEncoder};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

fn ffprobe() -> PathBuf {
    let p = PathBuf::from(r"F:\Space\Razor\Toolchain\FFmpeg\bin\ffprobe.exe");
    if p.exists() { p } else { PathBuf::from("ffprobe") }
}

fn probe(id: u64, path: &str) -> Result<MediaItem> {
    let out = Command::new(ffprobe())
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams", path])
        .output()
        .context("running ffprobe")?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let vs = streams.iter().find(|s| s["codec_type"] == "video");
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tif" | "tiff");
    let kind = if image {
        MediaKind::Image
    } else if vs.is_some() {
        MediaKind::Video
    } else {
        MediaKind::Audio
    };
    let dur: f64 = v["format"]["duration"].as_str().and_then(|d| d.parse().ok()).unwrap_or(0.0);
    let video = vs.map(|s| {
        let fr = s["avg_frame_rate"].as_str().unwrap_or("30/1");
        let mut it = fr.split('/');
        let (n, d): (f64, f64) = (it.next().and_then(|x| x.parse().ok()).unwrap_or(30.0), it.next().and_then(|x| x.parse().ok()).unwrap_or(1.0));
        VideoInfo {
            width: s["width"].as_u64().unwrap_or(0) as u32,
            height: s["height"].as_u64().unwrap_or(0) as u32,
            rate: Rate::from_f64(if d > 0.0 && n > 0.0 { n / d } else { 30.0 }),
            codec: s["codec_name"].as_str().unwrap_or("").into(),
            ..Default::default()
        }
    });
    Ok(MediaItem {
        id: MediaId(id),
        path: path.to_string(),
        name: Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or(path).to_string(),
        bin: None,
        info: MediaInfo {
            kind,
            duration: if image { Time::MAX } else { Time::from_secs(dur) },
            video,
            audio: vec![],
            container: ext,
            creation_time: None,
            timecode: None,
            file_size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        },
        proxy: None,
        label: Default::default(),
        rating: Default::default(),
        notes: String::new(),
        analysis: Default::default(),
        offline: false,
        markers: vec![],
        audio_role: None,
    })
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().cloned() else {
        bail!("usage: vsearch check | index | query | bench-text");
    };
    let mut cache = PathBuf::from(r"F:\Space\Razor\Cache");
    let mut files = Vec::new();
    let mut k = 10;
    let mut force = false;
    let mut views = 3;
    let mut interval = 2.0;
    let mut opts = SearchOpts::default();
    let mut debug = false;
    let mut transcripts: Vec<(String, String)> = Vec::new();
    let mut text = None;
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--cache" => {
                i += 1;
                cache = PathBuf::from(&args[i]);
            }
            "-k" => {
                i += 1;
                k = args[i].parse()?;
            }
            "--interval" => {
                i += 1;
                interval = args[i].parse()?;
            }
            "--force" => force = true,
            "--views" => {
                i += 1;
                views = args[i].parse()?;
            }
            "--visual" => opts.said = false,
            "--said" => opts.visual = false,
            "--debug" => debug = true,
            "--transcript" => {
                i += 1;
                let (f, j) = args[i].split_once('=').context("--transcript FILE=JSON")?;
                transcripts.push((f.to_string(), j.to_string()));
            }
            _ if cmd == "query" && text.is_none() => text = Some(a.clone()),
            _ => files.push(a.clone()),
        }
        i += 1;
    }
    opts.k = k;
    let cfg = HelperConfig::default();

    match cmd.as_str() {
        "check" => {
            println!("ssh: {}  host: {}", cfg.ssh.display(), cfg.host);
            let t = Instant::now();
            let c = cfg.check()?;
            println!("{c:?} ({:.2}s)", t.elapsed().as_secs_f64());
            if cfg.deploy()? {
                println!("deployed scripts {}", razor_search::helper::scripts_version());
            }
        }
        "bench-text" => {
            let n: usize = files.first().and_then(|x| x.parse().ok()).unwrap_or(5);
            let mut enc = HelperTextEncoder::new(cfg.clone());
            let qs = ["a goalie making a save", "crowd cheering", "sunset over the lake", "close-up of a phone", "hockey", "a red car", "two people talking"];
            let t = Instant::now();
            enc.embed(&[qs[0]])?;
            println!("cold (ssh + python + model load + query): {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
            let mut ms = Vec::new();
            for q in qs.iter().cycle().skip(1).take(n) {
                let t = Instant::now();
                enc.embed(&[q])?;
                ms.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            ms.sort_by(f64::total_cmp);
            println!("warm: median {:.0} ms, min {:.0} ms, max {:.0} ms over {n}", ms[ms.len() / 2], ms[0], ms[ms.len() - 1]);
            enc.shutdown();
        }
        "index" | "query" => {
            let mut items = Vec::new();
            for (n, f) in files.iter().enumerate() {
                let mut it = probe(n as u64 + 1, f)?;
                if let Some((_, j)) = transcripts.iter().find(|(tf, _)| tf == f) {
                    it.analysis.insert(AnalysisKind::Transcript, AnalysisEntry { path: j.clone(), status: JobStatus::Done, error: None });
                }
                items.push(it);
            }
            let mut index = Index::new(&cache, &cfg.model);
            for it in &items {
                index.add_media(it);
            }
            if cmd == "index" {
                let mut ix = Indexer { cfg: cfg.clone(), force, views, ..Indexer::default() };
                ix.opts.interval = interval;
                let refs: Vec<&MediaItem> = items.iter().collect();
                let t = Instant::now();
                let r = ix.run(&mut index, &refs, &mut |p| match &p {
                    Progress::Embedding { .. } => {}
                    _ => eprintln!("  {p:?}"),
                })?;
                println!(
                    "indexed {} media, {} frames in {:.1}s: extract {:.1}s, helper session {:.1}s (embed {:.1}s = {:.1} img/s), {} KB sent",
                    r.indexed.len(),
                    r.frames,
                    t.elapsed().as_secs_f64(),
                    r.extract_secs,
                    r.helper_secs,
                    r.embed_secs,
                    r.frames as f64 / r.embed_secs.max(1e-6),
                    r.bytes_sent / 1024
                );
                for (m, e) in &r.failed {
                    println!("FAILED {m}: {e}");
                }
                for e in index.entries() {
                    if let Some(emb) = &e.emb {
                        let s = &emb.meta.stats;
                        println!(
                            "  {:40} {:4} frames x{} views {:3} shots  {:15} extract {:.2}s  {:.0} KB",
                            e.name,
                            emb.len(),
                            emb.views(),
                            emb.meta.shots.len(),
                            s.extract_mode,
                            s.extract_secs,
                            s.bytes_sent as f64 / 1024.0
                        );
                    }
                }
            } else {
                let text = text.context("query text")?;
                let mut enc = HelperTextEncoder::new(cfg.clone());
                let t = Instant::now();
                let q = index.query_vector(Some(&mut enc), &text)?;
                let qms = t.elapsed().as_secs_f64() * 1000.0;
                let t = Instant::now();
                let hits = index.search(q.as_deref(), &text, &opts);
                let sms = t.elapsed().as_secs_f64() * 1000.0;
                println!("\"{text}\": embed {qms:.0} ms, search {sms:.1} ms, {} hits", hits.len());
                for h in &hits {
                    println!(
                        "  {:.3} {:6} {:40} {:7.2}-{:7.2}s best {:6.2}s {:?}{}",
                        h.score,
                        h.why.as_str(),
                        h.name,
                        h.range.start.secs(),
                        h.range.end.secs(),
                        h.best.secs(),
                        h.tags,
                        h.text.as_ref().map(|t| format!("  \"{t}\"")).unwrap_or_default()
                    );
                }
                if debug {
                    if let Some(q) = &q {
                        let bg: Vec<&[f32]> = razor_search::tags::BACKGROUND_PROMPTS.iter().filter_map(|p| index.prompts().get(p)).collect();
                        let sc = razor_search::rank::VisualScorer { q, background: bg, logit_scale: index.prompts().logit_scale };
                        for e in index.entries() {
                            if let Some(emb) = &e.emb {
                                // Whole-frame cosine, and the frame score the search uses.
                                let s: Vec<(f32, f32)> = (0..emb.len())
                                    .map(|i| {
                                        let (c, full) = sc.score(emb.view(i, 0));
                                        let best_view = (1..emb.views()).map(|v| sc.score(emb.view(i, v)).1).fold(0.0f32, f32::max);
                                        (c, razor_search::rank::frame_score(full, best_view, opts.view_lift))
                                    })
                                    .collect();
                                let bc = s.iter().map(|x| x.0).fold(f32::MIN, f32::max);
                                let bp = s.iter().map(|x| x.1).fold(f32::MIN, f32::max);
                                let mc = s.iter().map(|x| x.0).sum::<f32>() / s.len() as f32;
                                println!("    {:40} max cos {bc:.3} mean cos {mc:.3} max p {bp:.3}", e.name);
                            }
                        }
                    }
                }
                enc.shutdown();
            }
        }
        _ => bail!("unknown command {cmd}"),
    }
    Ok(())
}
