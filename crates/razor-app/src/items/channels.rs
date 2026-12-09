//! Clip > Audio Channels...: pick how the selected audio clips play their source channels
//! (Premiere's Modify > Audio Channels, Resolve's Clip Attributes > Audio). Stereo, Left or
//! Right on both sides, Mono (summed) and Swap set `razor.audio.channels` on each clip; Dual
//! Mono splits each into a left clip and a linked right copy on the track below. One undo step.
//! Picking a video clip works on its linked sound.

use crate::app::RazorApp;
use crate::theme;
use eframe::egui::{self, RichText};
use razor_core::*;

pub const CHOICES: &[(&str, &str, &str)] = &[
    ("stereo", "Stereo", "Both channels as recorded"),
    ("left", "Left Channel", "The left channel on both sides (mono from left)"),
    ("right", "Right Channel", "The right channel on both sides (mono from right)"),
    ("mono", "Mono", "Both channels summed to the middle"),
    ("swap", "Swap", "Left and right swapped"),
    ("dual", "Dual Mono", "Split into a left clip and a linked right clip on the track below"),
];

#[derive(Default)]
pub struct State {
    /// Open while Some: the mode picked.
    pub open: Option<&'static str>,
}

/// Audio clips the dialog works on: selected audio clips, plus the sound linked to selected
/// video clips.
pub fn targets(cx: &crate::ctx::AppCtx) -> Vec<ItemId> {
    let s = cx.sequence();
    let audio = |id: &ItemId| s.track_of(*id).map(|t| t.kind == TrackKind::Audio).unwrap_or(false);
    let mut v: Vec<ItemId> = cx.selection.items.iter().copied().filter(audio).collect();
    for id in &cx.selection.items {
        if let Some(l) = s.item(*id).and_then(|i| i.link) {
            for t in &s.audio_tracks {
                for i in t.items.iter().filter(|i| i.link == Some(l)) {
                    if !v.contains(&i.id) {
                        v.push(i.id);
                    }
                }
            }
        }
    }
    v
}

pub fn open(app: &mut RazorApp) {
    let t = targets(&app.cx);
    let cur = t.first().and_then(|i| app.cx.project.audio_channels(app.cx.seq, *i)).unwrap_or_else(|| "stereo".into());
    app.items.channels.open = Some(CHOICES.iter().find(|c| c.0 == cur).map(|c| c.0).unwrap_or("stereo"));
}

/// Apply `mode` to the dialog's targets as one undo step.
pub fn apply(app: &mut RazorApp, mode: &str) -> bool {
    let items = targets(&app.cx);
    if items.is_empty() {
        app.status.set("Select an audio clip (or a clip with linked sound) first".into());
        return false;
    }
    let seq = app.cx.seq;
    let n = items.len();
    let done = if mode == "dual" {
        app.cx.edit("Dual Mono", |p| items.iter().try_for_each(|i| p.split_dual_mono(seq, *i).map(|_| ()))).is_some()
    } else {
        app.cx.edit("Audio Channels", |p| p.set_audio_channels(seq, &items, mode)).is_some()
    };
    if done {
        let name = CHOICES.iter().find(|c| c.0 == mode).map(|c| c.1).unwrap_or(mode);
        app.status.set(format!("{name} on {n} audio clip{}", if n == 1 { "" } else { "s" }));
    }
    done
}

pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    let Some(mut mode) = app.items.channels.open else { return };
    let n = targets(&app.cx).len();
    let (mut keep, mut go) = (true, false);
    egui::Window::new("Audio Channels").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_min_width(360.0);
        ui.label(RichText::new(match n {
            0 => "No audio clip selected".to_string(),
            1 => "1 audio clip".to_string(),
            n => format!("{n} audio clips"),
        }).color(theme::TEXT_DIM));
        ui.add_space(4.0);
        for (id, label, help) in CHOICES {
            ui.radio_value(&mut mode, *id, *label).on_hover_text(*help);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(n > 0, egui::Button::new("OK")).clicked() {
                go = true;
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep = false;
            }
        });
    });
    if go && apply(app, mode) {
        keep = false;
    }
    app.items.channels.open = keep.then_some(mode);
}
