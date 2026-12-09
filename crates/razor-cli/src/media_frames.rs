//! Decoded media for both compositors (CPU and GPU): one razor-media `VideoDecoder` per clip on
//! screen, kept while the clip stays on screen and dropped the first frame it doesn't.
//!
//! A clip is a (media, scope) pair: `scope` hashes the chain of item ids that led to the layer
//! (nested sequences, both sides of a transition), so the two sides of a dissolve between parts
//! of the same file each keep their own decoder and decode forward instead of seeking back and
//! forth every frame.

use anyhow::{Result, anyhow};
use razor_core::{FrameGraph, ItemId, Layer, LayerSource, MediaId, Project, Time};
use razor_media::{DecoderOptions, HwDecode, VideoDecoder, VideoFrame};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

/// Scope of a layer inside `parent`.
pub fn scope_key(parent: u64, item: ItemId) -> u64 {
    (parent ^ item.0).wrapping_mul(0x100000001b3)
}

/// A media frame a graph needs: which file, at what source time, and the layer's scope.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Need {
    pub media: MediaId,
    pub time: Time,
    pub scope: u64,
}

/// Every media frame `graph` draws (nested sequences and both sides of transitions included).
pub fn needs(graph: &FrameGraph) -> Vec<Need> {
    fn layer(l: &Layer, parent: u64, out: &mut Vec<Need>) {
        let scope = scope_key(parent, l.item);
        match &l.source {
            LayerSource::Media { media, time, .. } => out.push(Need { media: *media, time: *time, scope }),
            LayerSource::Nested { graph } => {
                for x in &graph.layers {
                    layer(x, scope, out);
                }
            }
            LayerSource::Transition { from, to, .. } => {
                for x in from.iter().chain(to.iter()) {
                    layer(x, scope, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for l in &graph.layers {
        layer(l, 0, &mut out);
    }
    out
}

struct Slot {
    dec: VideoDecoder,
    used: u64,
}

pub struct MediaDecoders {
    paths: HashMap<MediaId, PathBuf>,
    slots: HashMap<(MediaId, u64), Slot>,
    tick: u64,
    /// Seconds spent decoding (seeks included).
    pub decode_s: f64,
    pub opened: u64,
}

impl MediaDecoders {
    pub fn new(project: &Project) -> MediaDecoders {
        MediaDecoders {
            paths: project.media.iter().map(|m| (m.id, PathBuf::from(&m.path))).collect(),
            slots: HashMap::new(),
            tick: 0,
            decode_s: 0.0,
            opened: 0,
        }
    }

    /// Start a frame: decoders used before `end_frame` stay open.
    pub fn begin_frame(&mut self) {
        self.tick += 1;
    }

    /// Close decoders of clips that weren't on screen this frame (they hold a lot of memory).
    /// Returns the keys that went, so callers can drop what they cached for them.
    pub fn end_frame(&mut self) -> Vec<(MediaId, u64)> {
        let tick = self.tick;
        let gone: Vec<(MediaId, u64)> = self.slots.iter().filter(|(_, s)| s.used != tick).map(|(k, _)| *k).collect();
        for k in &gone {
            self.slots.remove(k);
        }
        gone
    }

    /// The frame of `media` showing at source time `time`, for the clip `scope`.
    pub fn decode(&mut self, media: MediaId, scope: u64, time: Time) -> Result<VideoFrame> {
        let t0 = Instant::now();
        let key = (media, scope);
        if !self.slots.contains_key(&key) {
            let path = self.paths.get(&media).ok_or_else(|| anyhow!("media {media} isn't in the project"))?;
            // Software decoding: on the helper there is nothing else, and on Windows this path
            // must not take a hardware decoder from the app.
            let opts = DecoderOptions { hw: HwDecode::Off, ..DecoderOptions::default() };
            let dec = VideoDecoder::open(path, &opts).map_err(|e| anyhow!("opening {}: {e:#}", path.display()))?;
            self.opened += 1;
            self.slots.insert(key, Slot { dec, used: 0 });
        }
        let tick = self.tick;
        let s = self.slots.get_mut(&key).unwrap();
        s.used = tick;
        let f = s.dec.seek_to(time).map_err(|e| anyhow!("decoding {} at {time}: {e:#}", s.dec.path().display()));
        self.decode_s += t0.elapsed().as_secs_f64();
        f
    }
}
