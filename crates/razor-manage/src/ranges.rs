//! Range math for consolidating: which source ranges of each media file the edit reads, merged
//! and widened by handles, then lined up with keyframes for stream copy or with frames for an
//! exact trim.
//!
//! An item reads more than its own length: a transition on its edge reads past the edge (the
//! renderer asks for frames before the item starts and after it ends), speed changes stretch or
//! squeeze the source, reverse and time remapping move around in it, and the last frame shown
//! lasts a whole frame. Everything here is in source time (flicks).

use razor_core::*;
use std::collections::{BTreeSet, HashMap};

/// Item-local times the renderer can ask an item for: `[0, duration]`, widened by transitions
/// on its edges, which read handles.
pub fn local_extent(track: &Track, item: &Item) -> (Time, Time) {
    let (mut lo, mut hi) = (Time::ZERO, item.duration);
    for x in &track.transitions {
        let r = x.range();
        if x.at == item.start && r.start < item.start {
            lo = lo.min(r.start - item.start);
        }
        if x.at == item.end() && r.end > item.end() {
            hi = hi.max(r.end - item.start);
        }
    }
    (lo, hi)
}

/// Source range an item with a speed reads over item-local `[lo, hi]`, plus one source frame.
/// Time remapping is sampled every `step` (eased keys can bend between keys) and at every key.
pub fn speed_extent(source_in: Time, speed: &Speed, duration: Time, lo: Time, hi: Time, step: Time, frame: Time) -> TimeRange {
    let mut ts: Vec<Time> = vec![lo, hi];
    if !speed.remap.is_empty() {
        let step = step.max(Time(1));
        let mut t = lo;
        while t < hi {
            ts.push(t);
            t += step;
        }
        ts.extend(speed.remap.iter().map(|k| k.t).filter(|t| *t >= lo && *t <= hi));
    }
    let src: Vec<Time> = ts.iter().map(|t| speed.map(source_in, *t, duration).max(Time::ZERO)).collect();
    let a = *src.iter().min().unwrap();
    let b = *src.iter().max().unwrap();
    TimeRange::new(a, b + frame)
}

/// Why a piece of media is needed.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Via {
    Clip { seq: SequenceId, item: ItemId },
    /// An angle of a multicam clip used at `item` (every angle stays switchable).
    Angle { seq: SequenceId, item: ItemId, multicam: MulticamId },
    Subclip(SubclipId),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    pub media: MediaId,
    pub range: TimeRange,
    pub via: Via,
}

/// One frame of a media file (a millisecond for sound-only files).
pub fn media_frame(m: &MediaItem) -> Time {
    m.info.video.as_ref().map(|v| v.rate.frame_duration()).filter(|d| *d > Time::ZERO).unwrap_or(Time::from_millis(1))
}

/// `seqs` plus every sequence they nest, at any depth.
pub fn with_nested(p: &Project, seqs: &[SequenceId]) -> BTreeSet<SequenceId> {
    let mut out: BTreeSet<SequenceId> = BTreeSet::new();
    let mut todo: Vec<SequenceId> = seqs.to_vec();
    while let Some(s) = todo.pop() {
        if !out.insert(s) {
            continue;
        }
        if let Some(sq) = p.sequence(s) {
            for it in sq.items() {
                if let ItemKind::Nested { sequence, .. } = it.kind {
                    todo.push(sequence);
                }
            }
        }
    }
    out
}

/// What the items of `seqs` read from each media file. Nested sequences should be in `seqs`
/// (see `with_nested`); their items count whole, whatever part of them the outer clip shows.
/// Subclips of kept media count when `subclips`.
pub fn uses(p: &Project, seqs: &BTreeSet<SequenceId>, subclips: bool) -> Vec<Use> {
    let mut out = Vec::new();
    for s in p.sequences.iter().filter(|s| seqs.contains(&s.id)) {
        let step = s.settings.rate.frame_duration();
        for t in s.tracks() {
            for it in &t.items {
                let (lo, hi) = local_extent(t, it);
                match &it.kind {
                    ItemKind::Media { media, source_in, speed, .. } => {
                        let Some(m) = p.media(*media) else { continue };
                        let r = speed_extent(*source_in, speed, it.duration, lo, hi, step, media_frame(m));
                        out.push(Use { media: *media, range: r, via: Via::Clip { seq: s.id, item: it.id } });
                    }
                    ItemKind::Multicam { multicam, source_in, .. } => {
                        let Some(mc) = p.multicam(*multicam) else { continue };
                        for a in &mc.angles {
                            let Some(m) = p.media(a.media) else { continue };
                            let r = TimeRange::new((*source_in + lo + a.offset).max(Time::ZERO), (*source_in + hi + a.offset + media_frame(m)).min(m.info.duration));
                            if !r.is_empty() {
                                out.push(Use { media: a.media, range: r, via: Via::Angle { seq: s.id, item: it.id, multicam: *multicam } });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if subclips {
        for sc in &p.subclips {
            out.push(Use { media: sc.media, range: sc.range, via: Via::Subclip(sc.id) });
        }
    }
    out
}

/// Uses grouped by media.
pub fn by_media(uses: &[Use]) -> HashMap<MediaId, Vec<Use>> {
    let mut m: HashMap<MediaId, Vec<Use>> = HashMap::new();
    for u in uses {
        m.entry(u.media).or_default().push(u.clone());
    }
    m
}

/// Merge used ranges into the pieces to keep: each widened by `handles`, clamped to the file,
/// and joined with its neighbour when the gap between them is under `join_gap`. `single` keeps
/// one piece from the first used frame to the last (multicam angles need one file).
pub fn merge(ranges: &[TimeRange], len: Time, handles: Time, join_gap: Time, single: bool) -> Vec<TimeRange> {
    let mut rs: Vec<TimeRange> = ranges
        .iter()
        .map(|r| TimeRange::new((r.start - handles).max(Time::ZERO), (r.end + handles).min(len)))
        .filter(|r| !r.is_empty())
        .collect();
    rs.sort_by_key(|r| r.start);
    let mut out: Vec<TimeRange> = Vec::new();
    for r in rs {
        match out.last_mut() {
            Some(l) if single || r.start <= l.end + join_gap => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// The stream copy cut for a needed range: from the last keyframe at or before its start, to
/// the second keyframe after its end (so open-GOP frames shown just before the next keyframe,
/// which decode after it, still come along), or the end of the file.
pub fn gop_cut(need: TimeRange, keyframes: &[Time], len: Time) -> TimeRange {
    let i = keyframes.partition_point(|k| *k <= need.start);
    let start = if i == 0 { Time::ZERO } else { keyframes[i - 1] };
    let j = keyframes.partition_point(|k| *k < need.end);
    let end = keyframes.get(j + 1).copied().unwrap_or(len).min(len);
    TimeRange::new(start.max(Time::ZERO), end.max(need.end.min(len)))
}

/// Snap a needed range onto whole frames (`frames` are frame start times, ascending): from the
/// frame showing at its start to the first frame starting at or after its end.
pub fn frame_cut(need: TimeRange, frames: &[Time], len: Time) -> TimeRange {
    if frames.is_empty() {
        return TimeRange::new(need.start.max(Time::ZERO), need.end.min(len));
    }
    let i = frames.partition_point(|f| *f <= need.start);
    let start = if i == 0 { frames[0].max(Time::ZERO) } else { frames[i - 1] };
    let j = frames.partition_point(|f| *f < need.end);
    let end = frames.get(j).copied().unwrap_or(len).min(len);
    TimeRange::new(start, end.max(start + Time(1)))
}

/// Merge pieces whose cuts touch or overlap: (needed, cut) pairs, sorted by start.
pub fn merge_cuts(mut pieces: Vec<(TimeRange, TimeRange)>) -> Vec<(TimeRange, TimeRange)> {
    pieces.sort_by_key(|p| p.1.start);
    let mut out: Vec<(TimeRange, TimeRange)> = Vec::new();
    for (need, cut) in pieces {
        match out.last_mut() {
            Some((n, c)) if cut.start <= c.end => {
                n.start = n.start.min(need.start);
                n.end = n.end.max(need.end);
                c.end = c.end.max(cut.end);
            }
            _ => out.push((need, cut)),
        }
    }
    out
}

/// Total length of some ranges.
pub fn total(rs: impl IntoIterator<Item = TimeRange>) -> Time {
    rs.into_iter().fold(Time::ZERO, |a, r| a + r.duration())
}

/// Shift a timecode string ("HH:MM:SS:FF", ';' for drop frame keeps its separator) forward by
/// `frames` at `fps` frames per second (nominal). None when it doesn't parse.
pub fn shift_timecode(tc: &str, frames: i64, fps: u32) -> Option<String> {
    let sep = if tc.contains(';') { ';' } else { ':' };
    let parts: Vec<i64> = tc.split([':', ';', '.']).map(|x| x.trim().parse::<i64>()).collect::<Result<_, _>>().ok()?;
    if parts.len() != 4 || fps == 0 {
        return None;
    }
    let fps = fps as i64;
    let total = ((parts[0] * 60 + parts[1]) * 60 + parts[2]) * fps + parts[3] + frames;
    let total = total.rem_euclid(24 * 3600 * fps);
    let (ff, s) = (total % fps, total / fps);
    Some(format!("{:02}:{:02}:{:02}{sep}{:02}", s / 3600, s / 60 % 60, s % 60, ff))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: f64) -> Time {
        Time::from_secs(s)
    }
    fn r(a: f64, b: f64) -> TimeRange {
        TimeRange::new(secs(a), secs(b))
    }
    const F30: Time = Time(705_600_000 / 30);

    #[test]
    fn speed_extents() {
        let normal = Speed::default();
        assert_eq!(speed_extent(secs(2.0), &normal, secs(3.0), Time::ZERO, secs(3.0), F30, F30), TimeRange::new(secs(2.0), secs(5.0) + F30));
        let double = Speed { rate: 2.0, ..Speed::default() };
        assert_eq!(speed_extent(secs(2.0), &double, secs(3.0), Time::ZERO, secs(3.0), F30, F30), TimeRange::new(secs(2.0), secs(8.0) + F30));
        let half = Speed { rate: 0.5, ..Speed::default() };
        // A transition reading half a second of handles on each side.
        assert_eq!(speed_extent(secs(2.0), &half, secs(4.0), secs(-0.5), secs(4.5), F30, F30), TimeRange::new(secs(1.75), secs(4.25) + F30));
        let rev = Speed { rate: 1.0, reverse: true, ..Speed::default() };
        assert_eq!(speed_extent(secs(2.0), &rev, secs(3.0), Time::ZERO, secs(3.0), F30, F30), TimeRange::new(secs(2.0), secs(5.0) + F30));
        let freeze = Speed { rate: 0.0, ..Speed::default() };
        assert_eq!(speed_extent(secs(7.0), &freeze, secs(3.0), Time::ZERO, secs(3.0), F30, F30), TimeRange::new(secs(7.0), secs(7.0) + F30));
        // A ramp that goes forward then back: the far point is a key in the middle.
        let ramp = Speed {
            remap: vec![
                RemapKey { t: Time::ZERO, source: secs(1.0), interp: Interp::Linear },
                RemapKey { t: secs(2.0), source: secs(6.0), interp: Interp::Linear },
                RemapKey { t: secs(4.0), source: secs(3.0), interp: Interp::Linear },
            ],
            ..Speed::default()
        };
        assert_eq!(speed_extent(secs(10.0), &ramp, secs(4.0), Time::ZERO, secs(4.0), F30, F30), TimeRange::new(secs(11.0), secs(16.0) + F30));
        // Reading before the file start clamps to zero.
        assert_eq!(speed_extent(Time::ZERO, &normal, secs(1.0), secs(-0.5), secs(1.0), F30, F30).start, Time::ZERO);
    }

    #[test]
    fn merging_with_handles() {
        let rs = [r(10.0, 12.0), r(2.0, 3.0), r(12.5, 13.0), r(30.0, 31.0)];
        assert_eq!(merge(&rs, secs(31.5), secs(1.0), secs(2.0), false), vec![r(1.0, 4.0), r(9.0, 14.0), r(29.0, 31.5)]);
        // Gap of 5 s between 4 and 9: joined only when the join gap allows it.
        assert_eq!(merge(&rs, secs(31.5), secs(1.0), secs(5.0), false), vec![r(1.0, 14.0), r(29.0, 31.5)]);
        assert_eq!(merge(&rs, secs(31.5), secs(1.0), Time::ZERO, true), vec![r(1.0, 31.5)]);
        assert_eq!(merge(&[r(0.2, 0.5)], secs(10.0), secs(1.0), Time::ZERO, false), vec![r(0.0, 1.5)]);
        assert_eq!(total(merge(&rs, secs(31.5), secs(1.0), secs(2.0), false)), secs(10.5));
    }

    #[test]
    fn keyframe_and_frame_cuts() {
        let keys: Vec<Time> = (0..10).map(|k| secs(k as f64)).collect();
        // Needed 2.5 to 4.2: from keyframe 2, to the second keyframe after 4.2 (6).
        assert_eq!(gop_cut(r(2.5, 4.2), &keys, secs(10.0)), r(2.0, 6.0));
        // Starting exactly on a keyframe keeps it; ending exactly on one still takes the next.
        assert_eq!(gop_cut(r(3.0, 5.0), &keys, secs(10.0)), r(3.0, 6.0));
        assert_eq!(gop_cut(r(8.5, 9.8), &keys, secs(10.0)), r(8.0, 10.0));
        assert_eq!(gop_cut(r(0.5, 1.0), &[], secs(10.0)), r(0.0, 10.0));
        let frames: Vec<Time> = (0..300).map(|k| Time::from_frames(k, Rate::FPS_30)).collect();
        let c = frame_cut(TimeRange::new(secs(1.0) + Time(5), secs(2.0) + Time(5)), &frames, secs(10.0));
        assert_eq!(c, TimeRange::new(secs(1.0), Time::from_frames(61, Rate::FPS_30)));
        assert_eq!(merge_cuts(vec![(r(6.0, 7.0), r(5.0, 9.0)), (r(1.0, 2.0), r(0.0, 5.0)), (r(20.0, 21.0), r(19.0, 22.0))]), vec![(r(1.0, 7.0), r(0.0, 9.0)), (r(20.0, 21.0), r(19.0, 22.0))]);
    }

    #[test]
    fn timecodes_shift() {
        assert_eq!(shift_timecode("01:00:00:00", 30 * 61 + 5, 30).as_deref(), Some("01:01:01:05"));
        assert_eq!(shift_timecode("00:59:59;29", 1, 30).as_deref(), Some("01:00:00;00"));
        assert_eq!(shift_timecode("bad", 1, 30), None);
    }

    #[test]
    fn transitions_widen_the_local_extent() {
        let p = Project::new("t");
        let s = p.active_sequence.unwrap();
        let v1 = p.seq(s).unwrap().video_tracks[0].id;
        let mut t = p.seq(s).unwrap().track(v1).unwrap().clone();
        let mk = |p: &Project, at: f64, len: f64| Item {
            id: p.alloc(),
            name: "c".into(),
            start: secs(at),
            duration: secs(len),
            kind: ItemKind::Adjustment,
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        };
        t.items = vec![mk(&p, 0.0, 4.0), mk(&p, 4.0, 3.0)];
        t.transitions = vec![Transition { id: p.alloc(), kind: "razor.transition.cross_dissolve".into(), at: secs(4.0), duration: secs(1.0), align: TransitionAlign::Center, params: Default::default() }];
        assert_eq!(local_extent(&t, &t.items[0]), (Time::ZERO, secs(4.5)));
        assert_eq!(local_extent(&t, &t.items[1]), (secs(-0.5), secs(3.0)));
        t.transitions[0].align = TransitionAlign::StartAtCut;
        assert_eq!(local_extent(&t, &t.items[0]), (Time::ZERO, secs(5.0)));
        assert_eq!(local_extent(&t, &t.items[1]), (Time::ZERO, secs(3.0)));
    }
}
