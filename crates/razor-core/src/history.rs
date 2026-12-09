//! Undo and redo by snapshot. A transaction records the project before a change; undo swaps it
//! back. Projects are small (a long edit is a few MB of JSON), so a clone per step is cheap and
//! makes every operation undoable without writing inverses.
//!
//! The Ask AI panel wraps one whole Claude message in a single transaction, so one Ctrl+Z
//! takes all of it back, and Stop rolls it back with `abort`.

use crate::project::Project;

struct Entry {
    label: String,
    before: Project,
}

pub struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    pending: Option<Entry>,
    depth: usize,
    pub limit: usize,
}

impl Default for History {
    fn default() -> Self {
        History { undo: Vec::new(), redo: Vec::new(), pending: None, depth: 0, limit: 500 }
    }
}

impl History {
    /// Start a transaction. Nested begins join the outer one.
    pub fn begin(&mut self, label: impl Into<String>, project: &Project) {
        if self.depth == 0 {
            self.pending = Some(Entry { label: label.into(), before: project.clone() });
        }
        self.depth += 1;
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
        let Some(entry) = self.pending.take() else { return false };
        // Compare without the revision, and without cloning the snapshot to do it.
        let rev = project.revision;
        project.revision = entry.before.revision;
        let same = entry.before == *project;
        project.revision = rev;
        if same {
            return false;
        }
        project.revision += 1;
        self.undo.push(entry);
        if self.undo.len() > self.limit {
            self.undo.remove(0);
        }
        self.redo.clear();
        true
    }

    /// Throw away everything since `begin` (Stop on an AI run, or a failed edit).
    pub fn abort(&mut self, project: &mut Project) {
        if let Some(entry) = self.pending.take() {
            let rev = project.revision + 1;
            let high = project.ids().peek();
            *project = entry.before;
            project.revision = rev;
            project.ids().bump_to(high);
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
            let before = project.clone();
            return match f(project) {
                Ok(v) => Ok(v),
                Err(e) => {
                    let high = project.ids().peek();
                    *project = before;
                    project.ids().bump_to(high);
                    Err(e)
                }
            };
        }
        self.begin(label, project);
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
        self.undo.last().map(|e| e.label.as_str())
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
        let Some(e) = self.undo.pop() else { return false };
        let rev = project.revision + 1;
        let high = project.ids().peek();
        let now = std::mem::replace(project, e.before);
        project.revision = rev;
        project.ids().bump_to(high);
        self.redo.push(Entry { label: e.label, before: now });
        true
    }

    pub fn redo(&mut self, project: &mut Project) -> bool {
        let Some(e) = self.redo.pop() else { return false };
        let rev = project.revision + 1;
        let high = project.ids().peek();
        let now = std::mem::replace(project, e.before);
        project.revision = rev;
        project.ids().bump_to(high);
        self.undo.push(Entry { label: e.label, before: now });
        true
    }
}
