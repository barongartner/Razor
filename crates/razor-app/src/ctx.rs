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
    /// Caption track picked on the timeline (its lane header or one of its cues): what
    /// File > Export > Captions writes and what the Captions panel shows.
    pub caption_track: Option<CaptionTrackId>,
    /// Caption cue selected on the timeline.
    pub cue: Option<(CaptionTrackId, CueId)>,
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
    /// Probe and add files to the bin. An empty list opens the file dialog.
    Import(Vec<PathBuf>),
    Export,
    SaveProject,
    Status(String),
    // Added by the shell agent:
    Undo,
    Redo,
    NewProject,
    /// None opens the file dialog.
    OpenProject(Option<PathBuf>),
    SaveProjectAs,
    /// Put the source monitor's clip (its in/out range) into the timeline at the playhead on the
    /// targeted tracks: overwrite (.) or insert (,).
    EditSource { overwrite: bool },
    /// Switch page by name ("media", "edit", "color", "audio", "export").
    ShowPage(String),
    /// Edit this sequence in the timeline (opens a tab for it). The playhead goes to `at`, or
    /// where it was when the sequence was last shown.
    ShowSequence { seq: SequenceId, at: Option<Time> },
    /// Close a sequence's timeline tab (the sequence stays in the project).
    CloseSequence(SequenceId),
    /// Delete a sequence from the project (one undo step). Runs after the frame so nothing
    /// drawing this frame loses the sequence it is showing.
    DeleteSequence(SequenceId),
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
    /// "Sequence 1 is now 1920 x 1080 at 29.97 fps ...", set by the edit that reshaped it and
    /// added to the next status line.
    pub shape_note: Option<String>,
    /// A screenshot script's `ask:` message, waiting for the Ask AI panel to send it.
    pub script_ask: Option<String>,
    /// Print Ask AI turns to stderr (screenshot runs).
    pub script_log_ai: bool,
    pub commands: Vec<Command>,

    // Shell agent:
    /// `project.revision` at the last save; anything newer is unsaved.
    pub saved_revision: u64,
    /// Playback speed while playing: 1.0 normal, J/K/L shuttle sets 2, 4, 8 or negative.
    pub speed: f64,
    pub loop_playback: bool,
    /// Timeline clipboard (Ctrl+C / Ctrl+V).
    pub clipboard: ops::Clipboard,
    /// The item Ctrl+Alt+V copies effects from (the first item of the last copy).
    pub attributes_from: Option<ItemId>,
    /// Items to light up on the timeline (the Ask AI panel sets this to what Claude touched).
    pub highlight: Vec<ItemId>,
    /// panels: hooks the shell connects (frames, scopes, meters, export queue, Claude runner,
    /// transcripts, analysis, fonts) and state the panels share. See `panels/hooks.rs`.
    pub panels: crate::panels::Shared,

    // Media dialogs (dialogs/): jobs, the render helper, analysis queue, footage search.
    pub media: crate::dialogs::Shared,

    /// Before and after on the Color page's program monitor (gaps/compare.rs).
    pub compare: crate::gaps::compare::Compare,
}

/// "1920 x 1080 at 29.97 fps" for status lines.
pub fn shape_label(st: &SequenceSettings) -> String {
    let fps = format!("{:.3}", st.rate.fps());
    let fps = fps.trim_end_matches('0').trim_end_matches('.');
    format!("{} x {} at {fps} fps", st.width, st.height)
}

impl AppCtx {
    pub fn new(project: Project) -> AppCtx {
        let seq = project.active_sequence.expect("project has a sequence");
        let rev = project.revision;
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
            shape_note: None,
            script_ask: None,
            script_log_ai: false,
            commands: Vec::new(),
            saved_revision: rev,
            speed: 1.0,
            loop_playback: false,
            clipboard: ops::Clipboard::default(),
            attributes_from: None,
            highlight: Vec::new(),
            panels: Default::default(),
            media: Default::default(),
            compare: Default::default(),
        }
    }
    /// Run an edit as one undo step. Errors go to the status bar.
    pub fn edit<T>(&mut self, label: &str, f: impl FnOnce(&mut Project) -> EditResult<T>) -> Option<T> {
        let fresh: Vec<(SequenceId, (u32, u32, Rate))> = self
            .project
            .sequences
            .iter()
            .filter(|s| s.shape_from_first_clip)
            .map(|s| (s.id, (s.settings.width, s.settings.height, s.settings.rate)))
            .collect();
        match self.history.apply(label, &mut self.project, f) {
            Ok(v) => {
                // Say so when the first clip just reshaped a sequence, so a frame that turned
                // wide doesn't look like a bug.
                self.shape_note = None;
                for (id, before) in fresh {
                    let Some(s) = self.project.sequence(id) else { continue };
                    let st = &s.settings;
                    if !s.shape_from_first_clip && (st.width, st.height, st.rate) != before {
                        let note = format!("{} is now {} to match its first clip", s.name, shape_label(st));
                        self.commands.push(Command::Status(note.clone()));
                        self.shape_note = Some(note);
                    }
                }
                Some(v)
            }
            Err(e) => {
                self.commands.push(Command::Status(format!("{label}: {e}")));
                None
            }
        }
    }
    pub fn sequence(&self) -> &Sequence {
        self.project.sequence(self.seq).expect("active sequence exists")
    }

    // Shell agent helpers:

    pub fn status(&mut self, msg: impl Into<String>) {
        let mut msg = msg.into();
        // An edit that just reshaped a fresh sequence says so after its own message, which
        // would otherwise replace the note.
        if let Some(note) = self.shape_note.take() {
            msg = if msg.is_empty() { note } else { format!("{msg}. {note}") };
        }
        self.commands.push(Command::Status(msg));
    }
    /// The project's name as the title bar shows it: the file's name once it has one (a file
    /// renamed outside Razor, or saved by path, keeps its old internal name), else the
    /// project's own name.
    pub fn display_name(&self) -> String {
        self.project_path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| self.project.name.clone())
    }
    pub fn dirty(&self) -> bool {
        self.project.revision != self.saved_revision
    }
    pub fn rate(&self) -> Rate {
        self.sequence().settings.rate
    }
    /// Selected items plus their linked partners.
    pub fn selected_with_links(&self) -> Vec<ItemId> {
        self.project.expand_linked(self.seq, &self.selection.items)
    }
    /// Drop selection entries that no longer exist (after undo, delete, AI edits).
    pub fn prune_selection(&mut self) {
        if self.project.sequence(self.seq).is_none() {
            // The sequence went away (undo of a timeline import): show the one that's left.
            if let Some(s) = self.project.active_sequence.filter(|s| self.project.sequence(*s).is_some()).or(self.project.sequences.first().map(|s| s.id)) {
                self.seq = s;
                self.selection = Selection::default();
            }
        }
        let Some(s) = self.project.sequence(self.seq) else { return };
        if let Some((t, q)) = self.selection.cue {
            if !s.captions.iter().any(|c| c.id == t && c.cues.iter().any(|x| x.id == q)) {
                self.selection.cue = None;
            }
        }
        if let Some(t) = self.selection.caption_track {
            if !s.captions.iter().any(|c| c.id == t) {
                self.selection.caption_track = None;
            }
        }
        self.selection.items.retain(|id| s.item(*id).is_some());
        if let Some((i, _)) = self.selection.effect {
            if s.item(i).is_none() {
                self.selection.effect = None;
            }
        }
        if let Some(m) = self.selection.marker {
            if !s.markers.iter().any(|k| k.id == m) {
                self.selection.marker = None;
            }
        }
        if let Some(x) = self.selection.transition {
            if !s.tracks().any(|t| t.transitions.iter().any(|tr| tr.id == x)) {
                self.selection.transition = None;
            }
        }
        let p = &self.project;
        self.selection.media.retain(|m| p.media(*m).is_some());
    }
    /// Swap in a different project (new or opened). Resets history and selection.
    pub fn replace_project(&mut self, project: Project, path: Option<PathBuf>) {
        let seq = project.active_sequence.or_else(|| project.sequences.first().map(|s| s.id));
        let mut project = project;
        if project.sequences.is_empty() {
            let settings = project.settings.default_sequence.clone();
            let s = project.add_sequence("Sequence 1", settings);
            project.active_sequence = Some(s);
        }
        self.seq = seq.or(project.active_sequence).expect("project has a sequence");
        self.saved_revision = project.revision;
        self.project = project;
        self.project_path = path;
        self.history = History::default();
        self.selection = Selection::default();
        self.playhead = Time::ZERO;
        self.playing = false;
        self.source = None;
        self.source_time = Time::ZERO;
        self.clipboard = ops::Clipboard::default();
        self.attributes_from = None;
        self.highlight.clear();
    }
}
