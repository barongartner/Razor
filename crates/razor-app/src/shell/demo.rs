//! A demo edit built from the generated test media (F:\Space\Razor\TestMedia\shell): cuts with
//! linked audio, B-roll, titles, music, transitions, markers, labels, speed changes and effects.
//! Used for screenshots and the timeline benchmark (`Razor.exe demo <out.razorproj> [clips]`).

use super::import::MediaProber;
use razor_core::ops::PlaceMode;
use razor_core::*;
use std::path::{Path, PathBuf};

/// `RAZOR_TEST_MEDIA` points somewhere else (test runs off Baron's PC).
pub fn test_media_dir() -> PathBuf {
    match std::env::var_os("RAZOR_TEST_MEDIA") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => PathBuf::from(r"F:\Space\Razor\TestMedia\shell"),
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (self.next() % 10_000) as f64 / 10_000.0 * (hi - lo)
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn chance(&mut self, p: f64) -> bool {
        self.range(0.0, 1.0) < p
    }
}

fn probe_all(dir: &Path, prober: &dyn MediaProber) -> Vec<(PathBuf, MediaInfo)> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| super::import::is_media(p)).collect()).unwrap_or_default();
    v.sort();
    v.into_iter().filter_map(|p| prober.probe(&p).ok().map(|i| (p, i))).collect()
}

const NAMES: &[&str] = &["Warmup", "Line Change", "Breakout", "Shot Block", "Faceoff", "Bench", "Celly", "Crowd", "Zamboni", "Handshake"];
const MARKERS: &[&str] = &["Hook", "Beat drop", "Goal", "Slow-mo here", "Cut to crowd", "Title in", "Chapter 2", "Fix audio"];

/// Build the demo. `clips` is roughly the number of cuts on V1.
pub fn build(prober: &dyn MediaProber, clips: usize) -> Result<Project, String> {
    let media = probe_all(&test_media_dir(), prober);
    if media.is_empty() {
        return Err(format!("no test media in {}", test_media_dir().display()));
    }
    let mut p = Project::new("Demo Edit");
    let seq = p.active_sequence.unwrap();
    p.set_sequence_settings(seq, SequenceSettings { width: 1920, height: 1080, ..Default::default() }).map_err(|e| e.to_string())?;
    if let Some(s) = p.sequence_mut(seq) {
        s.name = "Mustangs Reel".into();
    }
    let mut ids = Vec::new();
    for (path, info) in &media {
        let id = p.import_media(&path.to_string_lossy(), info.clone(), None).map_err(|e| e.to_string())?;
        ids.push((id, info.clone()));
    }
    let av: Vec<&(MediaId, MediaInfo)> = ids.iter().filter(|(_, i)| i.has_video() && i.duration < Time::MAX).collect();
    let music: Vec<&(MediaId, MediaInfo)> = ids.iter().filter(|(_, i)| !i.has_video()).collect();
    if av.is_empty() {
        return Err("test media has no video clips".into());
    }
    p.add_track(seq, TrackKind::Video, None).map_err(|e| e.to_string())?;
    p.add_track(seq, TrackKind::Audio, None).map_err(|e| e.to_string())?;
    let (v, a) = {
        let s = p.sequence(seq).unwrap();
        (s.video_tracks.iter().map(|t| t.id).collect::<Vec<_>>(), s.audio_tracks.iter().map(|t| t.id).collect::<Vec<_>>())
    };
    let mut rng = Rng(0x5eed_1234);
    let rate = Rate::FPS_30;
    let fr = |s: f64| Time::from_secs(s).round_frame(rate);

    // V1/A1: the main cut.
    let mut t = Time::ZERO;
    let mut v1_items = Vec::new();
    for i in 0..clips {
        let (m, info) = av[rng.pick(av.len())];
        let len = fr(rng.range(1.2, 6.5)).min(info.duration - fr(0.5));
        let start = fr(rng.range(0.0, (info.duration - len).secs().max(0.0)));
        let placed = p.add_clip(seq, *m, Some(TimeRange::at(start, len)), t, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).map_err(|e| e.to_string())?;
        let vid = placed[0];
        let label = match i % 11 {
            3 => Label::Orange,
            7 => Label::Cyan,
            9 => Label::Purple,
            _ => Label::None,
        };
        let name = format!("{} {}", NAMES[i % NAMES.len()], i + 1);
        for id in &placed {
            let n = name.clone();
            p.update_item(seq, *id, |it| {
                it.label = label;
                it.name = n;
            })
            .map_err(|e| e.to_string())?;
        }
        if rng.chance(0.08) {
            p.add_effect(seq, vid, "razor.blur.gaussian", None).map_err(|e| e.to_string())?;
        }
        if i % 9 == 4 {
            let id = p.alloc();
            p.update_item(seq, vid, |it| it.markers.push(Marker { id, time: it.duration.scale(0.5), duration: Time::ZERO, name: "Note".into(), note: String::new(), color: Label::Yellow, kind: MarkerKind::Standard }))
                .map_err(|e| e.to_string())?;
        }
        v1_items.push(vid);
        t = p.sequence(seq).unwrap().video_tracks[0].end();
    }
    // Speed changes on a few clips (ripple so the cut stays tight).
    for (k, id) in v1_items.iter().enumerate() {
        if k % 13 == 6 {
            let _ = p.set_speed(seq, *id, if k % 2 == 0 { 0.5 } else { 2.0 }, false, false);
        }
    }
    // Transitions on some V1 cuts and audio crossfades under them.
    let cuts: Vec<Time> = {
        let s = p.sequence(seq).unwrap();
        s.video_tracks[0].items.windows(2).filter(|w| w[0].end() == w[1].start).map(|w| w[1].start).collect()
    };
    for (k, c) in cuts.iter().enumerate() {
        if k % 5 == 2 {
            let _ = p.add_transition(seq, v[0], *c, "razor.transition.cross_dissolve", fr(0.5), TransitionAlign::Center);
            let _ = p.add_transition(seq, a[0], *c, "razor.transition.audio_crossfade", fr(0.5), TransitionAlign::Center);
        }
    }
    // V2: B-roll with gaps, A2 its sound.
    let end = t;
    let mut bt = fr(2.0);
    while bt < end {
        let (m, info) = av[rng.pick(av.len())];
        let len = fr(rng.range(1.5, 4.0)).min(info.duration - fr(0.2));
        let src = fr(rng.range(0.0, (info.duration - len).secs().max(0.0)));
        let ids = p.add_clip(seq, *m, Some(TimeRange::at(src, len)), bt, Some(v[1]), Some(a[1]), PlaceMode::Overwrite).map_err(|e| e.to_string())?;
        if rng.chance(0.15) {
            for id in &ids {
                p.update_item(seq, *id, |it| it.label = Label::Green).map_err(|e| e.to_string())?;
            }
        }
        if rng.chance(0.06) {
            p.update_item(seq, ids[0], |it| it.enabled = false).map_err(|e| e.to_string())?;
        }
        bt += len + fr(rng.range(2.0, 9.0));
    }
    // V3: titles.
    let mut tt = fr(1.0);
    let mut n = 0;
    while tt < end {
        let words = ["MUSTANGS", "GAME DAY", "U18 AAA", "FINAL: 4-2", "BIG SAVE", "OT WINNER"];
        p.add_text(seq, v[2], tt, fr(3.0), words[n % words.len()]).map_err(|e| e.to_string())?;
        n += 1;
        tt += fr(rng.range(14.0, 28.0));
    }
    // A3: music bed.
    if let Some((m, info)) = music.first().map(|x| (x.0, x.1.clone())) {
        let mut mt = Time::ZERO;
        while mt < end {
            let len = info.duration.min(end - mt).max(fr(1.0));
            let ids = p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, len)), mt, None, Some(a[2]), PlaceMode::Overwrite).map_err(|e| e.to_string())?;
            for id in ids {
                p.update_item(seq, id, |it| it.name = "Music Bed".into()).map_err(|e| e.to_string())?;
            }
            mt += len;
        }
    }
    // Sequence markers.
    let mut mk = fr(4.0);
    let mut k = 0;
    while mk < end {
        let color = [Label::None, Label::Red, Label::Green, Label::Blue, Label::Purple][k % 5];
        let id = p.add_marker(seq, mk, MARKERS[k % MARKERS.len()], MarkerKind::Standard, color).map_err(|e| e.to_string())?;
        if k % 4 == 3 {
            p.update_marker(seq, id, |m| m.duration = fr(2.0)).map_err(|e| e.to_string())?;
        }
        k += 1;
        mk += fr(rng.range(8.0, 16.0));
    }
    let (i, o) = (fr(6.0), fr(18.0).min(end));
    p.set_marks(seq, Some(i), Some(o)).map_err(|e| e.to_string())?;
    // Target V1 and A1 like a fresh Premiere sequence.
    p.update_track(seq, v[0], |t| t.target = true).map_err(|e| e.to_string())?;
    p.update_track(seq, a[0], |t| t.target = true).map_err(|e| e.to_string())?;
    p.update_track(seq, a[2], |t| t.name = "Music".into()).map_err(|e| e.to_string())?;
    p.update_track(seq, v[2], |t| t.name = "Titles".into()).map_err(|e| e.to_string())?;
    p.revision = 0;
    Ok(p)
}
