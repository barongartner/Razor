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
    /// The part of `texture` holding this thumbnail: the whole texture (0..1) from
    /// `thumbnail`, the tile's cell of a shared sheet from `sheet_thumbnail`.
    pub uv: Rect,
}

impl Thumb {
    /// `local` (0..1 across this thumbnail, e.g. the visible part of a clipped tile) as UVs
    /// in `texture`.
    pub fn uv_of(&self, local: Rect) -> Rect {
        Rect::from_min_max(self.uv.lerp_inside(local.min.to_vec2()), self.uv.lerp_inside(local.max.to_vec2()))
    }
}

pub trait ClipVisuals {
    /// The cached thumbnail nearest `source_time`, or None if it isn't ready (the cache should
    /// queue it and call `ctx.request_repaint` when it lands). Must not block.
    fn thumbnail(&mut self, media: MediaId, source_time: Time) -> Option<Thumb>;

    /// Like `thumbnail`, but the texture is the whole thumbnail sheet the tile lives in and
    /// `uv` is its cell: every tile of a clip shares one texture, so a track's thumbnails
    /// batch into a few draw calls instead of one each. Draw with `Thumb::uv_of`. Defaults to
    /// `thumbnail`.
    fn sheet_thumbnail(&mut self, media: MediaId, source_time: Time) -> Option<Thumb> {
        self.thumbnail(media, source_time)
    }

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
