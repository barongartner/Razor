# egui_dock 0.23.0, vendored for Razor

Upstream: https://github.com/anhosh/egui_dock (MIT, see LICENSE). Patched in through `[patch.crates-io]` in the root Cargo.toml so docking can look and feel finished. Every change is marked with a `Razor:` comment.

- Drop overlay (`widgets/dock_area/drag_and_drop.rs`, `resolve_razor`): the hovered panel gets a Temper outline and faint guides for its five zones (center and four edges, edge width from `DropStyle`). The zone under the pointer fills the exact area the panel will take, with a label pill ("Dock Left", "Add as Tab"). Over a tab strip a ghost tab and a marker show the exact slot. Ctrl while dragging, or dragging off the dock area, shows where a floating window will open. Dropping a tab onto its own slot does nothing.
- The panel that was dropped takes focus.
- Separators (`show/separator.rs`, `show/mod.rs`): minimum leaf size (`SeparatorStyle::min_leaf_size`) enforced at layout time, so neither a drag nor a window resize can collapse a panel; drags follow the pointer instead of summing deltas (no drift or jitter at the limits); the drawn line widens to `hover_width` on hover; double-click resets to `DockArea::reset_fraction` (the page's default).
- Tabs (`show/leaf.rs`): close buttons only on the active or hovered tab (`TabStyle::close_button_on_hover`), title padding and an accent cap on the focused tab (`TabStyle::title_padding`, `focused_top_line`), an overflow button with a menu of every tab when a strip doesn't fit, and picked or clicked tabs scroll fully into view. `DockArea::builtin_tab_menu(false)` lets the app build the whole tab context menu.
- `Style::focused_leaf_stroke` outlines the focused leaf. Floating windows use a hairline frame.
- Leaf and split rects are not serialized (they are laid out every frame), so saved layouts only change when the layout does.
