//! Housekeeping for the data the newer ops files keep beside the timeline (auditions, track
//! folders, item roles): pruning entries whose item is gone, and giving copies of a sequence
//! their own fresh copy of it. Older ops call these where they delete or copy things.

use crate::ids::*;
use crate::project::{IdCounter, Project};
use crate::sequence::*;
use std::collections::HashMap;

impl Project {
    /// Drop entries keyed by items that no longer exist (auditions, item roles). They are
    /// harmless (every reader ignores them) but take space in the file.
    pub fn prune_stale(&mut self) {
        for s in &mut self.sequences {
            let live: std::collections::HashSet<ItemId> = s.items().map(|i| i.id).collect();
            s.auditions.retain(|a| live.contains(&a.item));
            s.item_roles.retain(|r| live.contains(&r.item));
        }
    }

    /// Media is leaving the project: takes, keyword and rated ranges that use it go too.
    pub(crate) fn forget_media(&mut self, ids: &[MediaId]) {
        for s in &mut self.sequences {
            for a in &mut s.auditions {
                a.alternates.retain(|t| !matches!(&t.kind, ItemKind::Media { media, .. } if ids.contains(media)));
            }
            s.auditions.retain(|a| !a.alternates.is_empty());
        }
        self.keyword_ranges.retain(|k| !ids.contains(&k.media));
        self.rated_ranges.retain(|k| !ids.contains(&k.media));
        self.prune_stale();
    }

    /// A sequence is leaving the project: takes that nest it go too.
    pub(crate) fn forget_sequence(&mut self, gone: SequenceId) {
        for s in &mut self.sequences {
            for a in &mut s.auditions {
                a.alternates.retain(|t| !matches!(&t.kind, ItemKind::Nested { sequence, .. } if *sequence == gone));
            }
            s.auditions.retain(|a| !a.alternates.is_empty());
        }
    }
}

/// `copy` was cloned from `src` and its tracks and items got fresh ids (same order). Give it
/// its own auditions, folders and item roles, pointing at its own tracks and items.
pub(crate) fn copy_sequence_extras(src: &Sequence, copy: &mut Sequence, ids: &IdCounter) {
    let mut tracks: HashMap<TrackId, TrackId> = HashMap::new();
    let mut items: HashMap<ItemId, ItemId> = HashMap::new();
    for (a, b) in src.tracks().zip(copy.tracks()) {
        tracks.insert(a.id, b.id);
        for (x, y) in a.items.iter().zip(b.items.iter()) {
            items.insert(x.id, y.id);
        }
    }
    copy.auditions = super::auditions::copy_auditions(&src.auditions, &items, ids);
    copy.track_folders = super::folders::copy_folders(&src.track_folders, &tracks, ids);
    copy.item_roles = src
        .item_roles
        .iter()
        .filter_map(|r| Some(super::roles::ItemRole { item: *items.get(&r.item)?, role: r.role.clone() }))
        .collect();
}
