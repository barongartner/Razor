//! Smart rendering: stretches of the timeline that are just a source clip playing untouched get
//! their packets stream-copied into the export; only the frames around edits (and anything with
//! effects, titles, transitions or other layers) are rendered and encoded.
//!
//! It only copies when that is certainly safe, and otherwise falls back to a full encode:
//! - The preset is H.264 or H.265 (x264/x265) in MP4, MOV or MKV, at the sequence size and rate.
//! - The frame shows exactly one layer: a media clip at normal speed, no effects beyond default
//!   transform/opacity, no captions, nothing above or below it, not rotated, same size.
//! - The source stream matches the encoder exactly: same codec, size, pixel format, color tags,
//!   frame rate, and the same SPS/PPS (VPS) as x264/x265 produce with this preset. In practice
//!   that means footage Razor exported earlier with the same preset (re-exports, nested
//!   exports, render previews). Camera footage never matches and is always re-encoded.
//! - Only whole closed GOPs are copied: from one IDR frame up to the next IDR (or the end of the
//!   file), entirely inside the stretch, with one packet per frame. Each encoded stretch starts
//!   a fresh encoder (so it opens with an IDR) and is flushed before the next copied GOP.
//! - Decode timestamps are rewritten for the whole spliced stream (see `encode::Restamp`).
//! - The result is verified at every splice point plus the usual sample frames. Any problem
//!   (planning, timing, verification) deletes the file and does a full encode.

use crate::encode::{Encoder, EncoderSetup};
use crate::export::{self, CancelToken, ExportReport, ExportRequest, FrameSlot, Progress, ProgressMeter, SmartStats, Stage};
use crate::ff::{self, InputCtx, Packet, check};
use crate::preset::{Container, OutputSize, Preset, VideoCodec};
use crate::render::{AudioRenderer, FrameRenderer};
use crate::timing::{self, Layout, Timing};
use crate::verify::{self, VerifyOptions};
use anyhow::{Result, anyhow, bail};
use ffmpeg_next::ffi::*;
use razor_core::{FrameBlend, ItemId, LayerSource, MediaId, Project, SequenceId, Time, Value, registry, resolve_frame};
use std::collections::HashMap;
use std::os::raw::c_int;
use std::path::PathBuf;
use std::time::Instant;

/// Whether the preset can be smart rendered at all.
pub fn applies(p: &Preset) -> bool {
    let Some(v) = &p.video else { return false };
    matches!(p.container, Container::Mp4 | Container::Mov | Container::Mkv)
        && matches!(v.codec, VideoCodec::H264 | VideoCodec::H265)
        && v.pix_fmt.is_yuv()
        && v.size == OutputSize::Sequence
        && v.rate.is_none()
        // Copied stretches can't take a second pass or a loudness gain.
        && !matches!(v.rate_control, crate::preset::RateControl::TwoPass { .. })
        && p.audio.as_ref().map(|a| a.normalize.is_none()).unwrap_or(true)
}

// ---------------------------------------------------------------- bitstream helpers

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Codec {
    H264,
    Hevc,
}

fn nal_type(c: Codec, first: u8) -> u8 {
    match c {
        Codec::H264 => first & 0x1f,
        Codec::Hevc => (first >> 1) & 0x3f,
    }
}

fn is_param_set(c: Codec, t: u8) -> bool {
    match c {
        Codec::H264 => t == 7 || t == 8,
        Codec::Hevc => (32..=34).contains(&t),
    }
}

fn is_idr(c: Codec, t: u8) -> bool {
    match c {
        Codec::H264 => t == 5,
        Codec::Hevc => t == 19 || t == 20,
    }
}

/// Split Annex B data into NAL units (start codes removed, trailing zero bytes trimmed).
pub fn annexb_nals(d: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (n, &s) in starts.iter().enumerate() {
        let mut e = if n + 1 < starts.len() { starts[n + 1] - 3 } else { d.len() };
        while e > s && d[e - 1] == 0 {
            e -= 1;
        }
        if e > s {
            out.push(&d[s..e]);
        }
    }
    out
}

/// Split length-prefixed (MP4 style) data into NAL units.
pub fn length_nals(d: &[u8], len_size: usize) -> Option<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < d.len() {
        if i + len_size > d.len() {
            return None;
        }
        let mut n = 0usize;
        for k in 0..len_size {
            n = n << 8 | d[i + k] as usize;
        }
        i += len_size;
        if i + n > d.len() {
            return None;
        }
        if n > 0 {
            out.push(&d[i..i + n]);
        }
        i += n;
    }
    Some(out)
}

/// How a stream frames its NAL units: Annex B (start codes) or length-prefixed with this many
/// bytes, read from its extradata.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Framing {
    AnnexB,
    Length(usize),
}

fn framing(c: Codec, extra: &[u8]) -> Framing {
    if extra.first() == Some(&1) {
        match c {
            Codec::H264 if extra.len() > 4 => Framing::Length((extra[4] & 3) as usize + 1),
            Codec::Hevc if extra.len() > 21 => Framing::Length((extra[21] & 3) as usize + 1),
            _ => Framing::AnnexB,
        }
    } else {
        Framing::AnnexB
    }
}

/// The parameter sets (SPS/PPS, plus VPS for HEVC) in a stream's extradata, sorted, whatever
/// the extradata's format (avcC, hvcC or Annex B).
fn param_sets(c: Codec, extra: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut sets: Vec<Vec<u8>> = Vec::new();
    if extra.first() == Some(&1) {
        let rd = |i: usize| -> Option<usize> { Some((*extra.get(i)? as usize) << 8 | *extra.get(i + 1)? as usize) };
        match c {
            Codec::H264 => {
                let mut i = 5;
                for (count_at_mask, _) in [(0x1f_u8, 7), (0xff_u8, 8)] {
                    let count = (*extra.get(i)? & count_at_mask) as usize;
                    i += 1;
                    for _ in 0..count {
                        let n = rd(i)?;
                        sets.push(extra.get(i + 2..i + 2 + n)?.to_vec());
                        i += 2 + n;
                    }
                }
            }
            Codec::Hevc => {
                let arrays = *extra.get(22)? as usize;
                let mut i = 23;
                for _ in 0..arrays {
                    i += 1;
                    let count = rd(i)?;
                    i += 2;
                    for _ in 0..count {
                        let n = rd(i)?;
                        let nal = extra.get(i + 2..i + 2 + n)?;
                        if !nal.is_empty() && is_param_set(c, nal_type(c, nal[0])) {
                            sets.push(nal.to_vec());
                        }
                        i += 2 + n;
                    }
                }
            }
        }
    } else {
        for nal in annexb_nals(extra) {
            if is_param_set(c, nal_type(c, nal[0])) {
                sets.push(nal.to_vec());
            }
        }
    }
    sets.sort();
    Some(sets)
}

fn packet_nals(f: Framing, d: &[u8]) -> Option<Vec<&[u8]>> {
    match f {
        Framing::AnnexB => Some(annexb_nals(d)),
        Framing::Length(n) => length_nals(d, n),
    }
}

/// Rewrite a packet to Annex B (what x264/x265 output), so copied and encoded packets look the
/// same to the muxer.
fn to_annexb(f: Framing, d: &[u8], out: &mut Vec<u8>) -> Option<()> {
    out.clear();
    match f {
        Framing::AnnexB => out.extend_from_slice(d),
        Framing::Length(n) => {
            for nal in length_nals(d, n)? {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(nal);
            }
        }
    }
    Some(())
}

// ---------------------------------------------------------------- planning

#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    /// Render and encode output frames [start, end).
    Encode { start: u64, end: u64 },
    /// Stream-copy source frames [src_start, src_end) of `media` as output frames starting at
    /// `start`. `gops` are the IDR frame indices that start each GOP (first is `src_start`).
    Copy { start: u64, end: u64, media: MediaId, src_start: i64, src_end: i64, gops: Vec<i64> },
}

impl Segment {
    pub fn range(&self) -> (u64, u64) {
        match self {
            Segment::Encode { start, end } | Segment::Copy { start, end, .. } => (*start, *end),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub segments: Vec<Segment>,
    /// Reorder delay (frames) the restamped stream needs.
    pub delay: i64,
    /// Why nothing (or less than expected) could be copied.
    pub notes: Vec<String>,
}

impl Plan {
    pub fn copied_frames(&self) -> u64 {
        self.segments.iter().filter(|s| matches!(s, Segment::Copy { .. })).map(|s| s.range().1 - s.range().0).sum()
    }
}

/// A frame the timeline shows as an untouched source frame: (media, item, source time).
fn plain_frame(p: &Project, seq: SequenceId, t: Time, w: u32, h: u32) -> Option<(MediaId, ItemId, Time)> {
    let g = resolve_frame(p, seq, t)?;
    if !g.captions.is_empty() || g.layers.len() != 1 {
        return None;
    }
    let l = &g.layers[0];
    let LayerSource::Media { media, time, blend, rate } = &l.source else { return None };
    if *rate != 1.0 || *blend != FrameBlend::Nearest {
        return None;
    }
    for e in &l.effects {
        if !matches!(e.kind.as_str(), "razor.transform" | "razor.opacity") || e.mask.is_some() {
            return None;
        }
        let d = registry::get(&e.kind)?;
        for pd in &d.params {
            if e.kind == "razor.transform" && pd.name == "fit" {
                continue;
            }
            let v = e.params.get(pd.name).cloned().unwrap_or_else(|| pd.default.clone());
            if !same_value(&v, &pd.default) {
                return None;
            }
        }
    }
    let m = p.media(*media)?;
    let v = m.info.video.as_ref()?;
    if v.rotation.rem_euclid(360) != 0 || v.has_alpha || (v.width, v.height) != (w, h) {
        return None;
    }
    Some((*media, l.item, *time))
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => a == b,
    }
}

struct Source {
    path: PathBuf,
    input: InputCtx,
    stream: usize,
    codec: Codec,
    framing: Framing,
    fps: f64,
    tb: f64,
    start_pts: i64,
}

impl Source {
    fn frame_of(&self, pts: i64) -> i64 {
        (((pts - self.start_pts) as f64 * self.tb) * self.fps).round() as i64
    }
    fn pts_of(&self, frame: i64) -> i64 {
        (frame as f64 / self.fps / self.tb).round() as i64 + self.start_pts
    }
}

/// Open a source and check it matches the encoder exactly. Err explains the mismatch.
fn open_source(path: &str, enc: &Encoder, rate: razor_core::Rate, w: u32, h: u32) -> Result<Source> {
    let input = InputCtx::open(std::path::Path::new(path))?;
    let stream = input.first(AVMediaType::AVMEDIA_TYPE_VIDEO).ok_or_else(|| anyhow!("no video stream"))?;
    let par = input.params(stream);
    let st = input.stream(stream);
    let want_id = enc.video_codec_id().ok_or_else(|| anyhow!("no video encoder"))?;
    if par.codec_id != want_id {
        bail!("{} isn't {}", ff::codec_name(par.codec_id), ff::codec_name(want_id));
    }
    let codec = if want_id == AVCodecID::AV_CODEC_ID_H264 { Codec::H264 } else { Codec::Hevc };
    let v = enc.video.as_ref().unwrap();
    let e = v.enc.get();
    if (par.width as u32, par.height as u32) != (w, h) {
        bail!("{}x{} isn't {w}x{h}", par.width, par.height);
    }
    if par.format != e.pix_fmt as c_int {
        bail!("{} isn't {}", ff::pix_fmt_name(par.format), ff::pix_fmt_name(e.pix_fmt as c_int));
    }
    if par.color_range != e.color_range || par.color_space != e.colorspace || par.color_primaries != e.color_primaries || par.color_trc != e.color_trc {
        bail!("color tags differ");
    }
    if !matches!(par.field_order, AVFieldOrder::AV_FIELD_PROGRESSIVE | AVFieldOrder::AV_FIELD_UNKNOWN) {
        bail!("interlaced");
    }
    let fr = st.avg_frame_rate;
    if fr.num <= 0 || (fr.num as i64 * rate.den as i64) != (fr.den as i64 * rate.num as i64) {
        bail!("frame rate {}/{} isn't the sequence's {}/{}", fr.num, fr.den, rate.num, rate.den);
    }
    let extra = unsafe { if par.extradata.is_null() { &[][..] } else { std::slice::from_raw_parts(par.extradata, par.extradata_size as usize) } };
    let mine = param_sets(codec, &enc.video_extradata());
    let theirs = param_sets(codec, extra);
    if mine.is_none() || mine != theirs || mine.as_ref().map(|m| m.is_empty()).unwrap_or(true) {
        bail!("its SPS/PPS differ from what the encoder makes with this preset");
    }
    let tb = st.time_base.num as f64 / st.time_base.den.max(1) as f64;
    let start_pts = if st.start_time == AV_NOPTS_VALUE { 0 } else { st.start_time };
    Ok(Source { path: PathBuf::from(path), framing: framing(codec, extra), input, stream, codec, fps: rate.fps(), tb, start_pts })
}

struct ScanPacket {
    frame: i64,
    idr: bool,
}

/// Read the source's packets for frames [j0, j1) plus the GOP after, in decode order.
/// Returns the packets and whether the end of the file was reached.
fn scan(src: &mut Source, j0: i64, j1: i64) -> Result<(Vec<ScanPacket>, bool)> {
    let ts = src.pts_of(j0);
    unsafe {
        check(av_seek_frame(src.input.0, src.stream as c_int, ts, AVSEEK_FLAG_BACKWARD as c_int), "seeking the source")?;
    }
    let mut pkt = Packet::new();
    let mut out = Vec::new();
    loop {
        if !src.input.read(&mut pkt)? {
            return Ok((out, true));
        }
        let p = unsafe { &*pkt.0 };
        if p.stream_index as usize != src.stream {
            continue;
        }
        if p.pts == AV_NOPTS_VALUE {
            bail!("a source packet has no timestamp");
        }
        let frame = src.frame_of(p.pts);
        let nals = packet_nals(src.framing, pkt.data()).ok_or_else(|| anyhow!("can't parse a source packet"))?;
        let idr = pkt.is_key() && nals.iter().any(|n| !n.is_empty() && is_idr(src.codec, nal_type(src.codec, n[0])));
        if idr && frame >= j1 {
            out.push(ScanPacket { frame, idr });
            return Ok((out, false));
        }
        out.push(ScanPacket { frame, idr });
    }
}

/// Whole GOPs inside source frames [j0, j1): (IDR starts, end frame, reorder depth needed).
fn copyable_gops(pkts: &[ScanPacket], eof: bool, j0: i64, j1: i64) -> (Vec<i64>, i64, i64) {
    // Packets grouped by GOP: each starts at an IDR (decode order).
    let starts: Vec<usize> = pkts.iter().enumerate().filter(|(_, p)| p.idr).map(|(i, _)| i).collect();
    let mut gops = Vec::new();
    let mut end = j0;
    let mut depth = 0i64;
    for (n, &s) in starts.iter().enumerate() {
        let first = pkts[s].frame;
        let (stop, next_frame) = match starts.get(n + 1) {
            Some(&e) => (e, pkts[e].frame),
            None if eof => (pkts.len(), pkts[s..].iter().map(|p| p.frame).max().unwrap_or(first) + 1),
            None => break,
        };
        if first < j0 || next_frame > j1 {
            if first >= j1 {
                break;
            }
            continue;
        }
        // Exactly one packet per frame, covering [first, next_frame).
        let mut frames: Vec<i64> = pkts[s..stop].iter().map(|p| p.frame).collect();
        let len = (next_frame - first) as usize;
        let mut d = 0;
        for (i, f) in frames.iter().enumerate() {
            d = d.max(i as i64 - (f - first));
        }
        frames.sort_unstable();
        let ok = frames.len() == len && frames.iter().enumerate().all(|(i, f)| *f == first + i as i64);
        if !ok {
            // A gap or a broken GOP: stop copying here; what's after can still be a new run.
            if !gops.is_empty() {
                break;
            }
            continue;
        }
        if !gops.is_empty() && first != end {
            break;
        }
        gops.push(first);
        end = next_frame;
        depth = depth.max(d);
    }
    (gops, end, depth)
}

/// Work out which output frames can be copied from which sources.
fn plan(project: &Project, seq: SequenceId, timing: &Timing, geom: Layout, enc: &Encoder) -> Result<Plan> {
    let mut plan = Plan { delay: enc.video_delay(), ..Default::default() };
    if geom.crop || geom.render_w != geom.out_w || geom.render_h != geom.out_h {
        plan.notes.push("output size differs from the sequence".into());
        return Ok(plan);
    }
    let fd = timing.rate.frame_duration();
    // 1. Runs of plain frames: same item, consecutive source times.
    struct Run {
        media: MediaId,
        start: u64,
        end: u64,
        src0: Time,
    }
    let mut runs: Vec<Run> = Vec::new();
    let mut prev: Option<(ItemId, Time)> = None;
    for k in 0..timing.frames {
        let t = timing.frame_time(k);
        let f = plain_frame(project, seq, t, geom.out_w, geom.out_h);
        match (f, runs.last_mut(), prev) {
            (Some((m, item, st)), Some(r), Some((pi, pt))) if r.end == k && pi == item && st - pt == fd && r.media == m => {
                r.end = k + 1;
            }
            (Some((m, _, st)), _, _) => runs.push(Run { media: m, start: k, end: k + 1, src0: st }),
            _ => {}
        }
        prev = f.map(|(_, i, st)| (i, st));
    }
    // 2. Whole GOPs inside each run.
    let mut sources: HashMap<MediaId, Result<Source, String>> = HashMap::new();
    let mut copies: Vec<Segment> = Vec::new();
    for r in runs.iter().filter(|r| r.end - r.start >= 2) {
        let media = project.media(r.media).ok_or_else(|| anyhow!("missing media"))?;
        let src = sources.entry(r.media).or_insert_with(|| open_source(&media.path, enc, timing.rate, geom.out_w, geom.out_h).map_err(|e| format!("{}: {e:#}", media.name)));
        let src = match src {
            Ok(s) => s,
            Err(e) => {
                if !plan.notes.contains(e) {
                    plan.notes.push(e.clone());
                }
                continue;
            }
        };
        let fj = r.src0.secs() * src.fps;
        let j0 = fj.round() as i64;
        if (fj - j0 as f64).abs() > 0.01 {
            plan.notes.push(format!("{}: clip starts between source frames", media.name));
            continue;
        }
        let j1 = j0 + (r.end - r.start) as i64;
        let (pkts, eof) = scan(src, j0, j1)?;
        let (gops, end, depth) = copyable_gops(&pkts, eof, j0, j1);
        if gops.is_empty() {
            continue;
        }
        plan.delay = plan.delay.max(depth);
        let start = r.start + (gops[0] - j0) as u64;
        copies.push(Segment::Copy { start, end: start + (end - gops[0]) as u64, media: r.media, src_start: gops[0], src_end: end, gops });
    }
    // 3. Fill the gaps with encoded stretches.
    let mut at = 0;
    for c in copies {
        let (s, e) = c.range();
        if s > at {
            plan.segments.push(Segment::Encode { start: at, end: s });
        }
        plan.segments.push(c);
        at = e;
    }
    if at < timing.frames {
        plan.segments.push(Segment::Encode { start: at, end: timing.frames });
    }
    Ok(plan)
}

// ---------------------------------------------------------------- export

/// Export with smart rendering, falling back to a normal export whenever it can't be sure.
pub fn export_smart(
    project: &Project,
    seq: SequenceId,
    req: &ExportRequest,
    mut video: Option<&mut (dyn FrameRenderer + '_)>,
    mut audio: Option<&mut (dyn AudioRenderer + '_)>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<ExportReport> {
    let attempt = try_smart(project, seq, req, video.as_deref_mut(), audio.as_deref_mut(), cancel, progress);
    let reason = match attempt {
        Ok(Ok(report)) => return Ok(report),
        Ok(Err(reason)) => reason,
        Err(e) => {
            if cancel.is_cancelled() {
                let _ = std::fs::remove_file(&req.output);
                return Err(e);
            }
            format!("{e:#}")
        }
    };
    let _ = std::fs::remove_file(&req.output);
    let mut r = export::export(req, video, audio, cancel, progress)?;
    r.smart = Some(SmartStats { copied_frames: 0, encoded_frames: r.frames, segments: 1, fallback: Some(reason) });
    Ok(r)
}

/// Ok(Err(reason)) when smart rendering doesn't apply; Err on a failure mid-way.
fn try_smart(
    project: &Project,
    seq: SequenceId,
    req: &ExportRequest,
    mut video: Option<&mut (dyn FrameRenderer + '_)>,
    mut audio: Option<&mut (dyn AudioRenderer + '_)>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<std::result::Result<ExportReport, String>> {
    let started = Instant::now();
    let p = &req.preset;
    if !applies(p) {
        return Ok(Err("the preset can't be smart rendered".into()));
    }
    let Some(r) = video.as_deref_mut() else { return Ok(Err("no frame renderer".into())) };
    let (geom, rate) = timing::output_layout(p, &req.source).unwrap();
    if rate != req.source.rate {
        return Ok(Err("output rate differs from the sequence".into()));
    }
    let out_sr = p.audio.as_ref().map(|a| a.output_rate(req.source.sample_rate)).unwrap_or(req.source.sample_rate);
    let timing = Timing::new(req.range, rate, out_sr, true);
    let layout = export::render_layout(p, r);
    let audio_in = if p.audio.is_some() { audio.as_deref().map(|a| (a.sample_rate(), a.channels())) } else { None };
    if let Some(dir) = req.output.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let setup = EncoderSetup {
        path: &req.output,
        preset: p,
        width: geom.out_w,
        height: geom.out_h,
        rate,
        src_layout: layout,
        audio_in,
        audio_samples: timing.samples,
        seq_audio: (req.source.sample_rate, req.source.channels),
    };
    progress(&ProgressMeter::new(Stage::Preparing, 0).at(0));
    let mut enc = Encoder::open(&setup)?;
    let plan = plan(project, seq, &timing, geom, &enc)?;
    let copied = plan.copied_frames();
    if copied == 0 {
        drop(enc);
        let why = if plan.notes.is_empty() { "nothing on the timeline can be copied".to_string() } else { plan.notes.join("; ") };
        return Ok(Err(why));
    }
    enc.set_restamp(plan.delay);

    let a_rate = audio.as_deref().map(|a| a.sample_rate()).unwrap_or(48000);
    let a_ch = audio.as_deref().map(|a| a.channels() as usize).unwrap_or(0);
    let mut abuf = vec![0f32; ((a_rate as f64 / rate.fps()).ceil() as usize + 2) * a_ch.max(1)];
    let mut push_audio = |enc: &mut Encoder, k: u64, audio: &mut Option<&mut (dyn AudioRenderer + '_)>| -> Result<()> {
        if let (Some(a), true) = (audio.as_deref_mut(), audio_in.is_some()) {
            let s = timing.frame_time(k).samples(a_rate);
            let e = timing.frame_time(k + 1).samples(a_rate);
            let len = (e - s).max(0) as usize * a_ch;
            if len > abuf.len() {
                abuf.resize(len, 0.0);
            }
            a.render(s, &mut abuf[..len])?;
            enc.push_audio(&abuf[..len])?;
        }
        Ok(())
    };

    let mut slot = FrameSlot::with_color(geom, layout, p.video.as_ref().map(|v| v.color).unwrap_or_default());
    let mut meter = ProgressMeter::new(Stage::Rendering, timing.frames);
    let mut done = 0u64;
    let mut opened: HashMap<MediaId, Source> = HashMap::new();
    let mut pkt = Packet::new();
    let mut scratch: Vec<u8> = Vec::new();
    let mut checkpoints: Vec<u64> = Vec::new();
    for seg in &plan.segments {
        if cancel.is_cancelled() {
            bail!("cancelled");
        }
        let (s0, s1) = seg.range();
        checkpoints.extend([s0, s1 - 1]);
        match seg {
            Segment::Encode { start, end } => {
                meter.stage = Stage::Rendering;
                for k in *start..*end {
                    if cancel.is_cancelled() {
                        bail!("cancelled");
                    }
                    r.render(timing.frame_time(k), &mut slot.target())?;
                    enc.push_video(&slot.buf, slot.enc_offsets(), slot.stride)?;
                    push_audio(&mut enc, k, &mut audio)?;
                    done += 1;
                    meter.tick(done, false, progress);
                }
            }
            Segment::Copy { start, end, media, src_start, src_end, gops } => {
                meter.stage = Stage::Copying;
                enc.end_video_segment()?;
                if !opened.contains_key(media) {
                    let path = &project.media(*media).unwrap().path;
                    opened.insert(*media, open_source(path, &enc, rate, geom.out_w, geom.out_h)?);
                }
                let src = opened.get_mut(media).unwrap();
                let ts = src.pts_of(*src_start);
                unsafe {
                    check(av_seek_frame(src.input.0, src.stream as c_int, ts, AVSEEK_FLAG_BACKWARD as c_int), "seeking the source")?;
                }
                let total = (src_end - src_start) as u64;
                let mut written = 0u64;
                let mut started_copy = false;
                let mut gop_end_out = *start;
                let mut gi = 0usize;
                while written < total {
                    if !src.input.read(&mut pkt)? {
                        bail!("{} ended early while copying", src.path.display());
                    }
                    if unsafe { (*pkt.0).stream_index } as usize != src.stream {
                        continue;
                    }
                    let frame = src.frame_of(unsafe { (*pkt.0).pts });
                    if !started_copy {
                        if frame != *src_start || !pkt.is_key() {
                            continue;
                        }
                        started_copy = true;
                    }
                    // Starting a new GOP: first give the audio for the previous one.
                    if gi < gops.len() && frame == gops[gi] && pkt.is_key() {
                        let gop_start_out = start + (gops[gi] - src_start) as u64;
                        for k in gop_end_out..gop_start_out {
                            push_audio(&mut enc, k, &mut audio)?;
                        }
                        gop_end_out = gop_start_out;
                        gi += 1;
                    }
                    if frame < *src_start || frame >= *src_end {
                        bail!("source frame {frame} outside the copied GOPs");
                    }
                    to_annexb(src.framing, pkt.data(), &mut scratch).ok_or_else(|| anyhow!("can't parse a source packet"))?;
                    let mut out = Packet::new();
                    unsafe {
                        check(av_new_packet(out.0, scratch.len() as c_int), "allocating a packet")?;
                        std::ptr::copy_nonoverlapping(scratch.as_ptr(), (*out.0).data, scratch.len());
                        (*out.0).flags = (*pkt.0).flags;
                    }
                    enc.write_copied(&mut out, (start + (frame - src_start) as u64) as i64)?;
                    written += 1;
                    done += 1;
                    meter.tick(done, false, progress);
                }
                for k in gop_end_out..*end {
                    push_audio(&mut enc, k, &mut audio)?;
                }
                enc.skip_video_frames(total as i64);
            }
        }
    }
    let info = enc.finish()?;
    let mut report = ExportReport {
        output: req.output.to_string_lossy().into_owned(),
        preset: p.id.clone(),
        frames: timing.frames,
        samples: if audio_in.is_some() { timing.samples } else { 0 },
        duration_secs: timing.duration().secs(),
        width: geom.out_w,
        height: geom.out_h,
        encoders: info,
        smart: Some(SmartStats {
            copied_frames: copied,
            encoded_frames: timing.frames - copied,
            segments: plan.segments.len(),
            fallback: None,
        }),
        ..Default::default()
    };
    // Always verify a spliced file, at every splice point, even if the caller didn't ask.
    let opts = req.verify.clone().unwrap_or_else(VerifyOptions::default);
    let mut meter = ProgressMeter::new(Stage::Verifying, 1);
    meter.tick(0, true, progress);
    let exp = export::expected_for(req, Some(geom), rate, &timing, audio_in.map(|a| a.1));
    checkpoints.sort_unstable();
    checkpoints.dedup();
    let v = verify::verify_frames(&req.output, &exp, Some(r), &opts, &checkpoints)?;
    if !v.ok {
        return Ok(Err(format!("the spliced file failed verification ({}); encoded everything instead", v.problems.join("; "))));
    }
    report.verify = Some(v);
    report.elapsed_secs = started.elapsed().as_secs_f64();
    progress(&ProgressMeter::new(Stage::Done, 1).at(1));
    Ok(Ok(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annexb_and_length_framing() {
        let ab = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9, 9, 0];
        let n = annexb_nals(&ab);
        assert_eq!(n, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9, 9][..]]);
        let lp = [0, 0, 0, 2, 0x65, 7, 0, 0, 0, 1, 0x06];
        assert_eq!(length_nals(&lp, 4).unwrap(), vec![&[0x65, 7][..], &[0x06][..]]);
        assert!(length_nals(&[0, 0, 0, 9, 1], 4).is_none());
        let mut out = Vec::new();
        to_annexb(Framing::Length(4), &lp, &mut out).unwrap();
        assert_eq!(out, vec![0, 0, 0, 1, 0x65, 7, 0, 0, 0, 1, 0x06]);
    }

    #[test]
    fn avcc_and_annexb_param_sets_compare_equal() {
        let sps = vec![0x67, 0x64, 0x00, 0x1f, 0xac];
        let pps = vec![0x68, 0xee, 0x3c, 0x80];
        let mut avcc = vec![1, 0x64, 0x00, 0x1f, 0xff, 0xe1];
        avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(&sps);
        avcc.push(1);
        avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(&pps);
        let mut annexb = vec![0, 0, 0, 1];
        annexb.extend_from_slice(&sps);
        annexb.extend_from_slice(&[0, 0, 0, 1]);
        annexb.extend_from_slice(&pps);
        annexb.extend_from_slice(&[0, 0, 1, 0x06, 5, 1]); // SEI is ignored
        assert_eq!(param_sets(Codec::H264, &avcc), param_sets(Codec::H264, &annexb));
        assert_eq!(framing(Codec::H264, &avcc), Framing::Length(4));
        assert_eq!(framing(Codec::H264, &annexb), Framing::AnnexB);
        let mut other = annexb.clone();
        other[6] = 0x4d;
        assert_ne!(param_sets(Codec::H264, &avcc), param_sets(Codec::H264, &other));
    }

    fn pk(frame: i64, idr: bool) -> ScanPacket {
        ScanPacket { frame, idr }
    }

    #[test]
    fn gops_inside_a_run() {
        // GOPs at 0, 4, 8, 12 with B-frames (decode order I P B B), file ends at 16.
        let mut pkts = Vec::new();
        for g in [0, 4, 8, 12] {
            pkts.extend([pk(g, true), pk(g + 3, false), pk(g + 1, false), pk(g + 2, false)]);
        }
        // Run covers source frames 2..14: only the GOPs at 4 and 8 fit.
        let (gops, end, depth) = copyable_gops(&pkts, true, 2, 14);
        assert_eq!(gops, vec![4, 8]);
        assert_eq!(end, 12);
        assert_eq!(depth, 1);
        // Run to the end of the file: the last GOP counts.
        let (gops, end, _) = copyable_gops(&pkts, true, 4, 16);
        assert_eq!(gops, vec![4, 8, 12]);
        assert_eq!(end, 16);
        // Not at EOF: the GOP at 12 has no IDR after it in the scan, so it isn't known to be
        // complete and is dropped.
        let (gops, end, _) = copyable_gops(&pkts[..14], false, 0, 16);
        assert_eq!(gops, vec![0, 4, 8]);
        assert_eq!(end, 12);
    }

    #[test]
    fn broken_gop_is_not_copied() {
        // GOP at 4 is missing frame 6.
        let pkts = vec![pk(0, true), pk(1, false), pk(2, false), pk(3, false), pk(4, true), pk(5, false), pk(7, false), pk(8, true)];
        let (gops, end, _) = copyable_gops(&pkts, false, 0, 8);
        assert_eq!(gops, vec![0]);
        assert_eq!(end, 4);
    }
}
