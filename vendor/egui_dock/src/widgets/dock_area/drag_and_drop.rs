use std::ops::BitOrAssign;

use egui::{
    Context, CornerRadius, Id, LayerId, NumExt, Order, Painter, Pos2, Rect, Stroke, StrokeKind, Ui,
    Vec2,
    emath::{GuiRounding, inverse_lerp},
    pos2, vec2,
};

use crate::{
    AllowedSplits, NodeIndex, NodePath, Split, Style, SurfaceIndex, TabDestination, TabInsert,
    TabPath,
};

#[derive(Debug, Clone)]
pub(super) struct HoverData {
    /// Rect of the hovered element.
    pub rect: Rect,

    /// The "address" of the tab/node being hovered over.
    pub dst: TreeComponent,

    /// If a tab title or the tab head is hovered, this is the rect of it.
    pub tab: Option<Rect>,
}

/// Specifies the location of a tab on the tree, used when moving tabs.
#[derive(Debug, Clone)]
pub(super) struct DragData {
    pub src: TreeComponent,
    pub rect: Rect,
}

#[derive(Debug, Clone)]
pub(super) enum TreeComponent {
    Surface(SurfaceIndex),
    Node(NodePath),
    Tab(TabPath),
}

impl TreeComponent {
    pub(super) fn as_tab_destination(&self) -> TabDestination {
        match *self {
            TreeComponent::Surface(surface) => TabDestination::EmptySurface(surface),
            TreeComponent::Node(dst) => TabDestination::Node(dst, TabInsert::Append),
            TreeComponent::Tab(dst) => {
                TabDestination::Node(dst.node_path(), TabInsert::Insert(dst.tab))
            }
        }
    }

    pub(super) fn node_address(&self) -> (SurfaceIndex, Option<NodeIndex>) {
        match *self {
            TreeComponent::Surface(surface) => (surface, None),
            TreeComponent::Node(dst) => (dst.surface, Some(dst.node)),
            TreeComponent::Tab(dst) => (dst.surface, Some(dst.node)),
        }
    }

    pub(super) fn surface_address(&self) -> SurfaceIndex {
        match *self {
            TreeComponent::Surface(surface)
            | TreeComponent::Node(NodePath { surface, .. })
            | TreeComponent::Tab(TabPath { surface, .. }) => surface,
        }
    }

    pub(super) fn is_surface(&self) -> bool {
        matches!(self, TreeComponent::Surface(_))
    }
}

fn make_overlay_painter(ui: &Ui) -> Painter {
    let id = Id::unique("overlay");
    let layer_id = LayerId::new(Order::Foreground, id);
    ui.ctx().layer_painter(layer_id)
}

fn draw_highlight_rect(rect: Rect, ui: &Ui, style: &Style) {
    let painter = make_overlay_painter(ui);
    painter.rect(
        rect.expand(style.overlay.hovered_leaf_highlight.expansion),
        style.overlay.hovered_leaf_highlight.corner_radius,
        style.overlay.hovered_leaf_highlight.color,
        style.overlay.hovered_leaf_highlight.stroke,
        StrokeKind::Inside,
    );
}

// Draws one of the Tab drop destination icons inside `rect`, which one you get is specified by `is_top_bottom`.
fn button_ui(
    rect: Rect,
    ui: &Ui,
    lock: &mut bool,
    mouse_pos: Pos2,
    style: &Style,
    split: Option<Split>,
) -> bool {
    let visuals = &style.overlay;
    let button_stroke = Stroke::new(1.0_f32, visuals.button_color);
    let painter = make_overlay_painter(ui);
    painter.rect_stroke(rect, 0.0, visuals.button_border_stroke, StrokeKind::Inside);
    let rect = rect.shrink(rect.width() * 0.1);
    painter.rect_stroke(rect, 0.0, button_stroke, StrokeKind::Inside);
    let rim = { Rect::from_two_pos(rect.min, rect.lerp_inside(vec2(1.0, 0.1))) };
    painter.rect(
        rim,
        0.0,
        visuals.button_color,
        Stroke::NONE,
        StrokeKind::Inside,
    );

    if let Some(split) = split {
        for line in DASHED_LINE_ALPHAS.chunks(2) {
            let start = rect.lerp_inside(lerp_vec(split, line[0]));
            let end = rect.lerp_inside(lerp_vec(split, line[1]));
            painter.line_segment([start, end], button_stroke);
        }
    }
    let is_mouse_over = rect
        .expand(style.overlay.feel.interact_expansion)
        .contains(mouse_pos);
    if is_mouse_over && !*lock {
        let vertical_alphas = vec2(1.0, 0.5);
        let horizontal_alphas = vec2(0.5, 1.0);
        let rect = match split {
            Some(Split::Above) => Rect::from_min_size(rect.min, rect.size() * vertical_alphas),
            Some(Split::Left) => Rect::from_min_size(rect.min, rect.size() * horizontal_alphas),
            Some(Split::Below) => {
                let min = rect.lerp_inside(lerp_vec(Split::Below, 0.0));
                Rect::from_min_size(min, rect.size() * vertical_alphas)
            }
            Some(Split::Right) => {
                let min = rect.lerp_inside(lerp_vec(Split::Right, 0.0));
                Rect::from_min_size(min, rect.size() * horizontal_alphas)
            }
            _ => rect,
        };
        painter.rect_filled(rect, 0.0, style.overlay.selection_color);
    }
    lock.bitor_assign(is_mouse_over);
    is_mouse_over
}

const DASHED_LINE_ALPHAS: [f32; 8] = [
    0.0625, 0.1875, 0.3125, 0.4375, 0.5625, 0.6875, 0.8125, 0.9375,
];

#[derive(PartialEq, Eq)]
enum LockState {
    /// Lock is unlocked.
    Unlocked,

    /// Lock remains locked, but can be unlocked.
    SoftLock,

    /// Lock is locked forever.
    HardLock,
}

#[derive(Debug, Clone)]
pub(super) struct DragDropState {
    pub hover: HoverData,
    pub drag: DragData,
    pub pointer: Pos2,
    /// Is some when the pointer is over rect, f64 holds the time when the lock was last active.
    pub locked: Option<f64>,
}

impl DragDropState {
    // Determines if the hover data implies we're hovering over a tab or the tab title bar.
    pub(super) fn is_on_title_bar(&self) -> bool {
        self.hover.tab.is_some()
    }

    pub(super) fn resolve_icon_based(
        &mut self,
        ui: &Ui,
        style: &Style,
        allowed_splits: AllowedSplits,
        windows_allowed: bool,
        window_bounds: Rect,
    ) -> Option<TabDestination> {
        assert!(!self.is_on_title_bar());

        draw_highlight_rect(self.hover.rect, ui, style);
        let mut hovering_buttons = false;
        let total_button_spacing = style.overlay.button_spacing * 2.0;
        let (rect, pointer) = (self.hover.rect, self.pointer);
        let rect = rect.shrink(style.overlay.button_spacing);
        let shortest_side = ((rect.width() - total_button_spacing) / 3.0)
            .min((rect.height() - total_button_spacing) / 3.0)
            .min(style.overlay.max_button_size);

        let mut destination: Option<TabDestination> = windows_allowed
            .then(|| TabDestination::Window(Rect::from_min_size(pointer, self.drag.rect.size())));

        let center = rect.center();
        let rect = Rect::from_center_size(center, Vec2::splat(shortest_side));

        if button_ui(rect, ui, &mut hovering_buttons, pointer, style, None) {
            match self.hover.dst {
                TreeComponent::Node(path) => {
                    destination = Some(TabDestination::Node(path, TabInsert::Append))
                }
                TreeComponent::Surface(surface) => {
                    destination = Some(TabDestination::EmptySurface(surface))
                }
                _ => (),
            }
        }

        for split in [Split::Below, Split::Right, Split::Above, Split::Left] {
            match allowed_splits {
                AllowedSplits::TopBottomOnly if !split.is_top_bottom() => continue,
                AllowedSplits::LeftRightOnly if !split.is_left_right() => continue,
                AllowedSplits::None => continue,
                _ => {
                    let offset_value = shortest_side + style.overlay.button_spacing;
                    let offset_vector = match split {
                        Split::Above => vec2(0.0, -offset_value),
                        Split::Below => vec2(0.0, offset_value),
                        Split::Left => vec2(-offset_value, 0.0),
                        Split::Right => vec2(offset_value, 0.0),
                    };
                    if button_ui(
                        Rect::from_center_size(center + offset_vector, Vec2::splat(shortest_side)),
                        ui,
                        &mut hovering_buttons,
                        pointer,
                        style,
                        Some(split),
                    ) && let TreeComponent::Node(path) = self.hover.dst
                    {
                        destination = Some(TabDestination::Node(path, TabInsert::Split(split)))
                    }
                }
            }
        }
        let hovering_rect = self.hover.rect.contains(pointer);
        let target_lock_state = match (hovering_rect, hovering_buttons) {
            (false, false) => LockState::Unlocked,
            (_, true) => LockState::HardLock,
            (true, _) => LockState::SoftLock,
        };
        self.update_lock(target_lock_state, style, ui.ctx());
        if let Some(TabDestination::Window(rect)) = destination {
            let rect = self.window_preview_rect(rect);
            let rect_bounded = constrain_rect_to_area(ui, rect, window_bounds);
            draw_window_rect(rect_bounded, ui, style);
        }
        destination
    }

    pub(super) fn resolve_traditional(
        &mut self,
        ui: &Ui,
        style: &Style,
        allowed_splits: AllowedSplits,
        windows_allowed: bool,
        window_bounds: Rect,
    ) -> Option<TabDestination> {
        // If windows are not allowed, any hover over a window is immediately disallowed.
        if !windows_allowed && self.hover.dst.surface_address() != SurfaceIndex::main() {
            return None;
        }
        draw_highlight_rect(self.hover.rect, ui, style);

        // Deals with hovers over tab bar and tab titles.
        if let Some(rect) = self.hover.tab {
            draw_drop_rect(rect, ui, style);
            let target_lock_state = if rect.contains(self.pointer) {
                LockState::SoftLock
            } else {
                LockState::Unlocked
            };
            self.update_lock(target_lock_state, style, ui.ctx());
            return Some(self.hover.dst.as_tab_destination());
        }

        // Main cases, splits, window creations, etc.
        let (hover_rect, pointer) = (self.hover.rect, self.pointer);
        let center = hover_rect.center();

        let (tab_insertion, overlay_rect) = {
            // A reverse lerp of the pointers position relative to the hovered leaf rect.
            // Range is (-0.5, -0.5) to (0.5, 0.5)
            let a_pos = (Pos2::new(
                inverse_lerp(hover_rect.x_range().into(), pointer.x).unwrap(),
                inverse_lerp(hover_rect.y_range().into(), pointer.y).unwrap(),
            ) - Pos2::new(0.5, 0.5))
            .to_pos2();

            let center_drop_rect = Rect::from_center_size(
                Pos2::ZERO,
                Vec2::splat(style.overlay.feel.center_drop_coverage),
            );
            let window_drop_rect = Rect::from_center_size(
                Pos2::ZERO,
                Vec2::splat(style.overlay.feel.window_drop_coverage),
            );

            // Find out what kind of tab insertion (if any) should be used to move this widget.
            if center_drop_rect.contains(a_pos) {
                (Some(TabInsert::Append), Rect::EVERYTHING)
            } else if window_drop_rect.contains(a_pos) {
                match windows_allowed {
                    true => (None, Rect::NOTHING),
                    false => (Some(TabInsert::Append), Rect::EVERYTHING),
                }
            } else {
                // Assessing if were above/below the two linear functions x-y=0 and -x-y=0 determines
                // what "diagonal" quadrant were in.
                let a_pos = match allowed_splits {
                    AllowedSplits::All => a_pos,
                    AllowedSplits::LeftRightOnly => Pos2::new(a_pos.x, 0.0),
                    AllowedSplits::TopBottomOnly => Pos2::new(0.0, a_pos.y),
                    AllowedSplits::None => Pos2::ZERO,
                };
                if a_pos == Pos2::ZERO {
                    match windows_allowed {
                        true => (None, Rect::NOTHING),
                        false => (Some(TabInsert::Append), Rect::EVERYTHING),
                    }
                } else {
                    match (a_pos.x - a_pos.y > 0., -a_pos.x - a_pos.y > 0.) {
                        (true, true) => (
                            Some(TabInsert::Split(Split::Above)),
                            Rect::everything_above(center.y),
                        ),
                        (false, true) => (
                            Some(TabInsert::Split(Split::Left)),
                            Rect::everything_left_of(center.x),
                        ),
                        (true, false) => (
                            Some(TabInsert::Split(Split::Right)),
                            Rect::everything_right_of(center.x),
                        ),
                        (false, false) => (
                            Some(TabInsert::Split(Split::Below)),
                            Rect::everything_below(center.y),
                        ),
                    }
                }
            }
        };

        let default_value = windows_allowed
            .then(|| TabDestination::Window(Rect::from_min_size(pointer, self.drag.rect.size())));
        let final_result = tab_insertion.map_or(default_value, |tab| match self.hover.dst {
            TreeComponent::Surface(surface) => Some(TabDestination::EmptySurface(surface)),
            TreeComponent::Node(path) => Some(TabDestination::Node(path, tab)),
            _ => None,
        });

        self.update_lock(LockState::SoftLock, style, ui.ctx());

        // Draw the overlay
        match final_result {
            Some(TabDestination::Window(rect)) => {
                let rect = self.window_preview_rect(rect);
                let rect_bounded = constrain_rect_to_area(ui, rect, window_bounds);
                draw_window_rect(rect_bounded, ui, style);
            }
            Some(_) => {
                draw_drop_rect(hover_rect.intersect(overlay_rect), ui, style);
            }
            None => (),
        }

        final_result
    }

    fn update_lock(&mut self, target_state: LockState, style: &Style, ctx: &Context) {
        match self.locked.as_mut() {
            Some(lock_time) => {
                if target_state == LockState::HardLock {
                    *lock_time = ctx.input(|i| i.time);
                }
                let window_hold = if !self.hover.dst.surface_address().is_main() {
                    ctx.request_repaint();
                    self.is_locked(style, ctx)
                } else {
                    false
                };
                if target_state == LockState::Unlocked && !window_hold {
                    self.locked = None;
                }
            }
            None => {
                if target_state != LockState::Unlocked {
                    self.locked = Some(ctx.input(|i| i.time));
                }
            }
        }
    }

    pub(super) fn is_locked(&self, style: &Style, ctx: &Context) -> bool {
        match self.locked.as_ref() {
            Some(lock_time) => {
                let elapsed = ctx.input(|i| (i.time - lock_time) as f32);
                ctx.request_repaint();
                elapsed < style.overlay.feel.max_preference_time
            }
            None => false,
        }
    }

    fn window_preview_rect(&self, rect: Rect) -> Rect {
        if self.drag.src.surface_address() == SurfaceIndex::main() {
            Rect::from_min_size(rect.min, rect.size() * 0.8)
        } else {
            rect
        }
    }
}

#[inline(always)]
const fn lerp_vec(split: Split, alpha: f32) -> Vec2 {
    if split.is_top_bottom() {
        vec2(alpha, 0.5)
    } else {
        vec2(0.5, alpha)
    }
}

// Draws a filled rect describing where a tab will be dropped.
#[inline(always)]
fn draw_drop_rect(rect: Rect, ui: &Ui, style: &Style) {
    let painter = make_overlay_painter(ui);
    painter.rect_filled(rect, 0.0, style.overlay.selection_color);
}

// Draws a stroked rect describing where a tab will be dropped.
#[inline(always)]
fn draw_window_rect(rect: Rect, ui: &Ui, style: &Style) {
    let painter = make_overlay_painter(ui);
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(
            style.overlay.selection_stroke_width,
            style.overlay.selection_color,
        ),
        StrokeKind::Inside,
    );
}

/// An adapted version of the [`egui::Area`]s code for restricting an area rect to a bound.
fn constrain_rect_to_area(ui: &Ui, rect: Rect, mut bounds: Rect) -> Rect {
    if rect.width() > bounds.width() {
        // Allow overlapping side bars.
        let screen_rect = ui.ctx().content_rect();
        (bounds.min.x, bounds.max.x) = (screen_rect.min.x, screen_rect.max.x);
    }
    if rect.height() > bounds.height() {
        // Allow overlapping top/bottom bars:
        let screen_rect = ui.ctx().content_rect();
        (bounds.min.y, bounds.max.y) = (screen_rect.min.y, screen_rect.max.y);
    }

    let mut pos = rect.min;

    // Constrain to screen, unless window is too large to fit:
    let margin_x = (rect.width() - bounds.width()).at_least(0.0);
    let margin_y = (rect.height() - bounds.height()).at_least(0.0);

    pos.x = pos.x.at_most(bounds.right() + margin_x - rect.width()); // move left if needed
    pos.x = pos.x.at_least(bounds.left() - margin_x); // move right if needed
    pos.y = pos.y.at_most(bounds.bottom() + margin_y - rect.height()); // move right if needed
    pos.y = pos.y.at_least(bounds.top() - margin_y); // move down if needed

    pos = pos.round_to_pixels(ui.painter().pixels_per_point());

    Rect::from_min_size(pos, rect.size())
}

// ---- Razor drop overlay ----------------------------------------------------------------------
//
// Replaces the stock highlighted areas: the hovered leaf gets an accent outline and faint guides
// for its five zones, the zone under the pointer shows the exact area the panel will take with a
// label naming the drop, the tab strip shows an insertion marker at the exact slot, and holding
// Ctrl (or leaving the dock area) shows where the floating window will open.

/// Which part of a leaf the pointer is over while dragging a tab.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum DropZone {
    Center,
    Split(Split),
}

/// The edge zone width for a leaf rect.
pub(super) fn edge_zone(rect: Rect, style: &Style) -> f32 {
    let d = &style.drop;
    (rect.width().min(rect.height()) * d.edge_zone_fraction).clamp(d.edge_zone_min, d.edge_zone_max)
}

/// The zone of `rect` under `pointer`: the nearest edge if it is within the edge zone (and that
/// split is allowed), else the center.
pub(super) fn zone_at(rect: Rect, pointer: Pos2, allowed: AllowedSplits, style: &Style) -> DropZone {
    let t = edge_zone(rect, style);
    let mut best: Option<(f32, Split)> = None;
    for (d, split) in [
        (pointer.x - rect.left(), Split::Left),
        (rect.right() - pointer.x, Split::Right),
        (pointer.y - rect.top(), Split::Above),
        (rect.bottom() - pointer.y, Split::Below),
    ] {
        let ok = match allowed {
            AllowedSplits::All => true,
            AllowedSplits::LeftRightOnly => split.is_left_right(),
            AllowedSplits::TopBottomOnly => split.is_top_bottom(),
            AllowedSplits::None => false,
        };
        if ok && d < t && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, split));
        }
    }
    best.map_or(DropZone::Center, |(_, s)| DropZone::Split(s))
}

/// The area a panel split into `rect` on `split` will take, using the same pixel math as the
/// layout: a 0.5 fraction, moved so neither side is under its minimum (`new_min` for the
/// dropped panel, `old_min` for the one already there), the separator centered on it.
pub(super) fn split_preview(rect: Rect, split: Split, separator: f32, new_min: Vec2, old_min: Vec2) -> Rect {
    let half = separator * 0.5;
    let mid = |start: f32, size: f32, lo: f32, hi: f32| {
        super::show::effective_midpoint(start, size, 0.5, (lo, hi), separator)
    };
    let cx = match split {
        Split::Left => mid(rect.left(), rect.width(), new_min.x, old_min.x),
        Split::Right => mid(rect.left(), rect.width(), old_min.x, new_min.x),
        _ => rect.center().x,
    };
    let cy = match split {
        Split::Above => mid(rect.top(), rect.height(), new_min.y, old_min.y),
        Split::Below => mid(rect.top(), rect.height(), old_min.y, new_min.y),
        _ => rect.center().y,
    };
    match split {
        Split::Left => Rect::from_min_max(rect.min, pos2(cx - half, rect.max.y)),
        Split::Right => Rect::from_min_max(pos2(cx + half, rect.min.y), rect.max),
        Split::Above => Rect::from_min_max(rect.min, pos2(rect.max.x, cy - half)),
        Split::Below => Rect::from_min_max(pos2(rect.min.x, cy + half), rect.max),
    }
}

/// The insertion slot in a tab strip for a pointer x: before the first tab whose middle is
/// right of the pointer, else after the last. Returns the slot and the marker x.
pub(super) fn insertion_slot(tabs: &[Rect], x: f32) -> (usize, f32) {
    for (i, r) in tabs.iter().enumerate() {
        if x < r.center().x {
            let left = if i == 0 { r.left() + 1.0 } else { (tabs[i - 1].right() + r.left()) * 0.5 };
            return (i, left);
        }
    }
    match tabs.last() {
        Some(r) => (tabs.len(), r.right() + 1.0),
        None => (0, 0.0),
    }
}

/// Draws the label pill at `at`, moved clear of the pointer (where the dragged tab is drawn).
fn draw_label(painter: &Painter, at: Pos2, pointer: Pos2, area: Rect, text: &str, style: &Style) {
    let d = &style.drop;
    let galley = painter.layout_no_wrap(text.to_owned(), d.label_font.clone(), d.label_text);
    let size = galley.size() + vec2(20.0, 10.0);
    let mut rect = Rect::from_center_size(at, size);
    // The dragged tab sits around the pointer: about a tab wide, a tab bar tall.
    let ghost = Rect::from_center_size(pointer, vec2(220.0, 48.0));
    if rect.intersects(ghost) {
        let below = Rect::from_center_size(pos2(at.x, pointer.y + 24.0 + 8.0 + size.y * 0.5), size);
        let above = Rect::from_center_size(pos2(at.x, pointer.y - 24.0 - 8.0 - size.y * 0.5), size);
        rect = if area.contains_rect(below) || !area.contains_rect(above) { below } else { above };
    }
    let rect = rect.round_to_pixels(painter.pixels_per_point());
    painter.rect(rect, 4.0, d.label_bg, Stroke::new(1.0, d.accent), StrokeKind::Inside);
    painter.galley(rect.center() - galley.size() * 0.5, galley, d.label_text);
}

fn draw_zone_guides(painter: &Painter, rect: Rect, t: f32, style: &Style) {
    let inner = rect.shrink(t);
    if inner.width() <= 0.0 || inner.height() <= 0.0 {
        return;
    }
    let s = Stroke::new(1.0, style.drop.zone_guide);
    painter.rect_stroke(inner, 0.0, s, StrokeKind::Middle);
    for (a, b) in [
        (rect.left_top(), inner.left_top()),
        (rect.right_top(), inner.right_top()),
        (rect.left_bottom(), inner.left_bottom()),
        (rect.right_bottom(), inner.right_bottom()),
    ] {
        painter.line_segment([a, b], s);
    }
}

fn draw_area(painter: &Painter, rect: Rect, style: &Style) {
    painter.rect(rect.shrink(1.0), 0.0, style.drop.fill, Stroke::new(2.0, style.drop.accent), StrokeKind::Inside);
}

fn draw_marker(painter: &Painter, x: f32, bar: Rect, style: &Style) {
    let c = style.drop.accent;
    let (top, bottom) = (bar.top() + 3.0, bar.bottom() - 3.0);
    painter.rect_filled(Rect::from_min_max(pos2(x - 1.0, top), pos2(x + 1.0, bottom)), 0.0, c);
    let w = 4.0;
    painter.add(egui::Shape::convex_polygon(
        vec![pos2(x - w, top - 1.0), pos2(x + w, top - 1.0), pos2(x, top + w - 1.0)],
        c,
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![pos2(x - w, bottom + 1.0), pos2(x, bottom - w + 1.0), pos2(x + w, bottom + 1.0)],
        c,
        Stroke::NONE,
    ));
}

/// What the Razor overlay needs to know beyond the drag state.
pub(super) struct DropContext<'a> {
    pub allowed_splits: AllowedSplits,
    pub windows_allowed: bool,
    pub window_bounds: Rect,
    pub tab_rects: &'a [(NodePath, Vec<Rect>)],
    pub area_rect: Option<Rect>,
    pub float_requested: bool,
    /// The dragged tab, its leaf's tab count, and that leaf's rect.
    pub src: TabPath,
    pub src_count: usize,
    pub src_leaf: Option<Rect>,
    /// Width of the dragged tab's title, for the ghost slot in a tab strip.
    pub src_tab_width: Option<f32>,
    /// Minimum size of the dragged panel, and of the hovered leaf.
    pub src_min: Vec2,
    pub dst_min: Vec2,
}

impl DragDropState {
    pub(super) fn resolve_razor(&mut self, ui: &Ui, style: &Style, cx: DropContext<'_>) -> Option<TabDestination> {
        let painter = make_overlay_painter(ui);
        let pointer = self.pointer;
        let outside = cx.area_rect.is_some_and(|r| !r.contains(pointer));

        // Float: Ctrl held, or dragged off the dock area.
        if cx.windows_allowed && (cx.float_requested || outside) {
            let mut size = style.drop.float_size;
            if let Some(r) = cx.src_leaf {
                size = size.min(r.size()).max(vec2(240.0, 160.0));
            }
            let rect = Rect::from_min_size(pointer - vec2(40.0, 14.0), size);
            let rect = constrain_rect_to_area(ui, rect, cx.window_bounds);
            painter.rect(rect, 8.0, style.drop.fill, Stroke::new(2.0, style.drop.accent), StrokeKind::Inside);
            painter.rect_filled(
                Rect::from_min_size(rect.min, vec2(rect.width(), style.tab_bar.height)).shrink(2.0),
                CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 },
                style.drop.fill,
            );
            draw_label(&painter, rect.center(), pointer, rect, &style.drop.label_float, style);
            // `detach_tab` shrinks windows that come from the main surface to 80%.
            let size = if cx.src.surface.is_main() { rect.size() / 0.8 } else { rect.size() };
            return Some(TabDestination::Window(Rect::from_min_size(rect.min, size)));
        }
        if outside {
            return None;
        }

        if !cx.windows_allowed && self.hover.dst.surface_address() != SurfaceIndex::main() {
            return None;
        }

        let leaf = self.hover.rect;
        match self.hover.dst {
            TreeComponent::Surface(surface) => {
                draw_area(&painter, leaf, style);
                draw_label(&painter, leaf.center(), pointer, leaf, &style.drop.label_tab, style);
                return Some(TabDestination::EmptySurface(surface));
            }
            TreeComponent::Node(_) | TreeComponent::Tab(_) => {}
        }
        let (surface, node) = self.hover.dst.node_address();
        let path = NodePath { surface, node: node? };
        let same_leaf = cx.src.node_path() == path;

        // Tab strip: insertion marker at the exact slot.
        if self.hover.tab.is_some() {
            let bar = Rect::from_min_size(leaf.min, vec2(leaf.width(), style.tab_bar.height));
            let tabs = cx.tab_rects.iter().find(|(p, _)| *p == path).map(|(_, v)| v.as_slice()).unwrap_or(&[]);
            let (mut slot, x) = insertion_slot(tabs, pointer.x);
            painter.rect_stroke(leaf.shrink(0.5), 0.0, Stroke::new(1.0, style.drop.accent), StrokeKind::Inside);
            if same_leaf {
                // The tab leaves its slot first, so slots after it move down one.
                if cx.src.tab.0 < slot {
                    slot -= 1;
                }
                if slot == cx.src.tab.0 {
                    return None;
                }
            }
            painter.rect_filled(bar, 0.0, style.drop.fill);
            let x = x.clamp(bar.left() + 2.0, bar.right() - 2.0);
            // A tab-sized ghost at the slot, then the marker on its leading edge.
            let w = cx.src_tab_width.unwrap_or(96.0).min((bar.right() - x - 2.0).max(0.0));
            if w > 8.0 {
                let ghost = Rect::from_min_max(pos2(x + 2.0, bar.top() + 3.0), pos2(x + 2.0 + w, bar.bottom()));
                painter.rect(
                    ghost,
                    CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 },
                    style.drop.fill,
                    Stroke::new(1.0, style.drop.zone_guide),
                    StrokeKind::Inside,
                );
            }
            draw_marker(&painter, x, bar, style);
            return Some(TabDestination::Node(path, TabInsert::Insert(crate::TabIndex(slot))));
        }

        // Body: center adds as a tab, edges split.
        let deserted = same_leaf && cx.src_count == 1;
        let allowed = if deserted { AllowedSplits::None } else { cx.allowed_splits };
        let t = edge_zone(leaf, style);
        painter.rect_stroke(leaf.shrink(0.5), 0.0, Stroke::new(1.0, style.drop.accent), StrokeKind::Inside);
        if deserted {
            return None;
        }
        if allowed != AllowedSplits::None {
            draw_zone_guides(&painter, leaf, t, style);
        }
        match zone_at(leaf, pointer, allowed, style) {
            DropZone::Center => {
                if same_leaf {
                    // Already a tab here.
                    return None;
                }
                draw_area(&painter, leaf, style);
                draw_label(&painter, leaf.center(), pointer, leaf, &style.drop.label_tab, style);
                Some(TabDestination::Node(path, TabInsert::Append))
            }
            DropZone::Split(split) => {
                let min = style.separator.min_leaf_size;
                let area = split_preview(leaf, split, style.separator.width, cx.src_min.max(min), cx.dst_min.max(min));
                draw_area(&painter, area, style);
                let label = match split {
                    Split::Left => &style.drop.label_left,
                    Split::Right => &style.drop.label_right,
                    Split::Above => &style.drop.label_top,
                    Split::Below => &style.drop.label_bottom,
                };
                draw_label(&painter, area.center(), pointer, area, label, style);
                Some(TabDestination::Node(path, TabInsert::Split(split)))
            }
        }
    }
}

#[cfg(test)]
mod razor_tests {
    use super::*;

    #[test]
    fn zones_follow_the_nearest_edge() {
        let style = Style::default();
        let r = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0));
        // Edge zone is 0.3 * 400 = 120.
        assert_eq!(zone_at(r, pos2(400.0, 200.0), AllowedSplits::All, &style), DropZone::Center);
        assert_eq!(zone_at(r, pos2(20.0, 200.0), AllowedSplits::All, &style), DropZone::Split(Split::Left));
        assert_eq!(zone_at(r, pos2(790.0, 200.0), AllowedSplits::All, &style), DropZone::Split(Split::Right));
        assert_eq!(zone_at(r, pos2(400.0, 10.0), AllowedSplits::All, &style), DropZone::Split(Split::Above));
        assert_eq!(zone_at(r, pos2(400.0, 390.0), AllowedSplits::All, &style), DropZone::Split(Split::Below));
        // Corner: nearest edge wins.
        assert_eq!(zone_at(r, pos2(10.0, 30.0), AllowedSplits::All, &style), DropZone::Split(Split::Left));
        assert_eq!(zone_at(r, pos2(30.0, 10.0), AllowedSplits::All, &style), DropZone::Split(Split::Above));
        assert_eq!(zone_at(r, pos2(20.0, 200.0), AllowedSplits::TopBottomOnly, &style), DropZone::Center);
        assert_eq!(zone_at(r, pos2(20.0, 200.0), AllowedSplits::None, &style), DropZone::Center);
    }

    #[test]
    fn previews_take_half_minus_the_separator() {
        let r = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0));
        let z = Vec2::ZERO;
        assert_eq!(split_preview(r, Split::Left, 2.0, z, z), Rect::from_min_max(Pos2::ZERO, pos2(399.0, 400.0)));
        assert_eq!(split_preview(r, Split::Below, 2.0, z, z), Rect::from_min_max(pos2(0.0, 201.0), pos2(800.0, 400.0)));
        // The panel already there needs 500: the new one gets what's left.
        let big = vec2(500.0, 0.0);
        assert_eq!(split_preview(r, Split::Right, 2.0, z, big), Rect::from_min_max(pos2(502.0, 0.0), pos2(800.0, 400.0)));
    }

    #[test]
    fn slots_fall_between_tab_middles() {
        let tabs = [
            Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 28.0)),
            Rect::from_min_size(pos2(102.0, 0.0), vec2(80.0, 28.0)),
        ];
        assert_eq!(insertion_slot(&tabs, 10.0), (0, 1.0));
        assert_eq!(insertion_slot(&tabs, 60.0), (1, 101.0));
        assert_eq!(insertion_slot(&tabs, 150.0), (2, 183.0));
        assert_eq!(insertion_slot(&[], 150.0).0, 0);
    }
}
