//! Titles > Auto Captions... (Premiere's Generate Captions, Resolve's Create Subtitles from
//! Audio): transcripts of the sequence's sound, then a caption track built from the words.
//!
//! Transcripts come from razor-analysis: a missing one is queued as a Transcript job, which
//! runs on the render helper (never on this PC). While the helper is off or doesn't answer the
//! dialog says so plainly and the job waits in the queue; transcripts that already exist still
//! make captions. Once every clip's words are in, `Project::captions_from_transcripts` lays
//! out readable cues (subtitle or social rules) on a new caption track, one undo step.

use crate::app::RazorApp;
use crate::panels::hooks::TranscriptState;
use crate::theme;
use eframe::egui::{self, RichText};
use razor_core::*;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Style {
    Subtitles,
    Social,
}

pub struct State {
    pub open: bool,
    pub style: Style,
    pub name: String,
    /// Waiting for these transcripts, then build.
    pub waiting: Option<Vec<MediaId>>,
    pub last: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        State { open: false, style: Style::Subtitles, name: "Captions".into(), waiting: None, last: None }
    }
}

/// Media whose speech the captions cover: the selected clips' media, else every clip on an
/// audible audio track (clips with sound but no audio track item count through their video).
pub fn sources(cx: &crate::ctx::AppCtx) -> Vec<MediaId> {
    let s = cx.sequence();
    let p = &cx.project;
    let has_audio = |m: MediaId| p.media(m).map(|m| !m.info.audio.is_empty()).unwrap_or(false);
    let media_of = |it: &Item| match &it.kind {
        ItemKind::Media { media, .. } => Some(*media),
        _ => None,
    };
    let mut v: Vec<MediaId> = Vec::new();
    let mut push = |m: MediaId| {
        if has_audio(m) && !v.contains(&m) {
            v.push(m);
        }
    };
    if !cx.selection.items.is_empty() {
        for m in cx.selection.items.iter().filter_map(|i| s.item(*i)).filter_map(media_of) {
            push(m);
        }
    } else {
        for t in s.audio_tracks.iter().filter(|t| !t.muted) {
            for m in t.items.iter().filter(|i| i.enabled).filter_map(media_of) {
                push(m);
            }
        }
    }
    v
}

pub fn open(app: &mut RazorApp) {
    let st = &mut app.items.autocap;
    st.open = true;
    st.last = None;
    let n = app.cx.sequence().captions.len();
    st.name = if n == 0 { "Captions".into() } else { format!("Captions {}", n + 1) };
    app.cx.media.helper.check(None, false);
}

/// One line on the render helper for the dialog: None when it answers.
pub fn helper_problem(app: &RazorApp) -> Option<String> {
    let h = &app.cx.media.helper;
    if !razor_core::helper::helper_enabled() {
        return Some("The render helper is turned off (Edit > Preferences), so new transcripts can't be made. Clips that already have one still get captions.".into());
    }
    match h.up() {
        Some(false) => Some(format!("The render helper ({}) isn't reachable, so new transcripts can't be made: they wait in the queue until it answers. Clips that already have one still get captions.", h.current_host())),
        None => Some(format!("Checking the render helper ({})...", h.current_host())),
        Some(true) => None,
    }
}

pub fn start(app: &mut RazorApp) {
    let media = sources(&app.cx);
    if media.is_empty() {
        app.items.autocap.last = Some("No clip with sound on an audible track (or in the selection)".into());
        return;
    }
    app.items.autocap.waiting = Some(media);
    app.items.autocap.last = Some("Getting transcripts...".into());
}

/// Look at the transcripts: request missing ones, build the track once all are in. Returns a
/// message when it finished (built or gave up).
pub fn step(app: &mut RazorApp) -> Option<String> {
    let media = app.items.autocap.waiting.clone()?;
    let mut ready: Vec<(MediaId, Vec<Word>)> = Vec::new();
    let mut missing = Vec::new();
    let mut pending = 0;
    let mut failed = Vec::new();
    let name_of = |p: &Project, m: MediaId| p.media(m).map(|x| x.name.clone()).unwrap_or_default();
    {
        let Some(tr) = app.cx.panels.hooks.transcripts.as_mut() else {
            app.items.autocap.waiting = None;
            return Some("Transcripts aren't connected in this build".into());
        };
        for m in &media {
            match tr.words(*m) {
                TranscriptState::Ready(w) => ready.push((*m, w.to_vec())),
                TranscriptState::Pending => pending += 1,
                TranscriptState::Failed(e) => failed.push(format!("{}: {e}", name_of(&app.cx.project, *m))),
                TranscriptState::Missing => missing.push(*m),
            }
        }
    }
    // Already queued or running counts as pending, not missing.
    let queued = |p: &Project, m: MediaId| p.media(m).and_then(|x| x.analysis.get(&AnalysisKind::Transcript)).map(|e| matches!(e.status, JobStatus::Pending | JobStatus::Running)).unwrap_or(false);
    let (queued_now, to_request): (Vec<MediaId>, Vec<MediaId>) = missing.iter().partition(|m| queued(&app.cx.project, **m));
    pending += queued_now.len();
    if !to_request.is_empty() {
        match app.cx.panels.hooks.analysis.as_mut() {
            Some(a) => {
                for m in &to_request {
                    a.request(*m, AnalysisKind::Transcript);
                }
                pending += to_request.len();
            }
            None => {
                app.items.autocap.waiting = None;
                return Some("Analysis isn't connected in this build, so transcripts can't be made".into());
            }
        }
    }
    if !failed.is_empty() && ready.is_empty() && pending == 0 {
        app.items.autocap.waiting = None;
        return Some(format!("Transcription failed: {}", failed.join("; ")));
    }
    if pending > 0 {
        let names: Vec<String> = media.iter().filter(|m| !ready.iter().any(|r| r.0 == **m)).map(|m| name_of(&app.cx.project, *m)).collect();
        // The dialog shows the helper's state on its own line.
        app.items.autocap.last = Some(format!("Waiting for {} transcript{} ({})", pending, if pending == 1 { "" } else { "s" }, names.join(", ")));
        return None;
    }
    app.items.autocap.waiting = None;
    let rules = match app.items.autocap.style {
        Style::Subtitles => ops::CueRules::subtitles(),
        Style::Social => ops::CueRules::social(),
    };
    let name = app.items.autocap.name.trim().to_string();
    let name = if name.is_empty() { "Captions".to_string() } else { name };
    let seq = app.cx.seq;
    let src: Vec<(MediaId, &[Word])> = ready.iter().map(|(m, w)| (*m, w.as_slice())).collect();
    match app.cx.edit("Auto Captions", |p| p.captions_from_transcripts(seq, &src, &rules, &name)) {
        Some(track) => {
            let n = app.cx.sequence().captions.iter().find(|c| c.id == track).map(|c| c.cues.len()).unwrap_or(0);
            app.cx.selection.caption_track = Some(track);
            let mut msg = format!("Auto Captions: \"{name}\" with {n} captions (Ctrl+Z undoes it)");
            if !failed.is_empty() {
                msg.push_str(&format!("; skipped {}", failed.join("; ")));
            }
            app.items.autocap.open = false;
            Some(msg)
        }
        None => Some("Auto Captions failed (see the status bar)".into()),
    }
}

pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    if app.items.autocap.waiting.is_some() {
        if let Some(msg) = step(app) {
            app.status.set(msg.clone());
            app.items.autocap.last = Some(msg);
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
            app.cx.media.helper.check(Some(ctx), false);
        }
    }
    if !app.items.autocap.open {
        return;
    }
    let srcs = sources(&app.cx);
    let names: Vec<String> = srcs.iter().filter_map(|m| app.cx.project.media(*m).map(|x| x.name.clone())).collect();
    let helper = helper_problem(app);
    let busy = app.items.autocap.waiting.is_some();
    let (mut keep, mut go, mut stop) = (true, false, false);
    let st = &mut app.items.autocap;
    egui::Window::new("Auto Captions").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.label(RichText::new(if names.is_empty() { "No clip with sound to transcribe".to_string() } else { format!("Transcribes: {}", names.join(", ")) }).color(theme::TEXT_DIM));
        ui.add_space(4.0);
        egui::Grid::new("autocap-grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Track name");
            ui.add(egui::TextEdit::singleline(&mut st.name).desired_width(260.0));
            ui.end_row();
            ui.label("Style");
            ui.horizontal(|ui| {
                ui.radio_value(&mut st.style, Style::Subtitles, "Subtitles").on_hover_text("Two lines of up to 42 characters");
                ui.radio_value(&mut st.style, Style::Social, "Social").on_hover_text("A few big words at a time, for vertical reels");
            });
            ui.end_row();
        });
        if let Some(h) = &helper {
            ui.add_space(4.0);
            ui.label(RichText::new(h).color(theme::DANGER));
        }
        if let Some(m) = &st.last {
            ui.label(RichText::new(m).color(theme::TEXT_DIM));
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy && !names.is_empty(), egui::Button::new("Create Captions")).clicked() {
                go = true;
            }
            if busy && ui.button("Stop Waiting").clicked() {
                stop = true;
            }
            if ui.button("Close").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep = false;
            }
        });
    });
    if stop {
        st.waiting = None;
        st.last = Some("Stopped waiting; queued transcripts keep going on the helper".into());
    }
    app.items.autocap.open = keep;
    if go {
        start(app);
        if let Some(msg) = step(app) {
            app.status.set(msg.clone());
            app.items.autocap.last = Some(msg);
        }
    }
}
