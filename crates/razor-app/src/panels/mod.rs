//! Every dockable panel except the timeline and the monitors. Each file holds one panel that
//! implements `crate::panel::Panel`; `all()` hands the shell one of each.
//!
//! Rules the panels follow:
//! - Every project change goes through `AppCtx::edit` (one undo step per gesture, see `edit`).
//! - Work other crates own (frames, scopes, meters, export, Claude, transcripts) comes through
//!   the traits in `hooks`; a missing hook shows "not connected", never made-up data.
//! - Nothing allocates per frame in proportion to the project: long lists are cached by
//!   `Project::revision` and drawn virtualized.
//!
//! Drag and drop contract for the shell (egui's `DragAndDrop` payloads):
//! - `MediaDrag` leaves the media bin. The timeline takes it with
//!   `response.dnd_release_payload::<MediaDrag>()` and places the clips where it was dropped.
//! - `EffectDrag` leaves the effects browser. The timeline takes it the same way and calls
//!   `drop_effect` with what's under the pointer (an item, or a track and time).

pub mod bin_project;
pub mod hooks;

mod analysis_status;
mod ask_ai;
pub(crate) mod captions;
pub mod color;
pub(crate) mod dialogs;
mod edit;
mod effects_browser;
pub mod fx_catalog;
pub(crate) mod export;
mod history;
mod inspector;
mod keyframes;
mod markers;
mod media_bin;
mod mixer;
mod multicam;
mod param_ui;
mod style;
mod transcript;
mod widgets;

use crate::panel::Panel;
use razor_core::registry::EffectKind;
use razor_core::{BinItemId, EffectId, ItemId, MediaId, SequenceId};

#[allow(unused_imports)]
pub use effects_browser::{DropTarget, drop_effect, shape_for};

/// State the panels share with each other and with the shell. Lives in `AppCtx::panels`.
#[derive(Default)]
pub struct Shared {
    pub hooks: hooks::Hooks,
    /// The parameter the keyframe editor graphs (clicking a parameter name in the Inspector
    /// sets it).
    pub param_focus: Option<ParamRef>,
    /// Creative tools' jobs and requests (templates, voiceover, smart edits, reframe, AI masks,
    /// enhance). See `crate::creative`.
    pub creative: crate::creative::Shared,
    /// Text to put in the effects browser's search box next frame (shot scripts).
    pub effects_search: Option<String>,
    /// What the last Auto Color or Match Color did (the Color page shows it).
    pub grade_note: Option<String>,
}

/// One parameter of one effect on one item.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ParamRef {
    pub item: ItemId,
    pub effect: EffectId,
    pub param: String,
}

/// Payload of a drag out of the media bin: the selected media, in bin order.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaDrag {
    pub media: Vec<MediaId>,
}

/// Payload of a drag of a project item out of the media bin: a sequence (dropped as a nested
/// clip) or an adjustment layer (`bin_project.rs`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BinThingDrag {
    Sequence(SequenceId),
    Adjustment(BinItemId),
}

/// Payload of a drag out of the effects browser.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectDrag {
    /// Registry id.
    pub kind: &'static str,
    pub effect_kind: EffectKind,
}


/// One of every panel, in the order the shell's default workspace lists them.
pub fn all() -> Vec<Box<dyn Panel>> {
    let v: Vec<Box<dyn Panel>> = vec![
        Box::new(media_bin::MediaBin::default()),
        Box::new(effects_browser::EffectsBrowser::default()),
        Box::new(inspector::Inspector::default()),
        Box::new(keyframes::KeyframeEditor::default()),
        Box::new(color::ColorWheels::default()),
        Box::new(color::ColorCurves::default()),
        Box::new(color::ColorTools::default()),
        Box::new(color::Scopes::default()),
        Box::new(mixer::Mixer::default()),
        Box::new(export::Export::default()),
        Box::new(ask_ai::AskAi::default()),
        Box::new(transcript::Transcript::default()),
        Box::new(captions::Captions::default()),
        Box::new(markers::Markers::default()),
        Box::new(history::HistoryPanel::default()),
        Box::new(multicam::MulticamPanel::default()),
    ];
    v.into_iter().chain(crate::creative::panels()).collect()
}
