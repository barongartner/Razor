//! Structural diffs between two states of a project, small enough to keep one per undo step.
//!
//! `Diff::sync(base, cur)` makes `base` equal to `cur`, copying only what differs, and returns
//! a patch that turns a value equal to `cur` back into the old `base`. `Diff::apply` applies a
//! patch and returns the patch that undoes it, so undo and redo are the same operation.
//!
//! Granularity, top down:
//! - `Project`, `Sequence`, `Track` and `CaptionTrack` split into their big lists (diffed
//!   below) and everything else (the "header", compared and swapped whole). New fields added
//!   to these structs land in the header automatically, so they are always covered.
//! - Lists of things with ids (sequences, media, tracks, items, transitions, markers, caption
//!   tracks, cues) keep the common head and tail, and in the changed middle match elements by
//!   id: a kept element carries its own patch, a removed one is stored whole.
//! - An item that only moved in time (a ripple) is stored as its old start.
//!
//! Matching by id only decides how much gets copied. Correctness never depends on it: every
//! step compares with `==`, so the result is always exactly equal.

use super::pool;
use crate::ids::*;
use crate::media::MediaItem;
use crate::project::Project;
use crate::sequence::*;
use crate::time::Time;
use std::collections::HashMap;
use std::hash::Hash;
use std::mem;

pub(crate) trait Diff: Clone + PartialEq + Send + Sync {
    type Patch: Clone + Send;
    /// Make `base` equal to `cur`. Returns the patch that turns a value equal to `cur` back
    /// into the old `base`, or None when they were already equal. `cur` is only borrowed
    /// mutably to look at parts of it; it is left exactly as it was.
    fn sync(base: &mut Self, cur: &mut Self) -> Option<Self::Patch>;
    /// Apply `p` to `v` and return the patch that undoes it.
    fn apply(v: &mut Self, p: Self::Patch) -> Self::Patch;
}

pub(crate) trait Keyed {
    type Key: Hash + Eq + Copy;
    /// Holds big lists itself (a track holds items). Lists of these skip the whole-element
    /// `==` scan for an unchanged head and tail and go straight to each element's own diff,
    /// so nothing below gets compared twice.
    const NESTED: bool = false;
    fn key(&self) -> Self::Key;
    /// Rough cost of diffing this, for spreading work over threads.
    fn weight(&self) -> usize {
        1
    }
}

/// Map `f` over `tasks` (each with a weight), on the worker pool when the total weight is big
/// enough to be worth it. Results come back in task order.
fn par_map<I: Send, O: Send>(tasks: Vec<(usize, I)>, f: impl Fn(I) -> O + Sync) -> Vec<O> {
    const MIN_WEIGHT: usize = 1500;
    let total: usize = tasks.iter().map(|t| t.0).sum();
    let threads = pool::threads().min(tasks.len());
    if threads < 2 || total < MIN_WEIGHT {
        return tasks.into_iter().map(|(_, t)| f(t)).collect();
    }
    // Heaviest first onto the lightest bin.
    let n = tasks.len();
    let mut order: Vec<(usize, usize, I)> = tasks.into_iter().enumerate().map(|(i, (w, t))| (w, i, t)).collect();
    order.sort_by(|a, b| b.0.cmp(&a.0));
    let mut bins: Vec<(usize, Vec<(usize, I)>)> = (0..threads).map(|_| (0, Vec::new())).collect();
    for (w, i, t) in order {
        let bin = bins.iter_mut().min_by_key(|b| b.0).unwrap();
        bin.0 += w;
        bin.1.push((i, t));
    }
    let groups: Vec<Vec<(usize, I)>> = bins.into_iter().map(|b| b.1).filter(|g| !g.is_empty()).collect();
    let mut done: Vec<(usize, O)> = pool::map(groups, &|(i, t)| (i, f(t))).into_iter().flatten().collect();
    debug_assert_eq!(done.len(), n);
    done.sort_by_key(|d| d.0);
    done.into_iter().map(|d| d.1).collect()
}

// ---- Leaves: replaced whole when they differ ------------------------------------------

macro_rules! leaf {
    ($($t:ty => $k:ty),* $(,)?) => {$(
        impl Diff for $t {
            type Patch = Box<$t>;
            fn sync(base: &mut Self, cur: &mut Self) -> Option<Box<$t>> {
                (*base != *cur).then(|| Box::new(mem::replace(base, cur.clone())))
            }
            fn apply(v: &mut Self, p: Box<$t>) -> Box<$t> {
                Box::new(mem::replace(v, *p))
            }
        }
        impl Keyed for $t {
            type Key = $k;
            fn key(&self) -> $k {
                self.id
            }
        }
    )*};
}

leaf! {
    MediaItem => MediaId,
    Transition => TransitionId,
    Marker => MarkerId,
    Cue => CueId,
}

// ---- Items: a pure move in time keeps only the old start ------------------------------

#[derive(Clone)]
pub(crate) enum ItemPatch {
    Start(Time),
    Whole(Box<Item>),
}

impl Diff for Item {
    type Patch = ItemPatch;
    fn sync(base: &mut Self, cur: &mut Self) -> Option<ItemPatch> {
        // One compare with the starts lined up tells unchanged, moved and changed apart.
        let start = cur.start;
        cur.start = base.start;
        let same_but_start = *base == *cur;
        cur.start = start;
        if same_but_start && base.start == start {
            return None;
        }
        Some(if same_but_start {
            ItemPatch::Start(mem::replace(&mut base.start, start))
        } else {
            ItemPatch::Whole(Box::new(mem::replace(base, cur.clone())))
        })
    }
    fn apply(v: &mut Self, p: ItemPatch) -> ItemPatch {
        match p {
            ItemPatch::Start(s) => ItemPatch::Start(mem::replace(&mut v.start, s)),
            ItemPatch::Whole(it) => ItemPatch::Whole(Box::new(mem::replace(v, *it))),
        }
    }
}

impl Keyed for Item {
    type Key = ItemId;
    fn key(&self) -> ItemId {
        self.id
    }
}

// ---- Lists of things with ids ----------------------------------------------------------

#[derive(Clone)]
pub(crate) enum Slot<T: Diff> {
    /// The element now at this index of the middle, with the patch that turns it back.
    Kept(usize, Option<T::Patch>),
    /// An element that isn't in the list now.
    Gone(T),
}

/// Replace the `len` elements at `at` with `slots`, in order.
#[derive(Clone)]
pub(crate) struct ListPatch<T: Diff> {
    at: usize,
    len: usize,
    slots: Vec<Slot<T>>,
}

impl<T: Diff + Keyed> Diff for Vec<T> {
    type Patch = ListPatch<T>;

    fn sync(base: &mut Self, cur: &mut Self) -> Option<ListPatch<T>> {
        let n = base.len().min(cur.len());
        let (head, tail) = if T::NESTED {
            (0, 0)
        } else {
            let head = base.iter().zip(cur.iter()).take_while(|(a, b)| a == b).count();
            if head == base.len() && head == cur.len() {
                return None;
            }
            let tail = base[head..].iter().rev().zip(cur[head..].iter().rev()).take(n - head).take_while(|(a, b)| a == b).count();
            (head, tail)
        };
        let (b_end, c_end) = (base.len() - tail, cur.len() - tail);
        let mut old: Vec<T> = base.drain(head..b_end).collect();
        let cur_mid = &mut cur[head..c_end];

        // Pair each element now with the old one of the same id. Old elements are indexed by
        // id only if positions stop lining up: lists usually change by inserting or removing
        // a run, so the old index of the next element is a good first guess.
        let mut index: Option<HashMap<T::Key, usize>> = None;
        let mut taken = vec![false; old.len()];
        let mut pairs: Vec<Option<usize>> = Vec::with_capacity(cur_mid.len());
        let mut shift: isize = 0;
        for (i, c) in cur_mid.iter().enumerate() {
            let key = c.key();
            let guess = i as isize + shift;
            let lined_up = usize::try_from(guess).ok().filter(|&g| g < old.len() && !taken[g] && old[g].key() == key);
            let found = lined_up.or_else(|| {
                let idx = index.get_or_insert_with(|| {
                    let mut m = HashMap::with_capacity(old.len());
                    for (k, o) in old.iter().enumerate() {
                        m.entry(o.key()).or_insert(k);
                    }
                    m
                });
                idx.get(&key).copied().filter(|&k| !taken[k])
            });
            if let Some(k) = found {
                taken[k] = true;
                shift = k as isize - i as isize;
            }
            pairs.push(found);
        }

        // Diff each pair in place, on the worker pool when there is a lot of it (the tracks of
        // a long timeline, a long ripple).
        let mut slots: Vec<Option<Slot<T>>> = (0..old.len()).map(|_| None).collect();
        {
            let mut olds: Vec<Option<&mut T>> = old.iter_mut().map(Some).collect();
            let tasks: Vec<(usize, (usize, usize, &mut T, &mut T))> = cur_mid
                .iter_mut()
                .zip(&pairs)
                .enumerate()
                .filter_map(|(i, (c, k))| k.map(|k| (c.weight(), (i, k, olds[k].take().unwrap(), c))))
                .collect();
            for (i, k, p) in par_map(tasks, |(i, k, b, c)| (i, k, T::sync(b, c))) {
                slots[k] = Some(Slot::Kept(i, p));
            }
        }
        // The new middle: diffed old elements where they now stand, copies of new ones.
        let mut old: Vec<Option<T>> = old.into_iter().map(Some).collect();
        let new_mid: Vec<T> = pairs.iter().zip(cur_mid.iter()).map(|(k, c)| k.map(|k| old[k].take().unwrap()).unwrap_or_else(|| c.clone())).collect();
        for (k, o) in old.into_iter().enumerate() {
            if let Some(o) = o {
                slots[k] = Some(Slot::Gone(o));
            }
        }

        let len = new_mid.len();
        base.splice(head..head, new_mid);
        let slots: Vec<Slot<T>> = slots.into_iter().map(|s| s.unwrap()).collect();
        // A list of tracks where every track kept its place and nothing in it changed.
        if T::NESTED && slots.len() == len && slots.iter().enumerate().all(|(k, s)| matches!(s, Slot::Kept(i, None) if *i == k)) {
            return None;
        }
        Some(ListPatch { at: head, len, slots })
    }

    fn apply(v: &mut Self, p: ListPatch<T>) -> ListPatch<T> {
        let mut now: Vec<Option<T>> = v.drain(p.at..p.at + p.len).map(Some).collect();
        let mut back: Vec<Option<Slot<T>>> = (0..now.len()).map(|_| None).collect();
        let mut out = Vec::with_capacity(p.slots.len());
        for (i, s) in p.slots.into_iter().enumerate() {
            match s {
                Slot::Kept(j, patch) => {
                    let mut x = now[j].take().expect("patch keeps an element twice");
                    let undo = patch.map(|q| T::apply(&mut x, q));
                    back[j] = Some(Slot::Kept(i, undo));
                    out.push(x);
                }
                Slot::Gone(x) => out.push(x),
            }
        }
        for (j, x) in now.into_iter().enumerate() {
            if let Some(x) = x {
                back[j] = Some(Slot::Gone(x));
            }
        }
        let len = out.len();
        v.splice(p.at..p.at, out);
        ListPatch { at: p.at, len, slots: back.into_iter().map(|s| s.unwrap()).collect() }
    }
}

// ---- Structs with big lists: the lists are diffed, the rest is swapped whole ------------

/// A fast path for diffing some of a struct's lists together. Returns the names of the lists
/// it diffed; the rest are diffed one by one.
trait Aligned: Diff {
    fn sync_aligned(_base: &mut Self, _cur: &mut Self, _p: &mut Self::Patch) -> &'static [&'static str] {
        &[]
    }
}
impl Aligned for Track {}
impl Aligned for CaptionTrack {}
impl Aligned for Sequence {
    /// Both track lists in one round on the pool.
    fn sync_aligned(base: &mut Self, cur: &mut Self, p: &mut SequencePatch) -> &'static [&'static str] {
        let mut lists = [(&mut base.video_tracks, &mut cur.video_tracks), (&mut base.audio_tracks, &mut cur.audio_tracks)];
        let Some(mut ps) = sync_aligned(&mut lists) else { return &[] };
        p.audio_tracks = ps.pop().unwrap();
        p.video_tracks = ps.pop().unwrap();
        &["video_tracks", "audio_tracks"]
    }
}

macro_rules! split_struct {
    ($t:ty, $patch:ident, key $key:ty, weight |$w:ident| $weight:expr, [$($f:ident: $ft:ty),*]) => {
        #[derive(Clone)]
        pub(crate) struct $patch {
            /// The old value with its lists left empty.
            header: Option<Box<$t>>,
            $($f: Option<ListPatch<$ft>>,)*
        }

        impl Diff for $t {
            type Patch = $patch;
            fn sync(base: &mut Self, cur: &mut Self) -> Option<$patch> {
                let mut p = $patch { header: None, $($f: None,)* };
                let done = <$t as Aligned>::sync_aligned(base, cur, &mut p);
                $(if !done.contains(&stringify!($f)) {
                    p.$f = Diff::sync(&mut base.$f, &mut cur.$f);
                })*
                // Compare and copy everything but the lists, with the lists taken out.
                let lists_b = ($(mem::take(&mut base.$f),)*);
                let lists_c = ($(mem::take(&mut cur.$f),)*);
                if *base != *cur {
                    p.header = Some(Box::new(mem::replace(base, cur.clone())));
                }
                let ($($f,)*) = lists_b;
                $(base.$f = $f;)*
                let ($($f,)*) = lists_c;
                $(cur.$f = $f;)*
                (p.header.is_some() $(|| p.$f.is_some())*).then_some(p)
            }
            fn apply(v: &mut Self, p: $patch) -> $patch {
                let mut back = $patch { header: None, $($f: p.$f.map(|q| Diff::apply(&mut v.$f, q)),)* };
                if let Some(h) = p.header {
                    let lists = ($(mem::take(&mut v.$f),)*);
                    back.header = Some(Box::new(mem::replace(v, *h)));
                    let ($($f,)*) = lists;
                    $(v.$f = $f;)*
                }
                back
            }
        }

        impl Keyed for $t {
            type Key = $key;
            const NESTED: bool = true;
            fn key(&self) -> $key {
                self.id
            }
            fn weight(&self) -> usize {
                let $w = self;
                $weight
            }
        }
    };
}

split_struct!(Track, TrackPatch, key TrackId, weight |t| t.items.len() + t.transitions.len(), [items: Item, transitions: Transition]);
split_struct!(CaptionTrack, CaptionPatch, key CaptionTrackId, weight |c| c.cues.len(), [cues: Cue]);
// A sequence is never handed to a thread as one piece (its tracks are, inside it).
split_struct!(Sequence, SequencePatch, key SequenceId, weight |_s| 0, [video_tracks: Track, audio_tracks: Track, markers: Marker, captions: CaptionTrack]);

/// Diff several lists whose elements still line up one to one (same ids, same order: the
/// tracks of a sequence after any edit that doesn't add, remove or reorder tracks), all in one
/// round on the worker pool. None when some list doesn't line up.
fn sync_aligned<T: Diff + Keyed>(lists: &mut [(&mut Vec<T>, &mut Vec<T>)]) -> Option<Vec<Option<ListPatch<T>>>> {
    if lists.iter().any(|(b, c)| b.len() != c.len() || b.iter().zip(c.iter()).any(|(x, y)| x.key() != y.key())) {
        return None;
    }
    let lens: Vec<usize> = lists.iter().map(|(b, _)| b.len()).collect();
    let tasks: Vec<(usize, (usize, usize, &mut T, &mut T))> = lists
        .iter_mut()
        .enumerate()
        .flat_map(|(l, (b, c))| b.iter_mut().zip(c.iter_mut()).enumerate().map(move |(i, (x, y))| (y.weight(), (l, i, x, y))))
        .collect();
    let mut out: Vec<Vec<Option<T::Patch>>> = lens.iter().map(|n| (0..*n).map(|_| None).collect()).collect();
    for (l, i, p) in par_map(tasks, |(l, i, x, y)| (l, i, T::sync(x, y))) {
        out[l][i] = p;
    }
    Some(
        out.into_iter()
            .map(|ps| {
                ps.iter().any(Option::is_some).then(|| ListPatch { at: 0, len: ps.len(), slots: ps.into_iter().enumerate().map(|(i, p)| Slot::Kept(i, p)).collect() })
            })
            .collect(),
    )
}

/// The project patch. `revision` and the id counter are handled by `History` itself: compares
/// line `revision` up first, the id counter always compares equal, and `apply` keeps both.
#[derive(Clone)]
pub(crate) struct ProjectPatch {
    header: Option<Box<Project>>,
    sequences: Option<ListPatch<Sequence>>,
    media: Option<ListPatch<MediaItem>>,
}

/// Bring `base` to `cur` (see `Diff::sync`). `base.revision` is set to `cur.revision`.
pub(crate) fn sync(base: &mut Project, cur: &mut Project) -> Option<ProjectPatch> {
    base.revision = cur.revision;
    let mut p = ProjectPatch {
        header: None,
        sequences: Diff::sync(&mut base.sequences, &mut cur.sequences),
        media: Diff::sync(&mut base.media, &mut cur.media),
    };
    let lists_b = (mem::take(&mut base.sequences), mem::take(&mut base.media));
    let lists_c = (mem::take(&mut cur.sequences), mem::take(&mut cur.media));
    if *base != *cur {
        p.header = Some(Box::new(mem::replace(base, cur.clone())));
    }
    (base.sequences, base.media) = lists_b;
    (cur.sequences, cur.media) = lists_c;
    (p.header.is_some() || p.sequences.is_some() || p.media.is_some()).then_some(p)
}

/// Apply a project patch (see `Diff::apply`). Keeps `v`'s revision and id counter.
pub(crate) fn apply(v: &mut Project, p: ProjectPatch) -> ProjectPatch {
    let mut back = ProjectPatch {
        header: None,
        sequences: p.sequences.map(|q| Diff::apply(&mut v.sequences, q)),
        media: p.media.map(|q| Diff::apply(&mut v.media, q)),
    };
    if let Some(mut h) = p.header {
        h.revision = v.revision;
        h.next_id = v.next_id.clone();
        let lists = (mem::take(&mut v.sequences), mem::take(&mut v.media));
        back.header = Some(Box::new(mem::replace(v, *h)));
        (v.sequences, v.media) = lists;
    }
    back
}

/// Equal apart from `revision` (and the id counter, which always compares equal).
pub(crate) fn same(base: &mut Project, cur: &Project) -> bool {
    base.revision = cur.revision;
    *base == *cur
}

/// `same`, comparing the items of big timelines in chunks on the worker pool. `cur` is put
/// back exactly as it was.
pub(crate) fn same_mut(base: &mut Project, cur: &mut Project) -> bool {
    const CHUNK: usize = 256;
    base.revision = cur.revision;
    // Take every item list out, compare what is left, then the items.
    let lists_b = take_items(base);
    let lists_c = take_items(cur);
    let mut eq = *base == *cur && lists_b.len() == lists_c.len() && lists_b.iter().zip(&lists_c).all(|(x, y)| x.len() == y.len());
    if eq {
        let tasks: Vec<(usize, (&[Item], &[Item]))> =
            lists_b.iter().zip(&lists_c).flat_map(|(x, y)| x.chunks(CHUNK).zip(y.chunks(CHUNK))).map(|(x, y)| (x.len(), (x, y))).collect();
        eq = par_map(tasks, |(x, y)| x == y).into_iter().all(|e| e);
    }
    put_items(base, lists_b);
    put_items(cur, lists_c);
    eq
}

/// Every track's items, in a fixed order, leaving the tracks empty.
fn take_items(p: &mut Project) -> Vec<Vec<Item>> {
    p.sequences.iter_mut().flat_map(|s| s.tracks_mut()).map(|t| mem::take(&mut t.items)).collect()
}

fn put_items(p: &mut Project, lists: Vec<Vec<Item>>) {
    for (t, items) in p.sequences.iter_mut().flat_map(|s| s.tracks_mut()).zip(lists) {
        t.items = items;
    }
}
