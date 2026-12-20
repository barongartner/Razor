//! The second window: a real window of its own, for a second monitor, with its own panels on
//! every page. A panel is in one window at a time. Its tab menu moves it across ("Move to
//! Second Window", "Move to Main Window"), and closing the second window puts its panels back
//! in the main one. F11 with the second window in front makes it full screen on its monitor.
//!
//! It's an immediate egui viewport: drawn inside the main window's frame, so its panels share
//! everything with the main window (the project, the engine, the GPU textures of the monitors).
//! Razor remembers which monitor it was on and whether it was maximized or full screen, not its
//! exact position: positions in a mix of display scalings (125% laptop, 100% external) don't
//! survive the trip through winit reliably, a monitor's middle always does.

use super::dock::{self, DockCmd, DockViewer};
use super::pages::{self, Page};
use crate::app::RazorApp;
use crate::monitors::{MonitorAction, MonitorKind};
use crate::theme;
use eframe::egui::{self, Align2, Pos2, ViewportBuilder, ViewportClass, ViewportCommand, ViewportId};
use egui_dock::DockState;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// The window's title bar and taskbar name.
pub const TITLE: &str = "Razor - Second Window";

pub fn id() -> ViewportId {
    ViewportId::from_hash_of("razor-second-window")
}

/// Where the second window was, saved in Settings.json.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    /// It was open when Razor last closed.
    #[serde(default)]
    pub open: bool,
    /// The monitor it was on: its whole area in physical pixels (left, top, right, bottom).
    #[serde(default)]
    pub monitor: Option<[i32; 4]>,
    /// Inside size in points, from the last time it wasn't maximized or full screen.
    #[serde(default)]
    pub size: Option<[f32; 2]>,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub fullscreen: bool,
}

pub struct SecondWindow {
    pub open: bool,
    pub place: Place,
    /// Each page's panels in the second window.
    pub docks: HashMap<Page, DockState<String>>,
    /// Made when the window opens and passed unchanged every frame after (egui turns builder
    /// changes into window commands, which would undo the user's own moves).
    builder: Option<ViewportBuilder>,
    /// The outer rect last seen, so the monitor is only looked up when the window moved.
    last_outer: Option<egui::Rect>,
    /// Each page's layout as last saved, serialized, to notice changes.
    seen: HashMap<Page, String>,
    /// Bring the window to the front on the next frame (Window menu picked one of its panels).
    pub focus_next: bool,
}

/// The panel the second window starts with when it opens empty on a page.
pub fn default_panel(page: Page) -> &'static str {
    match page {
        Page::Color => pages::SCOPES,
        Page::Audio => pages::MIXER,
        Page::Media => pages::SOURCE,
        Page::Cut | Page::Edit | Page::Export => pages::PROGRAM,
    }
}

fn tabs(d: &DockState<String>) -> Vec<String> {
    d.iter_all_tabs().map(|(_, t)| t.clone()).collect()
}

fn empty() -> DockState<String> {
    DockState::new(Vec::new())
}

impl SecondWindow {
    /// From the saved settings. Panels a crash left in a closed second window go back to the
    /// main one; with the window open, the main window gives up whatever the second one has.
    pub fn load(place: &Place, layouts: &BTreeMap<String, serde_json::Value>, main: &mut HashMap<Page, DockState<String>>) -> SecondWindow {
        let mut docks = HashMap::new();
        for p in Page::ALL {
            let d = layouts.get(p.key()).and_then(|v| serde_json::from_value::<DockState<String>>(v.clone()).ok()).unwrap_or_else(empty);
            docks.insert(p, d);
        }
        let mut w = SecondWindow { open: place.open, place: place.clone(), docks, builder: None, last_outer: None, seen: HashMap::new(), focus_next: false };
        if w.open {
            for p in Page::ALL {
                let m = main.entry(p).or_insert_with(|| pages::default_layout(p));
                for t in tabs(&w.docks[&p]) {
                    if let Some(path) = m.find_tab(&t) {
                        m.remove_tab(path);
                    }
                }
            }
        } else {
            w.return_all(main);
        }
        w
    }

    pub fn save(&self, layouts: &mut BTreeMap<String, serde_json::Value>) {
        layouts.clear();
        for (p, d) in &self.docks {
            if d.iter_all_tabs().next().is_some()
                && let Ok(v) = serde_json::to_value(d)
            {
                layouts.insert(p.key().into(), v);
            }
        }
    }

    /// True when `name` is in the second window on `page`.
    pub fn has(&self, page: Page, name: &str) -> bool {
        self.open && self.docks.get(&page).is_some_and(|d| d.find_tab(&name.to_string()).is_some())
    }

    /// Move a panel from the main window to this one, opening it if it's closed.
    pub fn take(&mut self, page: Page, main: &mut DockState<String>, name: &str) {
        if let Some(p) = main.find_tab(&name.to_string()) {
            main.remove_tab(p);
        }
        let d = self.docks.entry(page).or_insert_with(empty);
        if d.find_tab(&name.to_string()).is_none() {
            d.push_to_focused_leaf(name.to_string());
        }
        self.show();
    }

    /// Move a panel back to the main window.
    pub fn give_back(&mut self, page: Page, main: &mut DockState<String>, name: &str) {
        if let Some(d) = self.docks.get_mut(&page)
            && let Some(p) = d.find_tab(&name.to_string())
        {
            d.remove_tab(p);
        }
        if main.find_tab(&name.to_string()).is_none() {
            dock::add_tab(main, name.to_string());
        }
    }

    /// Open the window (it's made on the next frame).
    pub fn show(&mut self) {
        if !self.open {
            self.open = true;
            self.builder = None;
            self.last_outer = None;
        }
    }

    /// Close the window: every page's panels go back to the main window.
    pub fn close(&mut self, main: &mut HashMap<Page, DockState<String>>) {
        self.open = false;
        self.builder = None;
        self.return_all(main);
    }

    fn return_all(&mut self, main: &mut HashMap<Page, DockState<String>>) {
        for p in Page::ALL {
            let names = self.docks.get(&p).map(tabs).unwrap_or_default();
            let m = main.entry(p).or_insert_with(|| pages::default_layout(p));
            for n in names {
                if m.find_tab(&n).is_none() {
                    dock::add_tab(m, n);
                }
            }
            self.docks.insert(p, empty());
        }
    }

    /// A panel the main window has now (Reset Layout, a workspace, the Window menu) leaves
    /// this one, so nothing is drawn twice.
    fn dedupe(&mut self, page: Page, main: &DockState<String>) {
        let Some(d) = self.docks.get_mut(&page) else { return };
        for t in tabs(d) {
            if main.find_tab(&t).is_some()
                && let Some(p) = d.find_tab(&t)
            {
                d.remove_tab(p);
            }
        }
    }

    /// The window as it opens: on the monitor it was on last time, else on a monitor the main
    /// window isn't on, maximized there. With one monitor it opens smaller, in the middle.
    fn make_builder(&self, main_center: Option<Pos2>, scale: f32) -> ViewportBuilder {
        let mut b = ViewportBuilder::default().with_title(TITLE).with_min_inner_size([480.0, 320.0]).with_app_id("razor");
        if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../../../../assets/app/razor-256.png")) {
            b = b.with_icon(std::sync::Arc::new(icon));
        }
        let size = self.place.size.unwrap_or([1100.0, 700.0]);
        b = b.with_inner_size(size);
        let mons = monitors();
        let saved = self.place.monitor.and_then(|r| mons.iter().find(|m| m.rect == r).copied());
        let Some((target, alone)) = saved.map(|m| (m, false)).or_else(|| pick_monitor(&mons, main_center)) else { return b };
        let c = target.work_center();
        let scale = scale.max(0.1);
        b = b.with_position([c.x / scale - size[0] / 2.0, c.y / scale - size[1] / 2.0]);
        if self.place.maximized || (saved.is_none() && !alone) {
            b = b.with_maximized(true);
        }
        if self.place.fullscreen {
            b = b.with_fullscreen(true);
        }
        b
    }

    /// Record where the window is now. True when something worth saving changed.
    fn track(&mut self, outer: Option<egui::Rect>, inner: Option<egui::Rect>, ppp: f32, maximized: bool, fullscreen: bool, minimized: bool) -> bool {
        if minimized {
            return false;
        }
        let mut next = self.place.clone();
        next.open = true;
        next.maximized = maximized;
        next.fullscreen = fullscreen;
        if !maximized && !fullscreen
            && let Some(r) = inner
        {
            next.size = Some([r.width().round(), r.height().round()]);
        }
        if outer != self.last_outer {
            self.last_outer = outer;
            if let Some(r) = outer {
                let c = r.center();
                let at = egui::pos2(c.x * ppp, c.y * ppp);
                if let Some(m) = monitors().into_iter().find(|m| m.contains(at)) {
                    next.monitor = Some(m.rect);
                }
            }
        }
        let changed = next != self.place;
        self.place = next;
        changed
    }
}

/// Draw the second window, if it's open, and run what happened in it. `actions` collects the
/// monitors' button presses with the main window's.
pub fn frame(app: &mut RazorApp, ctx: &egui::Context, actions: &mut Vec<(MonitorKind, MonitorAction)>) {
    if !app.second.open {
        return;
    }
    let page = app.page;
    if let Some(m) = app.docks.get(&page) {
        app.second.dedupe(page, m);
    }
    if app.second.builder.is_none() {
        let (center, scale) = ctx.input(|i| (i.viewport().outer_rect.map(|r| r.center()), i.pixels_per_point));
        let center = center.map(|c| egui::pos2(c.x * scale, c.y * scale));
        app.second.builder = Some(app.second.make_builder(center, scale));
    }
    let builder = app.second.builder.clone().unwrap_or_default();
    if std::mem::take(&mut app.second.focus_next) {
        ctx.send_viewport_cmd_to(id(), ViewportCommand::Focus);
    }
    let mut cmds = Vec::new();
    let mut closed = false;
    let mut moved = false;
    let mut changed = false;
    ctx.show_viewport_immediate(id(), builder, |ui, class| {
        let ctx = ui.ctx().clone();
        if ui.input(|i| i.viewport().close_requested()) {
            closed = true;
        }
        if class != ViewportClass::EmbeddedWindow {
            // Keys pressed with this window in front come here, not to the main window.
            app.handle_shortcuts(&ctx);
            let (outer, inner, ppp, max, full, min) = ui.input(|i| {
                let v = i.viewport();
                (v.outer_rect, v.inner_rect, i.pixels_per_point, v.maximized.unwrap_or(false), v.fullscreen.unwrap_or(false), v.minimized.unwrap_or(false))
            });
            moved = app.second.track(outer, inner, ppp, max, full, min);
        }
        let style = theme::dock_style(&ctx.global_style());
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let dock = app.second.docks.entry(page).or_insert_with(empty);
            if dock.iter_all_tabs().next().is_none() {
                empty_hint(ui, page);
                return;
            }
            let mut viewer = DockViewer {
                cx: &mut app.cx,
                timeline: &mut app.timeline,
                program: &mut app.program,
                source: &mut app.source,
                panels: &mut app.panels,
                engine: app.engine.as_deref_mut(),
                visuals: app.visuals.as_mut(),
                keymap: &app.keymap,
                focus: &mut app.focus,
                monitor_actions: &mut *actions,
                cmds: Vec::new(),
                maximized: false,
                second: true,
            };
            cmds = dock::show_second(ui, page, dock, &mut viewer, style);
            if ui.input(|i| i.pointer.any_released())
                && let Ok(now) = serde_json::to_string(&*dock)
            {
                changed = app.second.seen.insert(page, now.clone()).is_some_and(|before| before != now);
            }
        });
    });
    let main = app.docks.entry(page).or_insert_with(|| pages::default_layout(page));
    for c in cmds {
        if let DockCmd::ToMain(name) = c {
            app.second.give_back(page, main, &name);
            changed = true;
        }
    }
    if closed {
        app.second.close(&mut app.docks);
        app.status.set("Second window closed. Its panels are back in the main window.".into());
        changed = true;
    }
    if moved || changed {
        app.mark_settings_dirty();
    }
}

/// Toggle full screen on the second window (F11 with it in front).
pub fn toggle_fullscreen(app: &mut RazorApp, ctx: &egui::Context) {
    let full = !app.second.place.fullscreen;
    ctx.send_viewport_cmd_to(id(), ViewportCommand::Fullscreen(full));
}

fn empty_hint(ui: &mut egui::Ui, page: Page) {
    let r = ui.available_rect_before_wrap();
    ui.allocate_rect(r, egui::Sense::hover());
    let p = ui.painter();
    p.text(r.center() - egui::vec2(0.0, 10.0), Align2::CENTER_CENTER, format!("No panels here on the {} page", page.label()), theme::semibold(13.0), theme::TEXT_FAINT);
    p.text(r.center() + egui::vec2(0.0, 10.0), Align2::CENTER_CENTER, "Right-click a panel's tab in the main window and pick Move to Second Window", theme::body(11.0), theme::alpha(theme::TEXT_FAINT, 0.8));
}

// ---- monitors ------------------------------------------------------------------------------

/// One display, in physical pixels: its whole area and the part not under the taskbar.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub rect: [i32; 4],
    pub work: [i32; 4],
    pub primary: bool,
}

impl Monitor {
    fn contains(&self, p: Pos2) -> bool {
        let [l, t, r, b] = self.rect;
        p.x >= l as f32 && p.x < r as f32 && p.y >= t as f32 && p.y < b as f32
    }

    fn work_center(&self) -> Pos2 {
        let [l, t, r, b] = self.work;
        egui::pos2((l + r) as f32 / 2.0, (t + b) as f32 / 2.0)
    }
}

/// Where the second window goes when it has no saved monitor: a monitor the main window isn't
/// on (the first non-primary one when there are several), else the main window's own, which
/// is `alone: true`.
pub fn pick_monitor(mons: &[Monitor], main_center: Option<Pos2>) -> Option<(Monitor, bool)> {
    let main = main_center.and_then(|c| mons.iter().position(|m| m.contains(c)));
    let others: Vec<&Monitor> = mons.iter().enumerate().filter(|(i, _)| Some(*i) != main).map(|(_, m)| m).collect();
    if let Some(m) = others.iter().find(|m| !m.primary).or(others.first()) {
        return Some((**m, false));
    }
    main.map(|i| (mons[i], true))
}

#[cfg(windows)]
pub fn monitors() -> Vec<Monitor> {
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
    use windows::core::BOOL;
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the Vec passed below, alive for the whole EnumDisplayMonitors call.
        let out = unsafe { &mut *(lp.0 as *mut Vec<Monitor>) };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool() {
            let r = |r: RECT| [r.left, r.top, r.right, r.bottom];
            out.push(Monitor { rect: r(mi.rcMonitor), work: r(mi.rcWork), primary: mi.dwFlags & 1 != 0 });
        }
        BOOL(1)
    }
    let mut out: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut Vec<Monitor> as isize));
    }
    out
}

#[cfg(not(windows))]
pub fn monitors() -> Vec<Monitor> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The laptop this was built on: a 1920x1200 screen, and a 1920x1200 monitor above it.
    const LAPTOP: Monitor = Monitor { rect: [0, 0, 1920, 1200], work: [0, 0, 1920, 1152], primary: true };
    const ABOVE: Monitor = Monitor { rect: [0, -1200, 1920, 0], work: [0, -1200, 1920, -48], primary: false };

    #[test]
    fn it_opens_on_the_monitor_the_main_window_isnt_on() {
        let mons = [LAPTOP, ABOVE];
        assert_eq!(pick_monitor(&mons, Some(egui::pos2(960.0, 600.0))), Some((ABOVE, false)));
        // Main window on the external monitor: the second one goes to the laptop.
        assert_eq!(pick_monitor(&mons, Some(egui::pos2(960.0, -600.0))), Some((LAPTOP, false)));
        // Main window position unknown: the non-primary monitor.
        assert_eq!(pick_monitor(&mons, None), Some((ABOVE, false)));
        // One monitor: share it.
        assert_eq!(pick_monitor(&[LAPTOP], Some(egui::pos2(10.0, 10.0))), Some((LAPTOP, true)));
        assert_eq!(pick_monitor(&[], None), None);
    }

    fn page_with(names: &[&str]) -> DockState<String> {
        DockState::new(names.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn panels_move_across_and_come_back_on_close() {
        let mut main: HashMap<Page, DockState<String>> = Page::ALL.iter().map(|p| (*p, pages::default_layout(*p))).collect();
        let mut w = SecondWindow::load(&Place::default(), &BTreeMap::new(), &mut main);
        assert!(!w.open);

        w.take(Page::Edit, main.get_mut(&Page::Edit).unwrap(), pages::PROGRAM);
        assert!(w.open, "moving a panel there opens it");
        assert!(w.has(Page::Edit, pages::PROGRAM));
        assert!(main[&Page::Edit].find_tab(&pages::PROGRAM.to_string()).is_none(), "a panel is in one window at a time");

        w.give_back(Page::Edit, main.get_mut(&Page::Edit).unwrap(), pages::PROGRAM);
        assert!(!w.has(Page::Edit, pages::PROGRAM));
        assert!(main[&Page::Edit].find_tab(&pages::PROGRAM.to_string()).is_some());

        w.take(Page::Color, main.get_mut(&Page::Color).unwrap(), pages::SCOPES);
        w.take(Page::Edit, main.get_mut(&Page::Edit).unwrap(), pages::TIMELINE);
        w.close(&mut main);
        assert!(!w.open);
        assert!(main[&Page::Color].find_tab(&pages::SCOPES.to_string()).is_some());
        assert!(main[&Page::Edit].find_tab(&pages::TIMELINE.to_string()).is_some());
        assert!(w.docks.values().all(|d| d.iter_all_tabs().next().is_none()));
    }

    #[test]
    fn saved_layouts_come_back_without_doubles() {
        let mut main: HashMap<Page, DockState<String>> = Page::ALL.iter().map(|p| (*p, pages::default_layout(*p))).collect();
        let mut layouts = BTreeMap::new();
        layouts.insert(Page::Edit.key().to_string(), serde_json::to_value(page_with(&[pages::PROGRAM])).unwrap());

        // Open last time: the main window gives the Program up.
        let open = Place { open: true, ..Default::default() };
        let w = SecondWindow::load(&open, &layouts, &mut main);
        assert!(w.has(Page::Edit, pages::PROGRAM));
        assert!(main[&Page::Edit].find_tab(&pages::PROGRAM.to_string()).is_none());
        let mut saved = BTreeMap::new();
        w.save(&mut saved);
        assert_eq!(saved.keys().collect::<Vec<_>>(), vec![Page::Edit.key()], "empty pages aren't saved");

        // Closed last time (Razor crashed with panels in it): they're back in the main window.
        let mut main: HashMap<Page, DockState<String>> = HashMap::new();
        main.insert(Page::Edit, page_with(&[pages::TIMELINE]));
        let w = SecondWindow::load(&Place::default(), &layouts, &mut main);
        assert!(!w.has(Page::Edit, pages::PROGRAM));
        assert!(main[&Page::Edit].find_tab(&pages::PROGRAM.to_string()).is_some());
    }

    #[test]
    fn the_main_window_wins_a_panel_both_have() {
        let mut main = page_with(&[pages::TIMELINE, pages::PROGRAM]);
        let mut empty_main: HashMap<Page, DockState<String>> = HashMap::new();
        let mut w = SecondWindow::load(&Place::default(), &BTreeMap::new(), &mut empty_main);
        w.take(Page::Edit, &mut main, pages::PROGRAM);
        // Reset Layout put it back in the main window.
        main.push_to_first_leaf(pages::PROGRAM.to_string());
        w.dedupe(Page::Edit, &main);
        assert!(!w.has(Page::Edit, pages::PROGRAM));
    }

    #[test]
    fn it_remembers_the_size_only_when_not_maximized() {
        let mut empty_main: HashMap<Page, DockState<String>> = HashMap::new();
        let mut w = SecondWindow::load(&Place::default(), &BTreeMap::new(), &mut empty_main);
        let r = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(800.0, 500.0));
        assert!(w.track(None, Some(r), 1.0, false, false, false));
        assert_eq!(w.place.size, Some([800.0, 500.0]));
        let big = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1150.0));
        assert!(w.track(None, Some(big), 1.0, true, false, false));
        assert_eq!(w.place.size, Some([800.0, 500.0]), "the maximized size isn't the one to come back to");
        assert!(w.place.maximized);
        assert!(!w.track(None, Some(big), 1.0, true, false, true), "minimized changes nothing");
    }
}
