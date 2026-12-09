//! Undo and redo. A transaction records the project before a change; undo puts it back.
//!
//! Each undo step holds patches, not a copy of the whole project. History keeps a mirror of
//! the project as History last saw it, and a commit diffs the project against it (see
//! `history/patch.rs`), so a step costs what it changed: an edit on a 3000 item timeline is a
//! few items, a ripple is a list of old start times. The results are exactly what restoring
//! whole snapshots gave:
//! - Patches are made and checked with `==`, never guessed.
//! - The top entry of each stack always leads from the mirror's state. A change made to the
//!   project outside History (cache and analysis bookkeeping does this on purpose) is noticed
//!   at the next `begin`, `undo` or `redo` and recorded as a bridge back to the mirror, so
//!   undo still lands on the state the step started from, and redo on the state it left.
//!
//! The Ask AI panel wraps one whole Claude message in a single transaction, so one Ctrl+Z
//! takes all of it back, and Stop rolls it back with `abort`.

mod patch;
mod pool;

use crate::project::{IdCounter, Project};
use patch::ProjectPatch;
use std::collections::VecDeque;

struct Entry {
    label: String,
    /// Applied in order, they turn the mirror's state into the state this entry leads to.
    patches: Vec<ProjectPatch>,
    /// The id counter of the state the entry leads to.
    ids: u64,
}

struct Pending {
    label: String,
    /// The id counter at `begin`.
    ids: u64,
}

pub struct History {
    undo: VecDeque<Entry>,
    redo: Vec<Entry>,
    pending: Option<Pending>,
    depth: usize,
    pub limit: usize,
    /// The project as History last saw it: after the last commit, undo, redo or abort, or at
    /// the last `begin` (during a transaction, the project at `begin`).
    base: Option<Project>,
    /// The project at the start of the current nested `apply` call, to roll back to.
    scratch: Option<Project>,
}

impl Default for History {
    fn default() -> Self {
        History { undo: VecDeque::new(), redo: Vec::new(), pending: None, depth: 0, limit: 500, base: None, scratch: None }
    }
}

/// Set the id counter to `v`, then keep `high` (see `undo`).
fn restore_ids(project: &mut Project, v: u64, high: u64) {
    project.next_id = IdCounter::default();
    project.next_id.bump_to(v);
    project.next_id.bump_to(high);
}

impl History {
    /// Start a transaction. Nested begins join the outer one.
    pub fn begin(&mut self, label: impl Into<String>, project: &Project) {
        if self.depth == 0 {
            let known = self.base.as_mut().is_some_and(|b| patch::same(b, project));
            if !known {
                // Changed outside History: rare, so a copy to diff against is fine here.
                if let Some(b) = self.catch_up(&mut project.clone()) {
                    self.bridge(&b, true, true);
                }
            }
            self.pending = Some(Pending { label: label.into(), ids: project.ids().peek() });
        }
        self.depth += 1;
    }

    /// `begin` at depth 0 with the project borrowed mutably, which lets the check against the
    /// mirror run on the worker pool.
    fn begin_mut(&mut self, label: String, project: &mut Project) {
        debug_assert_eq!(self.depth, 0);
        let known = self.base.as_mut().is_some_and(|b| patch::same_mut(b, project));
        if !known {
            if let Some(b) = self.catch_up(project) {
                self.bridge(&b, true, true);
            }
        }
        self.pending = Some(Pending { label, ids: project.ids().peek() });
        self.depth = 1;
    }

    /// The project changed outside History: bring the mirror up to it and return the bridge
    /// from the new state back to the old one. Every entry that led from the old state must
    /// get the bridge in front (see `begin` and `step`).
    fn catch_up(&mut self, project: &mut Project) -> Option<ProjectPatch> {
        match &mut self.base {
            Some(base) => patch::sync(base, project),
            None => {
                self.base = Some(project.clone());
                None
            }
        }
    }

    /// Put `bridge` in front of the top entry of the undo stack, the redo stack, or both.
    fn bridge(&mut self, bridge: &ProjectPatch, undo: bool, redo: bool) {
        if let Some(e) = self.undo.back_mut().filter(|_| undo) {
            e.patches.insert(0, bridge.clone());
        }
        if let Some(e) = self.redo.last_mut().filter(|_| redo) {
            e.patches.insert(0, bridge.clone());
        }
    }

    /// Finish a transaction. Returns true when the project actually changed.
    pub fn commit(&mut self, project: &mut Project) -> bool {
        if self.depth == 0 {
            return false;
        }
        self.depth -= 1;
        if self.depth > 0 {
            return false;
        }
        let Some(pending) = self.pending.take() else { return false };
        let base = self.base.as_mut().expect("begin keeps a mirror");
        let Some(patch) = patch::sync(base, project) else { return false };
        project.revision += 1;
        base.revision = project.revision;
        self.undo.push_back(Entry { label: pending.label, patches: vec![patch], ids: pending.ids });
        while self.undo.len() > self.limit {
            self.undo.pop_front();
        }
        self.redo.clear();
        true
    }

    /// Throw away everything since `begin` (Stop on an AI run, or a failed edit).
    pub fn abort(&mut self, project: &mut Project) {
        if let Some(pending) = self.pending.take() {
            let rev = project.revision + 1;
            let high = project.ids().peek();
            let base = self.base.as_mut().expect("begin keeps a mirror");
            // Copy back only what changed since `begin`.
            patch::sync(project, base);
            project.revision = rev;
            base.revision = rev;
            restore_ids(project, pending.ids, high);
        }
        self.depth = 0;
    }

    /// Run `f` as one transaction. Rolls back if it returns an error.
    pub fn apply<T, E>(
        &mut self,
        label: impl Into<String>,
        project: &mut Project,
        f: impl FnOnce(&mut Project) -> Result<T, E>,
    ) -> Result<T, E> {
        if self.depth > 0 {
            // Inside a bigger transaction (one Ask AI message, many tool calls): a failed call
            // takes back only its own half-done work. The outer transaction stays open with
            // everything done before it, and still commits as one undo step.
            match &mut self.scratch {
                Some(m) => {
                    patch::sync(m, project);
                }
                None => self.scratch = Some(project.clone()),
            }
            let (rev, ids) = (project.revision, project.ids().peek());
            return match f(project) {
                Ok(v) => Ok(v),
                Err(e) => {
                    let high = project.ids().peek();
                    patch::sync(project, self.scratch.as_mut().unwrap());
                    project.revision = rev;
                    restore_ids(project, ids, high);
                    Err(e)
                }
            };
        }
        self.begin_mut(label.into(), project);
        match f(project) {
            Ok(v) => {
                self.commit(project);
                Ok(v)
            }
            Err(e) => {
                self.abort(project);
                Err(e)
            }
        }
    }

    pub fn in_transaction(&self) -> bool {
        self.depth > 0
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.back().map(|e| e.label.as_str())
    }
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|e| e.label.as_str())
    }
    /// Labels of every step that can be undone, oldest first (the History panel lists these).
    pub fn undo_labels(&self) -> impl DoubleEndedIterator<Item = &str> + ExactSizeIterator {
        self.undo.iter().map(|e| e.label.as_str())
    }
    /// Labels of every step that can be redone, the next redo first.
    pub fn redo_labels(&self) -> impl DoubleEndedIterator<Item = &str> + ExactSizeIterator {
        self.redo.iter().rev().map(|e| e.label.as_str())
    }

    // Undo, redo and abort keep the id counter's high-water mark: an id that existed in any
    // state the user or Claude has seen is never handed out again for something else.
    pub fn undo(&mut self, project: &mut Project) -> bool {
        let Some(e) = self.undo.pop_back() else { return false };
        let back = self.step(project, e, false);
        self.redo.push(back);
        true
    }

    pub fn redo(&mut self, project: &mut Project) -> bool {
        let Some(e) = self.redo.pop() else { return false };
        let back = self.step(project, e, true);
        self.undo.push_back(back);
        true
    }

    /// Move the project along `e` (just taken off the redo stack when `redo`, else the undo
    /// stack) and return the entry that moves it back.
    fn step(&mut self, project: &mut Project, mut e: Entry, redo: bool) -> Entry {
        let rev = project.revision + 1;
        let high = project.ids().peek();
        let known = self.base.as_mut().is_some_and(|b| patch::same_mut(b, project));
        if !known {
            // `e` and the other stack's top led from the mirror's old state. (The entry now on
            // top of `e`'s own stack leads from where `e` goes.)
            if let Some(b) = self.catch_up(project) {
                self.bridge(&b, redo, !redo);
                e.patches.insert(0, b);
            }
        }
        let base = self.base.as_mut().expect("History has steps but never saw the project");
        let mut back: Vec<ProjectPatch> = e.patches.iter().map(|p| patch::apply(base, p.clone())).collect();
        back.reverse();
        for p in e.patches {
            patch::apply(project, p);
        }
        project.revision = rev;
        base.revision = rev;
        restore_ids(project, e.ids, high);
        Entry { label: e.label, patches: back, ids: high }
    }
}
