//! Beat grids: beat times, bar starts and tempo, as beat detection hands them over.

use razor_core::{Item, Time};
use serde::{Deserialize, Serialize};

fn four() -> u32 {
    4
}

/// Beats of a piece of music. Times are in whatever clock the caller uses (the song's source
/// time for remix, timeline time for cutting to the beat); `BeatGrid::on_timeline` converts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BeatGrid {
    /// Beat times, ascending.
    #[serde(default)]
    pub beats: Vec<Time>,
    /// Bar starts. Empty = every `beats_per_bar`th beat from the first beat.
    #[serde(default)]
    pub downbeats: Vec<Time>,
    /// Tempo in beats per minute; 0 = work it out from the beats. With no beats at all, a
    /// tempo alone gives a grid starting at 0.
    #[serde(default)]
    pub bpm: f64,
    #[serde(default = "four")]
    pub beats_per_bar: u32,
}

impl Default for BeatGrid {
    fn default() -> Self {
        BeatGrid { beats: Vec::new(), downbeats: Vec::new(), bpm: 0.0, beats_per_bar: 4 }
    }
}

impl BeatGrid {
    pub fn new(beats: Vec<Time>, downbeats: Vec<Time>, bpm: f64) -> BeatGrid {
        BeatGrid { beats, downbeats, bpm, beats_per_bar: 4 }
    }

    /// A steady grid: beats every 60/bpm seconds from `first` until `end` (at most 10 million
    /// beats, so an open-ended `end` can't run away).
    pub fn steady(bpm: f64, first: Time, end: Time, beats_per_bar: u32) -> BeatGrid {
        let mut beats = Vec::new();
        if bpm > 0.0 && bpm.is_finite() {
            let step = 60.0 / bpm;
            let mut k = 0i64;
            while k < 10_000_000 {
                let t = first + Time::from_secs(step * k as f64);
                if t >= end {
                    break;
                }
                beats.push(t);
                k += 1;
            }
        }
        BeatGrid { beats, downbeats: Vec::new(), bpm, beats_per_bar: beats_per_bar.max(1) }
    }

    fn bpb(&self) -> usize {
        self.beats_per_bar.max(1) as usize
    }

    /// Beats sorted, deduplicated, with negatives dropped; synthesized from `bpm` when there
    /// are none (up to `end`).
    pub fn clean_beats(&self, end: Time) -> Vec<Time> {
        let mut b: Vec<Time> = self.beats.iter().copied().filter(|t| *t >= Time::ZERO && *t < end).collect();
        b.sort();
        b.dedup();
        if b.is_empty() && self.bpm > 0.0 {
            return BeatGrid::steady(self.bpm, Time::ZERO, end, self.beats_per_bar).beats;
        }
        b
    }

    /// Typical beat length: the median spacing of the beats, else 60/bpm. None with neither.
    pub fn beat_len(&self) -> Option<Time> {
        let mut b = self.beats.clone();
        b.sort();
        b.dedup();
        if b.len() >= 3 {
            let mut d: Vec<i64> = b.windows(2).map(|w| (w[1] - w[0]).0).collect();
            d.sort();
            let med = d[d.len() / 2];
            if med > 0 {
                return Some(Time(med));
            }
        }
        (self.bpm > 0.0).then(|| Time::from_secs(60.0 / self.bpm))
    }

    /// Bar starts before `end`: the downbeats when given, else every `beats_per_bar`th beat.
    pub fn bars(&self, end: Time) -> Vec<Time> {
        let mut d: Vec<Time> = self.downbeats.iter().copied().filter(|t| *t >= Time::ZERO && *t < end).collect();
        d.sort();
        d.dedup();
        if !d.is_empty() {
            return d;
        }
        self.clean_beats(end).into_iter().step_by(self.bpb()).collect()
    }

    /// The same grid seen through a timeline item playing the music (speed, reverse and
    /// ramps included). Beats the item doesn't show are dropped.
    pub fn on_timeline(&self, item: &Item) -> BeatGrid {
        let rate = item.speed().map(|s| s.rate.abs()).filter(|r| *r > 0.0).unwrap_or(1.0);
        BeatGrid {
            beats: crate::ranges::source_times_to_timeline(item, &self.beats),
            downbeats: crate::ranges::source_times_to_timeline(item, &self.downbeats),
            bpm: self.bpm * rate,
            beats_per_bar: self.beats_per_bar,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranges::tests::{media_item, s};
    use razor_core::Speed;

    #[test]
    fn steady_grid_and_bars() {
        let g = BeatGrid::steady(120.0, s(0.25), s(4.0), 4);
        assert_eq!(g.beats.len(), 8);
        assert_eq!(g.beats[1], s(0.75));
        assert_eq!(g.beat_len(), Some(s(0.5)));
        assert_eq!(g.bars(s(10.0)), vec![s(0.25), s(2.25)]);
        let explicit = BeatGrid { downbeats: vec![s(3.0), s(1.0), s(1.0), s(-1.0)], ..g.clone() };
        assert_eq!(explicit.bars(s(10.0)), vec![s(1.0), s(3.0)]);
    }

    #[test]
    fn tempo_only_and_empty() {
        let g = BeatGrid { bpm: 60.0, ..Default::default() };
        assert_eq!(g.clean_beats(s(3.0)), vec![s(0.0), s(1.0), s(2.0)]);
        assert_eq!(g.beat_len(), Some(s(1.0)));
        let none = BeatGrid::default();
        assert_eq!(none.beat_len(), None);
        assert!(none.bars(s(10.0)).is_empty());
    }

    #[test]
    fn grid_through_an_item() {
        let g = BeatGrid::steady(60.0, s(0.0), s(20.0), 4);
        // Item plays source 5..15 at double speed from timeline 100.
        let it = media_item(100.0, 5.0, 5.0, Speed { rate: 2.0, ..Speed::default() });
        let t = g.on_timeline(&it);
        assert_eq!(t.beats.first(), Some(&s(100.0)));
        assert_eq!(t.beats.len(), 11);
        assert_eq!(t.beats[1], s(100.5));
        assert_eq!(t.bpm, 120.0);
    }
}
