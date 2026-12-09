//! Builds the library manifests.
//!
//!   testkit-manifest [--root <dir>] [--no-sync]
//!       Probe every file in the spec with ffprobe, check it against what it was built to be,
//!       write <root>/manifest.json, and copy it plus <root>/truth/*.json into this crate (so
//!       the crate's compiled-in copies match). Exits 1 when a file is missing or wrong.
//!
//!   testkit-manifest --index-real <folder>... [--root <dir>]
//!       Index real footage read-only into <root>/manifest-real.json: ffprobe for video and
//!       audio, header reads for PNG and JPEG. Nothing is copied or changed. Keeps the `copied`
//!       list already in the file.
//!
//! Needs ffprobe on PATH. Run it through lowcargo.sh so ffprobe runs at below-normal priority.

use razor_core::MediaKind;
use razor_testkit::library::{self, Asset, AudioFacts, Manifest, RealFile, RealManifest, VideoFacts};
use razor_testkit::{probe, spec};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn today() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm), local offset ignored.
    let z = secs / 86400 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut root = library::root();
    let mut sync = true;
    let mut real: Vec<PathBuf> = Vec::new();
    let mut i = 0;
    let mut index_mode = false;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                root = PathBuf::from(&args[i]);
            }
            "--no-sync" => sync = false,
            "--index-real" => index_mode = true,
            a if index_mode => real.push(PathBuf::from(a)),
            a => {
                eprintln!("unknown argument {a}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let code = if index_mode { index_real(&root, &real) } else { build(&root, sync) };
    std::process::exit(code);
}

fn build(root: &Path, sync: bool) -> i32 {
    let mut assets = Vec::new();
    let mut problems = Vec::new();
    for s in spec::specs() {
        let path = library::join(root, s.file);
        if !path.is_file() {
            problems.push(format!("{}: missing {}", s.id, s.file));
            continue;
        }
        let pr = match probe::probe(&path, true) {
            Ok(p) => p,
            Err(e) => {
                problems.push(format!("{}: {e}", s.id));
                continue;
            }
        };
        for t in s.truth {
            if !library::join(root, t).is_file() {
                problems.push(format!("{}: truth file {t} missing", s.id));
            }
        }
        let a = Asset {
            id: s.id.to_string(),
            file: s.file.to_string(),
            what: s.what.to_string(),
            kind: pr.kind,
            tags: s.tags.iter().map(|t| t.to_string()).collect(),
            container: pr.container,
            size_bytes: pr.size_bytes,
            duration: (pr.duration * 1e6).round() / 1e6,
            video: pr.video,
            audio: pr.audio,
            timecode: pr.timecode,
            creation_time: pr.creation_time,
            expected: s.expected,
            truth: s.truth.iter().map(|t| t.to_string()).collect(),
            media_info: pr.media_info,
        };
        let actual = serde_json::to_value(&a).expect("asset json");
        let mut errs = Vec::new();
        spec::check(&a.expected, &actual, "", &mut errs);
        for e in errs {
            problems.push(format!("{}: {e}", s.id));
        }
        println!("{}", row(&a));
        assets.push(a);
    }
    let total: u64 = assets.iter().map(|a| a.size_bytes).sum();
    let m = Manifest {
        version: 1,
        generated: today(),
        note: "Razor test media. Built by crates/razor-testkit/gen/generate.sh on the render helper; checked and written by testkit-manifest. `expected` is what each file was built to be (checked against ffprobe), `media_info` is what a correct importer should read.".into(),
        total_bytes: total,
        assets,
    };
    let text = serde_json::to_string_pretty(&m).expect("manifest json");
    std::fs::write(root.join(library::MANIFEST_FILE), &text).expect("write manifest");
    println!("\n{} assets, {:.1} MB, written to {}", m.assets.len(), total as f64 / 1e6, root.join(library::MANIFEST_FILE).display());
    if sync {
        let krate = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        std::fs::write(krate.join("manifest.json"), &text).expect("write crate manifest");
        let tdir = krate.join("truth");
        std::fs::create_dir_all(&tdir).expect("truth dir");
        if let Ok(rd) = std::fs::read_dir(root.join("truth")) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().map(|x| x == "json").unwrap_or(false) {
                    std::fs::copy(&p, tdir.join(e.file_name())).expect("copy truth");
                }
            }
        }
        println!("synced manifest.json and truth/ into {}", krate.display());
    }
    if problems.is_empty() {
        println!("every file matches its spec");
        0
    } else {
        println!("\n{} problems:", problems.len());
        for p in &problems {
            println!("  {p}");
        }
        1
    }
}

fn row(a: &Asset) -> String {
    let v = a
        .video
        .as_ref()
        .map(|v| format!("{} {}x{} r{} {} {}f", v.codec, v.display_width, v.display_height, v.rotation, v.fps, v.frames))
        .unwrap_or_default();
    let au = a.audio.iter().map(|x| format!("{} {}k/{}", x.codec, x.sample_rate / 1000, x.channels)).collect::<Vec<_>>().join(" + ");
    format!("{:<24} {:>8.1} MB {:>7.2} s  {:<36} {}", a.id, a.size_bytes as f64 / 1e6, a.duration, v, au)
}

const VIDEO_EXT: &[&str] = &["mp4", "mov", "m4v", "mkv", "webm", "avi", "mxf", "mts", "m2ts", "3gp", "wmv", "flv"];
const AUDIO_EXT: &[&str] = &["wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "aif", "aiff", "wma"];

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn index_real(root: &Path, folders: &[PathBuf]) -> i32 {
    let mut files = Vec::new();
    for f in folders {
        walk(f, &mut files);
    }
    files.sort();
    let mut out: Vec<RealFile> = Vec::new();
    for p in &files {
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let kind = if VIDEO_EXT.contains(&ext.as_str()) {
            "video"
        } else if AUDIO_EXT.contains(&ext.as_str()) {
            "audio"
        } else if probe::is_still_ext(&ext) {
            "image"
        } else {
            continue;
        };
        let mut rf = RealFile { path: p.to_string_lossy().into_owned(), kind: kind.into(), ext: ext.clone(), size_bytes: size, ..Default::default() };
        let header = if kind == "image" { probe::image_header(p) } else { None };
        if let Some((codec, w, h, alpha)) = header {
            let rot = match probe::jpeg_exif_orientation(p) {
                Some(3 | 4) => 180,
                Some(5 | 6) => 90,
                Some(7 | 8) => 270,
                _ => 0,
            };
            let (dw, dh) = if rot % 180 == 90 { (h, w) } else { (w, h) };
            rf.video = Some(VideoFacts {
                codec,
                width: w,
                height: h,
                display_width: dw,
                display_height: dh,
                sar: "1:1".into(),
                frames: 1,
                rotation: rot,
                has_alpha: alpha,
                bit_depth: 8,
                ..Default::default()
            });
        } else {
            match probe::probe(p, false) {
                Ok(pr) => {
                    rf.kind = match pr.kind {
                        MediaKind::Video => "video",
                        MediaKind::Audio => "audio",
                        MediaKind::Image => "image",
                    }
                    .into();
                    rf.duration = (pr.duration * 1000.0).round() / 1000.0;
                    rf.video = pr.video;
                    rf.audio = pr.audio;
                    rf.device = pr.device;
                    rf.creation_time = pr.creation_time;
                }
                Err(e) => rf.error = Some(e),
            }
        }
        out.push(rf);
    }
    let summary = summarize(&out);
    let path = root.join(library::REAL_MANIFEST_FILE);
    let copied = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<RealManifest>(&s).ok())
        .map(|m| m.copied)
        .unwrap_or_default();
    let m = RealManifest {
        generated: today(),
        folders: folders.iter().map(|f| f.to_string_lossy().into_owned()).collect(),
        summary,
        files: out,
        copied,
    };
    std::fs::write(&path, serde_json::to_string_pretty(&m).expect("json")).expect("write real manifest");
    println!("{}", serde_json::to_string_pretty(&m.summary).unwrap());
    println!("{} files indexed into {}", m.files.len(), path.display());
    0
}

fn bump(map: &mut BTreeMap<String, (u64, u64)>, key: String, bytes: u64) {
    let e = map.entry(key).or_insert((0, 0));
    e.0 += 1;
    e.1 += bytes;
}

fn summarize(files: &[RealFile]) -> Value {
    let mut by_ext = BTreeMap::new();
    let mut vcodec = BTreeMap::new();
    let mut res = BTreeMap::new();
    let mut fps = BTreeMap::new();
    let mut rot = BTreeMap::new();
    let mut device = BTreeMap::new();
    let mut acodec = BTreeMap::new();
    let mut pixfmt = BTreeMap::new();
    let mut errors = 0;
    let mut video_seconds = 0.0;
    for f in files {
        bump(&mut by_ext, f.ext.clone(), f.size_bytes);
        if f.error.is_some() {
            errors += 1;
        }
        if let Some(v) = &f.video {
            let k = if f.kind == "image" { format!("image {}", v.codec) } else { v.codec.clone() };
            bump(&mut vcodec, k, f.size_bytes);
            if f.kind == "video" {
                bump(&mut res, format!("{}x{}", v.display_width, v.display_height), f.size_bytes);
                let r = if v.vfr { format!("{:.2} vfr", v.avg_fps) } else { format!("{:.3}", v.fps_value) };
                bump(&mut fps, r, f.size_bytes);
                bump(&mut rot, v.rotation.to_string(), f.size_bytes);
                bump(&mut pixfmt, v.pix_fmt.clone(), f.size_bytes);
                video_seconds += f.duration;
            }
        }
        if let Some(d) = &f.device {
            bump(&mut device, d.clone(), f.size_bytes);
        }
        for a in &f.audio {
            bump(&mut acodec, format!("{} {} Hz {} ch", a.codec, a.sample_rate, a.channels), f.size_bytes);
        }
    }
    let table = |m: BTreeMap<String, (u64, u64)>| -> Value {
        Value::Object(m.into_iter().map(|(k, (n, b))| (k, json!({"files": n, "mb": (b as f64 / 1e5).round() / 10.0}))).collect())
    };
    let _ = AudioFacts::default();
    json!({
        "files": files.len(),
        "total_mb": (files.iter().map(|f| f.size_bytes).sum::<u64>() as f64 / 1e5).round() / 10.0,
        "video_minutes": (video_seconds / 6.0).round() / 10.0,
        "probe_errors": errors,
        "by_extension": table(by_ext),
        "video_codecs": table(vcodec),
        "video_display_sizes": table(res),
        "video_frame_rates": table(fps),
        "video_rotation_cw": table(rot),
        "video_pix_fmts": table(pixfmt),
        "audio_streams": table(acodec),
        "devices": table(device),
    })
}
