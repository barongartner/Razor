//! Ask AI: the chat with Claude. Streams the reply as it arrives, lists each tool call on one
//! line (click to see the arguments and result), Enter sends and Shift+Enter makes a new
//! line, Stop kills the run (its edits roll back), and "Undo AI turn" takes back the last
//! turn's edits as one step. The runner itself is razor-ai behind the `AiChat` hook.

use super::hooks::{AI_UNDO_PREFIX, AiEvent};
use super::style::{self, Icon};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use eframe::egui::{self, Color32, Id, Rect, Sense, Ui, pos2, vec2};

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    User(String),
    Assistant(String),
    Tool { id: String, summary: String, detail: String, result: Option<(bool, String)>, open: bool },
    Error(String),
    Note(String),
}

#[derive(Default)]
pub struct AskAi {
    entries: Vec<Entry>,
    input: String,
    events: Vec<AiEvent>,
    focus_input: bool,
}

/// Fold runner events into the transcript.
pub fn apply_events(entries: &mut Vec<Entry>, events: &mut Vec<AiEvent>) {
    for ev in events.drain(..) {
        match ev {
            AiEvent::UserText(t) => entries.push(Entry::User(t)),
            AiEvent::TextDelta(t) => match entries.last_mut() {
                Some(Entry::Assistant(s)) => s.push_str(&t),
                _ => entries.push(Entry::Assistant(t)),
            },
            AiEvent::ToolCall { id, summary, detail } => entries.push(Entry::Tool { id, summary, detail, result: None, open: false }),
            AiEvent::ToolResult { id, ok, detail } => {
                if let Some(Entry::Tool { result, .. }) = entries.iter_mut().rev().find(|e| matches!(e, Entry::Tool { id: i, .. } if *i == id)) {
                    *result = Some((ok, detail));
                }
            }
            AiEvent::Done => {}
            AiEvent::Error(e) => entries.push(Entry::Error(e)),
        }
    }
}

/// Undo is safe only when the newest undo step is Claude's (nothing of yours sits on top).
pub fn can_undo_ai(cx: &AppCtx) -> bool {
    !cx.history.in_transaction() && cx.history.undo_label().map(|l| l.starts_with(AI_UNDO_PREFIX)).unwrap_or(false)
}

impl Panel for AskAi {
    fn title(&self) -> &str {
        "Ask AI"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        if let Some(ai) = cx.panels.hooks.ai.as_mut() {
            ai.poll(&mut self.events);
            if !self.events.is_empty() {
                apply_events(&mut self.entries, &mut self.events);
            }
            if ai.running() {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        let connected = cx.panels.hooks.ai.is_some();
        let running = cx.panels.hooks.ai.as_ref().map(|a| a.running()).unwrap_or(false);
        let mut send: Option<String> = None;
        let mut stop = false;
        let mut undo = false;
        let mut new_session = false;

        // Header: model, session, state.
        style::toolbar(ui, |ui| {
            let (dot, state) = match (&cx.panels.hooks.ai, running) {
                (None, _) => (style::dim(ui), "not connected".to_string()),
                (Some(_), true) => (style::ACCENT, "working".to_string()),
                (Some(_), false) => (style::GOOD, "ready".to_string()),
            };
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 4.0, dot);
            if let Some(ai) = &cx.panels.hooks.ai {
                ui.label(egui::RichText::new(ai.model()).font(style::small()).strong());
                let sess = ai.session().map(|s| format!("session {}", &s[..s.len().min(8)])).unwrap_or_else(|| "new session".into());
                ui.label(egui::RichText::new(format!("{sess}  -  {state}")).font(style::small()).color(style::dim(ui)));
            } else {
                ui.label(egui::RichText::new("Claude  -  not connected").font(style::small()).color(style::dim(ui)));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(connected && !running, |ui| {
                    if style::button(ui, "New Chat").on_hover_text("Start a fresh Claude session for this project").clicked() {
                        new_session = true;
                    }
                });
                let ok = can_undo_ai(cx) && !running;
                ui.add_enabled_ui(ok, |ui| {
                    let tip = if ok { "Take back everything Claude did in its last turn" } else { "The newest undo step isn't Claude's" };
                    if style::button(ui, "Undo AI Turn").on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
                        undo = true;
                    }
                });
            });
        });

        // Transcript.
        let input_h = 64.0;
        let list_h = (ui.available_height() - input_h - 6.0).max(60.0);
        egui::ScrollArea::vertical().id_salt("ai_chat").max_height(list_h).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if self.entries.is_empty() {
                let msg = if connected {
                    "Ask Claude to edit: \"cut the dead air\", \"make a 30 second vertical reel from the best bits\", \"add captions\", \"duck the music when I'm talking\"."
                } else {
                    "The Claude runner isn't hooked up in this build."
                };
                ui.label(egui::RichText::new(msg).font(style::small()).color(style::dim(ui)));
            }
            let w = ui.available_width();
            for (i, e) in self.entries.iter_mut().enumerate() {
                match e {
                    Entry::User(t) => {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            egui::Frame::new().fill(style::ACCENT.gamma_multiply(0.35)).corner_radius(6).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
                                ui.set_max_width(w * 0.8);
                                ui.label(egui::RichText::new(t.as_str()).font(style::body()).color(Color32::WHITE));
                            });
                        });
                    }
                    Entry::Assistant(t) => {
                        ui.label(egui::RichText::new(t.as_str()).font(style::body()));
                    }
                    Entry::Tool { summary, detail, result, open, .. } => {
                        let (r, resp) = ui.allocate_exact_size(vec2(w, 18.0), Sense::click());
                        let p = ui.painter();
                        if resp.hovered() {
                            p.rect_filled(r, 2.0, style::hover_fill(ui));
                        }
                        let (icol, mark) = match result {
                            None => (style::ACCENT, ""),
                            Some((true, _)) => (style::GOOD, ""),
                            Some((false, _)) => (style::BAD, "  failed"),
                        };
                        style::paint_icon(p, Rect::from_center_size(pos2(r.left() + 8.0, r.center().y), vec2(12.0, 12.0)), Icon::Gear, icol);
                        style::paint_icon(p, Rect::from_center_size(pos2(r.left() + 22.0, r.center().y), vec2(10.0, 10.0)), if *open { Icon::ChevronDown } else { Icon::ChevronRight }, style::dim(ui));
                        let g = p.layout_no_wrap(format!("{summary}{mark}"), egui::FontId::monospace(10.5), style::dim(ui));
                        p.with_clip_rect(r).galley(pos2(r.left() + 30.0, r.center().y - g.size().y / 2.0), g, style::dim(ui));
                        if resp.clicked() {
                            *open = !*open;
                        }
                        if *open {
                            egui::Frame::new().fill(style::well(ui)).corner_radius(3).inner_margin(6).show(ui, |ui| {
                                ui.set_width(w - 12.0);
                                ui.label(egui::RichText::new(detail.as_str()).font(egui::FontId::monospace(10.0)));
                                if let Some((_, res)) = result {
                                    ui.separator();
                                    ui.label(egui::RichText::new(res.as_str()).font(egui::FontId::monospace(10.0)).color(style::dim(ui)));
                                }
                            });
                        }
                    }
                    Entry::Error(t) => {
                        ui.label(egui::RichText::new(t.as_str()).font(style::small()).color(style::BAD));
                    }
                    Entry::Note(t) => {
                        ui.label(egui::RichText::new(t.as_str()).font(style::small()).color(style::dim(ui)));
                    }
                }
                let _ = i;
            }
            if running {
                let t = ui.input(|i| i.time);
                let dots = ".".repeat(1 + (t * 3.0) as usize % 3);
                ui.label(egui::RichText::new(format!("Claude is working{dots}")).font(style::small()).color(style::dim(ui)));
            }
        });

        // Input.
        style::rule(ui);
        ui.horizontal(|ui| {
            let id = Id::unique("ai_input");
            let has_focus = ui.memory(|m| m.has_focus(id));
            let enter = has_focus && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
            let te = egui::TextEdit::multiline(&mut self.input)
                .id(id)
                .hint_text(if connected { "Ask Claude to edit the timeline (Enter sends, Shift+Enter for a new line)" } else { "Claude not connected" })
                .font(style::body())
                .desired_rows(2)
                .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter))
                .desired_width(ui.available_width() - 40.0)
                .interactive(connected);
            let r = ui.add_sized(vec2(ui.available_width() - 40.0, input_h - 8.0), te);
            if self.focus_input {
                r.request_focus();
                self.focus_input = false;
            }
            if enter && !running && !self.input.trim().is_empty() {
                send = Some(std::mem::take(&mut self.input).trim().to_string());
                self.focus_input = true;
            }
            ui.vertical(|ui| {
                if running {
                    if style::tinted_icon_button(ui, Icon::Stop, style::BAD, "Stop (rolls back this turn's edits)").clicked() {
                        stop = true;
                    }
                } else {
                    ui.add_enabled_ui(connected && !self.input.trim().is_empty(), |ui| {
                        if style::tinted_icon_button(ui, Icon::Send, style::ACCENT, "Send (Enter)").clicked() {
                            send = Some(std::mem::take(&mut self.input).trim().to_string());
                        }
                    });
                }
            });
        });

        if let Some(ai) = cx.panels.hooks.ai.as_mut() {
            if let Some(t) = send {
                self.entries.push(Entry::User(t.clone()));
                ai.send(&t);
            }
            if stop {
                ai.stop();
                self.entries.push(Entry::Note("Stopped. This turn's edits were rolled back.".into()));
            }
            if new_session {
                ai.new_session();
                self.entries.clear();
            }
        }
        if undo && can_undo_ai(cx) {
            let label = cx.history.undo_label().unwrap_or_default().to_string();
            if cx.history.undo(&mut cx.project) {
                self.entries.push(Entry::Note(format!("Undid \"{label}\".")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::Project;

    #[test]
    fn events_stream_into_entries() {
        let mut entries = vec![Entry::User("cut the dead air".into())];
        let mut ev = vec![
            AiEvent::TextDelta("Looking at ".into()),
            AiEvent::TextDelta("the silences.".into()),
            AiEvent::ToolCall { id: "t1".into(), summary: "find_silences m3".into(), detail: "{}".into() },
            AiEvent::ToolResult { id: "t1".into(), ok: true, detail: "4 silences".into() },
            AiEvent::TextDelta("Cut 4 gaps.".into()),
            AiEvent::Done,
        ];
        apply_events(&mut entries, &mut ev);
        assert!(ev.is_empty());
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[1], Entry::Assistant("Looking at the silences.".into()));
        assert!(matches!(&entries[2], Entry::Tool { result: Some((true, r)), .. } if r == "4 silences"));
        assert_eq!(entries[3], Entry::Assistant("Cut 4 gaps.".into()));
    }

    #[test]
    fn undo_only_claudes_turn() {
        let mut cx = AppCtx::new(Project::new("t"));
        let seq = cx.seq;
        assert!(!can_undo_ai(&cx));
        cx.edit(&format!("{AI_UNDO_PREFIX}: cut the dead air"), |p| p.set_master_volume(seq, -3.0));
        assert!(can_undo_ai(&cx));
        cx.edit("Track volume", |p| p.set_master_volume(seq, -4.0));
        assert!(!can_undo_ai(&cx), "a hand edit sits on top");
    }
}
