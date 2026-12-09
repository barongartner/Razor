//! Hooks for what the timeline draws inside clips. The media agent's thumbnail and waveform
//! caches implement `ClipVisuals` after the merge; until then nothing is drawn (no fake art).

use eframe::egui::{Rect, TextureId, Vec2};
use razor_core::{MediaId, Time, TimeRange};

/// A thumbnail already uploaded to egui.
#[derive(Copy, Clone, Debug)]
pub struct Thumb {
    pub texture: TextureId,
    /// Pixel size of the image (for aspect).
    pub size: Vec2,
    /// The part of `texture` holding this thumbnail (tiles share their sheet's texture).
    pub uv: Rect,
}

pub trait ClipVisuals {
    /// The cached thumbnail nearest `source_time`, or None if it isn't ready (the cache should
    /// queue it and call `ctx.request_repaint` when it lands). Must not block.
    fn thumbnail(&mut self, media: MediaId, source_time: Time) -> Option<Thumb>;

    /// Fill `out` with `columns` (min, max) sample peaks in -1..1 covering `source` for one audio
    /// stream. Returns false (and leaves `out` alone) if the peaks aren't cached yet. Must not
    /// block or allocate once `out` has grown.
    fn peaks(&mut self, media: MediaId, stream: u32, source: TimeRange, columns: usize, out: &mut Vec<(f32, f32)>) -> bool;
}

/// Used until razor-media's caches are wired in.
pub struct NoVisuals;

impl ClipVisuals for NoVisuals {
    fn thumbnail(&mut self, _: MediaId, _: Time) -> Option<Thumb> {
        None
    }
    fn peaks(&mut self, _: MediaId, _: u32, _: TimeRange, _: usize, _: &mut Vec<(f32, f32)>) -> bool {
        false
    }
}
