//! Running actions: keyboard shortcuts, menu picks and context menus all end up here. Playback
//! and marking go to the source monitor when it has focus, otherwise to the sequence.

use super::dock::Focus;
use super::keymap::Action;
use super::menus::MenuCmd;
use super::pages::Page;
use crate::app::{AfterConfirm, RazorApp, SpeedDialog};
use crate::timeline::{edit, Tool};
use eframe::egui;
use razor_core::*;

impl RazorApp {
    /// Keys pressed this frame, unless a text field has the keyboard.
    pub fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.shortcut_editor.capturing() {
            return;
        }
        let keys: Vec<(egui::Key, Option<egui::Key>, egui::Modifiers, bool)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, physical_key, pressed: true, repeat, modifiers } => Some((*key, *physical_key, *modifiers, *repeat)),
                    _ => None,
                })
                .collect()
        });
        if keys.is_empty() {
            return;
        }
        for (key, physical, mods, repeat) in keys {
            if key == egui::Key::Escape {
                continue;
            }
            if let Some(a) = self.keymap.lookup(key, physical, mods) {
                let a = if self.page == Page::Cut { crate::cut::remap(a) } else { a };
                if repeat && !a.repeats() {
                    continue;
                }
                self.run_action(ctx, a);
            }
        }
        // Keys belong to the editor, not to whatever button was clicked last (Space would
        // press it again).
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }

    fn source_focus(&self) -> bool {
        self.focus == Focus::Source && self.cx.source.is_some()
    }

    fn step(&mut self, frames: i64) {
        let rate = self.cx.rate();
        if self.source_focus() {
            let r = self.source_rate();
            let t = self.cx.source_time + Time::from_frames(frames, r);
            self.source_seek(t.round_frame(r));
        } else {
            if self.cx.playing {
                self.pause();
            }
            let t = (self.cx.playhead + Time::from_frames(frames, rate)).max(Time::ZERO).round_frame(rate);
            self.seek(t);
            self.timeline.reveal(t);
        }
    }

    fn seek_reveal(&mut self, t: Time) {
        self.seek(t);
        self.timeline.reveal(t);
    }

    /// Source monitor marks go through History (they undo with everything else) and stay with
    /// the media file, so reopening the clip brings them back.
    pub fn set_source_marks(&mut self, label: &str, m: MediaId, i: Option<Time>, o: Option<Time>) {
        if self.cx.history.in_transaction() {
            if let Some(s) = &mut self.cx.source {
                (s.1, s.2) = (i, o);
            }
            return;
        }
        if self.cx.edit(label, |p| p.set_source_marks(m, i, o)).is_some() {
            self.sync_source_marks();
        }
    }

    /// The source monitor's marks from the project (after an undo, redo or reopen).
    pub fn sync_source_marks(&mut self) {
        if let Some(s) = &mut self.cx.source {
            (s.1, s.2) = self.cx.project.source_marks(s.0);
        }
    }

    pub fn run_action(&mut self, ctx: &egui::Context, a: Action) {
        if let Some(t) = Tool::from_action(a) {
            self.timeline.tool = t;
            return;
        }
        if let Some(p) = Page::from_action(a) {
            self.set_page(p);
            return;
        }
        if crate::cut::run_action(self, a) {
            return;
        }
        let src = self.source_focus();
        let busy = self.cx.history.in_transaction();
        let rate = self.cx.rate();
        match a {
            Action::PlayPause => {
                if src {
                    self.source_toggle();
                } else {
                    self.toggle_play();
                }
            }
            Action::PlayInToOut => self.play_in_to_out(),
            Action::ShuttleLeft if src => self.source_shuttle(-1),
            Action::ShuttleLeft => self.shuttle(-1),
            Action::ShuttleStop if src => self.source_shuttle(0),
            Action::ShuttleStop => self.shuttle(0),
            Action::ShuttleRight if src => self.source_shuttle(1),
            Action::ShuttleRight => self.shuttle(1),
            Action::StepBack => self.step(-1),
            Action::StepForward => self.step(1),
            Action::StepBack5 => self.step(-5),
            Action::StepForward5 => self.step(5),
            Action::PrevEdit => {
                if let Some(t) = edit::prev_edit(&self.cx) {
                    self.seek_reveal(t);
                }
            }
            Action::NextEdit => {
                if let Some(t) = edit::next_edit(&self.cx) {
                    self.seek_reveal(t);
                }
            }
            Action::GoToStart => {
                if src {
                    self.source_seek(Time::ZERO);
                } else {
                    self.seek_reveal(Time::ZERO);
                }
            }
            Action::GoToEnd => {
                if src {
                    let end = self.cx.source.and_then(|(m, _, _)| self.cx.project.media(m)).map(|m| m.info.duration).unwrap_or(Time::ZERO);
                    self.source_seek(end);
                } else {
                    let end = self.cx.sequence().duration();
                    self.seek_reveal(end);
                }
            }
            Action::ToggleLoop => self.cx.loop_playback = !self.cx.loop_playback,
            // Source marks are project edits too (undoable, labelled like the sequence's).
            Action::MarkIn => {
                if src {
                    if let Some((m, _, o)) = self.cx.source {
                        let t = self.cx.source_time.floor_frame(self.source_rate());
                        self.set_source_marks("Mark In", m, Some(t), o.filter(|o| *o > t));
                    }
                } else {
                    edit::mark_in(&mut self.cx);
                }
            }
            Action::MarkOut => {
                if src {
                    let t = self.cx.source_time.floor_frame(self.source_rate()) + self.source_rate().frame_duration();
                    if let Some((m, i, _)) = self.cx.source {
                        self.set_source_marks("Mark Out", m, i.filter(|i| *i < t), Some(t));
                    }
                } else {
                    edit::mark_out(&mut self.cx);
                }
            }
            Action::ClearIn => {
                if src {
                    if let Some((m, _, o)) = self.cx.source {
                        self.set_source_marks("Clear In", m, None, o);
                    }
                } else {
                    let (seq, o) = (self.cx.seq, self.cx.sequence().mark_out);
                    if self.cx.sequence().mark_in.is_some() {
                        self.cx.edit("Clear In", |p| p.set_marks(seq, None, o));
                    }
                }
            }
            Action::ClearOut => {
                if src {
                    if let Some((m, i, _)) = self.cx.source {
                        self.set_source_marks("Clear Out", m, i, None);
                    }
                } else {
                    let (seq, i) = (self.cx.seq, self.cx.sequence().mark_in);
                    if self.cx.sequence().mark_out.is_some() {
                        self.cx.edit("Clear Out", |p| p.set_marks(seq, i, None));
                    }
                }
            }
            Action::GoToIn => {
                if src {
                    if let Some(i) = self.cx.source.and_then(|s| s.1) {
                        self.source_seek(i);
                    }
                } else if let Some(i) = self.cx.sequence().mark_in {
                    self.seek_reveal(i);
                }
            }
            Action::GoToOut => {
                if src {
                    if let Some(o) = self.cx.source.and_then(|s| s.2) {
                        self.source_seek(o - self.source_rate().frame_duration());
                    }
                } else if let Some(o) = self.cx.sequence().mark_out {
                    self.seek_reveal((o - rate.frame_duration()).max(Time::ZERO));
                }
            }
            Action::ClearInOut => {
                if src {
                    if let Some((m, _, _)) = self.cx.source {
                        self.set_source_marks("Clear In and Out", m, None, None);
                    }
                } else {
                    edit::clear_in_out(&mut self.cx);
                }
            }
            Action::MarkClip => edit::mark_clip(&mut self.cx),
            Action::AddMarker => edit::add_marker(&mut self.cx),
            Action::NextMarker => {
                if let Some(t) = edit::marker_seek(&self.cx, true) {
                    self.seek_reveal(t);
                }
            }
            Action::PrevMarker => {
                if let Some(t) = edit::marker_seek(&self.cx, false) {
                    self.seek_reveal(t);
                }
            }
            Action::ClearMarker => edit::clear_marker_at_playhead(&mut self.cx),
            _ if busy => {
                // A drag is open; edits wait until it lands.
            }
            // The edit moves the playhead to the end of the new clip: tell the engine (or the
            // program monitor keeps the frame from before the edit) and scroll the timeline to it.
            Action::Insert | Action::Overwrite => {
                let before = (self.cx.playhead, self.cx.project.revision);
                edit::edit_source(&mut self.cx, a == Action::Overwrite);
                if (self.cx.playhead, self.cx.project.revision) != before {
                    let t = self.cx.playhead;
                    self.seek_after_edit(t);
                    self.timeline.reveal(t);
                }
            }
            Action::Lift => edit::lift_extract(&mut self.cx, false),
            Action::Extract => edit::lift_extract(&mut self.cx, true),
            Action::Delete => edit::delete_selection(&mut self.cx, false),
            Action::RippleDelete => edit::delete_selection(&mut self.cx, true),
            Action::SplitAtPlayhead => edit::split_at_playhead(&mut self.cx, false),
            Action::SplitAllTracks => edit::split_at_playhead(&mut self.cx, true),
            Action::RippleTrimPrev => edit::ripple_trim_to_playhead(&mut self.cx, false),
            Action::RippleTrimNext => edit::ripple_trim_to_playhead(&mut self.cx, true),
            Action::NudgeLeft => edit::nudge(&mut self.cx, -1),
            Action::NudgeRight => edit::nudge(&mut self.cx, 1),
            Action::NudgeLeft5 => edit::nudge(&mut self.cx, -5),
            Action::NudgeRight5 => edit::nudge(&mut self.cx, 5),
            Action::DefaultTransition => edit::default_transition(&mut self.cx, false),
            Action::DefaultAudioTransition => edit::default_transition(&mut self.cx, true),
            Action::ToggleEnable => edit::toggle_enable(&mut self.cx),
            Action::LinkUnlink => edit::link_unlink(&mut self.cx),
            Action::SpeedDuration => {
                let items = self.cx.selection.items.clone();
                let first = items.iter().filter_map(|i| self.cx.sequence().item(*i)).find_map(|it| it.speed().cloned());
                match first {
                    Some(sp) => {
                        // Slow motion that plays every frame of high frame rate footage.
                        let media_fps = items.iter().filter_map(|i| self.cx.sequence().item(*i)).filter_map(|it| it.media()).filter_map(|m| self.cx.project.media(m)).find_map(|m| m.info.video.as_ref().map(|v| v.edit_rate().fps()));
                        let slow = edit::natural_slow(media_fps, self.cx.rate().fps());
                        self.speed_dialog = Some(SpeedDialog { items, percent: sp.rate * 100.0, reverse: sp.reverse, ripple: true, ramp: Default::default(), slow })
                    }
                    None => self.status.set("Select a clip that has speed (video, audio or nested)".into()),
                }
            }
            Action::CloseGaps => edit::close_gaps(&mut self.cx),
            Action::ReplaceEdit => self.replace_edit(),
            Action::Group => self.group_selection(),
            Action::Ungroup => self.ungroup_selection(),
            Action::Nest => self.nest_selection(),
            Action::OpenNested => self.open_nested(),
            Action::AddFrameHold => self.frame_hold(false),
            Action::InsertFrameHold => self.frame_hold(true),
            Action::NewSequence => self.new_sequence(),
            Action::NewAdjustmentLayer => self.new_adjustment_layer(),
            Action::CloseSequence => {
                let s = self.cx.seq;
                self.close_sequence(s);
            }
            Action::AddTitle => edit::add_title_at_playhead(&mut self.cx),
            Action::Undo => self.undo(),
            Action::Redo => self.redo(),
            Action::Cut => edit::cut(&mut self.cx),
            Action::Copy => {
                edit::copy(&mut self.cx);
            }
            Action::Paste => edit::paste(&mut self.cx, false),
            Action::PasteInsert => edit::paste(&mut self.cx, true),
            Action::PasteAttributes => edit::paste_attributes(&mut self.cx),
            Action::Duplicate => edit::duplicate(&mut self.cx),
            Action::SelectAll => edit::select_all(&mut self.cx),
            Action::DeselectAll => {
                self.cx.selection.items.clear();
                self.cx.selection.transition = None;
                self.cx.selection.marker = None;
            }
            Action::ToggleSnap => {
                self.timeline.snapping = !self.timeline.snapping;
                self.status.set(format!("Snapping {}", if self.timeline.snapping { "on" } else { "off" }));
            }
            Action::ToggleLinked => self.timeline.linked_selection = !self.timeline.linked_selection,
            Action::ZoomIn => self.timeline.zoom_by(1.6),
            Action::ZoomOut => self.timeline.zoom_by(1.0 / 1.6),
            Action::ZoomFit => self.timeline.fit(),
            Action::ToggleSafeMargins => self.program.safe_margins = !self.program.safe_margins,
            Action::ToggleCompare => crate::gaps::compare::cycle(self),
            Action::ToggleFullscreen => {
                self.fullscreen_toggle(ctx);
            }
            Action::ToggleSecondWindow => {
                let page = self.page;
                if self.second.open {
                    self.second.close(&mut self.docks);
                    self.status.set("Second window closed. Its panels are back in the main window.".into());
                } else {
                    // Open with something in it: the page's usual second-monitor panel.
                    let empty = self.second.docks.get(&page).is_none_or(|d| d.iter_all_tabs().next().is_none());
                    let main = self.docks.entry(page).or_insert_with(|| super::pages::default_layout(page));
                    if empty {
                        self.second.take(page, main, super::second::default_panel(page));
                    } else {
                        self.second.show();
                    }
                }
                self.mark_settings_dirty();
            }
            // The second window's panels have no maximize (the main window's would toggle).
            Action::MaximizePanel if ctx.viewport_id() == super::second::id() => {}
            Action::MaximizePanel => {
                let page = self.page;
                let pointer = ctx.pointer_hover_pos();
                if let Some(d) = self.docks.get(&page) {
                    self.dock_ui.toggle(page, d, pointer);
                }
            }
            Action::NewProject => self.request(AfterConfirm::New, ctx),
            Action::OpenProject => self.request(AfterConfirm::Open(None), ctx),
            Action::Save => self.save(false, ctx),
            Action::SaveAs => self.save(true, ctx),
            Action::Import => self.io.pick(super::project_io::Pick::Import, None, ctx),
            Action::ShortcutEditor => self.shortcut_editor.open = true,
            // Tools and pages were handled above.
            _ => {}
        }
    }

    pub fn menu_cmd(&mut self, ctx: &egui::Context, c: MenuCmd) {
        match c {
            MenuCmd::Act(a) => self.run_action(ctx, a),
            MenuCmd::OpenRecent(p) => self.request(AfterConfirm::Open(Some(p)), ctx),
            MenuCmd::ClearRecent => {
                self.settings.recent.clear();
                self.mark_settings_dirty();
            }
            MenuCmd::ShowPanel(name) => self.show_panel(&name),
            MenuCmd::ResetLayout => {
                let p = self.page;
                self.dock_ui.restore();
                self.docks.insert(p, super::pages::default_layout(p));
                self.mark_settings_dirty();
            }
            MenuCmd::Canvas(w, h) => {
                let seq = self.cx.seq;
                let mut st = self.cx.sequence().settings.clone();
                st.width = w;
                st.height = h;
                // Templates lay themselves out again for the new canvas, in the same undo step.
                self.cx.edit("Sequence Settings", |p| p.set_sequence_settings(seq, st).and_then(|_| crate::creative::templates::relayout(p, seq)));
            }
            MenuCmd::AddTrack(kind) => {
                let seq = self.cx.seq;
                self.cx.edit("Add Track", |p| p.add_track(seq, kind, None).map(|_| ()));
            }
            MenuCmd::Creative(a) => {
                if let Some(panel) = crate::creative::on_menu(&mut self.cx, a) {
                    self.show_panel(panel);
                }
            }
            MenuCmd::About => self.about = true,
            MenuCmd::Quit => self.request(AfterConfirm::Quit, ctx),
            other => self.menu_cmd_more(ctx, other),
        }
    }
}
