//! Keyboard shortcuts: every action Razor can run from a key, Premiere's default layout, lookup
//! from key events, saving, and the shortcut editor.

use crate::theme;
use eframe::egui::{self, Key, Modifiers, RichText};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

macro_rules! actions {
    ($($name:ident => $label:literal, $group:literal, $repeat:literal;)*) => {
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum Action { $($name),* }
        impl Action {
            pub const ALL: &'static [Action] = &[$(Action::$name),*];
            pub fn label(self) -> &'static str {
                match self { $(Action::$name => $label),* }
            }
            pub fn group(self) -> &'static str {
                match self { $(Action::$name => $group),* }
            }
            /// Holding the key repeats the action (frame stepping, nudging, zoom).
            pub fn repeats(self) -> bool {
                match self { $(Action::$name => $repeat),* }
            }
            pub fn name(self) -> &'static str {
                match self { $(Action::$name => stringify!($name)),* }
            }
            pub fn from_name(s: &str) -> Option<Action> {
                match s { $(stringify!($name) => Some(Action::$name),)* _ => None }
            }
        }
    };
}

actions! {
    PlayPause => "Play / Pause", "Playback", false;
    PlayInToOut => "Play In to Out", "Playback", false;
    ShuttleLeft => "Shuttle Left", "Playback", false;
    ShuttleStop => "Shuttle Stop", "Playback", false;
    ShuttleRight => "Shuttle Right", "Playback", false;
    StepBack => "Step Back 1 Frame", "Playback", true;
    StepForward => "Step Forward 1 Frame", "Playback", true;
    StepBack5 => "Step Back 5 Frames", "Playback", true;
    StepForward5 => "Step Forward 5 Frames", "Playback", true;
    PrevEdit => "Go to Previous Edit Point", "Playback", true;
    NextEdit => "Go to Next Edit Point", "Playback", true;
    GoToStart => "Go to Start", "Playback", false;
    GoToEnd => "Go to End", "Playback", false;
    ToggleLoop => "Loop Playback", "Playback", false;
    MarkIn => "Mark In", "Marking", false;
    MarkOut => "Mark Out", "Marking", false;
    GoToIn => "Go to In", "Marking", false;
    GoToOut => "Go to Out", "Marking", false;
    ClearInOut => "Clear In and Out", "Marking", false;
    MarkClip => "Mark Clip", "Marking", false;
    AddMarker => "Add Marker", "Marking", false;
    NextMarker => "Go to Next Marker", "Marking", true;
    PrevMarker => "Go to Previous Marker", "Marking", true;
    ClearMarker => "Clear Marker at Playhead", "Marking", false;
    Insert => "Insert", "Editing", false;
    Overwrite => "Overwrite", "Editing", false;
    Lift => "Lift", "Editing", false;
    Extract => "Extract", "Editing", false;
    Delete => "Clear", "Editing", false;
    RippleDelete => "Ripple Delete", "Editing", false;
    SplitAtPlayhead => "Add Edit", "Editing", false;
    SplitAllTracks => "Add Edit to All Tracks", "Editing", false;
    RippleTrimPrev => "Ripple Trim Previous Edit to Playhead", "Editing", false;
    RippleTrimNext => "Ripple Trim Next Edit to Playhead", "Editing", false;
    NudgeLeft => "Nudge Clip Left 1 Frame", "Editing", true;
    NudgeRight => "Nudge Clip Right 1 Frame", "Editing", true;
    NudgeLeft5 => "Nudge Clip Left 5 Frames", "Editing", true;
    NudgeRight5 => "Nudge Clip Right 5 Frames", "Editing", true;
    DefaultTransition => "Apply Video Transition", "Editing", false;
    DefaultAudioTransition => "Apply Audio Transition", "Editing", false;
    ToggleEnable => "Enable / Disable Clip", "Editing", false;
    LinkUnlink => "Link / Unlink", "Editing", false;
    SpeedDuration => "Speed / Duration...", "Editing", false;
    CloseGaps => "Close Gaps on Targeted Tracks", "Editing", false;
    AddTitle => "New Title at Playhead", "Editing", false;
    Undo => "Undo", "Edit", true;
    Redo => "Redo", "Edit", true;
    Cut => "Cut", "Edit", false;
    Copy => "Copy", "Edit", false;
    Paste => "Paste", "Edit", false;
    PasteInsert => "Paste Insert", "Edit", false;
    PasteAttributes => "Paste Attributes", "Edit", false;
    Duplicate => "Duplicate", "Edit", false;
    SelectAll => "Select All", "Edit", false;
    DeselectAll => "Deselect All", "Edit", false;
    ToolSelection => "Selection Tool", "Tools", false;
    ToolTrackSelect => "Track Select Forward Tool", "Tools", false;
    ToolRipple => "Ripple Edit Tool", "Tools", false;
    ToolRoll => "Rolling Edit Tool", "Tools", false;
    ToolRateStretch => "Rate Stretch Tool", "Tools", false;
    ToolRazor => "Razor Tool", "Tools", false;
    ToolSlip => "Slip Tool", "Tools", false;
    ToolSlide => "Slide Tool", "Tools", false;
    ToolHand => "Hand Tool", "Tools", false;
    ToolZoom => "Zoom Tool", "Tools", false;
    ToolText => "Type Tool", "Tools", false;
    ToggleSnap => "Snap in Timeline", "View", false;
    ToggleLinked => "Linked Selection", "View", false;
    ZoomIn => "Zoom In", "View", true;
    ZoomOut => "Zoom Out", "View", true;
    ZoomFit => "Zoom to Sequence", "View", false;
    ToggleSafeMargins => "Safe Margins", "View", false;
    ToggleFullscreen => "Full Screen", "View", false;
    NewProject => "New Project", "File", false;
    OpenProject => "Open Project...", "File", false;
    Save => "Save", "File", false;
    SaveAs => "Save As...", "File", false;
    Import => "Import...", "File", false;
    PageMedia => "Media Page", "Pages", false;
    PageEdit => "Edit Page", "Pages", false;
    PageColor => "Color Page", "Pages", false;
    PageAudio => "Audio Page", "Pages", false;
    PageExport => "Export Page", "Pages", false;
    ShortcutEditor => "Keyboard Shortcuts...", "Pages", false;
}

pub const GROUPS: &[&str] = &["Playback", "Marking", "Editing", "Edit", "Tools", "View", "File", "Pages"];

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyCombo {
    pub key: Key,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

fn key_label(k: Key) -> &'static str {
    match k {
        Key::Comma => ",",
        Key::Period => ".",
        Key::Backslash => "\\",
        Key::Slash => "/",
        Key::Plus => "+",
        Key::Minus => "-",
        Key::Equals => "=",
        Key::Semicolon => ";",
        Key::Quote => "'",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Backtick => "`",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        k => k.name(),
    }
}

impl KeyCombo {
    pub const fn new(key: Key) -> KeyCombo {
        KeyCombo { key, ctrl: false, shift: false, alt: false }
    }
    pub const fn ctrl(mut self) -> KeyCombo {
        self.ctrl = true;
        self
    }
    pub const fn shift(mut self) -> KeyCombo {
        self.shift = true;
        self
    }
    pub const fn alt(mut self) -> KeyCombo {
        self.alt = true;
        self
    }
    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        s.push_str(key_label(self.key));
        s
    }
    /// Inverse of `label` (also takes egui key names like "Comma").
    pub fn parse(s: &str) -> Option<KeyCombo> {
        let mut c = KeyCombo::new(Key::A);
        let mut rest = s.trim();
        loop {
            if let Some(r) = rest.strip_prefix("Ctrl+") {
                c.ctrl = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("Alt+") {
                c.alt = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("Shift+") {
                c.shift = true;
                rest = r;
            } else {
                break;
            }
        }
        c.key = match rest {
            "0" => Key::Num0,
            "1" => Key::Num1,
            "2" => Key::Num2,
            "3" => Key::Num3,
            "4" => Key::Num4,
            "5" => Key::Num5,
            "6" => Key::Num6,
            "7" => Key::Num7,
            "8" => Key::Num8,
            "9" => Key::Num9,
            r => Key::from_name(r)?,
        };
        Some(c)
    }
    pub fn from_event(key: Key, m: Modifiers) -> KeyCombo {
        KeyCombo { key, ctrl: m.ctrl || m.command, shift: m.shift, alt: m.alt }
    }
    /// Matches either the logical key (what the layout types) or the physical one (so Shift+1
    /// still reads as 1 rather than "!").
    pub fn matches(&self, key: Key, physical: Option<Key>, m: Modifiers) -> bool {
        (self.key == key || Some(self.key) == physical) && self.ctrl == (m.ctrl || m.command) && self.shift == m.shift && self.alt == m.alt
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Keymap {
    pub bindings: BTreeMap<Action, Vec<KeyCombo>>,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap::premiere()
    }
}

impl Keymap {
    /// Premiere Pro's default layout, plus Razor's pages on Shift+1 to Shift+5.
    pub fn premiere() -> Keymap {
        use Action::*;
        let k = KeyCombo::new;
        let list: Vec<(Action, Vec<KeyCombo>)> = vec![
            (PlayPause, vec![k(Key::Space)]),
            (PlayInToOut, vec![k(Key::Space).ctrl().shift()]),
            (ShuttleLeft, vec![k(Key::J)]),
            (ShuttleStop, vec![k(Key::K)]),
            (ShuttleRight, vec![k(Key::L)]),
            (StepBack, vec![k(Key::ArrowLeft)]),
            (StepForward, vec![k(Key::ArrowRight)]),
            (StepBack5, vec![k(Key::ArrowLeft).shift()]),
            (StepForward5, vec![k(Key::ArrowRight).shift()]),
            (PrevEdit, vec![k(Key::ArrowUp)]),
            (NextEdit, vec![k(Key::ArrowDown)]),
            (GoToStart, vec![k(Key::Home)]),
            (GoToEnd, vec![k(Key::End)]),
            (MarkIn, vec![k(Key::I)]),
            (MarkOut, vec![k(Key::O)]),
            (GoToIn, vec![k(Key::I).shift()]),
            (GoToOut, vec![k(Key::O).shift()]),
            (ClearInOut, vec![k(Key::X).ctrl().shift()]),
            (MarkClip, vec![k(Key::X)]),
            (AddMarker, vec![k(Key::M)]),
            (NextMarker, vec![k(Key::M).shift()]),
            (PrevMarker, vec![k(Key::M).ctrl().shift()]),
            (ClearMarker, vec![k(Key::M).ctrl().alt()]),
            (Insert, vec![k(Key::Comma)]),
            (Overwrite, vec![k(Key::Period)]),
            (Lift, vec![k(Key::Semicolon)]),
            (Extract, vec![k(Key::Quote)]),
            (Delete, vec![k(Key::Delete), k(Key::Backspace)]),
            (RippleDelete, vec![k(Key::Delete).shift(), k(Key::Backspace).shift()]),
            (SplitAtPlayhead, vec![k(Key::K).ctrl()]),
            (SplitAllTracks, vec![k(Key::K).ctrl().shift()]),
            (RippleTrimPrev, vec![k(Key::Q)]),
            (RippleTrimNext, vec![k(Key::W)]),
            (NudgeLeft, vec![k(Key::ArrowLeft).alt()]),
            (NudgeRight, vec![k(Key::ArrowRight).alt()]),
            (NudgeLeft5, vec![k(Key::ArrowLeft).alt().shift()]),
            (NudgeRight5, vec![k(Key::ArrowRight).alt().shift()]),
            (DefaultTransition, vec![k(Key::D).ctrl()]),
            (DefaultAudioTransition, vec![k(Key::D).ctrl().shift()]),
            (ToggleEnable, vec![k(Key::E).shift()]),
            (LinkUnlink, vec![k(Key::L).ctrl()]),
            (SpeedDuration, vec![k(Key::R).ctrl()]),
            (Undo, vec![k(Key::Z).ctrl()]),
            (Redo, vec![k(Key::Z).ctrl().shift(), k(Key::Y).ctrl()]),
            (Cut, vec![k(Key::X).ctrl()]),
            (Copy, vec![k(Key::C).ctrl()]),
            (Paste, vec![k(Key::V).ctrl()]),
            (PasteInsert, vec![k(Key::V).ctrl().shift()]),
            (PasteAttributes, vec![k(Key::V).ctrl().alt()]),
            (SelectAll, vec![k(Key::A).ctrl()]),
            (DeselectAll, vec![k(Key::A).ctrl().shift()]),
            (ToolSelection, vec![k(Key::V)]),
            (ToolTrackSelect, vec![k(Key::A)]),
            (ToolRipple, vec![k(Key::B)]),
            (ToolRoll, vec![k(Key::N)]),
            (ToolRateStretch, vec![k(Key::R)]),
            (ToolRazor, vec![k(Key::C)]),
            (ToolSlip, vec![k(Key::Y)]),
            (ToolSlide, vec![k(Key::U)]),
            (ToolHand, vec![k(Key::H)]),
            (ToolZoom, vec![k(Key::Z)]),
            (ToolText, vec![k(Key::T)]),
            (ToggleSnap, vec![k(Key::S)]),
            (ZoomIn, vec![k(Key::Equals), k(Key::Plus), k(Key::Plus).shift()]),
            (ZoomOut, vec![k(Key::Minus)]),
            (ZoomFit, vec![k(Key::Backslash)]),
            (ToggleFullscreen, vec![k(Key::F11)]),
            (NewProject, vec![k(Key::N).ctrl().alt()]),
            (OpenProject, vec![k(Key::O).ctrl()]),
            (Save, vec![k(Key::S).ctrl()]),
            (SaveAs, vec![k(Key::S).ctrl().shift()]),
            (Import, vec![k(Key::I).ctrl()]),
            (PageMedia, vec![k(Key::Num1).shift()]),
            (PageEdit, vec![k(Key::Num2).shift()]),
            (PageColor, vec![k(Key::Num3).shift()]),
            (PageAudio, vec![k(Key::Num4).shift()]),
            (PageExport, vec![k(Key::Num5).shift(), k(Key::M).ctrl()]),
            (ShortcutEditor, vec![k(Key::K).ctrl().alt()]),
        ];
        let mut bindings: BTreeMap<Action, Vec<KeyCombo>> = Action::ALL.iter().map(|a| (*a, Vec::new())).collect();
        for (a, v) in list {
            bindings.insert(a, v);
        }
        Keymap { bindings }
    }

    pub fn lookup(&self, key: Key, physical: Option<Key>, m: Modifiers) -> Option<Action> {
        // Logical matches first, so "Shift+=" (logical +) prefers a "+" binding over "=".
        let logical = self.bindings.iter().find(|(_, v)| v.iter().any(|c| c.matches(key, None, m)));
        logical.or_else(|| self.bindings.iter().find(|(_, v)| v.iter().any(|c| c.matches(key, physical, m)))).map(|(a, _)| *a)
    }

    /// First binding as menu text ("Ctrl+K"), or empty.
    pub fn text(&self, a: Action) -> String {
        self.bindings.get(&a).and_then(|v| v.first()).map(|c| c.label()).unwrap_or_default()
    }

    pub fn users_of(&self, combo: KeyCombo) -> Vec<Action> {
        self.bindings.iter().filter(|(_, v)| v.contains(&combo)).map(|(a, _)| *a).collect()
    }

    /// Bind `combo` to `a`, taking it away from any other action.
    pub fn bind(&mut self, a: Action, combo: KeyCombo) {
        for v in self.bindings.values_mut() {
            v.retain(|c| *c != combo);
        }
        let v = self.bindings.entry(a).or_default();
        v.push(combo);
    }

    pub fn unbind(&mut self, a: Action, combo: KeyCombo) {
        if let Some(v) = self.bindings.get_mut(&a) {
            v.retain(|c| *c != combo);
        }
    }

    /// Only what differs from the defaults is saved, so new actions get their default keys.
    pub fn to_saved(&self) -> BTreeMap<String, Vec<String>> {
        let def = Keymap::premiere();
        self.bindings
            .iter()
            .filter(|(a, v)| def.bindings.get(a) != Some(v))
            .map(|(a, v)| (a.name().to_string(), v.iter().map(|c| c.label()).collect()))
            .collect()
    }

    pub fn from_saved(saved: &BTreeMap<String, Vec<String>>) -> Keymap {
        let mut k = Keymap::premiere();
        for (name, combos) in saved {
            if let Some(a) = Action::from_name(name) {
                let list: Vec<KeyCombo> = combos.iter().filter_map(|s| KeyCombo::parse(s)).collect();
                for c in &list {
                    for (other, v) in k.bindings.iter_mut() {
                        if *other != a {
                            v.retain(|x| x != c);
                        }
                    }
                }
                k.bindings.insert(a, list);
            }
        }
        k
    }
}

/// The shortcut editor window state.
#[derive(Default)]
pub struct ShortcutEditor {
    pub open: bool,
    filter: String,
    capturing: Option<Action>,
}

impl ShortcutEditor {
    /// Shows the window. Returns true when the keymap changed (save it).
    pub fn show(&mut self, ctx: &egui::Context, keymap: &mut Keymap) -> bool {
        if !self.open {
            return false;
        }
        let mut changed = false;
        if let Some(a) = self.capturing {
            let pressed = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                    _ => None,
                })
            });
            if let Some((key, m)) = pressed {
                if key == Key::Escape {
                    self.capturing = None;
                } else {
                    keymap.bind(a, KeyCombo::from_event(key, m));
                    self.capturing = None;
                    changed = true;
                }
            }
        }
        let mut open = self.open;
        egui::Window::new("Keyboard Shortcuts")
            .open(&mut open)
            .default_size([560.0, 640.0])
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Search");
                    ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(220.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Reset to Premiere").clicked() {
                            *keymap = Keymap::premiere();
                            changed = true;
                        }
                    });
                });
                if let Some(a) = self.capturing {
                    ui.label(RichText::new(format!("Press the new key for {}. Esc cancels.", a.label())).color(theme::ACCENT));
                }
                ui.separator();
                let filter = self.filter.to_lowercase();
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for g in GROUPS {
                        let actions: Vec<Action> = Action::ALL
                            .iter()
                            .copied()
                            .filter(|a| a.group() == *g)
                            .filter(|a| filter.is_empty() || a.label().to_lowercase().contains(&filter) || keymap.text(*a).to_lowercase().contains(&filter))
                            .collect();
                        if actions.is_empty() {
                            continue;
                        }
                        ui.add_space(4.0);
                        ui.label(RichText::new(*g).font(theme::semibold(12.0)).color(theme::TEXT_DIM));
                        egui::Grid::new(("keys", *g)).num_columns(2).striped(true).min_col_width(240.0).show(ui, |ui| {
                            for a in actions {
                                ui.label(a.label());
                                ui.horizontal(|ui| {
                                    let combos = keymap.bindings.get(&a).cloned().unwrap_or_default();
                                    for c in combos {
                                        let dup = keymap.users_of(c).len() > 1;
                                        let txt = RichText::new(c.label()).font(theme::mono(11.5)).color(if dup { theme::DANGER } else { theme::TEXT });
                                        if ui.add(egui::Button::new(txt).small()).on_hover_text("Click to remove").clicked() {
                                            keymap.unbind(a, c);
                                            changed = true;
                                        }
                                    }
                                    let capturing = self.capturing == Some(a);
                                    if ui.add(egui::Button::new(if capturing { "..." } else { "+" }).small().selected(capturing)).on_hover_text("Add a shortcut").clicked() {
                                        self.capturing = Some(a);
                                    }
                                });
                                ui.end_row();
                            }
                        });
                    }
                });
            });
        self.open = open;
        if !self.open {
            self.capturing = None;
        }
        changed
    }

    /// While capturing, the shell must not run shortcuts.
    pub fn capturing(&self) -> bool {
        self.capturing.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_round_trip() {
        for a in Action::ALL {
            assert_eq!(Action::from_name(a.name()), Some(*a));
        }
        let km = Keymap::premiere();
        for v in km.bindings.values() {
            for c in v {
                assert_eq!(KeyCombo::parse(&c.label()), Some(*c), "{}", c.label());
            }
        }
    }

    #[test]
    fn no_default_conflicts() {
        let km = Keymap::premiere();
        let mut seen = std::collections::HashMap::new();
        for (a, v) in &km.bindings {
            for c in v {
                if let Some(prev) = seen.insert(*c, *a) {
                    panic!("{} bound to {:?} and {:?}", c.label(), prev, a);
                }
            }
        }
    }

    #[test]
    fn premiere_lookups() {
        let km = Keymap::premiere();
        let none = Modifiers::NONE;
        assert_eq!(km.lookup(Key::K, None, Modifiers::CTRL), Some(Action::SplitAtPlayhead));
        assert_eq!(km.lookup(Key::K, None, none), Some(Action::ShuttleStop));
        assert_eq!(km.lookup(Key::Delete, None, Modifiers::SHIFT), Some(Action::RippleDelete));
        assert_eq!(km.lookup(Key::Comma, None, none), Some(Action::Insert));
        assert_eq!(km.lookup(Key::Backslash, None, none), Some(Action::ZoomFit));
        assert_eq!(km.lookup(Key::V, None, Modifiers::CTRL | Modifiers::ALT), Some(Action::PasteAttributes));
        assert_eq!(km.lookup(Key::Z, None, Modifiers::CTRL | Modifiers::SHIFT), Some(Action::Redo));
        // Shift+1 arrives as "!" logically but Num1 physically.
        assert_eq!(km.lookup(Key::Exclamationmark, Some(Key::Num1), Modifiers::SHIFT), Some(Action::PageMedia));
        // Shift+= arrives as logical +.
        assert_eq!(km.lookup(Key::Plus, Some(Key::Equals), Modifiers::SHIFT), Some(Action::ZoomIn));
        assert_eq!(km.lookup(Key::M, None, Modifiers::CTRL), Some(Action::PageExport));
    }

    #[test]
    fn rebinding_moves_and_saves() {
        let mut km = Keymap::premiere();
        km.bind(Action::ToggleLoop, KeyCombo::new(Key::L).ctrl().shift());
        km.bind(Action::AddTitle, KeyCombo::new(Key::T));
        assert_eq!(km.lookup(Key::T, None, Modifiers::NONE), Some(Action::AddTitle));
        assert!(km.bindings[&Action::ToolText].is_empty());
        let saved = km.to_saved();
        assert_eq!(saved.len(), 3);
        let back = Keymap::from_saved(&saved);
        assert_eq!(back, km);
    }
}
