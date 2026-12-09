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
}

impl egui_dock::TabViewer for DockViewer<'_> {
    type Tab = String;

    fn title(&mut self, tab: &mut String) -> WidgetText {
        let t = match tab.as_str() {
            PROGRAM => format!("Program: {}", self.cx.sequence().name),
            TIMELINE => self.cx.sequence().name.clone(),
            _ => tab.clone(),
        };
        WidgetText::from(egui::RichText::new(t).font(theme::medium(11.5)))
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
                let out = self.program.ui(ui, self.cx, self.engine.as_deref_mut());
                if out.focused {
                    *self.focus = Focus::Program;
                }
                self.monitor_actions.extend(out.actions.into_iter().map(|a| (MonitorKind::Program, a)));
            }
            SOURCE => {
                let out = self.source.ui(ui, self.cx, self.engine.as_deref_mut());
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
