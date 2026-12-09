//! Audio > Record Voiceover...: arm an audio track, pick an input, press Record. Playback
//! rolls from three seconds before the playhead while the window counts 3, 2, 1 (it starts
//! once the input delivers sound, so a slow device doesn't stretch the count-in); recording
//! starts as the count-in ends, so the take lines up with the playhead. Stop (or Space, or
//! Escape to throw the take away) ends it, and the take lands on the armed track at the
//! moment recording began, in one undo step (razor-core's `add_voiceover`: imported into the
//! bin and placed in overwrite mode).
//!
//! Capture is razor-audio's `Recorder` (a cpal input stream into a float WAV, metered in the
//! callback). Takes go in `<Razor root>/Voiceover` as "Voiceover 1.wav", "Voiceover 2.wav"...

use crate::app::RazorApp;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, RichText, Sense};
use razor_audio::{RecordOptions, RecordState, Recorder};
use razor_core::ops::VoiceoverOptions;
use razor_core::{MediaInfo, Time, TrackId};
use std::time::{Duration, Instant};

pub const COUNT_IN: Duration = Duration::from_secs(3);

pub struct Take {
    rec: Recorder,
    /// Playback started here, at this instant (maps the first sample to the timeline). Playback
    /// waits for the input's first samples, so the count-in over it is exactly three seconds.
    play_from: Time,
    pub play_at: Instant,
    rolling: bool,
    pressed: Instant,
    /// Where the playhead was when Record was pressed (the take's target).
    target: Time,
    track: TrackId,
}

#[derive(Default)]
pub struct State {
    pub open: bool,
    pub armed: Option<TrackId>,
    /// None is the system default input.
    pub device: Option<String>,
    pub devices: Vec<String>,
    pub take: Option<Take>,
    pub last: Option<String>,
}

pub fn open(app: &mut RazorApp) {
    let st = &mut app.gaps.record;
    st.open = true;
    st.devices = razor_audio::input_devices();
    let s = app.cx.sequence();
    if st.armed.and_then(|t| s.track(t)).is_none() {
        // Arm the first empty audio track at the playhead, else A1.
        let at = app.cx.playhead;
        st.armed = s.audio_tracks.iter().find(|t| !t.locked && t.item_at(at).is_none()).or(s.audio_tracks.first()).map(|t| t.id);
    }
}

pub fn folder() -> std::path::PathBuf {
    crate::shell::paths::root().join("Voiceover")
}

pub fn recording(app: &RazorApp) -> bool {
    app.gaps.record.take.is_some()
}

pub fn start(app: &mut RazorApp) {
    let Some(track) = app.gaps.record.armed else {
        app.gaps.record.last = Some("Arm an audio track first".into());
        return;
    };
    if app.cx.sequence().track(track).map(|t| t.locked).unwrap_or(true) {
        app.gaps.record.last = Some("The armed track is locked".into());
        return;
    }
    let opts = RecordOptions { folder: folder(), name: "Voiceover".into(), device: app.gaps.record.device.clone(), count_in: COUNT_IN };
    let rec = match Recorder::start(opts) {
        Ok(r) => r,
        Err(e) => {
            let m = format!("Couldn't start recording: {e:#}");
            app.status.set(m.clone());
            app.gaps.record.last = Some(m);
            return;
        }
    };
    let target = app.cx.playhead;
    app.pause();
    let now = Instant::now();
    app.gaps.record.take = Some(Take { rec, play_from: target, play_at: now, rolling: false, pressed: now, target, track });
    app.gaps.record.last = None;
}

/// Stop the take; `keep` places it, otherwise the file is deleted.
pub fn stop(app: &mut RazorApp, keep: bool) {
    let Some(take) = app.gaps.record.take.take() else { return };
    app.pause();
    if !keep {
        take.rec.cancel();
        app.gaps.record.last = Some("Take thrown away".into());
        app.seek(take.target);
        return;
    }
    let path = take.rec.path().to_path_buf();
    let r = match take.rec.stop() {
        Ok(r) => r,
        Err(e) => {
            app.gaps.record.last = Some(format!("Recording failed: {e:#}"));
            return;
        }
    };
    if r.duration <= Time::ZERO {
        let _ = std::fs::remove_file(&path);
        app.gaps.record.last = Some("Stopped during the count-in: nothing recorded".into());
        app.seek(take.target);
        return;
    }
    // The timeline time playing when the first sample came in.
    let since = r.started_at.saturating_duration_since(take.play_at);
    let at = (take.play_from + Time::from_secs(since.as_secs_f64())).round_frame(app.cx.rate()).max(Time::ZERO);
    let size = std::fs::metadata(&r.path).map(|m| m.len()).unwrap_or(0);
    let info = MediaInfo::audio_file(r.duration, r.sample_rate, r.channels, "pcm_f32le", "wav", size);
    let seq = app.cx.seq;
    let file = r.path.to_string_lossy().to_string();
    let name = r.path.file_stem().map(|s| s.to_string_lossy().to_string());
    let mut opts = VoiceoverOptions::at(at);
    opts.track = Some(take.track);
    opts.name = name.clone();
    let placed = app.cx.edit("Record Voiceover", |p| p.add_voiceover(seq, &file, info, &[], None, &opts));
    if let Some(pl) = placed {
        app.cx.selection.items = pl.items.clone();
        if let Some(w) = &app.wire {
            w.on_import(&app.cx.project, &[pl.media]);
        }
        let msg = format!("Recorded {} ({:.1} s){}", name.unwrap_or_default(), r.duration.secs(), if r.dropped_frames > 0 { format!(", {} frames dropped", r.dropped_frames) } else { String::new() });
        app.status.set(msg.clone());
        app.gaps.record.last = Some(msg);
    }
    app.seek(at + r.duration);
}

/// Before the shell's shortcuts: while recording, Space stops and keeps the take and Escape
/// throws it away.
pub fn keys(app: &mut RazorApp, ctx: &egui::Context) {
    if app.gaps.record.take.is_none() {
        return;
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        stop(app, false);
    } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space)) {
        stop(app, true);
    }
}

/// Start playback once the input delivers: from three seconds (less what's already counted)
/// before the target, so the playhead reaches it as recording begins. An input that never
/// starts doesn't hold playback up for more than a second.
fn roll(app: &mut RazorApp) {
    let Some(take) = &app.gaps.record.take else { return };
    if take.rolling {
        return;
    }
    let seen = take.rec.frames_seen();
    if seen == 0 && take.pressed.elapsed() < Duration::from_secs(1) {
        return;
    }
    let counted = if seen > 0 { seen as f64 / take.rec.sample_rate().max(1) as f64 } else { take.pressed.elapsed().as_secs_f64() - 1.0 };
    let left = (Time::from_secs(COUNT_IN.as_secs_f64()) - Time::from_secs(counted)).max(Time::ZERO);
    // Near the start of the sequence there's less than three seconds to play first: wait.
    if left > take.target {
        return;
    }
    let from = take.target - left;
    app.seek(from);
    app.play(1.0);
    if let Some(t) = &mut app.gaps.record.take {
        t.play_from = from;
        t.play_at = Instant::now();
        t.rolling = true;
    }
}

/// Once per frame: playback start, the dialog and the count-in overlay.
pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    roll(app);
    if let Some(take) = &app.gaps.record.take {
        ctx.request_repaint_after(Duration::from_millis(33));
        // Playback stopping on its own (end of the sequence) doesn't stop the take.
        if let RecordState::CountIn { remaining } = take.rec.state() {
            count_in_overlay(ctx, remaining);
        }
    }
    if !app.gaps.record.open {
        return;
    }
    let tracks: Vec<(TrackId, String, bool)> = app.cx.sequence().audio_tracks.iter().enumerate().map(|(i, t)| (t.id, if t.name.is_empty() || t.name == format!("A{}", i + 1) { format!("A{}", i + 1) } else { format!("A{} {}", i + 1, t.name) }, t.locked)).collect();
    let mut open = true;
    let mut act = 0;
    let rec_state = app.gaps.record.take.as_ref().map(|t| (t.rec.state(), t.rec.level()));
    let st = &mut app.gaps.record;
    egui::Window::new("Record Voiceover").id(egui::Id::unique("razor-record-vo")).open(&mut open).collapsible(false).resizable(false).default_width(340.0).show(ctx, |ui| {
        let busy = rec_state.is_some();
        egui::Grid::new("rec-grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Armed track");
            ui.add_enabled_ui(!busy, |ui| {
                let cur = tracks.iter().find(|t| Some(t.0) == st.armed).map(|t| t.1.clone()).unwrap_or_else(|| "None".into());
                egui::ComboBox::from_id_salt("rec-track").selected_text(RichText::new(cur).color(theme::DANGER)).show_ui(ui, |ui| {
                    for (id, name, locked) in &tracks {
                        ui.add_enabled_ui(!locked, |ui| ui.selectable_value(&mut st.armed, Some(*id), name.as_str()));
                    }
                });
            });
            ui.end_row();
            ui.label("Input");
            ui.add_enabled_ui(!busy, |ui| {
                egui::ComboBox::from_id_salt("rec-input").width(220.0).selected_text(st.device.clone().unwrap_or_else(|| "System default".into())).show_ui(ui, |ui| {
                    ui.selectable_value(&mut st.device, None, "System default");
                    for d in &st.devices {
                        ui.selectable_value(&mut st.device, Some(d.clone()), d.as_str());
                    }
                });
            });
            ui.end_row();
            ui.label("Level");
            let (peak, clipped) = rec_state.map(|s| (s.1.peak_db, s.1.clipped)).unwrap_or((-100.0, false));
            level_bar(ui, peak, clipped);
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| match rec_state {
            None => {
                if ui.add_enabled(st.armed.is_some(), egui::Button::new(RichText::new("\u{25CF} Record").color(theme::DANGER))).on_hover_text("Count in 3, 2, 1 over playback, then record").clicked() {
                    act = 1;
                }
                ui.label(RichText::new(format!("{} inputs", st.devices.len())).color(theme::TEXT_FAINT));
            }
            Some((s, _)) => {
                if ui.button("Stop (Space)").clicked() {
                    act = 2;
                }
                if ui.button("Discard (Esc)").clicked() {
                    act = 3;
                }
                match s {
                    RecordState::CountIn { remaining } => ui.label(RichText::new(format!("Count-in {}", remaining.as_secs_f64().ceil() as u32)).color(theme::ACCENT)),
                    RecordState::Recording { elapsed } => ui.label(RichText::new(format!("\u{25CF} REC {:.1} s", elapsed.as_secs_f64())).color(theme::DANGER)),
                };
            }
        });
        if let Some(m) = &st.last {
            ui.label(RichText::new(m).color(theme::TEXT_DIM));
        }
    });
    if !open && !recording(app) {
        app.gaps.record.open = false;
    }
    match act {
        1 => start(app),
        2 => stop(app, true),
        3 => stop(app, false),
        _ => {}
    }
}

fn level_bar(ui: &mut egui::Ui, peak_db: f32, clipped: bool) {
    let (r, _) = ui.allocate_exact_size(vec2(220.0, 10.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(2), theme::BG0);
    let k = ((peak_db + 60.0) / 60.0).clamp(0.0, 1.0);
    let fill = egui::Rect::from_min_size(r.min, vec2(r.width() * k, r.height()));
    let col = if clipped || peak_db > -1.0 { theme::DANGER } else if peak_db > -12.0 { theme::ACCENT } else { theme::OK };
    p.rect_filled(fill, CornerRadius::same(2), col);
}

/// The big 3, 2, 1 over the middle of the window.
fn count_in_overlay(ctx: &egui::Context, remaining: Duration) {
    let n = remaining.as_secs_f64().ceil().max(1.0) as u32;
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("razor-count-in")));
    let c = screen.center();
    painter.circle_filled(c, 70.0, Color32::from_black_alpha(190));
    painter.circle_stroke(c, 70.0, egui::Stroke::new(3.0, theme::DANGER));
    painter.text(c, Align2::CENTER_CENTER, n.to_string(), theme::semibold(64.0), Color32::WHITE);
    painter.text(pos2(c.x, c.y + 95.0), Align2::CENTER_CENTER, "Recording starts...", theme::medium(14.0), Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_go_in_the_voiceover_folder() {
        assert!(folder().ends_with("Voiceover"));
    }
}
