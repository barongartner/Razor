//! Timeline, monitor and shell icons: names in the shared icon atlas (`crate::icons`,
//! assets/icons, Design.md), tinted at draw time.

use eframe::egui::{Color32, Painter, Rect};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Icon {
    Select,
    TrackSelect,
    Ripple,
    Roll,
    RateStretch,
    Razor,
    Slip,
    Slide,
    Hand,
    Zoom,
    Text,
    Lock,
    Eye,
    EyeOff,
    SyncLock,
    Magnet,
    Link,
    Marker,
    Play,
    Pause,
    StepBack,
    StepForward,
    ToIn,
    ToOut,
    MarkIn,
    MarkOut,
    Loop,
    Insert,
    Overwrite,
    SafeMargins,
    // Cut page edits.
    SmartInsert,
    Append,
    RippleOverwrite,
    PlaceOnTop,
    CloseUp,
    SourceTape,
    RippleDelete,
}

impl Icon {
    /// The glyph's name in assets/icons/atlas.json.
    pub fn name(self) -> &'static str {
        match self {
            Icon::Select => "tool-selection",
            Icon::TrackSelect => "tool-track-select",
            Icon::Ripple => "tool-ripple",
            Icon::Roll => "tool-roll",
            Icon::RateStretch => "tool-rate-stretch",
            Icon::Razor => "tool-razor",
            Icon::Slip => "tool-slip",
            Icon::Slide => "tool-slide",
            Icon::Hand => "tool-hand",
            Icon::Zoom => "tool-zoom",
            Icon::Text => "tool-text",
            Icon::Lock => "lock",
            Icon::Eye => "eye",
            Icon::EyeOff => "eye-off",
            Icon::SyncLock => "sync-lock",
            Icon::Magnet => "snap",
            Icon::Link => "link",
            Icon::Marker => "marker-filled",
            Icon::Play => "play",
            Icon::Pause => "pause",
            Icon::StepBack => "step-back",
            Icon::StepForward => "step-forward",
            Icon::ToIn => "go-to-in",
            Icon::ToOut => "go-to-out",
            Icon::MarkIn => "mark-in",
            Icon::MarkOut => "mark-out",
            Icon::Loop => "loop",
            Icon::Insert => "insert",
            Icon::Overwrite => "overwrite",
            Icon::SafeMargins => "safe-margins",
            Icon::SmartInsert => "edit-smart-insert",
            Icon::Append => "edit-append",
            Icon::RippleOverwrite => "edit-ripple-overwrite",
            Icon::PlaceOnTop => "edit-place-on-top",
            Icon::CloseUp => "edit-close-up",
            Icon::SourceTape => "source-tape",
            Icon::RippleDelete => "ripple-delete",
        }
    }
}

/// Draw `icon` centered in `rect` (see `crate::icons::draw` for sizing).
pub fn draw(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    crate::icons::draw(p, rect, icon.name(), color);
}

#[cfg(test)]
mod tests {
    use super::Icon::*;

    #[test]
    fn every_icon_is_in_the_atlas() {
        let all = [
            Select, TrackSelect, Ripple, Roll, RateStretch, Razor, Slip, Slide, Hand, Zoom, Text, Lock, Eye, EyeOff, SyncLock, Magnet, Link, Marker, Play, Pause, StepBack,
            StepForward, ToIn, ToOut, MarkIn, MarkOut, Loop, Insert, Overwrite, SafeMargins, SmartInsert, Append, RippleOverwrite, PlaceOnTop, CloseUp, SourceTape, RippleDelete,
        ];
        for icon in all {
            assert!(crate::icons::has(icon.name()), "{icon:?} -> {} is missing from assets/icons/atlas.json", icon.name());
        }
    }
}
