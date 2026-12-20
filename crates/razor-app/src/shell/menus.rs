//! The menu bar: Razor's mark, the menus, and Help search.
//!
//! Menus are built as data (`Node` trees) every time one opens, then painted by hand so every
//! row has the same height, padding, check column and shortcut column. Building them as data
//! is also what lets Help search find any item in any menu, plus every keyboard command.
//! Picking an item returns a `MenuCmd` the shell runs after the frame. Items with nothing
//! behind them yet are shown disabled, never faked.

use super::keymap::{Action, Keymap};
use super::pages::{self, Page};
use crate::ctx::AppCtx;
use crate::theme;
use eframe::egui::{
    self, containers::menu::{MenuState as EguiMenuState, SubMenu}, pos2, vec2, Align2, Color32, CornerRadius, Id, Key, Popup, PopupCloseBehavior, Rect, Sense, Shape, Stroke,
    TextureHandle, Ui,
};
use super::interchange::{CaptionFormat, Xfer, format_name};
use razor_core::{Label, SequenceId, TrackId, TrackKind};
use razor_interchange::Format;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub enum MenuCmd {
    Act(Action),
    OpenRecent(PathBuf),
    ClearRecent,
    RevertToSaved,
    ShowPanel(String),
    ResetLayout,
    Canvas(u32, u32),
    AddTrack(TrackKind),
    DeleteTrack(TrackId),
    Group,
    Ungroup,
    Nest,
    MakeSubclip,
    SetLabel(Label),
    AddShape(ShapeChoice),
    /// File > Import / Export of captions and timelines (`shell/interchange.rs`).
    Xfer(Xfer),
    /// Sequence > Open Sequence.
    OpenSequence(SequenceId),
    AddColorMatte,
    AddAdjustmentLayer,
    ToggleFrameTimes,
    /// Open one of the dialogs in `crate::dialogs` (phone import, card offload, ...).
    Dialog(crate::dialogs::Open),
    UserGuide,
    About,
    Quit,
    /// Creative tools (templates, voiceover, smart edits, reframe, AI masks).
    Creative(crate::creative::MenuAction),
    /// Version history, workspaces, ducking, recording (`crate::gaps`).
    Gap(crate::gaps::Cmd),
    /// Add an effect (registry id) to the selected clips of its kind, or the clip under the
    /// playhead, then bring a panel forward to adjust it.
    AddEffect { kind: &'static str, panel: &'static str },
    /// Menu items built on cloud/menu-items (`crate::items`): Rename, Audio Channels,
    /// Normalize, Frame as Image, Preferences, Render Previews, Auto Captions, view toggles.
    Item(crate::items::Cmd),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ShapeChoice {
    Rectangle,
    Ellipse,
    Line,
}

/// What the menus need to know about the app besides `AppCtx`.
pub struct MenuState<'a> {
    pub recent: &'a [PathBuf],
    /// Every panel, and whether the current page shows it.
    pub panels: &'a [(String, bool)],
    pub page: Page,
    pub snapping: bool,
    pub linked: bool,
    /// View > Show Waveforms / Show Thumbnails.
    pub waveforms: bool,
    pub thumbnails: bool,
    pub safe_margins: bool,
    pub loop_playback: bool,
    pub fullscreen: bool,
    pub frame_times: bool,
    /// Window > Second Window is open.
    pub second_window: bool,
    /// Saved workspace names and the current one (`crate::gaps::workspaces`).
    pub workspaces: &'a [String],
    pub workspace: &'a str,
}

// ---- menu data -----------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum Node {
    Item(Item),
    Sub { label: String, kids: Vec<Node> },
    Sep,
    Head(String),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub label: String,
    /// None: shown disabled.
    pub cmd: Option<MenuCmd>,
    pub keys: String,
    pub check: Option<bool>,
    pub swatch: Option<Color32>,
}

struct B<'a> {
    keymap: &'a Keymap,
    v: Vec<Node>,
}

impl<'a> B<'a> {
    fn new(keymap: &'a Keymap) -> Self {
        B { keymap, v: Vec::new() }
    }
    fn push(&mut self, label: impl Into<String>, cmd: Option<MenuCmd>, keys: String, check: Option<bool>) {
        self.v.push(Node::Item(Item { label: label.into(), cmd, keys, check, swatch: None }));
    }
    /// A keymap action with its own label.
    fn act(&mut self, a: Action, enabled: bool) {
        self.act_l(a, a.label(), enabled);
    }
    fn act_l(&mut self, a: Action, label: impl Into<String>, enabled: bool) {
        let keys = self.keymap.text(a);
        self.push(label, enabled.then_some(MenuCmd::Act(a)), keys, None);
    }
    fn check(&mut self, a: Action, label: &str, on: bool) {
        let keys = self.keymap.text(a);
        self.push(label, Some(MenuCmd::Act(a)), keys, Some(on));
    }
    fn cmd(&mut self, label: impl Into<String>, c: MenuCmd, enabled: bool) {
        self.push(label, enabled.then_some(c), String::new(), None);
    }
    fn cmd_check(&mut self, label: impl Into<String>, c: MenuCmd, on: bool) {
        self.push(label, Some(c), String::new(), Some(on));
    }
    /// Not built yet: listed so the menu shows where it will live, but disabled.
    fn todo(&mut self, label: &str) {
        self.push(label, None, String::new(), None);
    }
    fn sep(&mut self) {
        self.v.push(Node::Sep);
    }
    fn head(&mut self, s: &str) {
        self.v.push(Node::Head(s.to_string()));
    }
    fn sub(&mut self, label: &str, f: impl FnOnce(&mut B<'a>)) {
        let mut b = B::new(self.keymap);
        f(&mut b);
        self.v.push(Node::Sub { label: label.to_string(), kids: b.v });
    }
}

pub const MENUS: &[&str] = &["File", "Edit", "Clip", "Sequence", "Marker", "Titles", "Color", "Audio", "View", "Window", "Help"];

const CANVASES: &[(&str, u32, u32)] = &[
    ("16:9 HD (1920 x 1080)", 1920, 1080),
    ("16:9 4K UHD (3840 x 2160)", 3840, 2160),
    ("9:16 Vertical (1080 x 1920)", 1080, 1920),
    ("1:1 Square (1080 x 1080)", 1080, 1080),
    ("4:5 Portrait (1080 x 1350)", 1080, 1350),
];

/// The items of one top-level menu.
pub fn build(name: &str, cx: &AppCtx, keymap: &Keymap, st: &MenuState) -> Vec<Node> {
    let mut b = B::new(keymap);
    let sel = &cx.selection.items;
    let has_sel = !sel.is_empty();
    let busy = cx.history.in_transaction();
    let seq = cx.sequence();
    let sel_items: Vec<_> = sel.iter().filter_map(|id| seq.item(*id)).collect();
    match name {
        "File" => {
            b.sub("New", |b| {
                b.act_l(Action::NewProject, "Project", true);
                b.act_l(Action::NewSequence, "Sequence", !busy);
                b.sep();
                b.act_l(Action::NewAdjustmentLayer, "Adjustment Layer", !busy);
            });
            b.act_l(Action::OpenProject, "Open Project...", true);
            b.sub("Open Recent", |b| {
                if st.recent.is_empty() {
                    b.todo("No Recent Projects");
                }
                for p in st.recent {
                    let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    b.cmd(name, MenuCmd::OpenRecent(p.clone()), true);
                }
                if !st.recent.is_empty() {
                    b.sep();
                    b.cmd("Clear Recent", MenuCmd::ClearRecent, true);
                }
            });
            b.act(Action::CloseSequence, cx.project.sequences.len() > 1);
            b.sep();
            b.act(Action::Save, !busy);
            b.act(Action::SaveAs, !busy);
            b.cmd("Revert to Saved", MenuCmd::RevertToSaved, cx.project_path.is_some() && cx.dirty() && !busy);
            b.cmd("Revert To...", MenuCmd::Gap(crate::gaps::Cmd::RevertTo), !busy);
            b.sep();
            b.sub("Import", |b| {
                b.act_l(Action::Import, "Media...", true);
                b.cmd("From iPhone or Camera...", MenuCmd::Dialog(crate::dialogs::Open::PhoneImport), true);
                b.cmd("From iCloud Photos...", MenuCmd::Dialog(crate::dialogs::Open::ICloudImport), true);
                b.cmd("Premiere Pro Project...", MenuCmd::Dialog(crate::dialogs::Open::Premiere), true);
                b.sep();
                b.cmd("Captions (SRT, VTT)...", MenuCmd::Xfer(Xfer::ImportCaptions), !busy);
                b.cmd("Timeline (EDL, FCPXML, Final Cut XML, OTIO)...", MenuCmd::Xfer(Xfer::ImportTimeline), !busy);
            });
            b.sub("Export", |b| {
                b.act_l(Action::PageExport, "Media...", true);
                b.sep();
                let caps = !seq.captions.is_empty();
                b.sub("Captions", |b| {
                    b.cmd("SRT...", MenuCmd::Xfer(Xfer::ExportCaptions(CaptionFormat::Srt)), caps);
                    b.cmd("WebVTT...", MenuCmd::Xfer(Xfer::ExportCaptions(CaptionFormat::Vtt)), caps);
                });
                b.sub("Timeline", |b| {
                    for f in [Format::Edl, Format::Fcpxml, Format::Xmeml, Format::Otio] {
                        b.cmd(format!("{}...", format_name(f)), MenuCmd::Xfer(Xfer::ExportTimeline(f)), true);
                    }
                });
                b.cmd("Frame as Image...", MenuCmd::Item(crate::items::Cmd::FrameAsImage), true);
            });
            b.cmd("Offload Card...", MenuCmd::Dialog(crate::dialogs::Open::OffloadCard), true);
            b.cmd("Project Manager...", MenuCmd::Dialog(crate::dialogs::Open::ProjectManager), true);
            b.sep();
            b.sub("Project Settings", |b| {
                b.head("Canvas");
                for (label, w, h) in CANVASES {
                    let cur = seq.settings.width == *w && seq.settings.height == *h;
                    b.cmd_check(*label, MenuCmd::Canvas(*w, *h), cur);
                }
            });
            b.sep();
            b.cmd("Exit", MenuCmd::Quit, true);
        }
        "Edit" => {
            let undo = cx.history.undo_label().map(|l| format!("Undo {l}")).unwrap_or_else(|| "Undo".into());
            let redo = cx.history.redo_label().map(|l| format!("Redo {l}")).unwrap_or_else(|| "Redo".into());
            b.act_l(Action::Undo, undo, cx.history.can_undo() && !busy);
            b.act_l(Action::Redo, redo, cx.history.can_redo() && !busy);
            b.sep();
            b.act(Action::Cut, has_sel);
            b.act(Action::Copy, has_sel);
            b.act(Action::Paste, !cx.clipboard.items.is_empty());
            b.act(Action::PasteInsert, !cx.clipboard.items.is_empty());
            b.act(Action::PasteAttributes, has_sel && cx.attributes_from.is_some());
            b.sep();
            b.act(Action::Delete, has_sel || cx.selection.marker.is_some() || cx.selection.transition.is_some());
            b.act(Action::RippleDelete, has_sel);
            b.act(Action::Duplicate, has_sel);
            b.sep();
            b.act(Action::SelectAll, true);
            b.act(Action::DeselectAll, has_sel);
            b.sep();
            b.sub("Smart", |b| {
                for (label, a, sep_after) in crate::creative::menu_edit() {
                    b.cmd(label, MenuCmd::Creative(a), true);
                    if sep_after {
                        b.sep();
                    }
                }
            });
            b.sep();
            b.act(Action::ShortcutEditor, true);
            b.cmd("Preferences...", MenuCmd::Item(crate::items::Cmd::Preferences), !busy);
        }
        "Clip" => {
            b.act(Action::SpeedDuration, has_sel);
            let all_on = has_sel && sel_items.iter().all(|i| i.enabled);
            let keys = keymap.text(Action::ToggleEnable);
            b.push("Enable", has_sel.then_some(MenuCmd::Act(Action::ToggleEnable)), keys, Some(all_on));
            b.sep();
            let linked = sel_items.iter().any(|i| i.link.is_some());
            b.act_l(Action::LinkUnlink, if linked { "Unlink" } else { "Link" }, has_sel);
            let grouped = sel_items.iter().any(|i| i.group.is_some());
            b.act(Action::Group, sel.len() > 1);
            b.act(Action::Ungroup, grouped);
            b.act(Action::Nest, has_sel);
            let nested = sel_items.iter().any(|i| matches!(i.kind, razor_core::ItemKind::Nested { .. }));
            b.act(Action::OpenNested, nested);
            let ranged = matches!(cx.source, Some((_, Some(i), Some(o))) if o > i);
            b.cmd("Make Subclip", MenuCmd::MakeSubclip, ranged);
            b.sep();
            b.cmd("Audio Channels...", MenuCmd::Item(crate::items::Cmd::AudioChannels), has_sel && !busy);
            let (pics, fitted, differs) = crate::items::frame_size_state(cx);
            b.push("Scale to Frame Size", (pics && !busy).then_some(MenuCmd::Item(crate::items::Cmd::ScaleToFrame(!fitted))), String::new(), Some(fitted));
            b.cmd("Set to Frame Size", MenuCmd::Item(crate::items::Cmd::SetToFrame), differs && !busy);
            b.cmd("Rename...", MenuCmd::Item(crate::items::Cmd::Rename), !busy);
            b.sub("Label", |b| {
                for l in theme::LABELS {
                    let on = has_sel && sel_items.iter().all(|i| i.label == l);
                    let name = format!("{l:?}");
                    b.v.push(Node::Item(Item { label: name, cmd: has_sel.then_some(MenuCmd::SetLabel(l)), keys: String::new(), check: Some(on), swatch: theme::label_color(l) }));
                }
            });
            b.sep();
            b.act(Action::Insert, cx.source.is_some());
            b.act(Action::Overwrite, cx.source.is_some());
            b.act(Action::AppendEdit, cx.source.is_some());
            b.sub("Replace With Clip", |b| {
                b.act_l(Action::ReplaceEdit, "From Source Monitor", has_sel && cx.source.is_some());
            });
            b.sub("Video Options", |b| {
                let holds = !seq.tracks().all(|t| t.items.is_empty());
                b.act(Action::AddFrameHold, holds);
                b.act(Action::InsertFrameHold, holds);
            });
            b.sep();
            b.act(Action::NudgeLeft, has_sel);
            b.act(Action::NudgeRight, has_sel);
            b.sep();
            for (label, a, on) in crate::creative::menu_clip(cx) {
                b.cmd(label, MenuCmd::Creative(a), on);
            }
        }
        "Sequence" => {
            b.act_l(Action::NewSequence, "New Sequence", !busy);
            b.sep();
            b.sub("Sequence Settings", |b| {
                b.head("Canvas");
                for (label, w, h) in CANVASES {
                    let cur = seq.settings.width == *w && seq.settings.height == *h;
                    b.cmd_check(*label, MenuCmd::Canvas(*w, *h), cur);
                }
            });
            b.sub("Open Sequence", |b| {
                for s in &cx.project.sequences {
                    b.cmd_check(s.name.clone(), MenuCmd::OpenSequence(s.id), s.id == cx.seq);
                }
            });
            b.cmd("Render Previews", MenuCmd::Item(crate::items::Cmd::RenderPreviews), true);
            b.cmd("Delete Render Files", MenuCmd::Item(crate::items::Cmd::DeleteRenderFiles), true);
            b.sep();
            b.act(Action::SplitAtPlayhead, true);
            b.act(Action::SplitAllTracks, true);
            b.sub("Add Transition", |b| {
                b.act_l(Action::DefaultTransition, "Video Transition", true);
                b.act_l(Action::DefaultAudioTransition, "Audio Transition", true);
            });
            b.sep();
            b.act(Action::Lift, true);
            b.act(Action::Extract, true);
            b.act_l(Action::CloseGaps, "Close Gaps", true);
            b.act_l(Action::RippleTrimPrev, "Ripple Trim Previous Edit", true);
            b.act_l(Action::RippleTrimNext, "Ripple Trim Next Edit", true);
            b.sep();
            b.check(Action::ToggleSnap, "Snap", st.snapping);
            b.check(Action::ToggleLinked, "Linked Selection", st.linked);
            b.sep();
            b.cmd("Add Video Track", MenuCmd::AddTrack(TrackKind::Video), !busy);
            b.cmd("Add Audio Track", MenuCmd::AddTrack(TrackKind::Audio), !busy);
            for (label, a, on) in crate::creative::menu_sequence(cx) {
                b.cmd(label, MenuCmd::Creative(a), on);
            }
            b.sub("Delete Track", |b| {
                for t in seq.tracks() {
                    let n = t.items.len();
                    let label = if n == 0 { format!("{} (empty)", t.name) } else { format!("{} ({})", t.name, crate::dialogs::phone::plural(n, "clip")) };
                    b.cmd(label, MenuCmd::DeleteTrack(t.id), !busy && !t.locked);
                }
            });
        }
        "Marker" => {
            b.act(Action::MarkIn, true);
            b.act(Action::MarkOut, true);
            b.act(Action::MarkClip, true);
            b.sep();
            b.act(Action::ClearIn, true);
            b.act(Action::ClearOut, true);
            b.act(Action::ClearInOut, true);
            b.sep();
            b.act(Action::GoToIn, true);
            b.act(Action::GoToOut, true);
            b.sep();
            b.act(Action::AddMarker, true);
            b.act(Action::NextMarker, true);
            b.act(Action::PrevMarker, true);
            b.act(Action::ClearMarker, true);
            b.sep();
            b.cmd("Markers Panel", MenuCmd::ShowPanel(pages::MARKERS.into()), true);
        }
        "Titles" => {
            b.act_l(Action::AddTitle, "New Title", true);
            b.cmd("Templates...", MenuCmd::ShowPanel(crate::creative::TEMPLATES.into()), true);
            b.sub("Shapes", |b| {
                b.cmd("Rectangle", MenuCmd::AddShape(ShapeChoice::Rectangle), true);
                b.cmd("Ellipse", MenuCmd::AddShape(ShapeChoice::Ellipse), true);
                b.cmd("Line", MenuCmd::AddShape(ShapeChoice::Line), true);
            });
            b.sep();
            b.cmd("Color Matte", MenuCmd::AddColorMatte, true);
            b.cmd("Adjustment Layer", MenuCmd::AddAdjustmentLayer, true);
            b.sep();
            b.cmd("Captions", MenuCmd::ShowPanel(pages::CAPTIONS.into()), true);
            b.cmd("Auto Captions...", MenuCmd::Item(crate::items::Cmd::AutoCaptions), !busy);
        }
        "Color" => {
            b.act_l(Action::PageColor, "Color Page", st.page != Page::Color);
            b.sep();
            b.cmd("Color", MenuCmd::ShowPanel(pages::COLOR.into()), true);
            b.cmd("Wheels", MenuCmd::ShowPanel("Wheels".into()), true);
            b.cmd("Curves", MenuCmd::ShowPanel("Curves".into()), true);
            b.cmd("Scopes", MenuCmd::ShowPanel(pages::SCOPES.into()), true);
            b.sep();
            b.cmd("Auto Color", MenuCmd::Gap(crate::gaps::Cmd::AutoColor), !busy);
            b.cmd("Match Color...", MenuCmd::ShowPanel(pages::COLOR.into()), true);
            b.cmd("Match All Clips to This One", MenuCmd::Gap(crate::gaps::Cmd::MatchAll), !busy);
            b.cmd("Apply LUT...", MenuCmd::AddEffect { kind: "razor.color.lut", panel: pages::COLOR }, !busy);
        }
        "Audio" => {
            b.act_l(Action::PageAudio, "Audio Page", st.page != Page::Audio);
            b.cmd("Audio Mixer", MenuCmd::ShowPanel(pages::MIXER.into()), true);
            b.sep();
            b.cmd("Normalize...", MenuCmd::Item(crate::items::Cmd::Normalize), !busy);
            b.cmd("Auto Duck...", MenuCmd::Gap(crate::gaps::Cmd::AutoDuck), !busy);
            b.cmd("Enhance Speech", MenuCmd::AddEffect { kind: "razor.audio.enhance_speech", panel: pages::INSPECTOR }, !busy);
            b.sep();
            b.act_l(Action::DefaultAudioTransition, "Apply Audio Transition", true);
            b.cmd("Record Voiceover...", MenuCmd::Gap(crate::gaps::Cmd::RecordVoiceover), !busy);
        }
        "View" => {
            b.act(Action::ZoomIn, true);
            b.act(Action::ZoomOut, true);
            b.act(Action::ZoomFit, true);
            b.sep();
            b.check(Action::ToggleSafeMargins, "Safe Margins", st.safe_margins);
            b.check(Action::ToggleLoop, "Loop Playback", st.loop_playback);
            b.cmd_check("Show Waveforms", MenuCmd::Item(crate::items::Cmd::ToggleWaveforms), st.waveforms);
            b.cmd_check("Show Thumbnails", MenuCmd::Item(crate::items::Cmd::ToggleThumbnails), st.thumbnails);
            b.sep();
            b.sub("Developer", |b| {
                b.cmd_check("Show Frame Times", MenuCmd::ToggleFrameTimes, st.frame_times);
            });
        }
        "Window" => {
            b.sub("Workspaces", |b| {
                use crate::gaps::{workspaces::DEFAULT, Cmd};
                b.cmd_check(DEFAULT, MenuCmd::Gap(Cmd::Workspace(DEFAULT.into())), st.workspace == DEFAULT);
                for n in st.workspaces {
                    b.cmd_check(n.clone(), MenuCmd::Gap(Cmd::Workspace(n.clone())), st.workspace == n);
                }
                b.sep();
                b.cmd("Save As Workspace...", MenuCmd::Gap(Cmd::WorkspaceSaveAs), true);
                b.cmd("Reset Workspace", MenuCmd::Gap(Cmd::WorkspaceReset), true);
                b.sub("Delete Workspace", |b| {
                    if st.workspaces.is_empty() {
                        b.todo("No Saved Workspaces");
                    }
                    for n in st.workspaces {
                        b.cmd(n.clone(), MenuCmd::Gap(Cmd::WorkspaceDelete(n.clone())), true);
                    }
                });
            });
            b.sub("Pages", |b| {
                for p in Page::ALL {
                    let keys = keymap.text(p.action());
                    b.push(p.label(), Some(MenuCmd::Act(p.action())), keys, Some(p == st.page));
                }
            });
            b.sep();
            b.head("Panels");
            for (name, open) in st.panels {
                b.cmd_check(name.clone(), MenuCmd::ShowPanel(name.clone()), *open);
            }
            b.sep();
            b.cmd("Reset Layout", MenuCmd::ResetLayout, true);
            b.check(Action::ToggleFullscreen, "Full Screen", st.fullscreen);
            b.act(Action::MaximizePanel, true);
            b.check(Action::ToggleSecondWindow, "Second Window", st.second_window);
        }
        "Help" => {
            b.act(Action::ShortcutEditor, true);
            b.cmd("User Guide", MenuCmd::UserGuide, true);
            b.sep();
            b.cmd("About Razor", MenuCmd::About, true);
        }
        _ => {}
    }
    b.v
}

// ---- painting ------------------------------------------------------------------------------

const ROW_H: f32 = 24.0;
const PAD_X: f32 = 8.0;
const CHECK_W: f32 = 20.0;
const KEY_GAP: f32 = 32.0;
const ARROW_W: f32 = 14.0;
const MIN_W: f32 = 190.0;
const SEP_H: f32 = 9.0;
const HEAD_H: f32 = 22.0;
const BAR_PAD_X: f32 = 9.0;
const BAR_H: f32 = 22.0;

fn font() -> egui::FontId {
    theme::body(12.0)
}

fn hilite() -> Color32 {
    theme::BG_ACTIVE
}

/// The checkmark comes from the icon atlas (a drawn stroke if the atlas is missing).
fn paint_check(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    if crate::icons::draw(p, Rect::from_center_size(c, vec2(16.0, 16.0)), "check", color) {
        return;
    }
    let pts = vec![c + vec2(-3.5, 0.2), c + vec2(-1.0, 2.8), c + vec2(3.8, -2.8)];
    p.add(Shape::line(pts, Stroke::new(1.6, color)));
}

fn paint_arrow(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let pts = vec![c + vec2(-1.5, -3.5), c + vec2(2.0, 0.0), c + vec2(-1.5, 3.5)];
    p.add(Shape::line(pts, Stroke::new(1.4, color)));
}

/// Width of the check column: only menus with a check or a swatch reserve it, so plain menus
/// don't carry an empty gutter.
fn gutter(nodes: &[Node]) -> f32 {
    let any = nodes.iter().any(|n| matches!(n, Node::Item(i) if i.check.is_some() || i.swatch.is_some()));
    if any { CHECK_W } else { 0.0 }
}

/// Width of a list of nodes: widest label plus the widest shortcut, so every shortcut in a
/// menu starts in one column.
fn measure(ui: &Ui, nodes: &[Node]) -> f32 {
    let p = ui.painter();
    let (mut lw, mut kw, mut sub) = (0.0f32, 0.0f32, false);
    for n in nodes {
        match n {
            Node::Item(i) => {
                lw = lw.max(p.layout_no_wrap(i.label.clone(), font(), Color32::WHITE).size().x);
                if !i.keys.is_empty() {
                    kw = kw.max(p.layout_no_wrap(i.keys.clone(), font(), Color32::WHITE).size().x);
                }
            }
            Node::Sub { label, .. } => {
                lw = lw.max(p.layout_no_wrap(label.clone(), font(), Color32::WHITE).size().x);
                sub = true;
            }
            Node::Head(s) => lw = lw.max(p.layout_no_wrap(s.clone(), theme::medium(11.0), Color32::WHITE).size().x),
            Node::Sep => {}
        }
    }
    let right = if kw > 0.0 { KEY_GAP + kw } else if sub { KEY_GAP } else { 12.0 };
    (PAD_X + gutter(nodes) + lw + right + if sub { ARROW_W } else { 0.0 } + PAD_X).ceil().max(MIN_W)
}

struct RowLook<'a> {
    label: &'a str,
    keys: &'a str,
    check: Option<bool>,
    swatch: Option<Color32>,
    enabled: bool,
    arrow: bool,
    lit: bool,
    path: Option<&'a str>,
    gutter: f32,
}

fn paint_row(ui: &Ui, rect: Rect, r: &RowLook) {
    let p = ui.painter();
    if r.lit {
        p.rect_filled(rect, CornerRadius::same(4), hilite());
    }
    let (fg, faint) = if r.enabled { (theme::TEXT, theme::TEXT_FAINT) } else { (theme::TEXT_DISABLED, theme::TEXT_DISABLED) };
    let cy = rect.center().y;
    let cc = pos2(rect.left() + PAD_X + CHECK_W / 2.0 - 2.0, cy);
    if let Some(sw) = r.swatch {
        p.circle_filled(cc, 4.5, if r.enabled { sw } else { theme::alpha(sw, 0.35) });
        if r.check == Some(true) {
            p.circle_stroke(cc, 7.0, Stroke::new(1.2, fg));
        }
    } else if r.check == Some(true) {
        paint_check(p, cc, if r.enabled { theme::ACCENT } else { faint });
    }
    let x = rect.left() + PAD_X + r.gutter;
    let g = p.layout_no_wrap(r.label.to_string(), font(), fg);
    let lw = g.size().x;
    p.galley(pos2(x, cy - g.size().y / 2.0), g, fg);
    if let Some(path) = r.path {
        let g = p.layout_no_wrap(path.to_string(), theme::body(11.0), faint);
        p.with_clip_rect(rect).galley(pos2(x + lw + 8.0, cy - g.size().y / 2.0), g, faint);
    }
    if r.arrow {
        paint_arrow(p, pos2(rect.right() - PAD_X - 4.0, cy), if r.enabled { theme::TEXT_DIM } else { faint });
    } else if !r.keys.is_empty() {
        p.text(pos2(rect.right() - PAD_X, cy), Align2::RIGHT_CENTER, r.keys, font(), faint);
    }
}

fn any_enabled(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| match n {
        Node::Item(i) => i.cmd.is_some(),
        Node::Sub { kids, .. } => any_enabled(kids),
        _ => false,
    })
}

/// Paint a list of nodes as menu rows. Picks go to `out`.
fn show_nodes(ui: &mut Ui, nodes: &[Node], out: &mut Vec<MenuCmd>) {
    show_nodes_w(ui, nodes, out, 0.0);
}

fn show_nodes_w(ui: &mut Ui, nodes: &[Node], out: &mut Vec<MenuCmd>, min_w: f32) {
    let w = measure(ui, nodes).max(min_w);
    let gut = gutter(nodes);
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    ui.set_min_width(w);
    for n in nodes {
        match n {
            Node::Item(i) => {
                let enabled = i.cmd.is_some();
                let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), if enabled { Sense::click() } else { Sense::hover() });
                let lit = enabled && (resp.hovered() || resp.has_focus());
                paint_row(ui, rect, &RowLook { label: &i.label, keys: &i.keys, check: i.check, swatch: i.swatch, enabled, arrow: false, lit, path: None, gutter: gut });
                if resp.clicked() {
                    if let Some(c) = &i.cmd {
                        out.push(c.clone());
                    }
                    ui.close();
                }
            }
            Node::Sub { label, kids } => {
                let enabled = any_enabled(kids);
                let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), if enabled { Sense::click() } else { Sense::hover() });
                let open = EguiMenuState::from_ui(ui, |s, _| s.open_item == Some(SubMenu::id_from_widget_id(resp.id)));
                let lit = enabled && (open || resp.hovered() || resp.has_focus());
                paint_row(ui, rect, &RowLook { label, keys: "", check: None, swatch: None, enabled, arrow: true, lit, path: None, gutter: gut });
                if enabled {
                    SubMenu::new().show(ui, &resp, |ui| show_nodes(ui, kids, out));
                }
            }
            Node::Sep => {
                let (rect, _) = ui.allocate_exact_size(vec2(w, SEP_H), Sense::hover());
                ui.painter().hline(rect.x_range().shrink(4.0), rect.center().y.round() + 0.5, Stroke::new(1.0, theme::LINE_SOFT));
            }
            Node::Head(s) => {
                let (rect, _) = ui.allocate_exact_size(vec2(w, HEAD_H), Sense::hover());
                ui.painter().text(pos2(rect.left() + PAD_X + gut, rect.center().y + 1.0), Align2::LEFT_CENTER, s, theme::medium(11.0), theme::TEXT_FAINT);
            }
        }
    }
}

// ---- Help search ---------------------------------------------------------------------------

pub struct Hit {
    pub path: String,
    pub item: Item,
    score: u32,
}

fn flatten(nodes: &[Node], path: &str, out: &mut Vec<(String, Item)>) {
    for n in nodes {
        match n {
            Node::Item(i) => out.push((path.to_string(), i.clone())),
            Node::Sub { label, kids } => flatten(kids, &format!("{path} \u{203A} {label}"), out),
            _ => {}
        }
    }
}

/// Every menu item, then every keyboard command no menu shows, ranked against `query`.
pub fn search(query: &str, cx: &AppCtx, keymap: &Keymap, st: &MenuState) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut all = Vec::new();
    for m in MENUS {
        flatten(&build(m, cx, keymap, st), m, &mut all);
    }
    let shown: Vec<Action> = all.iter().filter_map(|(_, i)| if let Some(MenuCmd::Act(a)) = i.cmd { Some(a) } else { None }).collect();
    for a in Action::ALL {
        if !shown.contains(a) && !all.iter().any(|(_, i)| i.label == a.label()) {
            all.push((a.group().to_string(), Item { label: a.label().to_string(), cmd: Some(MenuCmd::Act(*a)), keys: keymap.text(*a), check: None, swatch: None }));
        }
    }
    let terms: Vec<&str> = q.split_whitespace().collect();
    let mut hits: Vec<Hit> = all
        .into_iter()
        .filter_map(|(path, item)| {
            let l = item.label.to_lowercase();
            let hay = format!("{l} {}", path.to_lowercase());
            if !terms.iter().all(|t| hay.contains(t)) {
                return None;
            }
            let score = if l.starts_with(&q) {
                0
            } else if l.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(terms[0])) {
                1
            } else if l.contains(&q) {
                2
            } else {
                3
            };
            Some(Hit { path, item, score })
        })
        .collect();
    hits.sort_by_key(|h| (h.score, h.item.cmd.is_none()));
    hits.dedup_by(|a, b| a.item.label == b.item.label && a.item.cmd == b.item.cmd);
    hits.truncate(12);
    hits
}

const SEARCH_ID: &str = "razor-help-search";

#[derive(Clone, Default)]
struct SearchState {
    query: String,
    sel: usize,
    focus: bool,
}

fn help_menu(ui: &mut Ui, cx: &AppCtx, keymap: &Keymap, st: &MenuState, out: &mut Vec<MenuCmd>, just_opened: bool) {
    let id = Id::unique(SEARCH_ID);
    let mut s: SearchState = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    if just_opened {
        s.focus = true;
        s.sel = 0;
    }
    let w = 340.0;
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    ui.set_min_width(w);

    // The search field.
    let hits = search(&s.query, cx, keymap, st);
    if !hits.is_empty() {
        let n = hits.len();
        let (down, up) = ui.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, Key::ArrowDown), i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)));
        if down {
            s.sel = (s.sel + 1) % n;
        }
        if up {
            s.sel = (s.sel + n - 1) % n;
        }
        s.sel = s.sel.min(n - 1);
        // Land on something that can run.
        if hits[s.sel].item.cmd.is_none() {
            let step = if up { n - 1 } else { 1 };
            if let Some(k) = (1..n).map(|d| (s.sel + d * step) % n).find(|k| hits[*k].item.cmd.is_some()) {
                s.sel = k;
            }
        }
    }
    let enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
    let (field, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
    let inner = field.shrink2(vec2(2.0, 2.0));
    ui.painter().rect(inner, CornerRadius::same(4), theme::BG0, Stroke::new(1.0, if s.focus || !s.query.is_empty() { theme::alpha(theme::ACCENT, 0.7) } else { theme::LINE }), egui::StrokeKind::Inside);
    let c = pos2(inner.left() + 13.0, inner.center().y - 1.0);
    ui.painter().circle_stroke(c, 4.5, Stroke::new(1.4, theme::TEXT_FAINT));
    ui.painter().line_segment([c + vec2(3.3, 3.3), c + vec2(6.5, 6.5)], Stroke::new(1.6, theme::TEXT_FAINT));
    let te_rect = Rect::from_min_max(pos2(inner.left() + 26.0, inner.top() + 1.0), pos2(inner.right() - 6.0, inner.bottom() - 1.0));
    let te = egui::TextEdit::singleline(&mut s.query).id(id.with("field")).frame(egui::Frame::NONE).hint_text("Search menus and commands").font(font()).align(Align2::LEFT_CENTER).desired_width(te_rect.width());
    let r = ui.put(te_rect, te);
    if s.focus {
        r.request_focus();
        s.focus = false;
    }
    if r.changed() {
        s.sel = 0;
    }

    if !s.query.trim().is_empty() {
        ui.add_space(4.0);
        if hits.is_empty() {
            let (rect, _) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::hover());
            ui.painter().text(pos2(rect.left() + PAD_X, rect.center().y), Align2::LEFT_CENTER, "No matches", font(), theme::TEXT_FAINT);
        }
        let hgut = if hits.iter().any(|h| h.item.check.is_some() || h.item.swatch.is_some()) { CHECK_W } else { 0.0 };
        for (k, h) in hits.iter().enumerate() {
            let enabled = h.item.cmd.is_some();
            let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click());
            if resp.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                s.sel = k;
            }
            let lit = k == s.sel && enabled;
            paint_row(ui, rect, &RowLook { label: &h.item.label, keys: &h.item.keys, check: h.item.check, swatch: h.item.swatch, enabled, arrow: false, lit, path: Some(&h.path), gutter: hgut });
            let run = resp.clicked() || (enter && lit);
            if run && enabled {
                if let Some(c) = &h.item.cmd {
                    out.push(c.clone());
                }
                s.query.clear();
                ui.close();
            }
        }
    }
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, SEP_H), Sense::hover());
    ui.painter().hline(rect.x_range().shrink(4.0), rect.center().y.round() + 0.5, Stroke::new(1.0, theme::LINE_SOFT));
    ui.data_mut(|d| d.insert_temp(id, s));
    show_nodes_w(ui, &build("Help", cx, keymap, st), out, w);
}

// ---- the bar -------------------------------------------------------------------------------

const OPEN_REQ: &str = "razor-menu-open-request";
const BAR_OPEN: &str = "razor-menubar-open";

/// Open a top-level menu from outside the bar (F1, screenshots). "Help" focuses the search.
pub fn request_open(ctx: &egui::Context, menu: &str) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(OPEN_REQ), menu.to_string()));
}

/// Put text in the Help search box (screenshots).
pub fn set_search(ctx: &egui::Context, q: &str) {
    let id = Id::unique(SEARCH_ID);
    ctx.data_mut(|d| {
        let mut s: SearchState = d.get_temp(id).unwrap_or_default();
        s.query = q.to_string();
        d.insert_temp(id, s);
    });
}

/// The app mark, drawn from the real icon art (20 px master at 1x, 40 px at 2x).
fn logo(ui: &mut Ui) {
    let ppp = ui.ctx().pixels_per_point();
    let id = Id::unique("razor-menubar-logo");
    let tex: Option<TextureHandle> = ui.data(|d| d.get_temp(id));
    let tex = tex.or_else(|| {
        let png: &[u8] = if ppp > 1.5 { include_bytes!("../../../../assets/app/razor-40.png") } else { include_bytes!("../../../../assets/app/razor-20.png") };
        let img = eframe::icon_data::from_png_bytes(png).ok()?;
        let c = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.rgba);
        let t = ui.ctx().load_texture("razor-menubar-logo", c, egui::TextureOptions::LINEAR);
        ui.data_mut(|d| d.insert_temp(id, t.clone()));
        Some(t)
    });
    let (r, resp) = ui.allocate_exact_size(vec2(28.0, BAR_H), Sense::hover());
    if let Some(t) = tex {
        let side = 20.0;
        let min = r.center() - vec2(side, side) / 2.0;
        let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        ui.painter().image(t.id(), Rect::from_min_size(min, vec2(side, side)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
    resp.on_hover_text("Razor");
}

/// The bar: the mark, then each menu. `bar_bottom` is the bottom edge of the bar, where menus
/// open.
pub fn menu_bar(ui: &mut Ui, cx: &AppCtx, keymap: &Keymap, st: &MenuState, bar_bottom: f32) -> Vec<MenuCmd> {
    let mut out = Vec::new();
    let ctx = ui.ctx().clone();
    ui.spacing_mut().item_spacing.x = 0.0;
    logo(ui);
    ui.add_space(2.0);
    let req: Option<String> = ctx.data_mut(|d| d.remove_temp(Id::unique(OPEN_REQ)));
    let bar_key = Id::unique(BAR_OPEN);
    let bar_open: Option<Id> = ctx.data(|d| d.get_temp(bar_key));
    for name in MENUS {
        let g = ui.painter().layout_no_wrap(name.to_string(), font(), theme::TEXT);
        let size = vec2((g.size().x + 2.0 * BAR_PAD_X).round(), BAR_H);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let bid = Id::unique(("razor-menubar", *name));
        let resp = ui.interact(rect, bid, Sense::click());
        let pid = bid.with("popup");
        let was_open = Popup::is_id_open(&ctx, pid);
        let mut pop = Popup::menu(&resp).id(pid).close_behavior(PopupCloseBehavior::CloseOnClickOutside).gap(bar_bottom - rect.bottom() + 1.0);
        let switch = resp.hovered() && !resp.clicked() && bar_open.is_some_and(|o| o != pid && Popup::is_id_open(&ctx, o));
        if switch || req.as_deref() == Some(*name) {
            pop = pop.open_memory(Some(egui::SetOpenCommand::Bool(true)));
        }
        let shown = pop
            .show(|ui| {
                if *name == "Help" {
                    help_menu(ui, cx, keymap, st, &mut out, !was_open);
                } else {
                    show_nodes(ui, &build(name, cx, keymap, st), &mut out);
                }
            })
            .is_some();
        if shown {
            ctx.data_mut(|d| d.insert_temp(bar_key, pid));
        }
        let p = ui.painter();
        if shown {
            p.rect_filled(rect, CornerRadius::same(4), hilite());
        } else if resp.hovered() {
            p.rect_filled(rect, CornerRadius::same(4), theme::BG3);
        }
        let c = if shown || resp.hovered() { theme::TEXT } else { theme::TEXT_DIM };
        let pos = pos2(rect.left() + BAR_PAD_X, rect.center().y - g.size().y / 2.0);
        p.galley(pos, g, c);
    }
    out
}

/// The project name in the middle of the menu bar, with an unsaved dot.
/// The project name centered in the bar, moved right of the menus (`menus_right`) when the
/// window is narrow, and left out when there's no room for it at all.
pub fn title(ui: &Ui, rect: Rect, cx: &AppCtx, menus_right: f32) {
    let p = ui.painter();
    let name = cx.display_name();
    let g = p.layout_no_wrap(name, theme::medium(12.0), theme::TEXT_DIM);
    let w = g.size().x;
    let mut pos = rect.center() - g.size() / 2.0;
    pos.x = pos.x.max(menus_right + 16.0);
    if pos.x + w + 16.0 > rect.right() {
        return;
    }
    p.galley(pos, g, theme::TEXT_DIM);
    if cx.dirty() {
        p.circle_filled(pos2(pos.x + w + 9.0, rect.center().y), 3.0, theme::ACCENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::Project;

    fn st<'a>(panels: &'a [(String, bool)]) -> MenuState<'a> {
        MenuState { recent: &[], panels, page: Page::Edit, snapping: true, linked: true, waveforms: true, thumbnails: true, safe_margins: false, loop_playback: false, fullscreen: false, frame_times: false, second_window: false, workspaces: &[], workspace: "Default" }
    }

    #[test]
    fn every_menu_has_items() {
        let cx = AppCtx::new(Project::new("t"));
        let km = Keymap::default();
        let panels = vec![("Timeline".to_string(), true)];
        for m in MENUS {
            assert!(!build(m, &cx, &km, &st(&panels)).is_empty(), "{m} is empty");
        }
    }

    /// Merged branches each added menu entries; none may show up twice in one menu.
    #[test]
    fn no_menu_lists_an_item_twice() {
        fn walk(path: &str, nodes: &[Node]) {
            let mut seen = std::collections::HashSet::new();
            for n in nodes {
                match n {
                    Node::Item(i) => assert!(seen.insert(i.label.clone()), "{path} lists \"{}\" twice", i.label),
                    Node::Sub { label, kids } => {
                        assert!(seen.insert(label.clone()), "{path} lists \"{label}\" twice");
                        walk(&format!("{path} > {label}"), kids);
                    }
                    _ => {}
                }
            }
        }
        let cx = AppCtx::new(Project::new("t"));
        let km = Keymap::default();
        let panels: Vec<(String, bool)> = crate::panels::all().iter().map(|p| (p.title().to_string(), false)).collect();
        for m in MENUS {
            walk(m, &build(m, &cx, &km, &st(&panels)));
        }
    }

    #[test]
    fn search_finds_menu_items_and_commands() {
        let cx = AppCtx::new(Project::new("t"));
        let km = Keymap::default();
        let panels = vec![];
        let hits = search("label", &cx, &km, &st(&panels));
        assert!(hits.iter().any(|h| h.path.contains("Clip")), "Clip > Label items show");
        let hits = search("play", &cx, &km, &st(&panels));
        assert!(hits.iter().any(|h| h.item.cmd == Some(MenuCmd::Act(Action::PlayPause))), "keyboard-only commands show");
        let hits = search("new proj", &cx, &km, &st(&panels));
        // File > New > Project.
        assert_eq!(hits.first().and_then(|h| h.item.cmd.clone()), Some(MenuCmd::Act(Action::NewProject)));
        let hits = search("adjustment", &cx, &km, &st(&panels));
        assert!(hits.iter().any(|h| h.item.cmd == Some(MenuCmd::Act(Action::NewAdjustmentLayer))), "File > New > Adjustment Layer shows");
        assert!(search("   ", &cx, &km, &st(&panels)).is_empty());
    }
}
