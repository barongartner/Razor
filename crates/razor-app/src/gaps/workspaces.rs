//! Named workspaces (Window > Workspaces): a workspace is the dock layout of every page plus the
//! page that was showing, saved under a name in Settings.json. Save As keeps the current
//! layouts under a new name (or over an existing one), picking a name switches to it, Delete
//! drops one, and Reset Workspace puts the current workspace back as it was saved (the
//! built-in layouts for "Default"). The per-page layouts keep saving as they change, as before.

use crate::app::RazorApp;
use crate::shell::pages::{self, Page};
use crate::theme;
use eframe::egui::{self, RichText};
use egui_dock::DockState;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The name shown for the built-in layouts.
pub const DEFAULT: &str = "Default";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    /// Page key to egui_dock state, as `Settings::layouts`.
    #[serde(default)]
    pub layouts: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub page: String,
}

#[derive(Default)]
pub struct State {
    /// The Save As name prompt, when open.
    pub naming: Option<String>,
}

/// The current layouts as a workspace.
pub fn capture(app: &RazorApp) -> Workspace {
    let mut layouts = BTreeMap::new();
    for (p, d) in &app.docks {
        if let Ok(v) = serde_json::to_value(d) {
            layouts.insert(p.key().to_string(), v);
        }
    }
    Workspace { layouts, page: app.page.key().to_string() }
}

/// Put a workspace's layouts on every page (pages it lacks get the built-in layout).
pub fn apply(app: &mut RazorApp, w: &Workspace) {
    app.dock_ui.restore();
    for p in Page::ALL {
        let d = w.layouts.get(p.key()).and_then(|v| serde_json::from_value::<DockState<String>>(v.clone()).ok());
        app.docks.insert(p, d.unwrap_or_else(|| pages::default_layout(p)));
    }
    if let Some(p) = Page::from_key(&w.page) {
        app.set_page(p);
    }
    app.mark_settings_dirty();
}

fn clean(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(40).collect()
}

pub fn save_as(app: &mut RazorApp, name: &str) -> bool {
    let name = clean(name);
    if name.is_empty() || name == DEFAULT {
        app.status.set(format!("Pick a workspace name other than \"{DEFAULT}\""));
        return false;
    }
    let w = capture(app);
    let replaced = app.settings.workspaces.insert(name.clone(), w).is_some();
    app.settings.workspace = name.clone();
    app.mark_settings_dirty();
    app.status.set(format!("{} workspace \"{name}\"", if replaced { "Updated" } else { "Saved" }));
    true
}

pub fn switch(app: &mut RazorApp, name: &str) {
    if name == DEFAULT {
        let w = Workspace { layouts: BTreeMap::new(), page: app.page.key().to_string() };
        apply(app, &w);
        app.settings.workspace.clear();
    } else {
        let Some(w) = app.settings.workspaces.get(name).cloned() else { return };
        apply(app, &w);
        app.settings.workspace = name.to_string();
    }
    app.status.set(format!("Workspace: {name}"));
}

pub fn delete(app: &mut RazorApp, name: &str) {
    if app.settings.workspaces.remove(name).is_some() {
        if app.settings.workspace == name {
            app.settings.workspace.clear();
        }
        app.mark_settings_dirty();
        app.status.set(format!("Deleted workspace \"{name}\" (the layout on screen stays)"));
    }
}

/// Back to the current workspace as saved (the built-in layouts for Default).
pub fn reset(app: &mut RazorApp) {
    let cur = current(app);
    switch(app, &cur);
    app.status.set(format!("Reset workspace \"{cur}\""));
}

pub fn current(app: &RazorApp) -> String {
    if app.settings.workspace.is_empty() || !app.settings.workspaces.contains_key(&app.settings.workspace) { DEFAULT.into() } else { app.settings.workspace.clone() }
}

/// The Save As prompt.
pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    let Some(mut name) = app.gaps.workspaces.naming.take() else { return };
    let mut open = true;
    let mut done: Option<bool> = None;
    egui::Window::new("Save Workspace As").id(egui::Id::unique("razor-ws-save")).open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.label(RichText::new("Saves every page's panel layout under this name.").color(theme::TEXT_DIM));
        ui.add_space(4.0);
        let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text("Workspace name").desired_width(260.0));
        if !r.has_focus() && !r.lost_focus() {
            r.request_focus();
        }
        if app.settings.workspaces.contains_key(clean(&name).as_str()) {
            ui.label(RichText::new("A workspace with this name exists; saving replaces it.").color(theme::ACCENT));
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                done = Some(true);
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                done = Some(false);
            }
        });
    });
    match done {
        Some(true) => {
            if !save_as(app, &name) {
                app.gaps.workspaces.naming = Some(name);
            }
        }
        Some(false) => {}
        None if open => app.gaps.workspaces.naming = Some(name),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_round_trips_through_settings_json() {
        let mut s = crate::shell::project_io::Settings::default();
        let mut w = Workspace { page: "color".into(), ..Default::default() };
        w.layouts.insert("edit".into(), serde_json::to_value(pages::default_layout(Page::Edit)).unwrap());
        s.workspaces.insert("Grading".into(), w.clone());
        s.workspace = "Grading".into();
        let j = serde_json::to_string(&s).unwrap();
        let back: crate::shell::project_io::Settings = serde_json::from_str(&j).unwrap();
        assert_eq!(back.workspaces.get("Grading"), Some(&w));
        assert_eq!(back.workspace, "Grading");
        // Old settings files without workspaces still load.
        let old: crate::shell::project_io::Settings = serde_json::from_str("{\"page\":\"edit\"}").unwrap();
        assert!(old.workspaces.is_empty());
    }

    #[test]
    fn names_are_trimmed_and_capped() {
        assert_eq!(clean("  Grading \n"), "Grading");
        assert_eq!(clean(&"x".repeat(80)).len(), 40);
    }
}
