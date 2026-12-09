//! How much of the timeline's furniture a host shows and a few behaviours it can switch on.
//! The default is the Edit page's full timeline; the Cut page draws two stripped-down ones (an
//! overview always fitted to the sequence and a detail view that follows the playhead) from the
//! same `TimelineView` code, so clips, trims, snapping and drags behave identically.

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Chrome {
    /// The tool column on the left.
    pub tools: bool,
    /// Track headers and the timecode corner above them.
    pub headers: bool,
    /// The navigator bar and zoom slider along the bottom.
    pub nav: bool,
    /// The vertical scrollbar.
    pub vscroll: bool,
    /// Ruler height in points.
    pub ruler_h: f32,
    /// Always zoomed to fit the whole sequence (the wheel doesn't zoom or scroll).
    pub fit_always: bool,
    /// The playhead stays in the middle and the clips move under it. The wheel and dragging the
    /// ruler or empty lanes move the playhead, like pulling tape past a head.
    pub follow: bool,
    /// Dragging a clip edge with the selection tool ripples (later clips follow).
    pub ripple_trims: bool,
    /// Dropping a dragged clip on another clip of the same track swaps the two.
    pub swap_moves: bool,
    /// Sequence tabs over the ruler (`seq_tabs.rs`).
    pub seq_tabs: bool,
    /// Show only the tracks that hold something, sized to fit the panel's height (the Color
    /// page's short timeline, where V1 would otherwise sit below the fold).
    pub fit_tracks: bool,
}

impl Default for Chrome {
    fn default() -> Self {
        Chrome {
            tools: true,
            headers: true,
            nav: true,
            vscroll: true,
            ruler_h: super::RULER_H,
            fit_always: false,
            follow: false,
            ripple_trims: false,
            swap_moves: false,
            seq_tabs: true,
            fit_tracks: false,
        }
    }
}

impl Chrome {
    /// Bare lanes and a ruler: no tools, headers, navigator or scrollbar.
    pub fn bare() -> Chrome {
        Chrome { tools: false, headers: false, nav: false, vscroll: false, seq_tabs: false, ..Chrome::default() }
    }
}
