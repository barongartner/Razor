//! One gesture, one undo step. A slider drag or a color-picker drag changes a value every frame;
//! the project shows each new value live (`Preview`, applied without touching History), and
//! when the gesture ends the panel puts the original back and applies the final value once
//! through `AppCtx::edit` (`Commit`). Typed values commit straight away.

use crate::ctx::AppCtx;
use eframe::egui;
use razor_core::{EditResult, Project};

#[derive(Clone, Debug, PartialEq)]
pub enum Change<V> {
    None,
    Preview(V),
    Commit { from: V, to: V },
}

impl<V> Change<V> {
    pub fn is_none(&self) -> bool {
        matches!(self, Change::None)
    }
}

/// Turn a widget's output into a `Change`. `current` is the value in the project now,
/// `new` is what the widget produced this frame (None when it didn't change), and `active`
/// says the gesture is still going (mouse held, or a text field still focused).
pub fn track_with<V>(ui: &egui::Ui, id: egui::Id, current: &V, new: Option<V>, active: bool) -> Change<V>
where
    V: Clone + PartialEq + Send + Sync + 'static,
{
    let key = id.with("razor.change");
    match new {
        Some(v) if active => {
            if ui.data(|d| d.get_temp::<V>(key)).is_none() {
                ui.data_mut(|d| d.insert_temp(key, current.clone()));
            }
            Change::Preview(v)
        }
        Some(v) => {
            let from = ui.data_mut(|d| {
                let o = d.get_temp::<V>(key);
                d.remove::<V>(key);
                o
            });
            let from = from.unwrap_or_else(|| current.clone());
            if from == v { Change::None } else { Change::Commit { from, to: v } }
        }
        None if !active => match ui.data(|d| d.get_temp::<V>(key)) {
            Some(from) => {
                ui.data_mut(|d| d.remove::<V>(key));
                if from == *current { Change::None } else { Change::Commit { from, to: current.clone() } }
            }
            None => Change::None,
        },
        None => Change::None,
    }
}

/// `track_with` for mouse gestures: active while any pointer button is held.
pub fn track<V>(ui: &egui::Ui, id: egui::Id, current: &V, new: Option<V>) -> Change<V>
where
    V: Clone + PartialEq + Send + Sync + 'static,
{
    let down = ui.input(|i| i.pointer.any_down());
    track_with(ui, id, current, new, down)
}

/// For edits that can't preview live (speed changes clip lengths): remember the latest value
/// while the mouse is held and hand it over once, when the gesture ends.
pub fn on_release<V: Clone + Send + Sync + 'static>(ui: &egui::Ui, id: egui::Id, new: Option<V>) -> Option<V> {
    let key = id.with("razor.release");
    let down = ui.input(|i| i.pointer.any_down());
    match new {
        Some(v) if down => {
            ui.data_mut(|d| d.insert_temp(key, v));
            None
        }
        Some(v) => {
            ui.data_mut(|d| d.remove::<V>(key));
            Some(v)
        }
        None if !down => {
            let v = ui.data(|d| d.get_temp::<V>(key));
            if v.is_some() {
                ui.data_mut(|d| d.remove::<V>(key));
            }
            v
        }
        None => None,
    }
}

/// Apply a change: previews go straight into the project (and bump the revision so the
/// monitors redraw); commits restore the original and redo the final value as one undo step.
pub fn apply<V>(cx: &mut AppCtx, label: &str, change: Change<V>, f: impl Fn(&mut Project, V) -> EditResult<()>) {
    match change {
        Change::None => {}
        Change::Preview(v) => {
            if f(&mut cx.project, v).is_ok() {
                cx.project.revision += 1;
            }
        }
        Change::Commit { from, to } => {
            let _ = f(&mut cx.project, from);
            cx.edit(label, |p| f(p, to));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_then_commit_is_one_undo_step() {
        let ctx = egui::Context::default();
        let mut cx = AppCtx::new(Project::new("t"));
        let seq = cx.seq;
        let set = |p: &mut Project, db: f32| p.set_master_volume(seq, db);
        let id = egui::Id::unique("fader");
        let mut changes = Vec::new();
        ctx.run_ui(Default::default(), |ui| {
            let cur = cx.sequence().master_volume_db;
            changes.push(track_with(ui, id, &cur, Some(-3.0f32), true));
        })
        .textures_delta
        .clear();
        for c in changes.drain(..) {
            apply(&mut cx, "Master", c, set);
        }
        assert_eq!(cx.sequence().master_volume_db, -3.0);
        assert!(!cx.history.can_undo(), "previews don't make undo steps");
        ctx.run_ui(Default::default(), |ui| {
            let cur = cx.sequence().master_volume_db;
            changes.push(track_with(ui, id, &cur, Some(-6.0f32), true));
        })
        .textures_delta
        .clear();
        for c in changes.drain(..) {
            apply(&mut cx, "Master", c, set);
        }
        // Gesture ends with no new value: commit from the original 0 dB to the shown -6 dB.
        ctx.run_ui(Default::default(), |ui| {
            let cur = cx.sequence().master_volume_db;
            changes.push(track_with(ui, id, &cur, None::<f32>, false));
        })
        .textures_delta
        .clear();
        assert_eq!(changes[0], Change::Commit { from: 0.0, to: -6.0 });
        for c in changes.drain(..) {
            apply(&mut cx, "Master", c, set);
        }
        assert_eq!(cx.sequence().master_volume_db, -6.0);
        assert_eq!(cx.history.undo_labels().count(), 1);
        cx.history.undo(&mut cx.project);
        assert_eq!(cx.sequence().master_volume_db, 0.0);
    }

    #[test]
    fn typed_value_commits_at_once() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("x");
        let mut out = Change::None;
        ctx.run_ui(Default::default(), |ui| {
            out = track_with(ui, id, &1.0f64, Some(2.0), false);
        })
        .textures_delta
        .clear();
        assert_eq!(out, Change::Commit { from: 1.0, to: 2.0 });
        ctx.run_ui(Default::default(), |ui| {
            out = track_with(ui, id, &1.0f64, Some(1.0), false);
        })
        .textures_delta
        .clear();
        assert_eq!(out, Change::None, "same value is no edit");
    }
}
