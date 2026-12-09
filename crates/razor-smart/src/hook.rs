//! Hook finder for reels: open on the best 1 to 3 seconds, then cut back to the start.
//!
//! A score curve over the timeline (100 ms steps) mixes what makes a moment grab: loudness
//! spikes (loudness above its own 4 second running average), crowd noise, motion and
//! keywords being said ("goal", "launch", a product name). Each signal is scaled by its own
//! percentiles so units never matter. The strongest peaks become candidate windows of
//! `min_len` to `max_len`, sized to how long the moment stays hot, with the peak `pre_roll` of
//! the way in (a little build-up, then the payoff). A window stays inside one shot on the
//! picture track and never starts or ends mid-word.
//!
//! The plan inserts a copy of the winning window at the start (picture, and its linked sound
//! when there is some) and, with `remove_original`, ripple deletes the original moment, so the
//! reel keeps its length: hook, hard cut back to the opening, and the story plays on without
//! the moment appearing twice. A best moment already in the opening `skip_start` needs no
//! moving and gives no plan.
//!
//! Insert ripples every sync-locked track: a music bed on its own track gets the hook's length
//! of silence at the start (and loses that much where the original was removed).

use crate::signal::{Envelope, Norm, moving_average, peaks};
use crate::text::{norm, stem};
use razor_core::ops::PlaceMode;
use razor_core::ops::smart::{AssemblyClip, SmartEdit, SmartPlan};
use razor_core::{ItemId, ItemKind, MediaId, Rate, Sequence, Time, TimeRange, TrackId, Word};
use serde::{Deserialize, Serialize};

/// Signals on timeline time. Any can be missing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HookSignals {
    /// dB.
    #[serde(default)]
    pub loudness: Option<Envelope>,
    #[serde(default)]
    pub crowd: Option<Envelope>,
    #[serde(default)]
    pub motion: Option<Envelope>,
    #[serde(default)]
    pub words: Vec<Word>,
    #[serde(default)]
    pub keywords: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HookWeights {
    pub spike: f32,
    pub crowd: f32,
    pub motion: f32,
    pub keyword: f32,
}

impl Default for HookWeights {
    fn default() -> Self {
        HookWeights { spike: 1.0, crowd: 1.0, motion: 0.6, keyword: 0.8 }
    }
}

fn yes() -> bool {
    true
}
fn d_min() -> Time {
    Time::from_secs(1.0)
}
fn d_max() -> Time {
    Time::from_secs(3.0)
}
fn d_skip() -> Time {
    Time::from_secs(3.0)
}
fn d_pre() -> f32 {
    0.6
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HookOptions {
    /// Where to look and where the hook goes (its start). Default: the whole picture track.
    #[serde(default)]
    pub range: Option<TimeRange>,
    #[serde(default = "d_min")]
    pub min_len: Time,
    #[serde(default = "d_max")]
    pub max_len: Time,
    /// A best moment starting this close to the opening is already a hook.
    #[serde(default = "d_skip")]
    pub skip_start: Time,
    /// Take the moment out where it was.
    #[serde(default = "yes")]
    pub remove_original: bool,
    /// Where the peak sits in the window, 0..1.
    #[serde(default = "d_pre")]
    pub pre_roll: f32,
    #[serde(default)]
    pub weights: HookWeights,
    #[serde(default)]
    pub rate: Option<Rate>,
}

impl Default for HookOptions {
    fn default() -> Self {
        HookOptions {
            range: None,
            min_len: d_min(),
            max_len: d_max(),
            skip_start: d_skip(),
            remove_original: true,
            pre_roll: d_pre(),
            weights: HookWeights::default(),
            rate: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hook {
    /// Timeline range of the moment.
    pub range: TimeRange,
    /// The picture item it sits in.
    pub item: ItemId,
    pub media: MediaId,
    /// Source range of the moment.
    pub source: TimeRange,
    pub score: f32,
    /// What made it: "loudness spike", "crowd", "motion", "keyword goal".
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HookPlan {
    /// The pick, None when there's nothing to move.
    pub hook: Option<Hook>,
    /// The best moment is already in the opening.
    pub already_hooked: bool,
    /// Runners-up, best first (for "try another hook").
    pub alternatives: Vec<Hook>,
    /// Where the hook goes.
    pub at: Time,
    /// Linked sound track to copy the hook's sound to.
    pub audio_track: Option<TrackId>,
    /// Ripple delete the moment where it was.
    pub remove_original: bool,
}

impl HookPlan {
    pub fn to_plan(&self, video: TrackId) -> SmartPlan {
        let mut p = SmartPlan::new("Hook first");
        let Some(h) = &self.hook else { return p };
        p.edits.push(SmartEdit::Assemble {
            video_track: Some(video),
            audio_track: self.audio_track,
            clips: vec![AssemblyClip { media: h.media, source: h.source, at: self.at }],
            mode: PlaceMode::Insert,
        });
        if let Some(old) = self.remove_original.then_some(h.range) {
            // The insert pushed the original later by the hook's length.
            p.edits.push(SmartEdit::RippleDelete { ranges: vec![old.shift(h.range.duration())], tracks: vec![] });
        }
        p
    }
}

/// Scale a curve onto the grid by its 10th to 99th percentiles.
fn on_grid(env: &Envelope, grid: &[Time]) -> Vec<f32> {
    let raw: Vec<f32> = grid.iter().map(|t| env.at(*t)).collect();
    let n = Norm::percentiles(&raw, 10.0, 99.0);
    raw.iter().map(|v| n.apply(*v)).collect()
}

/// Find the hook on picture track `video`. `audio` is the track holding the picture's linked
/// sound (A1), if any.
pub fn find_hook(seq: &Sequence, video: TrackId, audio: Option<TrackId>, sig: &HookSignals, opts: &HookOptions) -> HookPlan {
    let mut out = HookPlan::default();
    let Some(vt) = seq.track(video) else { return out };
    let (Some(first), Some(last)) = (vt.items.first(), vt.items.last()) else { return out };
    let range = opts.range.unwrap_or_else(|| TimeRange::new(first.start, last.end()));
    out.at = range.start;
    let hop = Time::from_millis(100);
    let n = (range.duration().0 / hop.0).max(0) as usize;
    if n < 2 {
        return out;
    }
    let grid: Vec<Time> = (0..n).map(|i| range.start + Time(hop.0 * i as i64)).collect();
    let w = &opts.weights;
    let mut parts: Vec<(&str, f32, Vec<f32>)> = Vec::new();
    if let Some(l) = sig.loudness.as_ref().filter(|e| !e.is_empty()) {
        let raw: Vec<f32> = grid.iter().map(|t| l.at(*t)).collect();
        let base = moving_average(&raw, 40);
        let spike: Vec<f32> = raw.iter().zip(&base).map(|(a, b)| (a - b).max(0.0)).collect();
        let nm = Norm::percentiles(&spike, 10.0, 99.0);
        parts.push(("loudness spike", w.spike, spike.iter().map(|v| nm.apply(*v)).collect()));
    }
    if let Some(c) = sig.crowd.as_ref().filter(|e| !e.is_empty()) {
        parts.push(("crowd", w.crowd, on_grid(c, &grid)));
    }
    if let Some(m) = sig.motion.as_ref().filter(|e| !e.is_empty()) {
        parts.push(("motion", w.motion, on_grid(m, &grid)));
    }
    let keys: Vec<String> = sig.keywords.iter().map(|k| stem(&norm(k))).filter(|k| !k.is_empty()).collect();
    let mut said: Vec<(TimeRange, String)> = Vec::new();
    if !keys.is_empty() {
        let mut kv = vec![0f32; n];
        for wd in &sig.words {
            let s = stem(&norm(&wd.text));
            if keys.contains(&s) {
                let r = TimeRange::new(wd.start - Time::from_millis(300), wd.end + Time::from_millis(500));
                said.push((r, norm(&wd.text)));
                let a = ((r.start - range.start).0.max(0) / hop.0) as usize;
                let b = (((r.end - range.start).0.max(0) / hop.0) as usize + 1).min(n);
                for v in kv.iter_mut().take(b).skip(a.min(b)) {
                    *v = 1.0;
                }
            }
        }
        parts.push(("keyword", w.keyword, kv));
    }
    let wsum: f32 = parts.iter().map(|p| p.1.max(0.0)).sum();
    if wsum <= 0.0 {
        return out;
    }
    let total: Vec<f32> = (0..n).map(|i| parts.iter().map(|p| p.1.max(0.0) * p.2[i]).sum::<f32>() / wsum).collect();
    let sm = moving_average(&total, 3);

    let mut words: Vec<&Word> = sig.words.iter().collect();
    words.sort_by_key(|w| w.start);
    let inside_word = |t: Time| -> Option<&Word> {
        let i = words.partition_point(|w| w.start < t);
        i.checked_sub(1).map(|i| words[i]).filter(|w| w.end > t)
    };
    let snap = |t: Time| match opts.rate {
        Some(r) => t.round_frame(r),
        None => t,
    };
    let min_len = opts.min_len.max(Time::from_millis(200));
    let max_len = opts.max_len.max(min_len);
    let mut cands: Vec<Hook> = Vec::new();
    for p in peaks(&sm, 20).into_iter().take(12) {
        let pv = sm[p];
        if pv <= 0.0 {
            break;
        }
        let t = grid[p];
        // The shot holding the peak.
        let Some(item) = vt.items.iter().find(|i| i.start <= t && t < i.end()) else { continue };
        let ItemKind::Media { media, source_in, speed, .. } = &item.kind else { continue };
        if speed.reverse || !speed.remap.is_empty() || (speed.rate - 1.0).abs() > 1e-9 {
            continue;
        }
        let shot = TimeRange::new(item.start.max(range.start), item.end().min(range.end));
        if shot.duration() < min_len {
            continue;
        }
        // How long it stays hot.
        let (mut a, mut b) = (p, p);
        while a > 0 && sm[a - 1] >= pv * 0.5 {
            a -= 1;
        }
        while b + 1 < n && sm[b + 1] >= pv * 0.5 {
            b += 1;
        }
        let len = Time(hop.0 * (b - a + 1) as i64).clamp(min_len, max_len).min(shot.duration());
        let mut s = (t - len.scale(opts.pre_roll.clamp(0.0, 1.0) as f64)).clamp(shot.start, shot.end - len);
        let mut e = s + len;
        if let Some(wd) = inside_word(s) {
            if wd.start >= shot.start && e - wd.start <= max_len {
                s = wd.start;
            } else if wd.end < e - min_len {
                s = wd.end;
            }
        }
        if let Some(wd) = inside_word(e) {
            if wd.end <= shot.end && wd.end - s <= max_len {
                e = wd.end;
            } else if wd.start - s >= min_len {
                e = wd.start;
            }
        }
        let (s, e) = (snap(s).max(shot.start), snap(e).min(shot.end));
        if e - s < min_len.scale(0.9) {
            continue;
        }
        let r = TimeRange::new(s, e);
        let (ia, ib) = (((s - range.start).0 / hop.0) as usize, (((e - range.start).0 / hop.0) as usize).min(n));
        let mean = sm[ia..ib.max(ia + 1).min(n)].iter().sum::<f32>() / (ib.max(ia + 1).min(n) - ia).max(1) as f32;
        let mut reasons: Vec<String> = Vec::new();
        for (name, _, v) in &parts {
            if *name == "keyword" {
                continue;
            }
            if v[ia..ib.max(ia + 1).min(n)].iter().cloned().fold(0.0, f32::max) >= 0.6 {
                reasons.push(name.to_string());
            }
        }
        for (wr, txt) in &said {
            if wr.overlaps(r) && !reasons.iter().any(|x| x.ends_with(txt.as_str())) {
                reasons.push(format!("keyword {txt}"));
            }
        }
        let src0 = *source_in + (s - item.start);
        cands.push(Hook { range: r, item: item.id, media: *media, source: TimeRange::new(src0, src0 + (e - s)), score: 0.5 * pv + 0.5 * mean, reasons });
    }
    cands.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.range.start.cmp(&b.range.start)));
    cands.dedup_by(|a, b| a.range.overlaps(b.range));
    let Some(best) = cands.first().cloned() else { return out };
    if best.range.start < range.start + opts.skip_start {
        out.already_hooked = true;
        out.alternatives = cands.into_iter().skip(1).take(4).collect();
        return out;
    }
    out.audio_track = audio.filter(|a| {
        let it = vt.items.iter().find(|i| i.id == best.item);
        seq.track(*a).map(|t| t.items.iter().any(|x| x.link.is_some() && x.link == it.and_then(|i| i.link))).unwrap_or(false)
    });
    out.alternatives = cands.into_iter().skip(1).filter(|c| c.range.start >= range.start + opts.skip_start).take(4).collect();
    out.hook = Some(best);
    out.remove_original = opts.remove_original;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::*;

    fn s(x: f64) -> Time {
        Time::from_secs(x)
    }

    fn clip(id: u64, media: u64, start: f64, dur: f64, src: f64, link: Option<u64>, stream: Stream) -> Item {
        Item {
            id: ItemId(id),
            name: format!("c{id}"),
            start: s(start),
            duration: s(dur),
            kind: ItemKind::Media { media: MediaId(media), source_in: s(src), speed: Speed::default(), stream },
            effects: vec![],
            enabled: true,
            link: link.map(LinkId),
            group: None,
            label: Label::None,
            markers: vec![],
        }
    }

    /// Three 10 s shots on V1 with linked sound on A1.
    fn reel() -> (Sequence, TrackId, TrackId) {
        let p = Project::new("reel");
        let mut sq = p.sequence(p.active_sequence.unwrap()).unwrap().clone();
        let (v, a) = (sq.video_tracks[0].id, sq.audio_tracks[0].id);
        sq.video_tracks[0].items = (0..3).map(|i| clip(i + 1, i + 1, i as f64 * 10.0, 10.0, 100.0, Some(50 + i), Stream::Video)).collect();
        sq.audio_tracks[0].items = (0..3).map(|i| clip(i + 11, i + 1, i as f64 * 10.0, 10.0, 100.0, Some(50 + i), Stream::Audio { index: 0 })).collect();
        (sq, v, a)
    }

    fn bump(center: f64, height: f32, width: f64) -> Envelope {
        Envelope::from_fn(TimeRange::new(s(0.0), s(30.0)), Time::from_millis(100), move |t| {
            let x = ((t.secs() - center) / width) as f32;
            -30.0 + height * (-x * x).exp()
        })
    }

    #[test]
    fn crowd_roar_becomes_the_opening() {
        let (sq, v, a) = reel();
        let sig = HookSignals { crowd: Some(bump(24.0, 25.0, 0.8)), ..Default::default() };
        let p = find_hook(&sq, v, Some(a), &sig, &HookOptions::default());
        let h = p.hook.clone().unwrap();
        assert_eq!(h.item, ItemId(3));
        assert!(h.range.contains(s(24.0)), "{:?}", h.range);
        assert!(h.range.duration() >= s(1.0) && h.range.duration() <= s(3.0));
        // Peak about 60 % in.
        let pos = (s(24.0) - h.range.start).secs() / h.range.duration().secs();
        assert!((0.4..0.8).contains(&pos), "{pos}");
        assert_eq!(h.source.start, s(100.0) + (h.range.start - s(20.0)));
        assert_eq!(p.audio_track, Some(a));
        assert!(h.reasons.contains(&"crowd".to_string()));
        let plan = p.to_plan(v);
        assert_eq!(plan.edits.len(), 2);
        let SmartEdit::RippleDelete { ranges, .. } = &plan.edits[1] else { panic!() };
        assert_eq!(ranges[0], h.range.shift(h.range.duration()));
    }

    #[test]
    fn loudness_spike_and_keyword_win_over_steady_noise() {
        let (sq, v, a) = reel();
        // Loud but steady in shot 1; a short spike plus "goal" in shot 2.
        let loud = Envelope::from_fn(TimeRange::new(s(0.0), s(30.0)), Time::from_millis(100), |t| {
            let x = t.secs();
            if x < 10.0 { -12.0 } else if (15.0..15.6).contains(&x) { -8.0 } else { -26.0 }
        });
        let words = vec![Word { start: s(15.1), end: s(15.5), text: "GOAL!".into() }, Word { start: s(14.0), end: s(14.9), text: "shoots".into() }];
        let sig = HookSignals { loudness: Some(loud), words, keywords: vec!["goal".into()], ..Default::default() };
        let p = find_hook(&sq, v, Some(a), &sig, &HookOptions::default());
        let h = p.hook.unwrap();
        assert!(h.range.contains(s(15.2)), "{:?}", h.range);
        assert!(h.reasons.iter().any(|r| r == "keyword goal"), "{:?}", h.reasons);
        assert!(h.reasons.iter().any(|r| r == "loudness spike"), "{:?}", h.reasons);
        // Never starts or ends inside a word.
        for wd in &sig_words() {
            assert!(!(wd.start < h.range.start && h.range.start < wd.end));
            assert!(!(wd.start < h.range.end && h.range.end < wd.end));
        }
    }

    fn sig_words() -> Vec<Word> {
        vec![Word { start: s(15.1), end: s(15.5), text: "GOAL!".into() }, Word { start: s(14.0), end: s(14.9), text: "shoots".into() }]
    }

    #[test]
    fn opening_already_hooks_and_shot_limits() {
        let (sq, v, a) = reel();
        let sig = HookSignals { crowd: Some(bump(1.5, 25.0, 0.6)), ..Default::default() };
        let p = find_hook(&sq, v, Some(a), &sig, &HookOptions::default());
        assert!(p.hook.is_none() && p.already_hooked);
        assert!(p.to_plan(v).is_empty());
        // A peak right at a cut stays inside one shot.
        let sig = HookSignals { crowd: Some(bump(20.1, 25.0, 1.5)), ..Default::default() };
        let p = find_hook(&sq, v, None, &sig, &HookOptions { rate: Some(Rate::FPS_30), ..Default::default() });
        let h = p.hook.unwrap();
        assert!(h.range.start >= s(20.0), "{:?}", h.range);
        assert_eq!(h.range.start, h.range.start.round_frame(Rate::FPS_30));
        assert_eq!(p.audio_track, None);
        // Nothing to go on: no plan.
        assert!(find_hook(&sq, v, Some(a), &HookSignals::default(), &HookOptions::default()).hook.is_none());
    }

    #[test]
    fn keep_original_inserts_only() {
        let (sq, v, a) = reel();
        let sig = HookSignals { motion: Some(bump(25.0, 5.0, 0.5)), ..Default::default() };
        let p = find_hook(&sq, v, Some(a), &sig, &HookOptions { remove_original: false, ..Default::default() });
        let plan = p.to_plan(v);
        assert_eq!(plan.edits.len(), 1);
        assert!(matches!(&plan.edits[0], SmartEdit::Assemble { mode: PlaceMode::Insert, .. }));
    }

    #[test]
    fn an_hour_is_fast() {
        let p = Project::new("long");
        let mut sq = p.sequence(p.active_sequence.unwrap()).unwrap().clone();
        let v = sq.video_tracks[0].id;
        sq.video_tracks[0].items = (0..900).map(|i| clip(i + 1, i + 1, i as f64 * 4.0, 4.0, 0.0, None, Stream::Video)).collect();
        let r = TimeRange::new(s(0.0), s(3600.0));
        let env = |f: f64| Envelope::from_fn(r, Time::from_millis(100), move |t| ((t.secs() * f).sin() * 10.0) as f32);
        let words: Vec<Word> = (0..9000).map(|i| Word { start: s(i as f64 * 0.4), end: s(i as f64 * 0.4 + 0.3), text: if i % 500 == 0 { "launch".into() } else { "and".into() } }).collect();
        let sig = HookSignals { loudness: Some(env(0.31)), crowd: Some(env(0.017)), motion: Some(env(0.11)), words, keywords: vec!["launch".into()] };
        let t0 = std::time::Instant::now();
        let p = find_hook(&sq, v, None, &sig, &HookOptions::default());
        let took = t0.elapsed();
        eprintln!("hook, one hour: {took:?}");
        assert!(p.hook.is_some() || p.already_hooked);
        assert!(took.as_secs_f64() < 0.3, "{took:?}");
    }
}
