//! Speed: ramps (time remapping built from speed points), reverse, and editing time remap keys.
//! Also the source-to-timeline mapping that text editing, sync, scene splits and captions use
//! to find where a moment of a file plays on the timeline, whatever the clip's speed.
//!
//! Plain speed (`Speed::rate`, `reverse`) is set with `set_speed` and `rate_stretch` in
//! `timeline.rs`; this file is everything keyed.

use super::common::*;
use super::timeline::{locate, shift_from, track_at, MIN_DURATION};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::value::Interp;
use crate::EditResult;

/// Smallest t in [a, b] where `pred` holds, for a `pred` that is false then true. `b` when it
/// never holds.
fn first_true(a: Time, b: Time, pred: impl Fn(Time) -> bool) -> Time {
    if a >= b || pred(a) {
        return a;
    }
    if !pred(b) {
        return b;
    }
    let (mut lo, mut hi) = (a.0, b.0);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if pred(Time(mid)) { hi = mid } else { lo = mid }
    }
    Time(hi)
}

fn push_range(out: &mut Vec<TimeRange>, a: Time, b: Time, dur: Time) {
    let r = TimeRange::new(a.max(Time::ZERO), b.min(dur));
    if r.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.end >= r.start && last.start <= r.start {
            last.end = last.end.max(r.end);
            return;
        }
    }
    out.push(r);
}

/// Item-local ranges where the item shows source moments inside `src` (source time), clipped
/// to the item. Forward and reverse speed give at most one range, a freeze frame the whole item
/// or nothing, and time remapping one range per pass through the source. Empty for items with
/// no source (titles, shapes, generators, adjustment layers).
pub fn local_ranges_for_source(item: &Item, src: TimeRange) -> Vec<TimeRange> {
    let mut out = Vec::new();
    let Some(sin) = item.source_in() else { return out };
    let dur = item.duration;
    if src.is_empty() || dur <= Time::ZERO {
        return out;
    }
    let speed = item.speed().cloned().unwrap_or_default();
    if speed.remap.is_empty() {
        let r = speed.rate.abs();
        if r == 0.0 {
            if src.contains(sin) {
                out.push(TimeRange::new(Time::ZERO, dur));
            }
            return out;
        }
        let (a, b) = if speed.reverse {
            let top = sin + dur.scale(r);
            ((top - src.end).scale(1.0 / r), (top - src.start).scale(1.0 / r))
        } else {
            ((src.start - sin).scale(1.0 / r), (src.end - sin).scale(1.0 / r))
        };
        push_range(&mut out, a, b, dur);
        return out;
    }
    // Time remap: offsets from source_in, eased between keys, held before the first key and
    // after the last.
    let (lo, hi) = (src.start - sin, src.end - sin);
    let k = &speed.remap;
    let f = |t: Time| speed.map(Time::ZERO, t, dur);
    let hold = |out: &mut Vec<TimeRange>, a: Time, b: Time, v: Time| {
        if v >= lo && v < hi {
            push_range(out, a, b, dur);
        }
    };
    if k[0].t > Time::ZERO {
        hold(&mut out, Time::ZERO, k[0].t, k[0].source);
    }
    for w in k.windows(2) {
        let (ta, tb) = (w[0].t, w[1].t);
        if tb <= Time::ZERO || ta >= dur {
            continue;
        }
        let (sa, sb) = (w[0].source, w[1].source);
        if sa == sb || w[0].interp == Interp::Hold {
            hold(&mut out, ta, tb, sa);
            continue;
        }
        let (start, end) = if sb > sa {
            (first_true(ta, tb, |t| f(t) >= lo), first_true(ta, tb, |t| f(t) >= hi))
        } else {
            (first_true(ta, tb, |t| f(t) < hi), first_true(ta, tb, |t| f(t) < lo))
        };
        push_range(&mut out, start, end, dur);
    }
    let last = &k[k.len() - 1];
    if last.t < dur {
        // Past the last key the clip plays on at the speed it ended on.
        let r = speed.remap_end_rate();
        let ta = last.t.max(Time::ZERO);
        if r == 0.0 {
            hold(&mut out, ta, dur, last.source);
        } else if r > 0.0 {
            let (a, b) = (first_true(ta, dur, |t| f(t) >= lo), first_true(ta, dur, |t| f(t) >= hi));
            push_range(&mut out, a, b, dur);
        } else {
            let (a, b) = (first_true(ta, dur, |t| f(t) < hi), first_true(ta, dur, |t| f(t) < lo));
            push_range(&mut out, a, b, dur);
        }
    }
    out
}

/// Item-local times where the item shows source time `s` (one per pass through it), inside the
/// item. Solved directly, so it works at any speed (a tiny probe range would vanish into
/// rounding at high speed).
pub fn local_times_for_source(item: &Item, s: Time) -> Vec<Time> {
    let mut out = Vec::new();
    let Some(sin) = item.source_in() else { return out };
    let dur = item.duration;
    if dur <= Time::ZERO {
        return out;
    }
    let inside = |t: Time| t >= Time::ZERO && t < dur;
    let speed = item.speed().cloned().unwrap_or_default();
    if speed.remap.is_empty() {
        let r = speed.rate.abs();
        if r == 0.0 {
            if s == sin {
                out.push(Time::ZERO);
            }
            return out;
        }
        let l = if speed.reverse { (sin + dur.scale(r) - s).scale(1.0 / r) } else { (s - sin).scale(1.0 / r) };
        if inside(l) {
            out.push(l);
        }
        return out;
    }
    let o = s - sin;
    let k = &speed.remap;
    let f = |t: Time| speed.map(Time::ZERO, t, dur);
    let mut push = |t: Time| {
        if inside(t) && out.last() != Some(&t) {
            out.push(t);
        }
    };
    if k[0].t > Time::ZERO && k[0].source == o {
        push(Time::ZERO);
    }
    for w in k.windows(2) {
        let (ta, tb, sa, sb) = (w[0].t, w[1].t, w[0].source, w[1].source);
        if sa == sb || w[0].interp == Interp::Hold {
            if sa == o {
                push(ta.max(Time::ZERO));
            }
        } else if sb > sa && o >= sa && o < sb {
            push(first_true(ta, tb, |t| f(t) >= o));
        } else if sb < sa && o <= sa && o > sb {
            push(first_true(ta, tb, |t| f(t) <= o));
        }
    }
    let last = &k[k.len() - 1];
    let r = speed.remap_end_rate();
    if r == 0.0 {
        if last.source == o {
            push(last.t.max(Time::ZERO));
        }
    } else if last.t < dur {
        let ta = last.t.max(Time::ZERO);
        if (r > 0.0 && o >= f(ta)) || (r < 0.0 && o <= f(ta)) {
            let t = if r > 0.0 { first_true(ta, dur, |t| f(t) >= o) } else { first_true(ta, dur, |t| f(t) <= o) };
            if t < dur {
                push(t);
            }
        }
    }
    out
}

/// One point of a speed ramp: at item-local `t` the speed is `percent` (100 is normal, 0 holds
/// the frame), and it moves to the next point's speed following the ease (`Hold` stays put and
/// jumps at the next point, `Linear` ramps straight, the others ease).
pub type RampPoint = (Time, f64, Interp);

/// Time remap keys for a speed ramp over an item `duration` long. Before the first point the
/// speed is the first point's, after the last point the last one's. Positions are exact for
/// constant and straight ramps; eased ramps are split into short pieces so the speed follows the
/// ease closely and never jumps.
pub fn ramp_keys(points: &[RampPoint], duration: Time) -> EditResult<Vec<RemapKey>> {
    if points.is_empty() {
        return Err(invalid("a ramp needs at least one point"));
    }
    if duration <= Time::ZERO {
        return Err(invalid("a ramp needs a clip with a length"));
    }
    for w in points.windows(2) {
        if w[1].0 <= w[0].0 {
            return Err(invalid("ramp points must be in time order"));
        }
    }
    if points.iter().any(|p| !p.1.is_finite() || p.1 < 0.0 || p.1 > 100_000.0) {
        return Err(invalid("ramp speeds are percentages from 0"));
    }
    let speed_at = |t: Time| -> f64 {
        let (first, last) = (&points[0], &points[points.len() - 1]);
        if t <= first.0 {
            return first.1 / 100.0;
        }
        if t >= last.0 {
            return last.1 / 100.0;
        }
        let i = points.partition_point(|p| p.0 <= t) - 1;
        let (a, b) = (&points[i], &points[i + 1]);
        let frac = (t - a.0).0 as f64 / (b.0 - a.0).0 as f64;
        (a.1 + (b.1 - a.1) * a.2.ease(frac)) / 100.0
    };
    // Speed just before `t` (the left side of a Hold jump).
    let speed_before = |t: Time| speed_at(t - Time(1));
    let mut marks: Vec<Time> = vec![Time::ZERO, duration];
    marks.extend(points.iter().map(|p| p.0).filter(|t| *t > Time::ZERO && *t < duration));
    marks.sort();
    marks.dedup();

    let mut keys = vec![RemapKey { t: Time::ZERO, source: Time::ZERO, interp: Interp::Linear }];
    let mut acc = 0.0f64;
    for w in marks.windows(2) {
        let (u, v) = (w[0], w[1]);
        let probe: Vec<f64> = [0.0, 0.25, 0.5, 0.75].iter().map(|f| speed_at(u + (v - u).scale(*f))).chain([speed_before(v)]).collect();
        let constant = probe.iter().all(|x| (x - probe[0]).abs() < 1e-12);
        // Which point governs this stretch decides how finely to cut it.
        let i = points.partition_point(|p| p.0 <= u);
        let ease = if i == 0 || i >= points.len() { Interp::Linear } else { points[i - 1].2 };
        let pieces = if constant || ease == Interp::Linear { 1 } else { 8 };
        for n in 0..pieces {
            let a = u + (v - u).scale(n as f64 / pieces as f64);
            let b = if n + 1 == pieces { v } else { u + (v - u).scale((n + 1) as f64 / pieces as f64) };
            let dt = (b - a).0 as f64;
            let (sa, sb) = (speed_at(a), speed_before(b));
            let mid = speed_at(a + Time((b - a).0 / 2));
            let ds = if constant { probe[0] * dt } else { dt / 6.0 * (sa + 4.0 * mid + sb) };
            let interp = if constant || ds <= 1e-6 || (sa - sb).abs() < 1e-12 {
                Interp::Linear
            } else {
                Interp::Bezier { x1: 1.0 / 3.0, y1: sa * dt / ds / 3.0, x2: 2.0 / 3.0, y2: 1.0 - sb * dt / ds / 3.0 }
            };
            keys.last_mut().unwrap().interp = interp;
            acc += ds;
            keys.push(RemapKey { t: b, source: Time(acc.round() as i64), interp: Interp::Linear });
        }
    }
    Ok(keys)
}

fn reverse_interp(i: Interp) -> Interp {
    match i {
        Interp::EaseIn => Interp::EaseOut,
        Interp::EaseOut => Interp::EaseIn,
        Interp::Bezier { x1, y1, x2, y2 } => Interp::Bezier { x1: 1.0 - x2, y1: 1.0 - y2, x2: 1.0 - x1, y2: 1.0 - y1 },
        other => other,
    }
}

/// Remap keys that reproduce the item's current plain speed (rate, reverse or freeze).
fn keys_from_rate(sp: &Speed, dur: Time) -> Vec<RemapKey> {
    let o0 = sp.map(Time::ZERO, Time::ZERO, dur);
    let o1 = sp.map(Time::ZERO, dur, dur);
    vec![
        RemapKey { t: Time::ZERO, source: o0, interp: Interp::Linear },
        RemapKey { t: dur, source: o1, interp: Interp::Linear },
    ]
}

impl Project {
    /// (is_video, track index, item index) of an item with a speed on an unlocked track.
    fn speed_item(&self, seq: SequenceId, item: ItemId) -> EditResult<(bool, usize, usize)> {
        let s = self.seq(seq)?;
        let (v, ti, ii) = locate(s, item).ok_or_else(|| not_found(item))?;
        let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
        if t.locked {
            return Err(crate::EditError::Locked);
        }
        if t.items[ii].speed().is_none() {
            return Err(invalid("only media and nested clips have a speed"));
        }
        Ok((v, ti, ii))
    }

    fn speed_mut(&mut self, seq: SequenceId, pos: (bool, usize, usize)) -> EditResult<&mut Item> {
        let s = self.seq_mut(seq)?;
        Ok(&mut track_at(s, pos.0, pos.1).items[pos.2])
    }

    /// Ramp the clip's speed through `points` (see `RampPoint`). The clip keeps its length
    /// unless the ramp would run past the end of the media, in which case it ends where the
    /// media does (on a frame).
    pub fn set_speed_ramp(&mut self, seq: SequenceId, item: ItemId, points: &[RampPoint]) -> EditResult<()> {
        let pos = self.speed_item(seq, item)?;
        let rate = self.seq(seq)?.settings.rate;
        let it = self.seq(seq)?.item(item).unwrap();
        let (start, dur, sin) = (it.start, it.duration, it.source_in().unwrap());
        let len = self.source_duration(&it.kind);
        let mut keys = ramp_keys(points, dur)?;
        let mut new_dur = dur;
        if len < Time::MAX && sin + keys[keys.len() - 1].source > len {
            let room = len - sin;
            let sp = Speed { remap: keys.clone(), ..Speed::default() };
            let cut = first_true(Time::ZERO, dur, |t| sp.map(Time::ZERO, t, dur) > room) - Time(1);
            let cut = (start + cut).floor_frame(rate) - start;
            if cut < MIN_DURATION {
                return Err(invalid("not enough media for this ramp"));
            }
            new_dur = cut;
            keys = ramp_keys(points, cut)?;
            let last = keys.last_mut().unwrap();
            last.source = last.source.min(room);
        }
        let it = self.speed_mut(seq, pos)?;
        if let ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. } = &mut it.kind {
            speed.rate = 1.0;
            speed.reverse = false;
            speed.remap = keys;
        }
        let old_end = it.end();
        it.duration = new_dur;
        let new_end = it.end();
        let s = self.seq_mut(seq)?;
        follow_edges(track_at(s, pos.0, pos.1), &[(old_end, new_end)]);
        Ok(())
    }

    /// Play the clip backwards over the same source range (time remapped clips play their curve
    /// backwards).
    pub fn reverse_item(&mut self, seq: SequenceId, item: ItemId) -> EditResult<()> {
        let pos = self.speed_item(seq, item)?;
        let it = self.speed_mut(seq, pos)?;
        let dur = it.duration;
        if let ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. } = &mut it.kind {
            if speed.remap.is_empty() {
                speed.reverse = !speed.reverse;
            } else {
                let old = std::mem::take(&mut speed.remap);
                let n = old.len();
                let mut new: Vec<RemapKey> = old.iter().rev().map(|k| RemapKey { t: dur - k.t, source: k.source, interp: Interp::Linear }).collect();
                for j in 0..n.saturating_sub(1) {
                    new[j].interp = reverse_interp(old[n - 2 - j].interp);
                }
                speed.remap = new;
            }
        }
        Ok(())
    }

    /// Add a time remap key at item-local `t` without changing the motion (the first key turns
    /// time remapping on, starting from the clip's current speed). Returns the key's index.
    pub fn add_remap_key(&mut self, seq: SequenceId, item: ItemId, t: Time) -> EditResult<usize> {
        let pos = self.speed_item(seq, item)?;
        let it = self.speed_mut(seq, pos)?;
        let dur = it.duration;
        let t = t.clamp(Time::ZERO, dur);
        let (ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. }) = &mut it.kind else { unreachable!() };
        if speed.remap.is_empty() {
            speed.remap = keys_from_rate(speed, dur);
            speed.rate = 1.0;
            speed.reverse = false;
        }
        if let Some(i) = speed.remap.iter().position(|k| k.t == t) {
            return Ok(i);
        }
        let source = speed.map(Time::ZERO, t, dur);
        let i = speed.remap.partition_point(|k| k.t < t);
        let interp = if i > 0 { speed.remap[i - 1].interp } else { Interp::Linear };
        speed.remap.insert(i, RemapKey { t, source, interp });
        Ok(i)
    }

    /// Move a time remap key in time (it stays between its neighbours) and/or change the source
    /// offset it shows (kept inside the media).
    pub fn move_remap_key(&mut self, seq: SequenceId, item: ItemId, index: usize, t: Option<Time>, source: Option<Time>) -> EditResult<()> {
        let pos = self.speed_item(seq, item)?;
        let it = self.seq(seq)?.item(item).unwrap();
        let len = self.source_duration(&it.kind);
        let sin = it.source_in().unwrap();
        let it = self.speed_mut(seq, pos)?;
        let (ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. }) = &mut it.kind else { unreachable!() };
        let n = speed.remap.len();
        if index >= n {
            return Err(not_found(format!("remap key {index}")));
        }
        if let Some(t) = t {
            let lo = if index > 0 { speed.remap[index - 1].t + Time(1) } else { -Time::MAX };
            let hi = if index + 1 < n { speed.remap[index + 1].t - Time(1) } else { Time::MAX };
            speed.remap[index].t = t.clamp(lo, hi);
        }
        if let Some(s) = source {
            let hi = if len < Time::MAX { len - sin } else { Time::MAX };
            speed.remap[index].source = s.clamp(-sin, hi);
        }
        Ok(())
    }

    pub fn set_remap_key_interp(&mut self, seq: SequenceId, item: ItemId, index: usize, interp: Interp) -> EditResult<()> {
        let pos = self.speed_item(seq, item)?;
        let it = self.speed_mut(seq, pos)?;
        let (ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. }) = &mut it.kind else { unreachable!() };
        let k = speed.remap.get_mut(index).ok_or_else(|| not_found(format!("remap key {index}")))?;
        k.interp = interp;
        Ok(())
    }

    /// Remove a time remap key. Removing down to fewer than two keys turns remapping off and
    /// leaves the clip at its average speed.
    pub fn remove_remap_key(&mut self, seq: SequenceId, item: ItemId, index: usize) -> EditResult<()> {
        let pos = self.speed_item(seq, item)?;
        let it = self.speed_mut(seq, pos)?;
        let (ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. }) = &mut it.kind else { unreachable!() };
        if index >= speed.remap.len() {
            return Err(not_found(format!("remap key {index}")));
        }
        if speed.remap.len() > 2 {
            speed.remap.remove(index);
            return Ok(());
        }
        self.clear_remap(seq, item)
    }

    /// Turn time remapping off: the clip plays at the constant speed that covers the same
    /// source (reversed when the remap ran backwards).
    pub fn clear_remap(&mut self, seq: SequenceId, item: ItemId) -> EditResult<()> {
        let pos = self.speed_item(seq, item)?;
        let it = self.speed_mut(seq, pos)?;
        let dur = it.duration;
        let (ItemKind::Media { speed, source_in, .. } | ItemKind::Nested { speed, source_in, .. }) = &mut it.kind else { unreachable!() };
        if speed.remap.is_empty() {
            return Ok(());
        }
        let o0 = speed.map(Time::ZERO, Time::ZERO, dur);
        let o1 = speed.map(Time::ZERO, dur, dur);
        speed.remap.clear();
        speed.rate = (o1 - o0).abs().0 as f64 / dur.0.max(1) as f64;
        speed.reverse = o1 < o0;
        *source_in = (*source_in + o0.min(o1)).max(Time::ZERO);
        Ok(())
    }

    /// Set the speed of one time remap segment (between key `segment` and the next) the way
    /// Premiere does: the source it covers stays the same and its length changes, so later keys
    /// and the clip's end move. With `ripple` later clips on the track move too; without it the
    /// clip may not grow into the next one.
    pub fn set_remap_segment_speed(&mut self, seq: SequenceId, item: ItemId, segment: usize, percent: f64, ripple: bool) -> EditResult<()> {
        if !(percent > 0.0 && percent.is_finite()) {
            return Err(invalid("segment speed must be above 0%"));
        }
        let pos = self.speed_item(seq, item)?;
        let next_start = {
            let s = self.seq(seq)?;
            let t = if pos.0 { &s.video_tracks[pos.1] } else { &s.audio_tracks[pos.1] };
            t.items.get(pos.2 + 1).map(|n| n.start)
        };
        let it = self.speed_mut(seq, pos)?;
        let (start, old_end) = (it.start, it.end());
        let (ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. }) = &mut it.kind else { unreachable!() };
        if segment + 1 >= speed.remap.len() {
            return Err(not_found(format!("remap segment {segment}")));
        }
        let (a, b) = (&speed.remap[segment], &speed.remap[segment + 1]);
        let ds = (b.source - a.source).abs();
        if ds == Time::ZERO {
            return Err(invalid("that segment holds a frame; it has no speed to change"));
        }
        let new_dt = ds.scale(100.0 / percent).max(MIN_DURATION);
        let delta = new_dt - (b.t - a.t);
        let new_dur = (old_end - start + delta).max(MIN_DURATION);
        if !ripple {
            if let Some(ns) = next_start {
                if start + new_dur > ns {
                    return Err(invalid("not enough room after the clip; ripple it instead"));
                }
            }
        }
        speed.remap[segment].interp = Interp::Linear;
        for k in &mut speed.remap[segment + 1..] {
            k.t += delta;
        }
        it.duration = new_dur;
        let new_end = start + new_dur;
        let s = self.seq_mut(seq)?;
        let t = track_at(s, pos.0, pos.1);
        if ripple && new_end != old_end {
            shift_from(t, old_end, new_end - old_end);
        }
        follow_edges(t, &[(old_end, new_end)]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::PlaceMode;
    use crate::testutil::*;

    fn clip(p: &mut Project, seq: SequenceId, m: MediaId, src: (f64, f64), at: f64) -> ItemId {
        let (v, _) = tracks(p, seq);
        p.add_clip(seq, m, Some(TimeRange::new(secs(src.0), secs(src.1))), secs(at), Some(v[0]), None, PlaceMode::Overwrite).unwrap()[0]
    }

    fn close(a: Time, b: Time, tol_ms: f64) -> bool {
        ((a - b).secs() * 1000.0).abs() <= tol_ms
    }

    #[test]
    fn source_mapping_forward_reverse_freeze() {
        let (mut p, seq, m) = project();
        let id = clip(&mut p, seq, m, (2.0, 8.0), 10.0);
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        assert_eq!(local_ranges_for_source(&it, TimeRange::new(secs(3.0), secs(4.0))), vec![TimeRange::new(secs(1.0), secs(2.0))]);
        // Clipped to the item.
        assert_eq!(local_ranges_for_source(&it, TimeRange::new(secs(0.0), secs(3.0))), vec![TimeRange::new(secs(0.0), secs(1.0))]);
        assert!(local_ranges_for_source(&it, TimeRange::new(secs(9.0), secs(10.0))).is_empty());

        p.set_speed(seq, id, 2.0, false, true).unwrap();
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        assert_eq!(local_ranges_for_source(&it, TimeRange::new(secs(4.0), secs(6.0))), vec![TimeRange::new(secs(1.0), secs(2.0))]);

        p.set_speed(seq, id, 2.0, true, true).unwrap();
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        // Reversed: source 7..8 (the end) plays first.
        assert_eq!(local_ranges_for_source(&it, TimeRange::new(secs(7.0), secs(8.0))), vec![TimeRange::new(secs(0.0), secs(0.5))]);
        let t = local_times_for_source(&it, secs(5.0));
        assert_eq!(t.len(), 1);
        assert!(close(it.source_time(t[0]).unwrap(), secs(5.0), 0.01));
    }

    #[test]
    fn ramp_is_continuous_and_exact() {
        let d = secs(6.0);
        // 100% for 2 s, ramp to 25% over 2 s with an ease, hold 25%.
        let pts = [(secs(0.0), 100.0, Interp::Hold), (secs(2.0), 100.0, Interp::EaseInOut), (secs(4.0), 25.0, Interp::Hold)];
        let keys = ramp_keys(&pts, d).unwrap();
        let sp = Speed { remap: keys.clone(), ..Speed::default() };
        // Exact positions: 2 s at 1x, the eased ramp averages 62.5%, then 2 s at 25%.
        assert!(close(sp.map(Time::ZERO, secs(2.0), d), secs(2.0), 0.01));
        assert!(close(sp.map(Time::ZERO, secs(4.0), d), secs(2.0 + 1.25), 0.05));
        assert!(close(sp.map(Time::ZERO, d, d), secs(2.0 + 1.25 + 0.5), 0.05));
        // Speed (finite difference) never jumps and follows the ease.
        let fps = 120.0;
        let mut prev_speed: Option<f64> = None;
        for f in 1..(6.0 * fps) as i64 {
            let t0 = Time::from_secs((f - 1) as f64 / fps);
            let t1 = Time::from_secs(f as f64 / fps);
            let v = (sp.map(Time::ZERO, t1, d) - sp.map(Time::ZERO, t0, d)).secs() * fps;
            assert!(v > 0.2 && v < 1.05, "speed {v} at frame {f}");
            if let Some(pv) = prev_speed {
                assert!((v - pv).abs() < 0.03, "jump {pv} -> {v} at frame {f}");
            }
            prev_speed = Some(v);
        }
        // Straight ramp 100% -> 0% over 1 s covers half a second of source.
        let keys = ramp_keys(&[(secs(0.0), 100.0, Interp::Linear), (secs(1.0), 0.0, Interp::Hold)], secs(1.0)).unwrap();
        assert_eq!(keys.len(), 2);
        let sp = Speed { remap: keys, ..Speed::default() };
        assert!(close(sp.map(Time::ZERO, secs(1.0), secs(1.0)), secs(0.5), 0.001));
        assert!(close(sp.map(Time::ZERO, secs(0.5), secs(1.0)), secs(0.375), 0.001));
        assert!(ramp_keys(&[(secs(1.0), 50.0, Interp::Linear), (secs(1.0), 60.0, Interp::Linear)], secs(2.0)).is_err());
    }

    #[test]
    fn ramp_on_a_clip_stops_at_media_end() {
        let (mut p, seq, m) = project();
        // Source 10..14 of a 20 s file, 4 s long. A 400% ramp would need 16 s of source.
        let id = clip(&mut p, seq, m, (10.0, 14.0), 0.0);
        p.set_speed_ramp(seq, id, &[(Time::ZERO, 400.0, Interp::Hold)]).unwrap();
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        assert!(close(it.duration, secs(2.5), 34.0), "{}", it.duration);
        assert!(it.source_time(it.duration).unwrap() <= secs(20.0));
        // A slow ramp keeps the length.
        let id2 = clip(&mut p, seq, m, (0.0, 4.0), 10.0);
        p.set_speed_ramp(seq, id2, &[(Time::ZERO, 50.0, Interp::Linear), (secs(4.0), 100.0, Interp::Hold)]).unwrap();
        let it = p.sequence(seq).unwrap().item(id2).unwrap().clone();
        assert_eq!(it.duration, secs(4.0));
        assert!(close(it.source_span(), secs(3.0), 1.0));
        // The mapping works through the remap.
        let r = local_ranges_for_source(&it, TimeRange::new(secs(1.0), secs(2.0)));
        assert_eq!(r.len(), 1);
        assert!(close(it.source_time(r[0].start).unwrap(), secs(1.0), 1.0));
        assert!(close(it.source_time(r[0].end).unwrap(), secs(2.0), 1.0));
        assert_valid(&p);
    }

    #[test]
    fn lengthening_a_ramp_plays_on_at_its_end_speed() {
        use crate::ops::{Edge, TrimMode};
        let (mut p, seq, m) = project();
        // Source 0..4 of a 20 s file: 100% easing down to 32% at 2 s, then 32% to the end.
        let id = clip(&mut p, seq, m, (0.0, 4.0), 0.0);
        p.set_speed_ramp(seq, id, &[(Time::ZERO, 100.0, Interp::Linear), (secs(2.0), 32.0, Interp::Hold)]).unwrap();
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        let (d0, end0) = (it.duration, it.source_time(it.duration).unwrap());
        assert!((it.speed().unwrap().remap_end_rate() - 0.32).abs() < 1e-6);
        // Lengthen the tail by 2 s: the new part plays at 32%, it doesn't freeze.
        let got = p.trim(seq, id, Edge::Tail, secs(2.0), TrimMode::Normal).unwrap();
        assert_eq!(got, secs(2.0));
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        assert_eq!(it.duration, d0 + secs(2.0));
        let a = it.source_time(d0 + secs(0.5)).unwrap();
        let b = it.source_time(d0 + secs(1.5)).unwrap();
        assert!(close(b - a, secs(0.32), 1.0), "{}", (b - a).secs());
        assert!(close(it.source_time(it.duration).unwrap(), end0 + secs(0.64), 1.0));
        // Source to timeline mapping follows the extension too.
        let s = end0 + secs(0.32);
        let t = local_times_for_source(&it, s);
        assert_eq!(t.len(), 1);
        assert!(close(t[0], d0 + secs(1.0), 1.0), "{:?}", t);
        let r = local_ranges_for_source(&it, TimeRange::new(end0, end0 + secs(0.32)));
        assert_eq!(r.len(), 1);
        assert!(close(r[0].end, d0 + secs(1.0), 1.0));
        // Extending stops where the media runs out (20 s of source at 32%).
        let got = p.trim(seq, id, Edge::Tail, secs(100.0), TrimMode::Normal).unwrap();
        assert!(got < secs(100.0));
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        assert!(close(it.source_time(it.duration).unwrap(), secs(20.0), 40.0), "{}", it.source_time(it.duration).unwrap().secs());
        assert_valid(&p);

        // A ramp that ends on a hold (freeze) stays frozen when lengthened.
        let id2 = clip(&mut p, seq, m, (0.0, 4.0), 200.0);
        p.set_speed_ramp(seq, id2, &[(Time::ZERO, 100.0, Interp::Hold), (secs(1.0), 0.0, Interp::Hold)]).unwrap();
        let it = p.sequence(seq).unwrap().item(id2).unwrap().clone();
        let held = it.source_time(it.duration).unwrap();
        p.trim(seq, id2, Edge::Tail, secs(2.0), TrimMode::Normal).unwrap();
        let it = p.sequence(seq).unwrap().item(id2).unwrap().clone();
        assert_eq!(it.source_time(it.duration).unwrap(), held);
        assert_eq!(it.source_time(it.duration - secs(1.0)).unwrap(), held);
    }

    #[test]
    fn remap_keys_edit_and_clear() {
        let (mut p, seq, m) = project();
        let id = clip(&mut p, seq, m, (2.0, 6.0), 0.0);
        let i = p.add_remap_key(seq, id, secs(1.0)).unwrap();
        assert_eq!(i, 1);
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        assert_eq!(it.speed().unwrap().remap.len(), 3);
        // Nothing moved.
        assert_eq!(it.source_time(secs(1.0)), Some(secs(3.0)));
        // Slow the first segment to 50%: it now takes 2 s, the clip grows by 1 s.
        p.set_remap_segment_speed(seq, id, 0, 50.0, true).unwrap();
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        assert_eq!(it.duration, secs(5.0));
        assert_eq!(it.source_time(secs(2.0)), Some(secs(3.0)));
        assert_eq!(it.source_time(secs(5.0)), Some(secs(6.0)));
        // Reverse plays the curve backwards.
        p.reverse_item(seq, id).unwrap();
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        assert_eq!(it.source_time(Time::ZERO), Some(secs(6.0)));
        assert_eq!(it.source_time(secs(5.0)), Some(secs(2.0)));
        // Clearing leaves a constant reversed speed over the same source.
        p.clear_remap(seq, id).unwrap();
        let it = p.sequence(seq).unwrap().item(id).unwrap().clone();
        let sp = it.speed().unwrap();
        assert!(sp.remap.is_empty() && sp.reverse);
        assert!((sp.rate - 0.8).abs() < 1e-9);
        assert_eq!(it.source_time(Time::ZERO), Some(secs(6.0)));
        assert_valid(&p);
    }
}
