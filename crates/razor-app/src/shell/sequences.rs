//! Several sequences and the Clip menu edits that go with them: switching the sequence being
//! edited (tabs, the bin, stepping into a nested clip), new, close and delete, plus Group,
//! Ungroup, Nest, Replace Edit, the frame holds and new adjustment layers. Each edit is one
//! undo step.

use crate::app::RazorApp;
use crate::timeline::seq_tabs::SeqView;
use razor_core::ops::{EditSource, SourceMarks, ADJUSTMENT_LAYER_LENGTH};
use razor_core::*;

impl RazorApp {
    /// Edit `seq` in the timeline. The playhead goes to `at`, or where it was when `seq` was
    /// last shown; the sequence being left keeps its playhead (and the timeline its zoom).
    pub fn show_sequence(&mut self, seq: SequenceId, at: Option<Time>) {
        if self.cx.project.sequence(seq).is_none() {
            return;
        }
        let cur = self.cx.seq;
        self.timeline.tabs.open(seq, Some(cur));
        if seq != cur {
            if self.cx.playing {
                self.pause();
            }
            self.remember_playhead(cur);
            self.cx.seq = seq;
            self.cx.project.active_sequence = Some(seq);
            let media = std::mem::take(&mut self.cx.selection.media);
            self.cx.selection = crate::ctx::Selection { media, ..Default::default() };
            let name = self.cx.sequence().name.clone();
            self.status.set(format!("Editing {name}"));
        }
        let back = self.timeline.tabs.views.get(&seq).map(|v| v.playhead);
        let t = at.or(if seq != cur { back } else { None });
        match t {
            Some(t) => {
                let t = t.round_frame(self.cx.rate());
                self.seek(t);
                self.timeline.reveal(t);
            }
            None if seq != cur => self.seek(Time::ZERO),
            None => {}
        }
    }

    fn remember_playhead(&mut self, seq: SequenceId) {
        let ph = self.cx.playhead;
        self.timeline.tabs.views.entry(seq).or_insert(SeqView { playhead: ph, pps: 0.0, scroll: 0.0, scroll_y: 0.0 }).playhead = ph;
    }

    /// Close a sequence's tab. Closing the one being edited shows its neighbor; the last open
    /// tab stays.
    pub fn close_sequence(&mut self, seq: SequenceId) {
        self.timeline.tabs.sync(&self.cx.project, self.cx.seq);
        if self.timeline.tabs.open.len() <= 1 {
            self.status.set("That's the only open sequence".into());
            return;
        }
        if seq == self.cx.seq {
            if let Some(n) = self.timeline.tabs.neighbor(seq) {
                self.show_sequence(n, None);
            }
        }
        self.timeline.tabs.open.retain(|s| *s != seq);
    }

    /// Delete a sequence from the project (not the last one, nor one used as a nested clip).
    pub fn delete_sequence(&mut self, seq: SequenceId) {
        let next = if seq == self.cx.seq { self.timeline.tabs.neighbor(seq).or_else(|| self.cx.project.sequences.iter().map(|s| s.id).find(|s| *s != seq)) } else { None };
        if let Err(e) = self.cx.project.seq(seq).map(|_| ()) {
            self.status.set(format!("Delete Sequence: {e}"));
            return;
        }
        // Check first so the view only moves when the delete will happen.
        if self.cx.project.sequences.len() <= 1 {
            self.status.set("Delete Sequence: a project keeps at least one sequence".into());
            return;
        }
        if !self.cx.project.sequence_usage(seq).is_empty() {
            self.status.set("Delete Sequence: another sequence uses it as a nested clip".into());
            return;
        }
        if let Some(n) = next {
            self.show_sequence(n, None);
        }
        let name = self.cx.project.sequence(seq).map(|s| s.name.clone()).unwrap_or_default();
        if self.cx.edit("Delete Sequence", |p| p.remove_sequence(seq)).is_some() {
            self.timeline.tabs.open.retain(|s| *s != seq);
            self.status.set(format!("Deleted {name}"));
        }
    }

    /// After undo, redo or anything else that removed the sequence being edited: edit the
    /// active (or first) sequence instead.
    pub fn ensure_sequence(&mut self) {
        if self.cx.project.sequence(self.cx.seq).is_some() {
            return;
        }
        let p = &self.cx.project;
        let next = p.active_sequence.filter(|s| p.sequence(*s).is_some()).or_else(|| p.sequences.first().map(|s| s.id));
        let Some(next) = next else { return };
        self.cx.seq = next;
        self.cx.selection.items.clear();
        self.cx.selection.transition = None;
        self.cx.selection.marker = None;
        self.cx.selection.effect = None;
        let t = self.timeline.tabs.views.get(&next).map(|v| v.playhead).unwrap_or(Time::ZERO);
        self.seek(t);
        self.timeline.tabs.sync(&self.cx.project, next);
    }

    /// File > New > Sequence: an empty sequence like the current one, opened in a new tab.
    pub fn new_sequence(&mut self) {
        // Settings set in Edit > Preferences win; until then a new sequence copies the one
        // being edited.
        let set = self.cx.project.settings.default_sequence != razor_core::SequenceSettings::default();
        let like = (!set).then_some(self.cx.seq);
        // Without a Preferences default, the first video clip on it sets its shape.
        let edit = |p: &mut razor_core::Project| {
            let id = p.new_sequence(None, like)?;
            if !set {
                p.set_shape_from_first_clip(id, true)?;
            }
            Ok(id)
        };
        if let Some(id) = self.cx.edit("New Sequence", edit) {
            self.show_sequence(id, None);
        }
    }

    /// File > New > Adjustment Layer: one more adjustment layer in the bin, ready to drag
    /// onto a track above the clips it should change.
    pub fn new_adjustment_layer(&mut self) {
        if let Some(id) = self.cx.edit("New Adjustment Layer", |p| p.new_adjustment_layer(None, ADJUSTMENT_LAYER_LENGTH)) {
            let name = self.cx.project.adjustment_layer_def(id).map(|a| a.name.clone()).unwrap_or_default();
            self.show_panel(super::pages::MEDIA);
            self.status.set(format!("{name} is in the bin: drag it onto a track above the clips it should change"));
        }
    }

    pub fn group_selection(&mut self) {
        let (seq, sel) = (self.cx.seq, self.cx.selection.items.clone());
        if self.cx.edit("Group", |p| p.group_items(seq, &sel)).is_some() {
            self.cx.selection.items = self.cx.project.expand_selection(seq, &sel);
        }
    }

    pub fn ungroup_selection(&mut self) {
        let (seq, sel) = (self.cx.seq, self.cx.selection.items.clone());
        self.cx.edit("Ungroup", |p| p.ungroup_items(seq, &sel));
    }

    /// Clip > Nest: the selection becomes one nested clip of a new sequence.
    pub fn nest_selection(&mut self) {
        let (seq, sel) = (self.cx.seq, self.cx.selection.items.clone());
        if sel.is_empty() {
            self.status.set("Select the clips to nest".into());
            return;
        }
        let name = self.cx.project.next_sequence_name("Nested Sequence");
        if let Some(r) = self.cx.edit("Nest", |p| p.nest_items(seq, &sel, &name)) {
            self.cx.selection.items = r.items;
            self.status.set(format!("Nested into {name} (double-click it to step inside)"));
        }
    }

    /// Step into the selected nested clip (or the one under the playhead).
    pub fn open_nested(&mut self) {
        let s = self.cx.sequence();
        let ph = self.cx.playhead;
        let sel = self.cx.selection.items.iter().filter_map(|i| s.item(*i)).find(|i| matches!(i.kind, ItemKind::Nested { .. }));
        let under = || s.tracks().filter_map(|t| t.item_at(ph).map(|i| &t.items[i])).find(|i| matches!(i.kind, ItemKind::Nested { .. }));
        let cmd = sel.or_else(under).and_then(|it| crate::timeline::open_item(it, if it.range().contains(ph) { ph } else { it.start }));
        match cmd {
            Some(crate::ctx::Command::ShowSequence { seq, at }) => self.show_sequence(seq, at),
            _ => self.status.set("Select a nested clip to open".into()),
        }
    }

    /// Clip > Replace With Clip > From Source Monitor: the selected clip (and its linked
    /// clips when linked selection is on) shows the source monitor's clip instead, from its
    /// in mark, keeping the timing and effects.
    pub fn replace_edit(&mut self) {
        let Some((m, i, o)) = self.cx.source else {
            self.status.set("Open a clip in the source monitor first".into());
            return;
        };
        let seq = self.cx.seq;
        let s = self.cx.sequence();
        let target = self.cx.selection.items.iter().copied().find(|i| s.video_tracks.iter().any(|t| t.items.iter().any(|x| x.id == *i))).or_else(|| self.cx.selection.items.first().copied());
        let Some(target) = target else {
            self.status.set("Select the clip to replace".into());
            return;
        };
        let linked = self.timeline.linked_selection;
        let src = SourceMarks::new(EditSource::Media(m)).marks(i, o);
        if let Some(ids) = self.cx.edit("Replace Edit", |p| p.replace_edit(seq, target, &src, linked)) {
            let name = self.cx.project.media(m).map(|x| x.name.clone()).unwrap_or_default();
            self.status.set(format!("Replaced with {name}"));
            self.cx.selection.items = ids;
        }
    }

    /// The clip a frame hold applies to: a selected clip under the playhead, else the top
    /// video clip there.
    fn hold_target(&self) -> Option<ItemId> {
        let s = self.cx.sequence();
        let ph = self.cx.playhead;
        let holds = |it: &Item| it.speed().is_some() && it.start <= ph && ph < it.end();
        self.cx.selection.items.iter().filter_map(|i| s.item(*i)).find(|i| holds(i)).map(|i| i.id).or_else(|| {
            s.video_tracks.iter().rev().filter(|t| !t.hidden && !t.locked).find_map(|t| t.item_at(ph).map(|i| &t.items[i]).filter(|i| holds(i))).map(|i| i.id)
        })
    }

    /// Clip > Video Options > Add Frame Hold, or Insert Frame Hold Segment (`insert`).
    pub fn frame_hold(&mut self, insert: bool) {
        let Some(item) = self.hold_target() else {
            self.status.set("Put the playhead over a video clip to hold its frame".into());
            return;
        };
        let (seq, at) = (self.cx.seq, self.cx.playhead);
        let label = if insert { "Insert Frame Hold Segment" } else { "Add Frame Hold" };
        let r = self.cx.edit(label, |p| if insert { p.insert_frame_hold_segment(seq, item, at) } else { p.add_frame_hold(seq, item, at) });
        if let Some(id) = r {
            self.cx.selection.items = vec![id];
            let tc = at.timecode(self.cx.rate());
            self.status.set(format!("{label} at {tc}"));
        }
    }
}
