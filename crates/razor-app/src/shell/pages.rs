//! Pages like Resolve's: each has its own dock layout, saved between runs.

use crate::shell::keymap::Action;
use egui_dock::{DockState, NodeIndex};
use serde::{Deserialize, Serialize};

pub const TIMELINE: &str = "Timeline";
pub const PROGRAM: &str = "Program";
pub const SOURCE: &str = "Source";
pub const MEDIA: &str = "Media";
pub const INSPECTOR: &str = "Inspector";
pub const EFFECTS: &str = "Effects";
pub const ASK_AI: &str = "Ask AI";
pub const MIXER: &str = "Audio Mixer";
pub const SCOPES: &str = "Scopes";
pub const COLOR: &str = "Color";
pub const EXPORT: &str = "Export";
pub const MARKERS: &str = "Markers";
pub const CAPTIONS: &str = "Captions";

/// Panels the shell draws itself.
pub const BUILT_IN: &[&str] = &[TIMELINE, PROGRAM, SOURCE];
/// Panels the layouts expect from the panels agent (placeholders until they exist).
pub const EXPECTED: &[&str] = &[MEDIA, INSPECTOR, EFFECTS, ASK_AI, MIXER, SCOPES, COLOR, EXPORT, MARKERS, CAPTIONS];

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Page {
    Media,
    /// The fast cutting page: one viewer, a media strip and the two-level timeline. Drawn by
    /// `crate::cut` instead of a dock layout.
    Cut,
    Edit,
    Color,
    Audio,
    Export,
}

impl Page {
    pub const ALL: [Page; 6] = [Page::Media, Page::Cut, Page::Edit, Page::Color, Page::Audio, Page::Export];
    pub fn label(self) -> &'static str {
        match self {
            Page::Media => "Media",
            Page::Cut => "Cut",
            Page::Edit => "Edit",
            Page::Color => "Color",
            Page::Audio => "Audio",
            Page::Export => "Export",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Page::Media => "media",
            Page::Cut => "cut",
            Page::Edit => "edit",
            Page::Color => "color",
            Page::Audio => "audio",
            Page::Export => "export",
        }
    }
    pub fn from_key(s: &str) -> Option<Page> {
        Page::ALL.iter().copied().find(|p| p.key().eq_ignore_ascii_case(s.trim()))
    }
    pub fn action(self) -> Action {
        match self {
            Page::Media => Action::PageMedia,
            Page::Cut => Action::PageCut,
            Page::Edit => Action::PageEdit,
            Page::Color => Action::PageColor,
            Page::Audio => Action::PageAudio,
            Page::Export => Action::PageExport,
        }
    }
    pub fn from_action(a: Action) -> Option<Page> {
        Page::ALL.iter().copied().find(|p| p.action() == a)
    }
}

fn tabs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

pub fn default_layout(page: Page) -> DockState<String> {
    match page {
        Page::Edit => {
            // Premiere's editing layout: Source and Program on top, bin and timeline below, the
            // inspector and Ask AI down the right.
            let mut d = DockState::new(tabs(&[PROGRAM]));
            let s = d.main_surface_mut();
            let [top, _bottom] = s.split_below(NodeIndex::root(), 0.50, tabs(&[TIMELINE]));
            s.split_left(top, 0.5, tabs(&[SOURCE, INSPECTOR, EFFECTS]));
            let bottom = NodeIndex::root().right();
            s.split_left(bottom, 0.22, tabs(&[MEDIA, MARKERS]));
            s.split_right(NodeIndex::root(), 0.80, tabs(&[ASK_AI, CAPTIONS]));
            d
        }
        // The Cut page draws its own fixed layout (`crate::cut`); this dock only shows if
        // something asks for one, so it holds the program monitor.
        Page::Cut => DockState::new(tabs(&[PROGRAM])),
        Page::Media => {
            let mut d = DockState::new(tabs(&[MEDIA]));
            let s = d.main_surface_mut();
            let [_, right] = s.split_right(NodeIndex::root(), 0.58, tabs(&[SOURCE]));
            s.split_below(right, 0.64, tabs(&[INSPECTOR]));
            d
        }
        Page::Color => {
            let mut d = DockState::new(tabs(&[PROGRAM]));
            let s = d.main_surface_mut();
            let [top, _] = s.split_below(NodeIndex::root(), 0.58, tabs(&[COLOR]));
            s.split_right(top, 0.60, tabs(&[SCOPES]));
            let bottom = NodeIndex::root().right();
            s.split_right(bottom, 0.72, tabs(&[INSPECTOR]));
            s.split_below(NodeIndex::root(), 0.66, tabs(&[TIMELINE]));
            d
        }
        Page::Audio => {
            let mut d = DockState::new(tabs(&[TIMELINE]));
            let s = d.main_surface_mut();
            let [_, top] = s.split_above(NodeIndex::root(), 0.40, tabs(&[PROGRAM]));
            s.split_right(top, 0.5, tabs(&[MIXER]));
            d
        }
        Page::Export => {
            let mut d = DockState::new(tabs(&[PROGRAM]));
            let s = d.main_surface_mut();
            s.split_left(NodeIndex::root(), 0.40, tabs(&[EXPORT]));
            s.split_below(NodeIndex::root(), 0.72, tabs(&[TIMELINE]));
            d
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_hold_their_panels() {
        for p in Page::ALL {
            let d = default_layout(p);
            let names: Vec<String> = d.iter_all_tabs().map(|(_, t)| t.clone()).collect();
            assert!(!names.is_empty());
            let want: &[&str] = match p {
                Page::Edit => &[TIMELINE, PROGRAM, SOURCE, MEDIA, INSPECTOR, ASK_AI],
                Page::Media => &[MEDIA, SOURCE],
                Page::Cut => &[PROGRAM],
                Page::Color => &[PROGRAM, SCOPES, COLOR, TIMELINE],
                Page::Audio => &[TIMELINE, MIXER, PROGRAM],
                Page::Export => &[EXPORT, PROGRAM, TIMELINE],
            };
            for w in want {
                assert!(names.iter().any(|n| n == w), "{p:?} is missing {w}");
            }
            assert_eq!(Page::from_key(p.key()), Some(p));
        }
    }
}
