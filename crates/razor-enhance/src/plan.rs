//! Works out which cached AI audio a project needs: every enabled media item on an audio track
//! with an enabled Enhance Speech or Isolate Voice effect, grouped per media stream and recipe.

use crate::cache::{CACHE_RATE, CacheKey, Recipe};
use crate::substitute::source_stage;
use razor_core::{Item, ItemKind, MediaId, Project, Stream, Time};
use std::collections::BTreeSet;
use std::path::Path;

/// Extra source time rendered on both sides of what an item uses, so short crossfades, small
/// trims and slips don't need a new render.
pub const HANDLE_SECONDS: f64 = 2.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Need {
    pub media: MediaId,
    pub stream: u32,
    pub recipe: Recipe,
    pub key: CacheKey,
    /// Every block the project uses, sorted.
    pub blocks: Vec<i64>,
    /// The ones not in the cache yet.
    pub missing: Vec<i64>,
}

/// Source time span `[lo, hi)` an item plays, after speed, reverse and remapping.
pub fn item_source_span(item: &Item) -> Option<(Time, Time)> {
    let mut pts = vec![Time::ZERO, item.duration];
    if let Some(sp) = item.speed() {
        pts.extend(sp.remap.iter().map(|k| k.t).filter(|t| *t > Time::ZERO && *t < item.duration));
    }
    let mut lo = Time::MAX;
    let mut hi = Time(i64::MIN);
    for t in pts {
        let s = item.source_time(t)?;
        lo = lo.min(s);
        hi = hi.max(s);
    }
    Some((lo, hi))
}

/// Everything the project's sequences need. `missing` is filled by checking the cache on disk.
pub fn plan(project: &Project, cache_dir: &Path) -> Vec<Need> {
    let mut needs: Vec<(MediaId, u32, Recipe, CacheKey, BTreeSet<i64>)> = Vec::new();
    let handle = Time::from_secs(HANDLE_SECONDS);
    for seq in &project.sequences {
        for track in &seq.audio_tracks {
            for item in track.items.iter().filter(|i| i.enabled) {
                let ItemKind::Media { media, stream: Stream::Audio { index }, .. } = &item.kind else { continue };
                let Some(effect) = source_stage(&item.effects) else { continue };
                let Some(recipe) = Recipe::from_effect(effect) else { continue };
                let Some(m) = project.media(*media) else { continue };
                let Some((lo, hi)) = item_source_span(item) else { continue };
                let key = CacheKey::new(m, *index, &recipe);
                let blocks = key.blocks_for((lo - handle).samples(CACHE_RATE), (hi + handle).samples(CACHE_RATE));
                match needs.iter_mut().find(|n| n.0 == *media && n.1 == *index && n.2 == recipe) {
                    Some(n) => n.4.extend(blocks),
                    None => needs.push((*media, *index, recipe, key, blocks.collect())),
                }
            }
        }
    }
    needs
        .into_iter()
        .map(|(media, stream, recipe, key, blocks)| {
            let blocks: Vec<i64> = blocks.into_iter().collect();
            let missing = key.missing_blocks(cache_dir, blocks.iter().copied());
            Need { media, stream, recipe, key, blocks, missing }
        })
        .collect()
}
