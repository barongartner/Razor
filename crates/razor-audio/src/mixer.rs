//! The mixer: turns a `razor_core::AudioGraph` into samples.
//!
//! Signal flow, per block:
//!
//! ```text
//! segment: source (speed, reverse, stretch) -> clip effects (volume, pan, ...) -> fades
//! track:   sum of segments -> track effects -> fader -> pan -> meter
//! master:  sum of audible tracks -> master effects -> master volume -> safety limiter
//! ```
//!
//! Every node (segment, track, master) compensates its own effect latency: it reads its input
//! that many samples ahead, and primes itself after a seek, so a limiter's lookahead or the
//! noise remover's frame never pushes sound out of sync with the picture.
//!
//! `set_graph` allocates (it builds effect processors); `render` never does.

use crate::AudioProvider;
use crate::dsp::{Planar, db_to_gain};
use crate::effects::{self, Ctx, GainRamp, PanRamp, Processor, SafetyLimiter};
use crate::fades::FadeShape;
use crate::stretch::{Scratch, SegmentReader, SourceMap, SourceReader};
use razor_core::{AudioGraph, AudioSegment, EffectId, EffectInstance, ItemId, Time, TrackId};

/// Largest block `render` processes at once (longer requests are split).
pub const MAX_BLOCK: usize = 1024;

struct FxSlot {
    inst: EffectInstance,
    proc: Box<dyn Processor>,
}

#[derive(Default)]
struct FxChain {
    slots: Vec<FxSlot>,
    latency: usize,
}

impl FxChain {
    /// Build from instances, reusing processors (and their state) from `old` by effect id.
    fn build(effects: &[EffectInstance], old: &mut FxChain, rate: u32, channels: usize) -> FxChain {
        let mut slots = Vec::with_capacity(effects.len());
        for e in effects.iter().filter(|e| e.enabled) {
            let reused = old.slots.iter().position(|s| s.inst.id == e.id && s.inst.kind == e.kind).map(|i| old.slots.swap_remove(i).proc);
            let proc = match reused {
                Some(p) => p,
                None => match effects::make(&e.kind, rate as f64, channels, MAX_BLOCK) {
                    Some(p) => p,
                    None => continue,
                },
            };
            slots.push(FxSlot { inst: e.clone(), proc });
        }
        let mut c = FxChain { slots, latency: 0 };
        for s in c.slots.iter_mut() {
            s.proc.configure(&s.inst);
            s.proc.maintain();
        }
        c.latency = c.slots.iter().map(|s| s.proc.latency()).sum();
        c
    }
    fn process(&mut self, ctx: &Ctx, buf: &mut Planar) {
        for s in self.slots.iter_mut() {
            s.proc.process(&s.inst, ctx, buf);
        }
    }
    fn reset(&mut self) {
        for s in self.slots.iter_mut() {
            s.proc.reset();
        }
    }
    fn maintain(&mut self) {
        for s in self.slots.iter_mut() {
            s.proc.maintain();
        }
    }
    fn ids(&self) -> impl Iterator<Item = EffectId> + '_ {
        self.slots.iter().map(|s| s.inst.id)
    }
}

#[derive(Copy, Clone, Debug)]
struct Fade {
    /// Timeline samples.
    start: i64,
    end: i64,
    shape: FadeShape,
}

impl Fade {
    #[inline]
    fn progress(&self, t: i64) -> f64 {
        ((t - self.start) as f64 / (self.end - self.start).max(1) as f64).clamp(0.0, 1.0)
    }
}

struct SegNode {
    seg: AudioSegment,
    /// Timeline samples where the segment sounds (extended into handles by crossfades).
    play_start: i64,
    play_end: i64,
    /// First timeline sample at or after the item's start (item-local sample zero)...
    origin: i64,
    /// ...and how far into the item it sits, in samples (0 up to 1).
    offset: f64,
    fade_in: Option<Fade>,
    fade_out: Option<Fade>,
    reader: SegmentReader,
    fx: FxChain,
    expected: Option<i64>,
}

/// Per-track meter values for the last rendered block (post fader and pan).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct BlockLevel {
    pub peak: [f32; 2],
    /// Sum of squares and sample count, so callers can integrate RMS over any window.
    pub sum_sq: [f32; 2],
    pub frames: usize,
}

impl BlockLevel {
    fn measure(buf: &Planar) -> BlockLevel {
        let mut l = BlockLevel { frames: buf.frames, ..Default::default() };
        for c in 0..buf.channels.min(2) {
            // Eight independent lanes so the loop vectorizes.
            let (mut p, mut s) = ([0.0f32; 8], [0.0f32; 8]);
            let x = buf.ch(c);
            let mut chunks = x.chunks_exact(8);
            for ch in &mut chunks {
                for k in 0..8 {
                    let a = ch[k].abs();
                    p[k] = if a > p[k] { a } else { p[k] };
                    s[k] += ch[k] * ch[k];
                }
            }
            let (mut pm, mut ss) = (0.0f32, 0.0f32);
            for k in 0..8 {
                pm = pm.max(p[k]);
                ss += s[k];
            }
            for v in chunks.remainder() {
                pm = pm.max(v.abs());
                ss += v * v;
            }
            l.peak[c] = pm;
            l.sum_sq[c] = ss;
        }
        if buf.channels == 1 {
            l.peak[1] = l.peak[0];
            l.sum_sq[1] = l.sum_sq[0];
        }
        l
    }
}

struct TrackNode {
    id: TrackId,
    volume_db: f32,
    pan: f32,
    muted: bool,
    solo: bool,
    segs: Vec<SegNode>,
    /// Running max of `play_end` over `segs` (sorted by `play_start`) for fast overlap scans.
    max_end: Vec<i64>,
    fx: FxChain,
    fader: GainRamp,
    panner: PanRamp,
    expected: Option<i64>,
    level: BlockLevel,
    /// Mute/solo gate: current gain (0 or 1 once settled) and the next sample it expects.
    /// It keeps time even while the track is silent, so an unmute glides in.
    gate: f32,
    gate_next: Option<i64>,
}

/// How long mute and solo take to glide, in seconds.
const GATE_GLIDE_S: f64 = 0.005;

struct MasterNode {
    fx: FxChain,
    volume_db: f32,
    fader: GainRamp,
    safety: SafetyLimiter,
    expected: Option<i64>,
    level: BlockLevel,
}

struct Work {
    scratch: Scratch,
    sbuf: Planar,
    tbus: Planar,
    mbus: Planar,
    /// Some effect was reset since the last `Mixer::maintain`.
    needs_maintain: bool,
}

pub struct Mixer {
    rate: u32,
    channels: usize,
    tracks: Vec<TrackNode>,
    master: MasterNode,
    work: Work,
    any_solo: bool,
}

impl Mixer {
    /// A mixer producing `channels` (1 or 2) at `rate`.
    pub fn new(rate: u32, channels: usize) -> Mixer {
        let channels = channels.clamp(1, 2);
        Mixer {
            rate,
            channels,
            tracks: Vec::new(),
            master: MasterNode {
                fx: FxChain::default(),
                volume_db: 0.0,
                fader: GainRamp::new(rate as f64),
                safety: SafetyLimiter::new(rate as f64),
                expected: None,
                level: BlockLevel::default(),
            },
            work: Work {
                scratch: Scratch::new(MAX_BLOCK, rate),
                sbuf: Planar::new(channels, MAX_BLOCK),
                tbus: Planar::new(channels, MAX_BLOCK),
                mbus: Planar::new(channels, MAX_BLOCK),
                needs_maintain: false,
            },
            any_solo: false,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Load a new graph, keeping DSP state (reverb tails, compressor envelopes, stretch
    /// position) for everything that didn't change.
    pub fn set_graph(&mut self, g: &AudioGraph) {
        let rate = self.rate;
        let ch = self.channels;
        // A sample belongs to whatever covers its instant: an item spanning [start, end) owns
        // samples ceil(start) .. ceil(end). Frame boundaries at 29.97 fps fall between samples,
        // so rounding down would hand the cut's sample to the wrong side.
        let sp = |t: Time| -(-t).samples(rate);
        let fps = razor_core::FLICKS_PER_SECOND as i128;
        let offset_of = |t: Time| (sp(t) as i128 * fps - t.0 as i128 * rate as i128) as f64 / fps as f64;
        let mut old_tracks: Vec<TrackNode> = std::mem::take(&mut self.tracks);
        let mut tracks = Vec::with_capacity(g.tracks.len());
        for tm in &g.tracks {
            let mut old = old_tracks.iter().position(|t| t.id == tm.track).map(|i| old_tracks.swap_remove(i));
            let mut old_fx = old.as_mut().map(|o| std::mem::take(&mut o.fx)).unwrap_or_default();
            let old_latency = old_fx.latency;
            let fx = FxChain::build(&tm.effects, &mut old_fx, rate, ch);
            let mut old_segs: Vec<SegNode> = old.as_mut().map(|o| std::mem::take(&mut o.segs)).unwrap_or_default();
            let mut segs = Vec::new();
            for s in g.segments.iter().filter(|s| s.track == tm.track) {
                let fade_of = |pred: &dyn Fn(&razor_core::AudioFade) -> bool| {
                    g.fades.iter().find(|f| f.track == s.track && pred(f)).map(|f| Fade {
                        start: sp(f.range.start),
                        end: sp(f.range.end),
                        shape: FadeShape::from_kind(&f.kind),
                    })
                };
                let mut fade_in = fade_of(&|f| f.to == Some(s.item));
                let fade_out = fade_of(&|f| f.from == Some(s.item));
                if let Some(f) = fade_in.as_mut() {
                    // A crossfade into a clip that starts at the head of its media has nothing
                    // to play before the media begins. Fade in from where the audio starts, or
                    // it would pop in at full crossfade level halfway through.
                    if let Some(ts0) = media_start_sample(s, sp(s.start), offset_of(s.start), rate) {
                        if ts0 > f.start {
                            f.start = ts0.min(f.end);
                        }
                    }
                }
                let mut play_start = sp(s.start);
                let mut play_end = sp(s.start + s.duration);
                if let Some(f) = fade_in {
                    play_start = play_start.min(f.start);
                }
                if let Some(f) = fade_out {
                    play_end = play_end.max(f.end);
                }
                let prev = old_segs.iter().position(|o| o.seg.item == s.item).map(|i| old_segs.swap_remove(i));
                let node = match prev {
                    Some(mut o) => {
                        let same_audio = o.seg.source == s.source
                            && o.seg.source_in == s.source_in
                            && o.seg.speed == s.speed
                            && o.seg.start == s.start
                            && o.seg.duration == s.duration;
                        let lat = o.fx.latency;
                        let fx = FxChain::build(&s.effects, &mut o.fx, rate, ch);
                        let keep = same_audio && fx.latency == lat;
                        SegNode {
                            seg: s.clone(),
                            play_start,
                            play_end,
                            origin: sp(s.start),
                            offset: offset_of(s.start),
                            fade_in,
                            fade_out,
                            reader: if same_audio { o.reader } else { SegmentReader::new(&s.speed, rate, ch, MAX_BLOCK) },
                            fx,
                            expected: if keep { o.expected } else { None },
                        }
                    }
                    None => SegNode {
                        seg: s.clone(),
                        play_start,
                        play_end,
                        origin: sp(s.start),
                        offset: offset_of(s.start),
                        fade_in,
                        fade_out,
                        reader: SegmentReader::new(&s.speed, rate, ch, MAX_BLOCK),
                        fx: FxChain::build(&s.effects, &mut FxChain::default(), rate, ch),
                        expected: None,
                    },
                };
                segs.push(node);
            }
            segs.sort_by_key(|s| s.play_start);
            let mut max_end = Vec::with_capacity(segs.len());
            let mut m = i64::MIN;
            for s in &segs {
                m = m.max(s.play_end);
                max_end.push(m);
            }
            let (fader, panner, expected, gate, gate_next) = match old {
                Some(o) => (o.fader, o.panner, if fx.latency == old_latency { o.expected } else { None }, o.gate, o.gate_next),
                None => (GainRamp::new(rate as f64), PanRamp::default(), None, 0.0, None),
            };
            tracks.push(TrackNode {
                id: tm.track,
                volume_db: tm.volume_db,
                pan: tm.pan,
                muted: tm.muted,
                solo: tm.solo,
                segs,
                max_end,
                fx,
                fader,
                panner,
                expected,
                level: BlockLevel::default(),
                gate,
                gate_next,
            });
        }
        self.any_solo = tracks.iter().any(|t| t.solo);
        self.tracks = tracks;
        let old_lat = self.master.fx.latency;
        let mut old_fx = std::mem::take(&mut self.master.fx);
        self.master.fx = FxChain::build(&g.master_effects, &mut old_fx, rate, ch);
        if self.master.fx.latency != old_lat {
            self.master.expected = None;
        }
        self.master.volume_db = g.master_volume_db;
    }

    /// Housekeeping that must stay off the render path: effects rebuild what their resets
    /// used up (fresh noise-removal models) and free what they retired. The mixer thread
    /// calls this whenever it is ahead of the speakers; it does nothing when no effect has
    /// been reset since the last call. `set_graph` does the same for the effects it builds.
    pub fn maintain(&mut self) {
        if !std::mem::take(&mut self.work.needs_maintain) {
            return;
        }
        self.master.fx.maintain();
        for t in self.tracks.iter_mut() {
            t.fx.maintain();
            for s in t.segs.iter_mut() {
                s.fx.maintain();
            }
        }
    }

    /// Forget all continuity (the next render starts fresh, as after a seek).
    pub fn reset(&mut self) {
        self.master.expected = None;
        for t in self.tracks.iter_mut() {
            t.expected = None;
            t.gate_next = None;
            for s in t.segs.iter_mut() {
                s.expected = None;
            }
        }
    }

    /// Render timeline samples `t .. t + frames` (at the mixer rate) into interleaved `out`.
    pub fn render(&mut self, provider: &dyn AudioProvider, t: i64, frames: usize, out: &mut [f32]) {
        let ch = self.channels;
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            self.render_block(provider, t + done as i64, n);
            self.work.mbus.store_interleaved(&mut out[done * ch..(done + n) * ch]);
            done += n;
        }
    }

    /// Render one block into the master bus (`master_out`).
    fn render_block(&mut self, provider: &dyn AudioProvider, t: i64, n: usize) {
        let env = Env { provider, rate: self.rate, channels: self.channels };
        let m = &mut self.master;
        let lat = m.fx.latency as i64;
        if m.expected != Some(t) {
            self.work.needs_maintain = true;
            m.fx.reset();
            m.fader.reset();
            m.safety.reset();
            // Prime the master effects with the audio just before the block's input.
            let mut p = 0;
            while p < lat {
                let k = ((lat - p) as usize).min(MAX_BLOCK);
                tracks_sum(&env, &mut self.tracks, self.any_solo, &mut self.work, t + p, k);
                m.fx.process(&Ctx { rate: env.rate as f64, t: Time::from_samples(t + p, env.rate) }, &mut self.work.mbus);
                p += k as i64;
            }
        }
        tracks_sum(&env, &mut self.tracks, self.any_solo, &mut self.work, t + lat, n);
        let bus = &mut self.work.mbus;
        m.fx.process(&Ctx { rate: env.rate as f64, t: Time::from_samples(t + lat, env.rate) }, bus);
        m.fader.apply_const(db_to_gain(m.volume_db as f64) as f32, bus);
        m.safety.process(bus);
        m.level = BlockLevel::measure(bus);
        m.expected = Some(t + n as i64);
    }

    /// Levels of the last rendered block, per track (in graph order) and master.
    pub fn track_levels(&self) -> impl Iterator<Item = (TrackId, BlockLevel)> + '_ {
        self.tracks.iter().map(|t| (t.id, t.level))
    }
    pub fn master_level(&self) -> BlockLevel {
        self.master.level
    }
    /// Most gain reduction the master safety limiter applied since the last call, in dB
    /// (0 when it never touched the signal). Resets on read.
    pub fn take_safety_reduction_db(&mut self) -> f32 {
        std::mem::replace(&mut self.master.safety.max_reduction_db, 0.0)
    }
    /// Effect ids live in this mixer (for tests and debugging).
    pub fn effect_count(&self) -> usize {
        self.master.fx.ids().count() + self.tracks.iter().map(|t| t.fx.ids().count() + t.segs.iter().map(|s| s.fx.ids().count()).sum::<usize>()).sum::<usize>()
    }
    /// Timeline samples per item for debugging: (item, play start, play end).
    pub fn segment_ranges(&self) -> Vec<(ItemId, i64, i64)> {
        self.tracks.iter().flat_map(|t| t.segs.iter().map(|s| (s.seg.item, s.play_start, s.play_end))).collect()
    }
}

/// Timeline sample where a forward-playing segment reaches its media's first sample (source
/// time zero), when that comes after the segment's first sample. None for reverse and remapped
/// speeds (their heads never read before the media start, or can't be solved in closed form).
fn media_start_sample(s: &AudioSegment, origin: i64, offset: f64, rate: u32) -> Option<i64> {
    let sp = &s.speed;
    if !sp.remap.is_empty() || sp.reverse || sp.rate <= 0.0 {
        return None;
    }
    // Source position (samples) at timeline sample ts is base + (ts - origin + offset) * rate.
    let base = s.source_in.0 as f64 * rate as f64 / razor_core::FLICKS_PER_SECOND as f64;
    Some((origin as f64 - offset - base / sp.rate - 1e-9).ceil() as i64)
}

struct Env<'a> {
    provider: &'a dyn AudioProvider,
    rate: u32,
    channels: usize,
}

/// Receives each track's post-fader RMS for every block: track id, RMS, the block's first
/// timeline sample. Runs on the render path, so it must not allocate, lock or block.
pub type LevelFn = fn(u64, f32, i64);

static LEVEL_PUBLISHER: std::sync::OnceLock<LevelFn> = std::sync::OnceLock::new();

/// Publish track levels to another crate (razor-audio-extra's sidechain ducking). The first
/// call wins.
pub fn set_level_publisher(f: LevelFn) {
    let _ = LEVEL_PUBLISHER.set(f);
}

#[inline]
fn publish_level(track: TrackId, rms: f32, t: i64) {
    if let Some(f) = LEVEL_PUBLISHER.get() {
        f(track.0 as u64, rms, t);
    }
}

/// Sum every audible track's output for timeline samples `t .. t + n` into `work.mbus`.
fn tracks_sum(env: &Env, tracks: &mut [TrackNode], any_solo: bool, work: &mut Work, t: i64, n: usize) {
    work.mbus.set_len(env.channels, n);
    work.mbus.clear();
    let glide = (1.0 / (GATE_GLIDE_S * env.rate as f64)) as f32;
    for tr in tracks.iter_mut() {
        let audible = !tr.muted && (!any_solo || tr.solo);
        let target = if audible { 1.0 } else { 0.0 };
        // After a seek there is nothing to glide from.
        let g0 = if tr.gate_next == Some(t) { tr.gate } else { target };
        tr.gate_next = Some(t + n as i64);
        if g0 == 0.0 && target == 0.0 {
            tr.gate = 0.0;
            tr.level = BlockLevel::default();
            publish_level(tr.id, 0.0, t);
            continue;
        }
        render_track(env, tr, work, t, n);
        let l = &tr.level;
        let rms = if l.frames > 0 { ((l.sum_sq[0] + l.sum_sq[1]) / (2 * l.frames) as f32).sqrt() } else { 0.0 };
        publish_level(tr.id, if audible { rms } else { 0.0 }, t);
        let Work { tbus, mbus, .. } = work;
        let mut g = g0;
        if g0 == target {
            mbus.add_from(tbus, 1.0);
        } else {
            for i in 0..n {
                g = if target > g { (g + glide).min(target) } else { (g - glide).max(target) };
                for c in 0..tbus.channels {
                    mbus.ch_mut(c)[i] += tbus.ch(c)[i] * g;
                }
            }
        }
        tr.gate = g;
    }
}

fn render_track(env: &Env, tr: &mut TrackNode, work: &mut Work, t: i64, n: usize) {
    let lat = tr.fx.latency as i64;
    if tr.expected != Some(t) {
        work.needs_maintain = true;
        tr.fx.reset();
        tr.fader.reset();
        tr.panner.reset();
        let mut p = 0;
        while p < lat {
            let k = ((lat - p) as usize).min(MAX_BLOCK);
            segments_sum(env, tr, work, t + p, k);
            tr.fx.process(&Ctx { rate: env.rate as f64, t: Time::from_samples(t + p, env.rate) }, &mut work.tbus);
            p += k as i64;
        }
    }
    segments_sum(env, tr, work, t + lat, n);
    let bus = &mut work.tbus;
    tr.fx.process(&Ctx { rate: env.rate as f64, t: Time::from_samples(t + lat, env.rate) }, bus);
    tr.fader.apply_const(db_to_gain(tr.volume_db as f64) as f32, bus);
    tr.panner.apply(tr.pan as f64, bus);
    tr.level = BlockLevel::measure(bus);
    tr.expected = Some(t + n as i64);
}

/// Sum the track's segments for timeline samples `t .. t + n` into `work.tbus`.
fn segments_sum(env: &Env, tr: &mut TrackNode, work: &mut Work, t: i64, n: usize) {
    work.tbus.set_len(env.channels, n);
    work.tbus.clear();
    let end = t + n as i64;
    let hi = tr.segs.partition_point(|s| s.play_start < end);
    let mut i = hi;
    while i > 0 {
        i -= 1;
        if tr.max_end[i] <= t {
            break;
        }
        let s = &mut tr.segs[i];
        if s.play_end <= t {
            continue;
        }
        render_segment(env, s, work, t, n);
        let Work { sbuf, tbus, .. } = work;
        tbus.add_from(sbuf, 1.0);
    }
}

fn render_segment(env: &Env, s: &mut SegNode, work: &mut Work, t: i64, n: usize) {
    let lat = s.fx.latency as i64;
    let map = SourceMap { speed: &s.seg.speed, source_in: s.seg.source_in, duration: s.seg.duration, rate: env.rate, offset: s.offset };
    let reader = SourceReader { provider: env.provider, source: &s.seg.source, rate: env.rate, channels: env.channels, segment: Some(&s.seg) };
    let start = s.seg.start;
    let item_t = |ts: i64| Time::from_samples(ts, env.rate) - start;
    if s.expected != Some(t) {
        work.needs_maintain = true;
        s.fx.reset();
        s.reader.reset();
        let mut p = 0;
        while p < lat {
            let k = ((lat - p) as usize).min(MAX_BLOCK);
            work.sbuf.set_len(env.channels, k);
            s.reader.read(&reader, &map, t + p - s.origin, &mut work.sbuf, &mut work.scratch);
            s.fx.process(&Ctx { rate: env.rate as f64, t: item_t(t + p) }, &mut work.sbuf);
            p += k as i64;
        }
    }
    work.sbuf.set_len(env.channels, n);
    s.reader.read(&reader, &map, t + lat - s.origin, &mut work.sbuf, &mut work.scratch);
    s.fx.process(&Ctx { rate: env.rate as f64, t: item_t(t + lat) }, &mut work.sbuf);
    // Clip to the play range and apply transition fades (output time = t + i).
    let (ps, pe) = (s.play_start, s.play_end);
    let full = t >= ps && t + n as i64 <= pe;
    let fades_here = |f: &Option<Fade>| f.map(|f| f.start < t + n as i64 && f.end > t).unwrap_or(false);
    if !full || fades_here(&s.fade_in) || fades_here(&s.fade_out) {
        let (fi, fo) = (s.fade_in, s.fade_out);
        for i in 0..n {
            let ts = t + i as i64;
            let mut g = if ts >= ps && ts < pe { 1.0f64 } else { 0.0 };
            if g > 0.0 {
                if let Some(f) = fi {
                    if ts < f.end {
                        g *= f.shape.fade_in(f.progress(ts));
                    }
                }
                if let Some(f) = fo {
                    if ts >= f.start {
                        g *= f.shape.fade_out(f.progress(ts));
                    }
                }
            }
            if g != 1.0 {
                let g = g as f32;
                for c in 0..work.sbuf.channels {
                    work.sbuf.ch_mut(c)[i] *= g;
                }
            }
        }
    }
    s.expected = Some(t + n as i64);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::stretch::tests::{VecProvider, peak_freq, sine};
    use razor_core::*;

    pub fn graph_with(segments: Vec<AudioSegment>, fades: Vec<AudioFade>) -> AudioGraph {
        let mut tracks: Vec<TrackId> = segments.iter().map(|s| s.track).collect();
        tracks.dedup();
        AudioGraph {
            sample_rate: 48000,
            channels: 2,
            segments,
            tracks: tracks
                .into_iter()
                .map(|t| AudioTrackMix { track: t, volume_db: 0.0, pan: 0.0, muted: false, solo: false, effects: Vec::new() })
                .collect(),
            fades,
            master_effects: Vec::new(),
            master_volume_db: 0.0,
        }
    }

    pub fn seg(item: u64, track: u64, start: f64, dur: f64, source_in: f64) -> AudioSegment {
        AudioSegment {
            track: TrackId(track),
            item: ItemId(item),
            start: Time::from_secs(start),
            duration: Time::from_secs(dur),
            source: AudioSource::Media { media: MediaId(1), stream: 0 },
            source_in: Time::from_secs(source_in),
            speed: Speed::default(),
            effects: Vec::new(),
        }
    }

    fn render_all(m: &mut Mixer, p: &dyn AudioProvider, from: i64, frames: usize, block: usize) -> Vec<f32> {
        let ch = m.channels();
        let mut out = vec![0.0; frames * ch];
        let mut done = 0;
        while done < frames {
            let k = (frames - done).min(block);
            m.render(p, from + done as i64, k, &mut out[done * ch..(done + k) * ch]);
            done += k;
        }
        out
    }

    #[test]
    fn plain_clip_passes_through_bit_exact() {
        let data: Vec<f32> = (0..96000).map(|i| ((i * 7919) % 1000) as f32 / 2000.0 - 0.25).collect();
        let prov = VecProvider { data: data.clone(), channels: 1 };
        let mut m = Mixer::new(48000, 1);
        // Item at 1 s on the timeline, playing source from 0.5 s.
        m.set_graph(&graph_with(vec![seg(10, 1, 1.0, 0.5, 0.5)], vec![]));
        let out = render_all(&mut m, &prov, 0, 96000, 256);
        assert!(out[..48000].iter().all(|s| *s == 0.0));
        for i in 0..24000 {
            assert_eq!(out[48000 + i], data[24000 + i], "sample {i}");
        }
        assert!(out[72000..].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn constant_power_crossfade_keeps_energy() {
        // Two uncorrelated noise clips crossfaded over 0.5 s: energy stays flat.
        let mut seed = 3u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.5
        };
        let data: Vec<f32> = (0..48000 * 4).map(|_| noise()).collect();
        let prov = VecProvider { data, channels: 1 };
        // A: 0..1 s from source 0; B: 1..2 s from source 2.5 s (unrelated noise). Centered fade.
        let a = seg(1, 1, 0.0, 1.0, 0.0);
        let b = seg(2, 1, 1.0, 1.0, 2.5);
        let fade = AudioFade {
            track: TrackId(1),
            kind: "razor.transition.audio_crossfade".into(),
            range: TimeRange::new(Time::from_secs(0.75), Time::from_secs(1.25)),
            from: Some(ItemId(1)),
            to: Some(ItemId(2)),
        };
        let mut m = Mixer::new(48000, 1);
        m.set_graph(&graph_with(vec![a, b], vec![fade]));
        let out = render_all(&mut m, &prov, 0, 96000, 512);
        let energy = |r: std::ops::Range<usize>| out[r.clone()].iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / r.len() as f64;
        let base = energy(0..30000);
        for k in 0..10 {
            let s = 36000 + k * 2400;
            let e = energy(s..s + 2400);
            let db = 10.0 * (e / base).log10();
            assert!(db.abs() < 0.6, "window {k}: {db} dB");
        }
        // Constant gain dips about 3 dB in the middle on uncorrelated material.
        let mut g = graph_with(vec![seg(1, 1, 0.0, 1.0, 0.0), seg(2, 1, 1.0, 1.0, 2.5)], vec![]);
        g.fades.push(AudioFade {
            track: TrackId(1),
            kind: "razor.transition.audio_constant_gain".into(),
            range: TimeRange::new(Time::from_secs(0.75), Time::from_secs(1.25)),
            from: Some(ItemId(1)),
            to: Some(ItemId(2)),
        });
        let mut m = Mixer::new(48000, 1);
        m.set_graph(&g);
        let out2 = render_all(&mut m, &prov, 0, 96000, 512);
        let mid: f64 = out2[46800..49200].iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / 2400.0;
        let db = 10.0 * (mid / base).log10();
        assert!((db + 3.0).abs() < 0.8, "constant gain middle {db} dB");
    }

    #[test]
    fn track_and_master_faders_pan_mute_solo() {
        let prov = VecProvider { data: vec![0.5; 48000], channels: 1 };
        let mut g = graph_with(vec![seg(1, 1, 0.0, 1.0, 0.0), seg(2, 2, 0.0, 1.0, 0.0)], vec![]);
        g.tracks[0].volume_db = -6.0206;
        g.tracks[1].pan = -1.0;
        g.master_volume_db = 0.0;
        let mut m = Mixer::new(48000, 2);
        m.set_graph(&g);
        let out = render_all(&mut m, &prov, 0, 4800, 256);
        let (l, r) = (out[4000], out[4001]);
        // Track 1: 0.25 both sides. Track 2 hard left: 0.5 left only.
        assert!((l - 0.75).abs() < 1e-3 && (r - 0.25).abs() < 1e-3, "{l} {r}");
        g.tracks[1].muted = true;
        m.set_graph(&g);
        let out = render_all(&mut m, &prov, 4800, 4800, 256);
        assert!((out[4000] - 0.25).abs() < 1e-3);
        g.tracks[1].muted = false;
        g.tracks[1].solo = true;
        m.set_graph(&g);
        let out = render_all(&mut m, &prov, 9600, 4800, 256);
        assert!((out[4000] - 0.5).abs() < 1e-3 && out[4001].abs() < 1e-3);
        let lv: Vec<_> = m.track_levels().collect();
        assert_eq!(lv[0].1.peak, [0.0, 0.0]);
        assert!((lv[1].1.peak[0] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn latency_is_compensated_end_to_end() {
        // A click through a clip limiter (lookahead), a track denoiser-free chain and a master
        // limiter must come out at its timeline position.
        let mut data = vec![0.0f32; 48000];
        data[12000] = 0.5;
        let prov = VecProvider { data, channels: 1 };
        let mut s = seg(1, 1, 0.0, 1.0, 0.0);
        let mut lim = registry::get("razor.audio.limiter").unwrap().instantiate(EffectId(100));
        lim.params.get_mut("lookahead").unwrap().value = Value::Float(5.0);
        s.effects.push(lim.clone());
        let mut g = graph_with(vec![s], vec![]);
        lim.id = EffectId(101);
        g.tracks[0].effects.push(lim.clone());
        lim.id = EffectId(102);
        g.master_effects.push(lim);
        let mut m = Mixer::new(48000, 1);
        m.set_graph(&g);
        // Start mid-way (seek) to exercise priming.
        let out = render_all(&mut m, &prov, 6000, 12000, 300);
        let peak = out.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert_eq!(peak + 6000, 12000);
    }

    /// Load check: 16 stereo tracks, each clip with volume keys, EQ and a compressor, a
    /// reverb on 4 of them, master limiter. Prints how much faster than real time it mixes.
    /// `cargo test -p razor-audio --release -- --ignored mix_load_bench --nocapture`
    #[test]
    #[ignore]
    fn mix_load_bench() {
        let prov = VecProvider { data: sine(220.0, 12.0, 48000), channels: 1 };
        let mut segs = Vec::new();
        for t in 0..16u64 {
            let mut s = seg(100 + t, t + 1, 0.0, 10.0, 0.0);
            let mut vol = registry::get("razor.volume").unwrap().instantiate(EffectId(1000 + t));
            let p = vol.params.get_mut("level").unwrap();
            p.set_key(Time::ZERO, Value::Float(-20.0), Interp::Linear);
            p.set_key(Time::from_secs(5.0), Value::Float(-12.0), Interp::EaseInOut);
            s.effects.push(vol);
            let mut eq = registry::get("razor.audio.eq").unwrap().instantiate(EffectId(2000 + t));
            eq.params.get_mut("band3_gain").unwrap().value = Value::Float(3.0);
            eq.params.get_mut("hpf").unwrap().value = Value::Bool(true);
            s.effects.push(eq);
            s.effects.push(registry::get("razor.audio.compressor").unwrap().instantiate(EffectId(3000 + t)));
            if t % 4 == 0 {
                s.effects.push(registry::get("razor.audio.reverb").unwrap().instantiate(EffectId(4000 + t)));
            }
            segs.push(s);
        }
        let mut g = graph_with(segs, vec![]);
        g.master_effects.push(registry::get("razor.audio.limiter").unwrap().instantiate(EffectId(9)));
        let mut m = Mixer::new(48000, 2);
        m.set_graph(&g);
        let t0 = std::time::Instant::now();
        let out = render_all(&mut m, &prov, 0, 480000, 256);
        let dt = t0.elapsed().as_secs_f64();
        println!("16 tracks, 10 s mixed in {:.0} ms: {:.1}x real time ({:.1}% of a core)", dt * 1000.0, 10.0 / dt, dt / 10.0 * 100.0);
        assert!(out.iter().any(|v| *v != 0.0));
    }

    #[test]
    fn state_survives_graph_updates() {
        // Changing a param mid-play must not restart the clip (no click, no re-prime).
        let prov = VecProvider { data: sine(440.0, 2.0, 48000), channels: 1 };
        let mut s = seg(1, 1, 0.0, 2.0, 0.0);
        let mut rev = registry::get("razor.audio.reverb").unwrap().instantiate(EffectId(50));
        rev.params.get_mut("wet").unwrap().value = Value::Float(0.0);
        s.effects.push(rev);
        let mut g = graph_with(vec![s], vec![]);
        let mut m = Mixer::new(48000, 1);
        m.set_graph(&g);
        let mut out = render_all(&mut m, &prov, 0, 24000, 256);
        g.segments[0].effects[0].params.get_mut("dry").unwrap().value = Value::Float(100.0);
        m.set_graph(&g);
        out.extend(render_all(&mut m, &prov, 24000, 24000, 256));
        let max_step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(max_step < 0.06, "discontinuity {max_step}");
        assert!((peak_freq(&out, 48000) - 440.0).abs() < 2.0);
    }

    #[test]
    fn through_edits_on_frame_cuts_are_seamless() {
        // A clip razored into pieces on frame boundaries must play exactly like the uncut
        // clip. At 29.97 fps a frame is 1601.6 samples, so most cuts fall between samples.
        let data: Vec<f32> = (0..48000 * 6).map(|i| i as f32 * 1e-6).collect();
        let prov = VecProvider { data, channels: 1 };
        for fps in [Rate::FPS_29_97, Rate::FPS_23_976, Rate::FPS_59_94] {
            let fd = fps.frame_duration();
            // Pieces of 1, 2, 3 ... frames starting 17 frames in, source following the timeline.
            let mut segs = Vec::new();
            let mut at = fd.scale(17.0);
            for k in 1..12u64 {
                let len = Time(fd.0 * k as i64);
                let mut s = seg(k, 1, 0.0, 0.0, 0.0);
                s.start = at;
                s.duration = len;
                s.source_in = at + Time::from_secs(1.0);
                segs.push(s);
                at = at + len;
            }
            let first = segs[0].start.samples(48000) as usize + 1;
            let last = at.samples(48000) as usize;
            let mut m = Mixer::new(48000, 1);
            m.set_graph(&graph_with(segs, vec![]));
            let out = render_all(&mut m, &prov, 0, last + 10, 256);
            for i in first..last {
                let got = (out[i] as f64 * 1e6).round() as i64;
                assert_eq!(got, i as i64 + 48000, "{fps:?}: timeline sample {i} plays the wrong source sample");
            }
        }
    }

    #[test]
    fn crossfade_into_clip_without_head_handle_does_not_pop() {
        // B starts at the very beginning of its media, so the half of the crossfade before the
        // cut has nothing to play. B must fade in from silence where its audio begins instead
        // of popping in at -3 dB halfway through the fade.
        let data: Vec<f32> = (0..48000 * 4).map(|i| (0.5 * (2.0 * std::f64::consts::PI * 50.0 * i as f64 / 48000.0).cos()) as f32).collect();
        let prov = VecProvider { data, channels: 1 };
        for kind in ["razor.transition.audio_crossfade", "razor.transition.audio_constant_gain", "razor.transition.audio_exponential"] {
            let a = seg(1, 1, 0.0, 1.0, 2.0);
            let b = seg(2, 1, 1.0, 1.0, 0.0);
            let fade = AudioFade {
                track: TrackId(1),
                kind: kind.into(),
                range: TimeRange::new(Time::from_secs(0.75), Time::from_secs(1.25)),
                from: Some(ItemId(1)),
                to: Some(ItemId(2)),
            };
            let mut m = Mixer::new(48000, 1);
            m.set_graph(&graph_with(vec![a, b], vec![fade]));
            let out = render_all(&mut m, &prov, 0, 96000, 256);
            // A 50 Hz tone at 0.5 moves at most 0.0033 per sample; two of them summed, 0.007.
            let (at, step) = out.windows(2).enumerate().map(|(i, w)| (i, (w[1] - w[0]).abs())).fold((0, 0.0f32), |m, x| if x.1 > m.1 { x } else { m });
            assert!(step < 0.01, "{kind}: jump of {step} at sample {at}");
            // B still reaches full level by the end of the fade.
            assert!((out[60000] - prov.data[12000]).abs() < 1e-6);
        }
    }

    #[test]
    fn mute_and_solo_during_playback_glide() {
        // Toggling mute or solo while playing must not click: the track glides out and in.
        let prov = VecProvider { data: vec![0.5; 48000 * 2], channels: 1 };
        let mut g = graph_with(vec![seg(1, 1, 0.0, 2.0, 0.0), seg(2, 2, 0.0, 2.0, 0.0)], vec![]);
        g.tracks[1].volume_db = -6.0206;
        let mut m = Mixer::new(48000, 1);
        m.set_graph(&g);
        let mut out = render_all(&mut m, &prov, 0, 4800, 256);
        let mut t = 4800;
        let mut step = |m: &mut Mixer, g: &AudioGraph, out: &mut Vec<f32>| {
            m.set_graph(g);
            out.extend(render_all(m, &prov, t, 4800, 256));
            t += 4800;
        };
        g.tracks[0].muted = true;
        step(&mut m, &g, &mut out);
        assert!((out[out.len() - 1] - 0.25).abs() < 1e-4, "muted: only track 2 left");
        g.tracks[0].muted = false;
        step(&mut m, &g, &mut out);
        g.tracks[1].solo = true;
        step(&mut m, &g, &mut out);
        assert!((out[out.len() - 1] - 0.25).abs() < 1e-4, "solo: only track 2 left");
        g.tracks[1].solo = false;
        step(&mut m, &g, &mut out);
        assert!((out[out.len() - 1] - 0.75).abs() < 1e-4);
        let max_step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(max_step < 0.01, "mute/solo toggle stepped by {max_step}");
        // A seek straight into a muted state doesn't glide: nothing was sounding before it.
        g.tracks[0].muted = true;
        m.set_graph(&g);
        let o = render_all(&mut m, &prov, 0, 256, 256);
        assert!((o[0] - 0.25).abs() < 1e-4);
    }

    #[test]
    fn seeking_back_sounds_like_starting_there() {
        // Every clip, track and master effect forgets what it heard before a seek: playing
        // from X after playing elsewhere is identical to a fresh render from X, even when the
        // engine seeks several times between graph updates.
        let prov = VecProvider { data: sine(330.0, 6.0, 48000), channels: 1 };
        let mut s = seg(1, 1, 0.0, 6.0, 0.0);
        let mut t_fx = Vec::new();
        let mut m_fx = Vec::new();
        for (k, id) in crate::effects::IMPLEMENTED.iter().enumerate() {
            s.effects.push(registry::get(id).unwrap().instantiate(EffectId(100 + k as u64)));
            t_fx.push(registry::get(id).unwrap().instantiate(EffectId(200 + k as u64)));
            m_fx.push(registry::get(id).unwrap().instantiate(EffectId(300 + k as u64)));
        }
        let mut g = graph_with(vec![s], vec![]);
        g.tracks[0].effects = t_fx;
        g.master_effects = m_fx;
        let x = 3 * 48000 + 77;
        let mut fresh = Mixer::new(48000, 2);
        fresh.set_graph(&g);
        let want = render_all(&mut fresh, &prov, x, 9600, 256);
        let mut m = Mixer::new(48000, 2);
        m.set_graph(&g);
        for from in [0, 48000, 150000] {
            render_all(&mut m, &prov, from, 24000, 256);
            m.maintain();
            let got = render_all(&mut m, &prov, x, 9600, 256);
            assert!(got.iter().zip(&want).all(|(a, b)| a == b), "seek from {from}: state leaked across the seek");
        }
    }

    /// CPU per track in three shapes: a plain clip, a clip with volume keyframes on a panned
    /// track with its fader down, and a voice chain (volume keys, EQ with high-pass,
    /// compressor). 16 stereo tracks, 10 s, 256-frame blocks; prints microseconds of mixing
    /// per track per second of audio (best of 3).
    /// `cargo test -p razor-audio --release -- --ignored per_track_cost --nocapture`
    #[test]
    #[ignore]
    fn per_track_cost() {
        let prov = VecProvider { data: sine(220.0, 12.0, 48000), channels: 1 };
        for shape in ["plain", "volume keys + fader + pan", "voice chain"] {
            let mut segs = Vec::new();
            for t in 0..16u64 {
                let mut s = seg(100 + t, t + 1, 0.0, 10.0, 0.0);
                if shape != "plain" {
                    let mut vol = registry::get("razor.volume").unwrap().instantiate(EffectId(1000 + t));
                    let p = vol.params.get_mut("level").unwrap();
                    p.set_key(Time::ZERO, Value::Float(-20.0), Interp::Linear);
                    p.set_key(Time::from_secs(5.0), Value::Float(-6.0), Interp::EaseInOut);
                    p.set_key(Time::from_secs(9.0), Value::Float(-12.0), Interp::Linear);
                    s.effects.push(vol);
                }
                if shape == "voice chain" {
                    let mut eq = registry::get("razor.audio.eq").unwrap().instantiate(EffectId(2000 + t));
                    eq.params.get_mut("band3_gain").unwrap().value = Value::Float(3.0);
                    eq.params.get_mut("hpf").unwrap().value = Value::Bool(true);
                    s.effects.push(eq);
                    let mut c = registry::get("razor.audio.compressor").unwrap().instantiate(EffectId(3000 + t));
                    c.params.get_mut("threshold").unwrap().value = Value::Float(-30.0);
                    s.effects.push(c);
                }
                segs.push(s);
            }
            let mut g = graph_with(segs, vec![]);
            if shape != "plain" {
                for tr in g.tracks.iter_mut() {
                    tr.volume_db = -3.0;
                    tr.pan = -0.4;
                }
            }
            let mut best = f64::MAX;
            for _ in 0..3 {
                let mut m = Mixer::new(48000, 2);
                m.set_graph(&g);
                let t0 = std::time::Instant::now();
                let out = render_all(&mut m, &prov, 0, 480000, 256);
                best = best.min(t0.elapsed().as_secs_f64());
                assert!(out.iter().any(|v| *v != 0.0));
            }
            println!("{shape:28} {:6.1} us per track per second ({:.3}% of a core per track)", best / 16.0 / 10.0 * 1e6, best / 16.0 / 10.0 * 100.0);
        }
    }
}
