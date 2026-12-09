//! Project invariants. Every op leaves a project that passes `Project::validate`; the
//! randomized test in `tests/fuzz_ops.rs` runs hundreds of random edits and checks it after
//! each one. Load a file, validate it, and refuse to edit (or repair) when it fails.
//!
//! What it checks:
//! - ids are unique per kind and all below the id counter (so new ids never collide)
//! - items on a track are sorted by start, never overlap, start at or after zero, last a while
//! - item kinds match track kinds; media, nested sequences, multicams and angles exist
//! - nested sequences never contain themselves, however deep
//! - transitions sit on a cut or an item edge, one per point, with a real length
//! - items sharing a link are on different tracks of one sequence
//! - speed values are sane and remap keys are in time order
//! - markers and caption cues are in order, cues never overlap
//! - bins, subclips and multicam angles point at things that exist
//! - auditions: take ids unique, takes fit the item's track and point at real sources
//! - keyword and rated ranges sit inside their media; same keyword ranges never overlap, rated
//!   ranges of one file never overlap
//! - effect presets: unique names, registered effects of the preset's domain
//! - track folders and groups: real tracks, one folder and one group per track, no loops
//! - audio roles: only on audio tracks and items, custom roles and subroles are declared
//!
//! Entries keyed by an item (auditions, item roles) may outlive the item: older ops delete
//! items without knowing about them. A stale entry is ignored by every reader and dropped by
//! `Project::prune_stale`; it never makes a project invalid.

use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::Time;
use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::hash::{BuildHasherDefault, Hasher};

pub(crate) struct Check<'a> {
    errs: &'a mut Vec<String>,
    seen: HashSet<(&'static str, u64), BuildHasherDefault<IdHasher>>,
    high: u64,
}

/// "sequence S track T item c12 (Name)", for messages.
struct ItemName<'a>(&'a str, &'a Item);

impl Display for ItemName<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} item {} ({})", self.0, self.1.id, self.1.name)
    }
}

/// A multiply-rotate hasher for the id set: ids are small trusted integers, and the default
/// SipHash was most of `validate`'s time on a long timeline.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}

impl Check<'_> {
    pub(crate) fn id(&mut self, kind: &'static str, v: u64, ctx: impl Display) {
        if v >= self.high {
            self.errs.push(format!("{ctx}: {kind} id {v} is not below the id counter {}", self.high));
        }
        if !self.seen.insert((kind, v)) {
            self.errs.push(format!("{ctx}: duplicate {kind} id {v}"));
        }
    }
    pub(crate) fn err(&mut self, msg: String) {
        self.errs.push(msg);
    }
}

impl Project {
    /// Check every invariant. Returns all problems found, not just the first.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();
        let mut c = Check { errs: &mut errs, seen: HashSet::default(), high: self.ids().peek() };

        // Bins (normal and smart share one id space).
        for b in &self.bins {
            c.id("bin", b.id.0, format!("bin {}", b.name));
        }
        for b in &self.smart_bins {
            c.id("bin", b.id.0, format!("smart bin {}", b.name));
        }
        let bin_ids: HashSet<BinId> = self.bins.iter().map(|b| b.id).collect();
        for b in &self.bins {
            if let Some(p) = b.parent {
                if !bin_ids.contains(&p) {
                    c.err(format!("bin {} has a missing parent {p}", b.name));
                }
            }
            // Walk up: a cycle never reaches the top.
            let mut cur = b.parent;
            let mut steps = 0;
            while let Some(p) = cur {
                steps += 1;
                if p == b.id || steps > self.bins.len() {
                    c.err(format!("bin {} is inside itself", b.name));
                    break;
                }
                cur = self.bins.iter().find(|x| x.id == p).and_then(|x| x.parent);
            }
        }

        // Media.
        for m in &self.media {
            c.id("media", m.id.0, format!("media {}", m.name));
            if let Some(b) = m.bin {
                if !bin_ids.contains(&b) {
                    c.err(format!("media {} is in a missing bin {b}", m.name));
                }
            }
            if m.info.duration <= Time::ZERO {
                c.err(format!("media {} has no length", m.name));
            }
            for k in &m.markers {
                c.id("marker", k.id.0, format!("media {} marker", m.name));
            }
        }
        for s in &self.subclips {
            c.id("subclip", s.id.0, format!("subclip {}", s.name));
            match self.media(s.media) {
                None => c.err(format!("subclip {} points at missing media {}", s.name, s.media)),
                Some(m) => {
                    if s.range.is_empty() || s.range.start < Time::ZERO || s.range.end > m.info.duration {
                        c.err(format!("subclip {} range is outside its media", s.name));
                    }
                }
            }
            if let Some(b) = s.bin {
                if !bin_ids.contains(&b) {
                    c.err(format!("subclip {} is in a missing bin {b}", s.name));
                }
            }
        }

        // Multicams.
        for mc in &self.multicams {
            c.id("multicam", mc.id.0, format!("multicam {}", mc.name));
            if mc.angles.is_empty() {
                c.err(format!("multicam {} has no angles", mc.name));
            }
            if mc.duration <= Time::ZERO {
                c.err(format!("multicam {} has no length", mc.name));
            }
            for a in &mc.angles {
                if self.media(a.media).is_none() {
                    c.err(format!("multicam {} angle {} points at missing media", mc.name, a.name));
                }
            }
        }

        // Sequences.
        if let Some(a) = self.active_sequence {
            if self.sequence(a).is_none() {
                c.err(format!("active sequence {a} is missing"));
            }
        }
        let mut link_seq: HashMap<LinkId, SequenceId> = HashMap::new();
        for s in &self.sequences {
            c.id("sequence", s.id.0, format!("sequence {}", s.name));
            self.validate_sequence(s, &mut c, &mut link_seq);
            self.validate_auditions(s, &mut c);
            self.validate_track_folders(s, &mut c);
            self.validate_roles_in(s, &mut c);
        }
        self.validate_keywords(&mut c);
        self.validate_presets(&mut c);
        self.validate_role_defs(&mut c);

        // Nesting never loops.
        for s in &self.sequences {
            if self.nests_itself(s.id) {
                c.err(format!("sequence {} contains itself", s.name));
            }
        }

        if errs.is_empty() { Ok(()) } else { Err(errs) }
    }

    fn validate_sequence(&self, s: &Sequence, c: &mut Check, link_seq: &mut HashMap<LinkId, SequenceId>) {
        let sn = &s.name;
        if let (Some(i), Some(o)) = (s.mark_in, s.mark_out) {
            if o < i {
                c.err(format!("sequence {sn}: out mark before in mark"));
            }
        }
        for e in &s.master_effects {
            c.id("effect", e.id.0, format!("sequence {sn} master"));
        }
        for w in s.markers.windows(2) {
            if w[1].time < w[0].time {
                c.err(format!("sequence {sn}: markers out of order"));
            }
        }
        for m in &s.markers {
            c.id("marker", m.id.0, format!("sequence {sn} marker"));
        }
        for t in &s.video_tracks {
            if t.kind != TrackKind::Video {
                c.err(format!("sequence {sn}: track {} is in the video list but isn't video", t.name));
            }
        }
        for t in &s.audio_tracks {
            if t.kind != TrackKind::Audio {
                c.err(format!("sequence {sn}: track {} is in the audio list but isn't audio", t.name));
            }
        }
        let mut link_tracks: HashMap<LinkId, Vec<TrackId>> = HashMap::new();
        for t in s.tracks() {
            let tn = format!("sequence {sn} track {}", t.name);
            c.id("track", t.id.0, &tn);
            for e in &t.effects {
                c.id("effect", e.id.0, &tn);
            }
            for (i, it) in t.items.iter().enumerate() {
                // Formatted only when a message needs it.
                let iname = ItemName(&tn, it);
                c.id("item", it.id.0, &iname);
                if it.duration <= Time::ZERO {
                    c.err(format!("{iname}: no length"));
                }
                if it.start < Time::ZERO {
                    c.err(format!("{iname}: starts before zero"));
                }
                if let Some(n) = t.items.get(i + 1) {
                    if n.start < it.start {
                        c.err(format!("{iname}: items out of order"));
                    } else if n.start < it.end() {
                        c.err(format!("{iname}: overlaps {}", n.id));
                    }
                }
                if !crate::ops::item_fits_track(it, t.kind) {
                    c.err(format!("{iname}: doesn't belong on a {:?} track", t.kind));
                }
                self.validate_item_refs(s, it, t.kind, &iname, c);
                for e in &it.effects {
                    c.id("effect", e.id.0, &iname);
                }
                if let ItemKind::Generator(g) = &it.kind {
                    c.id("effect", g.id.0, &iname);
                }
                for m in &it.markers {
                    c.id("marker", m.id.0, &iname);
                }
                if let Some(l) = it.link {
                    link_tracks.entry(l).or_default().push(t.id);
                }
            }
            for (i, x) in t.transitions.iter().enumerate() {
                c.id("transition", x.id.0, &tn);
                if x.duration <= Time::ZERO {
                    c.err(format!("{tn}: transition {} has no length", x.id));
                }
                if !crate::ops::common::on_edge(&t.items, x.at) {
                    c.err(format!("{tn}: transition {} at {} isn't on a cut or clip edge", x.id, x.at));
                }
                if let Some(n) = t.transitions.get(i + 1) {
                    if n.at <= x.at {
                        c.err(format!("{tn}: transitions out of order or doubled at {}", n.at));
                    }
                }
            }
        }
        for (l, tracks) in link_tracks {
            let mut uniq = tracks.clone();
            uniq.sort();
            uniq.dedup();
            if uniq.len() != tracks.len() {
                c.err(format!("sequence {sn}: link {l} has two items on one track"));
            }
            if let Some(other) = link_seq.insert(l, s.id) {
                if other != s.id {
                    c.err(format!("link {l} is used in two sequences"));
                }
            }
        }
        for ct in &s.captions {
            let cn = format!("sequence {sn} captions {}", ct.name);
            c.id("caption track", ct.id.0, &cn);
            for (i, q) in ct.cues.iter().enumerate() {
                c.id("cue", q.id.0, &cn);
                if q.end <= q.start {
                    c.err(format!("{cn}: cue {} has no length", q.id));
                }
                if q.start < Time::ZERO {
                    c.err(format!("{cn}: cue {} starts before zero", q.id));
                }
                if let Some(n) = ct.cues.get(i + 1) {
                    if n.start < q.end {
                        c.err(format!("{cn}: cue {} overlaps {}", q.id, n.id));
                    }
                }
            }
        }
    }

    pub(crate) fn validate_item_refs(&self, s: &Sequence, it: &Item, track: TrackKind, iname: &dyn Display, c: &mut Check) {
        if let Some(sp) = it.speed() {
            if !sp.rate.is_finite() || sp.rate < 0.0 {
                c.err(format!("{iname}: bad speed {}", sp.rate));
            }
            for w in sp.remap.windows(2) {
                if w[1].t <= w[0].t {
                    c.err(format!("{iname}: time remap keys out of order"));
                }
            }
        }
        match &it.kind {
            ItemKind::Media { media, stream, source_in, .. } => match self.media(*media) {
                None => c.err(format!("{iname}: missing media {media}")),
                Some(m) => {
                    if *source_in < Time::ZERO {
                        c.err(format!("{iname}: source in before the file starts"));
                    }
                    match stream {
                        Stream::Video if m.info.video.is_none() => c.err(format!("{iname}: {} has no picture", m.name)),
                        Stream::Audio { index } if !m.info.audio.iter().any(|a| a.stream_index == *index) => {
                            c.err(format!("{iname}: {} has no audio stream {index}", m.name))
                        }
                        _ => {}
                    }
                }
            },
            ItemKind::Nested { sequence, .. } => {
                if *sequence == s.id {
                    c.err(format!("{iname}: a sequence can't hold itself"));
                } else if self.sequence(*sequence).is_none() {
                    c.err(format!("{iname}: missing nested sequence {sequence}"));
                }
            }
            ItemKind::Multicam { multicam, angle, audio_angle, .. } => match self.multicam(*multicam) {
                None => c.err(format!("{iname}: missing multicam {multicam}")),
                Some(mc) => {
                    let n = mc.angles.len() as u32;
                    if *angle >= n || audio_angle.map(|a| a >= n).unwrap_or(false) {
                        c.err(format!("{iname}: angle out of range"));
                    }
                }
            },
            ItemKind::Generator(g) => {
                let ok = crate::registry::get(&g.kind).map(|d| d.kind == crate::registry::EffectKind::Generator).unwrap_or(false);
                if !ok {
                    c.err(format!("{iname}: {} isn't a registered generator", g.kind));
                }
            }
            _ => {}
        }
        let _ = track;
    }

    /// True when `seq` contains itself through nested items, at any depth.
    pub fn nests_itself(&self, seq: SequenceId) -> bool {
        self.contains_sequence(seq, seq)
    }

    /// True when `outer` uses `inner` somewhere inside it (directly or deeper).
    pub fn contains_sequence(&self, outer: SequenceId, inner: SequenceId) -> bool {
        let mut stack = vec![outer];
        let mut seen = HashSet::new();
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            let Some(s) = self.sequence(id) else { continue };
            for it in s.items() {
                if let ItemKind::Nested { sequence, .. } = &it.kind {
                    if *sequence == inner {
                        return true;
                    }
                    stack.push(*sequence);
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Label;
    use crate::ops::PlaceMode;
    use crate::testutil::*;

    #[test]
    fn fresh_and_edited_projects_pass() {
        let (mut p, seq, mid) = project();
        assert_eq!(p.validate(), Ok(()));
        let (v1, a1) = {
            let s = p.sequence(seq).unwrap();
            (s.video_tracks[0].id, s.audio_tracks[0].id)
        };
        p.add_clip(seq, mid, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        p.split_at(seq, &[], Time::from_secs(4.0)).unwrap();
        assert_eq!(p.validate(), Ok(()));
    }

    #[test]
    fn catches_broken_projects() {
        let (mut p, seq, mid) = project();
        let (v1, a1) = {
            let s = p.sequence(seq).unwrap();
            (s.video_tracks[0].id, s.audio_tracks[0].id)
        };
        p.add_clip(seq, mid, Some(crate::TimeRange::at(Time::ZERO, Time::from_secs(4.0))), Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, mid, Some(crate::TimeRange::at(Time::ZERO, Time::from_secs(4.0))), Time::from_secs(4.0), Some(v1), None, PlaceMode::Overwrite).unwrap();

        // Overlap.
        let mut bad = p.clone();
        bad.sequence_mut(seq).unwrap().video_tracks[0].items[1].start = Time::from_secs(3.0);
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("overlaps")));

        // Audio item on a video track.
        let mut bad = p.clone();
        let a = bad.sequence_mut(seq).unwrap().audio_tracks[0].items.remove(0);
        bad.sequence_mut(seq).unwrap().video_tracks[1].items.push(a);
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("doesn't belong")));

        // Dangling transition.
        let mut bad = p.clone();
        let xid = bad.alloc();
        bad.sequence_mut(seq).unwrap().video_tracks[0].transitions.push(Transition {
            id: xid,
            kind: "razor.transition.cross_dissolve".into(),
            at: Time::from_secs(1.0),
            duration: Time::from_secs(1.0),
            align: TransitionAlign::Center,
            params: Default::default(),
        });
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("isn't on a cut")));

        // Two linked items on one track.
        let mut bad = p.clone();
        let l = bad.sequence(seq).unwrap().video_tracks[0].items[0].link;
        bad.sequence_mut(seq).unwrap().video_tracks[0].items[1].link = l;
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("two items on one track")));

        // Duplicate id.
        let mut bad = p.clone();
        let id = bad.sequence(seq).unwrap().video_tracks[0].items[0].id;
        bad.sequence_mut(seq).unwrap().video_tracks[0].items[1].id = id;
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("duplicate item")));

        // Nest loop.
        let mut bad = p.clone();
        let iid = bad.alloc();
        bad.sequence_mut(seq).unwrap().video_tracks[1].items.push(Item {
            id: iid,
            name: "self".into(),
            start: Time::ZERO,
            duration: Time::from_secs(1.0),
            kind: ItemKind::Nested { sequence: seq, source_in: Time::ZERO, speed: Speed::default() },
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        });
        let e = bad.validate().unwrap_err();
        assert!(e.iter().any(|e| e.contains("contains itself")), "{e:?}");
    }
}
