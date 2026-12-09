//! End to end on real files: testsrc2 clips with the frame number burned in (made on the render
//! helper by `tests/gen_media.sh`, kept in `F:\Space\Razor\TestMedia\manage`).
//!
//! Each test builds a project with trims, speed changes, reverse, a speed ramp, a transition,
//! nested and unused sequences, a subclip and a media marker, runs a job, opens the result, and
//! checks that at every sampled timeline moment the new project draws the same frame as the
//! old one (decoded with FFmpeg and compared). Side-by-side PNGs of a few moments land in the
//! output folder to look at.
//!
//! They need the clips and FFmpeg, and the exact-trim test needs the helper, so they're
//! ignored by default: `lowcargo.sh test -p razor-manage --test media_e2e -- --ignored`.

use razor_core::ops::PlaceMode;
use razor_core::*;
use razor_manage::archive::{self, ArchiveOptions, Format};
use razor_manage::consolidate::{self, Intermediate, Options, Scope, TrimMode};
use razor_manage::ff::{self, Probe, Tools};
use razor_manage::{Ctl, Helper};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const MEDIA: &str = r"F:\Space\Razor\TestMedia\manage";
const CLIPS: [&str; 6] = ["Count H264.mp4", "Count HEVC.mov", "Count 25 Open GOP.mp4", "Count ProRes.mov", "Tune.m4a", "Still.png"];

fn clip(name: &str) -> PathBuf {
    Path::new(MEDIA).join(name)
}

fn out_dir(name: &str) -> PathBuf {
    let d = Path::new(MEDIA).join("out").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.parent().unwrap()).unwrap();
    d
}

fn ready() -> Option<Tools> {
    let tools = Tools::detect();
    if !tools.available() || CLIPS.iter().any(|c| !clip(c).is_file()) {
        eprintln!("test media or FFmpeg missing; run tests/gen_media.sh first");
        return None;
    }
    Some(tools)
}

fn import(p: &mut Project, tools: &Tools, name: &str) -> MediaId {
    let path = clip(name);
    let pr = ff::probe(tools, &path).unwrap();
    p.import_media(&path.to_string_lossy(), pr.info, None).unwrap()
}

fn secs(s: f64) -> Time {
    Time::from_secs(s)
}

fn r(a: f64, b: f64) -> Option<TimeRange> {
    Some(TimeRange::new(secs(a), secs(b)))
}

struct Built {
    p: Project,
    game: SequenceId,
    h264: MediaId,
}

/// The test edit (sequence "Game", 640x360 at 30 fps):
/// - 0.0 H264 2-4 s, cross dissolve into
/// - 2.0 H264 12-13.5 s at 2x
/// - 3.0 Open GOP 25 fps 3-5 s reversed (two sound streams)
/// - 5.5 HEVC (rotated, open GOP) 5-6 s at 0.5x
/// - 8.0 H264 15-17 s with a speed ramp 100% to 50% to 200%
/// - 10.5 ProRes 24 fps 1-3 s
/// - 13.0 a still
/// - music on A2 from 6 s
/// plus an unused sequence, a subclip of H264 17.5-18.5 s and a marker on H264 at 12.5 s.
fn build(tools: &Tools) -> Built {
    let mut p = Project::new("Manage Test");
    let game = p.active_sequence.unwrap();
    p.set_sequence_settings(game, SequenceSettings { width: 640, height: 360, rate: Rate::FPS_30, ..SequenceSettings::default() }).unwrap();
    p.rename_sequence(game, "Game").unwrap();
    let h264 = import(&mut p, tools, CLIPS[0]);
    let hevc = import(&mut p, tools, CLIPS[1]);
    let open = import(&mut p, tools, CLIPS[2]);
    let prores = import(&mut p, tools, CLIPS[3]);
    let tune = import(&mut p, tools, CLIPS[4]);
    let still = import(&mut p, tools, CLIPS[5]);
    let s = p.sequence(game).unwrap();
    let (v1, a1, a2) = (s.video_tracks[0].id, s.audio_tracks[0].id, s.audio_tracks[1].id);
    let a = p.add_clip(game, h264, r(2.0, 4.0), secs(0.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    let b = p.add_clip(game, h264, r(12.0, 13.5), secs(2.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    p.set_speed(game, b[0], 2.0, false, false).unwrap();
    p.set_speed(game, b[1], 2.0, false, false).unwrap();
    p.add_transition(game, v1, secs(2.0), "razor.transition.cross_dissolve", secs(0.5), TransitionAlign::Center).unwrap();
    let _ = a;
    let c = p.add_clip(game, open, r(3.0, 5.0), secs(3.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    for id in &c {
        p.reverse_item(game, *id).unwrap();
    }
    let d = p.add_clip(game, hevc, r(5.0, 6.0), secs(5.5), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    for id in &d {
        p.set_speed(game, *id, 0.5, false, false).unwrap();
    }
    let e = p.add_clip(game, h264, r(15.0, 17.0), secs(8.0), Some(v1), None, PlaceMode::Overwrite).unwrap();
    p.set_speed_ramp(game, e[0], &[(Time::ZERO, 100.0, Interp::Linear), (secs(1.0), 50.0, Interp::EaseInOut), (secs(1.5), 200.0, Interp::Linear)]).unwrap();
    p.add_clip(game, prores, r(1.0, 3.0), secs(10.5), Some(v1), None, PlaceMode::Overwrite).unwrap();
    p.add_clip(game, still, None, secs(13.0), Some(v1), None, PlaceMode::Overwrite).unwrap();
    p.add_clip(game, tune, r(5.0, 12.0), secs(6.0), None, Some(a2), PlaceMode::Overwrite).unwrap();
    // An unused sequence that only uses ProRes.
    let settings = p.sequence(game).unwrap().settings.clone();
    let other = p.add_sequence("Unused Cut", settings);
    let ov1 = p.sequence(other).unwrap().video_tracks[0].id;
    p.add_clip(other, prores, r(5.0, 7.0), Time::ZERO, Some(ov1), None, PlaceMode::Overwrite).unwrap();
    p.create_subclip(h264, TimeRange::new(secs(17.5), secs(18.5)), "Late Goal", None).unwrap();
    p.add_media_marker(h264, secs(12.5), "Shot", MarkerKind::Standard, Label::Red).unwrap();
    p.set_active_sequence(game).unwrap();
    p.validate().unwrap();
    Built { p, game, h264 }
}

/// (media, source time) for every media layer drawn at sequence time `t`, transitions opened.
fn drawn(p: &Project, seq: SequenceId, t: Time) -> Vec<(MediaId, Time)> {
    fn walk(l: &Layer, out: &mut Vec<(MediaId, Time)>) {
        match &l.source {
            LayerSource::Media { media, time, .. } => out.push((*media, *time)),
            LayerSource::Transition { from, to, .. } => {
                for x in [from, to].into_iter().flatten() {
                    walk(x, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(g) = resolve_frame(p, seq, t) {
        for l in &g.layers {
            walk(l, &mut out);
        }
    }
    out
}

struct Decoder<'a> {
    tools: &'a Tools,
    probes: HashMap<String, Probe>,
}

impl Decoder<'_> {
    /// The small gray frames around source time `t` and the index of the one showing at `t`
    /// (stills: their one frame).
    fn around(&mut self, p: &Project, m: MediaId, t: Time) -> (Vec<ff::Thumb>, usize) {
        let mi = p.media(m).unwrap();
        let pr = self.probes.entry(mi.path.clone()).or_insert_with(|| ff::probe(self.tools, Path::new(&mi.path)).unwrap()).clone();
        let t = if mi.info.kind == MediaKind::Image { Time::ZERO } else { t };
        let f = mi.info.video.as_ref().unwrap().rate.frame_duration();
        let frames = ff::thumbs(self.tools, Path::new(&mi.path), &pr, (t - f.scale(3.0)).max(Time::ZERO), 8).unwrap();
        let at = ff::frame_at(&frames, t).unwrap_or_else(|| panic!("no frame of {} at {}", mi.name, t)).t;
        let k = frames.iter().position(|x| x.t == at).unwrap();
        (frames, k)
    }
    fn frame(&mut self, p: &Project, m: MediaId, t: Time) -> ff::Thumb {
        let (f, k) = self.around(p, m, t);
        f[k].clone()
    }
}

/// Compare what both projects draw at many timeline moments. `exact`: frames must be bit for
/// bit the same; otherwise nearly the same (transcodes). Returns how many frames were compared.
fn compare_timelines(tools: &Tools, old: &Project, new: &Project, seq: SequenceId, exact: bool) -> usize {
    let mut dec = Decoder { tools, probes: HashMap::new() };
    let end = old.sequence(seq).unwrap().duration();
    let mut ts: Vec<Time> = Vec::new();
    let step = Time::from_frames(5, Rate::FPS_30);
    let mut t = Time::ZERO;
    while t < end {
        ts.push(t);
        t += step;
    }
    // Inside the cross dissolve, frame by frame.
    ts.extend((54..66).map(|f| Time::from_frames(f, Rate::FPS_30)));
    let mut n = 0;
    let mut bad = Vec::new();
    for t in ts {
        let (a, b) = (drawn(old, seq, t), drawn(new, seq, t));
        assert_eq!(a.len(), b.len(), "layer count differs at {t}");
        for ((ma, ta), (mb, tb)) in a.into_iter().zip(b) {
            let (around, k) = dec.around(old, ma, ta);
            let fa = around[k].clone();
            let fb = dec.frame(new, mb, tb);
            n += 1;
            // Transcodes: nearly the same, and closer to the right frame than to its neighbours.
            let nearest = [k.checked_sub(1), Some(k + 1)].into_iter().flatten().filter_map(|j| around.get(j)).filter(|x| x.hash() != fa.hash()).map(|x| x.diff(&fb)).fold(f64::INFINITY, f64::min);
            let ok = if exact { fa.hash() == fb.hash() } else { fa.diff(&fb) <= 4.0 && fa.diff(&fb) < nearest };
            if !ok {
                bad.push(format!("{t}: {} at {} vs {} at {} (diff {:.2})", old.media(ma).unwrap().name, ta, new.media(mb).unwrap().name, tb, fa.diff(&fb)));
            }
        }
    }
    assert!(bad.is_empty(), "{} of {n} frames differ:\n{}", bad.len(), bad.join("\n"));
    n
}

/// Side-by-side PNG (before left, after right) of what V1 shows at `t`, for a person to look at.
fn side_by_side(tools: &Tools, old: &Project, new: &Project, seq: SequenceId, t: Time, png: &Path) {
    let (a, b) = (drawn(old, seq, t), drawn(new, seq, t));
    let (Some(&(ma, ta)), Some(&(mb, tb))) = (a.last(), b.last()) else { return };
    let mut dec = Decoder { tools, probes: HashMap::new() };
    let (fa, fb) = (dec.frame(old, ma, ta), dec.frame(new, mb, tb));
    let (pa, pb) = (&old.media(ma).unwrap().path, &new.media(mb).unwrap().path);
    let (ra, rb) = (ff::probe(tools, Path::new(pa)).unwrap(), ff::probe(tools, Path::new(pb)).unwrap());
    let st = std::process::Command::new(&tools.ffmpeg)
        .args(["-v", "error", "-y", "-ss", &ff::secs_arg(ra.seek_arg(fa.t)), "-i", pa, "-ss", &ff::secs_arg(rb.seek_arg(fb.t)), "-i", pb])
        .args(["-filter_complex", "[0:v]scale=-2:240[a];[1:v]scale=-2:240[b];[a][b]hstack", "-frames:v", "1"])
        .arg(png)
        .status()
        .unwrap();
    assert!(st.success());
}

#[test]
#[ignore]
fn consolidate_stream_copy_keeps_every_frame() {
    let Some(tools) = ready() else { return };
    let Built { p, game, h264 } = build(&tools);
    let dest = out_dir("Stream Copy");
    let mut o = Options::consolidate(&dest);
    o.scope = Scope::Sequences { ids: vec![game] };
    o.min_saving = 0.05;
    o.verify_samples = 40;
    let mut ctl = Ctl::quiet();
    let plan = consolidate::plan(&p, &tools, &o, &mut ctl).unwrap();
    eprintln!("{}", plan.summary());
    for m in &plan.media {
        eprintln!("  {}: {:?} {} pieces ({})", m.name, m.action, m.pieces.len(), m.why);
    }
    assert!(plan.estimated_bytes < plan.source_bytes);
    let rep = consolidate::execute(&p, &plan, &tools, None, &mut ctl).unwrap();
    eprintln!("{}", rep.text());
    assert!(rep.checks.len() >= 15 && rep.checks_ok(), "{:#?}", rep.checks.iter().filter(|c| !c.ok).collect::<Vec<_>>());

    // Open what was written, like the app would.
    let np = Project::load(&rep.project_file).unwrap();
    np.validate().unwrap();
    assert_eq!(np.sequences.len(), 1, "the unused sequence is left out");
    assert!(np.media.iter().all(|m| Path::new(&m.path).starts_with(&dest)), "every file in the new folder");
    assert!(np.settings.cache_dir.starts_with(&*dest.to_string_lossy()));
    // H264 is used at 2-4 s and 12-19 s (with the subclip): two files.
    let pieces: Vec<&MediaItem> = np.media.iter().filter(|m| m.name.starts_with("Count H264")).collect();
    assert_eq!(pieces.len(), 2, "{:?}", pieces.iter().map(|m| &m.name).collect::<Vec<_>>());
    assert!(pieces.iter().all(|m| m.info.duration < secs(12.0)));
    // The marker at 12.5 s and the subclip moved with the second piece.
    let second = pieces.iter().find(|m| !m.markers.is_empty()).unwrap();
    let off = secs(12.5) - second.markers[0].time;
    assert!(off > Time::ZERO);
    let sc = &np.subclips[0];
    assert_eq!((sc.media, sc.range.start + off), (second.id, secs(17.5)));
    assert!(np.media(h264).is_some());
    // The second sound stream of the Open GOP clip still plays its own stream.
    let open_audio: Vec<u32> = np.sequence(game).unwrap().audio_tracks[1].items.iter().filter_map(|i| match i.kind {
        ItemKind::Media { stream: Stream::Audio { index }, media, .. } if np.media(media).unwrap().name.contains("Open") => Some(index),
        _ => None,
    }).collect();
    let open_media = np.media.iter().find(|m| m.name.contains("Open")).unwrap();
    assert_eq!(open_audio, vec![open_media.info.audio[1].stream_index]);

    let n = compare_timelines(&tools, &p, &np, game, true);
    eprintln!("{n} timeline frames identical before and after");
    for (k, t) in [0.5, 2.0, 2.4, 4.0, 6.5, 8.6, 9.5, 11.0, 13.5].into_iter().enumerate() {
        side_by_side(&tools, &p, &np, game, secs(t), &dest.join(format!("Compare {}.png", k + 1)));
    }
    // The originals are untouched.
    for c in CLIPS {
        assert!(clip(c).is_file());
    }
}

#[test]
#[ignore]
fn collect_archive_and_restore() {
    let Some(tools) = ready() else { return };
    let Built { p, game, .. } = build(&tools);
    let root = out_dir("Archive");
    std::fs::create_dir_all(&root).unwrap();
    let zip = root.join("Manage Test.zip");
    let o = ArchiveOptions { target: zip.clone(), format: Format::Zip, content: Options::collect(PathBuf::new()) };
    let mut events = 0;
    let mut ctl = Ctl::new(Default::default(), |_| events += 1);
    let rep = archive::archive(&p, &o, &tools, None, &mut ctl).unwrap();
    drop(ctl);
    eprintln!("archive {} bytes, {} files, {events} progress events\n{}", rep.bytes, rep.files, rep.copy.text());
    assert!(zip.is_file() && !root.join("Manage Test Staging").exists());
    assert!(events > 0);
    let restored = root.join("Restored");
    let rr = archive::restore(&zip, &restored, &mut Ctl::quiet()).unwrap();
    assert!(rr.missing.is_empty(), "{:?}", rr.missing);
    let np = Project::load(&rr.project_file).unwrap();
    np.validate().unwrap();
    assert_eq!(np.sequences.len(), 2, "collect keeps everything");
    for (a, b) in p.media.iter().zip(&np.media) {
        assert!(b.path.starts_with(&*restored.to_string_lossy()), "{}", b.path);
        assert!(razor_manage::fsops::full_same(Path::new(&a.path), Path::new(&b.path), &Ctl::quiet()).unwrap(), "{} copied byte for byte", a.name);
    }
    // Collected whole: the same frames at the same moments, trivially, but check the paths work.
    compare_timelines(&tools, &p, &np, game, true);
    // A folder bundle moved by hand is repointed in place.
    let moved = root.join("Moved");
    std::fs::rename(&restored, &moved).unwrap();
    let rr2 = archive::restore(&moved, &moved, &mut Ctl::quiet()).unwrap();
    assert!(rr2.missing.is_empty() && rr2.paths_rebased > 0);
    // Restoring over something that's there is refused.
    assert!(archive::restore(&zip, &moved, &mut Ctl::quiet()).is_err());
}

#[test]
#[ignore]
fn consolidate_exact_on_the_helper() {
    let Some(tools) = ready() else { return };
    let helper = Helper::detect();
    if !helper.reachable() {
        eprintln!("render helper not reachable");
        return;
    }
    let Built { p, game, .. } = build(&tools);
    let dest = out_dir("Exact ProRes");
    let mut o = Options::consolidate(&dest);
    o.scope = Scope::Sequences { ids: vec![game] };
    o.mode = TrimMode::Exact(Intermediate::ProRes422);
    o.handles = secs(0.5);
    o.min_saving = 0.05;
    o.verify_samples = 30;
    let mut ctl = Ctl::new(Default::default(), |pr| {
        if pr.done == pr.total {
            eprintln!("{:?} {} {}/{}", pr.stage, pr.file, pr.files_done, pr.files_total);
        }
    });
    let plan = consolidate::plan(&p, &tools, &o, &mut ctl).unwrap();
    eprintln!("{}", plan.summary());
    let rep = consolidate::execute(&p, &plan, &tools, Some(&helper), &mut ctl).unwrap();
    drop(ctl);
    eprintln!("{}", rep.text());
    assert!(rep.checks_ok(), "{:#?}", rep.checks.iter().filter(|c| !c.ok).collect::<Vec<_>>());
    let np = Project::load(&rep.project_file).unwrap();
    np.validate().unwrap();
    let trimmed: Vec<&MediaItem> = np.media.iter().filter(|m| m.info.video.as_ref().map(|v| v.codec == "prores").unwrap_or(false) && m.path.ends_with(".mov") && !m.name.contains("ProRes")).collect();
    assert!(trimmed.len() >= 3, "{:?}", np.media.iter().map(|m| (&m.name, &m.path)).collect::<Vec<_>>());
    // The rotated HEVC came out upright.
    let hevc = np.media.iter().find(|m| m.name.contains("HEVC")).unwrap();
    assert_eq!(hevc.info.display_size(), Some((360, 640)));
    let n = compare_timelines(&tools, &p, &np, game, false);
    eprintln!("{n} timeline frames match within ProRes error");
    for (k, t) in [0.5, 2.4, 4.0, 6.5, 9.5].into_iter().enumerate() {
        side_by_side(&tools, &p, &np, game, secs(t), &dest.join(format!("Compare {}.png", k + 1)));
    }
}

/// Real and real-like footage from the shared test library (whatever of it is there): long-GOP
/// H.264, phone VFR, broadcast timecode, iPhone HEVC, and real phone clips. Each clip is used
/// twice far apart (so it splits into two files), the second time at 2x; consolidated by stream
/// copy, every sampled timeline frame must be bit for bit the same.
#[test]
#[ignore]
fn consolidate_library_footage() {
    let tools = Tools::detect();
    let lib = Path::new(r"F:\Space\Razor\TestMedia\Library");
    let names = [
        "video/Long GOP 1080p30 60s.mp4",
        "video/Phone VFR.mp4",
        "video/Broadcast 29.97 DF TC.mov",
        "video/Film 23.976 TC 01h.mov",
        "video/iPhone HEVC 4K Vertical.mov",
        "real/IMG_0282 First 20s.mp4",
        "real/Warm Up Nov 6.mov",
    ];
    let mut p = Project::new("Library Test");
    let seq = p.active_sequence.unwrap();
    p.set_sequence_settings(seq, SequenceSettings { width: 1920, height: 1080, rate: Rate::FPS_30, ..SequenceSettings::default() }).unwrap();
    let (v1, a1) = (p.sequence(seq).unwrap().video_tracks[0].id, p.sequence(seq).unwrap().audio_tracks[0].id);
    let mut at = Time::ZERO;
    let mut used = Vec::new();
    for n in names {
        let path = lib.join(n);
        let Ok(pr) = ff::probe(&tools, &path) else { continue };
        if pr.info.video.is_none() {
            continue;
        }
        let len = pr.info.duration.secs();
        let m = p.import_media(&path.to_string_lossy(), pr.info.clone(), None).unwrap();
        used.push(n);
        let a = if pr.info.has_audio() { Some(a1) } else { None };
        for (k, (from, to)) in [(0.1, 0.2), (0.75, 0.85)].into_iter().enumerate() {
            let ids = p.add_clip(seq, m, r(len * from, len * to), at, Some(v1), a, PlaceMode::Overwrite).unwrap();
            if k == 1 {
                for id in &ids {
                    p.set_speed(seq, *id, 2.0, false, false).unwrap();
                }
            }
            at = p.sequence(seq).unwrap().duration();
        }
    }
    if used.is_empty() {
        eprintln!("no library footage");
        return;
    }
    eprintln!("using {used:?}");
    let dest = out_dir("Library Stream Copy");
    let mut o = Options::consolidate(&dest);
    o.min_saving = 0.05;
    o.verify_samples = 60;
    let mut ctl = Ctl::quiet();
    let plan = consolidate::plan(&p, &tools, &o, &mut ctl).unwrap();
    eprintln!("{}", plan.summary());
    for m in &plan.media {
        eprintln!("  {}: {:?} {} pieces ({})", m.name, m.action, m.pieces.len(), m.why);
    }
    let rep = consolidate::execute(&p, &plan, &tools, None, &mut ctl).unwrap();
    eprintln!("{}", rep.text());
    let np = Project::load(&rep.project_file).unwrap();
    np.validate().unwrap();
    for m in &np.media {
        eprintln!("  {} {:.2} s tc {:?}", m.name, m.info.duration.secs(), m.info.timecode);
    }
    assert!(rep.checks_ok(), "{:#?}", rep.checks.iter().filter(|c| !c.ok).collect::<Vec<_>>());
    let n = compare_timelines(&tools, &p, &np, seq, true);
    eprintln!("{n} timeline frames identical");
    let end = p.sequence(seq).unwrap().duration().secs();
    for k in 0..6 {
        side_by_side(&tools, &p, &np, seq, secs(end * (k as f64 + 0.5) / 6.0), &dest.join(format!("Compare {}.png", k + 1)));
    }
}
