//! State every panel can read and edit. Owned by the app-shell agent; the panels agent may add
//! fields (keep them grouped by panel, with a comment naming the owner).

use razor_core::*;
use std::path::PathBuf;

#[derive(Default, Clone, Debug)]
pub struct Selection {
    pub items: Vec<ItemId>,
    pub media: Vec<MediaId>,
    pub transition: Option<TransitionId>,
    pub marker: Option<MarkerId>,
    /// Effect shown in the inspector.
    pub effect: Option<(ItemId, EffectId)>,
}

/// Requests panels make that the shell (or engine) carries out next frame.
#[derive(Clone, Debug)]
pub enum Command {
    Seek(Time),
    Play,
    Pause,
    TogglePlay,
    /// J/K/L shuttle speed (negative = reverse).
    Shuttle(f64),
    OpenSource(MediaId),
    Import(Vec<PathBuf>),
    Export,
    SaveProject,
    Status(String),
}

pub struct AppCtx {
    pub project: Project,
    pub history: History,
    pub project_path: Option<PathBuf>,
    pub seq: SequenceId,
    pub selection: Selection,
    /// Program monitor time.
    pub playhead: Time,
    pub playing: bool,
    /// Source monitor: media, in, out.
    pub source: Option<(MediaId, Option<Time>, Option<Time>)>,
    pub source_time: Time,
    pub commands: Vec<Command>,
    /// panels: hooks the shell connects (frames, scopes, meters, export queue, Claude runner,
    /// transcripts, analysis, fonts) and state the panels share. See `panels/hooks.rs`.
    pub panels: crate::panels::Shared,
}

impl AppCtx {
    pub fn new(project: Project) -> AppCtx {
        let seq = project.active_sequence.expect("project has a sequence");
        AppCtx {
            project,
            history: History::default(),
            project_path: None,
            seq,
            selection: Selection::default(),
            playhead: Time::ZERO,
            playing: false,
            source: None,
            source_time: Time::ZERO,
            commands: Vec::new(),
            panels: Default::default(),
        }
    }
    /// Run an edit as one undo step. Errors go to the status bar.
    pub fn edit<T>(&mut self, label: &str, f: impl FnOnce(&mut Project) -> EditResult<T>) -> Option<T> {
        match self.history.apply(label, &mut self.project, f) {
            Ok(v) => Some(v),
            Err(e) => {
                self.commands.push(Command::Status(format!("{label}: {e}")));
                None
            }
        }
    }
    pub fn sequence(&self) -> &Sequence {
        self.project.sequence(self.seq).expect("active sequence exists")
    }
}
