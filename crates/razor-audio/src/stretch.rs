//! Reading a segment's source audio through its `Speed`: straight copies at normal speed,
//! band-limited varispeed (pitch follows speed, reverse, speed ramps), and WSOLA time
//! stretching when `maintain_pitch` is on.

use crate::AudioProvider;
use crate::dsp::Planar;
use razor_core::{AudioSegment, AudioSource, FLICKS_PER_SECOND, Speed, Time};
use std::sync::OnceLock;

/// Above this speed audio is muted (it's noise anyway and would cost a fortune to read).
pub const MAX_AUDIBLE_SPEED: f64 = 16.0;

/// Reads interleaved frames of one source at the mixer rate, zero-filling before the start
/// and wherever the provider comes up short.
pub struct SourceReader<'a> {
    pub provider: &'a dyn AudioProvider,
    pub source: &'a AudioSource,
    pub rate: u32,
    pub channels: usize,
    /// The timeline segment being read, when there is one (the provider gets it through
    /// `AudioProvider::read_segment`).
    pub segment: Option<&'a AudioSegment>,
}

impl SourceReader<'_> {
    /// Frames `pos .. pos + frames` (source sample index at the mixer rate) into `out`.
    pub fn read(&self, pos: i64, frames: usize, out: &mut [f32]) {
        let ch = self.channels;
        let out = &mut out[..frames * ch];
        let skip = if pos < 0 { ((-pos) as usize).min(frames) } else { 0 };
        out[..skip * ch].fill(0.0);
        if skip == frames {
            return;
        }
        let start = pos + skip as i64;
        let want = frames - skip;
        let at = Time::from_samples(start, self.rate);
        let got = match self.segment {
            Some(seg) => self.provider.read_segment(seg, at, want, self.rate, ch as u16, &mut out[skip * ch..]),
            None => self.provider.read(self.source, at, want, self.rate, ch as u16, &mut out[skip * ch..]),
        }
        .min(want);
        out[(skip + got) * ch..].fill(0.0);
        crate::dsp::sanitize(&mut out[skip * ch..(skip + got) * ch]);
    }
}

/// Working memory shared by every segment reader in a mixer (only one reads at a time).
pub struct Scratch {
    pub inter: Vec<f32>,
    pub mono: Vec<f32>,
    pub template: Vec<f32>,
    pub positions: Vec<f64>,
}

impl Scratch {
    pub fn new(max_block: usize, rate: u32) -> Scratch {
        let hs = wsola_hop(rate);
        let vari = (max_block as f64 * MAX_AUDIBLE_SPEED) as usize + 2 * (8.0 * MAX_AUDIBLE_SPEED) as usize + 8;
        let frames = vari.max(3 * hs + 8);
        Scratch {
            inter: vec![0.0; frames * crate::dsp::MAX_CHANNELS],
            mono: vec![0.0; 3 * hs + 8],
            template: vec![0.0; hs + 8],
            positions: vec![0.0; max_block + 1],
        }
    }
}

/// Converts between flicks and fractional samples at the mixer rate.
#[inline]
fn time_to_samples_f(t: Time, rate: u32) -> f64 {
    t.0 as f64 * rate as f64 / FLICKS_PER_SECOND as f64
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum Mode {
    Direct,
    Silent,
    Varispeed,
    Stretch,
}

fn mode_for(speed: &Speed) -> Mode {
    if speed.is_normal() {
        return Mode::Direct;
    }
    if speed.remap.is_empty() {
        if speed.rate == 0.0 || speed.rate.abs() > MAX_AUDIBLE_SPEED {
            return Mode::Silent;
        }
        if speed.maintain_pitch && (speed.rate.abs() - 1.0).abs() >= 1e-3 {
            return Mode::Stretch;
        }
        return Mode::Varispeed;
    }
    if speed.maintain_pitch { Mode::Stretch } else { Mode::Varispeed }
}

/// Where in the source (fractional samples) item-local sample `l` plays.
pub struct SourceMap<'a> {
    pub speed: &'a Speed,
    pub source_in: Time,
    pub duration: Time,
    pub rate: u32,
    /// Item-local time of sample `l = 0`, in samples (0 up to 1). Items start on frame
    /// boundaries, which at 29.97 fps fall between samples: the item's first sample is the
    /// first one at or after its start, `offset` samples into the item.
    pub offset: f64,
}

impl SourceMap<'_> {
    pub fn at(&self, l: i64) -> f64 {
        let x = l as f64 + self.offset;
        if self.speed.remap.is_empty() {
            // Exact linear form: avoids rounding to flicks per sample.
            let base = time_to_samples_f(self.source_in, self.rate);
            let r = self.speed.rate;
            if self.speed.reverse {
                let span = time_to_samples_f(self.duration, self.rate) * r.abs();
                return base + span - x * r.abs();
            }
            return base + x * r;
        }
        let local = Time((x * FLICKS_PER_SECOND as f64 / self.rate as f64).round() as i64);
        time_to_samples_f(self.speed.map(self.source_in, local, self.duration), self.rate)
    }
}

/// Per-segment reader state. Cheap unless the segment is time-stretched.
pub struct SegmentReader {
    mode: Mode,
    wsola: Option<Box<Wsola>>,
}

impl SegmentReader {
    pub fn new(speed: &Speed, rate: u32, channels: usize, max_block: usize) -> SegmentReader {
        let mode = mode_for(speed);
        let wsola = (mode == Mode::Stretch).then(|| Box::new(Wsola::new(rate, channels, max_block)));
        SegmentReader { mode, wsola }
    }
    pub fn reset(&mut self) {
        if let Some(w) = self.wsola.as_mut() {
            w.expected = None;
        }
    }
    /// Fill `out` (already sized to `n` frames, mixer channels) with the segment's audio for
    /// item-local samples `l0 .. l0 + n`.
    pub fn read(&mut self, src: &SourceReader, map: &SourceMap, l0: i64, out: &mut Planar, scratch: &mut Scratch) {
        let n = out.frames;
        match self.mode {
            Mode::Silent => out.clear(),
            Mode::Direct => {
                let pos = map.at(l0).round() as i64;
                src.read(pos, n, &mut scratch.inter);
                out.load_interleaved(&scratch.inter[..n * src.channels], src.channels);
            }
            Mode::Varispeed => varispeed(src, map, l0, out, scratch),
            Mode::Stretch => self.wsola.as_mut().unwrap().read(src, map, l0, out, scratch),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Varispeed: stateless band-limited interpolation.

const SINC_ZEROS: usize = 8;
const SINC_RES: usize = 256;

fn sinc_table() -> &'static [f32] {
    static T: OnceLock<Vec<f32>> = OnceLock::new();
    T.get_or_init(|| {
        let n = SINC_ZEROS * SINC_RES + 2;
        (0..n)
            .map(|i| {
                let x = i as f64 / SINC_RES as f64;
                if x >= SINC_ZEROS as f64 {
                    return 0.0;
                }
                let s = if x == 0.0 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
                // Blackman window over [-8, 8].
                let u = 0.5 + 0.5 * x / SINC_ZEROS as f64;
                let w = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * u).cos() + 0.08 * (4.0 * std::f64::consts::PI * u).cos();
                (s * w) as f32
            })
            .collect()
    })
}

#[inline]
fn sinc_at(table: &[f32], x: f32) -> f32 {
    let f = x * SINC_RES as f32;
    let i = f as usize;
    if i + 1 >= table.len() {
        return 0.0;
    }
    let fr = f - i as f32;
    table[i] + (table[i + 1] - table[i]) * fr
}

fn varispeed(src: &SourceReader, map: &SourceMap, l0: i64, out: &mut Planar, scratch: &mut Scratch) {
    let n = out.frames;
    let ch = src.channels;
    let pos = &mut scratch.positions[..n];
    if map.speed.remap.is_empty() {
        for (i, p) in pos.iter_mut().enumerate() {
            *p = map.at(l0 + i as i64);
        }
    } else {
        // Speed ramps: exact every 16 samples, linear between.
        let mut i = 0;
        while i < n {
            let j = (i + 16).min(n);
            let (a, b) = (map.at(l0 + i as i64), map.at(l0 + j as i64));
            for k in i..j {
                pos[k] = a + (b - a) * ((k - i) as f64 / (j - i) as f64);
            }
            i = j;
        }
    }
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for p in pos.iter() {
        lo = lo.min(*p);
        hi = hi.max(*p);
    }
    let speed = if n > 1 { ((pos[n - 1] - pos[0]) / (n - 1) as f64).abs() } else { 1.0 };
    if speed > MAX_AUDIBLE_SPEED || hi - lo > n as f64 * MAX_AUDIBLE_SPEED + 1.0 {
        out.clear();
        return;
    }
    let fc = (1.0 / speed.max(1.0)).min(1.0) as f32;
    let hw = (SINC_ZEROS as f32 / fc).ceil() as i64;
    let start = lo.floor() as i64 - hw;
    let count = (hi.ceil() as i64 + hw + 2 - start) as usize;
    src.read(start, count, &mut scratch.inter);
    let data = &scratch.inter[..count * ch];
    let table = sinc_table();
    let mut acc = [0.0f32; crate::dsp::MAX_CHANNELS];
    for i in 0..n {
        let x = pos[i] - start as f64;
        let j0 = x.floor() as i64;
        let frac = (x - j0 as f64) as f32;
        if frac == 0.0 && fc == 1.0 {
            let j = j0 as usize;
            for c in 0..out.channels {
                out.ch_mut(c)[i] = data[j * ch + (c % ch)];
            }
            continue;
        }
        acc[..ch].fill(0.0);
        let mut wsum = 0.0f32;
        for k in (j0 - hw + 1)..=(j0 + hw) {
            if k < 0 || k as usize >= count {
                continue;
            }
            let d = ((x - k as f64) as f32).abs() * fc;
            let w = sinc_at(table, d);
            if w == 0.0 {
                continue;
            }
            wsum += w;
            let base = k as usize * ch;
            for c in 0..ch {
                acc[c] += data[base + c] * w;
            }
        }
        let norm = if wsum.abs() > 1e-6 { 1.0 / wsum } else { 0.0 };
        for c in 0..out.channels {
            out.ch_mut(c)[i] = acc[c % ch] * norm;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// WSOLA time stretch.

/// Frame for onset detection: 2.7 ms at 48 kHz. Compared with the loudest of the four
/// frames before it (10.7 ms, longer than a voice's pitch period, so the pulses of a
/// sustained vowel don't count as onsets).
const ONSET_FRAME: usize = 128;
/// Most a transient lock may run from the nominal position, in hops (three hops, 32 ms, and
/// only for the grains around an onset).
const MAX_TRANSIENT_LEAD_HOPS: i64 = 3;
/// How far past an onset a splice still counts as replaying it (its first few ms are the
/// loud part).
const TRANSIENT_GUARD: i64 = 256;

/// Synthesis hop: about 10.7 ms (512 samples at 48 kHz). Grains are twice that.
pub fn wsola_hop(rate: u32) -> usize {
    ((512.0 * rate as f64 / 48000.0).round() as usize).max(64)
}

struct Wsola {
    hs: usize,
    w: usize,
    delta: usize,
    channels: usize,
    hann: Vec<f32>,
    /// Overlap-add accumulator, planar, `w` frames per channel.
    ola: Vec<f32>,
    /// Finished output, planar ring, `cap` frames per channel.
    fifo: Vec<f32>,
    cap: usize,
    head: usize,
    len: usize,
    /// Grain bookkeeping since the last reset.
    anchor: i64,
    k: i64,
    prev: Option<(i64, i64)>,
    expected: Option<i64>,
}

impl Wsola {
    fn new(rate: u32, channels: usize, max_block: usize) -> Wsola {
        let hs = wsola_hop(rate);
        let w = 2 * hs;
        let cap = max_block + 2 * w + 8;
        Wsola {
            hs,
            w,
            delta: hs / 2,
            channels,
            hann: (0..w).map(|j| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * j as f64 / w as f64).cos()) as f32).collect(),
            ola: vec![0.0; w * channels],
            fifo: vec![0.0; cap * channels],
            cap,
            head: 0,
            len: 0,
            anchor: 0,
            k: 0,
            prev: None,
            expected: None,
        }
    }

    fn reset(&mut self, anchor: i64) {
        self.ola.fill(0.0);
        self.head = 0;
        self.len = 0;
        self.anchor = anchor;
        self.k = 0;
        self.prev = None;
    }

    fn read(&mut self, src: &SourceReader, map: &SourceMap, l0: i64, out: &mut Planar, scratch: &mut Scratch) {
        let n = out.frames;
        if self.expected != Some(l0) {
            self.reset(l0);
        }
        while self.len < n {
            self.grain(src, map, scratch);
        }
        for c in 0..out.channels {
            let sc = c % self.channels;
            let ring = &self.fifo[sc * self.cap..(sc + 1) * self.cap];
            let dst = out.ch_mut(c);
            for (i, d) in dst.iter_mut().enumerate() {
                *d = ring[(self.head + i) % self.cap];
            }
        }
        self.head = (self.head + n) % self.cap;
        self.len -= n;
        self.expected = Some(l0 + n as i64);
    }

    /// Add one grain and move `hs` finished frames into the fifo.
    fn grain(&mut self, src: &SourceReader, map: &SourceMap, scratch: &mut Scratch) {
        let (hs, w, delta, ch) = (self.hs, self.w, self.delta, self.channels);
        let center = self.anchor + self.k * hs as i64;
        let c_src = map.at(center);
        let slope = map.at(center + hs as i64) - map.at(center - hs as i64);
        if slope.abs() > 1e-6 && slope.abs() <= 2.0 * hs as f64 * MAX_AUDIBLE_SPEED {
            let dir: i64 = if slope > 0.0 { 1 } else { -1 };
            let nominal = c_src.round() as i64 - dir * hs as i64;
            // Best start: line the new grain up with the natural continuation of the last one.
            let s = match self.prev {
                Some((ps, pdir)) if pdir == dir => {
                    let natural = ps + dir * hs as i64;
                    let best = self.search(src, nominal, natural, dir, scratch);
                    // Transients: a splice anywhere but the natural continuation would drop an
                    // onset sitting in the last grain's fading half (speeding up) or play one
                    // the last grain already played a second time (slowing down). Hold the
                    // natural continuation until the onset is behind us; the stretch catches
                    // up in the steady sound after it.
                    let ahead = (natural - nominal).abs() <= MAX_TRANSIENT_LEAD_HOPS * hs as i64;
                    if dir > 0 && best != natural && ahead && self.onset_between(src, best.min(natural) - TRANSIENT_GUARD, best.max(natural) + hs as i64, scratch) {
                        natural
                    } else {
                        best
                    }
                }
                _ => nominal,
            };
            // Read the chosen grain (forward region, reversed when playing backwards).
            let first = if dir > 0 { s } else { s - w as i64 + 1 };
            src.read(first, w, &mut scratch.inter);
            for c in 0..ch {
                let ola = &mut self.ola[c * w..(c + 1) * w];
                for j in 0..w {
                    let idx = if dir > 0 { j } else { w - 1 - j };
                    ola[j] += scratch.inter[idx * ch + c] * self.hann[j];
                }
            }
            self.prev = Some((s, dir));
        } else {
            // Frozen or out of range: silence, and the next grain starts fresh.
            self.prev = None;
        }
        // Grain k covers output [center - hs, center + hs): the first half is now final.
        let out_start = center - hs as i64;
        let keep = out_start >= self.anchor;
        for c in 0..ch {
            let ola = &mut self.ola[c * w..(c + 1) * w];
            if keep {
                let ring = &mut self.fifo[c * self.cap..(c + 1) * self.cap];
                for j in 0..hs {
                    ring[(self.head + self.len + j) % self.cap] = ola[j];
                }
            }
            ola.copy_within(hs..w, 0);
            ola[hs..].fill(0.0);
        }
        if keep {
            self.len += hs;
        }
        self.k += 1;
        let _ = delta;
    }

    /// Whether the source has an onset (a jump in short-term energy, like a plosive or a
    /// drum hit) starting in `lo .. hi`.
    fn onset_between(&self, src: &SourceReader, lo: i64, hi: i64, scratch: &mut Scratch) -> bool {
        const F: i64 = ONSET_FRAME as i64;
        const HISTORY: i64 = 4;
        let ch = self.channels;
        let cap = (scratch.inter.len() / ch) as i64;
        // Frames on a fixed grid so every grain sees the same onsets.
        let mut first = lo.div_euclid(F) - HISTORY;
        let last = (hi + F - 1).div_euclid(F);
        if (last - first) * F > cap {
            first = last - cap / F;
        }
        let frames = (last - first) as usize;
        src.read(first * F, frames * ONSET_FRAME, &mut scratch.inter);
        let mut hist = [0.0f32; HISTORY as usize];
        for m in 0..frames {
            let mut e = 0.0f32;
            for v in &scratch.inter[m * ONSET_FRAME * ch..(m + 1) * ONSET_FRAME * ch] {
                e += v * v;
            }
            let e = e / (ONSET_FRAME * ch) as f32;
            let start = (first + m as i64) * F;
            if m >= HISTORY as usize && start >= lo && start < hi {
                let before = hist.iter().fold(0.0f32, |a, b| a.max(*b));
                // 10 dB over anything in the last 10 ms, and louder than -50 dBFS.
                if e > 10.0 * before && e > 1e-5 {
                    return true;
                }
            }
            hist[m % HISTORY as usize] = e;
        }
        false
    }

    /// Start position within `nominal +- delta` whose first half best matches the natural
    /// continuation of the previous grain (normalized cross-correlation, coarse then fine).
    fn search(&self, src: &SourceReader, nominal: i64, natural: i64, dir: i64, scratch: &mut Scratch) -> i64 {
        let (hs, delta, ch) = (self.hs, self.delta as i64, self.channels);
        // Template: hs frames from `natural` in the play direction, mono.
        let t_first = if dir > 0 { natural } else { natural - hs as i64 + 1 };
        src.read(t_first, hs, &mut scratch.inter);
        for j in 0..hs {
            let idx = if dir > 0 { j } else { hs - 1 - j };
            let mut s = 0.0;
            for c in 0..ch {
                s += scratch.inter[idx * ch + c];
            }
            scratch.template[j] = s;
        }
        // Region holding the first half of every candidate, in play order:
        // region[m] is the sample at (nominal - delta*dir) + m*dir.
        let span = (2 * delta) as usize + hs;
        let r_first = if dir > 0 { nominal - delta } else { nominal + delta - span as i64 + 1 };
        src.read(r_first, span, &mut scratch.inter);
        for m in 0..span {
            let idx = if dir > 0 { m } else { span - 1 - m };
            let mut s = 0.0;
            for c in 0..ch {
                s += scratch.inter[idx * ch + c];
            }
            scratch.mono[m] = s;
        }
        let tpl = &scratch.template[..hs];
        let reg = &scratch.mono[..span];
        let score = |off: usize, step: usize| -> f32 {
            let (mut xy, mut yy) = (0.0f32, 1e-9f32);
            let mut j = 0;
            while j < hs {
                let y = reg[off + j];
                xy += tpl[j] * y;
                yy += y * y;
                j += step;
            }
            xy / yy.sqrt()
        };
        let mut best = delta as usize;
        let mut best_s = f32::MIN;
        let mut off = 0;
        while off <= 2 * delta as usize {
            let s = score(off, 2);
            if s > best_s {
                best_s = s;
                best = off;
            }
            off += 2;
        }
        let (lo, hi) = (best.saturating_sub(2), (best + 2).min(2 * delta as usize));
        best_s = f32::MIN;
        let mut fine = best;
        for off in lo..=hi {
            let s = score(off, 1);
            if s > best_s {
                best_s = s;
                fine = off;
            }
        }
        // Offset in play direction from the earliest candidate.
        nominal - delta * dir + fine as i64 * dir
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use razor_core::MediaId;

    /// A provider that plays a fixed mono or stereo buffer at its own rate.
    pub struct VecProvider {
        pub data: Vec<f32>,
        pub channels: usize,
    }

    impl AudioProvider for VecProvider {
        fn read(&self, _s: &AudioSource, t: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
            let ch = channels as usize;
            let start = t.samples(rate);
            let total = (self.data.len() / self.channels) as i64;
            let mut got = 0;
            for i in 0..frames {
                let p = start + i as i64;
                if p < 0 || p >= total {
                    break;
                }
                for c in 0..ch {
                    out[i * ch + c] = self.data[p as usize * self.channels + (c % self.channels)];
                }
                got += 1;
            }
            got
        }
    }

    pub fn sine(freq: f64, secs: f64, rate: u32) -> Vec<f32> {
        (0..(secs * rate as f64) as usize).map(|i| (0.5 * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin()) as f32).collect()
    }

    /// Frequency of the strongest FFT bin (with parabolic interpolation).
    pub fn peak_freq(x: &[f32], rate: u32) -> f64 {
        let n = x.len().next_power_of_two() / 2;
        let x = &x[..n];
        let mut planner = rustfft::FftPlanner::<f64>::new();
        let fft = planner.plan_fft_forward(n);
        let mut buf: Vec<rustfft::num_complex::Complex<f64>> = x
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
                rustfft::num_complex::Complex::new(*v as f64 * w, 0.0)
            })
            .collect();
        fft.process(&mut buf);
        let mags: Vec<f64> = buf[..n / 2].iter().map(|c| c.norm()).collect();
        let k = (1..n / 2 - 1).max_by(|a, b| mags[*a].total_cmp(&mags[*b])).unwrap();
        let (a, b, c) = (mags[k - 1].ln(), mags[k].ln(), mags[k + 1].ln());
        let p = 0.5 * (a - c) / (a - 2.0 * b + c);
        (k as f64 + p) * rate as f64 / n as f64
    }

    fn render(speed: Speed, src_secs: f64, freq: f64) -> Vec<f32> {
        let rate = 48000;
        let prov = VecProvider { data: sine(freq, src_secs, rate), channels: 1 };
        let source = AudioSource::Media { media: MediaId(1), stream: 0 };
        let reader = SourceReader { provider: &prov, source: &source, rate, channels: 1, segment: None };
        let span = Time::from_secs(src_secs);
        let duration = if speed.rate == 0.0 { span } else { span.scale(1.0 / speed.rate.abs()) };
        let map = SourceMap { speed: &speed, source_in: Time::ZERO, duration, rate, offset: 0.0 };
        let mut seg = SegmentReader::new(&speed, rate, 1, 1024);
        let mut scratch = Scratch::new(1024, rate);
        let total = duration.samples(rate) as usize;
        let mut out = Vec::new();
        let mut buf = Planar::new(1, 1024);
        let mut l = 0;
        while l < total {
            let n = (total - l).min(777);
            buf.set_len(1, n);
            seg.read(&reader, &map, l as i64, &mut buf, &mut scratch);
            out.extend_from_slice(buf.ch(0));
            l += n;
        }
        out
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn stretch_keeps_pitch_and_length() {
        for rate in [0.5, 0.8, 1.5, 2.0] {
            let speed = Speed { rate, maintain_pitch: true, ..Speed::default() };
            let out = render(speed, 2.0, 440.0);
            let want_len = (2.0 / rate * 48000.0) as usize;
            assert!((out.len() as i64 - want_len as i64).abs() <= 1, "rate {rate}: len {} want {want_len}", out.len());
            let body = &out[4800..out.len() - 4800];
            let f = peak_freq(body, 48000);
            assert!((f - 440.0).abs() < 3.0, "rate {rate}: pitch {f}");
            // Level holds steady (no dropouts from bad grain alignment).
            let r = rms(body);
            assert!((r - 0.3536).abs() < 0.05, "rate {rate}: rms {r}");
            for chunk in body.chunks(2400) {
                assert!(rms(chunk) > 0.25, "rate {rate}: dropout {}", rms(chunk));
            }
        }
    }

    #[test]
    fn varispeed_shifts_pitch() {
        let speed = Speed { rate: 2.0, maintain_pitch: false, ..Speed::default() };
        let out = render(speed, 2.0, 440.0);
        assert!((out.len() as i64 - 48000).abs() <= 1);
        let f = peak_freq(&out[2000..46000], 48000);
        assert!((f - 880.0).abs() < 3.0, "pitch {f}");
        let speed = Speed { rate: 0.5, maintain_pitch: false, ..Speed::default() };
        let out = render(speed, 1.0, 440.0);
        let f = peak_freq(&out[2000..90000], 48000);
        assert!((f - 220.0).abs() < 2.0, "pitch {f}");
    }

    #[test]
    fn reverse_plays_backwards_exactly() {
        let rate = 48000;
        let data: Vec<f32> = (0..48000).map(|i| i as f32 / 48000.0).collect();
        let prov = VecProvider { data, channels: 1 };
        let source = AudioSource::Media { media: MediaId(1), stream: 0 };
        let reader = SourceReader { provider: &prov, source: &source, rate, channels: 1, segment: None };
        let speed = Speed { reverse: true, ..Speed::default() };
        let map = SourceMap { speed: &speed, source_in: Time::ZERO, duration: Time::from_secs(1.0), rate, offset: 0.0 };
        let mut seg = SegmentReader::new(&speed, rate, 1, 1024);
        let mut scratch = Scratch::new(1024, rate);
        let mut buf = Planar::new(1, 1024);
        buf.set_len(1, 1000);
        seg.read(&reader, &map, 0, &mut buf, &mut scratch);
        // Local 0 plays the last sample region: map(0) = 48000, the frame just past the end.
        assert!((buf.ch(0)[1] - 47999.0 / 48000.0).abs() < 1e-6);
        assert!((buf.ch(0)[500] - 47500.0 / 48000.0).abs() < 1e-6);
    }

    #[test]
    fn freeze_is_silent() {
        let speed = Speed { rate: 0.0, ..Speed::default() };
        let out = render(speed, 0.5, 440.0);
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn reverse_stretch_keeps_pitch() {
        let speed = Speed { rate: 0.75, reverse: true, maintain_pitch: true, ..Speed::default() };
        let out = render(speed, 1.5, 330.0);
        let body = &out[4800..out.len() - 4800];
        let f = peak_freq(body, 48000);
        assert!((f - 330.0).abs() < 3.0, "pitch {f}");
        for chunk in body.chunks(2400) {
            assert!(rms(chunk) > 0.25, "dropout {}", rms(chunk));
        }
    }

    /// Source with a decaying 2 kHz burst (a plosive) every 150 ms, optionally over a vowel.
    fn bursts(secs: f64, vowel: bool) -> (Vec<f32>, Vec<usize>) {
        let rate = 48000.0;
        let n = (secs * rate) as usize;
        let mut x: Vec<f32> = (0..n)
            .map(|i| {
                if !vowel {
                    return 0.0;
                }
                let t = i as f64 / rate;
                (1..12).map(|h| 0.04 / h as f64 * (2.0 * std::f64::consts::PI * 120.0 * h as f64 * t).sin()).sum::<f64>() as f32
            })
            .collect();
        let mut at = Vec::new();
        let mut s0 = 1000;
        while s0 + 400 < n {
            for i in 0..400 {
                x[s0 + i] += 0.7 * (-(i as f32) / 80.0).exp() * ((i as f32) * 0.26).sin();
            }
            at.push(s0);
            s0 += 7200;
        }
        (x, at)
    }

    #[test]
    fn stretch_plays_each_plosive_once_at_full_level() {
        // Before transient handling: at 0.5x 29 bursts came out for 20 (doubled), at 2x 12
        // (dropped or smeared, some at a sixth of their level).
        for vowel in [false, true] {
            for rate in [0.5, 0.75, 1.5, 2.0] {
                let (data, at) = bursts(3.0, vowel);
                let speed = Speed { rate, maintain_pitch: true, ..Speed::default() };
                let prov = VecProvider { data, channels: 1 };
                let source = AudioSource::Media { media: MediaId(1), stream: 0 };
                let reader = SourceReader { provider: &prov, source: &source, rate: 48000, channels: 1, segment: None };
                let duration = Time::from_secs(3.0 / rate);
                let map = SourceMap { speed: &speed, source_in: Time::ZERO, duration, rate: 48000, offset: 0.0 };
                let mut seg = SegmentReader::new(&speed, 48000, 1, 1024);
                let mut scratch = Scratch::new(1024, 48000);
                let mut buf = Planar::new(1, 1024);
                let total = duration.samples(48000) as usize;
                let mut out = Vec::new();
                let mut l = 0;
                while l < total {
                    let k = (total - l).min(512);
                    buf.set_len(1, k);
                    seg.read(&reader, &map, l as i64, &mut buf, &mut scratch);
                    out.extend_from_slice(buf.ch(0));
                    l += k;
                }
                // Envelope in 2 ms windows; a burst is a rise out of quiet (the vowel stays under
                // 0.15, so over it the bar is higher). Echoes of a doubled burst count too.
                let (rise, fall) = if vowel { (0.3, 0.2) } else { (0.1, 0.02) };
                let env: Vec<f32> = out.chunks(96).map(|c| c.iter().fold(0.0f32, |a, v| a.max(v.abs()))).collect();
                let mut found = Vec::new();
                let mut quiet = true;
                for (i, e) in env.iter().enumerate() {
                    if *e > rise && quiet {
                        found.push(i);
                        quiet = false;
                    }
                    if *e < fall {
                        quiet = true;
                    }
                }
                let expected = at.iter().filter(|s| ((**s as f64 / rate) as usize) < total - 2000).count();
                assert_eq!(found.len(), expected, "x{rate} vowel {vowel}: {} bursts out for {expected}", found.len());
                for (k, w) in found.iter().enumerate() {
                    let peak = env[*w..(*w + 4).min(env.len())].iter().fold(0.0f32, |a, b| a.max(*b));
                    assert!(peak > 0.6, "x{rate} vowel {vowel}: burst {k} at {peak}");
                    // Lands where the stretch puts it, give or take the transient lock (32 ms).
                    let want = at[k] as f64 / rate;
                    let got = (*w * 96) as f64;
                    assert!((got - want).abs() < 0.035 * 48000.0, "x{rate}: burst {k} {:.1} ms off", (got - want) / 48.0);
                }
            }
        }
    }
}
