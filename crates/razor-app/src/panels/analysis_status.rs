//! A media item's proxy and analysis state as one drawn glyph (idle, running with progress,
//! done, failed) plus a hover card that lists each analysis with its own icon, a plain name and
//! its state. Used by the media bin's list and thumbnail views.

use super::hooks::AnalysisJobs;
use crate::icons;
use crate::theme;
use eframe::egui::{self, vec2, Color32, Rect, Sense, Ui};
use razor_core::{AnalysisKind, JobStatus, MediaItem, MediaKind};

/// Where one analysis stands.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    NotRun,
    Queued,
    /// Progress 0..1 when the queue reports it.
    Running(Option<f32>),
    Done,
    Failed(Option<String>),
}

impl State {
    fn from_job(s: JobStatus, error: Option<&str>, progress: Option<f32>) -> State {
        match s {
            JobStatus::Pending => State::Queued,
            JobStatus::Running => State::Running(progress),
            JobStatus::Done => State::Done,
            JobStatus::Failed => State::Failed(error.map(str::to_string)),
        }
    }

    pub fn text(&self) -> String {
        match self {
            State::NotRun => "Not run".into(),
            State::Queued => "Queued".into(),
            State::Running(Some(p)) => format!("Running, {}%", (p * 100.0).round() as i32),
            State::Running(None) => "Running".into(),
            State::Done => "Done".into(),
            State::Failed(Some(e)) => format!("Failed: {e}"),
            State::Failed(None) => "Failed".into(),
        }
    }

    pub fn color(&self) -> Color32 {
        match self {
            State::NotRun => theme::TEXT_FAINT,
            State::Queued | State::Running(_) => theme::INFO,
            State::Done => theme::OK,
            State::Failed(_) => theme::DANGER,
        }
    }
}

/// One line of the hover card.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub icon: &'static str,
    pub name: &'static str,
    pub state: State,
}

/// The analysis kinds the bin reports, in card order: (kind, icon, plain name, needs video,
/// needs audio). `None` is the proxy.
const KINDS: [(Option<AnalysisKind>, &str, &str, bool, bool); 9] = [
    (None, "analysis-proxy", "Proxy", true, false),
    (Some(AnalysisKind::Transcript), "analysis-transcript", "Transcript", false, true),
    (Some(AnalysisKind::Silences), "analysis-silences", "Silences", false, true),
    (Some(AnalysisKind::Scenes), "analysis-scenes", "Scene cuts", true, false),
    (Some(AnalysisKind::ColorStats), "analysis-color", "Color match", true, false),
    (Some(AnalysisKind::Beats), "analysis-beats", "Beats", false, true),
    (Some(AnalysisKind::Loudness), "analysis-loudness", "Loudness", false, true),
    (Some(AnalysisKind::Stabilize), "analysis-stabilize", "Stabilize", true, false),
    (Some(AnalysisKind::Subject), "analysis-subject", "Subject tracking", true, false),
];

/// The plain name of an analysis, for menus.
pub fn kind_name(k: AnalysisKind) -> &'static str {
    KINDS.iter().find(|e| e.0 == Some(k)).map(|e| e.2).unwrap_or(match k {
        AnalysisKind::Waveform => "Waveform",
        AnalysisKind::Thumbnails => "Thumbnails",
        _ => "Analysis",
    })
}

/// Every analysis that applies to `m`. Stabilize and subject tracking only show once asked for.
pub fn lines(m: &MediaItem, jobs: Option<&dyn AnalysisJobs>) -> Vec<Line> {
    let moving = m.info.kind == MediaKind::Video;
    let picture = m.info.has_video();
    let audio = m.info.has_audio();
    let mut out = Vec::new();
    for (kind, icon, name, needs_video, needs_audio) in KINDS {
        let entry = match kind {
            None => m.proxy.as_ref().map(|p| (p.status, None)),
            Some(k) => m.analysis.get(&k).map(|a| (a.status, a.error.as_deref())),
        };
        let applies = match kind {
            None | Some(AnalysisKind::Scenes) => moving,
            Some(AnalysisKind::Stabilize | AnalysisKind::Subject) => entry.is_some(),
            _ if needs_video => picture,
            _ if needs_audio => audio,
            _ => true,
        };
        if !applies {
            continue;
        }
        let state = match entry {
            None => State::NotRun,
            Some((s, err)) => {
                let progress = if s == JobStatus::Running { jobs.and_then(|j| j.progress(m.id, kind)) } else { None };
                State::from_job(s, err, progress)
            }
        };
        out.push(Line { icon, name, state });
    }
    out
}

/// The row's single glyph: failed if anything failed, running (with the share done, in
/// eighths) while anything is queued or running, done once something finished, idle before.
pub fn summary(lines: &[Line], offline: bool) -> (&'static str, Color32) {
    if offline || lines.iter().any(|l| matches!(l.state, State::Failed(_))) {
        return ("analysis-failed", theme::DANGER);
    }
    if lines.iter().any(|l| matches!(l.state, State::Queued | State::Running(_))) {
        let started: Vec<&Line> = lines.iter().filter(|l| l.state != State::NotRun).collect();
        let done: f32 = started
            .iter()
            .map(|l| match l.state {
                State::Done => 1.0,
                State::Running(Some(p)) => p,
                _ => 0.0,
            })
            .sum();
        let frac = done / started.len().max(1) as f32;
        const STEPS: [&str; 8] = [
            "analysis-progress-0",
            "analysis-progress-1",
            "analysis-progress-2",
            "analysis-progress-3",
            "analysis-progress-4",
            "analysis-progress-5",
            "analysis-progress-6",
            "analysis-progress-7",
        ];
        return (STEPS[((frac * 8.0).floor() as usize).min(7)], theme::INFO);
    }
    if lines.iter().any(|l| l.state == State::Done) {
        return ("analysis-done", theme::OK);
    }
    ("analysis-idle", theme::TEXT_FAINT)
}

/// Draw the glyph for `m` centered in `r` and return the lines for the hover card.
pub fn paint(ui: &Ui, r: Rect, m: &MediaItem, jobs: Option<&dyn AnalysisJobs>) -> Vec<Line> {
    let lines = lines(m, jobs);
    let (icon, tint) = summary(&lines, m.offline);
    icons::draw(ui.painter(), Rect::from_center_size(r.center(), vec2(16.0, 16.0)), icon, tint);
    lines
}

/// The hover card: each analysis with its own icon (tinted by its state), name and state.
pub fn card(ui: &mut Ui, m: &MediaItem, lines: &[Line]) {
    ui.set_max_width(320.0);
    if m.offline {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
            icons::draw(ui.painter(), r, "analysis-failed", theme::DANGER);
            ui.label(egui::RichText::new("Media offline: the file is missing, relink it").color(theme::DANGER_TEXT));
        });
        ui.add_space(2.0);
    }
    egui::Grid::new(("analysis_card", m.id)).num_columns(3).min_col_width(16.0).striped(false).spacing(vec2(8.0, 4.0)).show(ui, |ui| {
        for l in lines {
            let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
            icons::draw(ui.painter(), r, l.icon, l.state.color());
            ui.label(egui::RichText::new(l.name).color(theme::TEXT));
            let c = if matches!(l.state, State::Failed(_)) { theme::DANGER_TEXT } else { theme::TEXT_DIM };
            ui.label(egui::RichText::new(l.state.text()).color(c));
            ui.end_row();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(state: State) -> Line {
        Line { icon: "analysis-beats", name: "Beats", state }
    }

    #[test]
    fn summary_picks_the_worst_state() {
        assert_eq!(summary(&[line(State::NotRun)], false).0, "analysis-idle");
        assert_eq!(summary(&[line(State::Done), line(State::NotRun)], false).0, "analysis-done");
        assert_eq!(summary(&[line(State::Done), line(State::Running(Some(0.5)))], false).0, "analysis-progress-6");
        assert_eq!(summary(&[line(State::Queued), line(State::NotRun)], false).0, "analysis-progress-0");
        assert_eq!(summary(&[line(State::Done), line(State::Failed(None)), line(State::Queued)], false).0, "analysis-failed");
        assert_eq!(summary(&[], true).0, "analysis-failed");
    }

    #[test]
    fn every_glyph_is_in_the_atlas() {
        for (_, icon, ..) in KINDS {
            assert!(icons::has(icon), "{icon}");
        }
        for n in ["analysis-idle", "analysis-done", "analysis-failed", "analysis-progress-0", "analysis-progress-7"] {
            assert!(icons::has(n), "{n}");
        }
    }

    #[test]
    fn states_read_as_words() {
        assert_eq!(State::Running(Some(0.42)).text(), "Running, 42%");
        assert_eq!(State::Failed(Some("helper offline".into())).text(), "Failed: helper offline");
        assert_eq!(kind_name(AnalysisKind::Scenes), "Scene cuts");
        assert_eq!(kind_name(AnalysisKind::ColorStats), "Color match");
    }
}
