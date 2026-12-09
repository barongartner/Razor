//! Audio > Auto Duck...: pick the music track(s) and the dialogue track(s), set how far the
//! music drops and how fast it fades, and Duck writes volume keyframes on the music clips as
//! one undo step.
//!
//! Where the talking is comes from the dialogue tracks themselves: they're mixed on their own
//! (razor-core's audio graph with every other track muted, razor-audio's offline render on
//! razor-runtime's decoder, the same path normalize uses) on a worker thread, and
//! `razor_audio::duck::detect_activity` finds the loud stretches. `razor_audio::auto_duck`
//! turns those into keyframes; `Project::apply_volume_keys` writes them.

use crate::app::RazorApp;
use crate::theme;
use eframe::egui::{self, RichText};
use razor_audio::duck::{detect_activity, DuckParams, DuckTarget};
use razor_core::{ItemKind, Project, SequenceId, Stream, Time, TimeRange, TrackId};
use std::collections::BTreeSet;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

pub struct State {
    pub open: bool,
    pub music: BTreeSet<TrackId>,
    pub dialogue: BTreeSet<TrackId>,
    pub amount_db: f64,
    pub fade_down_ms: f64,
    pub fade_up_ms: f64,
    /// Speech louder than this counts as talking.
    pub threshold_db: f64,
    /// Pauses shorter than this stay ducked.
    pub min_gap_ms: f64,
    pub running: Option<Receiver<Result<Vec<TimeRange>, String>>>,
    pub last: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        let p = DuckParams::default();
        State {
            open: false,
            music: BTreeSet::new(),
            dialogue: BTreeSet::new(),
            amount_db: p.amount_db,
            fade_down_ms: p.fade_down.secs() * 1000.0,
            fade_up_ms: p.fade_up.secs() * 1000.0,
            threshold_db: -40.0,
            min_gap_ms: p.min_gap.secs() * 1000.0,
            running: None,
            last: None,
        }
    }
}

impl State {
    pub fn params(&self) -> DuckParams {
        DuckParams {
            amount_db: self.amount_db.clamp(-60.0, 0.0),
            fade_down: Time::from_secs(self.fade_down_ms.max(0.0) / 1000.0),
            fade_up: Time::from_secs(self.fade_up_ms.max(0.0) / 1000.0),
            min_gap: Time::from_secs(self.min_gap_ms.max(0.0) / 1000.0),
        }
    }
}

fn is_audio(kind: &ItemKind) -> bool {
    matches!(kind, ItemKind::Media { stream: Stream::Audio { .. }, .. } | ItemKind::Nested { .. } | ItemKind::Multicam { .. })
}

/// Open the dialog with a first guess: A1 is dialogue, the last other audio track with clips
/// is music.
pub fn open(app: &mut RazorApp) {
    let s = app.cx.sequence();
    let with_clips: Vec<TrackId> = s.audio_tracks.iter().filter(|t| t.items.iter().any(|i| is_audio(&i.kind))).map(|t| t.id).collect();
    let st = &mut app.gaps.duck;
    st.open = true;
    st.last = None;
    let valid: BTreeSet<TrackId> = s.audio_tracks.iter().map(|t| t.id).collect();
    st.music.retain(|t| valid.contains(t));
    st.dialogue.retain(|t| valid.contains(t));
    if st.music.is_empty() && st.dialogue.is_empty() {
        if let Some(d) = s.audio_tracks.first() {
            st.dialogue.insert(d.id);
        }
        if let Some(m) = with_clips.iter().rev().find(|t| !st.dialogue.contains(t)) {
            st.music.insert(*m);
        }
    }
}

/// The dialogue tracks mixed on their own.
pub fn dialogue_only(p: &Project, seq: SequenceId, dialogue: &BTreeSet<TrackId>) -> Project {
    let mut p = p.clone();
    if let Ok(s) = p.seq_mut(seq) {
        for t in s.audio_tracks.iter_mut() {
            t.muted = !dialogue.contains(&t.id);
            t.solo = false;
        }
        // Master effects and level don't change where the talking is; leave them out.
        s.master_effects.clear();
        s.master_volume_db = 0.0;
    }
    p
}

/// Where the dialogue tracks are talking, timeline time. Blocks (decodes and mixes).
pub fn find_speech(p: &Project, seq: SequenceId, dialogue: &BTreeSet<TrackId>, threshold_db: f64) -> Result<Vec<TimeRange>, String> {
    let only = Arc::new(dialogue_only(p, seq, dialogue));
    let s = only.sequence(seq).ok_or("no sequence")?;
    let end = s.audio_tracks.iter().filter(|t| dialogue.contains(&t.id)).flat_map(|t| t.items.last()).map(|i| i.end()).max().unwrap_or(Time::ZERO);
    if end <= Time::ZERO {
        return Err("the dialogue tracks are empty".into());
    }
    let range = TimeRange::new(Time::ZERO, end);
    let graph = razor_core::resolve_audio(&only, seq, range).ok_or("nothing on the dialogue tracks sounds")?;
    let provider = razor_runtime::MediaAudio::new();
    provider.set_project(only.clone());
    let samples = razor_audio::offline::render_offline(&graph, range, provider.as_ref());
    Ok(detect_activity(&samples, graph.sample_rate, graph.channels as usize, threshold_db, Time::from_millis(300), Time::from_millis(250)))
}

/// Write the keyframes for `speech` on the music tracks' clips, as one undo step. Returns how
/// many clips got keys.
pub fn apply(app: &mut RazorApp, speech: &[TimeRange]) -> Option<usize> {
    let st = &app.gaps.duck;
    let params = st.params();
    let seq = app.cx.seq;
    let s = app.cx.sequence();
    let targets: Vec<DuckTarget> = s
        .audio_tracks
        .iter()
        .filter(|t| st.music.contains(&t.id) && !t.locked)
        .flat_map(|t| t.items.iter())
        .filter(|i| is_audio(&i.kind) && i.enabled)
        .map(|i| {
            let base = i.effect("razor.volume").and_then(|e| e.param("level")).map(|p| if p.animated() { p.keys.iter().map(|k| k.v.f()).fold(f64::MIN, f64::max) } else { p.value.f() }).unwrap_or(0.0);
            DuckTarget { item: i.id, start: i.start, duration: i.duration, base_db: base }
        })
        .collect();
    let ducks = razor_audio::auto_duck(speech, &targets, &params);
    let n = ducks.len();
    let ok = app.cx.edit("Auto Duck", move |p| {
        for d in &ducks {
            p.apply_volume_keys(seq, d.item, &d.keys, Some(d.span))?;
        }
        Ok::<(), razor_core::EditError>(())
    });
    ok.map(|_| n)
}

pub fn start(app: &mut RazorApp, ctx: &egui::Context) {
    let st = &app.gaps.duck;
    if st.music.is_empty() || st.dialogue.is_empty() {
        app.gaps.duck.last = Some("Pick at least one music track and one dialogue track".into());
        return;
    }
    if st.music.iter().any(|m| st.dialogue.contains(m)) {
        app.gaps.duck.last = Some("A track can't be both music and dialogue".into());
        return;
    }
    let (p, seq, dialogue, thr) = (app.cx.project.clone(), app.cx.seq, st.dialogue.clone(), st.threshold_db);
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("razor-auto-duck".into())
        .spawn(move || {
            let _ = tx.send(find_speech(&p, seq, &dialogue, thr));
            ctx.request_repaint();
        })
        .expect("spawn auto duck");
    app.gaps.duck.running = Some(rx);
    app.gaps.duck.last = Some("Listening to the dialogue...".into());
}

pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    if let Some(rx) = &app.gaps.duck.running {
        match rx.try_recv() {
            Ok(Ok(speech)) => {
                app.gaps.duck.running = None;
                let msg = if speech.is_empty() {
                    "No talking found on the dialogue tracks (try a lower threshold)".to_string()
                } else {
                    match apply(app, &speech) {
                        Some(0) => format!("Found {} stretches of talking, but no music clip plays under them", speech.len()),
                        Some(n) => format!("Ducked {} under {} stretches of talking (Ctrl+Z undoes it)", if n == 1 { "1 music clip".to_string() } else { format!("{n} music clips") }, speech.len()),
                        None => "Auto Duck failed (see the status bar)".to_string(),
                    }
                };
                app.status.set(msg.clone());
                app.gaps.duck.last = Some(msg);
            }
            Ok(Err(e)) => {
                app.gaps.duck.running = None;
                app.gaps.duck.last = Some(format!("Couldn't read the dialogue: {e}"));
            }
            Err(_) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        }
    }
    if !app.gaps.duck.open {
        return;
    }
    let tracks: Vec<(TrackId, String, usize)> = app.cx.sequence().audio_tracks.iter().enumerate().map(|(i, t)| (t.id, if t.name.is_empty() || t.name == format!("A{}", i + 1) { format!("A{}", i + 1) } else { format!("A{} {}", i + 1, t.name) }, t.items.len())).collect();
    let mut open = true;
    let mut go = false;
    let busy = app.gaps.duck.running.is_some();
    let st = &mut app.gaps.duck;
    egui::Window::new("Auto Duck").id(egui::Id::unique("razor-auto-duck")).open(&mut open).collapsible(false).resizable(false).default_width(360.0).show(ctx, |ui| {
        ui.label(RichText::new("Music drops while someone talks, and comes back up in the pauses.").color(theme::TEXT_DIM));
        ui.add_space(6.0);
        egui::Grid::new("duck-tracks").num_columns(3).spacing([18.0, 4.0]).show(ui, |ui| {
            ui.label(RichText::new("Track").color(theme::TEXT_FAINT));
            ui.label(RichText::new("Music").color(theme::TEXT_FAINT));
            ui.label(RichText::new("Dialogue").color(theme::TEXT_FAINT));
            ui.end_row();
            for (id, name, n) in &tracks {
                ui.label(format!("{name}  ({})", crate::dialogs::phone::plural(*n, "clip")));
                let mut m = st.music.contains(id);
                if ui.checkbox(&mut m, "").changed() {
                    if m {
                        st.music.insert(*id);
                        st.dialogue.remove(id);
                    } else {
                        st.music.remove(id);
                    }
                }
                let mut d = st.dialogue.contains(id);
                if ui.checkbox(&mut d, "").changed() {
                    if d {
                        st.dialogue.insert(*id);
                        st.music.remove(id);
                    } else {
                        st.dialogue.remove(id);
                    }
                }
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        egui::Grid::new("duck-params").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
            ui.label("Duck amount");
            ui.add(egui::Slider::new(&mut st.amount_db, -40.0..=0.0).suffix(" dB").step_by(0.5));
            ui.end_row();
            ui.label("Fade down");
            ui.add(egui::Slider::new(&mut st.fade_down_ms, 0.0..=2000.0).suffix(" ms").step_by(10.0));
            ui.end_row();
            ui.label("Fade up");
            ui.add(egui::Slider::new(&mut st.fade_up_ms, 0.0..=3000.0).suffix(" ms").step_by(10.0));
            ui.end_row();
            ui.label("Stay down in pauses under");
            ui.add(egui::Slider::new(&mut st.min_gap_ms, 0.0..=5000.0).suffix(" ms").step_by(50.0));
            ui.end_row();
            ui.label("Talking is louder than");
            ui.add(egui::Slider::new(&mut st.threshold_db, -70.0..=-10.0).suffix(" dB").step_by(1.0));
            ui.end_row();
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new(RichText::new("Duck").color(theme::ACCENT))).clicked() {
                go = true;
            }
            if busy {
                ui.spinner();
            }
        });
        if let Some(m) = &st.last {
            ui.label(RichText::new(m).color(theme::TEXT_DIM));
        }
    });
    if !open {
        app.gaps.duck.open = false;
    }
    if go {
        start(app, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogue_only_mutes_the_rest() {
        let mut p = Project::new("P");
        let seq = p.active_sequence.unwrap();
        let a = p.add_track(seq, razor_core::TrackKind::Audio, None).unwrap();
        let b = p.add_track(seq, razor_core::TrackKind::Audio, None).unwrap();
        let only = dialogue_only(&p, seq, &[a].into_iter().collect());
        let s = only.sequence(seq).unwrap();
        assert!(!s.track(a).unwrap().muted);
        assert!(s.track(b).unwrap().muted);
    }

    #[test]
    fn default_params_match_razor_audio() {
        let st = State::default();
        assert_eq!(st.params(), DuckParams::default());
    }
}
