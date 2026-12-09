//! Audio > Normalize...: set the clip gain of the selected audio clips so they hit a peak or a
//! loudness target (Premiere's Audio Gain > Normalize Max Peak / Normalize All Peaks, Resolve's
//! Normalize Audio Levels with Sample Peak or ITU-R BS.1770 loudness).
//!
//! Each clip is measured as recorded (its channel mapping, none of its gain, volume or effects):
//! a copy of the project where only that clip sounds goes through razor-core's audio graph and
//! razor-audio's offline loudness meter on razor-runtime's decoder, on a worker thread. The
//! result lands as clip gain (`Project::set_clip_gain`), one undo step, so the volume line and
//! its keyframes stay as they were.

use crate::app::RazorApp;
use crate::theme;
use eframe::egui::{self, RichText};
use razor_audio::LoudnessReport;
use razor_core::*;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Mode {
    /// Highest sample peak to this many dBFS.
    Peak,
    /// Integrated loudness to this many LUFS, held under the true peak ceiling.
    Loudness,
}

pub struct State {
    pub open: bool,
    pub mode: Mode,
    pub peak_db: f64,
    pub lufs: f64,
    pub ceiling_db: f64,
    /// Every clip gets the same gain (the loudest decides), so their balance stays.
    pub together: bool,
    pub running: Option<Receiver<Result<Vec<(ItemId, LoudnessReport)>, String>>>,
    pub last: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        State { open: false, mode: Mode::Peak, peak_db: -1.0, lufs: -16.0, ceiling_db: -1.0, together: false, running: None, last: None }
    }
}

pub fn open(app: &mut RazorApp) {
    app.items.normalize.open = true;
    app.items.normalize.last = None;
}

/// One clip as recorded, alone: every other item gone, its gain, volume and effects gone (the
/// channel mapping kept), tracks and master flat.
pub fn solo_clip(p: &Project, seq: SequenceId, item: ItemId) -> Option<(Project, TimeRange)> {
    let mut p = p.clone();
    let s = p.seq_mut(seq).ok()?;
    let range = s.item(item)?.range();
    for t in s.video_tracks.iter_mut() {
        t.items.clear();
        t.transitions.clear();
    }
    for t in s.audio_tracks.iter_mut() {
        t.items.retain(|i| i.id == item);
        t.transitions.clear();
        t.muted = false;
        t.solo = false;
        t.volume_db = 0.0;
        t.pan = 0.0;
        t.effects.clear();
        for i in t.items.iter_mut() {
            i.enabled = true;
            i.effects.retain(|e| e.kind == ops::CHANNELS_EFFECT);
        }
    }
    s.master_effects.clear();
    s.master_volume_db = 0.0;
    s.track_folders.clear();
    Some((p, range))
}

/// Measure each clip on its own. Blocks (decodes and mixes).
pub fn measure(p: &Project, seq: SequenceId, items: &[ItemId]) -> Result<Vec<(ItemId, LoudnessReport)>, String> {
    let provider = razor_runtime::MediaAudio::new();
    let mut out = Vec::new();
    for id in items {
        let (solo, range) = solo_clip(p, seq, *id).ok_or("the clip is gone")?;
        let solo = Arc::new(solo);
        provider.set_project(solo.clone());
        let Some(graph) = razor_core::resolve_audio(&solo, seq, range) else { continue };
        out.push((*id, razor_audio::loudness(&graph, range, provider.as_ref())));
    }
    Ok(out)
}

/// The gain each clip needs. Silent clips are left out.
pub fn gains(st: &State, reports: &[(ItemId, LoudnessReport)]) -> Vec<(ItemId, f64)> {
    let need = |r: &LoudnessReport| match st.mode {
        Mode::Peak => r.sample_peak_db.is_finite().then(|| st.peak_db - r.sample_peak_db),
        Mode::Loudness => r.integrated_lufs.is_finite().then(|| razor_audio::normalize_gain_db(r, st.lufs, st.ceiling_db)),
    };
    let each: Vec<(ItemId, f64)> = reports.iter().filter_map(|(id, r)| need(r).map(|g| (*id, g))).collect();
    if st.together {
        // The clip needing the least gain decides, so none goes over the target.
        let g = each.iter().map(|x| x.1).fold(f64::INFINITY, f64::min);
        each.iter().map(|(id, _)| (*id, g)).collect()
    } else {
        each
    }
}

pub fn start(app: &mut RazorApp, ctx: &egui::Context) {
    let items = super::channels::targets(&app.cx);
    if items.is_empty() {
        app.items.normalize.last = Some("Select an audio clip (or a clip with linked sound) first".into());
        return;
    }
    let (p, seq) = (app.cx.project.clone(), app.cx.seq);
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("razor-normalize".into())
        .spawn(move || {
            let _ = tx.send(measure(&p, seq, &items));
            ctx.request_repaint();
        })
        .expect("spawn normalize");
    app.items.normalize.running = Some(rx);
    app.items.normalize.last = Some("Measuring...".into());
}

/// Apply measured reports. Returns the status message.
pub fn finish(app: &mut RazorApp, reports: &[(ItemId, LoudnessReport)]) -> String {
    let g = gains(&app.items.normalize, reports);
    if g.is_empty() {
        return "The selected clips are silent; nothing to normalize".into();
    }
    let seq = app.cx.seq;
    let n = g.len();
    let what = match app.items.normalize.mode {
        Mode::Peak => format!("peak {:.1} dBFS", app.items.normalize.peak_db),
        Mode::Loudness => format!("{:.1} LUFS", app.items.normalize.lufs),
    };
    let first = g[0].1;
    match app.cx.edit("Normalize", |p| p.set_clip_gain(seq, &g)) {
        Some(_) if n == 1 => format!("Normalized to {what}: clip gain {first:+.1} dB (Ctrl+Z undoes it)"),
        Some(_) => format!("Normalized {n} clips to {what} (Ctrl+Z undoes it)"),
        None => "Normalize failed (see the status bar)".into(),
    }
}

pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    if let Some(rx) = &app.items.normalize.running {
        match rx.try_recv() {
            Ok(r) => {
                app.items.normalize.running = None;
                let msg = match r {
                    Ok(reports) => finish(app, &reports),
                    Err(e) => format!("Couldn't measure: {e}"),
                };
                app.status.set(msg.clone());
                app.items.normalize.last = Some(msg);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            Err(_) => app.items.normalize.running = None,
        }
    }
    if !app.items.normalize.open {
        return;
    }
    let n = super::channels::targets(&app.cx).len();
    let busy = app.items.normalize.running.is_some();
    let (mut keep, mut go) = (true, false);
    let st = &mut app.items.normalize;
    egui::Window::new("Normalize").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_min_width(380.0);
        ui.label(RichText::new(match n {
            0 => "No audio clip selected".to_string(),
            1 => "Sets the clip gain of 1 audio clip".to_string(),
            n => format!("Sets the clip gain of {n} audio clips"),
        }).color(theme::TEXT_DIM));
        ui.add_space(4.0);
        egui::Grid::new("normalize-grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.radio_value(&mut st.mode, Mode::Peak, "Peak");
            ui.add_enabled(st.mode == Mode::Peak, egui::DragValue::new(&mut st.peak_db).range(-30.0..=0.0).speed(0.1).suffix(" dBFS"));
            ui.end_row();
            ui.radio_value(&mut st.mode, Mode::Loudness, "Loudness");
            ui.add_enabled(st.mode == Mode::Loudness, egui::DragValue::new(&mut st.lufs).range(-40.0..=-5.0).speed(0.1).suffix(" LUFS"));
            ui.end_row();
            ui.label("True peak ceiling");
            ui.add_enabled(st.mode == Mode::Loudness, egui::DragValue::new(&mut st.ceiling_db).range(-9.0..=0.0).speed(0.1).suffix(" dBTP"));
            ui.end_row();
        });
        ui.checkbox(&mut st.together, "Normalize together (same gain, keeps their balance)");
        if let Some(m) = &st.last {
            ui.label(RichText::new(m).color(theme::TEXT_DIM));
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(n > 0 && !busy, egui::Button::new(if busy { "Measuring..." } else { "Normalize" })).clicked() {
                go = true;
            }
            if ui.button("Close").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep = false;
            }
        });
    });
    app.items.normalize.open = keep;
    if go {
        start(app, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rep(peak: f64, lufs: f64) -> LoudnessReport {
        LoudnessReport { integrated_lufs: lufs, range_lu: 0.0, true_peak_db: peak, sample_peak_db: peak, max_momentary_lufs: lufs, max_short_term_lufs: lufs }
    }

    #[test]
    fn gains_for_peak_loudness_and_together() {
        let (a, b) = (ItemId(1), ItemId(2));
        let reports = [(a, rep(-6.0, -20.0)), (b, rep(-12.0, -30.0)), (ItemId(3), rep(f64::NEG_INFINITY, f64::NEG_INFINITY))];
        let mut st = State::default();
        assert_eq!(gains(&st, &reports), vec![(a, 5.0), (b, 11.0)], "peak -1 each, silence skipped");
        st.together = true;
        assert_eq!(gains(&st, &reports), vec![(a, 5.0), (b, 5.0)]);
        st.together = false;
        st.mode = Mode::Loudness;
        // -16 LUFS wants +4 and +14; the -1 dBTP ceiling holds the first at +5 (ok) and the
        // second at +11.
        assert_eq!(gains(&st, &reports), vec![(a, 4.0), (b, 11.0)]);
    }
}
