//! Ask AI: Claude, built into Razor (named "Claude" with a capital C wherever the panel speaks of
//! it, never the lowercase CLI name). Streams
//! the reply as it arrives, lists each tool call on one line (click to see the arguments and
//! result), Enter sends and Shift+Enter makes a new line, Stop kills the run (its edits roll
//! back), and "Undo AI Edit" takes back the last reply's edits as one step. The runner itself is razor-ai behind the `AiChat` hook.

use super::hooks::{AI_UNDO_PREFIX, AiEvent};
use super::style::{self, Icon};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use crate::theme;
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

/// Screenshot runs: print the turn to stderr (reply text whole, one line per tool call and
/// result), so a scripted Ask AI check can be read from the log.
fn log_events(events: &[AiEvent]) {
    for ev in events {
        match ev {
            AiEvent::TextDelta(t) => eprint!("{t}"),
            AiEvent::UserText(t) => eprintln!("
ai: user: {t}"),
            AiEvent::ToolCall { summary, .. } => eprintln!("
ai: tool {summary}"),
            AiEvent::ToolResult { ok, detail, .. } => {
                let one: String = detail.lines().next().unwrap_or("").chars().take(160).collect();
                eprintln!("ai:   -> {}{one}", if *ok { "" } else { "ERROR " });
            }
            AiEvent::Done => eprintln!("
ai: done"),
            AiEvent::Error(e) => eprintln!("
ai: error {e}"),
        }
    }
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

/// A tool line with internal ids swapped for what you see: a clip id becomes its name, track
/// and start ("ice1 (V1 at 4.00s)"), a media id the file's name, a track id the track's name.
/// Unknown ids stay as they are.
pub fn readable_ids(summary: &str, p: &razor_core::Project, seq: razor_core::SequenceId) -> String {
    let num = |w: &str, prefix: &str| -> Option<u64> {
        let rest = w.strip_prefix(prefix)?;
        (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())).then(|| rest.parse().ok()).flatten()
    };
    // The active sequence first, then the others.
    let seqs = || p.sequence(seq).into_iter().chain(p.sequences.iter().filter(move |s| s.id != seq));
    let name = |w: &str| -> Option<String> {
        if let Some(n) = num(w, "c") {
            let id = razor_core::ItemId(n);
            for s in seqs() {
                if let (Some(it), Some(t)) = (s.item(id), s.track_of(id)) {
                    let label = if it.name.trim().is_empty() { "clip" } else { it.name.trim() };
                    return Some(format!("{label} ({} at {:.2}s)", t.name, it.start.secs()));
                }
            }
        } else if let Some(n) = num(w, "m") {
            return p.media(razor_core::MediaId(n)).map(|m| m.name.clone());
        } else if let Some(n) = num(w, "t") {
            let id = razor_core::TrackId(n);
            return seqs().find_map(|s| s.track(id)).map(|t| t.name.clone());
        }
        None
    };
    let mut out = String::with_capacity(summary.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        match name(word) {
            Some(n) => out.push_str(&n),
            None => out.push_str(word),
        }
        word.clear();
    };
    for ch in summary.chars() {
        if ch.is_ascii_alphanumeric() {
            word.push(ch);
        } else {
            flush(&mut word, &mut out);
            out.push(ch);
        }
    }
    flush(&mut word, &mut out);
    out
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
            // Tool lines name clips, media and tracks, not their internal ids ("trim c35").
            for ev in &mut self.events {
                if let AiEvent::ToolCall { summary, .. } = ev {
                    *summary = readable_ids(summary, &cx.project, cx.seq);
                }
            }
            if !self.events.is_empty() {
                if cx.script_log_ai {
                    log_events(&self.events);
                }
                apply_events(&mut self.entries, &mut self.events);
            }
            if ai.running() {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        let connected = cx.panels.hooks.ai.is_some();
        let running = cx.panels.hooks.ai.as_ref().map(|a| a.running()).unwrap_or(false);
        let mut send: Option<String> = None;
        // A screenshot script's `ask:` step, sent as if typed.
        let busy = cx.panels.hooks.ai.as_ref().map(|ai| ai.running()).unwrap_or(true);
        if !busy {
            send = cx.script_ask.take();
        }
        let mut stop = false;
        let mut undo = false;
        let mut new_session = false;

        // Header: the spark, the name, a calm state, and the chat controls. The model and
        // the conversation live in the settings popover, out of the way.
        let state = assistant_state(connected, running, &self.entries);
        // A narrow panel puts the chat controls on a row of their own.
        let narrow = ui.available_width() < 340.0;
        let mut controls = |ui: &mut Ui| {
            let resp = style::tinted_icon_button(ui, Icon::Gear, theme::TEXT_DIM, "Assistant settings");
            egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                ui.set_min_width(220.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(egui::RichText::new("Assistant").font(theme::semibold(12.0)).color(theme::TEXT));
                egui::Grid::new("ai_settings").num_columns(2).striped(false).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
                    ui.label(egui::RichText::new("Model").font(style::small()).color(theme::TEXT_FAINT));
                    let model = cx.panels.hooks.ai.as_ref().map(|a| pretty_model(a.model())).unwrap_or_else(|| "Not available".into());
                    ui.label(egui::RichText::new(model).font(style::small()).color(theme::TEXT));
                    ui.end_row();
                    ui.label(egui::RichText::new("Conversation").font(style::small()).color(theme::TEXT_FAINT));
                    let conv = match cx.panels.hooks.ai.as_ref().and_then(|a| a.session()) {
                        Some(s) => format!("#{}", &s[..s.len().min(8)]),
                        None => "New".into(),
                    };
                    ui.label(egui::RichText::new(conv).font(style::small()).color(theme::TEXT));
                    ui.end_row();
                });
            });
            ui.add_enabled_ui(connected && !running, |ui| {
                if style::button(ui, "New Chat").on_hover_text("Start a fresh conversation for this project").clicked() {
                    new_session = true;
                }
            });
            let ok = can_undo_ai(cx) && !running;
            ui.add_enabled_ui(ok, |ui| {
                let tip = if ok { "Take back every edit from Claude's last reply" } else { "The newest undo step isn't from Ask AI" };
                if style::button(ui, "Undo AI Edit").on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
                    undo = true;
                }
            });
        };
        style::toolbar(ui, |ui| {
            let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
            paint_spark(ui, r, theme::AI);
            ui.label(egui::RichText::new("Ask AI").font(theme::semibold(12.5)).color(theme::TEXT));
            ui.add_space(4.0);
            let dot = match &state {
                State::Ready => theme::alpha(theme::OK, 0.85),
                State::Thinking => theme::AI,
                State::Offline(_) => theme::DANGER,
            };
            let text = status_text(&state);
            let (r, _) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 3.0, dot);
            // Room for the buttons on the right (Undo AI Edit, New Chat, the gear): the status
            // truncates before it runs under them in a narrow panel.
            let status_w = if narrow { ui.available_width() } else { (ui.available_width() - 190.0).max(0.0) };
            ui.allocate_ui(vec2(status_w, 18.0), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text).font(style::small()).color(theme::TEXT_FAINT)).truncate().wrap_mode(egui::TextWrapMode::Truncate)).on_hover_text(match &state {
                    State::Offline(why) => why.clone(),
                    _ => String::new(),
                });
            });
            if !narrow {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| controls(ui));
            }
        });
        if narrow {
            style::toolbar(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| controls(ui));
            });
        }

        // Transcript.
        let input_h = 64.0;
        let list_h = (ui.available_height() - input_h - 6.0).max(60.0);
        egui::ScrollArea::vertical().id_salt("ai_chat").max_height(list_h).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if self.entries.is_empty() {
                let msg = if connected {
                    "Describe an edit and Claude makes it on your timeline: \"cut the dead air\", \"make a 30 second vertical reel from the best bits\", \"add captions\", \"duck the music when I'm talking\"."
                } else {
                    "Claude isn't available right now. Your edits and project are unaffected."
                };
                ui.label(egui::RichText::new(msg).font(style::small()).color(style::dim(ui)));
            }
            let w = ui.available_width();
            for (i, e) in self.entries.iter_mut().enumerate() {
                match e {
                    Entry::User(t) => {
                        // Right-aligned but top-down: in a right-to-left layout the label never
                        // wraps, so a long message grew left past the panel and pushed the whole
                        // transcript off its left edge.
                        ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                            egui::Frame::new().fill(theme::BG4).corner_radius(8).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
                                ui.set_max_width(w * 0.8);
                                ui.add(egui::Label::new(egui::RichText::new(t.as_str()).font(style::body()).color(theme::TEXT)).wrap());
                            });
                        });
                    }
                    Entry::Assistant(t) => {
                        let color = ui.visuals().text_color();
                        let mut job = reply_job(t, color, theme::TEXT);
                        job.wrap.max_width = w;
                        ui.label(job);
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
                ui.label(egui::RichText::new(format!("Claude is thinking{dots}")).font(style::small()).color(theme::AI));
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
                .hint_text(if connected { "Ask Claude for an edit (Enter sends, Shift+Enter for a new line)" } else { "Claude isn't available" })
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
                        if style::tinted_icon_button(ui, Icon::Send, theme::AI, "Send (Enter)").clicked() {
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

enum State {
    Ready,
    Thinking,
    Offline(String),
}

/// Spans of a reply: Claude writes light markdown, so `**bold**` shows bold and `code` in mono
/// instead of the raw asterisks and backticks. A "- " list item gets a bullet.
fn reply_spans(text: &str) -> Vec<(String, Span)> {
    let mut out: Vec<(String, Span)> = Vec::new();
    let mut push = |s: &str, k: Span| {
        if s.is_empty() {
            return;
        }
        match out.last_mut() {
            Some((t, kk)) if *kk == k => t.push_str(s),
            _ => out.push((s.to_string(), k)),
        }
    };
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            push("\n", Span::Plain);
        }
        let line = match line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            Some(rest) => {
                push("\u{2022} ", Span::Plain);
                rest
            }
            None => line,
        };
        let mut rest = line;
        while !rest.is_empty() {
            let bold = rest.find("**");
            let code = rest.find('`');
            match (bold, code) {
                (Some(b), c) if c.map(|c| b < c).unwrap_or(true) => match rest[b + 2..].find("**") {
                    Some(e) => {
                        push(&rest[..b], Span::Plain);
                        push(&rest[b + 2..b + 2 + e], Span::Bold);
                        rest = &rest[b + 2 + e + 2..];
                    }
                    None => {
                        push(rest, Span::Plain);
                        rest = "";
                    }
                },
                (_, Some(c)) => match rest[c + 1..].find('`') {
                    Some(e) => {
                        push(&rest[..c], Span::Plain);
                        push(&rest[c + 1..c + 1 + e], Span::Code);
                        rest = &rest[c + 1 + e + 1..];
                    }
                    None => {
                        push(rest, Span::Plain);
                        rest = "";
                    }
                },
                _ => {
                    push(rest, Span::Plain);
                    rest = "";
                }
            }
        }
    }
    out
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Span {
    Plain,
    Bold,
    Code,
}

fn reply_job(text: &str, color: Color32, strong: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for (t, k) in reply_spans(text) {
        let (font, c) = match k {
            Span::Plain => (style::body(), color),
            Span::Bold => (theme::semibold(12.0), strong),
            Span::Code => (theme::mono(11.0), color),
        };
        job.append(&t, 0.0, egui::TextFormat { font_id: font, color: c, ..Default::default() });
    }
    job
}

/// The header's status line. Names Claude (capitalized) so Ask AI reads as Claude built in.
fn status_text(state: &State) -> String {
    match state {
        State::Ready => "Claude is ready".to_string(),
        State::Thinking => "Claude is thinking...".to_string(),
        State::Offline(why) => format!("Can't reach Claude: {why}"),
    }
}

/// What the header says: Thinking while a reply runs; Offline when there's no assistant or the
/// last reply failed to reach it; Ready otherwise.
fn assistant_state(connected: bool, running: bool, entries: &[Entry]) -> State {
    if !connected {
        return State::Offline("it isn't set up on this PC".into());
    }
    if running {
        return State::Thinking;
    }
    if let Some(Entry::Error(e)) = entries.last() {
        if !e.starts_with("Stopped") {
            let one = e.lines().next().unwrap_or("").trim();
            let mut why: String = one.chars().take(80).collect();
            if one.chars().count() > 80 {
                why.push_str("...");
            }
            return State::Offline(why);
        }
    }
    State::Ready
}

/// "claude-opus-5-5" reads as "Opus 5.5"; anything else shows as given.
fn pretty_model(m: &str) -> String {
    let rest = m.strip_prefix("claude-").unwrap_or(m);
    let mut parts = rest.split('-');
    let Some(family) = parts.next().filter(|f| !f.is_empty()) else { return m.to_string() };
    let nums: Vec<&str> = parts.take_while(|p| p.chars().all(|c| c.is_ascii_digit()) && p.len() <= 2).collect();
    if nums.is_empty() || m == "claude" {
        return if m == "claude" { "Default".into() } else { m.to_string() };
    }
    let mut f = family.to_string();
    if let Some(c) = f.get_mut(0..1) {
        c.make_ascii_uppercase();
    }
    format!("{f} {}", nums.join("."))
}

/// The `ai-spark` glyph from the icon atlas, tinted (Design.md: Ask AI spark in periwinkle).
fn paint_spark(ui: &Ui, rect: Rect, color: Color32) {
    let id = Id::unique("razor-ai-spark");
    let tex: Option<egui::TextureHandle> = ui.data(|d| d.get_temp(id));
    let tex = tex.or_else(|| {
        let png = include_bytes!("../../../../assets/icons/atlas@2x.png");
        let json = include_str!("../../../../assets/icons/atlas.json");
        let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.to_rgba8();
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        let r = v.get("icons")?.get("ai-spark")?.as_array()?;
        let f = |i: usize| r.get(i).and_then(|x| x.as_u64()).unwrap_or(0) as u32 * 2;
        let sub = image::imageops::crop_imm(&img, f(0), f(1), f(2), f(3)).to_image();
        let c = egui::ColorImage::from_rgba_unmultiplied([sub.width() as usize, sub.height() as usize], sub.as_raw());
        let t = ui.ctx().load_texture("razor-ai-spark", c, egui::TextureOptions::LINEAR);
        ui.data_mut(|d| d.insert_temp(id, t.clone()));
        Some(t)
    });
    let ppp = ui.ctx().pixels_per_point();
    let min = rect.center() - vec2(8.0, 8.0);
    let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
    let r = Rect::from_min_size(min, vec2(16.0, 16.0));
    match tex {
        Some(t) => {
            ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), color);
        }
        None => {
            // A four-point star if the atlas didn't load.
            let c = r.center();
            let pts = vec![c + vec2(0.0, -7.0), c + vec2(1.8, -1.8), c + vec2(7.0, 0.0), c + vec2(1.8, 1.8), c + vec2(0.0, 7.0), c + vec2(-1.8, 1.8), c + vec2(-7.0, 0.0), c + vec2(-1.8, -1.8)];
            ui.painter().add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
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
    fn tool_lines_name_clips_not_ids() {
        use razor_core::*;
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let info = MediaInfo {
            kind: MediaKind::Video,
            duration: Time::from_secs(10.0),
            video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }),
            audio: Vec::new(),
            container: "mov".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        };
        let m = p.import_media("/x/ice1.mov", info, None).unwrap();
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        let c = p.add_clip(seq, m, None, Time::from_secs(4.0), Some(v1), None, ops::PlaceMode::Overwrite).unwrap()[0];
        let it = p.sequence(seq).unwrap().item(c).unwrap().clone();
        let track = p.sequence(seq).unwrap().track(v1).unwrap().name.clone();
        let line = readable_ids(&format!("trim {c} tail by +1.00s"), &p, seq);
        assert_eq!(line, format!("trim {} ({track} at 4.00s) tail by +1.00s", it.name));
        assert!(!line.contains(&c.to_string()));
        assert_eq!(readable_ids(&format!("find_silences {m}"), &p, seq), format!("find_silences {}", p.media(m).unwrap().name));
        // Unknown ids and ordinary words stay put.
        assert_eq!(readable_ids("speed c999 to 0.5x", &p, seq), "speed c999 to 0.5x");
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

    #[test]
    fn model_names_read_as_products() {
        assert_eq!(pretty_model("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(pretty_model("claude-sonnet-4-5"), "Sonnet 4.5");
        assert_eq!(pretty_model("claude"), "Default");
        assert_eq!(pretty_model("something-else"), "something-else");
    }

    #[test]
    fn header_states() {
        assert!(matches!(assistant_state(false, false, &[]), State::Offline(_)));
        let sp = reply_spans("I made it longer.\n\n- **Slow-mo shot:** now 7 s, `c35` at 0.32x\n- 2 * 3 stays");
        let text: String = sp.iter().map(|s| s.0.as_str()).collect();
        assert!(!text.contains("**") && !text.contains('`'), "{text}");
        assert!(sp.contains(&("Slow-mo shot:".to_string(), Span::Bold)));
        assert!(sp.contains(&("c35".to_string(), Span::Code)));
        assert!(text.contains("\u{2022} ") && text.contains("2 * 3 stays"));
        // An unmatched marker is left as typed.
        assert_eq!(reply_spans("a ** b"), vec![("a ** b".to_string(), Span::Plain)]);
        for st in [State::Ready, State::Thinking, State::Offline("not logged in".into())] {
            let t = status_text(&st);
            assert!(t.contains("Claude") && !t.contains("claude"), "{t}");
        }
        assert!(matches!(assistant_state(true, true, &[]), State::Thinking));
        assert!(matches!(assistant_state(true, false, &[Entry::Error("claude: not logged in".into())]), State::Offline(w) if w.contains("not logged in")));
        assert!(matches!(assistant_state(true, false, &[Entry::Error("Stopped. The edits were undone.".into())]), State::Ready));
    }
}
