//! Snapping: a sorted set of times (playhead, item edges, markers, in/out) and the nearest one
//! within a pixel tolerance. Built once when a drag starts and reused, so a drag frame never
//! allocates.

use razor_core::Time;

#[derive(Default, Debug, Clone)]
pub struct SnapSet {
    points: Vec<Time>,
}

impl SnapSet {
    pub fn clear(&mut self) {
        self.points.clear();
    }
    pub fn push(&mut self, t: Time) {
        self.points.push(t);
    }
    /// Sort and drop duplicates. Call after the last push.
    pub fn finish(&mut self) {
        self.points.sort_unstable();
        self.points.dedup();
    }
    pub fn len(&self) -> usize {
        self.points.len()
    }
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Closest point to `t`, if it is within `tol`.
    pub fn nearest(&self, t: Time, tol: Time) -> Option<Time> {
        let i = self.points.partition_point(|p| *p < t);
        let mut best: Option<Time> = None;
        for j in [i.wrapping_sub(1), i] {
            if let Some(p) = self.points.get(j) {
                let d = (*p - t).abs();
                if d <= tol && best.map(|b| d < (b - t).abs()).unwrap_or(true) {
                    best = Some(*p);
                }
            }
        }
        best
    }

    /// Several edges move together by `delta` (a clip's head and tail). Returns the delta
    /// nudged so the edge closest to a snap point lands on it, plus where it snapped.
    pub fn snap_delta(&self, edges: &[Time], delta: Time, tol: Time) -> Option<(Time, Time)> {
        let mut best: Option<(Time, Time, Time)> = None; // (distance, new delta, point)
        for e in edges {
            let moved = *e + delta;
            if let Some(p) = self.nearest(moved, tol) {
                let d = (p - moved).abs();
                if best.map(|b| d < b.0).unwrap_or(true) {
                    best = Some((d, delta + (p - moved), p));
                }
            }
        }
        best.map(|b| (b.1, b.2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: f64) -> Time {
        Time::from_secs(v)
    }

    fn set(points: &[f64]) -> SnapSet {
        let mut x = SnapSet::default();
        for p in points {
            x.push(s(*p));
        }
        x.finish();
        x
    }

    #[test]
    fn nearest_within_tolerance() {
        let x = set(&[5.0, 1.0, 3.0, 3.0]);
        assert_eq!(x.len(), 3);
        assert_eq!(x.nearest(s(2.9), s(0.2)), Some(s(3.0)));
        assert_eq!(x.nearest(s(2.0), s(0.2)), None);
        assert_eq!(x.nearest(s(0.0), s(1.0)), Some(s(1.0)));
        assert_eq!(x.nearest(s(9.0), s(5.0)), Some(s(5.0)));
        // Ties and closeness pick the closer side.
        assert_eq!(x.nearest(s(4.1), s(1.0)), Some(s(5.0)));
        assert_eq!(x.nearest(s(3.8), s(2.0)), Some(s(3.0)));
    }

    #[test]
    fn snap_delta_picks_closest_edge() {
        let x = set(&[10.0, 20.0]);
        // A clip 2..6 dragged by +3.9: tail lands at 9.9, snaps to 10.
        let (d, p) = x.snap_delta(&[s(2.0), s(6.0)], s(3.9), s(0.25)).unwrap();
        assert_eq!(p, s(10.0));
        assert_eq!(d, s(4.0));
        // Head lands at 19.8 (tail at 23.8): head snaps to 20.
        let (d, p) = x.snap_delta(&[s(2.0), s(6.0)], s(17.8), s(0.25)).unwrap();
        assert_eq!((d, p), (s(18.0), s(20.0)));
        assert!(x.snap_delta(&[s(2.0)], s(1.0), s(0.25)).is_none());
    }
}
