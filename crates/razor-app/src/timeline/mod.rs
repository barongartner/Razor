//! The timeline: track headers, ruler, clips, tools, drags, snapping, zoom and scroll. Custom
//! painted; only what's on screen is visited (binary search per track), clips narrower than a
//! few pixels merge into one run, and drag scratch buffers are reused, so it stays fast with
//! thousands of clips.
//!
//! Edits go through razor-core ops inside `History` transactions. Moves preview as ghosts and
//! apply once on release; trims, slips, slides and rate stretches apply live against a copy of
//! the sequence taken when the drag starts, so what you see is exactly what the op does, and the
//! whole drag is one undo step.

pub mod captions;
pub mod chrome;
pub mod edit;
pub mod geom;
pub mod icons;
pub mod keys;
pub mod layout;
pub mod script;
pub mod seq_tabs;
pub mod snap;
pub mod visuals;

mod draw;

use crate::ctx::{AppCtx, Command};
use crate::shell::keymap::{Action, Keymap};
use crate::theme;
use eframe::egui::{self, pos2, vec2, CursorIcon, Id, PointerButton, Pos2, Rect, Response, Sense};
use geom::TimeMap;
use icons::Icon;
use layout::Rows;
use razor_core::ops::{Edge, PlaceMode, TrimMode, MIN_DURATION};
use razor_core::*;
use serde::{Deserialize, Serialize};
use snap::SnapSet;
use std::collections::{HashMap, HashSet};
use visuals::ClipVisuals;

/// The tool column: 28 px buttons (Design.md) with 2 px clear on each side of them, plus its
/// 1 px divider on the right.
pub const TOOLBAR_W: f32 = 33.0;
const TOOL_BTN: f32 = 28.0;
pub const HEADER_W: f32 = 180.0;
pub const RULER_H: f32 = 28.0;
pub const NAV_H: f32 = 14.0;
pub const VSCROLL_W: f32 = 10.0;
const EDGE_PX: f32 = 6.0;
const SNAP_PX: f32 = 9.0;
/// Pointer travel that turns a press on a clip into a move or trim. egui's own click slop is
/// 6 px, which made trims stick and then jump; two pixels still lets a shaky click be a click.
const DRAG_PX: f32 = 2.0;
/// Zoom glides toward its target with this time constant (seconds): about 90% there after
/// 100 ms. The slider and wheel move in steps; the picture shouldn't.
const ZOOM_TAU: f64 = 0.04;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tool {
    Selection,
    TrackSelect,
    Ripple,
    Roll,
    RateStretch,
    Razor,
    Slip,
    Slide,
    Hand,
    Zoom,
    Text,
}

impl Tool {
    pub const ALL: [Tool; 11] = [
        Tool::Selection,
        Tool::TrackSelect,
        Tool::Ripple,
        Tool::Roll,
        Tool::RateStretch,
        Tool::Razor,
        Tool::Slip,
        Tool::Slide,
        Tool::Hand,
        Tool::Zoom,
        Tool::Text,
    ];
    pub fn icon(self) -> Icon {
        match self {
            Tool::Selection => Icon::Select,
            Tool::TrackSelect => Icon::TrackSelect,
            Tool::Ripple => Icon::Ripple,
            Tool::Roll => Icon::Roll,
            Tool::RateStretch => Icon::RateStretch,
            Tool::Razor => Icon::Razor,
            Tool::Slip => Icon::Slip,
            Tool::Slide => Icon::Slide,
            Tool::Hand => Icon::Hand,
            Tool::Zoom => Icon::Zoom,
            Tool::Text => Icon::Text,
        }
    }
    pub fn action(self) -> Action {
        match self {
            Tool::Selection => Action::ToolSelection,
            Tool::TrackSelect => Action::ToolTrackSelect,
            Tool::Ripple => Action::ToolRipple,
            Tool::Roll => Action::ToolRoll,
            Tool::RateStretch => Action::ToolRateStretch,
            Tool::Razor => Action::ToolRazor,
            Tool::Slip => Action::ToolSlip,
            Tool::Slide => Action::ToolSlide,
            Tool::Hand => Action::ToolHand,
            Tool::Zoom => Action::ToolZoom,
            Tool::Text => Action::ToolText,
        }
    }
    pub fn from_action(a: Action) -> Option<Tool> {
        Tool::ALL.iter().copied().find(|t| t.action() == a)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Zone {
    Body,
    Head,
    Tail,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Hit {
    Item { item: ItemId, track: TrackId, zone: Zone },
    Transition { id: TransitionId, track: TrackId },
    Empty { track: Option<TrackId>, t: Time },
}

#[derive(Clone, Debug)]
struct Moving {
    item: ItemId,
    kind: TrackKind,
    index: usize,
    start: Time,
    duration: Time,
    color: egui::Color32,
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum Live {
    Trim { edge: Edge, mode: TrimMode },
    Stretch { edge: Edge },
    Slip,
    Slide,
}

enum Drag {
    Scrub,
    Move {
        /// Sequence time under the press.
        origin_t: Time,
        grab: (TrackKind, usize, Time, Time),
        items: Vec<Moving>,
        dtrack_range: (i32, i32),
        earliest: Time,
        delta: Time,
        dtrack: i32,
    },
    Live {
        kind: Live,
        items: Vec<ItemId>,
        edges: [Time; 2],
        origin_t: Time,
        last_raw: Option<Time>,
        applied: Time,
        base: Box<Sequence>,
        start0: Time,
        dur0: Time,
        gap_before: Time,
    },
    Marquee { start: Pos2, additive: bool },
    /// Middle-button drag anywhere on the tracks or ruler, or the Hand tool.
    Hand { start: Pos2, scroll: f64, scroll_y: f32, button: PointerButton },
    ZoomBox { start: Pos2 },
    TrackHeight { track: TrackId, h0: f32, y0: f32 },
    Marker { id: MarkerId, t0: Time, origin_x: f32, now: Time },
    NavThumb { x0: f32, scroll0: f64 },
    /// Follow mode: pulling the lanes or ruler moves the playhead under a fixed center.
    Tape { x0: f32, t0: Time },
    NavEdge { left: bool },
    VScroll { y0: f32, scroll0: f32 },
}

/// Where things were last frame, for drop targets and keyboard zoom.
#[derive(Copy, Clone, Debug)]
pub struct Geometry {
    pub tracks: Rect,
    pub map: TimeMap,
}

/// A zoom on its way to `target` pixels per second. The time `anchor_t` (seconds) stays under
/// screen x `anchor_x` the whole way, so the playhead or the mouse never slides.
#[derive(Copy, Clone, Debug)]
struct ZoomAnim {
    target: f64,
    anchor_x: f64,
    anchor_t: f64,
}

/// Where a bin drop would land: tracks for picture and sound, the time, and the snap point it
/// locked to.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DropAt {
    pub video: Option<TrackId>,
    pub audio: Option<TrackId>,
    pub at: Time,
    pub snapped: Option<Time>,
}

pub struct TimelineView {
    pub pps: f64,
    pub scroll: f64,
    pub scroll_y: f32,
    pub heights: HashMap<TrackId, f32>,
    pub tool: Tool,
    pub snapping: bool,
    pub linked_selection: bool,
    /// View > Show Waveforms and Show Thumbnails (saved in settings).
    pub show_waveforms: bool,
    pub show_thumbnails: bool,
    /// The render bar under the ruler (Sequence > Render Previews): red needs rendering, yellow
    /// has effects but may play, green plays from preview files. Set by `items::previews`.
    pub render_bar: Vec<(razor_core::TimeRange, egui::Color32)>,
    /// Actions picked in context menus; the shell runs them after the frame.
    pub actions: Vec<Action>,
    pub last: Option<Geometry>,
    /// Draw time of the last frame (ms), shown in the status bar.
    pub last_ms: f32,
    /// Scripted interaction (benchmark, screenshots).
    pub script: Option<script::Script>,
    /// What to show and how drags behave (the Cut page's timelines turn things off).
    pub chrome: chrome::Chrome,
    drag: Option<Drag>,
    snaps: SnapSet,
    snap_at: Option<Time>,
    rows: Rows,
    /// Last frame laid out only the tracks with content (`Chrome::fit_tracks`).
    fit_rows_seen: bool,
    sel: HashSet<ItemId>,
    hl: HashSet<ItemId>,
    peaks: Vec<(f32, f32)>,
    pending_click: Option<ItemId>,
    ctx_hit: Option<Hit>,
    ruler_marker: Option<MarkerId>,
    renaming: Option<(TrackId, String)>,
    marker_edit: Option<(MarkerId, String, String)>,
    fit_pending: bool,
    reveal: Option<Time>,
    zoom_request: Option<f64>,
    hover: Option<(Hit, Pos2)>,
    last_pointer: Option<Pos2>,
    seq_seen: Option<SequenceId>,
    /// Fit without gliding (first frame, another sequence).
    fit_now: bool,
    zoom_anim: Option<ZoomAnim>,
    anim_at: Option<std::time::Instant>,
    /// Length of what's being dragged in from the media bin, so its tail snaps too.
    drop_len: Option<Time>,
    /// A primary press on the tracks that becomes a drag once the pointer travels `DRAG_PX`.
    press: Option<Pos2>,
    /// The drag in progress came from the pointer (scripted drags drive themselves).
    pointer_drag: bool,
    /// A drag started since the last press, so its release isn't also a click.
    press_dragged: bool,
    /// Zoom slider drag: pointer x and slider position (0..1) when it started.
    slider_drag: Option<(f32, f64)>,
    /// Knob position (0..1) and whether it's hovered or held, for painting.
    slider: (f32, bool),
    /// Scripted pointer for the bin drop preview (screenshots), instead of the real one.
    drop_probe: Option<Pos2>,
    /// Clips drawn on the track being painted (item index, rect), reused between frames.
    shown: Vec<(usize, Rect)>,
    /// `RAZOR_TIMELINE_TRACE=1`: log each pan, zoom, scrub and playback frame (gap since the
    /// last frame, playhead, cost) to stderr.
    trace: bool,
    trace_at: Option<std::time::Instant>,
    /// Sequence tabs and the playhead and zoom of sequences in the background.
    pub tabs: seq_tabs::SeqTabs,
    /// (pps, scroll, width) right after fitting the sequence. While pps and scroll are still
    /// those, the view counts as "fitted" and fits again when the panel width changes (another
    /// page's timeline), so a fitted sequence stays whole on every page. Any zoom or scroll
    /// by hand ends it, and that zoom is then kept as is on every page.
    fitted: Option<(f64, f64, f32)>,
    /// Caption lanes (`captions.rs`): a cue being dragged, the cue whose text is being typed,
    /// and what the lane context menu was opened on (track, cue, time).
    cue_drag: Option<captions::CueDrag>,
    cue_edit: Option<captions::CueEdit>,
    cue_ctx: Option<(CaptionTrackId, Option<CueId>, Time)>,
    /// Keyframes on clips (`keys.rs`): the parameter each clip shows when picked in its menu,
    /// the selected key and a key being dragged.
    key_show: HashMap<ItemId, keys::KeyShow>,
    key_sel: Option<keys::KeyRef>,
    key_drag: Option<keys::KeyDrag>,
}

impl Default for TimelineView {
    fn default() -> Self {
        TimelineView {
            pps: 40.0,
            scroll: 0.0,
            scroll_y: 0.0,
            heights: HashMap::new(),
            tool: Tool::Selection,
            snapping: true,
            linked_selection: true,
            show_waveforms: true,
            show_thumbnails: true,
            render_bar: Vec::new(),
            actions: Vec::new(),
            last: None,
            last_ms: 0.0,
            script: None,
            chrome: chrome::Chrome::default(),
            drag: None,
            snaps: SnapSet::default(),
            snap_at: None,
            rows: Rows::default(),
            fit_rows_seen: false,
            sel: HashSet::new(),
            hl: HashSet::new(),
            peaks: Vec::new(),
            pending_click: None,
            ctx_hit: None,
            ruler_marker: None,
            renaming: None,
            marker_edit: None,
            fit_pending: true,
            reveal: None,
            zoom_request: None,
            hover: None,
            last_pointer: None,
            seq_seen: None,
            fit_now: true,
            zoom_anim: None,
            anim_at: None,
            drop_len: None,
            press: None,
            pointer_drag: false,
            press_dragged: false,
            slider_drag: None,
            slider: (0.0, false),
            drop_probe: None,
            shown: Vec::new(),
            trace: std::env::var("RAZOR_TIMELINE_TRACE").map(|v| !v.is_empty() && v != "0").unwrap_or(false),
            trace_at: None,
            tabs: Default::default(),
            fitted: None,
            cue_drag: None,
            cue_edit: None,
            cue_ctx: None,
            key_show: HashMap::new(),
            key_sel: None,
            key_drag: None,
        }
    }
}

/// Screen regions of the timeline panel.
#[derive(Copy, Clone, Debug)]
struct Regions {
    all: Rect,
    tools: Rect,
    corner: Rect,
    ruler: Rect,
    headers: Rect,
    tracks: Rect,
    vscroll: Rect,
    nav: Rect,
    zoom: Rect,
}

impl Regions {
    fn new(all: Rect, c: &chrome::Chrome) -> Regions {
        let l = all.left();
        let t = all.top();
        let hx = l + if c.tools { TOOLBAR_W } else { 0.0 };
        let tx = hx + if c.headers { HEADER_W } else { 0.0 };
        let r = (all.right() - if c.vscroll { VSCROLL_W } else { 0.0 }).max(tx + 10.0);
        let body_top = t + c.ruler_h;
        let body_bot = (all.bottom() - if c.nav { NAV_H } else { 0.0 }).max(body_top + 10.0);
        Regions {
            all,
            tools: Rect::from_min_max(pos2(l, t), pos2(hx, all.bottom())),
            corner: Rect::from_min_max(pos2(hx, t), pos2(tx, body_top)),
            ruler: Rect::from_min_max(pos2(tx, t), pos2(r, body_top)),
            headers: Rect::from_min_max(pos2(hx, body_top), pos2(tx, body_bot)),
            tracks: Rect::from_min_max(pos2(tx, body_top), pos2(r, body_bot)),
            vscroll: Rect::from_min_max(pos2(r, body_top), pos2(all.right(), body_bot)),
            nav: Rect::from_min_max(pos2(tx, body_bot), pos2(r, all.bottom())),
            zoom: Rect::from_min_max(pos2(hx, body_bot), pos2(tx, all.bottom())),
        }
    }
}

fn frames(d: Time, rate: Rate) -> Time {
    d.round_frame(rate)
}

/// Tools after which the column draws a group separator.
fn tool_group_ends(t: Tool) -> bool {
    matches!(t, Tool::TrackSelect | Tool::RateStretch | Tool::Razor | Tool::Slide | Tool::Zoom)
}

/// Where each tool button sits in the tool column, and the y of each group separator. One
/// layout for hit testing and painting. Buttons are 28 x 28 with 2 px between them and 9 px
/// around a separator; a short timeline (the Color page) shrinks them to fit, down to 20.
fn tool_layout(col: Rect) -> ([Rect; 11], [f32; 5]) {
    const TOP: f32 = 4.0;
    const GAP: f32 = 2.0;
    const SEP: f32 = 9.0;
    let fixed = TOP + 5.0 * GAP + 5.0 * SEP;
    let side = ((col.height() - fixed) / 11.0).floor().clamp(20.0, TOOL_BTN);
    // Centered in the column left of its divider, on whole pixels.
    let x = (col.left() + ((col.width() - 1.0 - side) / 2.0).floor()).round();
    let mut y = (col.top() + TOP).round();
    let mut rects = [Rect::NOTHING; 11];
    let mut seps = [0.0; 5];
    let mut si = 0;
    for (i, t) in Tool::ALL.into_iter().enumerate() {
        rects[i] = Rect::from_min_size(pos2(x, y), vec2(side, side));
        y += side;
        if tool_group_ends(t) && si < seps.len() {
            seps[si] = y + (SEP / 2.0).floor() + 0.5;
            si += 1;
            y += SEP;
        } else {
            y += GAP;
        }
    }
    (rects, seps)
}

impl TimelineView {
    pub fn fit(&mut self) {
        self.fit_pending = true;
    }
    /// Keep the current zoom on the first frame (screenshots with a set zoom).
    pub fn skip_fit(&mut self, seq: SequenceId) {
        self.fit_pending = false;
        self.seq_seen = Some(seq);
    }
    /// Scroll so `t` is on screen (keyboard seeks).
    pub fn reveal(&mut self, t: Time) {
        self.reveal = Some(t);
    }
    /// Zoom by `factor` around the playhead (keyboard + and -).
    pub fn zoom_by(&mut self, factor: f64) {
        self.zoom_request = Some(self.zoom_request.unwrap_or(1.0) * factor);
    }
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Track and time under a screen position (drag-and-drop from Explorer or the bin).
    pub fn drop_target(&self, cx: &AppCtx, pos: Pos2) -> Option<(Option<TrackId>, Option<TrackId>, Time)> {
        self.drop_at(cx, pos).map(|d| (d.video, d.audio, d.at))
    }

    /// `drop_target` plus the snap point. With snapping on, the drop's head (or its tail, when
    /// a bin drag is in flight and its length is known) locks to edges, markers, in/out and
    /// the playhead within `SNAP_PX`, like a clip move.
    pub fn drop_at(&self, cx: &AppCtx, pos: Pos2) -> Option<DropAt> {
        let g = self.last?;
        if !g.tracks.contains(pos) {
            return None;
        }
        let rate = cx.rate();
        let mut t = g.map.time(pos.x).max(Time::ZERO).round_frame(rate);
        let mut snapped = None;
        if self.snapping {
            if let Some((nt, at)) = drop_snap(cx, t, self.drop_len, g.map.dur(SNAP_PX)) {
                t = nt.max(Time::ZERO);
                snapped = Some(at);
            }
        }
        let (v, a) = self.drop_tracks(cx, pos, g.tracks);
        Some(DropAt { video: v, audio: a, at: t, snapped })
    }

    fn drop_tracks(&self, cx: &AppCtx, pos: Pos2, tracks: Rect) -> (Option<TrackId>, Option<TrackId>) {
        let cy = pos.y - tracks.top() + self.scroll_y;
        let s = cx.sequence();
        let row = self.rows.at(cy);
        let v = match row {
            Some(r) if r.kind == TrackKind::Video => Some(r.track),
            Some(_) => None,
            None => s.video_tracks.first().map(|t| t.id),
        };
        let a = match row {
            Some(r) if r.kind == TrackKind::Audio => Some(r.track),
            // Video dropped on V(n) puts its sound on A(n) when there is one.
            Some(r) => s.audio_tracks.get(r.index).or(s.audio_tracks.first()).map(|t| t.id),
            None => s.audio_tracks.first().map(|t| t.id),
        };
        (v, a)
    }

    /// The map the track area uses with the current zoom and scroll.
    fn map(&self, reg: &Regions) -> TimeMap {
        TimeMap { x0: reg.tracks.left(), scroll: self.scroll, pps: self.pps }
    }

    /// Where the zoom is heading (the current zoom when it isn't moving).
    fn zoom_target(&self) -> f64 {
        self.zoom_anim.map(|z| z.target).unwrap_or(self.pps)
    }

    /// Glide to `pps`, keeping the time under screen x `anchor_x` where it is. A new target
    /// while gliding takes over from wherever the zoom is now, so nothing jumps.
    fn zoom_to(&mut self, x0: f32, anchor_x: f32, pps: f64) {
        let target = pps.clamp(geom::MIN_PPS, geom::MAX_PPS);
        let anchor_x = anchor_x as f64;
        let anchor_t = self.scroll + (anchor_x - x0 as f64) / self.pps;
        self.zoom_anim = Some(ZoomAnim { target, anchor_x, anchor_t });
    }

    /// Glide to showing `scroll` at the left edge at `pps` (fit, zoom box). The zoom turns
    /// about the one screen x that shows the same time before and after.
    fn zoom_window(&mut self, x0: f32, scroll: f64, pps: f64) {
        let target = pps.clamp(geom::MIN_PPS, geom::MAX_PPS);
        let k = 1.0 / self.pps - 1.0 / target;
        if k.abs() < 1e-12 {
            self.zoom_anim = None;
            self.scroll = scroll.max(0.0);
            return;
        }
        let dx = (scroll - self.scroll) / k;
        self.zoom_anim = Some(ZoomAnim { target, anchor_x: x0 as f64 + dx, anchor_t: self.scroll + dx / self.pps });
    }

    /// Move the view by `ds` seconds. A glide in flight keeps going around the shifted anchor.
    fn scroll_by(&mut self, ds: f64) {
        let before = self.scroll;
        self.scroll = (self.scroll + ds).max(0.0);
        if let Some(z) = &mut self.zoom_anim {
            z.anchor_t += self.scroll - before;
        }
    }

    /// One frame of the zoom glide. Runs after every input this frame, right before painting.
    fn step_zoom(&mut self, ui: &egui::Ui, x0: f32) {
        if self.zoom_anim.is_none() {
            self.anim_at = None;
            return;
        }
        let now = std::time::Instant::now();
        // The first frame of a glide has no previous one: count it as one 60 Hz frame.
        let dt = self.anim_at.map(|a| (now - a).as_secs_f64()).unwrap_or(1.0 / 60.0).clamp(0.0, 0.05);
        self.anim_at = Some(now);
        if self.advance_zoom(x0, dt) {
            ui.ctx().request_repaint();
        } else {
            self.anim_at = None;
        }
    }

    /// Move the glide on by `dt` seconds. True while it still has somewhere to go.
    fn advance_zoom(&mut self, x0: f32, dt: f64) -> bool {
        let Some(z) = self.zoom_anim else { return false };
        let (cur, tgt) = (self.pps.ln(), z.target.ln());
        let next = cur + (tgt - cur) * (1.0 - (-dt / ZOOM_TAU).exp());
        let done = (tgt - next).abs() < 0.002;
        self.pps = if done { z.target } else { next.exp() };
        self.scroll = (z.anchor_t - (z.anchor_x - x0 as f64) / self.pps).max(0.0);
        if done {
            self.zoom_anim = None;
        }
        !done
    }

    /// Middle-button drag on the tracks or ruler (or the Hand tool) pans. It starts on the
    /// press, with no drag threshold, and the view follows the pointer 1:1 on every frame.
    fn pan(&mut self, ui: &egui::Ui, reg: &Regions) {
        // The Cut page's overview always fits, and its detail strip keeps the playhead centered:
        // neither pans.
        if self.chrome.fit_always || self.chrome.follow {
            return;
        }
        let (mid_pressed, prim_pressed, mid_down, prim_down, origin, latest) = ui.input(|i| {
            (
                i.pointer.button_pressed(PointerButton::Middle),
                i.pointer.primary_pressed(),
                i.pointer.button_down(PointerButton::Middle),
                i.pointer.primary_down(),
                i.pointer.press_origin(),
                i.pointer.latest_pos(),
            )
        });
        if self.drag.is_none() {
            let button = if mid_pressed {
                Some(PointerButton::Middle)
            } else if prim_pressed && self.tool == Tool::Hand {
                Some(PointerButton::Primary)
            } else {
                None
            };
            if let (Some(button), Some(p)) = (button, origin.or(latest)) {
                let area = if button == PointerButton::Middle { reg.tracks.union(reg.ruler) } else { reg.tracks };
                if area.contains(p) && ui.rect_contains_pointer(area) {
                    // A glide in flight stops where it is; the pan owns the view now.
                    self.zoom_anim = None;
                    self.drag = Some(Drag::Hand { start: p, scroll: self.scroll, scroll_y: self.scroll_y, button });
                    self.pointer_drag = true;
                }
            }
        }
        let Some(Drag::Hand { button, .. }) = self.drag else { return };
        if !self.pointer_drag {
            // Scripted (benchmark) pans move themselves.
            return;
        }
        if let Some(p) = latest {
            self.pan_to(p, reg);
        }
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        let down = if button == PointerButton::Middle { mid_down } else { prim_down };
        if !down {
            self.drag = None;
            self.pointer_drag = false;
        }
    }

    /// Put the view where a pan from the press to `p` puts it: the content under the press
    /// point stays under the pointer.
    fn pan_to(&mut self, p: Pos2, reg: &Regions) {
        let Some(Drag::Hand { start, scroll, scroll_y, .. }) = self.drag else { return };
        self.scroll = (scroll - (p.x - start.x) as f64 / self.pps).max(0.0);
        let max_y = (self.rows.total - reg.tracks.height() + 40.0).max(0.0);
        self.scroll_y = (scroll_y - (p.y - start.y)).clamp(0.0, max_y);
        if self.trace {
            // Content offset against pointer offset: equal means the view is glued to it.
            let moved = ((scroll - self.scroll) * self.pps) as f32;
            eprintln!("timeline trace: pan pointer dx {:.1} view dx {:.1}", p.x - start.x, moved);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, keymap: &Keymap, vis: &mut dyn ClipVisuals) {
        let started = std::time::Instant::now();
        let full = ui.available_rect_before_wrap();
        let body = if self.chrome.seq_tabs {
            let strip = Rect::from_min_max(full.min, pos2(full.right(), full.top() + seq_tabs::TABS_H));
            let mut acts = Vec::new();
            self.tabs.ui(ui, cx, strip, &mut acts);
            self.actions.extend(acts);
            Rect::from_min_max(pos2(full.left(), strip.bottom()), full.max)
        } else {
            full
        };
        let reg = Regions::new(body, &self.chrome);
        ui.allocate_rect(full, Sense::hover());
        if self.seq_seen != Some(cx.seq) {
            // Another sequence: keep this one's zoom for when it comes back, and show the new
            // one as it was left (fitted the first time).
            if let Some(old) = self.seq_seen {
                let v = self.tabs.views.entry(old).or_insert(seq_tabs::SeqView { playhead: Time::ZERO, pps: 0.0, scroll: 0.0, scroll_y: 0.0 });
                v.pps = self.pps;
                v.scroll = self.scroll;
                v.scroll_y = self.scroll_y;
            }
            self.seq_seen = Some(cx.seq);
            match self.tabs.views.get(&cx.seq) {
                Some(v) if v.pps > 0.0 && !self.chrome.fit_always && !self.chrome.follow => {
                    self.pps = v.pps;
                    self.scroll = v.scroll;
                    self.scroll_y = v.scroll_y;
                }
                _ => {
                    self.fit_pending = true;
                    self.fit_now = true;
                }
            }
            self.drag = None;
            self.zoom_anim = None;
            self.cue_drag = None;
            self.cue_edit = None;
            self.key_drag = None;
            self.key_sel = None;
        }
        if self.drag.is_none() {
            self.pointer_drag = false;
        }
        let rate = cx.rate();
        let body_h = reg.tracks.height();
        if self.chrome.fit_tracks {
            self.rows.build_fit(cx.sequence(), body_h);
            if self.rows.total <= body_h {
                self.scroll_y = 0.0;
            } else if !self.fit_rows_seen {
                // Too many tracks even at the smallest height: start with V1 in view.
                self.scroll_y = (self.rows.divider + layout::DIVIDER - body_h).max(0.0);
            }
        } else {
            self.rows.build(cx.sequence(), &self.heights);
        }
        self.fit_rows_seen = self.chrome.fit_tracks;
        self.scroll_y = self.scroll_y.clamp(0.0, (self.rows.total - body_h + 40.0).max(0.0));
        self.sel.clear();
        self.sel.extend(cx.selection.items.iter().copied());
        self.hl.clear();
        self.hl.extend(cx.highlight.iter().copied());

        let width = reg.tracks.width().max(1.0);
        if let Some((pps, scroll, w)) = self.fitted {
            // A fit still gliding there counts as fitted; the glide ends within rounding of it.
            let moved = (pps - self.pps).abs() > pps * 1e-6 || (scroll - self.scroll).abs() > 1e-4;
            if self.zoom_anim.is_none() && moved {
                self.fitted = None;
            } else if (w - width).abs() > 0.5 {
                self.fit_pending = true;
            }
        }
        if self.fit_pending || self.chrome.fit_always {
            self.fit_pending = false;
            let (pps, scroll) = geom::fit(cx.sequence().duration(), width);
            if self.fit_now || self.last.is_none() || self.chrome.fit_always {
                self.zoom_anim = None;
                self.pps = pps;
                self.scroll = scroll;
            } else {
                // `\` glides to the whole sequence like any other zoom.
                self.zoom_window(reg.tracks.left(), scroll, pps);
            }
            self.fit_now = false;
            self.fitted = Some((pps, scroll, width));
        }
        if let Some(f) = self.zoom_request.take() {
            let px = self.map(&reg).x(cx.playhead);
            let anchor = if px >= reg.tracks.left() && px <= reg.tracks.right() { px } else { reg.tracks.center().x };
            let target = self.zoom_target() * f;
            self.zoom_to(reg.tracks.left(), anchor, target);
        }
        let visible = width as f64 / self.pps;
        if let Some(t) = self.reveal.take() {
            let s = t.secs();
            if s < self.scroll || s > self.scroll + visible * 0.97 {
                self.scroll_by((s - visible * 0.1).max(0.0) - self.scroll);
            }
        }
        if cx.playing && self.drag.is_none() && !self.chrome.follow {
            // Page-scroll to follow playback, like Premiere.
            let s = cx.playhead.secs();
            if s > self.scroll + visible * 0.98 || s < self.scroll {
                self.scroll_by((s - visible * 0.02).max(0.0) - self.scroll);
            }
        }

        self.pan(ui, &reg);
        self.wheel(ui, cx, &reg);
        if self.chrome.follow && matches!(self.drag, None | Some(Drag::Tape { .. })) {
            // The playhead sits in the middle; negative scroll shows lead-in before zero.
            self.zoom_anim = None;
            self.scroll = cx.playhead.secs() - visible / 2.0;
        }
        self.run_script(ui, cx, &reg, rate);
        self.drop_len = self.bin_drag_len(ui.ctx(), cx);
        let map = self.map(&reg);
        self.last = Some(Geometry { tracks: reg.tracks, map });

        let id = ui.scope_id().with("timeline");
        if self.chrome.tools {
            self.tools_ui(ui, &reg, keymap, id);
        }
        ui.painter().rect_filled(reg.all, 0.0, theme::BG1);
        if self.chrome.headers {
            ui.painter().rect_filled(reg.corner, 0.0, theme::BG2);
            self.corner_ui(ui, cx, &reg, id, rate);
            self.headers_ui(ui, cx, &reg, id);
            self.caption_headers_ui(ui, cx, &reg, id);
        }
        self.ruler_ui(ui, cx, &reg, map, id, rate);
        let tracks_resp = ui.interact(reg.tracks, id.with("tracks"), Sense::click_and_drag());
        // Fade handles on audio clips sit on top of the track area (gaps/audio_clip.rs).
        if self.drag.is_none() {
            let clips = self.audio_clip_rects(cx, &reg, map);
            crate::gaps::audio_clip::handles(ui, cx, &clips, |t| map.x(t), |x| map.time(x));
        }
        self.tracks_ui(ui, cx, &reg, map, &tracks_resp, rate);
        self.captions_ui(ui, cx, &reg, map, id, rate);
        if self.chrome.nav {
            self.nav_ui(ui, cx, &reg, id);
            self.zoom_ui(ui, cx, &reg, id);
        }
        if self.chrome.vscroll {
            self.vscroll_ui(ui, &reg, id);
        }
        self.tape_ui(ui, cx, &reg);

        // Zoom glides step once per frame, after every input, so this frame's wheel notch or
        // slider move already shows in this frame's picture.
        let gliding = self.zoom_anim.is_some();
        self.step_zoom(ui, reg.tracks.left());
        // The map may have changed (zoom, pan, zoom box): paint with the current one.
        let map = self.map(&reg);
        self.last = Some(Geometry { tracks: reg.tracks, map });
        self.paint(ui, cx, &reg, map, rate, vis);
        self.cue_editor_ui(ui, cx, &reg, &map);
        self.popups(ui, cx);
        self.last_ms = started.elapsed().as_secs_f32() * 1000.0;
        if self.trace {
            let now = std::time::Instant::now();
            let gap = self.trace_at.map(|t| (now - t).as_secs_f32() * 1000.0).unwrap_or(0.0);
            self.trace_at = Some(now);
            let what = if gliding {
                "zoom"
            } else if matches!(self.drag, Some(Drag::Hand { .. })) {
                "pan"
            } else if cx.playing {
                "play"
            } else if matches!(self.drag, Some(Drag::Scrub)) {
                "scrub"
            } else {
                ""
            };
            if !what.is_empty() {
                eprintln!("timeline trace: {what} frame {gap:.1} ms after the last, playhead {:.3} s, pps {:.3}, timeline {:.2} ms", cx.playhead.secs(), self.pps, self.last_ms);
            }
        }
    }

    /// Total length of what a media bin drag would place (stills at the default length).
    fn bin_drag_len(&self, ctx: &egui::Context, cx: &AppCtx) -> Option<Time> {
        let d = egui::DragAndDrop::payload::<crate::panels::MediaDrag>(ctx)?;
        let mut len = Time::ZERO;
        for m in &d.media {
            let Some(info) = cx.project.media(*m).map(|x| &x.info) else { continue };
            if info.video.is_none() && info.audio.is_empty() {
                continue;
            }
            len += if info.duration >= Time::MAX { cx.project.default_still_duration() } else { info.duration };
        }
        (len > Time::ZERO).then_some(len)
    }

    fn wheel(&mut self, ui: &egui::Ui, cx: &mut AppCtx, reg: &Regions) {
        let over = ui.rect_contains_pointer(reg.all);
        if !over || self.chrome.fit_always {
            return;
        }
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let events: Vec<(egui::Vec2, egui::Modifiers, egui::MouseWheelUnit)> = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::MouseWheel { unit, delta, modifiers, .. } => Some((*delta, *modifiers, *unit)),
                    _ => None,
                })
                .collect()
        });
        for (delta, m, unit) in events {
            let k = match unit {
                egui::MouseWheelUnit::Point => 1.0,
                egui::MouseWheelUnit::Line => 48.0,
                egui::MouseWheelUnit::Page => reg.tracks.height(),
            };
            let d = delta * k;
            if m.ctrl || m.alt || m.command {
                // Notches add up on the target and the zoom glides there around the mouse.
                let anchor = pointer.map(|p| p.x).unwrap_or(reg.tracks.center().x).clamp(reg.tracks.left(), reg.tracks.right());
                let f = (1.0015f64).powf((d.y + d.x) as f64);
                let target = self.zoom_target() * f;
                self.zoom_to(reg.tracks.left(), anchor, target);
            } else if m.shift {
                self.scroll_y = (self.scroll_y - d.y - d.x).max(0.0);
            } else if self.chrome.follow {
                // The wheel pulls the tape: the playhead moves, a frame at a time at least.
                let px = if d.x.abs() > d.y.abs() { d.x } else { d.y };
                let rate = cx.rate();
                let step = Time::from_secs(-(px as f64) / self.pps);
                let step = if step.abs() < rate.frame_duration() { Time(rate.frame_duration().0 * step.0.signum()) } else { step };
                let t = (cx.playhead + step).max(Time::ZERO).round_frame(rate);
                cx.commands.push(Command::Seek(t));
                cx.playhead = t;
            } else {
                // Premiere: the wheel scrolls time.
                let px = if d.x.abs() > d.y.abs() { d.x } else { d.y };
                self.scroll_by(-px as f64 / self.pps);
            }
        }
    }

    fn tools_ui(&mut self, ui: &mut egui::Ui, reg: &Regions, keymap: &Keymap, id: Id) {
        let (rects, _) = tool_layout(reg.tools);
        for (t, r) in Tool::ALL.into_iter().zip(rects) {
            if r.top() >= reg.tools.bottom() {
                break;
            }
            let resp = ui.interact(r.intersect(reg.tools), id.with(("tool", t as u8)), Sense::click());
            let key = keymap.text(t.action());
            let resp = resp.on_hover_text(if key.is_empty() { t.action().label().to_string() } else { format!("{}  ({key})", t.action().label()) });
            // Picks on the press, like Premiere's tool panel.
            if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                self.tool = t;
            }
        }
    }

    fn corner_ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, reg: &Regions, id: Id, rate: Rate) {
        let tc = Rect::from_min_size(reg.corner.min + vec2(8.0, 5.0), vec2(112.0, 22.0));
        if let Some(t) = crate::shell::widgets::timecode_field(ui, id.with("tc"), tc, cx.playhead, rate, theme::ACCENT, 15.5) {
            cx.commands.push(Command::Seek(t.max(Time::ZERO)));
            self.reveal(t);
        }
        let bx = reg.corner.right() - 4.0;
        let toggles = [(Icon::Magnet, self.snapping, "Snap in Timeline (S)"), (Icon::Link, self.linked_selection, "Linked Selection")];
        for (i, (_icon, on, tip)) in toggles.into_iter().enumerate() {
            let r = Rect::from_min_size(pos2(bx - 24.0 * (i as f32 + 1.0), reg.corner.top() + 6.0), vec2(20.0, 20.0));
            let resp = ui.interact(r, id.with(("corner", i)), Sense::click()).on_hover_text(tip);
            if resp.clicked() {
                match i {
                    0 => self.snapping = !on,
                    _ => self.linked_selection = !on,
                }
            }
        }
    }

    fn headers_ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, reg: &Regions, id: Id) {
        let seq = cx.seq;
        let ptr = ui.input(|i| i.pointer.hover_pos());
        for ri in 0..self.rows.rows.len() {
            let row = self.rows.rows[ri];
            let top = reg.headers.top() + row.y - self.scroll_y;
            let rect = Rect::from_min_size(pos2(reg.headers.left(), top), vec2(HEADER_W, row.h));
            if rect.bottom() < reg.headers.top() || rect.top() > reg.headers.bottom() {
                continue;
            }
            let Some((buttons, name)) = cx.sequence().track(row.track).map(|t| (header_buttons(t, rect), t.name.clone())) else { continue };
            let name_right = name_area_right(&buttons, rect);
            for (bi, b) in buttons.into_iter().enumerate() {
                if b.rect.bottom() > reg.headers.bottom() || b.rect.top() < reg.headers.top() {
                    continue;
                }
                let resp = ui.interact(b.rect, id.with(("hdr", row.track, bi)), Sense::click()).on_hover_text(b.tip);
                if resp.clicked() {
                    let label = b.tip;
                    let f = b.toggle;
                    cx.edit(label, |p| p.update_track(seq, row.track, |t| f(t)));
                }
            }
            // Name: double-click renames.
            // It stops short of the buttons: egui gives a click to the last widget under the
            // pointer, so a name area over them took every lock, mute, solo and eye click.
            let name_rect = Rect::from_min_max(pos2(rect.left() + 34.0, rect.top()), pos2(name_right, (rect.top() + 22.0).min(rect.bottom())));
            let name_resp = ui.interact(name_rect, id.with(("name", row.track)), Sense::click());
            if name_resp.double_clicked() {
                self.renaming = Some((row.track, name.clone()));
            }
            name_resp.context_menu(|ui| self.track_menu(ui, cx, row.track, &name, row.kind, row.index));
            // Height drag on the bottom edge.
            let grip = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 4.0), pos2(rect.right(), rect.bottom() + 2.0));
            let g = ui.interact(grip, id.with(("grip", row.track)), Sense::drag());
            if g.hovered() || g.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
            if g.drag_started() {
                self.drag = Some(Drag::TrackHeight { track: row.track, h0: row.h, y0: ptr.map(|p| p.y).unwrap_or(rect.bottom()) });
            }
        }
        if let Some(Drag::TrackHeight { track, h0, y0 }) = &self.drag {
            let (track, h0, y0) = (*track, *h0, *y0);
            if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
                let h = (h0 + p.y - y0).clamp(layout::MIN_HEIGHT, layout::MAX_HEIGHT);
                self.heights.insert(track, h);
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                self.drag = None;
            }
        }
    }

    fn track_menu(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, track: TrackId, name: &str, kind: TrackKind, index: usize) {
        let seq = cx.seq;
        let word = if kind == TrackKind::Video { "Video" } else { "Audio" };
        if ui.button("Rename").clicked() {
            self.renaming = Some((track, name.to_string()));
            ui.close();
        }
        ui.separator();
        let above = if kind == TrackKind::Video { index + 1 } else { index };
        let below = if kind == TrackKind::Video { index } else { index + 1 };
        if ui.button(format!("Add {word} Track Above")).clicked() {
            cx.edit("Add Track", |p| p.add_track(seq, kind, Some(above)).map(|_| ()));
            ui.close();
        }
        if ui.button(format!("Add {word} Track Below")).clicked() {
            cx.edit("Add Track", |p| p.add_track(seq, kind, Some(below)).map(|_| ()));
            ui.close();
        }
        let other = if kind == TrackKind::Video { TrackKind::Audio } else { TrackKind::Video };
        if ui.button(format!("Add {} Track", if other == TrackKind::Video { "Video" } else { "Audio" })).clicked() {
            cx.edit("Add Track", |p| p.add_track(seq, other, None).map(|_| ()));
            ui.close();
        }
        let n = if kind == TrackKind::Video { cx.sequence().video_tracks.len() } else { cx.sequence().audio_tracks.len() };
        if ui.add_enabled(n > 1, egui::Button::new("Delete Track")).clicked() {
            cx.edit("Delete Track", |p| p.remove_track(seq, track));
            cx.prune_selection();
            ui.close();
        }
        ui.separator();
        if ui.button("Close Gaps").clicked() {
            cx.edit("Close Gaps", |p| p.close_gaps(seq, track));
            ui.close();
        }
    }

    fn ruler_ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, reg: &Regions, map: TimeMap, id: Id, rate: Rate) {
        let resp = ui.interact(reg.ruler, id.with("ruler"), Sense::click_and_drag());
        let pos = ui.input(|i| i.pointer.interact_pos());
        let marker_at = |p: Pos2, cx: &AppCtx| -> Option<MarkerId> {
            if p.y < reg.ruler.top() + 12.0 {
                return None;
            }
            cx.sequence().markers.iter().filter(|m| (map.x(m.time) - p.x).abs() <= 6.0).min_by(|a, b| (map.x(a.time) - p.x).abs().total_cmp(&(map.x(b.time) - p.x).abs())).map(|m| m.id)
        };
        if resp.hovered() {
            if let Some(p) = pos {
                self.ruler_marker = marker_at(p, cx);
                if let Some(m) = self.ruler_marker {
                    if let Some(mk) = cx.sequence().markers.iter().find(|k| k.id == m) {
                        if !mk.name.is_empty() || !mk.note.is_empty() {
                            let txt = if mk.note.is_empty() { mk.name.clone() } else { format!("{}\n{}", mk.name, mk.note) };
                            resp.clone().on_hover_text(txt);
                        }
                    }
                }
            }
        }
        let shift = ui.input(|i| i.modifiers.shift);
        if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
            if let Some(p) = pos {
                if let Some(m) = marker_at(p, cx) {
                    cx.selection.marker = Some(m);
                    let t0 = cx.sequence().markers.iter().find(|k| k.id == m).map(|k| k.time).unwrap_or(Time::ZERO);
                    self.drag = Some(Drag::Marker { id: m, t0, origin_x: p.x, now: t0 });
                    self.build_snaps(cx, &[], true);
                } else if self.chrome.follow {
                    self.drag = Some(Drag::Tape { x0: p.x, t0: cx.playhead });
                    cx.commands.push(Command::Pause);
                } else {
                    self.drag = Some(Drag::Scrub);
                    cx.commands.push(Command::Pause);
                    self.build_snaps(cx, &[], false);
                }
            }
        }
        if resp.double_clicked() {
            if let Some(m) = pos.and_then(|p| marker_at(p, cx)) {
                if let Some(mk) = cx.sequence().markers.iter().find(|k| k.id == m) {
                    self.marker_edit = Some((m, mk.name.clone(), mk.note.clone()));
                }
            }
        }
        if matches!(self.drag, Some(Drag::Scrub)) {
            if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
                let mut t = map.time(p.x).max(Time::ZERO).floor_frame(rate);
                self.snap_at = None;
                if shift && self.snapping {
                    if let Some(s) = self.snaps.nearest(t, map.dur(SNAP_PX)) {
                        t = s;
                        self.snap_at = Some(s);
                    }
                }
                if t != cx.playhead {
                    // The shell seeks the engine after the panels draw; move the playhead now
                    // so this frame already paints it under the pointer, not one frame behind.
                    cx.playhead = t;
                    cx.commands.push(Command::Seek(t));
                    ui.ctx().request_repaint();
                }
                self.edge_scroll(ui, reg, p);
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                self.drag = None;
                self.snap_at = None;
            }
        }
        match &mut self.drag {
            Some(Drag::Marker { id: mid, t0, origin_x, now }) => {
                if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
                    let mut t = (*t0 + frames(map.dur(p.x - *origin_x), rate)).max(Time::ZERO);
                    self.snap_at = None;
                    if self.snapping {
                        if let Some(s) = self.snaps.nearest(t, map.dur(SNAP_PX)) {
                            if s != *t0 {
                                t = s;
                                self.snap_at = Some(s);
                            }
                        }
                    }
                    *now = t;
                }
                if !ui.input(|i| i.pointer.primary_down()) {
                    let (m, t0, now) = (*mid, *t0, *now);
                    self.drag = None;
                    self.snap_at = None;
                    if now != t0 {
                        let seq = cx.seq;
                        cx.edit("Move Marker", |p| p.update_marker(seq, m, |k| k.time = now));
                    }
                }
            }
            _ => {}
        }
        if ui.input(|i| i.pointer.secondary_pressed()) && resp.hovered() {
            self.ruler_marker = pos.and_then(|p| marker_at(p, cx));
            self.ctx_hit = pos.map(|p| Hit::Empty { track: None, t: map.time(p.x).max(Time::ZERO).floor_frame(rate) });
        }
        resp.context_menu(|ui| {
            let seq = cx.seq;
            if let Some(m) = self.ruler_marker {
                if ui.button("Edit Marker...").clicked() {
                    if let Some(mk) = cx.sequence().markers.iter().find(|k| k.id == m) {
                        self.marker_edit = Some((m, mk.name.clone(), mk.note.clone()));
                    }
                    ui.close();
                }
                ui.menu_button("Marker Color", |ui| {
                    for l in theme::LABELS {
                        if ui.button(format!("{l:?}")).clicked() {
                            cx.edit("Marker Color", |p| p.update_marker(seq, m, |k| k.color = l));
                            ui.close();
                        }
                    }
                });
                if ui.button("Delete Marker").clicked() {
                    cx.edit("Delete Marker", |p| p.remove_marker(seq, m));
                    ui.close();
                }
                ui.separator();
            }
            let t = match self.ctx_hit {
                Some(Hit::Empty { t, .. }) => t,
                _ => cx.playhead,
            };
            if ui.button("Add Marker Here").clicked() {
                cx.edit("Add Marker", |p| p.add_marker(seq, t, "", MarkerKind::Standard, Label::None).map(|_| ()));
                ui.close();
            }
            if ui.button("Mark In Here").clicked() {
                let (i, o) = edit::with_in(cx.sequence(), t);
                cx.edit("Mark In", |p| p.set_marks(seq, i, o));
                ui.close();
            }
            if ui.button("Mark Out Here").clicked() {
                let (i, o) = edit::with_out(cx.sequence(), t);
                cx.edit("Mark Out", |p| p.set_marks(seq, i, o));
                ui.close();
            }
            if ui.button("Clear In and Out").clicked() {
                self.actions.push(Action::ClearInOut);
                ui.close();
            }
        });
    }

    /// Snap points: every item edge except `skip`'s, markers, in/out, zero, and the playhead
    /// (left out while scrubbing it).
    fn build_snaps(&mut self, cx: &AppCtx, skip: &[ItemId], with_playhead: bool) {
        self.snaps.clear();
        let s = cx.sequence();
        self.snaps.push(Time::ZERO);
        if with_playhead {
            self.snaps.push(cx.playhead);
        }
        for t in s.tracks() {
            for it in &t.items {
                if !skip.contains(&it.id) {
                    self.snaps.push(it.start);
                    self.snaps.push(it.end());
                }
            }
        }
        for m in &s.markers {
            self.snaps.push(m.time);
        }
        for c in &s.captions {
            for q in &c.cues {
                self.snaps.push(q.start);
                self.snaps.push(q.end);
            }
        }
        if let Some(t) = s.mark_in {
            self.snaps.push(t);
        }
        if let Some(t) = s.mark_out {
            self.snaps.push(t);
        }
        self.snaps.finish();
    }

    /// What's under a screen position in the track area.
    pub fn hit(&self, cx: &AppCtx, map: &TimeMap, tracks: Rect, pos: Pos2) -> Hit {
        let t = map.time(pos.x);
        let cy = pos.y - tracks.top() + self.scroll_y;
        let Some(row) = self.rows.at(cy) else { return Hit::Empty { track: None, t } };
        let Some(track) = cx.sequence().track(row.track) else { return Hit::Empty { track: None, t } };
        let ry = cy - row.y;
        if ry < (row.h * 0.5).max(12.0) {
            for x in &track.transitions {
                // Cheap reject on the cut before transition_range walks the items.
                if (x.at - t).abs() > x.duration {
                    continue;
                }
                let r = track.transition_range(x);
                if pos.x >= map.x(r.start) && pos.x <= map.x(r.end) {
                    return Hit::Transition { id: x.id, track: track.id };
                }
            }
        }
        let i = track.items.partition_point(|it| it.end() <= t);
        let check = |it: &Item| -> Option<Zone> {
            let (x0, x1) = (map.x(it.start), map.x(it.end()));
            let e = EDGE_PX.min((x1 - x0) / 3.0);
            if pos.x >= x0 - EDGE_PX && pos.x <= x0 + e {
                Some(Zone::Head)
            } else if pos.x >= x1 - e && pos.x <= x1 + EDGE_PX {
                Some(Zone::Tail)
            } else if pos.x > x0 && pos.x < x1 {
                Some(Zone::Body)
            } else {
                None
            }
        };
        // The item under the pointer wins; otherwise an edge just outside a neighbour.
        if let Some(it) = track.items.get(i).filter(|it| it.start <= t) {
            if let Some(z) = check(it) {
                return Hit::Item { item: it.id, track: track.id, zone: z };
            }
        }
        for j in [i.wrapping_sub(1), i] {
            if let Some(it) = track.items.get(j) {
                if let Some(z @ (Zone::Head | Zone::Tail)) = check(it) {
                    return Hit::Item { item: it.id, track: track.id, zone: z };
                }
            }
        }
        Hit::Empty { track: Some(track.id), t }
    }

    fn select_item(&mut self, cx: &mut AppCtx, item: ItemId, modifiers: egui::Modifiers) {
        // Linked clips and groups come along; Alt picks just the one clip (Premiere).
        let group = if modifiers.alt {
            vec![item]
        } else if self.linked_selection {
            cx.project.expand_selection(cx.seq, &[item])
        } else {
            cx.project.expand_grouped(cx.seq, &[item])
        };
        cx.selection.transition = None;
        cx.selection.marker = None;
        cx.selection.cue = None;
        self.key_sel = None;
        if modifiers.shift || modifiers.ctrl || modifiers.command {
            if cx.selection.items.contains(&item) {
                cx.selection.items.retain(|i| !group.contains(i));
            } else {
                for g in group {
                    if !cx.selection.items.contains(&g) {
                        cx.selection.items.push(g);
                    }
                }
            }
        } else if cx.selection.items.contains(&item) {
            self.pending_click = Some(item);
        } else {
            cx.selection.items = group;
        }
        if let Some(it) = cx.sequence().item(item) {
            if let Some(e) = it.effects.first() {
                cx.selection.effect = Some((item, e.id));
            }
        }
    }

    /// (track, item, content rect) of the audio clips on screen, tall enough for fade handles.
    fn audio_clip_rects(&self, cx: &AppCtx, reg: &Regions, map: TimeMap) -> Vec<(TrackId, ItemId, Rect)> {
        let s = cx.sequence();
        let (t0, t1) = (map.time(reg.tracks.left()), map.time(reg.tracks.right()));
        let mut out = Vec::new();
        for row in &self.rows.rows {
            let top = reg.tracks.top() + row.y - self.scroll_y;
            if top + row.h < reg.tracks.top() || top > reg.tracks.bottom() || row.h < 26.0 {
                continue;
            }
            let Some(track) = s.track(row.track).filter(|t| t.kind == TrackKind::Audio) else { continue };
            for it in track.items.iter().filter(|i| i.end() > t0 && i.start < t1) {
                // Same geometry as draw.rs: the body, then the part under the 16 px name strip.
                let r = Rect::from_min_max(pos2(map.x(it.start), top + 1.0 + 16.0), pos2(map.x(it.end()), top + row.h - 2.0));
                if r.width() >= 24.0 {
                    out.push((track.id, it.id, r.intersect(reg.tracks)));
                }
            }
        }
        out
    }

    fn tracks_ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, reg: &Regions, map: TimeMap, resp: &Response, rate: Rate) {
        let (pressed, mods, ptr, press_origin, down) = ui.input(|i| (i.pointer.primary_pressed(), i.modifiers, i.pointer.latest_pos(), i.pointer.press_origin(), i.pointer.primary_down()));
        // Hover feedback.
        self.hover = None;
        if resp.hovered() && self.drag.is_none() {
            if let Some(p) = ui.input(|i| i.pointer.hover_pos()) {
                let h = self.hit(cx, &map, reg.tracks, p);
                let on_key = self.tool == Tool::Selection && self.key_hit(cx, &map, reg.tracks, p).is_some();
                ui.ctx().set_cursor_icon(if on_key { CursorIcon::Grab } else { self.cursor_for(h, mods) });
                self.hover = Some((h, p));
            }
        }
        // Keep the tool's cursor for the whole drag, even when the pointer leaves the clip.
        match &self.drag {
            Some(Drag::Live { kind: Live::Slip | Live::Slide, .. }) => ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal),
            Some(Drag::Live { .. }) => ui.ctx().set_cursor_icon(CursorIcon::ResizeColumn),
            _ => {}
        }
        // A press on a keyframe diamond picks the key, not the clip under it.
        let mut on_key = None;
        if pressed && resp.hovered() && self.tool == Tool::Selection {
            if let Some(p) = press_origin.or(ptr) {
                on_key = self.key_hit(cx, &map, reg.tracks, p);
            }
        }
        if let Some(k) = &on_key {
            self.pending_click = None;
            self.select_key(cx, k);
            // Remember the press so travel past `DRAG_PX` drags the key.
            if self.drag.is_none() {
                self.press = press_origin.or(ptr);
            }
            self.press_dragged = false;
        } else if pressed && resp.hovered() {
            if let Some(p) = press_origin.or(ptr) {
                if self.drag.is_none() {
                    self.press = Some(p);
                }
                self.press_dragged = false;
                let h = self.hit(cx, &map, reg.tracks, p);
                self.pending_click = None;
                match (self.tool, h) {
                    (Tool::TrackSelect, h) => {
                        let t = match h {
                            Hit::Item { item, .. } => cx.sequence().item(item).map(|i| i.start).unwrap_or(map.time(p.x)),
                            Hit::Empty { t, .. } => t,
                            Hit::Transition { .. } => map.time(p.x),
                        };
                        let only = match h {
                            Hit::Item { track, .. } | Hit::Transition { track, .. } | Hit::Empty { track: Some(track), .. } if mods.shift => Some(track),
                            _ => None,
                        };
                        let s = cx.sequence();
                        let mut items: Vec<ItemId> = s
                            .tracks()
                            .filter(|tr| only.map(|o| o == tr.id).unwrap_or(true) && !tr.locked)
                            .flat_map(|tr| tr.items.iter().filter(|i| i.end() > t && i.start >= t - Time(1)).map(|i| i.id))
                            .collect();
                        if items.is_empty() {
                            items = s.tracks().filter(|tr| only.map(|o| o == tr.id).unwrap_or(true)).flat_map(|tr| tr.items.iter().filter(|i| i.end() > t).map(|i| i.id)).collect();
                        }
                        cx.selection.items = items;
                    }
                    (Tool::Hand | Tool::Zoom | Tool::Razor | Tool::Text, _) => {}
                    (_, Hit::Item { item, .. }) => self.select_item(cx, item, mods),
                    (_, Hit::Transition { id, .. }) => {
                        cx.selection.transition = Some(id);
                        cx.selection.items.clear();
                        cx.selection.marker = None;
                    }
                    (_, Hit::Empty { .. }) => {}
                }
            }
        }
        if ui.input(|i| i.pointer.secondary_pressed()) && resp.hovered() {
            if let Some(p) = ptr {
                let h = self.hit(cx, &map, reg.tracks, p);
                if let Hit::Item { item, .. } = h {
                    if !cx.selection.items.contains(&item) {
                        self.select_item(cx, item, egui::Modifiers::NONE);
                    }
                }
                if let Hit::Transition { id, .. } = h {
                    cx.selection.transition = Some(id);
                }
                self.ctx_hit = Some(h);
            }
        }

        // Drags: a press becomes a drag after `DRAG_PX` of travel (egui's own threshold is 6 px),
        // then follows the pointer every frame until the button comes up. Middle-button and
        // Hand tool pans are `pan`'s. A press on a keyframe diamond drags the key.
        if self.drag.is_none() && self.key_drag.is_none() {
            if let (Some(origin), Some(p)) = (self.press, ptr) {
                if down && (p - origin).length() >= DRAG_PX {
                    self.press = None;
                    match (self.tool == Tool::Selection).then(|| self.key_hit(cx, &map, reg.tracks, origin)).flatten() {
                        Some(k) => {
                            self.start_key_drag(cx, k, origin.x);
                            self.press_dragged = true;
                        }
                        None => {
                            self.start_drag(cx, &map, reg, origin, mods, rate);
                            if self.drag.is_some() {
                                self.pointer_drag = true;
                                self.press_dragged = true;
                            }
                        }
                    }
                }
            }
        }
        if self.key_drag.is_some() {
            if let Some(p) = ptr {
                self.update_key_drag(cx, &map, p.x, mods);
            }
            if !down {
                self.finish_key_drag(cx);
            }
        }
        if !down {
            self.press = None;
        }
        if self.pointer_drag && matches!(self.drag, Some(Drag::Move { .. } | Drag::Live { .. } | Drag::Marquee { .. } | Drag::ZoomBox { .. })) {
            if let Some(p) = ptr {
                self.update_drag(ui, cx, reg, p, mods, rate);
            }
            if !down {
                self.pointer_drag = false;
                self.finish_drag(cx, reg, mods, rate);
            }
        }

        if resp.clicked() && !self.press_dragged {
            if let Some(p) = ptr {
                self.click(cx, &map, reg, p, mods, rate);
            }
        }
        if resp.double_clicked() {
            if let Some(p) = ptr {
                if let Hit::Item { item, .. } = self.hit(cx, &map, reg.tracks, p) {
                    let t = map.time(p.x);
                    if let Some(c) = cx.sequence().item(item).and_then(|i| open_item(i, t)) {
                        cx.commands.push(c);
                    }
                }
            }
        }
        resp.context_menu(|ui| self.item_menu(ui, cx));
    }

    fn cursor_for(&self, h: Hit, mods: egui::Modifiers) -> CursorIcon {
        match (self.tool, h) {
            (Tool::Hand, _) => CursorIcon::Grab,
            (Tool::Zoom, _) => {
                if mods.alt {
                    CursorIcon::ZoomOut
                } else {
                    CursorIcon::ZoomIn
                }
            }
            (Tool::Razor, Hit::Item { .. }) => CursorIcon::Crosshair,
            (Tool::Text, _) => CursorIcon::Text,
            (Tool::Selection, Hit::Item { zone: Zone::Head | Zone::Tail, .. }) => CursorIcon::ResizeColumn,
            (Tool::Ripple | Tool::Roll | Tool::RateStretch, Hit::Item { .. }) => CursorIcon::ResizeColumn,
            (Tool::Slip | Tool::Slide, Hit::Item { .. }) => CursorIcon::ResizeHorizontal,
            (Tool::Selection | Tool::TrackSelect, Hit::Item { .. }) => CursorIcon::Default,
            _ => CursorIcon::Default,
        }
    }

    fn start_drag(&mut self, cx: &mut AppCtx, map: &TimeMap, reg: &Regions, p: Pos2, mods: egui::Modifiers, rate: Rate) {
        let h = self.hit(cx, map, reg.tracks, p);
        self.pending_click = None;
        let _ = rate;
        match (self.tool, h) {
            // `pan` already took the press.
            (Tool::Hand, _) => {}
            (Tool::Zoom, _) => self.drag = Some(Drag::ZoomBox { start: p }),
            (Tool::Razor | Tool::Text, _) => {}
            (Tool::Selection | Tool::TrackSelect, Hit::Item { zone: Zone::Body, item, .. }) | (Tool::TrackSelect, Hit::Item { item, .. }) => {
                self.start_move(cx, item, map.time(p.x));
            }
            (Tool::Selection, Hit::Item { item, zone, .. }) => {
                let edge = if zone == Zone::Head { Edge::Head } else { Edge::Tail };
                let mode = if self.chrome.ripple_trims { TrimMode::Ripple } else { TrimMode::Normal };
                self.start_live(cx, item, Live::Trim { edge, mode }, map.time(p.x), mods);
            }
            (Tool::Ripple | Tool::Roll | Tool::RateStretch, Hit::Item { item, zone, .. }) => {
                let edge = match zone {
                    Zone::Head => Edge::Head,
                    Zone::Tail => Edge::Tail,
                    Zone::Body => {
                        let it = cx.sequence().item(item);
                        let mid = it.map(|i| map.x(i.start) + map.px(i.duration) / 2.0).unwrap_or(p.x);
                        if p.x < mid { Edge::Head } else { Edge::Tail }
                    }
                };
                let kind = match self.tool {
                    Tool::Ripple => Live::Trim { edge, mode: TrimMode::Ripple },
                    Tool::Roll => Live::Trim { edge, mode: TrimMode::Roll },
                    _ => Live::Stretch { edge },
                };
                self.start_live(cx, item, kind, map.time(p.x), mods);
            }
            (Tool::Slip, Hit::Item { item, .. }) => self.start_live(cx, item, Live::Slip, map.time(p.x), mods),
            (Tool::Slide, Hit::Item { item, .. }) => self.start_live(cx, item, Live::Slide, map.time(p.x), mods),
            (_, Hit::Empty { .. }) if self.chrome.follow && self.tool == Tool::Selection && !(mods.shift || mods.ctrl) => {
                self.drag = Some(Drag::Tape { x0: p.x, t0: cx.playhead });
                cx.commands.push(Command::Pause);
            }
            (_, Hit::Empty { .. }) | (_, Hit::Transition { .. }) => {
                if matches!(self.tool, Tool::Selection | Tool::TrackSelect) {
                    self.drag = Some(Drag::Marquee { start: p, additive: mods.shift || mods.ctrl });
                }
            }
        }
    }

    fn start_move(&mut self, cx: &mut AppCtx, grab: ItemId, origin_t: Time) {
        if !cx.selection.items.contains(&grab) {
            cx.selection.items = vec![grab];
        }
        let s = cx.sequence();
        let mut items = Vec::new();
        let mut grab_info = None;
        let (nv, na) = (s.video_tracks.len() as i32, s.audio_tracks.len() as i32);
        let mut lo = i32::MIN;
        let mut hi = i32::MAX;
        let mut earliest = Time::MAX;
        for (list, kind) in [(&s.video_tracks, TrackKind::Video), (&s.audio_tracks, TrackKind::Audio)] {
            for (ti, t) in list.iter().enumerate() {
                if t.locked {
                    continue;
                }
                for it in t.items.iter().filter(|i| cx.selection.items.contains(&i.id)) {
                    items.push(Moving { item: it.id, kind, index: ti, start: it.start, duration: it.duration, color: theme::clip_color(&it.kind, it.label) });
                    let n = if kind == TrackKind::Video { nv } else { na };
                    lo = lo.max(-(ti as i32));
                    hi = hi.min(n - 1 - ti as i32);
                    earliest = earliest.min(it.start);
                    if it.id == grab {
                        grab_info = Some((kind, ti, it.start, it.end()));
                    }
                }
            }
        }
        let Some(grab_info) = grab_info else { return };
        let skip: Vec<ItemId> = items.iter().map(|m| m.item).collect();
        self.build_snaps(cx, &skip, true);
        self.drag = Some(Drag::Move { origin_t, grab: grab_info, items, dtrack_range: (lo, hi), earliest, delta: Time::ZERO, dtrack: 0 });
    }

    fn start_live(&mut self, cx: &mut AppCtx, item: ItemId, kind: Live, origin_t: Time, mods: egui::Modifiers) {
        let s = cx.sequence();
        let Some(it) = s.item(item) else { return };
        if s.track_of(item).map(|t| t.locked).unwrap_or(true) {
            cx.status("Track is locked");
            return;
        }
        let edges = match kind {
            Live::Trim { edge: Edge::Head, .. } | Live::Stretch { edge: Edge::Head } => [it.start, it.start],
            Live::Trim { edge: Edge::Tail, .. } | Live::Stretch { edge: Edge::Tail } => [it.end(), it.end()],
            Live::Slide => [it.start, it.end()],
            Live::Slip => [it.start, it.end()],
        };
        // Linked partners follow (Alt breaks the link for this drag, as in Premiere).
        let mut items = vec![item];
        if self.linked_selection && !mods.alt {
            for id in cx.project.expand_linked(cx.seq, &[item]) {
                if id == item {
                    continue;
                }
                let Some(o) = s.item(id) else { continue };
                let same_edge = match kind {
                    // A ripple moves everything after the edit, so the partner follows whatever its
                    // own edge (an L or J cut): left behind, its track would slip out of sync.
                    Live::Trim { mode: TrimMode::Ripple, .. } => true,
                    // Slip and slide change where the picture sits against its media; the sound has
                    // to make the same move or it drifts, split edit or not.
                    Live::Slip | Live::Slide => true,
                    Live::Trim { edge: Edge::Head, .. } | Live::Stretch { edge: Edge::Head } => o.start == it.start,
                    Live::Trim { edge: Edge::Tail, .. } | Live::Stretch { edge: Edge::Tail } => o.end() == it.end(),
                    _ => o.start == it.start && o.end() == it.end(),
                };
                if same_edge {
                    items.push(id);
                }
            }
        }
        let track = s.track_of(item).unwrap();
        let idx = track.index_of(item).unwrap();
        let gap_before = if idx > 0 { it.start - track.items[idx - 1].end() } else { it.start };
        let (start0, dur0) = (it.start, it.duration);
        let base = Box::new(s.clone());
        let label = match kind {
            Live::Trim { mode: TrimMode::Normal, .. } => "Trim",
            Live::Trim { mode: TrimMode::Ripple, .. } => "Ripple Edit",
            Live::Trim { mode: TrimMode::Roll, .. } => "Rolling Edit",
            Live::Stretch { .. } => "Rate Stretch",
            Live::Slip => "Slip",
            Live::Slide => "Slide",
        };
        self.build_snaps(cx, &items, true);
        cx.history.begin(label, &cx.project);
        self.drag = Some(Drag::Live { kind, items, edges, origin_t, last_raw: None, applied: Time::ZERO, base, start0, dur0, gap_before });
    }

    fn edge_scroll(&mut self, ui: &egui::Ui, reg: &Regions, p: Pos2) {
        let margin = 28.0;
        let mut v = 0.0;
        if p.x < reg.tracks.left() + margin {
            v = (p.x - (reg.tracks.left() + margin)) / margin;
        } else if p.x > reg.tracks.right() - margin {
            v = (p.x - (reg.tracks.right() - margin)) / margin;
        }
        if v != 0.0 {
            let dt = ui.input(|i| i.stable_dt).min(0.05) as f64;
            self.scroll_by(v.clamp(-3.0, 3.0) as f64 * 900.0 * dt / self.pps);
            ui.ctx().request_repaint();
        }
    }

    fn update_drag(&mut self, ui: &egui::Ui, cx: &mut AppCtx, reg: &Regions, p: Pos2, mods: egui::Modifiers, rate: Rate) {
        let map = TimeMap { x0: reg.tracks.left(), scroll: self.scroll, pps: self.pps };
        let tol = map.dur(SNAP_PX);
        let snapping = self.snapping;
        self.last_pointer = Some(p);
        let mut auto_scroll = false;
        // Offsets are measured in sequence time, so a drag held at the edge while the view
        // scrolls keeps carrying the clip along.
        let now = map.time(p.x);
        match &mut self.drag {
            Some(Drag::Move { origin_t, grab, items: _, dtrack_range, earliest, delta, dtrack }) => {
                let mut d = frames(now - *origin_t, rate).max(-*earliest);
                self.snap_at = None;
                if snapping {
                    if let Some((nd, at)) = self.snaps.snap_delta(&[grab.2, grab.3], d, tol) {
                        if nd >= -*earliest {
                            d = nd;
                            self.snap_at = Some(at);
                        }
                    }
                }
                *delta = d;
                let cy = p.y - reg.tracks.top() + self.scroll_y;
                let row = match self.rows.at(cy) {
                    Some(r) if r.kind == grab.0 => Some(*r),
                    _ => self.rows.nearest_of_kind(grab.0, cy).copied(),
                };
                if let Some(r) = row {
                    *dtrack = (r.index as i32 - grab.1 as i32).clamp(dtrack_range.0, dtrack_range.1);
                }
                auto_scroll = true;
            }
            Some(Drag::Live { kind, items, edges, origin_t, last_raw, applied, base, start0, dur0, gap_before }) => {
                let mut raw = frames(now - *origin_t, rate);
                self.snap_at = None;
                if snapping && *kind != Live::Slip {
                    let e: &[Time] = if *kind == Live::Slide { &edges[..] } else { &edges[..1] };
                    if let Some((nd, at)) = self.snaps.snap_delta(e, raw, tol) {
                        raw = nd;
                        self.snap_at = Some(at);
                    }
                }
                if *last_raw != Some(raw) {
                    *last_raw = Some(raw);
                    let seq = cx.seq;
                    if let Some(s) = cx.project.sequence_mut(seq) {
                        edit::restore_live(s, base, items);
                    }
                    let r = apply_live(&mut cx.project, seq, *kind, items, raw, *start0, *dur0, *gap_before);
                    *applied = r.unwrap_or(Time::ZERO);
                    if r.is_none() {
                        if let Some(s) = cx.project.sequence_mut(seq) {
                            edit::restore_live(s, base, items);
                        }
                    }
                }
                auto_scroll = true;
            }
            Some(Drag::Marquee { .. }) | Some(Drag::ZoomBox { .. }) => auto_scroll = true,
            _ => {}
        }
        if auto_scroll {
            self.edge_scroll(ui, reg, p);
        }
        let _ = mods;
    }

    fn finish_drag(&mut self, cx: &mut AppCtx, reg: &Regions, mods: egui::Modifiers, rate: Rate) {
        let Some(drag) = self.drag.take() else { return };
        self.snap_at = None;
        let seq = cx.seq;
        match drag {
            Drag::Move { items, delta, dtrack, .. } => {
                if delta == Time::ZERO && dtrack == 0 {
                    return;
                }
                let ids: Vec<ItemId> = items.iter().map(|m| m.item).collect();
                if self.chrome.swap_moves && dtrack == 0 && !mods.alt {
                    if let Some((a, b)) = self.swap_pair(cx, reg, &items) {
                        if cx.edit("Swap Clips", |p| p.swap_items(seq, a, b)).is_some() {
                            cx.selection.items.clear();
                        }
                        return;
                    }
                }
                let insert = mods.ctrl || mods.command;
                let mode = if insert { PlaceMode::Insert } else { PlaceMode::Overwrite };
                let at = items.iter().map(|m| m.start).min().unwrap_or(Time::ZERO) + delta;
                if mods.alt {
                    let new = cx.edit("Duplicate", |p| {
                        let mut clip = p.copy_items(seq, &ids)?;
                        edit::shift_tracks(&mut clip, dtrack)?;
                        p.paste_items(seq, &clip, at, mode)
                    });
                    if let Some(new) = new {
                        cx.selection.items = new;
                    }
                } else if insert {
                    // Lift, then paste-insert once, so a linked pair opens one gap, not two.
                    let new = cx.edit("Insert Move", |p| {
                        let mut clip = p.copy_items(seq, &ids)?;
                        edit::shift_tracks(&mut clip, dtrack)?;
                        p.remove_items(seq, &ids, false)?;
                        p.paste_items(seq, &clip, at, PlaceMode::Insert)
                    });
                    if let Some(new) = new {
                        cx.selection.items = new;
                    }
                } else {
                    cx.edit("Move", |p| p.move_items(seq, &ids, delta, dtrack, PlaceMode::Overwrite));
                }
            }
            Drag::Live { .. } => {
                cx.history.commit(&mut cx.project);
                cx.prune_selection();
            }
            Drag::Marquee { start, additive } => {
                let end = self.last_pointer.unwrap_or(start);
                let r = Rect::from_two_pos(start, end);
                let map = TimeMap { x0: reg.tracks.left(), scroll: self.scroll, pps: self.pps };
                let (t0, t1) = (map.time(r.left()), map.time(r.right()));
                let (y0, y1) = (r.top() - reg.tracks.top() + self.scroll_y, r.bottom() - reg.tracks.top() + self.scroll_y);
                let s = cx.sequence();
                let mut found: Vec<ItemId> = Vec::new();
                for row in self.rows.rows.iter().filter(|row| row.y < y1 && row.y + row.h > y0) {
                    if let Some(t) = s.track(row.track) {
                        let i = t.items.partition_point(|it| it.end() <= t0);
                        found.extend(t.items[i..].iter().take_while(|it| it.start < t1).map(|it| it.id));
                    }
                }
                if self.linked_selection {
                    found = cx.project.expand_linked(seq, &found);
                }
                if additive {
                    for f in found {
                        if !cx.selection.items.contains(&f) {
                            cx.selection.items.push(f);
                        }
                    }
                } else {
                    cx.selection.items = found;
                }
            }
            Drag::ZoomBox { start } => {
                let end = self.last_pointer.unwrap_or(start);
                let map = TimeMap { x0: reg.tracks.left(), scroll: self.scroll, pps: self.pps };
                let (a, b) = (map.time(start.x.min(end.x)), map.time(start.x.max(end.x)));
                if (end.x - start.x).abs() > 6.0 {
                    let pps = reg.tracks.width() as f64 / (b - a).secs().max(rate.frame_duration().secs());
                    self.zoom_window(reg.tracks.left(), a.secs().max(0.0), pps);
                }
            }
            _ => {}
        }
    }

    fn click(&mut self, cx: &mut AppCtx, map: &TimeMap, reg: &Regions, p: Pos2, mods: egui::Modifiers, rate: Rate) {
        let h = self.hit(cx, map, reg.tracks, p);
        let seq = cx.seq;
        match self.tool {
            Tool::Selection | Tool::Ripple | Tool::Roll | Tool::RateStretch | Tool::Slip | Tool::Slide => match h {
                Hit::Item { item, .. } => {
                    if self.pending_click.take() == Some(item) {
                        cx.selection.items = if mods.alt {
                            vec![item]
                        } else if self.linked_selection {
                            cx.project.expand_selection(seq, &[item])
                        } else {
                            cx.project.expand_grouped(seq, &[item])
                        };
                    }
                }
                Hit::Empty { .. } => {
                    if !(mods.shift || mods.ctrl) {
                        cx.selection.items.clear();
                        cx.selection.transition = None;
                        cx.selection.marker = None;
                        cx.selection.cue = None;
                    }
                }
                Hit::Transition { .. } => {}
            },
            Tool::Razor => {
                let mut t = map.time(p.x).round_frame(rate);
                if self.snapping {
                    if let Some(s) = self.razor_snap(cx, t, map) {
                        t = s;
                    }
                }
                if mods.shift {
                    cx.edit("Razor", |pr| pr.split_at(seq, &[], t));
                } else if let Hit::Item { item, .. } = h {
                    let ids = if self.linked_selection && !mods.alt { cx.project.expand_linked(seq, &[item]) } else { vec![item] };
                    cx.edit("Razor", |pr| pr.split_items(seq, &ids, t));
                }
            }
            Tool::Zoom => {
                let f = if mods.alt { 0.5 } else { 2.0 };
                let target = self.zoom_target() * f;
                self.zoom_to(map.x0, p.x, target);
            }
            Tool::Text => {
                let t = map.time(p.x).max(Time::ZERO).round_frame(rate);
                let track = match h {
                    Hit::Item { track, .. } | Hit::Transition { track, .. } | Hit::Empty { track: Some(track), .. } => Some(track),
                    _ => None,
                }
                .filter(|tr| cx.sequence().video_tracks.iter().any(|v| v.id == *tr))
                .or_else(|| cx.sequence().video_tracks.last().map(|v| v.id));
                if let Some(track) = track {
                    let d = Time::from_secs(5.0);
                    if let Some(id) = cx.edit("New Title", |pr| pr.add_text(seq, track, t, d, "Title")) {
                        cx.selection.items = vec![id];
                        self.tool = Tool::Selection;
                    }
                }
            }
            Tool::Hand | Tool::TrackSelect => {}
        }
    }

    /// Swap moves: the grabbed clip and the clip of the same track under the drop point.
    fn swap_pair(&self, cx: &AppCtx, reg: &Regions, items: &[Moving]) -> Option<(ItemId, ItemId)> {
        let p = self.last_pointer?;
        let map = TimeMap { x0: reg.tracks.left(), scroll: self.scroll, pps: self.pps };
        let Hit::Item { item: target, track, .. } = self.hit(cx, &map, reg.tracks, p) else { return None };
        if items.iter().any(|m| m.item == target) {
            return None;
        }
        let s = cx.sequence();
        let grab = items.iter().find(|m| s.track_of(m.item).map(|t| t.id) == Some(track))?;
        Some((grab.item, target))
    }

    /// Follow mode tape drags: the playhead moves against the pointer, so the clips travel with
    /// it.
    fn tape_ui(&mut self, ui: &egui::Ui, cx: &mut AppCtx, reg: &Regions) {
        let Some(Drag::Tape { x0, t0 }) = self.drag else { return };
        if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
            let rate = cx.rate();
            let t = (t0 - Time::from_secs((p.x - x0) as f64 / self.pps)).max(Time::ZERO).round_frame(rate);
            if t != cx.playhead {
                cx.commands.push(Command::Seek(t));
                cx.playhead = t;
            }
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.drag = None;
        }
        let _ = reg;
    }

    fn razor_snap(&self, cx: &AppCtx, t: Time, map: &TimeMap) -> Option<Time> {
        let tol = map.dur(SNAP_PX);
        let ph = cx.playhead;
        if (ph - t).abs() <= tol {
            return Some(ph);
        }
        cx.sequence().markers.iter().map(|m| m.time).find(|m| (*m - t).abs() <= tol)
    }

    fn item_menu(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx) {
        let seq = cx.seq;
        let has_sel = !cx.selection.items.is_empty();
        let act = |ui: &mut egui::Ui, a: Action, enabled: bool, actions: &mut Vec<Action>| {
            if ui.add_enabled(enabled, egui::Button::new(a.label())).clicked() {
                actions.push(a);
                ui.close();
            }
        };
        let mut acts = Vec::new();
        let menu_item = match self.ctx_hit {
            Some(Hit::Item { item, .. }) => Some(item),
            _ => cx.selection.items.first().copied(),
        };
        if cx.selection.transition.is_some() && !has_sel {
            act(ui, Action::Delete, true, &mut acts);
            self.actions.extend(acts);
            return;
        }
        act(ui, Action::Cut, has_sel, &mut acts);
        act(ui, Action::Copy, has_sel, &mut acts);
        act(ui, Action::Paste, !cx.clipboard.items.is_empty(), &mut acts);
        act(ui, Action::PasteAttributes, has_sel && cx.attributes_from.is_some(), &mut acts);
        ui.separator();
        act(ui, Action::Delete, has_sel, &mut acts);
        act(ui, Action::RippleDelete, has_sel, &mut acts);
        act(ui, Action::Duplicate, has_sel, &mut acts);
        ui.separator();
        act(ui, Action::ToggleEnable, has_sel, &mut acts);
        act(ui, Action::LinkUnlink, has_sel, &mut acts);
        act(ui, Action::SpeedDuration, has_sel, &mut acts);
        act(ui, Action::DefaultTransition, has_sel, &mut acts);
        ui.menu_button("Label", |ui| {
            for l in theme::LABELS {
                let txt = format!("{l:?}");
                let resp = ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                    ui.painter().rect_filled(r, 2.0, theme::label_color(l).unwrap_or(theme::BG4));
                    ui.button(txt)
                });
                if resp.inner.clicked() {
                    let ids = cx.selection.items.clone();
                    cx.edit("Label", |p| {
                        for id in &ids {
                            p.update_item(seq, *id, |i| i.label = l)?;
                        }
                        Ok(())
                    });
                    ui.close();
                }
            }
        });
        ui.separator();
        let grouped = cx.selection.items.iter().any(|i| cx.sequence().item(*i).map(|x| x.group.is_some()).unwrap_or(false));
        act(ui, Action::Group, cx.selection.items.len() > 1, &mut acts);
        act(ui, Action::Ungroup, grouped, &mut acts);
        act(ui, Action::Nest, has_sel, &mut acts);
        ui.menu_button("Replace With Clip", |ui| {
            if ui.add_enabled(has_sel && cx.source.is_some(), egui::Button::new("From Source Monitor")).clicked() {
                acts.push(Action::ReplaceEdit);
                ui.close();
            }
        });
        let on_media = cx.selection.items.iter().any(|i| cx.sequence().item(*i).and_then(|x| x.speed()).is_some());
        act(ui, Action::AddFrameHold, on_media, &mut acts);
        act(ui, Action::InsertFrameHold, on_media, &mut acts);
        if let Some(item) = menu_item {
            self.key_menu(ui, cx, item);
        }
        if let Some(Hit::Item { item, .. }) = self.ctx_hit {
            let it = cx.sequence().item(item);
            let nested = match it.map(|i| &i.kind) {
                Some(ItemKind::Nested { sequence, source_in, .. }) => Some((*sequence, *source_in)),
                _ => None,
            };
            if let Some(m) = it.and_then(|i| i.media()) {
                ui.separator();
                if ui.button("Open in Source Monitor").clicked() {
                    cx.commands.push(Command::OpenSource(m));
                    ui.close();
                }
            }
            if let Some((sequence, source_in)) = nested {
                ui.separator();
                if ui.button("Open Nested Sequence").clicked() {
                    cx.commands.push(Command::ShowSequence { seq: sequence, at: Some(source_in) });
                    ui.close();
                }
            }
        }
        self.actions.extend(acts);
    }

    fn nav_ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, reg: &Regions, id: Id) {
        let resp = ui.interact(reg.nav, id.with("nav"), Sense::click_and_drag());
        let (total, a, b) = self.nav_span(cx, reg);
        let w = reg.nav.width();
        let xa = reg.nav.left() + (a / total) as f32 * w;
        let xb = reg.nav.left() + (b / total) as f32 * w;
        let (pressed, down, origin, latest) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.press_origin(), i.pointer.latest_pos()));
        let near_edge = |x: f32| (x - xa).abs() < 6.0 || (x - xb).abs() < 6.0;
        if (resp.hovered() && latest.map(|p| near_edge(p.x)).unwrap_or(false)) || matches!(self.drag, Some(Drag::NavEdge { .. })) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        // The bar takes hold on the press, not after egui's 6 px drag threshold.
        if pressed && resp.hovered() && self.drag.is_none() {
            if let Some(p) = origin {
                self.zoom_anim = None;
                if (p.x - xa).abs() < 6.0 {
                    self.drag = Some(Drag::NavEdge { left: true });
                } else if (p.x - xb).abs() < 6.0 {
                    self.drag = Some(Drag::NavEdge { left: false });
                } else {
                    if p.x < xa || p.x > xb {
                        // A press outside the thumb centers the view there.
                        let center = (p.x - reg.nav.left()) as f64 / w as f64 * total;
                        self.scroll = (center - (b - a) / 2.0).max(0.0);
                    }
                    self.drag = Some(Drag::NavThumb { x0: p.x, scroll0: self.scroll });
                }
            }
        }
        if let Some(p) = latest {
            match self.drag {
                Some(Drag::NavThumb { x0, scroll0 }) => {
                    self.scroll = (scroll0 + (p.x - x0) as f64 / w as f64 * total).max(0.0);
                }
                Some(Drag::NavEdge { left }) => {
                    let t = ((p.x - reg.nav.left()) as f64 / w as f64 * total).max(0.0);
                    let (na, nb) = if left { (t.min(b - 0.05), b) } else { (a, t.max(a + 0.05)) };
                    self.pps = (reg.tracks.width() as f64 / (nb - na)).clamp(geom::MIN_PPS, geom::MAX_PPS);
                    self.scroll = na;
                }
                _ => {}
            }
        }
        if !down && matches!(self.drag, Some(Drag::NavThumb { .. } | Drag::NavEdge { .. })) {
            self.drag = None;
        }
    }

    /// (total seconds the bar represents, visible start, visible end).
    fn nav_span(&self, cx: &AppCtx, reg: &Regions) -> (f64, f64, f64) {
        let visible = reg.tracks.width() as f64 / self.pps;
        let a = self.scroll;
        let b = a + visible;
        let total = (cx.sequence().duration().secs() * 1.1 + 5.0).max(b).max(1.0);
        (total, a, b)
    }

    /// The zoom slider's range in ln(pixels per second): from a quarter of the whole sequence
    /// to frame level. Zooming out past the whole sequence is wasted travel, and the shorter
    /// span makes each pixel of the slider a finer step.
    fn slider_range(&self, cx: &AppCtx, reg: &Regions) -> (f64, f64) {
        let (fit, _) = geom::fit(cx.sequence().duration(), reg.tracks.width().max(1.0));
        ((fit / 4.0).max(geom::MIN_PPS).ln(), geom::MAX_PPS.ln())
    }

    fn zoom_ui(&mut self, ui: &mut egui::Ui, cx: &AppCtx, reg: &Regions, id: Id) {
        let r = reg.zoom.shrink2(vec2(10.0, 3.0));
        let resp = ui.interact(r.expand2(vec2(6.0, 0.0)), id.with("zoomslider"), Sense::click_and_drag()).on_hover_text("Zoom (Ctrl+wheel, = and -, \\ fits the sequence)");
        let (lo, hi) = self.slider_range(cx, reg);
        let k_now = ((self.zoom_target().ln() - lo) / (hi - lo)).clamp(0.0, 1.0);
        let (pressed, down, origin, latest) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.press_origin(), i.pointer.latest_pos()));
        if pressed && resp.hovered() {
            if let Some(p) = origin {
                // Grabbing the knob moves it from where it was; a press elsewhere on the bar
                // jumps there first. Either way it answers on the press, with no threshold.
                let knob = r.left() + k_now as f32 * r.width();
                let k0 = if (p.x - knob).abs() <= 7.0 { k_now } else { ((p.x - r.left()) / r.width()).clamp(0.0, 1.0) as f64 };
                self.slider_drag = Some((p.x, k0));
            }
        }
        let mut k_show = k_now;
        if let Some((x0, k0)) = self.slider_drag {
            if let Some(p) = latest {
                let k = (k0 + ((p.x - x0) / r.width()) as f64).clamp(0.0, 1.0);
                if (k - k_now).abs() > 1e-9 {
                    // Around the playhead when it's on screen, like Premiere's zoom bar.
                    let px = self.map(reg).x(cx.playhead);
                    let anchor = if px >= reg.tracks.left() && px <= reg.tracks.right() { px } else { reg.tracks.center().x };
                    self.zoom_to(reg.tracks.left(), anchor, (lo + (hi - lo) * k).exp());
                }
                k_show = k;
            }
            if !down {
                self.slider_drag = None;
            }
        }
        self.slider = (k_show as f32, resp.hovered() || self.slider_drag.is_some());
    }

    fn vscroll_ui(&mut self, ui: &mut egui::Ui, reg: &Regions, id: Id) {
        let content = self.rows.total + 40.0;
        let view = reg.tracks.height();
        if content <= view {
            return;
        }
        // Drag-only, so egui hands it the pointer on the press instead of after 6 px.
        let resp = ui.interact(reg.vscroll, id.with("vscroll"), Sense::drag());
        if resp.drag_started() {
            if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                self.drag = Some(Drag::VScroll { y0: p.y, scroll0: self.scroll_y });
            }
        }
        if let (true, Some(Drag::VScroll { y0, scroll0 })) = (resp.dragged(), &self.drag) {
            if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
                self.scroll_y = (scroll0 + (p.y - y0) * content / view).clamp(0.0, content - view);
            }
        }
        if resp.drag_stopped() {
            self.drag = None;
        }
    }

    fn popups(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx) {
        let seq = cx.seq;
        if let Some((track, name)) = &mut self.renaming {
            let mut done = false;
            let mut apply = false;
            egui::Window::new("Rename Track").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ui.ctx(), |ui| {
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(220.0));
                r.request_focus();
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    apply = true;
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    done = true;
                }
                ui.horizontal(|ui| {
                    if ui.button("Rename").clicked() {
                        apply = true;
                    }
                    if ui.button("Cancel").clicked() {
                        done = true;
                    }
                });
            });
            if apply {
                let (t, n) = (*track, name.trim().to_string());
                cx.edit("Rename Track", |p| p.update_track(seq, t, |tr| tr.name = n));
                done = true;
            }
            if done {
                self.renaming = None;
            }
        }
        if let Some((id, name, note)) = &mut self.marker_edit {
            let mut done = false;
            let mut apply = false;
            egui::Window::new("Marker").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ui.ctx(), |ui| {
                egui::Grid::new("marker_edit").num_columns(2).show(ui, |ui| {
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(name).desired_width(240.0));
                    ui.end_row();
                    ui.label("Note");
                    ui.add(egui::TextEdit::multiline(note).desired_width(240.0).desired_rows(3));
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        apply = true;
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        done = true;
                    }
                });
            });
            if apply {
                let (m, n, o) = (*id, name.clone(), note.clone());
                cx.edit("Edit Marker", |p| {
                    p.update_marker(seq, m, |k| {
                        k.name = n;
                        k.note = o;
                    })
                });
                done = true;
            }
            if done {
                self.marker_edit = None;
            }
        }
    }
}

/// Free time next to an item on its track: after its tail, or before its head.
fn stretch_room(p: &Project, seq: SequenceId, id: ItemId, edge: Edge) -> Option<Time> {
    let t = p.seq(seq).ok()?.track_of(id)?;
    let i = t.index_of(id)?;
    let it = &t.items[i];
    Some(match edge {
        Edge::Tail => t.items.get(i + 1).map(|n| n.start - it.end()).unwrap_or(Time::MAX),
        Edge::Head => if i > 0 { it.start - t.items[i - 1].end() } else { it.start },
    })
}

/// Apply one live drag step to the project. Returns the delta the op actually used.
#[allow(clippy::too_many_arguments)]
fn apply_live(p: &mut Project, seq: SequenceId, kind: Live, items: &[ItemId], raw: Time, start0: Time, dur0: Time, gap_before: Time) -> Option<Time> {
    let main = *items.first()?;
    match kind {
        Live::Trim { edge, mode } => {
            if mode == TrimMode::Ripple {
                return p.ripple_trim_linked(seq, items, edge, raw).ok();
            }
            let d = p.trim(seq, main, edge, raw, mode).ok()?;
            for id in &items[1..] {
                let _ = p.trim(seq, *id, edge, d, mode);
            }
            Some(d)
        }
        Live::Stretch { edge: Edge::Tail } => {
            // Linked clips stretch together: the one with the least room after it sets the
            // limit, or the video would outgrow its audio and drift out of sync.
            let room = items.iter().filter_map(|id| stretch_room(p, seq, *id, Edge::Tail)).min().unwrap_or(Time::MAX);
            let d = raw.clamp(MIN_DURATION - dur0, room);
            for id in items {
                p.rate_stretch(seq, *id, dur0 + d).ok()?;
            }
            Some(d)
        }
        Live::Stretch { edge: Edge::Head } => {
            let room = items.iter().filter_map(|id| stretch_room(p, seq, *id, Edge::Head)).min().unwrap_or(Time::MAX).min(gap_before);
            let d = raw.clamp(-room, dur0 - MIN_DURATION);
            for id in items {
                p.rate_stretch(seq, *id, dur0 - d).ok()?;
            }
            if d != Time::ZERO {
                p.move_items(seq, items, d, 0, PlaceMode::Overwrite).ok()?;
            }
            let _ = start0;
            Some(d)
        }
        Live::Slip => {
            let d = p.slip(seq, main, -raw).ok()?;
            for id in &items[1..] {
                let _ = p.slip(seq, *id, d);
            }
            Some(-d)
        }
        Live::Slide => {
            let mut d = p.slide(seq, main, raw).ok()?;
            let mut done = vec![main];
            for id in &items[1..] {
                let got = p.slide(seq, *id, d).ok()?;
                if got != d {
                    // A partner had less room: pull the ones already moved back to match.
                    for prev in &done {
                        p.slide(seq, *prev, got - d).ok()?;
                    }
                    d = got;
                }
                done.push(*id);
            }
            Some(d)
        }
    }
}

/// Snap a drop starting at `t` (and its tail at `t + len`, when the length is known) to the
/// nearest edit point within `tol`: clip edges, markers, in and out, the playhead and zero.
/// Returns the new start and the point it locked to. Looks only near the two edges (a binary
/// search per track), so it's cheap enough to run every frame of a drag.
fn drop_snap(cx: &AppCtx, t: Time, len: Option<Time>, tol: Time) -> Option<(Time, Time)> {
    let s = cx.sequence();
    let edges: [Option<Time>; 2] = [Some(t), len.map(|l| t + l)];
    // (distance, new start, snap point)
    let mut best: Option<(Time, Time, Time)> = None;
    let mut consider = |p: Time| {
        for (i, e) in edges.iter().enumerate() {
            let Some(e) = *e else { continue };
            let d = (p - e).abs();
            if d <= tol && best.map(|b| d < b.0).unwrap_or(true) {
                let start = if i == 0 { p } else { p - len.unwrap_or(Time::ZERO) };
                best = Some((d, start, p));
            }
        }
    };
    consider(Time::ZERO);
    consider(cx.playhead);
    for m in &s.markers {
        consider(m.time);
    }
    for t in [s.mark_in, s.mark_out].into_iter().flatten() {
        consider(t);
    }
    for tr in s.tracks() {
        for e in edges.iter().flatten() {
            let (lo, hi) = (*e - tol, *e + tol);
            let i = tr.items.partition_point(|it| it.end() < lo);
            for it in tr.items[i..].iter().take_while(|it| it.start <= hi) {
                consider(it.start);
                consider(it.end());
            }
        }
    }
    best.map(|b| (b.1, b.2))
}

/// A header toggle: where it sits, what it flips.
pub(crate) struct HeaderButton {
    pub rect: Rect,
    pub tip: &'static str,
    pub toggle: fn(&mut Track),
    pub on: bool,
    pub kind: HeaderButtonKind,
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub(crate) enum HeaderButtonKind {
    Target,
    Eye,
    Mute,
    Solo,
    Lock,
    Sync,
}

/// Right edge of a track header's name area: just left of the buttons on the right.
pub(crate) fn name_area_right(buttons: &[HeaderButton], rect: Rect) -> f32 {
    buttons.iter().filter(|b| b.kind != HeaderButtonKind::Target).map(|b| b.rect.left() - 2.0).fold(rect.right() - 4.0, f32::min)
}

/// What double-clicking a clip opens: a nested clip's sequence in the timeline (at the frame
/// that was clicked), media in the source monitor.
pub(crate) fn open_item(it: &Item, t: Time) -> Option<Command> {
    match &it.kind {
        ItemKind::Nested { sequence, .. } => {
            let local = (t - it.start).clamp(Time::ZERO, it.duration);
            let at = it.source_time(local).unwrap_or(Time::ZERO).max(Time::ZERO);
            Some(Command::ShowSequence { seq: *sequence, at: Some(at) })
        }
        _ => it.media().map(Command::OpenSource),
    }
}

pub(crate) fn header_buttons(track: &Track, rect: Rect) -> Vec<HeaderButton> {
    let h = 18.0f32.min(rect.height() - 4.0).max(10.0);
    let y = rect.top() + ((rect.height().min(26.0) - h) / 2.0).max(2.0);
    let mut v = Vec::with_capacity(5);
    v.push(HeaderButton {
        rect: Rect::from_min_size(pos2(rect.left() + 5.0, y), vec2(26.0, h)),
        tip: "Target Track",
        toggle: |t| t.target = !t.target,
        on: track.target,
        kind: HeaderButtonKind::Target,
    });
    let mut x = rect.right() - 4.0;
    let mut push = |tip: &'static str, toggle: fn(&mut Track), on: bool, kind: HeaderButtonKind| {
        x -= h + 2.0;
        v.push(HeaderButton { rect: Rect::from_min_size(pos2(x, y), vec2(h, h)), tip, toggle, on, kind });
    };
    if track.kind == TrackKind::Video {
        push("Toggle Track Output", |t| t.hidden = !t.hidden, !track.hidden, HeaderButtonKind::Eye);
    } else {
        push("Solo Track", |t| t.solo = !t.solo, track.solo, HeaderButtonKind::Solo);
        push("Mute Track", |t| t.muted = !t.muted, track.muted, HeaderButtonKind::Mute);
    }
    push("Toggle Track Lock", |t| t.locked = !t.locked, track.locked, HeaderButtonKind::Lock);
    push("Toggle Sync Lock", |t| t.sync_lock = !t.sync_lock, track.sync_lock, HeaderButtonKind::Sync);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: f64) -> Time {
        Time::from_secs(v)
    }

    /// V1: 0..4 and 4..10 with linked audio on A1.
    fn setup() -> (AppCtx, Vec<ItemId>) {
        let mut p = Project::new("t");
        let info = MediaInfo {
            kind: MediaKind::Video,
            duration: s(60.0),
            video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        };
        let m = p.import_media("x.mp4", info, None).unwrap();
        let seq = p.active_sequence.unwrap();
        let (v1, a1) = {
            let sq = p.sequence(seq).unwrap();
            (sq.video_tracks[0].id, sq.audio_tracks[0].id)
        };
        let mut ids = p.add_clip(seq, m, Some(TimeRange::at(s(10.0), s(4.0))), Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        ids.extend(p.add_clip(seq, m, Some(TimeRange::at(s(20.0), s(6.0))), s(4.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap());
        (AppCtx::new(p), ids)
    }

    fn view(cx: &AppCtx) -> (TimelineView, TimeMap, Rect) {
        let mut tv = TimelineView::default();
        tv.rows.build(cx.sequence(), &tv.heights);
        let tracks = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 400.0));
        (tv, TimeMap { x0: 0.0, scroll: 0.0, pps: 100.0 }, tracks)
    }

    #[test]
    fn hit_zones() {
        let (cx, ids) = setup();
        let (tv, map, tracks) = view(&cx);
        let v1y = tv.rows.of_index(TrackKind::Video, 0).unwrap().y + 40.0;
        let at = |x: f32| tv.hit(&cx, &map, tracks, pos2(x, v1y));
        assert_eq!(at(200.0), Hit::Item { item: ids[0], track: cx.sequence().video_tracks[0].id, zone: Zone::Body });
        assert!(matches!(at(396.0), Hit::Item { item, zone: Zone::Tail, .. } if item == ids[0]));
        assert!(matches!(at(404.0), Hit::Item { item, zone: Zone::Head, .. } if item == ids[2]));
        // Just past the last clip still grabs its tail.
        assert!(matches!(at(1004.0), Hit::Item { item, zone: Zone::Tail, .. } if item == ids[2]));
        assert!(matches!(at(1100.0), Hit::Empty { track: Some(_), .. }));
        let v2y = tv.rows.of_index(TrackKind::Video, 1).unwrap().y + 10.0;
        assert!(matches!(tv.hit(&cx, &map, tracks, pos2(200.0, v2y)), Hit::Empty { .. }));
    }

    #[test]
    fn transitions_hit_on_top_half() {
        let (mut cx, _) = setup();
        let seq = cx.seq;
        let v1 = cx.sequence().video_tracks[0].id;
        cx.edit("x", |p| p.add_transition(seq, v1, s(4.0), "razor.transition.cross_dissolve", s(1.0), TransitionAlign::Center).map(|_| ()));
        let (tv, map, tracks) = view(&cx);
        let row = *tv.rows.of_index(TrackKind::Video, 0).unwrap();
        assert!(matches!(tv.hit(&cx, &map, tracks, pos2(400.0, row.y + 5.0)), Hit::Transition { .. }));
        assert!(matches!(tv.hit(&cx, &map, tracks, pos2(380.0, row.y + row.h - 4.0)), Hit::Item { .. }));
    }

    #[test]
    fn live_ops_match_core() {
        let (mut cx, ids) = setup();
        let seq = cx.seq;
        // Ripple the first clip's tail in by a second: its partner follows, the rest slides.
        let d = apply_live(&mut cx.project, seq, Live::Trim { edge: Edge::Tail, mode: TrimMode::Ripple }, &[ids[0], ids[1]], s(-1.0), Time::ZERO, s(4.0), Time::ZERO);
        assert_eq!(d, Some(s(-1.0)));
        let sq = cx.sequence();
        assert_eq!(sq.item(ids[0]).unwrap().duration, s(3.0));
        assert_eq!(sq.item(ids[1]).unwrap().duration, s(3.0));
        assert_eq!(sq.item(ids[2]).unwrap().start, s(3.0));
        // Slip: dragging right shows earlier source.
        let d = apply_live(&mut cx.project, seq, Live::Slip, &[ids[2]], s(2.0), Time::ZERO, s(6.0), Time::ZERO);
        assert_eq!(d, Some(s(2.0)));
        assert_eq!(cx.sequence().item(ids[2]).unwrap().source_in(), Some(s(18.0)));
        // Rate stretch the tail out to twice the length: half speed.
        apply_live(&mut cx.project, seq, Live::Stretch { edge: Edge::Tail }, &[ids[2]], s(6.0), s(3.0), s(6.0), Time::ZERO);
        let it = cx.sequence().item(ids[2]).unwrap();
        assert_eq!(it.duration, s(12.0));
        assert!((it.speed().unwrap().rate - 0.5).abs() < 1e-9);
    }

    #[test]
    fn track_name_area_leaves_the_buttons_clickable() {
        let (cx, _) = setup();
        for t in cx.sequence().tracks() {
            let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(HEADER_W, 60.0));
            let buttons = header_buttons(t, rect);
            let right = name_area_right(&buttons, rect);
            let name = Rect::from_min_max(pos2(rect.left() + 34.0, 0.0), pos2(right, 22.0));
            for b in &buttons {
                assert!(!name.intersects(b.rect), "the name area covers a header button");
            }
        }
    }

    #[test]
    fn linked_rate_stretch_stays_in_sync() {
        let (mut cx, ids) = setup();
        let seq = cx.seq;
        // Something right after the second clip's audio only: video and audio both stop there.
        let a1 = cx.sequence().audio_tracks[0].id;
        let m = cx.project.media[0].id;
        cx.project.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, s(2.0))), s(10.0), None, Some(a1), PlaceMode::Overwrite).unwrap();
        cx.project.trim(seq, ids[3], Edge::Tail, s(-1.0), TrimMode::Normal).unwrap();
        cx.project.trim(seq, ids[2], Edge::Tail, s(-1.0), TrimMode::Normal).unwrap();
        let d = apply_live(&mut cx.project, seq, Live::Stretch { edge: Edge::Tail }, &[ids[2], ids[3]], s(3.0), s(4.0), s(5.0), Time::ZERO);
        assert_eq!(d, Some(s(1.0)));
        let sq = cx.sequence();
        assert_eq!(sq.item(ids[2]).unwrap().duration, s(6.0));
        assert_eq!(sq.item(ids[3]).unwrap().duration, s(6.0));
    }

    #[test]
    fn drop_target_maps_rows() {
        let (cx, _) = setup();
        let (mut tv, map, tracks) = view(&cx);
        tv.last = Some(Geometry { tracks, map });
        let row = *tv.rows.of_index(TrackKind::Video, 1).unwrap();
        let (v, a, t) = tv.drop_target(&cx, pos2(250.0, row.y + 10.0)).unwrap();
        assert_eq!(v, Some(cx.sequence().video_tracks[1].id));
        assert_eq!(a, Some(cx.sequence().audio_tracks[1].id));
        assert_eq!(t, s(2.5));
        let arow = *tv.rows.of_index(TrackKind::Audio, 0).unwrap();
        let (v, a, _) = tv.drop_target(&cx, pos2(10.0, arow.y + 5.0)).unwrap();
        assert_eq!((v, a), (None, Some(cx.sequence().audio_tracks[0].id)));
        assert!(tv.drop_target(&cx, pos2(-5.0, 10.0)).is_none());
    }

    #[test]
    fn bin_drops_snap_head_or_tail() {
        let (mut cx, _) = setup();
        cx.playhead = s(30.0);
        let (mut tv, map, tracks) = view(&cx);
        tv.last = Some(Geometry { tracks, map });
        let y = tv.rows.of_index(TrackKind::Video, 0).unwrap().y + 10.0;
        // 3.95 s is within 9 px of the cut at 4 s: the head locks to it.
        let d = tv.drop_at(&cx, pos2(395.0, y)).unwrap();
        assert_eq!((d.at, d.snapped), (s(4.0), Some(s(4.0))));
        // A 2 s drag at 8.05 s: its tail (10.05 s) locks to the end of the last clip.
        tv.drop_len = Some(s(2.0));
        let d = tv.drop_at(&cx, pos2(805.0, y)).unwrap();
        assert_eq!((d.at, d.snapped), (s(8.0), Some(s(10.0))));
        // Snapping off: frame-rounded where the pointer is.
        tv.snapping = false;
        let d = tv.drop_at(&cx, pos2(805.0, y)).unwrap();
        assert_eq!(d.snapped, None);
        assert!((d.at.secs() - 8.05).abs() < 0.04);
        // The old drop_target answers the same place.
        assert_eq!(tv.drop_target(&cx, pos2(805.0, y)).map(|t| t.2), Some(d.at));
    }

    #[test]
    fn tool_column_is_even() {
        let col = Rect::from_min_size(pos2(0.0, 100.0), vec2(TOOLBAR_W, 500.0));
        let (rects, seps) = tool_layout(col);
        for r in &rects {
            // 28 x 28 on whole pixels, the same 2 px clear left and right of the divider.
            assert_eq!(r.size(), vec2(TOOL_BTN, TOOL_BTN));
            assert_eq!((r.left().fract(), r.top().fract()), (0.0, 0.0));
            assert_eq!(r.left() - col.left(), col.right() - 1.0 - r.right());
        }
        for w in rects.windows(2) {
            assert!(w[1].top() >= w[0].bottom() + 2.0);
        }
        // Each separator sits in the gap after its group's last tool, on a half pixel.
        for (s, t) in seps.iter().zip(Tool::ALL.iter().enumerate().filter(|(_, t)| tool_group_ends(**t)).map(|(i, _)| i)) {
            assert!(*s > rects[t].bottom() && *s < rects[t + 1].top());
            assert_eq!(s.fract(), 0.5);
        }
        // A short timeline (the Color page) gets smaller buttons rather than lost tools.
        let (small, _) = tool_layout(Rect::from_min_size(pos2(0.0, 0.0), vec2(TOOLBAR_W, 300.0)));
        assert!(small[10].bottom() <= 300.0 && small[0].width() < TOOL_BTN);
    }

    #[test]
    fn zoom_glides_around_its_anchor() {
        let mut tv = TimelineView { pps: 100.0, scroll: 10.0, ..Default::default() };
        // Time under x = 500 (track area starts at 0): 15 s.
        tv.zoom_to(0.0, 500.0, 400.0);
        let mut frames = 0;
        while tv.advance_zoom(0.0, 1.0 / 60.0) {
            frames += 1;
            let t = tv.scroll + 500.0 / tv.pps;
            assert!((t - 15.0).abs() < 1e-9, "anchor slid to {t}");
            assert!(tv.pps > 100.0 && tv.pps < 400.0);
        }
        assert_eq!(tv.pps, 400.0);
        assert!((tv.scroll + 500.0 / 400.0 - 15.0).abs() < 1e-9);
        // About 90% of the way in 100 ms; finished within a few hundred.
        assert!((4..=20).contains(&frames), "{frames} frames");
        // A fit-style window glide ends exactly on the window it was asked for.
        tv.zoom_window(0.0, 0.0, 20.0);
        while tv.advance_zoom(0.0, 1.0 / 60.0) {}
        assert_eq!(tv.pps, 20.0);
        assert!(tv.scroll.abs() < 1e-6);
        // Scrolling during a glide shifts the anchor with the view.
        tv.zoom_to(0.0, 100.0, 40.0);
        tv.scroll_by(2.0);
        while tv.advance_zoom(0.0, 1.0 / 60.0) {}
        assert!((tv.scroll + 100.0 / 40.0 - (0.0 + 100.0 / 20.0 + 2.0)).abs() < 1e-6);
    }

    #[test]
    fn snaps_skip_dragged_items() {
        let (mut cx, ids) = setup();
        cx.playhead = s(7.5);
        let mut tv = TimelineView::default();
        tv.build_snaps(&cx, &[ids[2], ids[3]], true);
        // The dragged clip's own tail (10 s) is not a snap point; the playhead is.
        assert_eq!(tv.snaps.nearest(s(9.9), s(0.2)), None);
        assert_eq!(tv.snaps.nearest(s(7.4), s(0.2)), Some(s(7.5)));
        assert_eq!(tv.snaps.nearest(s(4.1), s(0.2)), Some(s(4.0)));
    }
}
