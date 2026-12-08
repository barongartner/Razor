//! Range sets and the mapping between an item's source time and timeline time.

use razor_core::{Item, Time, TimeRange};

pub use razor_core::ops::smart::normalize_ranges;

/// Total length of a set of ranges (overlaps counted once).
pub fn total(ranges: &[TimeRange]) -> Time {
    normalize_ranges(ranges).iter().fold(Time::ZERO, |a, r| a + r.duration())
}

/// Parts of `within` not covered by `ranges`.
pub fn complement(ranges: &[TimeRange], within: TimeRange) -> Vec<TimeRange> {
    let mut out = Vec::new();
    let mut cur = within.start;
    for r in normalize_ranges(ranges) {
        if r.end <= cur {
            continue;
        }
        if r.start >= within.end {
            break;
        }
        if r.start > cur {
            out.push(TimeRange::new(cur, r.start.min(within.end)));
        }
        cur = cur.max(r.end);
    }
    if cur < within.end {
        out.push(TimeRange::new(cur, within.end));
    }
    out
}

/// `a` with every part covered by `b` taken out.
pub fn subtract(a: &[TimeRange], b: &[TimeRange]) -> Vec<TimeRange> {
    let b = normalize_ranges(b);
    let mut out = Vec::new();
    for r in normalize_ranges(a) {
        let lo = b.partition_point(|x| x.end <= r.start);
        let mut cur = r.start;
        for x in &b[lo..] {
            if x.start >= r.end {
                break;
            }
            if x.start > cur {
                out.push(TimeRange::new(cur, x.start));
            }
            cur = cur.max(x.end);
        }
        if cur < r.end {
            out.push(TimeRange::new(cur, r.end));
        }
    }
    out
}

/// Parts covered by both `a` and `b`.
pub fn intersect(a: &[TimeRange], b: &[TimeRange]) -> Vec<TimeRange> {
    let (a, b) = (normalize_ranges(a), normalize_ranges(b));
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < a.len() && j < b.len() {
        if let Some(x) = a[i].intersect(b[j]) {
            out.push(x);
        }
        if a[i].end < b[j].end { i += 1 } else { j += 1 }
    }
    out
}

/// Source time the item shows across its length: (first, last) ordered low to high.
fn source_span(item: &Item) -> Option<(Time, Time)> {
    let a = item.source_time(Time::ZERO)?;
    let b = item.source_time(item.duration)?;
    Some((a.min(b), a.max(b)))
}

/// Timeline time at which `item` shows source time `t` (speed, reverse and ramps included).
/// None when the item has no source, holds a freeze frame, or never shows `t`.
pub fn source_to_timeline(item: &Item, t: Time) -> Option<Time> {
    let (lo, hi) = source_span(item)?;
    if t < lo || t > hi || lo == hi {
        return None;
    }
    let speed = item.speed().cloned().unwrap_or_default();
    let sin = item.source_in()?;
    if speed.remap.is_empty() {
        let rate = speed.rate.abs();
        if rate <= 0.0 {
            return None;
        }
        let local = if speed.reverse { (sin + item.duration.scale(rate) - t).scale(1.0 / rate) } else { (t - sin).scale(1.0 / rate) };
        return Some(item.start + local.clamp(Time::ZERO, item.duration));
    }
    // Ramps: the mapping is monotone, so bisect.
    let rising = item.source_time(item.duration)? >= item.source_time(Time::ZERO)?;
    let (mut a, mut b) = (Time::ZERO, item.duration);
    while b.0 - a.0 > 1 {
        let m = Time(a.0 + (b.0 - a.0) / 2);
        let s = item.source_time(m)?;
        if (s < t) == rising { a = m } else { b = m }
    }
    Some(item.start + b)
}

/// Source time shown at timeline time `t`, None outside the item.
pub fn timeline_to_source(item: &Item, t: Time) -> Option<Time> {
    if t < item.start || t > item.end() {
        return None;
    }
    item.source_time(t - item.start)
}

/// Timeline range where `item` shows the source range `r` (clipped to what it shows).
pub fn source_range_to_timeline(item: &Item, r: TimeRange) -> Option<TimeRange> {
    let (lo, hi) = source_span(item)?;
    let a = r.start.max(lo);
    let b = r.end.min(hi);
    if b <= a {
        return None;
    }
    let ta = source_to_timeline(item, a)?;
    let tb = source_to_timeline(item, b)?;
    let out = TimeRange::new(ta.min(tb), ta.max(tb));
    (!out.is_empty()).then_some(out)
}

/// Timeline ranges for many source ranges, merged.
pub fn source_ranges_to_timeline(item: &Item, ranges: &[TimeRange]) -> Vec<TimeRange> {
    let v: Vec<TimeRange> = ranges.iter().filter_map(|r| source_range_to_timeline(item, *r)).collect();
    normalize_ranges(&v)
}

/// Source times mapped onto the timeline through `item`, dropping those it doesn't show.
pub fn source_times_to_timeline(item: &Item, times: &[Time]) -> Vec<Time> {
    let mut v: Vec<Time> = times.iter().filter_map(|t| source_to_timeline(item, *t)).collect();
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use razor_core::*;

    pub(crate) fn s(x: f64) -> Time {
        Time::from_secs(x)
    }
    pub(crate) fn r(a: f64, b: f64) -> TimeRange {
        TimeRange::new(s(a), s(b))
    }

    pub(crate) fn media_item(start: f64, dur: f64, source_in: f64, speed: Speed) -> Item {
        Item {
            id: ItemId(1),
            name: "x".into(),
            start: s(start),
            duration: s(dur),
            kind: ItemKind::Media { media: MediaId(9), source_in: s(source_in), speed, stream: Stream::Video },
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        }
    }

    #[test]
    fn set_ops() {
        let a = [r(0.0, 2.0), r(1.0, 3.0), r(5.0, 6.0)];
        assert_eq!(total(&a), s(4.0));
        assert_eq!(complement(&a, r(0.0, 10.0)), vec![r(3.0, 5.0), r(6.0, 10.0)]);
        assert_eq!(complement(&a, r(1.5, 5.5)), vec![r(3.0, 5.0)]);
        assert_eq!(complement(&[], r(1.0, 2.0)), vec![r(1.0, 2.0)]);
        assert_eq!(subtract(&[r(0.0, 10.0)], &[r(2.0, 3.0), r(-1.0, 1.0), r(9.0, 12.0)]), vec![r(1.0, 2.0), r(3.0, 9.0)]);
        assert_eq!(subtract(&[r(0.0, 1.0)], &[r(0.0, 1.0)]), vec![]);
        assert_eq!(intersect(&[r(0.0, 4.0), r(6.0, 8.0)], &[r(3.0, 7.0)]), vec![r(3.0, 4.0), r(6.0, 7.0)]);
    }

    #[test]
    fn mapping_normal_speed() {
        let it = media_item(10.0, 5.0, 2.0, Speed::default());
        assert_eq!(source_to_timeline(&it, s(3.0)), Some(s(11.0)));
        assert_eq!(source_to_timeline(&it, s(1.0)), None);
        assert_eq!(source_to_timeline(&it, s(8.0)), None);
        assert_eq!(timeline_to_source(&it, s(12.0)), Some(s(4.0)));
        assert_eq!(source_range_to_timeline(&it, r(0.0, 3.0)), Some(r(10.0, 11.0)));
        assert_eq!(source_range_to_timeline(&it, r(8.0, 9.0)), None);
        assert_eq!(source_ranges_to_timeline(&it, &[r(3.0, 4.0), r(3.5, 5.0)]), vec![r(11.0, 13.0)]);
    }

    #[test]
    fn mapping_fast_and_reversed() {
        let fast = media_item(0.0, 5.0, 0.0, Speed { rate: 2.0, ..Speed::default() });
        assert_eq!(source_to_timeline(&fast, s(4.0)), Some(s(2.0)));
        let rev = media_item(0.0, 4.0, 10.0, Speed { rate: 1.0, reverse: true, ..Speed::default() });
        // Shows source 14 at the head, 10 at the tail.
        assert_eq!(source_to_timeline(&rev, s(13.0)), Some(s(1.0)));
        assert_eq!(source_range_to_timeline(&rev, r(11.0, 12.0)), Some(r(2.0, 3.0)));
        let frozen = media_item(0.0, 4.0, 10.0, Speed { rate: 0.0, ..Speed::default() });
        assert_eq!(source_to_timeline(&frozen, s(10.0)), None);
    }

    #[test]
    fn mapping_ramp_bisects() {
        let ramp = Speed {
            remap: vec![
                RemapKey { t: s(0.0), source: s(0.0), interp: Default::default() },
                RemapKey { t: s(2.0), source: s(1.0), interp: Default::default() },
                RemapKey { t: s(4.0), source: s(5.0), interp: Default::default() },
            ],
            ..Speed::default()
        };
        let it = media_item(1.0, 4.0, 0.0, ramp);
        let t = source_to_timeline(&it, s(3.0)).unwrap();
        assert!((t.secs() - 4.0).abs() < 1e-6, "{t}");
        let t = source_to_timeline(&it, s(0.5)).unwrap();
        assert!((t.secs() - 2.0).abs() < 1e-6, "{t}");
    }
}
