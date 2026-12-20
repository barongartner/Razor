//! Hosting panels in the dock: the shell's own (timeline, monitors) and whatever the panels
//! agent's `panels::all()` returns, matched to layout slots by title. Slots with no panel yet
//! show a placeholder that says so.

use super::keymap::Keymap;
use super::pages::{self, *};
use crate::ctx::AppCtx;
use crate::monitors::{MonitorAction, MonitorKind, MonitorSource, MonitorView};
use crate::panel::Panel;
use crate::theme;
use crate::timeline::visuals::ClipVisuals;
use crate::timeline::TimelineView;
use eframe::egui::{self, Align2, Id, WidgetText};
use egui_dock::{DockState, Node, NodeIndex, NodePath, SurfaceIndex, TabDestination, TabInsert};

/// Which panel last took a click: decides where I/O/J/K/L go.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Focus {
    Timeline,
    Program,
    Source,
    Other,
}

/// Panels built by the panels agent. Present after the merge (build.rs sets `razor_panels`
/// when `src/panels/mod.rs` exists).
pub fn external_panels() -> Vec<Box<dyn Panel>> {
    #[cfg(razor_panels)]
    {
        crate::panels::all()
    }
    #[cfg(not(razor_panels))]
    {
        Vec::new()
    }
}

/// Other names a panel might go by for each layout slot.
fn aliases(key: &str) -> &'static [&'static str] {
    match key {
        MEDIA => &["media", "media bin", "bin", "project", "media pool", "browser"],
        INSPECTOR => &["inspector", "effect controls", "properties"],
        EFFECTS => &["effects", "effects browser", "effects library"],
        ASK_AI => &["ask ai", "ai", "claude"],
        MIXER => &["audio mixer", "mixer", "audio"],
        SCOPES => &["scopes", "video scopes", "lumetri scopes"],
        COLOR => &["color", "lumetri", "color wheels", "lumetri color"],
        EXPORT => &["export", "export queue", "deliver"],
        MARKERS => &["markers"],
        CAPTIONS => &["captions", "transcript", "text"],
        _ => &[],
    }
}

/// Index of the panel for a layout slot: exact title first, then known aliases.
pub fn find_panel(panels: &[Box<dyn Panel>], key: &str) -> Option<usize> {
    if let Some(i) = panels.iter().position(|p| p.title().eq_ignore_ascii_case(key)) {
        return Some(i);
    }
    let al = aliases(key);
    panels.iter().position(|p| {
        let t = p.title().to_lowercase();
        al.contains(&t.as_str())
    })
}

pub struct DockViewer<'a> {
    pub cx: &'a mut AppCtx,
    pub timeline: &'a mut TimelineView,
    pub program: &'a mut MonitorView,
    pub source: &'a mut MonitorView,
    pub panels: &'a mut Vec<Box<dyn Panel>>,
    pub engine: Option<&'a mut (dyn MonitorSource + 'static)>,
    pub visuals: &'a mut dyn ClipVisuals,
    pub keymap: &'a Keymap,
    pub focus: &'a mut Focus,
    pub monitor_actions: &'a mut Vec<(MonitorKind, MonitorAction)>,
    /// Tab context menu picks, applied to the dock after it's drawn.
    pub cmds: Vec<DockCmd>,
    /// Showing one panel maximized (its menu offers Restore).
    pub maximized: bool,
    /// Drawing the second window's panels (their menu offers Move to Main Window).
    pub second: bool,
}

impl egui_dock::TabViewer for DockViewer<'_> {
    type Tab = String;

    fn title(&mut self, tab: &mut String) -> WidgetText {
        let t = match tab.as_str() {
            PROGRAM => format!("Program: {}", self.cx.sequence().name),
            // The sequence tabs under it name the sequence.
            TIMELINE => "Timeline".to_string(),
            _ => tab.clone(),
        };
        WidgetText::from(egui::RichText::new(t).font(theme::medium(12.0)))
    }

    fn id(&mut self, tab: &mut String) -> Id {
        Id::new(("razor-tab", tab.as_str()))
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut String) {
        if crate::profile::enabled() {
            let name = format!("tab {tab}");
            crate::profile::scope(|| name, || self.tab_ui(ui, tab));
        } else {
            self.tab_ui(ui, tab);
        }
    }

    fn context_menu(&mut self, ui: &mut egui::Ui, tab: &mut String, path: NodePath) {
        let name = tab.clone();
        let pick = |ui: &mut egui::Ui, label: &str, hint: &str, cmd: DockCmd, cmds: &mut Vec<DockCmd>| {
            if ui.add(egui::Button::new(label).shortcut_text(hint)).clicked() {
                cmds.push(cmd);
                ui.close();
            }
        };
        let cmds = &mut self.cmds;
        if self.maximized {
            pick(ui, "Restore Panel Size", "`  (grave)", DockCmd::Restore, cmds);
            return;
        }
        pick(ui, "Close Panel", "Middle-click", DockCmd::Close(name.clone()), cmds);
        pick(ui, "Close Other Panels in Group", "", DockCmd::CloseOthers(name.clone()), cmds);
        ui.separator();
        if self.second {
            pick(ui, "Move to Main Window", "", DockCmd::ToMain(name.clone()), cmds);
        } else {
            pick(ui, "Move to Second Window", "", DockCmd::ToSecond(name.clone()), cmds);
        }
        if path.surface.is_main() {
            pick(ui, "Float Panel", "Ctrl+drag", DockCmd::Float(name.clone()), cmds);
            pick(ui, "Undock Panel Group", "", DockCmd::FloatGroup(name.clone()), cmds);
        } else {
            pick(ui, "Dock Panel", "", DockCmd::Dock(name.clone()), cmds);
        }
        // Maximize and Reset are the main window's (the second one has no saved default).
        if self.second {
            return;
        }
        pick(ui, "Maximize Panel", "`  (grave)", DockCmd::Maximize(name), cmds);
        ui.separator();
        pick(ui, "Reset Page Layout", "", DockCmd::ResetLayout, cmds);
    }

    fn minimum_size(&self, tab: &String) -> egui::Vec2 {
        // Room for each panel's own toolbar before it starts to overlap itself.
        match tab.as_str() {
            PROGRAM | SOURCE => egui::vec2(440.0, 220.0),
            TIMELINE => egui::vec2(420.0, 150.0),
            _ => egui::vec2(180.0, 96.0),
        }
    }

    fn scroll_bars(&self, tab: &String) -> [bool; 2] {
        if pages::BUILT_IN.contains(&tab.as_str()) { [false, false] } else { [true, true] }
    }
}

impl DockViewer<'_> {
    fn tab_ui(&mut self, ui: &mut egui::Ui, tab: &mut String) {
        let clicked_here = ui.rect_contains_pointer(ui.max_rect()) && ui.input(|i| i.pointer.any_pressed());
        match tab.as_str() {
            TIMELINE => {
                if clicked_here {
                    *self.focus = Focus::Timeline;
                }
                self.timeline.ui(ui, self.cx, self.keymap, self.visuals);
            }
            PROGRAM => {
                let out = self.program.ui(ui, self.cx, self.engine.as_deref_mut(), self.visuals);
                if out.focused {
                    *self.focus = Focus::Program;
                }
                self.monitor_actions.extend(out.actions.into_iter().map(|a| (MonitorKind::Program, a)));
            }
            SOURCE => {
                let out = self.source.ui(ui, self.cx, self.engine.as_deref_mut(), self.visuals);
                if out.focused {
                    *self.focus = Focus::Source;
                }
                self.monitor_actions.extend(out.actions.into_iter().map(|a| (MonitorKind::Source, a)));
            }
            key => {
                if clicked_here {
                    *self.focus = Focus::Other;
                }
                match find_panel(self.panels, key) {
                    Some(i) => {
                        egui::Frame::new().inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                            self.panels[i].ui(ui, self.cx);
                        });
                    }
                    None => placeholder(ui, key),
                }
            }
        }
    }
}

/// Dock state the shell keeps beside the page layouts: the maximized panel and what was last
/// seen, to notice layout changes.
#[derive(Default)]
pub struct DockUi {
    /// The page and the one-panel dock shown in place of its layout while a panel is maximized.
    maximized: Option<(Page, DockState<String>)>,
    /// Each page's layout as last seen, serialized.
    seen: std::collections::HashMap<Page, String>,
}

impl DockUi {
    pub fn maximized(&self, page: Page) -> Option<&str> {
        match &self.maximized {
            Some((p, d)) if *p == page => d.iter_all_tabs().next().map(|(_, t)| t.as_str()),
            _ => None,
        }
    }

    pub fn maximize(&mut self, page: Page, name: String) {
        self.maximized = Some((page, DockState::new(vec![name])));
    }

    pub fn restore(&mut self) {
        self.maximized = None;
    }

    /// ` toggles: restore if a panel is maximized, else maximize the one under the pointer (or
    /// the focused one).
    pub fn toggle(&mut self, page: Page, dock: &DockState<String>, pointer: Option<egui::Pos2>) {
        if self.maximized(page).is_some() {
            self.restore();
        } else if let Some(name) = panel_to_maximize(dock, pointer) {
            self.maximize(page, name);
        }
    }

    /// True when `dock` differs from how it looked the last time this was asked (the first look
    /// only records it).
    pub fn layout_changed(&mut self, page: Page, dock: &DockState<String>) -> bool {
        let Ok(now) = serde_json::to_string(dock) else { return false };
        match self.seen.insert(page, now.clone()) {
            Some(before) => before != now,
            None => false,
        }
    }
}

/// Draw a page's dock (or its maximized panel). Returns the menu picks the app must handle
/// (Reset); the others are applied here.
pub fn show(ui: &mut egui::Ui, page: Page, dock: &mut DockState<String>, dui: &mut DockUi, viewer: &mut DockViewer, style: egui_dock::Style) -> Vec<DockCmd> {
    let screen = ui.ctx().content_rect();
    if let Some((_, max)) = dui.maximized.as_mut().filter(|(p, _)| *p == page) {
        viewer.maximized = true;
        let area = ui.available_rect_before_wrap();
        egui_dock::DockArea::new(max)
            .id(Id::new(("razor-dock-max", page.key())))
            .style(style)
            .draggable_tabs(false)
            .show_close_buttons(false)
            .show_add_buttons(false)
            .tab_context_menus(true)
            .builtin_tab_menu(false)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            .show_inside(ui, viewer);
        maximized_hint(ui, area);
    } else {
        viewer.maximized = false;
        let default = pages::default_layout(page);
        let shape = dock.clone();
        egui_dock::DockArea::new(dock)
            .id(Id::new(("razor-dock", page.key())))
            .style(style)
            .show_close_buttons(true)
            .show_add_buttons(false)
            .tab_context_menus(true)
            .builtin_tab_menu(false)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            .reset_fraction(move |path| default_fraction(&default, &shape, path))
            .show_inside(ui, viewer);
    }
    let mut back = Vec::new();
    for c in std::mem::take(&mut viewer.cmds) {
        match c {
            DockCmd::Maximize(name) => dui.maximize(page, name),
            DockCmd::Restore => dui.restore(),
            c => back.extend(apply(dock, c, screen)),
        }
    }
    back
}

/// Draw the second window's dock for a page. Its menu picks are applied here, except Move to
/// Main Window, which is returned for the app.
pub fn show_second(ui: &mut egui::Ui, page: Page, dock: &mut DockState<String>, viewer: &mut DockViewer, style: egui_dock::Style) -> Vec<DockCmd> {
    let screen = ui.ctx().content_rect();
    viewer.maximized = false;
    egui_dock::DockArea::new(dock)
        .id(Id::new(("razor-dock-second", page.key())))
        .style(style)
        .show_close_buttons(true)
        .show_add_buttons(false)
        .tab_context_menus(true)
        .builtin_tab_menu(false)
        .show_leaf_close_all_buttons(false)
        .show_leaf_collapse_buttons(false)
        .show_inside(ui, viewer);
    let mut back = Vec::new();
    for c in std::mem::take(&mut viewer.cmds) {
        match c {
            DockCmd::Maximize(_) | DockCmd::Restore | DockCmd::ResetLayout => {}
            c => back.extend(apply(dock, c, screen)),
        }
    }
    back
}

/// Add a panel to a dock: to its biggest leaf, or as the only tab of an empty one.
pub fn add_tab(dock: &mut DockState<String>, name: String) {
    match largest_leaf(dock) {
        Some(leaf) => {
            dock.main_surface_mut()[leaf].append_tab(name.clone());
            if let Some(p) = dock.find_tab(&name) {
                let _ = dock.set_active_tab(p);
            }
        }
        None => dock.push_to_first_leaf(name),
    }
}

/// A quiet note at the right of a maximized panel's tab strip.
fn maximized_hint(ui: &egui::Ui, area: egui::Rect) {
    let at = egui::pos2(area.right() - 10.0, area.top() + 14.0);
    ui.painter().text(at, Align2::RIGHT_CENTER, "Maximized  \u{b7}  press ` to restore", theme::body(11.0), theme::TEXT_FAINT);
}

/// A tab menu pick, applied by [`apply`] once the dock is drawn. Panels are named by their
/// tab key, which is unique within a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DockCmd {
    Close(String),
    CloseOthers(String),
    /// Float one panel in its own window.
    Float(String),
    /// Float a panel and every tab grouped with it.
    FloatGroup(String),
    /// Put a floating panel back into the main dock.
    Dock(String),
    Maximize(String),
    Restore,
    ResetLayout,
    /// Move a panel to the second window (opening it).
    ToSecond(String),
    /// Move a panel from the second window back to the main one.
    ToMain(String),
}

/// Size a panel floats at when it's floated from the menu.
const FLOAT_SIZE: egui::Vec2 = egui::vec2(520.0, 340.0);

/// Where a floated panel opens: offset from its leaf's top left, or the middle of the window.
fn float_rect(dock: &DockState<String>, path: NodePath, screen: egui::Rect) -> egui::Rect {
    let size = FLOAT_SIZE;
    let min = dock[path].rect().map_or(screen.center() - size * 0.5, |r| r.min + egui::vec2(24.0, 24.0));
    // `detach_tab` shrinks main surface windows to 80%.
    egui::Rect::from_min_size(min, size / 0.8)
}

/// Apply one menu pick to a page's dock. Maximize, Restore and Reset are the app's to handle
/// (returns them back).
pub fn apply(dock: &mut DockState<String>, cmd: DockCmd, screen: egui::Rect) -> Option<DockCmd> {
    let find = |dock: &DockState<String>, name: &str| dock.find_tab(&name.to_string());
    match cmd {
        DockCmd::Close(name) => {
            if let Some(p) = find(dock, &name) {
                dock.remove_tab(p);
            }
        }
        DockCmd::CloseOthers(name) => {
            let Some(p) = find(dock, &name) else { return None };
            let others: Vec<String> = dock[p.node_path()].iter_tabs().filter(|t| **t != name).cloned().collect();
            for o in others {
                if let Some(q) = find(dock, &o) {
                    dock.remove_tab(q);
                }
            }
        }
        DockCmd::Float(name) => {
            if let Some(p) = find(dock, &name) {
                let r = float_rect(dock, p.node_path(), screen);
                dock.detach_tab(p, r);
            }
        }
        DockCmd::FloatGroup(name) => {
            let Some(p) = find(dock, &name) else { return None };
            let group: Vec<String> = dock[p.node_path()].iter_tabs().filter(|t| **t != name).cloned().collect();
            let r = float_rect(dock, p.node_path(), screen);
            let win = dock.detach_tab(p, r);
            for g in group {
                if let Some(q) = find(dock, &g) {
                    dock.move_tab(q, TabDestination::Node(NodePath { surface: win, node: NodeIndex::root() }, TabInsert::Append));
                }
            }
            if let Some(p) = find(dock, &name) {
                let _ = dock.set_active_tab(p);
            }
        }
        DockCmd::Dock(name) => {
            let Some(p) = find(dock, &name) else { return None };
            let main = SurfaceIndex::main();
            let dst = if dock.main_surface().is_empty() {
                TabDestination::EmptySurface(main)
            } else {
                let leaf = dock
                    .focused_leaf()
                    .filter(|f| f.surface.is_main())
                    .map(|f| f.node)
                    .or_else(|| largest_leaf(dock))
                    .unwrap_or(NodeIndex::root());
                TabDestination::Node(NodePath { surface: main, node: leaf }, TabInsert::Append)
            };
            dock.move_tab(p, dst);
            if let Some(p) = find(dock, &name) {
                let _ = dock.set_active_tab(p);
                dock.set_focused_node_and_surface(p.node_path());
            }
        }
        other => return Some(other),
    }
    None
}

/// The biggest leaf on the main surface (where a panel docked back from a window goes when no
/// main leaf has focus).
fn largest_leaf(dock: &DockState<String>) -> Option<NodeIndex> {
    let mut best: Option<(f32, NodeIndex)> = None;
    for (i, node) in dock.main_surface().iter().enumerate() {
        if let Node::Leaf(leaf) = node {
            let a = leaf.rect.area();
            if best.is_none_or(|(b, _)| a > b) {
                best = Some((a, NodeIndex(i)));
            }
        }
    }
    best.map(|(_, i)| i)
}

/// The panel to maximize: the active tab of the leaf under the pointer, else of the focused
/// leaf.
pub fn panel_to_maximize(dock: &DockState<String>, pointer: Option<egui::Pos2>) -> Option<String> {
    if let Some(p) = pointer {
        // Floating windows sit over the main dock, so look at them first.
        let nodes: Vec<_> = dock.iter_all_nodes().collect();
        for (_, node) in nodes.into_iter().rev() {
            if let Node::Leaf(leaf) = node
                && leaf.rect.contains(p)
            {
                return leaf.tabs.get(leaf.active.0).cloned();
            }
        }
    }
    // Else the focused panel, else the biggest one.
    let leaf = match dock.focused_leaf() {
        Some(f) => dock[f.surface][f.node].get_leaf(),
        None => largest_leaf(dock).and_then(|i| dock.main_surface()[i].get_leaf()),
    }?;
    leaf.tabs.get(leaf.active.0).cloned()
}

/// The split fraction a separator returns to on double-click: the page's default layout's, for
/// the same split, when the layout still has that shape there.
pub fn default_fraction(default: &DockState<String>, current: &DockState<String>, path: NodePath) -> Option<f32> {
    if !path.surface.is_main() {
        return None;
    }
    let d = default.main_surface();
    let c = current.main_surface();
    if path.node.0 >= d.len() || path.node.0 >= c.len() {
        return None;
    }
    match (&d[path.node], &c[path.node]) {
        (Node::Horizontal(a), Node::Horizontal(_)) | (Node::Vertical(a), Node::Vertical(_)) => Some(a.fraction),
        _ => None,
    }
}

pub fn placeholder(ui: &mut egui::Ui, key: &str) {
    let r = ui.available_rect_before_wrap();
    ui.allocate_rect(r, egui::Sense::hover());
    let p = ui.painter();
    p.text(r.center() - egui::vec2(0.0, 9.0), Align2::CENTER_CENTER, key, theme::semibold(13.0), theme::TEXT_FAINT);
    p.text(r.center() + egui::vec2(0.0, 10.0), Align2::CENTER_CENTER, "Not in this build yet", theme::body(11.0), theme::alpha(theme::TEXT_FAINT, 0.7));
}

#[cfg(test)]
mod tests {
    use super::*;

    struct P(&'static str);
    impl Panel for P {
        fn title(&self) -> &str {
            self.0
        }
        fn ui(&mut self, _: &mut egui::Ui, _: &mut AppCtx) {}
    }

    fn names(d: &DockState<String>) -> Vec<String> {
        d.iter_all_tabs().map(|(_, t)| t.clone()).collect()
    }

    #[test]
    fn menu_commands_edit_the_layout() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));
        let mut d = pages::default_layout(Page::Edit);
        let before = names(&d).len();

        // Close and Close Others.
        apply(&mut d, DockCmd::Close(MARKERS.into()), screen);
        assert!(!names(&d).contains(&MARKERS.to_string()));
        apply(&mut d, DockCmd::CloseOthers(SOURCE.into()), screen);
        let n = names(&d);
        assert!(n.contains(&SOURCE.to_string()) && !n.contains(&INSPECTOR.to_string()) && !n.contains(&EFFECTS.to_string()));
        assert_eq!(n.len(), before - 3);

        // Float one panel, then dock it back into the main surface.
        apply(&mut d, DockCmd::Float(ASK_AI.into()), screen);
        let p = d.find_tab(&ASK_AI.to_string()).unwrap();
        assert!(!p.surface.is_main());
        apply(&mut d, DockCmd::Dock(ASK_AI.into()), screen);
        let p = d.find_tab(&ASK_AI.to_string()).unwrap();
        assert!(p.surface.is_main());
        assert_eq!(d.iter_surfaces().filter(|s| !s.is_empty()).count(), 1, "the empty window is gone");

        // Undock a whole group: both tabs end up in one window.
        let mut d = pages::default_layout(Page::Edit);
        apply(&mut d, DockCmd::FloatGroup(SOURCE.into()), screen);
        let a = d.find_tab(&SOURCE.to_string()).unwrap();
        let b = d.find_tab(&INSPECTOR.to_string()).unwrap();
        assert!(!a.surface.is_main());
        assert_eq!(a.node_path(), b.node_path());
        assert_eq!(names(&d).len(), before);

        // The app handles these.
        assert_eq!(apply(&mut d, DockCmd::ResetLayout, screen), Some(DockCmd::ResetLayout));
    }

    #[test]
    fn separators_reset_to_the_page_default() {
        let def = pages::default_layout(Page::Edit);
        let mut cur = def.clone();
        let root = NodePath { surface: SurfaceIndex::main(), node: NodeIndex::root() };
        if let Node::Horizontal(s) | Node::Vertical(s) = &mut cur[root] {
            s.fraction = 0.3;
        }
        assert_eq!(default_fraction(&def, &cur, root), Some(0.8));
        // A different shape at that node: no default (the separator goes to the middle).
        let audio = pages::default_layout(Page::Audio);
        assert_eq!(default_fraction(&def, &audio, root), None);
    }

    #[test]
    fn layout_changes_are_noticed_and_maximize_toggles() {
        let mut ui = DockUi::default();
        let mut d = pages::default_layout(Page::Audio);
        assert!(!ui.layout_changed(Page::Audio, &d), "the first look only records");
        assert!(!ui.layout_changed(Page::Audio, &d));
        // Resizing (rects) isn't a change; moving a separator is.
        for (_, n) in d.iter_all_nodes_mut() {
            if let Node::Leaf(l) = n {
                l.rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(10.0, 10.0));
            }
        }
        assert!(!ui.layout_changed(Page::Audio, &d));
        if let Node::Vertical(s) | Node::Horizontal(s) = &mut d[NodePath { surface: SurfaceIndex::main(), node: NodeIndex::root() }] {
            s.fraction = 0.25;
        }
        assert!(ui.layout_changed(Page::Audio, &d));

        ui.toggle(Page::Audio, &d, None);
        assert!(ui.maximized(Page::Audio).is_some());
        assert!(ui.maximized(Page::Edit).is_none());
        ui.toggle(Page::Audio, &d, None);
        assert!(ui.maximized(Page::Audio).is_none());
    }

    #[test]
    fn slots_match_titles_and_aliases() {
        let panels: Vec<Box<dyn Panel>> = vec![Box::new(P("Effect Controls")), Box::new(P("Media Bin")), Box::new(P("Inspector")), Box::new(P("Ask AI"))];
        assert_eq!(find_panel(&panels, INSPECTOR), Some(2));
        assert_eq!(find_panel(&panels, MEDIA), Some(1));
        assert_eq!(find_panel(&panels, ASK_AI), Some(3));
        assert_eq!(find_panel(&panels, SCOPES), None);
        assert_eq!(find_panel(&panels, "effect controls"), Some(0));
    }
}
