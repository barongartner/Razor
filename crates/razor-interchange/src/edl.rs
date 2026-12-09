//! CMX 3600 EDL. One video track (V1 by default) plus up to four audio tracks, cuts,
//! dissolves (including fades from and to black), speed through M2 lines, reel names from the
//! file names, `* FROM CLIP NAME` / `* SOURCE FILE` comments so other apps can find the media,
//! source and record timecode at the sequence rate, drop frame at 29.97 and 59.94.

use crate::fileurl::{file_name, file_stem};
use crate::model::*;
use crate::timecode::{can_drop, frames_to_tc, tc_to_frames};
use anyhow::{bail, Result};
use razor_core::*;
use std::collections::HashMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReelNames {
    /// Classic 8-character reels from the file name (`CAPITALB`, made unique).
    Short8,
    /// The whole file name without extension, spaces turned to underscores (Resolve and
    /// Premiere read long reels).
    FileName,
    /// `AX` for everything; the media is found by the clip name comments.
    Ax,
}

#[derive(Clone, Debug)]
pub struct EdlOptions {
    pub reels: ReelNames,
    /// None: drop frame at 29.97 and 59.94, non-drop otherwise.
    pub drop_frame: Option<bool>,
    /// Record timecode of the sequence's first frame (01:00:00:00 like most editors).
    pub record_start_hours: u32,
    /// Which video track goes in the EDL (0 is V1). EDLs hold one.
    pub video_track: usize,
    /// How many audio tracks to include (CMX 3600 carries four).
    pub audio_tracks: usize,
    /// Write `* FROM CLIP NAME` and `* SOURCE FILE` comments.
    pub comments: bool,
}

impl Default for EdlOptions {
    fn default() -> Self {
        EdlOptions { reels: ReelNames::Short8, drop_frame: None, record_start_hours: 1, video_track: 0, audio_tracks: 4, comments: true }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Chan {
    V,
    A(u8),
}

impl Chan {
    fn field(self) -> &'static str {
        match self {
            Chan::V => "V",
            Chan::A(1) => "A",
            Chan::A(2) => "A2",
            _ => "NONE",
        }
    }
}

#[derive(Clone, Debug)]
enum Trans {
    Cut,
    Dissolve(i64),
}

#[derive(Clone, Debug)]
struct Line {
    reel: String,
    trans: Trans,
    src: (i64, i64),
    rec: (i64, i64),
}

#[derive(Clone, Debug)]
struct Event {
    chan: Chan,
    lines: Vec<Line>,
    m2: Vec<(String, f64, i64)>,
    comments: Vec<String>,
}

fn sanitize8(stem: &str) -> String {
    let s: String = stem.to_uppercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    if s.is_empty() { "AX".into() } else { s }
}

fn reel_names(tl: &Timeline, mode: ReelNames) -> Vec<String> {
    let mut used: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(tl.media.len());
    for m in &tl.media {
        let stem = file_stem(&m.path);
        let r = match mode {
            ReelNames::Ax => "AX".to_string(),
            ReelNames::FileName => {
                let s: String = stem.chars().map(|c| if c.is_whitespace() { '_' } else { c }).collect();
                if s.is_empty() { "AX".into() } else { s }
            }
            ReelNames::Short8 => {
                let full = sanitize8(stem);
                let mut r: String = full.chars().take(8).collect();
                if used.contains_key(&r) {
                    // Keep the tail of the name, it's what differs (IMG_1234 vs IMG_1235,
                    // "Capital Building 1" vs "... 2"); then number if still taken.
                    let tail: String = full.chars().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect();
                    r = tail;
                    let mut n = 1;
                    while used.contains_key(&r) {
                        let suffix = n.to_string();
                        r = format!("{}{}", full.chars().take(8 - suffix.len()).collect::<String>(), suffix);
                        n += 1;
                    }
                }
                r
            }
        };
        *used.entry(r.clone()).or_insert(0) += 1;
        out.push(r);
    }
    out
}

struct Ctx<'a> {
    tl: &'a Timeline,
    rate: Rate,
    reels: Vec<String>,
    warnings: Vec<String>,
    comments: bool,
}

impl Ctx<'_> {
    fn f(&self, t: Time) -> i64 {
        t.frame_round(self.rate)
    }
    /// Source timecode frame for a clip at sequence time `t` (can be outside the clip, for
    /// transition handles).
    fn src_frame(&self, c: &XClip, t: Time) -> i64 {
        let m = &self.tl.media[c.media().unwrap()];
        let s = c.source_at(t - c.start).unwrap();
        self.f(s + m.start_tc)
    }
    fn reel(&self, c: &XClip) -> String {
        self.reels[c.media().unwrap()].clone()
    }
    fn clip_name(&self, c: &XClip) -> String {
        file_name(&self.tl.media[c.media().unwrap()].path).to_string()
    }
    fn m2(&self, c: &XClip, src_in: i64) -> Option<(String, f64, i64)> {
        let r = c.signed_rate();
        if (r - 1.0).abs() < 1e-9 {
            return None;
        }
        Some((self.reel(c), r * self.rate.nominal_fps() as f64, src_in))
    }
    /// Line for `c` over record frames [a, b).
    fn line(&self, c: &XClip, trans: Trans, a: Time, b: Time) -> Line {
        let si = self.src_frame(c, a);
        let r = c.signed_rate();
        let n = self.f(b) - self.f(a);
        let span = (n as f64 * r.abs()).round() as i64;
        let so = if r == 0.0 {
            si + 1
        } else if r < 0.0 {
            si - span
        } else {
            si + span
        };
        Line { reel: self.reel(c), trans, src: (si, so), rec: (self.f(a), self.f(b)) }
    }
}

fn media_clip(c: &XClip) -> bool {
    matches!(c.content, XContent::Media { .. })
}

fn track_events(ctx: &mut Ctx, t: &XTrack, chan: Chan) -> Vec<Event> {
    let mut evs = Vec::new();
    let clips: Vec<&XClip> = t.clips.iter().filter(|c| media_clip(c) && c.enabled).collect();
    if t.clips.iter().any(|c| !media_clip(c)) {
        ctx.warnings.push("titles, solids and other generated clips can't go in an EDL; left out".into());
    }
    if t.clips.iter().any(|c| !c.enabled) {
        ctx.warnings.push("disabled clips left out of the EDL".into());
    }
    let tr_at = |at: Time| t.transitions.iter().find(|x| x.at == at);
    for c in &clips {
        let incoming = tr_at(c.start).filter(|x| x.after > Time::ZERO || x.before > Time::ZERO);
        let outgoing = tr_at(c.end());
        let rec_a = incoming.map(|x| x.range().start).unwrap_or(c.start);
        let rec_b = outgoing.map(|x| x.range().start).unwrap_or(c.end());
        let mut ev = Event { chan, lines: Vec::new(), m2: Vec::new(), comments: Vec::new() };
        if let Some(x) = incoming {
            let d = ctx.f(x.duration());
            let from = clips.iter().find(|p| p.end() == c.start);
            let s = x.range().start;
            match from {
                Some(p) => {
                    let si = ctx.src_frame(p, s);
                    ev.lines.push(Line { reel: ctx.reel(p), trans: Trans::Cut, src: (si, si), rec: (ctx.f(s), ctx.f(s)) });
                    if ctx.comments {
                        ev.comments.push(format!("FROM CLIP NAME: {}", ctx.clip_name(p)));
                        ev.comments.push(format!("TO CLIP NAME: {}", ctx.clip_name(c)));
                    }
                }
                None => {
                    ev.lines.push(Line { reel: "BL".into(), trans: Trans::Cut, src: (0, 0), rec: (ctx.f(s), ctx.f(s)) });
                    if ctx.comments {
                        ev.comments.push(format!("TO CLIP NAME: {}", ctx.clip_name(c)));
                    }
                }
            }
            if rec_b > rec_a {
                ev.lines.push(ctx.line(c, Trans::Dissolve(d), rec_a, rec_b));
            } else {
                ev.lines.clear();
            }
        } else if rec_b > rec_a {
            ev.lines.push(ctx.line(c, Trans::Cut, rec_a, rec_b));
            if ctx.comments {
                ev.comments.push(format!("FROM CLIP NAME: {}", ctx.clip_name(c)));
            }
        }
        if !ev.lines.is_empty() {
            let main = ev.lines.last().unwrap().clone();
            if let Some(m) = ctx.m2(c, main.src.0) {
                ev.m2.push(m);
            }
            if ctx.comments {
                ev.comments.push(format!("SOURCE FILE: {}", ctx.tl.media[c.media().unwrap()].path));
            }
            evs.push(ev);
        }
        // Fade to black off this clip's tail.
        if let Some(x) = outgoing {
            let next = clips.iter().any(|n| n.start == c.end());
            if !next {
                let s = x.range().start;
                let e = x.range().end;
                let d = ctx.f(x.duration());
                let si = ctx.src_frame(c, s);
                let mut fe = Event { chan, lines: Vec::new(), m2: Vec::new(), comments: Vec::new() };
                fe.lines.push(Line { reel: ctx.reel(c), trans: Trans::Cut, src: (si, si), rec: (ctx.f(s), ctx.f(s)) });
                fe.lines.push(Line { reel: "BL".into(), trans: Trans::Dissolve(d), src: (0, d), rec: (ctx.f(s), ctx.f(e)) });
                if ctx.comments {
                    fe.comments.push(format!("FROM CLIP NAME: {}", ctx.clip_name(c)));
                }
                evs.push(fe);
            }
        }
    }
    if t.transitions.iter().any(|x| x.kind != "razor.transition.cross_dissolve" && x.kind != "razor.transition.audio_crossfade") {
        ctx.warnings.push("EDL transitions are all written as dissolves".into());
    }
    evs
}

fn loc_color(l: Label) -> &'static str {
    match l {
        Label::Red | Label::None => "RED",
        Label::Orange | Label::Yellow => "YELLOW",
        Label::Green => "GREEN",
        Label::Cyan => "CYAN",
        Label::Blue => "BLUE",
        Label::Purple | Label::Pink => "MAGENTA",
        Label::Gray => "WHITE",
    }
}

fn loc_label(s: &str) -> Option<Label> {
    Some(match s.to_ascii_uppercase().as_str() {
        "RED" => Label::Red,
        "YELLOW" => Label::Yellow,
        "GREEN" => Label::Green,
        "CYAN" => Label::Cyan,
        "BLUE" => Label::Blue,
        "MAGENTA" => Label::Purple,
        "WHITE" | "BLACK" => Label::Gray,
        _ => return None,
    })
}

/// Write a timeline as a CMX 3600 EDL.
pub fn write(tl: &Timeline, opts: &EdlOptions) -> Exported {
    let mut warnings = lossy_warnings(tl, Caps::default());
    let mut flat = tl.clone();
    flat.flatten_multicam(&mut warnings);
    flat.flatten_nested(&mut warnings);
    let tl = &flat;
    let rate = tl.rate;
    let drop = opts.drop_frame.unwrap_or(true) && can_drop(rate);
    let mut ctx = Ctx { tl, rate, reels: reel_names(tl, opts.reels), warnings, comments: opts.comments };
    let mut events = Vec::new();
    match tl.video.get(opts.video_track) {
        Some(t) if t.enabled => events.extend(track_events(&mut ctx, t, Chan::V)),
        Some(_) => ctx.warnings.push("the exported video track is hidden; left out".into()),
        None => {}
    }
    if tl.video.iter().enumerate().any(|(i, t)| i != opts.video_track && !t.clips.is_empty()) {
        ctx.warnings.push(format!("an EDL holds one video track; only V{} was exported", opts.video_track + 1));
    }
    for (i, t) in tl.audio.iter().enumerate() {
        if i >= opts.audio_tracks.min(4) {
            if !t.clips.is_empty() {
                ctx.warnings.push(format!("A{} left out: an EDL holds four audio tracks", i + 1));
            }
            continue;
        }
        if !t.enabled {
            ctx.warnings.push(format!("A{} is muted; left out", i + 1));
            continue;
        }
        events.extend(track_events(&mut ctx, t, Chan::A(i as u8 + 1)));
    }
    events.sort_by_key(|e| (e.lines[0].rec.0, e.chan));
    let rec0 = tc_to_frames(&format!("{:02}:00:00:00", opts.record_start_hours), rate, Some(drop)).unwrap_or(0);
    let tc = |f: i64| frames_to_tc(f, rate, drop);
    // Sequence markers as Avid locators on the event they fall in (video first).
    for m in &tl.markers {
        let f = m.time.frame_round(rate);
        let hit = events
            .iter()
            .position(|e| e.chan == Chan::V && e.lines.last().map(|l| f >= l.rec.0 && f < l.rec.1).unwrap_or(false))
            .or_else(|| events.iter().position(|e| e.lines.last().map(|l| f >= l.rec.0 && f < l.rec.1).unwrap_or(false)));
        match hit {
            Some(i) => {
                let name: String = m.name.chars().filter(|c| !c.is_control()).collect();
                events[i].comments.push(format!("LOC: {} {:<7} {}", tc(f + rec0), loc_color(m.color), name));
            }
            None => ctx.warnings.push(format!("marker \"{}\" isn't over any clip; left out of the EDL", m.name)),
        }
    }
    if tl.markers.iter().any(|m| m.kind != MarkerKind::Standard) {
        ctx.warnings.push("EDL locators don't have chapter or to-do markers; written as plain markers".into());
    }
    let mut s = String::new();
    let title: String = tl.name.chars().filter(|c| !c.is_control()).take(70).collect();
    s.push_str(&format!("TITLE: {title}\n"));
    s.push_str(if drop { "FCM: DROP FRAME\n" } else { "FCM: NON-DROP FRAME\n" });
    if events.len() > 999 {
        ctx.warnings.push("more than 999 events; numbers past 999 use four digits".into());
    }
    for (n, e) in events.iter().enumerate() {
        s.push('\n');
        for l in &e.lines {
            let (code, dur) = match l.trans {
                Trans::Cut => ("C", String::new()),
                Trans::Dissolve(d) => ("D", format!("{d:03}")),
            };
            s.push_str(&format!(
                "{:03}  {:<8} {:<5} {:<4} {:>3} {} {} {} {}\n",
                n + 1,
                l.reel,
                e.chan.field(),
                code,
                dur,
                tc(l.src.0),
                tc(l.src.1),
                tc(l.rec.0 + rec0),
                tc(l.rec.1 + rec0)
            ));
        }
        if let Chan::A(k @ 3..=4) = e.chan {
            s.push_str(&format!("AUD   {k}\n"));
        }
        for (reel, fps, src) in &e.m2 {
            let sp = if *fps < 0.0 { format!("-{:05.1}", -fps) } else { format!("{:05.1}", fps) };
            // Colons only: CMX writes the M2 entry point that way and some readers
            // (OpenTimelineIO) reject anything else. FCM says whether it's drop frame.
            s.push_str(&format!("M2   {:<8} {:>6}                {}\n", reel, sp, tc(*src).replace(';', ":")));
        }
        for c in &e.comments {
            s.push_str(&format!("* {c}\n"));
        }
    }
    Exported { text: s, warnings: ctx.warnings }
}

/// Export a sequence as a CMX 3600 EDL.
pub fn export(project: &Project, seq: SequenceId, opts: &EdlOptions) -> Result<Exported> {
    let (tl, mut w) = Timeline::from_sequence(project, seq)?;
    let mut out = write(&tl, opts);
    w.append(&mut out.warnings);
    out.warnings = w;
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Reading.

#[derive(Clone, Debug, Default)]
struct RLine {
    num: String,
    reel: String,
    chans: Vec<Chan>,
    trans: char,
    dur: i64,
    src: (i64, i64),
    rec: (i64, i64),
}

#[derive(Clone, Debug, Default)]
struct RGroup {
    lines: Vec<RLine>,
    m2: Vec<(String, f64)>,
    from_name: Option<String>,
    to_name: Option<String>,
    source_file: Option<String>,
    extra_chans: Vec<Chan>,
    /// Locators: record frame, color, name.
    locs: Vec<(i64, Option<Label>, String)>,
}

fn parse_chans(f: &str) -> Option<Vec<Chan>> {
    let f = f.to_ascii_uppercase();
    Some(match f.as_str() {
        "V" => vec![Chan::V],
        "A" | "A1" => vec![Chan::A(1)],
        "A2" => vec![Chan::A(2)],
        "A3" => vec![Chan::A(3)],
        "A4" => vec![Chan::A(4)],
        "AA" => vec![Chan::A(1), Chan::A(2)],
        "B" | "A/V" | "V/A" => vec![Chan::V, Chan::A(1)],
        "AA/V" | "V/AA" => vec![Chan::V, Chan::A(1), Chan::A(2)],
        "A2/V" | "V/A2" => vec![Chan::V, Chan::A(2)],
        "NONE" => vec![],
        _ => return None,
    })
}

/// M2 speeds are frames per second. Apps differ on NTSC: 2x at 29.97 is written 060.0
/// (nominal, what Razor writes) or 059.9/059.94 (actual). Take whichever reading lands on a
/// clean speed.
fn m2_speed(fps: f64, rate: Rate) -> f64 {
    let cands = [fps / rate.nominal_fps() as f64, fps / rate.fps()];
    let nice = |s: f64| (s * 100.0).round() / 100.0;
    let best = cands.iter().copied().min_by(|a, b| (a - nice(*a)).abs().total_cmp(&(b - nice(*b)).abs())).unwrap();
    if (best - nice(best)).abs() <= 0.002 * best.abs().max(0.01) { nice(best) } else { best }
}

fn is_black(reel: &str) -> bool {
    matches!(reel.to_ascii_uppercase().as_str(), "BL" | "BLK" | "BLACK")
}

/// What an EDL said, before media is looked up.
struct Parsed {
    title: String,
    drop: bool,
    groups: Vec<RGroup>,
    warnings: Vec<String>,
}

fn parse_text(text: &str, rate: Rate) -> Result<Parsed> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text).replace("\r\n", "\n").replace('\r', "\n");
    let mut p = Parsed { title: String::new(), drop: false, groups: Vec::new(), warnings: Vec::new() };
    // FCM can come before or after TITLE; read it first so timecodes parse right.
    for l in text.lines() {
        let t = l.trim().to_ascii_uppercase();
        if let Some(rest) = t.strip_prefix("FCM:") {
            p.drop = rest.contains("DROP") && !rest.contains("NON");
            break;
        }
    }
    let drop = p.drop && can_drop(rate);
    let mut unknown = 0;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if let Some(t) = line.strip_prefix("TITLE:") {
            p.title = t.trim().to_string();
            continue;
        }
        if upper.starts_with("FCM:") {
            continue;
        }
        if let Some(c) = line.strip_prefix('*') {
            let c = c.trim();
            let Some(g) = p.groups.last_mut() else { continue };
            let cu = c.to_ascii_uppercase();
            let val = |k: &str| c[k.len()..].trim().trim_start_matches(':').trim().to_string();
            if cu.starts_with("FROM CLIP NAME") {
                g.from_name = Some(val("FROM CLIP NAME"));
            } else if cu.starts_with("TO CLIP NAME") {
                g.to_name = Some(val("TO CLIP NAME"));
            } else if cu.starts_with("SOURCE FILE") {
                g.source_file = Some(val("SOURCE FILE"));
            } else if cu.starts_with("FROM CLIP") || cu.starts_with("FROM FILE") {
                // Avid / OpenTimelineIO / Nucoda style media paths.
                g.source_file.get_or_insert(val("FROM CLIP"));
            } else if let Some(rest) = cu.strip_prefix("LOC").map(|_| c[3..].trim().trim_start_matches(':').trim()) {
                // `LOC: 01:00:01:00 RED     name`
                let mut parts = rest.splitn(2, char::is_whitespace);
                let tc = parts.next().unwrap_or("");
                let rest = parts.next().unwrap_or("").trim();
                if let Some(f) = tc_to_frames(tc, rate, Some(drop)) {
                    let (color, name) = match rest.split_once(char::is_whitespace) {
                        Some((c, n)) if loc_label(c).is_some() => (loc_label(c), n.trim().to_string()),
                        _ if loc_label(rest).is_some() => (loc_label(rest), String::new()),
                        _ => (None, rest.to_string()),
                    };
                    g.locs.push((f, color, name));
                }
            } else if cu.starts_with("CLIP NAME") {
                g.from_name.get_or_insert(val("CLIP NAME"));
            }
            continue;
        }
        let tok: Vec<&str> = line.split_whitespace().collect();
        if tok[0].eq_ignore_ascii_case("M2") && tok.len() >= 3 {
            if let (Some(g), Ok(fps)) = (p.groups.last_mut(), tok[2].parse::<f64>()) {
                g.m2.push((tok[1].to_string(), fps));
            }
            continue;
        }
        if tok[0].eq_ignore_ascii_case("AUD") {
            if let Some(g) = p.groups.last_mut() {
                for t in &tok[1..] {
                    match *t {
                        "1" => g.extra_chans.push(Chan::A(1)),
                        "2" => g.extra_chans.push(Chan::A(2)),
                        "3" => g.extra_chans.push(Chan::A(3)),
                        "4" => g.extra_chans.push(Chan::A(4)),
                        _ => {}
                    }
                }
            }
            continue;
        }
        if tok[0].chars().all(|c| c.is_ascii_digit()) && tok.len() >= 8 {
            let n = tok.len();
            let tcs: Option<Vec<i64>> = tok[n - 4..].iter().map(|t| tc_to_frames(t, rate, Some(drop))).collect();
            let Some(tcs) = tcs else {
                unknown += 1;
                continue;
            };
            let head = &tok[..n - 4];
            if head.len() < 4 {
                unknown += 1;
                continue;
            }
            let Some(chans) = parse_chans(head[2]) else {
                p.warnings.push(format!("unknown channel \"{}\" in event {}", head[2], head[0]));
                continue;
            };
            let tr = head[3].to_ascii_uppercase();
            let trans = tr.chars().next().unwrap_or('C');
            let dur = head.get(4).and_then(|d| d.parse::<i64>().ok()).and_then(|d| crate::timecode::sane_frames(d, rate)).unwrap_or(0);
            if trans == 'W' {
                p.warnings.push(format!("wipe in event {} imported as a dissolve", head[0]));
            } else if trans == 'K' {
                p.warnings.push(format!("key in event {} imported as a cut", head[0]));
            }
            let rl = RLine {
                num: head[0].to_string(),
                reel: head[1].to_string(),
                chans,
                trans: if trans == 'W' { 'D' } else if trans == 'K' { 'C' } else { trans },
                dur,
                src: (tcs[0], tcs[1]),
                rec: (tcs[2], tcs[3]),
            };
            let same = p.groups.last().map(|g| g.lines.last().map(|l| l.num == rl.num).unwrap_or(false)).unwrap_or(false);
            if same {
                p.groups.last_mut().unwrap().lines.push(rl);
            } else {
                p.groups.push(RGroup { lines: vec![rl], ..Default::default() });
            }
            continue;
        }
        unknown += 1;
    }
    if unknown > 0 {
        p.warnings.push(format!("{unknown} lines weren't understood and were skipped"));
    }
    if p.groups.is_empty() {
        bail!("no EDL events found");
    }
    Ok(p)
}

/// Read a CMX 3600 EDL into a timeline. `opts.rate` sets the frame rate (EDLs don't say);
/// without it, drop-frame EDLs read at 29.97 and others at `fallback_rate`.
pub fn read(text: &str, project: &Project, opts: &ImportOptions) -> Result<(Timeline, Vec<String>)> {
    let fallback = project.settings.default_sequence.rate;
    // Peek at FCM to pick the rate.
    let says_drop = text.lines().any(|l| {
        let u = l.trim().to_ascii_uppercase();
        u.starts_with("FCM:") && u.contains("DROP") && !u.contains("NON")
    });
    let rate = opts.rate.unwrap_or(if says_drop { Rate::FPS_29_97 } else { fallback });
    let p = parse_text(text, rate)?;
    let mut warnings = p.warnings;
    let drop = p.drop && can_drop(rate);
    let (w, h) = opts.size.unwrap_or((project.settings.default_sequence.width, project.settings.default_sequence.height));
    let mut tl = Timeline::new(if p.title.is_empty() { "EDL".to_string() } else { p.title.clone() }, w, h, rate);
    tl.video.push(XTrack::new("V1"));

    // Record offset: the hour the first event starts in.
    let min_rec = p.groups.iter().flat_map(|g| g.lines.iter()).map(|l| l.rec.0).min().unwrap_or(0);
    let hour_tc = frames_to_tc(min_rec, rate, drop);
    let hour: u32 = hour_tc.trim_start_matches('-').get(..2).and_then(|h| h.parse().ok()).unwrap_or(0);
    let rec0 = tc_to_frames(&format!("{hour:02}:00:00:00"), rate, Some(drop)).unwrap_or(0);
    let tf = |f: i64| Time::from_frames(f, rate);

    // Media lookup, cached by (path or name or reel).
    let mut cache: HashMap<String, usize> = HashMap::new();
    let mut find_media = |tl: &mut Timeline, reel: &str, name: Option<&str>, file: Option<&str>, video: bool| -> usize {
        let key = format!("{}|{}|{}", file.unwrap_or(""), name.unwrap_or(""), reel).to_lowercase();
        if let Some(&i) = cache.get(&key) {
            if video {
                tl.media[i].has_video = true;
            }
            return i;
        }
        let mut path: Option<String> = None;
        if let Some(f) = file {
            if std::path::Path::new(f).is_file() {
                path = Some(f.to_string());
            }
        }
        let by_name = |n: &str| -> Option<String> {
            let nl = n.to_lowercase();
            project
                .media
                .iter()
                .find(|m| m.name.to_lowercase() == nl || file_name(&m.path).to_lowercase() == nl || file_stem(&m.path).to_lowercase() == nl)
                .map(|m| m.path.clone())
        };
        if path.is_none() {
            if let Some(n) = name {
                path = by_name(n).or_else(|| search_media(&[n], opts));
            }
        }
        if path.is_none() {
            if let Some(f) = file {
                path = by_name(file_name(f)).or_else(|| search_media(&[file_name(f)], opts));
            }
        }
        if path.is_none() && !reel.eq_ignore_ascii_case("AX") {
            path = project.media.iter().find(|m| sanitize8(file_stem(&m.path)).starts_with(&reel.to_uppercase()) || file_stem(&m.path).eq_ignore_ascii_case(reel)).map(|m| m.path.clone()).or_else(|| search_media(&[reel], opts));
        }
        let resolved = path.unwrap_or_else(|| file.map(str::to_string).or(name.map(str::to_string)).unwrap_or_else(|| reel.to_string()));
        let display = name.map(str::to_string).unwrap_or_else(|| file_name(&resolved).to_string());
        let mut xm = XMedia::new(resolved, display);
        xm.has_video = video;
        let i = tl.media_index(xm);
        if video {
            tl.media[i].has_video = true;
        }
        cache.insert(key, i);
        i
    };

    struct Pending {
        chan: Chan,
        s: Time,
        d: Time,
        from_black: bool,
        to_black: bool,
    }
    let mut pending: Vec<Pending> = Vec::new();
    let mut tracks: HashMap<Chan, Vec<XClip>> = HashMap::new();

    for g in &p.groups {
        let n = g.lines.len();
        if n > 2 {
            warnings.push(format!("event {} has {n} lines; only the last two were used", g.lines[0].num));
        }
        let lines = &g.lines[n.saturating_sub(2)..];
        let is_trans = lines.len() == 2 && lines[1].trans == 'D';
        for (li, l) in lines.iter().enumerate() {
            let mut chans = l.chans.clone();
            chans.extend(g.extra_chans.iter().copied());
            chans.sort();
            chans.dedup();
            let main = li == lines.len() - 1;
            let rec_len = l.rec.1 - l.rec.0;
            if is_trans && main {
                let s = tf(l.rec.0 - rec0);
                let d = tf(l.dur.max(0));
                for &c in &chans {
                    pending.push(Pending { chan: c, s, d, from_black: is_black(&lines[0].reel), to_black: is_black(&l.reel) });
                }
                if is_black(&l.reel) {
                    continue;
                }
            }
            if rec_len <= 0 || is_black(&l.reel) {
                continue;
            }
            let (name, file) = if main {
                (if is_trans { g.to_name.as_deref() } else { g.from_name.as_deref() }, g.source_file.as_deref())
            } else {
                (g.from_name.as_deref(), None)
            };
            let speed_fps = g.m2.iter().find(|(r, _)| r.eq_ignore_ascii_case(&l.reel)).map(|m| m.1);
            let rate_x = speed_fps.map(|f| m2_speed(f, rate)).filter(|x| x.is_finite()).unwrap_or(1.0).clamp(-1000.0, 1000.0);
            let start = tf(l.rec.0 - rec0);
            let duration = tf(l.rec.1 - rec0) - start;
            for &c in &chans {
                let video = c == Chan::V;
                let mi = find_media(&mut tl, &l.reel, name, file, video);
                let src_in = tf(l.src.0);
                let mut speed = Speed::default();
                let mut source_in = src_in;
                if rate_x != 1.0 {
                    speed.rate = rate_x.abs();
                    speed.reverse = rate_x < 0.0;
                    if speed.reverse {
                        source_in = src_in - duration.scale(rate_x.abs());
                    }
                }
                let stream = if video { XStream::Video } else { XStream::Audio(0) };
                let clip = XClip {
                    name: tl.media[mi].name.clone(),
                    start,
                    duration,
                    content: XContent::Media { media: mi, source_in, speed, stream },
                    enabled: true,
                    link: None,
                    markers: Vec::new(),
                    look: XLook::default(),
                    label: Label::None,
                    effects: Vec::new(),
                };
                tracks.entry(c).or_default().push(clip);
            }
        }
    }

    let max_a = tracks.keys().filter_map(|c| if let Chan::A(n) = c { Some(*n as usize) } else { None }).max().unwrap_or(0);
    for i in 0..max_a {
        tl.audio.push(XTrack::new(format!("A{}", i + 1)));
    }
    for (c, mut clips) in tracks {
        clips.sort_by_key(|c| c.start);
        let t = match c {
            Chan::V => &mut tl.video[0],
            Chan::A(n) => &mut tl.audio[n as usize - 1],
        };
        t.clips = clips;
    }

    // Transitions, now that every clip is in place.
    for pd in pending {
        let t = match pd.chan {
            Chan::V => &mut tl.video[0],
            Chan::A(n) => match tl.audio.get_mut(n as usize - 1) {
                Some(t) => t,
                None => continue,
            },
        };
        let kind = if pd.chan == Chan::V { "razor.transition.cross_dissolve" } else { "razor.transition.audio_crossfade" };
        let (out, inc) = t.sides(pd.s);
        if pd.to_black {
            // Fade out: the clip ending at the dissolve start runs on through it.
            if let Some(o) = out {
                t.clips[o].move_tail(pd.d);
                let at = t.clips[o].end();
                t.transitions.push(XTransition { at, before: pd.d, after: Time::ZERO, kind: kind.into() });
            }
            continue;
        }
        let Some(inc) = inc else { continue };
        match out {
            Some(o) if !pd.from_black => {
                let n = pd.d.frame_round(rate);
                if n % 2 == 0 {
                    let half = Time::from_frames(n / 2, rate);
                    t.clips[o].move_tail(half);
                    t.clips[inc].move_head(half);
                    t.transitions.push(XTransition { at: pd.s + half, before: half, after: half, kind: kind.into() });
                } else {
                    t.transitions.push(XTransition { at: pd.s, before: Time::ZERO, after: pd.d, kind: kind.into() });
                }
            }
            _ => t.transitions.push(XTransition { at: pd.s, before: Time::ZERO, after: pd.d, kind: kind.into() }),
        }
    }
    // Media used only on audio tracks has no video.
    let mut used_video = vec![false; tl.media.len()];
    let mut used_audio = vec![false; tl.media.len()];
    for c in tl.video.iter().flat_map(|t| t.clips.iter()) {
        if let Some(m) = c.media() {
            used_video[m] = true;
        }
    }
    for c in tl.audio.iter().flat_map(|t| t.clips.iter()) {
        if let Some(m) = c.media() {
            used_audio[m] = true;
        }
    }
    for (i, m) in tl.media.iter_mut().enumerate() {
        m.has_video = used_video[i];
        if !used_video[i] {
            m.kind = MediaKind::Audio;
        }
        if !used_audio[i] && used_video[i] {
            // Unknown: keep audio so linked audio can be added later.
            m.audio_channels = 2;
        }
    }
    for g in &p.groups {
        for (f, color, name) in &g.locs {
            tl.markers.push(XMarker { time: tf(f - rec0), duration: Time::ZERO, name: name.clone(), note: String::new(), color: color.unwrap_or(Label::None), kind: MarkerKind::Standard });
        }
    }
    tl.sort();
    tl.auto_link();
    Ok((tl, warnings))
}

/// Import an EDL as a new sequence.
pub fn import(text: &str, project: &mut Project, opts: &ImportOptions) -> Result<ImportReport> {
    let (tl, w) = read(text, project, opts)?;
    let mut rep = tl.build(project, opts);
    let mut all = w;
    all.append(&mut rep.warnings);
    rep.warnings = all;
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m2_speeds_from_any_app() {
        let r = Rate::FPS_29_97;
        assert_eq!(m2_speed(60.0, r), 2.0);
        assert_eq!(m2_speed(59.94, r), 2.0);
        assert_eq!(m2_speed(59.9, r), 2.0);
        assert_eq!(m2_speed(-30.0, r), -1.0);
        assert_eq!(m2_speed(15.0, Rate::FPS_30), 0.5);
        assert_eq!(m2_speed(0.0, Rate::FPS_30), 0.0);
        assert!((m2_speed(10.0, Rate::FPS_30) - 1.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn short_reels_stay_unique() {
        let mut tl = Timeline::new("t", 1920, 1080, Rate::FPS_30);
        for p in [r"C:\a\IMG_1234.MOV", r"C:\a\IMG_1235.MOV", r"C:\a\Capital Building 1.mov", r"C:\a\Capital Building 2.mov", r"C:\b\Capital Building 1.mov"] {
            tl.media_index(XMedia::new(p, file_name(p)));
        }
        let r = reel_names(&tl, ReelNames::Short8);
        assert_eq!(r[..4], ["IMG_1234", "IMG_1235", "CAPITALB", "UILDING2"]);
        let mut u = r.clone();
        u.sort();
        u.dedup();
        assert_eq!(u.len(), 5, "{r:?}");
        assert!(r.iter().all(|x| x.len() <= 8));
    }
}
