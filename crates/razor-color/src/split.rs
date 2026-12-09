//! Before / after split view for the viewer: the ungraded frame left of a vertical divider, the
//! graded one right of it.

use crate::shared::{Bind, Shader, Shared, U};
use razor_gpu::{Frame, Gpu, wgpu};
use std::sync::Arc;

pub struct SplitView {
    s: Arc<Shared>,
    /// Divider color (straight alpha, 0..1) and width in pixels.
    pub divider: [f32; 4],
    pub divider_px: f32,
}

impl SplitView {
    pub fn new(gpu: &Gpu) -> SplitView {
        SplitView { s: Arc::new(Shared::new(gpu)), divider: [0.92, 0.92, 0.92, 1.0], divider_px: 2.0 }
    }

    /// Writes `before` left of `x` (0..1 across the frame) and `after` right of it into
    /// `output`. All three frames must be the same size.
    pub fn apply(&self, encoder: &mut wgpu::CommandEncoder, before: &Frame, after: &Frame, output: &Frame, x: f32) {
        let px = x.clamp(0.0, 1.0) * output.width as f32;
        let d = self.divider;
        let u = U::new().v4(px, self.divider_px * 0.5, 0.0, 0.0).v4(d[0], d[1], d[2], d[3]);
        self.s.draw(encoder, Shader::Split, &before.view, &[Bind::View(&after.view)], &u.data, &output.view);
    }
}
