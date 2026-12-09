//! Helpers the ops files share: error shorthands, transition housekeeping, copying items with
//! fresh ids, track lookup, and keeping sequence markers and captions in step with ripples.

use crate::ids::*;
use crate::project::IdCounter;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::EditError;
use std::collections::HashMap;

pub(crate) fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

pub(crate) fn invalid(msg: impl Into<String>) -> EditError {
    EditError::Invalid(msg.into())
}

/// True when an item on a sorted, non-overlapping track starts or ends exactly at `at`.
pub(crate) fn on_edge(items: &[Item], at: Time) -> bool {
    let i = items.partition_point(|it| it.start < at);
    (i < items.len() && items[i].start == at) || (i > 0 && items[i - 1].end() == at)
}

/// Keep transitions sorted, one per point, with a real length, and only where an item edge is.
pub(crate) fn tidy_transitions(t: &mut Track) {
    let items = &t.items;
    t.transitions.retain(|x| x.duration > Time::ZERO && on_edge(items, x.at));
    t.transitions.sort_by_key(|x| x.at);
    t.transitions.dedup_by_key(|x| x.at);
}

/// Call after item edges moved, with (old, new) edge positions. A transition at an old edge
/// that no item touches any more follows the edge; one on a cut a neighbour still owns stays
/// with the neighbour. Every transition is judged by where it was before, so a transition is
/// never moved twice.
pub(crate) fn follow_edges(t: &mut Track, moves: &[(Time, Time)]) {
    let items = &t.items;
    for x in &mut t.transitions {
        if on_edge(items, x.at) {
            continue;
        }
        if let Some(&(_, new)) = moves.iter().find(|(old, _)| *old == x.at) {
            x.at = new;
        }
    }
    tidy_transitions(t);
}

/// Copies items and transitions with fresh ids. Links and groups are remapped consistently, so
/// copies of linked items are linked to each other and not to the originals.
#[derive(Default)]
pub(crate) struct Fresh {
    links: HashMap<LinkId, LinkId>,
    groups: HashMap<GroupId, GroupId>,
}

impl Fresh {
    pub fn item(&mut self, it: &Item, ids: &IdCounter) -> Item {
        let mut c = it.clone();
        c.id = ids.next();
        for e in &mut c.effects {
            e.id = ids.next();
        }
        if let ItemKind::Generator(g) = &mut c.kind {
            g.id = ids.next();
        }
        for m in &mut c.markers {
            m.id = ids.next();
        }
        c.link = c.link.map(|l| *self.links.entry(l).or_insert_with(|| ids.next()));
        c.group = c.group.map(|g| *self.groups.entry(g).or_insert_with(|| ids.next()));
        c
    }

    pub fn transition(&self, x: &Transition, ids: &IdCounter) -> Transition {
        Transition { id: ids.next(), ..x.clone() }
    }
}

pub(crate) fn tracks_of(s: &Sequence, kind: TrackKind) -> &Vec<Track> {
    match kind {
        TrackKind::Video => &s.video_tracks,
        TrackKind::Audio => &s.audio_tracks,
    }
}

pub(crate) fn tracks_of_mut(s: &mut Sequence, kind: TrackKind) -> &mut Vec<Track> {
    match kind {
        TrackKind::Video => &mut s.video_tracks,
        TrackKind::Audio => &mut s.audio_tracks,
    }
}

/// Material inserted at `at` for `d`: sequence markers and caption cues from `at` on move later.
/// A cue that spans `at` stays on screen over the new material and its later words move.
pub(crate) fn shift_extras(s: &mut Sequence, at: Time, d: Time) {
    for m in &mut s.markers {
        if m.time >= at {
            m.time += d;
        }
    }
    for c in &mut s.captions {
        for q in &mut c.cues {
            if q.start >= at {
                q.start += d;
                q.end += d;
            } else if q.end > at {
                q.end += d;
            } else {
                continue;
            }
            for w in &mut q.words {
                if w.start >= at {
                    w.start += d;
                    w.end += d;
                }
            }
        }
    }
}

/// `range` was cut out of the sequence: markers inside it go, later ones move back, and caption
/// cues are cut the same way the picture was.
pub(crate) fn delete_extras(s: &mut Sequence, range: TimeRange) {
    let d = range.duration();
    s.markers.retain(|m| !range.contains(m.time));
    for m in &mut s.markers {
        if m.time >= range.end {
            m.time -= d;
        }
    }
    for c in &mut s.captions {
        ripple_cues(&mut c.cues, range);
    }
}

/// `range` was trimmed off a clip and everything after it moved back: caption cues are cut the
/// same way the picture was, and markers inside the range land on the new edit (a trim never
/// deletes a marker).
pub(crate) fn trim_extras(s: &mut Sequence, range: TimeRange) {
    for m in &mut s.markers {
        m.time = ripple_time(m.time, range);
    }
    for c in &mut s.captions {
        ripple_cues(&mut c.cues, range);
    }
}

/// Map a time through a ripple delete of `r`: inside collapses to `r.start`, after moves back.
pub(crate) fn ripple_time(t: Time, r: TimeRange) -> Time {
    if t <= r.start {
        t
    } else if t >= r.end {
        t - r.duration()
    } else {
        r.start
    }
}

/// Cut `r` out of a cue list. Cues inside go, cues across the edges get shorter, later cues
/// move back. Words inside the range are dropped; when a cue's text was its words, the text is
/// rebuilt from the words left.
pub(crate) fn ripple_cues(cues: &mut Vec<Cue>, r: TimeRange) {
    if r.is_empty() {
        return;
    }
    for q in cues.iter_mut() {
        let text_from_words = !q.words.is_empty() && crate::ops::text_matches_words(&q.text, &q.words);
        let before = q.words.len();
        q.start = ripple_time(q.start, r);
        q.end = ripple_time(q.end, r);
        q.words.retain(|w| !(w.start >= r.start && w.end <= r.end));
        for w in &mut q.words {
            w.start = ripple_time(w.start, r);
            w.end = ripple_time(w.end, r);
        }
        if text_from_words && q.words.len() != before {
            let width = crate::ops::longest_line(&q.text);
            q.text = crate::ops::wrap_words(&q.words, width);
        }
    }
    cues.retain(|q| q.end > q.start && !q.text.trim().is_empty());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u64, start: f64, dur: f64) -> Item {
        Item {
            id: ItemId(id),
            name: String::new(),
            start: Time::from_secs(start),
            duration: Time::from_secs(dur),
            kind: ItemKind::Adjustment,
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Default::default(),
            markers: vec![],
        }
    }

    fn x(id: u64, at: f64) -> Transition {
        Transition {
            id: TransitionId(id),
            kind: "razor.transition.cross_dissolve".into(),
            at: Time::from_secs(at),
            duration: Time::from_secs(1.0),
            align: TransitionAlign::Center,
            params: Default::default(),
        }
    }

    #[test]
    fn edges_and_following() {
        let mut t = Track::new(TrackId(1), TrackKind::Video, "V1");
        t.items = vec![item(1, 0.0, 5.0), item(2, 5.0, 5.0), item(3, 12.0, 3.0)];
        assert!(on_edge(&t.items, Time::from_secs(5.0)));
        assert!(on_edge(&t.items, Time::from_secs(10.0)));
        assert!(on_edge(&t.items, Time::from_secs(15.0)));
        assert!(!on_edge(&t.items, Time::from_secs(11.0)));
        t.transitions = vec![x(10, 5.0), x(11, 15.0), x(12, 11.0), x(13, 5.0)];
        tidy_transitions(&mut t);
        assert_eq!(t.transitions.iter().map(|x| x.id.0).collect::<Vec<_>>(), vec![10, 11]);
        // Item 3's tail moves from 15 to 14: its fade-out follows.
        t.items[2].duration = Time::from_secs(2.0);
        follow_edges(&mut t, &[(Time::from_secs(15.0), Time::from_secs(14.0))]);
        assert_eq!(t.transitions[1].at, Time::from_secs(14.0));
        // Item 1's tail moves back but item 2 still starts at 5: the dissolve stays with item 2.
        t.items[0].duration = Time::from_secs(4.0);
        follow_edges(&mut t, &[(Time::from_secs(5.0), Time::from_secs(4.0))]);
        assert_eq!(t.transitions[0].at, Time::from_secs(5.0));
    }

    #[test]
    fn cues_ripple() {
        let w = |s: f64, e: f64, t: &str| Word { start: Time::from_secs(s), end: Time::from_secs(e), text: t.into() };
        let mut cues = vec![
            Cue { id: CueId(1), start: Time::from_secs(0.0), end: Time::from_secs(2.0), text: "one two".into(), words: vec![w(0.0, 0.9, "one"), w(1.0, 2.0, "two")] },
            Cue { id: CueId(2), start: Time::from_secs(2.5), end: Time::from_secs(3.0), text: "gone".into(), words: vec![] },
            Cue { id: CueId(3), start: Time::from_secs(4.0), end: Time::from_secs(6.0), text: "late".into(), words: vec![] },
        ];
        ripple_cues(&mut cues, TimeRange::new(Time::from_secs(1.0), Time::from_secs(3.5)));
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "one");
        assert_eq!(cues[0].end, Time::from_secs(1.0));
        assert_eq!(cues[1].start, Time::from_secs(1.5));
        assert_eq!(cues[1].end, Time::from_secs(3.5));
    }
}
