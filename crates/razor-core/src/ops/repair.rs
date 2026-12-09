//! Repair: make a damaged or hand-edited project pass `validate` again, changing as little as
//! possible and saying what changed. Runs on load (see `load.rs`); also callable on its own.
//!
//! What it fixes, in order:
//! - times so large frame math would overflow (clamped), speeds that aren't sane numbers
//! - ids: the id counter moves above every id in the file, duplicates get fresh ids
//! - bins: missing parents and loops are cut (the bin moves to the top)
//! - media: missing bins cleared; media with no length is marked offline with the length its
//!   clips use, so relinking can re-probe it
//! - subclips and multicam angles that point at missing media go; ranges are clamped
//! - nested sequences that contain themselves: the item that closes the loop goes
//! - tracks in the wrong list move; items that can't be shown (missing media, wrong track kind,
//!   unregistered generator) go; zero-length items go; items before zero are trimmed
//! - items sorted, overlaps trimmed (the later item loses its head), source ranges clamped to
//!   the media
//! - transitions off an edge, doubled or with no length go
//! - links shared on one track are cut; a link used in two sequences gets a new id in the second
//! - markers sorted; caption cues sorted, empty ones dropped, overlaps trimmed
//! - in/out marks swapped when out is before in; a missing active sequence is replaced
//!
//! Whatever `validate` still reports afterwards is returned as `unfixed`.

use super::common::tidy_transitions;
use super::timeline::{item_fits_track, move_head, move_tail};
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Rate, Time, FLICKS_PER_SECOND};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// What `repair` did. Empty `fixed` and `unfixed` means the project was already sound.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RepairReport {
    /// One line per change, in words the UI can show.
    pub fixed: Vec<String>,
    /// `validate` errors that repair couldn't resolve.
    pub unfixed: Vec<String>,
}

impl RepairReport {
    pub fn is_clean(&self) -> bool {
        self.fixed.is_empty() && self.unfixed.is_empty()
    }
}

/// Largest time repair leaves on a timeline (about 11.5 days). Anything past it is damage, and
/// keeping times this size means no sum or speed scale in the frame math can overflow.
pub const REPAIR_TIME_LIMIT: Time = Time(FLICKS_PER_SECOND * 1_000_000);
/// Largest id repair keeps (2^53, the largest integer every JSON reader holds exactly). Larger
/// ids get fresh ones, so the counter can never run out.
pub const ID_LIMIT: u64 = 1 << 53;
/// Fastest speed repair leaves (100,000 percent, the speed ramp limit).
pub const REPAIR_SPEED_LIMIT: f64 = 1000.0;

fn clamp_t(t: &mut Time) -> bool {
    let c = (*t).clamp(-REPAIR_TIME_LIMIT, REPAIR_TIME_LIMIT);
    let changed = c != *t;
    *t = c;
    changed
}

fn clamp_keys(params: &mut std::collections::BTreeMap<String, crate::value::Param>) -> bool {
    let mut n = false;
    for p in params.values_mut() {
        for k in &mut p.keys {
            n |= clamp_t(&mut k.t);
        }
    }
    n
}

impl Project {
    /// Fix every invariant `validate` checks that can be fixed. See the module docs.
    pub fn repair(&mut self) -> RepairReport {
        let mut r = RepairReport::default();
        // Fixes can uncover others (a dropped item frees a link); a few passes settle it.
        for _ in 0..4 {
            let before = r.fixed.len();
            self.repair_pass(&mut r.fixed);
            if r.fixed.len() == before || self.validate().is_ok() {
                break;
            }
        }
        if let Err(e) = self.validate() {
            r.unfixed = e;
        }
        r
    }

    fn repair_pass(&mut self, fixed: &mut Vec<String>) {
        self.repair_numbers(fixed);
        self.repair_ids(fixed);
        self.repair_bins(fixed);
        self.repair_media(fixed);
        self.repair_sequences_list(fixed);
        self.repair_nesting(fixed);
        let ids: Vec<SequenceId> = self.sequences.iter().map(|s| s.id).collect();
        for id in ids {
            self.repair_sequence(id, fixed);
        }
        self.repair_links(fixed);
    }

    /// Clamp times and speeds into the range the frame math is safe for.
    fn repair_numbers(&mut self, fixed: &mut Vec<String>) {
        let mut n = 0usize;
        for m in &mut self.media {
            if m.info.duration > Time::MAX {
                m.info.duration = Time::MAX;
                n += 1;
            }
            for k in &mut m.markers {
                n += clamp_t(&mut k.time) as usize + clamp_t(&mut k.duration) as usize;
            }
        }
        for s in &mut self.subclips {
            n += clamp_t(&mut s.range.start) as usize + clamp_t(&mut s.range.end) as usize;
        }
        for mc in &mut self.multicams {
            n += clamp_t(&mut mc.duration) as usize;
            for a in &mut mc.angles {
                n += clamp_t(&mut a.offset) as usize;
            }
        }
        for s in &mut self.sequences {
            for t in s.mark_in.iter_mut().chain(s.mark_out.iter_mut()) {
                n += clamp_t(t) as usize;
            }
            for k in &mut s.markers {
                n += clamp_t(&mut k.time) as usize + clamp_t(&mut k.duration) as usize;
            }
            for e in &mut s.master_effects {
                n += clamp_keys(&mut e.params) as usize;
            }
            for ct in &mut s.captions {
                for q in &mut ct.cues {
                    n += clamp_t(&mut q.start) as usize + clamp_t(&mut q.end) as usize;
                }
            }
            for t in s.tracks_mut() {
                for e in &mut t.effects {
                    n += clamp_keys(&mut e.params) as usize;
                }
                for x in &mut t.transitions {
                    n += clamp_t(&mut x.at) as usize + clamp_t(&mut x.duration) as usize;
                    n += clamp_keys(&mut x.params) as usize;
                }
                for it in &mut t.items {
                    n += clamp_t(&mut it.start) as usize + clamp_t(&mut it.duration) as usize;
                    if let Some(si) = it.source_in_mut() {
                        n += clamp_t(si) as usize;
                    }
                    for e in &mut it.effects {
                        n += clamp_keys(&mut e.params) as usize;
                    }
                    if let ItemKind::Generator(g) = &mut it.kind {
                        n += clamp_keys(&mut g.params) as usize;
                    }
                    for k in &mut it.markers {
                        n += clamp_t(&mut k.time) as usize + clamp_t(&mut k.duration) as usize;
                    }
                    let name = it.name.clone();
                    if let ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. } = &mut it.kind {
                        if !speed.rate.is_finite() {
                            fixed.push(format!("clip {name}: speed wasn't a number; reset to 100%"));
                            speed.rate = 1.0;
                        } else if speed.rate < 0.0 {
                            fixed.push(format!("clip {name}: negative speed; made it reverse"));
                            speed.rate = -speed.rate;
                            speed.reverse = !speed.reverse;
                        }
                        if speed.rate > REPAIR_SPEED_LIMIT {
                            fixed.push(format!("clip {name}: speed {}x capped at {REPAIR_SPEED_LIMIT}x", speed.rate));
                            speed.rate = REPAIR_SPEED_LIMIT;
                        }
                        for k in &mut speed.remap {
                            n += clamp_t(&mut k.t) as usize + clamp_t(&mut k.source) as usize;
                        }
                        let len = speed.remap.len();
                        speed.remap.sort_by_key(|k| k.t);
                        speed.remap.dedup_by_key(|k| k.t);
                        if speed.remap.len() != len || !speed.remap.windows(2).all(|w| w[0].t < w[1].t) {
                            fixed.push(format!("clip {name}: time remap keys put in order"));
                        }
                    }
                }
            }
        }
        if n > 0 {
            fixed.push(format!("{n} times were impossibly large and were clamped"));
        }
    }

    /// Every id below the counter, no id used twice within its kind.
    fn repair_ids(&mut self, fixed: &mut Vec<String>) {
        // The counter goes above every id in the project first, so fresh ids never collide.
        let high = max_id(self);
        if high >= self.ids().peek() {
            fixed.push(format!("id counter was {}; moved past the highest id in use ({high})", self.ids().peek()));
            self.ids().bump_to(high.saturating_add(1));
        }
        let ids = self.ids().clone();
        let mut seen: HashSet<(&'static str, u64)> = HashSet::new();
        let mut n = 0usize;
        let mut fresh = |kind: &'static str, v: &mut u64| {
            if *v > ID_LIMIT || !seen.insert((kind, *v)) {
                *v = ids.next::<u64>();
                seen.insert((kind, *v));
                n += 1;
            }
        };
        for b in &mut self.bins {
            fresh("bin", &mut b.id.0);
        }
        for b in &mut self.smart_bins {
            fresh("bin", &mut b.id.0);
        }
        for m in &mut self.media {
            fresh("media", &mut m.id.0);
            for k in &mut m.markers {
                fresh("marker", &mut k.id.0);
            }
        }
        for s in &mut self.subclips {
            fresh("subclip", &mut s.id.0);
        }
        for mc in &mut self.multicams {
            fresh("multicam", &mut mc.id.0);
        }
        for s in &mut self.sequences {
            fresh("sequence", &mut s.id.0);
            for e in &mut s.master_effects {
                fresh("effect", &mut e.id.0);
            }
            for k in &mut s.markers {
                fresh("marker", &mut k.id.0);
            }
            for ct in &mut s.captions {
                fresh("caption track", &mut ct.id.0);
                for q in &mut ct.cues {
                    fresh("cue", &mut q.id.0);
                }
            }
            for t in s.tracks_mut() {
                fresh("track", &mut t.id.0);
                for e in &mut t.effects {
                    fresh("effect", &mut e.id.0);
                }
                for x in &mut t.transitions {
                    fresh("transition", &mut x.id.0);
                }
                for it in &mut t.items {
                    fresh("item", &mut it.id.0);
                    for e in &mut it.effects {
                        fresh("effect", &mut e.id.0);
                    }
                    if let ItemKind::Generator(g) = &mut it.kind {
                        fresh("effect", &mut g.id.0);
                    }
                    for k in &mut it.markers {
                        fresh("marker", &mut k.id.0);
                    }
                }
            }
        }
        self.ids().bump_to(ids.peek());
        if n > 0 {
            fixed.push(format!("{n} duplicate or impossible ids were given fresh ones"));
        }
    }

    fn repair_bins(&mut self, fixed: &mut Vec<String>) {
        let ids: HashSet<BinId> = self.bins.iter().map(|b| b.id).collect();
        for b in &mut self.bins {
            if let Some(p) = b.parent {
                if !ids.contains(&p) {
                    fixed.push(format!("bin {}: its parent bin was missing; moved to the top", b.name));
                    b.parent = None;
                }
            }
        }
        // Loops: walk up from each bin; one that comes back to itself moves to the top.
        for i in 0..self.bins.len() {
            let me = self.bins[i].id;
            let mut cur = self.bins[i].parent;
            let mut steps = 0;
            while let Some(p) = cur {
                steps += 1;
                if p == me || steps > self.bins.len() {
                    fixed.push(format!("bin {} was inside itself; moved to the top", self.bins[i].name));
                    self.bins[i].parent = None;
                    break;
                }
                cur = self.bins.iter().find(|x| x.id == p).and_then(|x| x.parent);
            }
        }
        for m in &mut self.media {
            if m.bin.map(|b| !ids.contains(&b)).unwrap_or(false) {
                fixed.push(format!("media {}: its bin was missing; moved to the top", m.name));
                m.bin = None;
            }
        }
        for s in &mut self.subclips {
            if s.bin.map(|b| !ids.contains(&b)).unwrap_or(false) {
                fixed.push(format!("subclip {}: its bin was missing; moved to the top", s.name));
                s.bin = None;
            }
        }
    }

    fn repair_media(&mut self, fixed: &mut Vec<String>) {
        // Media with no length: keep it (the file is still the user's), offline, as long as
        // the clips that use it need.
        for i in 0..self.media.len() {
            if self.media[i].info.duration > Time::ZERO {
                continue;
            }
            let id = self.media[i].id;
            let used = self
                .sequences
                .iter()
                .flat_map(|s| s.items())
                .filter(|it| it.media() == Some(id))
                .map(|it| it.source_in().unwrap_or(Time::ZERO).max(Time::ZERO) + it.source_span())
                .max()
                .unwrap_or(Time::ZERO);
            let m = &mut self.media[i];
            m.info.duration = used.max(Rate::FPS_30.frame_duration());
            m.offline = true;
            fixed.push(format!("media {} had no length; marked offline (relink to re-read it)", m.name));
        }
        let media: HashMap<MediaId, Time> = self.media.iter().map(|m| (m.id, m.info.duration)).collect();
        self.subclips.retain_mut(|s| {
            let Some(&dur) = media.get(&s.media) else {
                fixed.push(format!("subclip {}: its media is missing; removed", s.name));
                return false;
            };
            let r = crate::time::TimeRange::new(s.range.start.max(Time::ZERO), s.range.end.min(dur));
            if r != s.range {
                fixed.push(format!("subclip {}: range clamped to its media", s.name));
                s.range = r;
            }
            if s.range.is_empty() {
                fixed.push(format!("subclip {}: nothing of its media left; removed", s.name));
                return false;
            }
            true
        });
        self.multicams.retain_mut(|mc| {
            let n = mc.angles.len();
            mc.angles.retain(|a| media.contains_key(&a.media));
            if mc.angles.len() != n {
                fixed.push(format!("multicam {}: {} angle(s) with missing media removed", mc.name, n - mc.angles.len()));
            }
            if mc.duration <= Time::ZERO {
                let longest = mc.angles.iter().filter_map(|a| media.get(&a.media).map(|d| *d - a.offset)).filter(|d| *d < REPAIR_TIME_LIMIT).max();
                if let Some(d) = longest.filter(|d| *d > Time::ZERO) {
                    fixed.push(format!("multicam {}: had no length; set from its angles", mc.name));
                    mc.duration = d.min(REPAIR_TIME_LIMIT);
                }
            }
            if mc.angles.is_empty() || mc.duration <= Time::ZERO {
                fixed.push(format!("multicam {}: nothing usable left; removed", mc.name));
                return false;
            }
            true
        });
    }

    fn repair_sequences_list(&mut self, fixed: &mut Vec<String>) {
        if self.sequences.is_empty() {
            let settings = self.settings.default_sequence.clone();
            let id = self.add_sequence("Sequence 1", settings);
            self.active_sequence = Some(id);
            fixed.push("the project had no sequence; added an empty one".into());
        }
        if self.active_sequence.map(|a| self.sequence(a).is_none()).unwrap_or(false) {
            self.active_sequence = self.sequences.first().map(|s| s.id);
            fixed.push("the active sequence was missing; opened the first one".into());
        }
    }

    /// Drop nested items that close a loop (a sequence holding itself, at any depth).
    fn repair_nesting(&mut self, fixed: &mut Vec<String>) {
        loop {
            let mut hit = None;
            'find: for s in &self.sequences {
                for t in s.tracks() {
                    for it in &t.items {
                        if let ItemKind::Nested { sequence, .. } = it.kind {
                            if sequence == s.id || self.contains_sequence(sequence, s.id) {
                                hit = Some((s.id, it.id, s.name.clone(), it.name.clone()));
                                break 'find;
                            }
                        }
                    }
                }
            }
            let Some((sid, iid, sname, iname)) = hit else { break };
            let s = self.sequence_mut(sid).expect("found above");
            for t in s.tracks_mut() {
                t.items.retain(|i| i.id != iid);
            }
            fixed.push(format!("sequence {sname}: nested clip {iname} made the sequence contain itself; removed"));
        }
    }

    fn repair_sequence(&mut self, sid: SequenceId, fixed: &mut Vec<String>) {
        // Reference checks need the rest of the project; collect what they need first.
        let media: HashMap<MediaId, (bool, Vec<u32>, Time, bool)> = self
            .media
            .iter()
            .map(|m| (m.id, (m.info.video.is_some(), m.info.audio.iter().map(|a| a.stream_index).collect(), m.info.duration, m.offline)))
            .collect();
        let seqs: HashSet<SequenceId> = self.sequences.iter().map(|s| s.id).collect();
        let mcs: HashMap<MulticamId, u32> = self.multicams.iter().map(|m| (m.id, m.angles.len() as u32)).collect();
        let Some(s) = self.sequence_mut(sid) else { return };
        let sn = s.name.clone();

        if let (Some(i), Some(o)) = (s.mark_in, s.mark_out) {
            if o < i {
                s.mark_in = Some(o);
                s.mark_out = Some(i);
                fixed.push(format!("sequence {sn}: out mark was before the in mark; swapped"));
            }
        }
        if !s.markers.windows(2).all(|w| w[0].time <= w[1].time) {
            s.markers.sort_by_key(|m| m.time);
            fixed.push(format!("sequence {sn}: markers put in order"));
        }

        // Tracks in the wrong list move to the right one.
        let misplaced = s.video_tracks.iter().filter(|t| t.kind != TrackKind::Video).count()
            + s.audio_tracks.iter().filter(|t| t.kind != TrackKind::Audio).count();
        if misplaced > 0 {
            let (mut v, mut a) = (Vec::new(), Vec::new());
            for t in s.video_tracks.drain(..).chain(s.audio_tracks.drain(..)) {
                match t.kind {
                    TrackKind::Video => v.push(t),
                    TrackKind::Audio => a.push(t),
                }
            }
            s.video_tracks = v;
            s.audio_tracks = a;
            fixed.push(format!("sequence {sn}: {misplaced} track(s) were in the wrong list; moved"));
        }

        for t in s.tracks_mut() {
            let tn = format!("sequence {sn} track {}", t.name);
            let kind = t.kind;
            t.items.retain_mut(|it| {
                let why = item_problem(it, kind, &media, &seqs, sid, &mcs);
                if let Some(why) = why {
                    fixed.push(format!("{tn}: clip {} removed ({why})", it.name));
                    return false;
                }
                // Fixable references.
                match &mut it.kind {
                    ItemKind::Media { source_in, stream, media: mid, .. } => {
                        if *source_in < Time::ZERO {
                            *source_in = Time::ZERO;
                            fixed.push(format!("{tn}: clip {} started before its file; moved to the start", it.name));
                        }
                        if let Stream::Audio { index } = stream {
                            let streams = &media[mid].1;
                            if !streams.contains(index) {
                                *index = streams[0];
                                fixed.push(format!("{tn}: clip {} used a missing audio stream; now the first one", it.name));
                            }
                        }
                    }
                    ItemKind::Multicam { multicam, angle, audio_angle, .. } => {
                        let n = mcs[multicam];
                        if *angle >= n {
                            *angle = 0;
                            fixed.push(format!("{tn}: clip {} showed a missing angle; now angle 1", it.name));
                        }
                        if audio_angle.map(|x| x >= n).unwrap_or(false) {
                            *audio_angle = None;
                            fixed.push(format!("{tn}: clip {} played a missing angle's sound; now follows the picture", it.name));
                        }
                    }
                    _ => {}
                }
                if it.duration <= Time::ZERO {
                    fixed.push(format!("{tn}: clip {} had no length; removed", it.name));
                    return false;
                }
                if it.start < Time::ZERO {
                    if it.end() <= Time::ZERO {
                        fixed.push(format!("{tn}: clip {} was entirely before zero; removed", it.name));
                        return false;
                    }
                    let d = -it.start;
                    move_head(it, d);
                    fixed.push(format!("{tn}: clip {} started before zero; trimmed", it.name));
                }
                // Clamp the source range to the media (plain forward or reverse speed; a time
                // remap is left alone, it clamps when played).
                if let ItemKind::Media { media: mid, source_in, speed, .. } = &it.kind {
                    let (_, _, dur, offline) = media[mid];
                    if !offline && dur < Time::MAX && speed.remap.is_empty() && speed.rate > 0.0 {
                        let si = *source_in;
                        if si >= dur {
                            fixed.push(format!("{tn}: clip {} starts past the end of its media; removed", it.name));
                            return false;
                        }
                        let room = dur - si;
                        let span = it.duration.scale(speed.rate);
                        if span > room {
                            // Frames of timeline that fit in the media from source_in.
                            let keep = Time((room.0 as f64 / speed.rate).floor() as i64);
                            if keep <= Time::ZERO {
                                fixed.push(format!("{tn}: clip {} has no media left; removed", it.name));
                                return false;
                            }
                            let cut = it.duration - keep;
                            if speed.reverse {
                                move_head(it, cut);
                            } else {
                                move_tail(it, -cut);
                            }
                            fixed.push(format!("{tn}: clip {} ran past the end of its media; trimmed", it.name));
                        }
                    }
                }
                true
            });

            // Order, then overlaps: the later clip loses its head.
            if !t.items.windows(2).all(|w| w[0].start <= w[1].start) {
                t.items.sort_by_key(|i| i.start);
                fixed.push(format!("{tn}: clips put in order"));
            }
            let mut i = 1;
            while i < t.items.len() {
                let prev_end = t.items[i - 1].end();
                if t.items[i].start < prev_end {
                    let name = t.items[i].name.clone();
                    if t.items[i].end() <= prev_end {
                        fixed.push(format!("{tn}: clip {name} was hidden under the clip before it; removed"));
                        t.items.remove(i);
                        continue;
                    }
                    let d = prev_end - t.items[i].start;
                    move_head(&mut t.items[i], d);
                    fixed.push(format!("{tn}: clip {name} overlapped the clip before it; trimmed"));
                    // A head trim can't reorder (it only moves the start later, still before the
                    // next clip's start or overlapping it, handled next round).
                }
                i += 1;
            }

            let n = t.transitions.len();
            let sorted = t.transitions.windows(2).all(|w| w[0].at < w[1].at);
            tidy_transitions(t);
            if t.transitions.len() != n {
                fixed.push(format!("{tn}: {} transition(s) not on a cut, doubled or with no length removed", n - t.transitions.len()));
            } else if !sorted {
                fixed.push(format!("{tn}: transitions put in order"));
            }
        }

        for ct in &mut s.captions {
            let cn = format!("sequence {sn} captions {}", ct.name);
            let n = ct.cues.len();
            ct.cues.retain_mut(|q| {
                if q.start < Time::ZERO {
                    q.start = Time::ZERO;
                }
                q.end > q.start
            });
            if ct.cues.len() != n {
                fixed.push(format!("{cn}: {} empty cue(s) removed", n - ct.cues.len()));
            }
            if !ct.cues.windows(2).all(|w| w[0].start <= w[1].start) {
                ct.cues.sort_by_key(|q| q.start);
                fixed.push(format!("{cn}: cues put in order"));
            }
            let mut i = 1;
            let mut trimmed = 0;
            while i < ct.cues.len() {
                let prev_end = ct.cues[i - 1].end;
                if ct.cues[i].start < prev_end {
                    trimmed += 1;
                    if ct.cues[i].end <= prev_end {
                        ct.cues.remove(i);
                        continue;
                    }
                    ct.cues[i].start = prev_end;
                }
                i += 1;
            }
            if trimmed > 0 {
                fixed.push(format!("{cn}: {trimmed} overlapping cue(s) trimmed"));
            }
        }
    }

    /// Links: one item per track per link, and a link lives in one sequence.
    fn repair_links(&mut self, fixed: &mut Vec<String>) {
        let ids = self.ids().clone();
        let mut owner: HashMap<LinkId, SequenceId> = HashMap::new();
        for s in &mut self.sequences {
            let sn = s.name.clone();
            let sid = s.id;
            let mut renamed: HashMap<LinkId, LinkId> = HashMap::new();
            for t in s.tracks_mut() {
                let mut on_track: HashSet<LinkId> = HashSet::new();
                for it in &mut t.items {
                    let Some(l) = it.link else { continue };
                    if let Some(o) = owner.get(&l) {
                        if *o != sid {
                            let nl = *renamed.entry(l).or_insert_with(|| ids.next());
                            it.link = Some(nl);
                        }
                    }
                    let l = it.link.expect("set");
                    if !on_track.insert(l) {
                        fixed.push(format!("sequence {sn}: clip {} was linked to another clip on its own track; unlinked", it.name));
                        it.link = None;
                    }
                }
            }
            for t in s.tracks() {
                for it in &t.items {
                    if let Some(l) = it.link {
                        owner.entry(l).or_insert(s.id);
                    }
                }
            }
            if !renamed.is_empty() {
                fixed.push(format!("sequence {sn}: {} link(s) shared with another sequence got their own id", renamed.len()));
            }
        }
        self.ids().bump_to(ids.peek());
    }
}

/// Why an item can't stay, or None.
fn item_problem(
    it: &Item,
    kind: TrackKind,
    media: &HashMap<MediaId, (bool, Vec<u32>, Time, bool)>,
    seqs: &HashSet<SequenceId>,
    me: SequenceId,
    mcs: &HashMap<MulticamId, u32>,
) -> Option<String> {
    if !item_fits_track(it, kind) {
        return Some(format!("doesn't belong on a {kind:?} track").to_lowercase());
    }
    match &it.kind {
        ItemKind::Media { media: m, stream, .. } => match media.get(m) {
            None => Some(format!("its media {m} is missing")),
            Some((has_v, audio, _, _)) => match stream {
                Stream::Video if !has_v => Some("its media has no picture".into()),
                Stream::Audio { .. } if audio.is_empty() => Some("its media has no sound".into()),
                _ => None,
            },
        },
        ItemKind::Nested { sequence, .. } if *sequence == me => Some("a sequence can't hold itself".into()),
        ItemKind::Nested { sequence, .. } if !seqs.contains(sequence) => Some(format!("its sequence {sequence} is missing")),
        ItemKind::Multicam { multicam, .. } => match mcs.get(multicam) {
            None => Some(format!("its multicam {multicam} is missing")),
            Some(0) => Some("its multicam has no angles".into()),
            _ => None,
        },
        ItemKind::Generator(g) => {
            let ok = crate::registry::get(&g.kind).map(|d| d.kind == crate::registry::EffectKind::Generator).unwrap_or(false);
            (!ok).then(|| format!("{} isn't a generator this Razor has", g.kind))
        }
        _ => None,
    }
}

/// Highest id-like number anywhere in the project (ids, links, groups).
fn max_id(p: &Project) -> u64 {
    fn walk(v: &serde_json::Value, key: Option<&str>, hi: &mut u64) {
        match v {
            serde_json::Value::Object(o) => {
                for (k, x) in o {
                    walk(x, Some(k), hi);
                }
            }
            serde_json::Value::Array(a) => {
                for x in a {
                    walk(x, key, hi);
                }
            }
            serde_json::Value::Number(n) => {
                if matches!(key, Some("id" | "link" | "group")) {
                    if let Some(u) = n.as_u64().filter(|u| *u <= ID_LIMIT) {
                        *hi = (*hi).max(u);
                    }
                }
            }
            _ => {}
        }
    }
    let mut hi = 0;
    if let Ok(v) = serde_json::to_value(p) {
        walk(&v, None, &mut hi);
    }
    hi
}
