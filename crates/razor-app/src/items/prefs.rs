//! Edit > Preferences...: one dialog for the settings Razor already has, laid out like
//! Premiere's Preferences pages.
//!
//! - General: autosave interval and how many autosaves are kept, still image duration, and
//!   (Windows) whether .razorproj files open in Razor.
//! - Media: cache folder and proxy policy (this project).
//! - Render helper: on or off, and its address (empty uses `helper.conf`).
//! - New sequences: frame size, frame rate, sample rate and channels (this project).
//! - Playback: program monitor resolution while playing, sound output device.
//! - Keyboard: opens the shortcut editor.
//!
//! App settings land in Settings.json; the project's land in the project as one undo step
//! ("Preferences") through `Project::set_project_settings`.

use crate::app::RazorApp;
use crate::shell::project_io::{Settings, PLAYBACK_RESOLUTIONS};
use crate::theme;
use eframe::egui::{self, RichText};
use razor_core::*;

const RATES: &[(&str, Rate)] = &[
    ("23.976", Rate::FPS_23_976),
    ("24", Rate::FPS_24),
    ("25", Rate::FPS_25),
    ("29.97", Rate::FPS_29_97),
    ("30", Rate::FPS_30),
    ("50", Rate::FPS_50),
    ("59.94", Rate::FPS_59_94),
    ("60", Rate::FPS_60),
];

#[derive(Clone)]
pub struct Draft {
    pub app: Settings,
    pub project: ProjectSettings,
    pub still_secs: f64,
    devices: Vec<String>,
}

#[derive(Default)]
pub struct State {
    pub open: Option<Draft>,
    pick: Option<crate::panels::dialogs::Pending<Option<std::path::PathBuf>>>,
}

pub fn open(app: &mut RazorApp) {
    let mut devices = razor_audio::AudioOutput::devices();
    devices.sort();
    devices.dedup();
    let project = app.cx.project.settings.clone();
    let still_secs = app.cx.project.default_still_duration().secs();
    app.items.prefs.open = Some(Draft { app: app.settings.clone(), project, still_secs, devices });
}

/// Apply a draft: app settings now (and saved), project settings as one undo step when they
/// changed. Returns a status line.
pub fn apply(app: &mut RazorApp, d: Draft) -> String {
    let mut notes = Vec::new();
    let old = app.settings.clone();
    let s = &mut app.settings;
    s.autosave_minutes = d.app.autosave_minutes.clamp(0.0, 120.0);
    s.autosave_versions = d.app.autosave_versions.clamp(1, 200);
    s.helper_enabled = d.app.helper_enabled;
    s.helper_host = d.app.helper_host.trim().to_string();
    s.playback_resolution = d.app.playback_resolution.clone();
    s.audio_device = d.app.audio_device.trim().to_string();
    s.register_file_type = d.app.register_file_type;
    if old.register_file_type != s.register_file_type {
        crate::desktop::apply_file_type(s.register_file_type, false);
    }
    app.io.set_autosave(app.settings.autosave_minutes, app.settings.autosave_versions);
    razor_core::helper::set_helper_prefs(app.settings.helper_prefs());
    if old.helper_enabled != app.settings.helper_enabled || old.helper_host != app.settings.helper_host {
        app.cx.media.helper.check(None, true);
        crate::creative::helper::recheck();
    }
    if let Some(w) = &app.wire {
        w.rt.program().set_preview_scale(app.settings.playback_scale(), 1.0);
    }
    if old.audio_device != app.settings.audio_device {
        notes.push("the sound device changes the next time Razor starts");
    }
    app.settings_dirty = true;

    let mut p = d.project;
    p.still_duration = Time::from_secs(d.still_secs.clamp(0.04, 3600.0)).round_frame(p.default_sequence.rate);
    if p != app.cx.project.settings && app.cx.edit("Preferences", |pr| pr.set_project_settings(p)).is_none() {
        return "Preferences: the project settings weren't changed (see the status bar)".into();
    }
    if notes.is_empty() { "Preferences saved".into() } else { format!("Preferences saved; {}", notes.join(", ")) }
}

pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    if let Some(pk) = &app.items.prefs.pick {
        if let Some(r) = pk.poll() {
            app.items.prefs.pick = None;
            if let (Some(dir), Some(d)) = (r, app.items.prefs.open.as_mut()) {
                d.project.cache_dir = dir.display().to_string();
            }
        }
    }
    let Some(mut d) = app.items.prefs.open.take() else { return };
    let helper_line = match app.cx.media.helper.up() {
        _ if !razor_core::helper::helper_enabled() => "turned off".to_string(),
        Some(true) => format!("{} answers", app.cx.media.helper.current_host()),
        Some(false) => format!("{} isn't reachable", app.cx.media.helper.current_host()),
        None => "not checked yet".to_string(),
    };
    let (mut keep, mut ok, mut keys, mut browse) = (true, false, false, false);
    egui::Window::new("Preferences").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_min_width(520.0);
        let head = |ui: &mut egui::Ui, s: &str| {
            ui.add_space(6.0);
            ui.label(RichText::new(s).strong().color(theme::TEXT));
        };
        let grid = |ui: &mut egui::Ui, id: &str, f: &mut dyn FnMut(&mut egui::Ui)| {
            egui::Grid::new(id).num_columns(2).spacing([14.0, 6.0]).min_col_width(150.0).show(ui, |ui| f(ui));
        };
        head(ui, "General");
        grid(ui, "prefs-general", &mut |ui| {
            ui.label("Autosave every");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut d.app.autosave_minutes).range(0.0..=120.0).speed(0.25).suffix(" min"));
                ui.label(RichText::new("0 turns it off").color(theme::TEXT_DIM));
            });
            ui.end_row();
            ui.label("Autosaves kept");
            ui.add(egui::DragValue::new(&mut d.app.autosave_versions).range(1..=200));
            ui.end_row();
            ui.label("Still image duration");
            ui.add(egui::DragValue::new(&mut d.still_secs).range(0.04..=3600.0).speed(0.1).suffix(" s"));
            ui.end_row();
            if cfg!(windows) {
                ui.label("Project files");
                ui.checkbox(&mut d.app.register_file_type, format!("Open .{} files in Razor", razor_core::PROJECT_EXT))
                    .on_hover_text("Checked at every start, for your Windows account only. Turning it off removes the registration if it points at this Razor.");
                ui.end_row();
            }
        });
        head(ui, "Media (this project)");
        grid(ui, "prefs-media", &mut |ui| {
            ui.label("Cache folder");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut d.project.cache_dir).desired_width(260.0));
                if ui.button("Browse...").clicked() {
                    browse = true;
                }
            });
            ui.end_row();
            ui.label("Proxies");
            ui.horizontal(|ui| {
                ui.radio_value(&mut d.project.proxy_mode, ProxyMode::Auto, "Play proxies when made");
                ui.radio_value(&mut d.project.proxy_mode, ProxyMode::Off, "Always originals");
            });
            ui.end_row();
        });
        head(ui, "Render helper");
        grid(ui, "prefs-helper", &mut |ui| {
            ui.label("Use the render helper");
            ui.horizontal(|ui| {
                ui.checkbox(&mut d.app.helper_enabled, "");
                ui.label(RichText::new(&helper_line).color(theme::TEXT_DIM));
            });
            ui.end_row();
            ui.label("Address");
            ui.add_enabled(d.app.helper_enabled, egui::TextEdit::singleline(&mut d.app.helper_host).hint_text("from helper.conf").desired_width(260.0));
            ui.end_row();
        });
        head(ui, "New sequences (this project, File > New > Sequence)");
        grid(ui, "prefs-seq", &mut |ui| {
            let ds = &mut d.project.default_sequence;
            ui.label("Frame size");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut ds.width).range(16..=16384));
                ui.label("x");
                ui.add(egui::DragValue::new(&mut ds.height).range(16..=16384));
            });
            ui.end_row();
            ui.label("Frame rate");
            let cur = RATES.iter().find(|r| r.1 == ds.rate).map(|r| r.0.to_string()).unwrap_or_else(|| format!("{:.3}", ds.rate.fps()));
            egui::ComboBox::from_id_salt("prefs-rate").selected_text(format!("{cur} fps")).show_ui(ui, |ui| {
                for (n, r) in RATES {
                    ui.selectable_value(&mut ds.rate, *r, format!("{n} fps"));
                }
            });
            ui.end_row();
            ui.label("Audio");
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("prefs-sr").selected_text(format!("{} kHz", ds.sample_rate as f64 / 1000.0)).show_ui(ui, |ui| {
                    for r in [44100, 48000, 96000] {
                        ui.selectable_value(&mut ds.sample_rate, r, format!("{} kHz", r as f64 / 1000.0));
                    }
                });
                ui.radio_value(&mut ds.channels, 2, "Stereo");
                ui.radio_value(&mut ds.channels, 1, "Mono");
            });
            ui.end_row();
        });
        head(ui, "Playback");
        grid(ui, "prefs-play", &mut |ui| {
            ui.label("Resolution while playing");
            ui.horizontal(|ui| {
                for (id, label, _) in PLAYBACK_RESOLUTIONS {
                    ui.radio_value(&mut d.app.playback_resolution, id.to_string(), *label);
                }
            });
            ui.end_row();
            ui.label("Sound output");
            let cur = if d.app.audio_device.is_empty() { "System default".to_string() } else { d.app.audio_device.clone() };
            egui::ComboBox::from_id_salt("prefs-dev").width(260.0).selected_text(cur).show_ui(ui, |ui| {
                ui.selectable_value(&mut d.app.audio_device, String::new(), "System default");
                for n in &d.devices {
                    ui.selectable_value(&mut d.app.audio_device, n.clone(), n);
                }
            });
            ui.end_row();
        });
        head(ui, "Keyboard");
        if ui.button("Keyboard Shortcuts...").clicked() {
            keys = true;
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button("OK").clicked() {
                ok = true;
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep = false;
            }
        });
    });
    if browse {
        app.items.prefs.pick = Some(crate::panels::dialogs::pick_folder(ctx, "Cache folder"));
    }
    if keys {
        app.shortcut_editor.open = true;
    }
    if ok {
        let msg = apply(app, d);
        app.status.set(msg);
        return;
    }
    if keep {
        app.items.prefs.open = Some(d);
    }
}
