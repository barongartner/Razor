//! Crash recovery journal: an append-only file next to the project holding every committed
//! edit since the last save, so after a crash (power cut, Razor killed, Windows update) the app
//! can put the project back exactly as it was at the last commit.
//!
//! How the app uses it:
//! - After opening or saving: `Journal::start(Journal::path_for(project_file), &project)`.
//!   This writes a fresh journal (atomically) holding the project as its base.
//! - After every committed change (a `History` commit, undo, redo, abort that changed
//!   something): `journal.record(&project, label)`. Only what changed since the last record is
//!   appended (a JSON patch, usually a few hundred bytes), then flushed to disk.
//! - After a save: `journal.start(..)` again (the edits are in the file now).
//! - On a clean close: `Journal::discard(path)`.
//! - On launch, for each project the app opens: `Journal::check(path, project_file)` says
//!   whether there's anything to bring back, and gives the recovered project.
//!
//! File format, all text: a header line `RAZOR-JOURNAL 1`, then one line per record,
//! `<B|E> <payload bytes> <crc32 hex> <payload JSON>`. `B` is the base project, `E` an edit:
//! `{"n": 3, "label": "Split", "revision": 41, "patch": [...]}` where each patch op is
//! `{"p": [path], "v": value}` (set) or `{"p": [path], "d": true}` (delete the key). A record
//! that is cut off or fails its checksum, and everything after it, is ignored: that's an edit
//! the crash interrupted, and recovery gives the state at the commit before it.

use crate::load::{LoadOptions, LoadReport};
use crate::project::Project;
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const HEADER: &str = "RAZOR-JOURNAL 1\n";

/// An open journal, appending edits.
pub struct Journal {
    path: PathBuf,
    file: File,
    last: Value,
    n: u64,
    fsync: bool,
    size: u64,
}

/// What `recover` found.
#[derive(Debug)]
pub struct Recovered {
    pub project: Project,
    /// Edits replayed on top of the base.
    pub edits: usize,
    /// Their labels, oldest first ("Split", "Ask AI: tighten the intro").
    pub labels: Vec<String>,
    /// Bytes at the end that were ignored (an edit cut off by the crash, or damage).
    pub ignored_bytes: u64,
    /// The load report of the recovered project (repairs, if the journal held something odd).
    pub report: LoadReport,
}

impl Journal {
    /// `Reel.razorproj` -> `Reel.razorproj.journal`.
    pub fn path_for(project_file: &Path) -> PathBuf {
        let mut s = project_file.as_os_str().to_owned();
        s.push(".journal");
        PathBuf::from(s)
    }

    /// Start a fresh journal at `path` with `project` as its base, replacing any old one.
    pub fn start(path: impl Into<PathBuf>, project: &Project) -> io::Result<Journal> {
        Journal::start_with(path, project, true)
    }

    /// `start`, choosing whether each record is flushed to the disk (`fsync`). Turning it off
    /// survives Razor crashing but not the power going.
    pub fn start_with(path: impl Into<PathBuf>, project: &Project, fsync: bool) -> io::Result<Journal> {
        let path = path.into();
        let base = project_value(project)?;
        let mut text = String::from(HEADER);
        text.push_str(&record('B', &serde_json::json!({ "project": base })));
        let opts = crate::atomic::SaveOptions { fsync, ..crate::atomic::SaveOptions::no_backup() };
        crate::atomic::write_atomic(&path, text.as_bytes(), &opts)?;
        let file = OpenOptions::new().append(true).open(&path)?;
        Ok(Journal { path, file, last: base, n: 0, fsync, size: text.len() as u64 })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Edits recorded since the base.
    pub fn edits(&self) -> u64 {
        self.n
    }
    /// Size of the journal file in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Append what changed since the last record. Returns false (and writes nothing) when
    /// nothing did. The record is on disk when this returns.
    pub fn record(&mut self, project: &Project, label: &str) -> io::Result<bool> {
        let now = project_value(project)?;
        let mut patch = Vec::new();
        diff(&self.last, &now, &mut Vec::new(), &mut patch);
        if patch.is_empty() {
            return Ok(false);
        }
        self.n += 1;
        let rec = record('E', &serde_json::json!({ "n": self.n, "label": label, "revision": project.revision, "patch": patch }));
        self.file.write_all(rec.as_bytes())?;
        if self.fsync {
            self.file.sync_data()?;
        }
        self.size += rec.len() as u64;
        self.last = now;
        Ok(true)
    }

    /// Delete the journal (clean close, or the user chose not to recover).
    pub fn discard(path: &Path) -> io::Result<()> {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Replay the journal at `path`. None when there's no journal or no readable base.
    pub fn recover(path: &Path) -> io::Result<Option<Recovered>> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(replay(&bytes))
    }

    /// What to offer on launch: the recovered project when the journal holds edits the project
    /// file doesn't have. None when there's no journal, it has no edits, or its result is
    /// what's already saved (the app crashed after saving, before starting a new journal).
    pub fn check(journal: &Path, project_file: &Path) -> io::Result<Option<Recovered>> {
        let Some(r) = Journal::recover(journal)? else { return Ok(None) };
        if r.edits == 0 {
            return Ok(None);
        }
        if let Ok((mut saved, _)) = Project::open(project_file, &LoadOptions::default()) {
            saved.revision = r.project.revision;
            if saved == r.project {
                return Ok(None);
            }
        }
        Ok(Some(r))
    }
}

fn project_value(p: &Project) -> io::Result<Value> {
    let mut v = serde_json::to_value(p).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    p.unknown.merge_into(&mut v);
    Ok(v)
}

fn record(tag: char, payload: &Value) -> String {
    let body = payload.to_string();
    format!("{tag} {} {:08x} {body}\n", body.len(), crc32(body.as_bytes()))
}

/// Read records until the first one that's cut off or damaged.
fn replay(bytes: &[u8]) -> Option<Recovered> {
    let mut pos = HEADER.len();
    if !bytes.starts_with(HEADER.as_bytes()) {
        return None;
    }
    let mut base: Option<Value> = None;
    let mut edits = 0;
    let mut labels = Vec::new();
    while let Some((tag, payload, next)) = next_record(bytes, pos) {
        match (tag, &mut base) {
            (b'B', None) => match payload.get("project") {
                Some(p) => base = Some(p.clone()),
                None => break,
            },
            (b'E', Some(v)) => {
                let Some(Value::Array(patch)) = payload.get("patch") else { break };
                let mut next_v = v.clone();
                if patch.iter().any(|op| !apply(&mut next_v, op)) {
                    break;
                }
                *v = next_v;
                edits += 1;
                labels.push(payload.get("label").and_then(|l| l.as_str()).unwrap_or("").to_string());
            }
            _ => break,
        }
        pos = next;
    }
    let base = base?;
    let text = base.to_string();
    let (project, report) = Project::load_robust(&text, &LoadOptions { allow_newer: true, ..Default::default() }).ok()?;
    Some(Recovered { project, edits, labels, ignored_bytes: (bytes.len() - pos) as u64, report })
}

/// One record at `pos`: (tag, payload, position after it). None if it's incomplete or bad.
fn next_record(b: &[u8], pos: usize) -> Option<(u8, Value, usize)> {
    let rest = b.get(pos..)?;
    let tag = *rest.first()?;
    if !matches!(tag, b'B' | b'E') || rest.get(1) != Some(&b' ') {
        return None;
    }
    let sp = rest[2..].iter().position(|c| *c == b' ')? + 2;
    let len: usize = std::str::from_utf8(&rest[2..sp]).ok()?.parse().ok()?;
    let crc_end = sp + 1 + 8;
    let crc = u32::from_str_radix(std::str::from_utf8(rest.get(sp + 1..crc_end)?).ok()?, 16).ok()?;
    if rest.get(crc_end) != Some(&b' ') {
        return None;
    }
    let body = rest.get(crc_end + 1..crc_end + 1 + len)?;
    if rest.get(crc_end + 1 + len) != Some(&b'\n') || crc32(body) != crc {
        return None;
    }
    let v: Value = serde_json::from_slice(body).ok()?;
    Some((tag, v, pos + crc_end + 2 + len))
}

/// Patch ops that turn `a` into `b`. Objects are compared key by key, arrays of the same
/// length element by element; anything else that differs is replaced whole.
fn diff(a: &Value, b: &Value, path: &mut Vec<Value>, out: &mut Vec<Value>) {
    if a == b {
        return;
    }
    match (a, b) {
        (Value::Object(ao), Value::Object(bo)) => {
            for k in ao.keys() {
                if !bo.contains_key(k) {
                    path.push(Value::from(k.as_str()));
                    out.push(serde_json::json!({ "p": path.clone(), "d": true }));
                    path.pop();
                }
            }
            for (k, bv) in bo {
                path.push(Value::from(k.as_str()));
                match ao.get(k) {
                    Some(av) => diff(av, bv, path, out),
                    None => out.push(serde_json::json!({ "p": path.clone(), "v": bv })),
                }
                path.pop();
            }
        }
        (Value::Array(aa), Value::Array(ba)) if aa.len() == ba.len() => {
            for (i, (av, bv)) in aa.iter().zip(ba).enumerate() {
                path.push(Value::from(i));
                diff(av, bv, path, out);
                path.pop();
            }
        }
        _ => out.push(serde_json::json!({ "p": path.clone(), "v": b })),
    }
}

/// Apply one patch op. False when it doesn't fit the document (a damaged journal).
fn apply(root: &mut Value, op: &Value) -> bool {
    let Some(Value::Array(path)) = op.get("p") else { return false };
    let Some((last, parent)) = path.split_last() else {
        // The whole document replaced.
        return match op.get("v") {
            Some(v) if v.is_object() => {
                *root = v.clone();
                true
            }
            _ => false,
        };
    };
    let mut cur = root;
    for seg in parent {
        cur = match (seg, cur) {
            (Value::String(k), Value::Object(o)) => match o.get_mut(k) {
                Some(x) => x,
                None => return false,
            },
            (Value::Number(i), Value::Array(a)) => match i.as_u64().and_then(|i| a.get_mut(i as usize)) {
                Some(x) => x,
                None => return false,
            },
            _ => return false,
        };
    }
    let delete = op.get("d").and_then(|d| d.as_bool()).unwrap_or(false);
    match (last, cur, op.get("v")) {
        (Value::String(k), Value::Object(o), _) if delete => o.remove(k).is_some(),
        (Value::String(k), Value::Object(o), Some(v)) => {
            o.insert(k.clone(), v.clone());
            true
        }
        (Value::Number(i), Value::Array(a), Some(v)) if !delete => match i.as_u64().and_then(|i| a.get_mut(i as usize)) {
            Some(x) => {
                *x = v.clone();
                true
            }
            None => false,
        },
        _ => false,
    }
}

/// CRC-32 (IEEE), the zip and PNG one.
pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    });
    let mut c = !0u32;
    for &b in data {
        c = t[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn crc_matches_the_standard() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn patches_rebuild_the_target() {
        let cases = [
            (json!({"a": 1, "b": [1, 2, 3], "c": {"d": 1}}), json!({"a": 2, "b": [1, 5, 3], "e": null})),
            (json!({"list": [1, 2]}), json!({"list": [1, 2, 3]})),
            (json!({"x": {"y": {"z": [1, {"k": 1}]}}}), json!({"x": {"y": {"z": [1, {"k": 2, "n": "new"}]}}})),
            (json!({"a": 1}), json!({"a": 1})),
            (json!({"a": [1]}), json!({"a": {"b": 1}})),
        ];
        for (a, b) in cases {
            let mut patch = Vec::new();
            diff(&a, &b, &mut Vec::new(), &mut patch);
            let mut x = a.clone();
            for op in &patch {
                assert!(apply(&mut x, op), "{op}");
            }
            assert_eq!(x, b, "{patch:?}");
        }
        // Ops that don't fit are refused, not panicked on.
        let mut x = json!({"a": [1]});
        for op in [json!({"p": ["a", 5], "v": 1}), json!({"p": ["zz", "y"], "v": 1}), json!({"p": [], "v": 3}), json!({"p": "a"}), json!({"p": ["a", "k"], "d": true})] {
            assert!(!apply(&mut x, &op), "{op}");
        }
        assert_eq!(x, json!({"a": [1]}));
    }
}
