//! Clip > Rename...: one dialog renames whatever is picked, like Premiere's Rename on a clip or
//! a bin item. It starts on the most specific thing selected (a timeline clip, then a marker,
//! then a bin item, then the sequence) and its target list also offers the sequence's tracks,
//! so clips, bin media, sequences, tracks and markers all rename from here. One undo step.

use crate::app::RazorApp;
use crate::theme;
use eframe::egui::{self, RichText};
use razor_core::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Clip(ItemId),
    Marker(MarkerId),
    Media(MediaId),
    Sequence(SequenceId),
    Track(TrackId),
}

#[derive(Default)]
pub struct State {
    /// Open while Some: the target and the name being typed.
    pub open: Option<(Target, String)>,
    focus: bool,
}

/// The current name of `t`, or None when it no longer exists.
pub fn name_of(p: &Project, seq: SequenceId, t: Target) -> Option<String> {
    let s = p.sequence(seq)?;
    match t {
        Target::Clip(i) => s.item(i).map(|i| i.name.clone()),
        Target::Marker(m) => s.markers.iter().find(|x| x.id == m).map(|m| m.name.clone()),
        Target::Media(m) => p.media(m).map(|m| m.name.clone()),
        Target::Sequence(q) => p.sequence(q).map(|s| s.name.clone()),
        Target::Track(t) => s.track(t).map(|t| t.name.clone()),
    }
}

fn kind_label(t: Target) -> &'static str {
    match t {
        Target::Clip(_) => "Clip",
        Target::Marker(_) => "Marker",
        Target::Media(_) => "Bin item",
        Target::Sequence(_) => "Sequence",
        Target::Track(_) => "Track",
    }
}

/// What Rename starts on: the first selected clip, the selected marker, the first selected
/// bin item, else the active sequence.
pub fn default_target(app: &RazorApp) -> Target {
    let sel = &app.cx.selection;
    if let Some(i) = sel.items.first() {
        return Target::Clip(*i);
    }
    if let Some(m) = sel.marker {
        return Target::Marker(m);
    }
    if let Some(m) = sel.media.first() {
        return Target::Media(*m);
    }
    Target::Sequence(app.cx.seq)
}

/// Every target the dialog's list offers.
fn targets(app: &RazorApp, cur: Target) -> Vec<(Target, String)> {
    let p = &app.cx.project;
    let seq = app.cx.seq;
    let s = app.cx.sequence();
    let mut v = Vec::new();
    let mut add = |t: Target| {
        if let Some(n) = name_of(p, seq, t) {
            if !v.iter().any(|(x, _)| *x == t) {
                v.push((t, format!("{}: {}", kind_label(t), if n.is_empty() { "(unnamed)".into() } else { n })));
            }
        }
    };
    add(cur);
    for i in &app.cx.selection.items {
        add(Target::Clip(*i));
    }
    if let Some(m) = app.cx.selection.marker {
        add(Target::Marker(m));
    }
    for m in &app.cx.selection.media {
        add(Target::Media(*m));
    }
    add(Target::Sequence(seq));
    for t in s.tracks() {
        add(Target::Track(t.id));
    }
    v
}

pub fn open(app: &mut RazorApp) {
    let t = default_target(app);
    let n = name_of(&app.cx.project, app.cx.seq, t).unwrap_or_default();
    app.items.rename = State { open: Some((t, n)), focus: true };
}

/// Rename `t` to `name` as one undo step. Empty names are refused.
pub fn apply(app: &mut RazorApp, t: Target, name: &str) -> bool {
    let name = name.trim().to_string();
    if name.is_empty() {
        app.status.set("A name can't be empty".into());
        return false;
    }
    let seq = app.cx.seq;
    let label = format!("Rename {}", kind_label(t));
    let ok = app
        .cx
        .edit(&label, |p| match t {
            Target::Clip(i) => p.rename_item(seq, i, &name),
            Target::Marker(m) => p.update_marker(seq, m, |x| x.name = name.clone()),
            Target::Media(m) => p.rename_media(m, &name),
            Target::Sequence(q) => p.rename_sequence(q, &name),
            Target::Track(tr) => p.update_track(seq, tr, |x| x.name = name.clone()),
        })
        .is_some();
    if ok {
        app.status.set(format!("Renamed to \"{name}\""));
    }
    ok
}

pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    let Some((mut t, mut text)) = app.items.rename.open.clone() else { return };
    let list = targets(app, t);
    let mut keep = true;
    let mut go = false;
    let focus = std::mem::take(&mut app.items.rename.focus);
    egui::Window::new("Rename").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_min_width(340.0);
        let cur = list.iter().find(|(x, _)| *x == t).map(|x| x.1.clone()).unwrap_or_default();
        egui::ComboBox::from_id_salt("rename-target").width(320.0).selected_text(cur).show_ui(ui, |ui| {
            for (x, l) in &list {
                if ui.selectable_label(*x == t, l).clicked() && *x != t {
                    t = *x;
                    text = name_of(&app.cx.project, app.cx.seq, t).unwrap_or_default();
                }
            }
        });
        ui.add_space(6.0);
        ui.label(RichText::new("New name").color(theme::TEXT_DIM));
        let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(320.0));
        if focus {
            r.request_focus();
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            go = true;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Rename").clicked() {
                go = true;
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep = false;
            }
        });
    });
    if go && apply(app, t, &text) {
        keep = false;
    }
    app.items.rename.open = keep.then_some((t, text));
}
