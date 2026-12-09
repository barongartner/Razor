//! Creative tools wired into the editor: motion graphics templates (razor-templates), voiceover
//! (razor-voice), smart edits (razor-smart), auto reframe (razor-reframe), AI masks
//! (razor-segment) and Enhance Speech / Isolate Voice with audio role tagging (razor-enhance).
//!
//! How it plugs into the shell, with one-line hooks in files other sessions own:
//! - `panels()` adds the Templates, Voiceover, Smart Edits and Auto Reframe panels
//!   (`panels::all`).
//! - `menu_edit`, `menu_clip` and `menu_sequence` add menu entries (`shell/menus.rs`; the
//!   Window menu lists the panels by title); a pick comes back as `MenuCmd::Creative` and `on_menu` runs it.
//! - `tick` runs once per frame (`wire::tick`): it drives every background job (helper runs
//!   for voices, detection, mattes and AI audio) whether or not its panel is showing.
//! - `InspectorExtras` adds the template fields, the AI mask section and the AI audio state to
//!   the Inspector; `masks::monitor_overlay` takes object clicks on the program monitor.
//! - `on_import` tags new audio; `templates::drop_on_timeline` takes template drags.
//!
//! Every change goes through `AppCtx::edit`, so each action is one undo step. Heavy work runs
//! on the render helper on background threads, with progress and Cancel in the panels.

pub mod enhance;
pub mod helper;
pub mod masks;
pub mod reframe;
pub mod shot;
pub mod smart;
pub mod smart_plan;
pub mod templates;
pub mod ui;
pub mod voiceover;

use crate::ctx::AppCtx;
use crate::panel::Panel;
use eframe::egui::{self, Ui};
use razor_core::{EffectInstance, Item, ItemKind, MediaId, Stream};
use smart_plan::Op;

pub use templates::TemplateDrag;

/// Panel titles (also what `MenuCmd::ShowPanel` and the Window menu use).
pub const TEMPLATES: &str = "Templates";
pub const VOICEOVER: &str = "Voiceover";
pub const SMART: &str = "Smart Edits";
pub const REFRAME: &str = "Auto Reframe";

/// Creative state shared by panels, menus and the per-frame tick. Lives in
/// `AppCtx::panels.creative`.
#[derive(Default)]
pub struct Shared {
    pub smart: smart::State,
    pub voice: voiceover::State,
    pub reframe: reframe::State,
    pub masks: masks::State,
    pub enhance: enhance::State,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuAction {
    Smart(Op),
    ReframeSequence,
    ReframeClip,
    SelectPerson,
    SelectObject,
}

pub fn panels() -> Vec<Box<dyn Panel>> {
    vec![
        Box::new(templates::TemplatesPanel::default()),
        Box::new(voiceover::VoiceoverPanel::default()),
        Box::new(smart::SmartPanel),
        Box::new(reframe::ReframePanel::default()),
    ]
}

fn pick(ui: &mut Ui, label: &str, enabled: bool, a: MenuAction, out: &mut Option<MenuAction>) {
    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
        *out = Some(a);
        ui.close();
    }
}

/// Edit > Smart.
pub fn menu_edit(ui: &mut Ui, _cx: &AppCtx) -> Option<MenuAction> {
    let mut out = None;
    ui.menu_button("Smart", |ui| {
        for op in Op::ALL {
            pick(ui, &format!("{}...", op.label()), true, MenuAction::Smart(op), &mut out);
            if matches!(op, Op::Silences | Op::Multicam) {
                ui.separator();
            }
        }
    });
    out
}

fn selected_video_clip(cx: &AppCtx) -> Option<&Item> {
    let s = cx.sequence();
    cx.selection.items.iter().filter_map(|id| s.item(*id)).find(|i| matches!(i.kind, ItemKind::Media { stream: Stream::Video, .. }))
}

/// Clip > Auto Reframe, AI masks.
pub fn menu_clip(ui: &mut Ui, cx: &AppCtx) -> Option<MenuAction> {
    let mut out = None;
    let clip = selected_video_clip(cx).is_some();
    pick(ui, "Auto Reframe...", clip, MenuAction::ReframeClip, &mut out);
    pick(ui, "Select Person (AI Mask)", clip, MenuAction::SelectPerson, &mut out);
    pick(ui, "Select Object (AI Mask)...", clip, MenuAction::SelectObject, &mut out);
    out
}

/// Sequence > Auto Reframe.
pub fn menu_sequence(ui: &mut Ui, _cx: &AppCtx) -> Option<MenuAction> {
    let mut out = None;
    pick(ui, "Auto Reframe Sequence...", true, MenuAction::ReframeSequence, &mut out);
    out
}

/// Run a menu pick. Returns the panel to bring forward, if any.
pub fn on_menu(cx: &mut AppCtx, a: MenuAction) -> Option<&'static str> {
    match a {
        MenuAction::Smart(op) => {
            cx.panels.creative.smart.open(op);
            Some(SMART)
        }
        MenuAction::ReframeSequence => {
            cx.panels.creative.reframe.target = Some(reframe::Target::Sequence);
            Some(REFRAME)
        }
        MenuAction::ReframeClip => {
            cx.panels.creative.reframe.target = Some(reframe::Target::Clip);
            Some(REFRAME)
        }
        MenuAction::SelectPerson | MenuAction::SelectObject => {
            let Some(item) = selected_video_clip(cx).cloned() else { return None };
            let Some(effect) = masks::mask_targets(&item).last().map(|t| t.0) else {
                cx.status("That clip has no video effect to mask");
                return None;
            };
            if a == MenuAction::SelectPerson {
                masks::submit(cx, item.id, effect, razor_core::MatteKind::Person, None, razor_core::MatteRefine::suggested(razor_core::MatteKind::Person), None);
            } else {
                let at = (cx.playhead - item.start).clamp(razor_core::Time::ZERO, item.duration);
                cx.panels.creative.masks.picking = Some(masks::Picking { item: item.id, effect, at, points: Vec::new() });
            }
            Some(crate::shell::pages::INSPECTOR)
        }
    }
}

/// Once per frame: background jobs land their results.
pub fn tick(cx: &mut AppCtx, ctx: &egui::Context) {
    voiceover::tick(cx, ctx);
    reframe::tick(cx, ctx);
    masks::tick(cx, ctx);
    enhance::tick(cx, ctx);
}

/// After media lands in the bin.
pub fn on_import(cx: &mut AppCtx, ids: &[MediaId]) {
    enhance::on_import(cx, ids);
}

/// The Inspector's creative sections. It draws from a shared borrow; `apply` runs what was
/// clicked.
#[derive(Default)]
pub struct InspectorExtras {
    fields: templates::FieldEditor,
    masks: masks::MaskSection,
    retry: Option<(MediaId, String)>,
}

impl InspectorExtras {
    /// Template fields and the AI mask section for the selected item.
    pub fn item_ui(&mut self, ui: &mut Ui, cx: &AppCtx, item: &Item) {
        self.fields.ui(ui, cx, item.id);
        self.masks.ui(ui, cx, item);
    }

    /// Under an effect's header: Enhance Speech / Isolate Voice render state.
    pub fn effect_ui(&mut self, ui: &mut Ui, cx: &AppCtx, item: &Item, e: &EffectInstance) {
        if enhance::effect_status(ui, cx, item, e) {
            self.retry = item.media().map(|m| (m, e.kind.clone()));
        }
    }

    pub fn apply(&mut self, cx: &mut AppCtx) {
        self.fields.apply(cx);
        self.masks.apply(cx);
        if let Some((m, k)) = self.retry.take() {
            cx.panels.creative.enhance.retry(m, &k);
        }
    }
}
