//! Loading a project file robustly: never panic, keep everything that can be kept, and say
//! exactly what couldn't be.
//!
//! `Project::from_json` is strict (any problem is an error). `Project::load_robust` and
//! `Project::open` go through these stages:
//!
//! 1. Bytes to text: a byte-order mark is skipped, bytes that aren't UTF-8 become U+FFFD.
//! 2. Text to JSON: when the JSON is broken (a save cut off by a crash, a bit flipped on disk,
//!    a hand edit) everything up to the damage is kept: the text is cut back to the last
//!    complete value before the error and the open brackets are closed.
//! 3. Migration (`migrate`) up to this build's format. A newer format is refused unless the
//!    caller asks to open it read-only.
//! 4. JSON to the model, piece by piece: anything that doesn't read (an item of a kind this
//!    build doesn't know, a damaged media entry) is dropped on its own and listed, and the rest
//!    of its sequence, track or bin is kept.
//! 5. Unknown fields (written by a newer build that added a field without a format bump) are
//!    kept in `Project::unknown` and written back on save, so opening a file in an older Razor
//!    never strips them. Or, with `UnknownPolicy::Reject`, the load fails and lists them.
//! 6. `Project::repair` fixes broken invariants (see `ops/repair.rs`).
//!
//! The `LoadReport` says what happened at every stage, in lines the UI can show.

use crate::migrate::{self, MigrateError};
use crate::project::{Project, ProjectSettings};
use crate::sequence::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// What to do with fields this build doesn't know.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownPolicy {
    /// Keep them and write them back on save (the default).
    #[default]
    Preserve,
    /// Refuse the file, listing them.
    Reject,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoadOptions {
    pub unknown: UnknownPolicy,
    /// Open a file from a newer format read-only instead of refusing it. The project is marked
    /// `read_only` in the report and `Project::save` refuses to write it.
    pub allow_newer: bool,
    /// Run `Project::repair` after loading.
    pub repair: bool,
}

impl Default for LoadOptions {
    fn default() -> Self {
        LoadOptions { unknown: UnknownPolicy::Preserve, allow_newer: false, repair: true }
    }
}

/// Everything a load noticed. `is_clean()` when the file was read exactly as written.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LoadReport {
    /// File it came from (`open` only).
    pub path: Option<PathBuf>,
    /// The main file couldn't be read and this is its `.bak`.
    pub used_backup: bool,
    /// Something was lost from the main file and a backup exists (the UI can offer it).
    pub backup_available: Option<PathBuf>,
    /// Format the file said it was.
    pub format: u32,
    /// Migrations run, one line each.
    pub migrations: Vec<String>,
    /// Notes about the file itself (byte-order mark, bad bytes, odd version field).
    pub notes: Vec<String>,
    /// The JSON was broken; how much of it was kept.
    pub truncated: Option<String>,
    /// Parts that couldn't be read and were left out.
    pub dropped: Vec<String>,
    /// Fields this build doesn't know (kept, unless the policy rejects them).
    pub unknown_fields: Vec<String>,
    /// What repair changed.
    pub repaired: Vec<String>,
    /// Problems repair couldn't fix.
    pub unfixed: Vec<String>,
    /// From a newer format, opened read-only.
    pub read_only: bool,
}

impl LoadReport {
    /// Read exactly as written: nothing dropped, cut, repaired or unknown.
    pub fn is_clean(&self) -> bool {
        !self.used_backup
            && self.truncated.is_none()
            && self.dropped.is_empty()
            && self.unknown_fields.is_empty()
            && self.repaired.is_empty()
            && self.unfixed.is_empty()
            && !self.read_only
    }
    /// Something of the file didn't make it into the project.
    pub fn lost_data(&self) -> bool {
        self.truncated.is_some() || !self.dropped.is_empty()
    }
    /// Plain lines for a dialog, most important first.
    pub fn lines(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.used_backup {
            v.push("The project file couldn't be read, so its backup was opened.".into());
        }
        if self.read_only {
            v.push(format!("This project is from a newer Razor (format {}). It's open read-only.", self.format));
        }
        if let Some(t) = &self.truncated {
            v.push(format!("The file was damaged: {t}."));
        }
        v.extend(self.dropped.iter().map(|d| format!("Left out: {d}")));
        v.extend(self.unfixed.iter().map(|d| format!("Still wrong: {d}")));
        v.extend(self.repaired.iter().map(|d| format!("Fixed: {d}")));
        v.extend(self.unknown_fields.iter().map(|d| format!("Kept a setting this Razor doesn't know: {d}")));
        v.extend(self.migrations.iter().map(|d| format!("Updated the file format: {d}")));
        v.extend(self.notes.iter().cloned());
        if let Some(b) = &self.backup_available {
            v.push(format!("A backup is at {}.", b.display()));
        }
        v
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("couldn't read {path}: {err}")]
    Io { path: PathBuf, err: std::io::Error },
    #[error("the file isn't a Razor project: {0}")]
    NotAProject(String),
    #[error("{0}")]
    Format(#[from] MigrateError),
    #[error("the project has settings this Razor doesn't know: {}", .0.join(", "))]
    UnknownFields(Vec<String>),
}

// ---------------------------------------------------------------------------------------------
// Unknown fields

/// One step of a path into the project JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seg {
    Key(String),
    /// Array element with this `id` (follows the element through edits that reorder).
    Id(u64),
    /// Array element at this position (arrays whose elements have no id).
    Index(usize),
}

/// A field the model doesn't have, found while loading, put back when saving.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnknownField {
    /// The object holding it.
    pub path: Vec<Seg>,
    pub key: String,
    pub value: Value,
}

impl UnknownField {
    /// `sequences[s3].video_tracks[t5].glow`.
    pub fn describe(&self) -> String {
        let mut s = String::new();
        for seg in &self.path {
            match seg {
                Seg::Key(k) => {
                    if !s.is_empty() {
                        s.push('.');
                    }
                    s.push_str(k);
                }
                Seg::Id(id) => s.push_str(&format!("[id {id}]")),
                Seg::Index(i) => s.push_str(&format!("[{i}]")),
            }
        }
        if !s.is_empty() {
            s.push('.');
        }
        s.push_str(&self.key);
        s
    }
}

/// Fields kept from the file this project was loaded from. Never part of equality (they're
/// not something the user edits), cloned with the project.
#[derive(Clone, Debug, Default)]
pub struct UnknownFields(pub Vec<UnknownField>);

impl PartialEq for UnknownFields {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl UnknownFields {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Put the fields back into serialized project JSON. A field whose object is gone (the
    /// clip was deleted) goes with it; a field the model now writes itself is left alone.
    pub fn merge_into(&self, root: &mut Value) {
        for f in &self.0 {
            if let Some(Value::Object(o)) = resolve_mut(root, &f.path) {
                o.entry(f.key.clone()).or_insert_with(|| f.value.clone());
            }
        }
    }
}

fn resolve_mut<'a>(mut v: &'a mut Value, path: &[Seg]) -> Option<&'a mut Value> {
    for seg in path {
        v = match (seg, v) {
            (Seg::Key(k), Value::Object(o)) => o.get_mut(k)?,
            (Seg::Index(i), Value::Array(a)) => a.get_mut(*i)?,
            (Seg::Id(id), Value::Array(a)) => a.iter_mut().find(|x| x.get("id").and_then(|i| i.as_u64()) == Some(*id))?,
            _ => return None,
        };
    }
    Some(v)
}

/// Fields the model leaves out of the file when they hold their default
/// (`skip_serializing_if`), so their absence from the output doesn't make them unknown. Add a
/// field here when you give it `skip_serializing_if`.
pub const SKIPPED_WHEN_DEFAULT: &[&str] = &["keys", "remap", "track", "matte_prompt", "matte_refine", "points", "rect"];

/// Keys in `input` the model didn't write back in `output`.
pub fn find_unknown(input: &Value, output: &Value) -> Vec<UnknownField> {
    let mut out = Vec::new();
    diff(input, output, &mut Vec::new(), &mut out);
    out
}

fn ids_of(a: &[Value]) -> Option<Vec<u64>> {
    let ids: Vec<u64> = a.iter().map(|x| x.get("id").and_then(|i| i.as_u64())).collect::<Option<_>>()?;
    let mut u = ids.clone();
    u.sort_unstable();
    u.dedup();
    (u.len() == ids.len()).then_some(ids)
}

fn diff(a: &Value, b: &Value, path: &mut Vec<Seg>, out: &mut Vec<UnknownField>) {
    match (a, b) {
        (Value::Object(ao), Value::Object(bo)) => {
            for (k, av) in ao {
                match bo.get(k) {
                    Some(bv) => {
                        path.push(Seg::Key(k.clone()));
                        diff(av, bv, path, out);
                        path.pop();
                    }
                    None if SKIPPED_WHEN_DEFAULT.contains(&k.as_str()) => {}
                    None => out.push(UnknownField { path: path.clone(), key: k.clone(), value: av.clone() }),
                }
            }
        }
        (Value::Array(aa), Value::Array(ba)) => {
            if let Some(ids) = ids_of(aa) {
                for (id, av) in ids.iter().zip(aa) {
                    if let Some(bv) = ba.iter().find(|x| x.get("id").and_then(|i| i.as_u64()) == Some(*id)) {
                        path.push(Seg::Id(*id));
                        diff(av, bv, path, out);
                        path.pop();
                    }
                }
            } else if aa.len() == ba.len() {
                for (i, (av, bv)) in aa.iter().zip(ba).enumerate() {
                    path.push(Seg::Index(i));
                    diff(av, bv, path, out);
                    path.pop();
                }
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------------------------
// Broken JSON

/// Parse JSON, and when it's broken keep everything before the damage. Returns the value and,
/// when something was cut, a line saying how much.
pub fn parse_salvaging(text: &str) -> Result<(Value, Option<String>), String> {
    let first_err = match serde_json::from_str::<Value>(text) {
        Ok(v) => return Ok((v, None)),
        Err(e) => e,
    };
    if text.trim().is_empty() {
        return Err("the file is empty".into());
    }
    let mut limit = error_offset(text, &first_err);
    for _ in 0..32 {
        let Some(fixed) = close_prefix(text, limit) else { break };
        match serde_json::from_str::<Value>(&fixed.0) {
            Ok(v) => {
                let msg = format!(
                    "it breaks at byte {} of {} ({first_err}); everything before byte {} was kept",
                    error_offset(text, &first_err),
                    text.len(),
                    fixed.1
                );
                return Ok((v, Some(msg)));
            }
            // Cut further back and try again.
            Err(_) if fixed.1 > 0 => limit = fixed.1 - 1,
            Err(_) => break,
        }
    }
    Err(format!("nothing readable before the damage ({first_err})"))
}

fn error_offset(text: &str, e: &serde_json::Error) -> usize {
    if e.line() == 0 {
        return text.len();
    }
    let mut start = 0;
    for _ in 1..e.line() {
        match text[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return text.len(),
        }
    }
    (start + e.column()).min(text.len())
}

#[derive(Copy, Clone, PartialEq)]
enum Ctx {
    /// Object: waiting for a key (or `}` right after `{`).
    ObjKey,
    ObjColon,
    ObjValue,
    /// Object or array: a value just finished, waiting for `,` or the close.
    AfterValue,
    /// Array: waiting for a value (or `]` right after `[`).
    ArrValue,
}

/// Cut `text` back to the last point before `limit` where every open container could be closed
/// cleanly, and close them. Returns the new text and the cut position. Iterative, so deep
/// nesting can't overflow the stack.
fn close_prefix(text: &str, limit: usize) -> Option<(String, usize)> {
    let b = text.as_bytes();
    let limit = limit.min(b.len());
    // Stack of (is_object, state).
    let mut stack: Vec<(bool, Ctx)> = Vec::new();
    let mut best: Option<(usize, String)> = None;
    let closers = |stack: &[(bool, Ctx)]| stack.iter().rev().map(|(o, _)| if *o { '}' } else { ']' }).collect::<String>();
    let mut i = 0;
    while i < limit {
        let c = b[i];
        match c {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            b'{' | b'[' => {
                if !value_allowed(&stack) {
                    break;
                }
                stack.push((c == b'{', if c == b'{' { Ctx::ObjKey } else { Ctx::ArrValue }));
                i += 1;
                best = Some((i, closers(&stack)));
            }
            b'}' | b']' => {
                let Some((obj, st)) = stack.pop() else { break };
                let ok = (obj == (c == b'}')) && matches!(st, Ctx::AfterValue | Ctx::ObjKey | Ctx::ArrValue);
                if !ok {
                    break;
                }
                i += 1;
                if !value_done(&mut stack) {
                    // The whole document closed; whatever follows is the damage.
                    return Some((text[..i].to_string(), i));
                }
                best = Some((i, closers(&stack)));
            }
            b',' => {
                match stack.last_mut() {
                    Some((true, st @ Ctx::AfterValue)) => *st = Ctx::ObjKey,
                    Some((false, st @ Ctx::AfterValue)) => *st = Ctx::ArrValue,
                    _ => break,
                }
                i += 1;
            }
            b':' => {
                match stack.last_mut() {
                    Some((true, st @ Ctx::ObjColon)) => *st = Ctx::ObjValue,
                    _ => break,
                }
                i += 1;
            }
            b'"' => {
                // Find the closing quote.
                let mut j = i + 1;
                let mut closed = false;
                while j < limit {
                    match b[j] {
                        b'\\' => j += 2,
                        b'"' => {
                            closed = true;
                            break;
                        }
                        _ => j += 1,
                    }
                }
                if !closed {
                    break;
                }
                let is_key = matches!(stack.last(), Some((true, Ctx::ObjKey)));
                if is_key {
                    stack.last_mut().expect("checked").1 = Ctx::ObjColon;
                } else {
                    if !value_allowed(&stack) {
                        break;
                    }
                    if !value_done(&mut stack) {
                        // A whole document that is just a string.
                        return None;
                    }
                }
                i = j + 1;
                if !is_key {
                    best = Some((i, closers(&stack)));
                }
            }
            _ => {
                // Number or literal: runs to the next delimiter. It only counts as complete
                // when that delimiter is inside the limit (a number cut off at the end of the
                // file might be missing digits).
                if !value_allowed(&stack) {
                    break;
                }
                let mut j = i;
                while j < b.len() && !matches!(b[j], b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r' | b':' | b'"' | b'{' | b'[') {
                    j += 1;
                }
                if j >= limit || j == i {
                    break;
                }
                if !value_done(&mut stack) {
                    return None;
                }
                i = j;
                best = Some((i, closers(&stack)));
            }
        }
    }
    best.map(|(p, cl)| (format!("{}{cl}", &text[..p]), p))
}

fn value_allowed(stack: &[(bool, Ctx)]) -> bool {
    matches!(stack.last(), Some((true, Ctx::ObjValue)) | Some((false, Ctx::ArrValue)) | None)
}

/// Mark the innermost container as having just finished a value. False at the top level.
fn value_done(stack: &mut [(bool, Ctx)]) -> bool {
    match stack.last_mut() {
        Some((_, st)) => {
            *st = Ctx::AfterValue;
            true
        }
        None => false,
    }
}

/// Floats too big for an `f32` field become infinity, which JSON can't hold, so the next save
/// would be unreadable. Nothing in a project is that big; clamp them.
fn clamp_floats(v: &mut Value) -> usize {
    const BIG: f64 = 1e30;
    match v {
        Value::Number(n) if n.is_f64() => {
            let x = n.as_f64().unwrap_or(0.0);
            if x.abs() > BIG {
                *v = Value::from(BIG.copysign(x));
                return 1;
            }
            0
        }
        Value::Array(a) => a.iter_mut().map(clamp_floats).sum(),
        Value::Object(o) => o.values_mut().map(clamp_floats).sum(),
        _ => 0,
    }
}

// ---------------------------------------------------------------------------------------------
// JSON to the model, piece by piece

fn label(kind: &str, v: &Value) -> String {
    let name = v.get("name").and_then(|n| n.as_str()).map(|n| format!(" {n}")).unwrap_or_default();
    let id = v.get("id").map(|i| format!(" (id {i})")).unwrap_or_default();
    format!("{kind}{name}{id}")
}

fn read<T: DeserializeOwned>(v: &Value) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| e.to_string())
}

/// Read `v` with `children` emptied (so a broken child doesn't take its parent with it).
/// Returns the shell and the original children.
fn shell<T: DeserializeOwned>(v: &Value, children: &[(&str, Value)]) -> Result<(T, Map<String, Value>), String> {
    let Value::Object(o) = v else { return Err("not an object".into()) };
    let mut o = o.clone();
    let mut kids = Map::new();
    for (k, empty) in children {
        if let Some(x) = o.insert(k.to_string(), empty.clone()) {
            kids.insert(k.to_string(), x);
        }
    }
    Ok((read(&Value::Object(o))?, kids))
}

fn list<T: DeserializeOwned>(v: Option<&Value>, kind: &str, ctx: &str, dropped: &mut Vec<String>) -> Vec<T> {
    let Some(v) = v else { return Vec::new() };
    let Value::Array(a) = v else {
        if !v.is_null() {
            dropped.push(format!("{ctx}{kind} list (not a list)"));
        }
        return Vec::new();
    };
    a.iter()
        .filter_map(|x| match read::<T>(x) {
            Ok(t) => Some(t),
            Err(e) => {
                dropped.push(format!("{ctx}{}: {e}", label(kind, x)));
                None
            }
        })
        .collect()
}

fn list_with<T>(v: Option<&Value>, kind: &str, ctx: &str, dropped: &mut Vec<String>, f: impl Fn(&Value, &mut Vec<String>) -> Result<T, String>) -> Vec<T> {
    let Some(v) = v else { return Vec::new() };
    let Value::Array(a) = v else {
        if !v.is_null() {
            dropped.push(format!("{ctx}{kind} list (not a list)"));
        }
        return Vec::new();
    };
    a.iter()
        .filter_map(|x| match f(x, dropped) {
            Ok(t) => Some(t),
            Err(e) => {
                dropped.push(format!("{ctx}{}: {e}", label(kind, x)));
                None
            }
        })
        .collect()
}

fn salvage_media(v: &Value, dropped: &mut Vec<String>) -> Result<crate::media::MediaItem, String> {
    if let Ok(m) = read(v) {
        return Ok(m);
    }
    let (mut m, kids): (crate::media::MediaItem, _) =
        shell(v, &[("analysis", Value::Object(Map::new())), ("markers", Value::Array(vec![])), ("proxy", Value::Null)])?;
    let ctx = format!("{}: ", label("media", v));
    if let Some(p) = kids.get("proxy") {
        match read(p) {
            Ok(p) => m.proxy = p,
            Err(e) => dropped.push(format!("{ctx}proxy: {e}")),
        }
    }
    m.markers = list(kids.get("markers"), "marker", &ctx, dropped);
    if let Some(Value::Object(a)) = kids.get("analysis") {
        for (k, x) in a {
            // A kind of analysis this build doesn't have shows up as an unknown field.
            if read::<crate::media::AnalysisKind>(&Value::String(k.clone())).is_err() {
                continue;
            }
            let one = Value::Object(Map::from_iter([(k.clone(), x.clone())]));
            match read::<std::collections::BTreeMap<crate::media::AnalysisKind, crate::media::AnalysisEntry>>(&one) {
                Ok(e) => m.analysis.extend(e),
                Err(e) => dropped.push(format!("{ctx}{k} analysis: {e}")),
            }
        }
    }
    Ok(m)
}

fn salvage_item(v: &Value, dropped: &mut Vec<String>) -> Result<Item, String> {
    if let Ok(i) = read(v) {
        return Ok(i);
    }
    let (mut it, kids): (Item, _) = shell(v, &[("effects", Value::Array(vec![])), ("markers", Value::Array(vec![]))])?;
    let ctx = format!("{}: ", label("clip", v));
    it.effects = list(kids.get("effects"), "effect", &ctx, dropped);
    it.markers = list(kids.get("markers"), "marker", &ctx, dropped);
    Ok(it)
}

fn salvage_track(v: &Value, ctx: &str, dropped: &mut Vec<String>) -> Result<Track, String> {
    if let Ok(t) = read(v) {
        return Ok(t);
    }
    let empty = || Value::Array(vec![]);
    let (mut t, kids): (Track, _) = shell(v, &[("items", empty()), ("transitions", empty()), ("effects", empty())])?;
    let ctx = format!("{ctx}{}: ", label("track", v));
    t.items = list_with(kids.get("items"), "clip", &ctx, dropped, salvage_item);
    t.transitions = list(kids.get("transitions"), "transition", &ctx, dropped);
    t.effects = list(kids.get("effects"), "effect", &ctx, dropped);
    Ok(t)
}

fn salvage_captions(v: &Value, dropped: &mut Vec<String>) -> Result<CaptionTrack, String> {
    if let Ok(c) = read(v) {
        return Ok(c);
    }
    let (mut c, kids): (CaptionTrack, _) = shell(v, &[("cues", Value::Array(vec![]))])?;
    let ctx = format!("{}: ", label("captions", v));
    c.cues = list(kids.get("cues"), "cue", &ctx, dropped);
    Ok(c)
}

fn salvage_sequence(v: &Value, dropped: &mut Vec<String>) -> Result<Sequence, String> {
    if let Ok(s) = read(v) {
        return Ok(s);
    }
    let empty = || Value::Array(vec![]);
    let ctx = format!("{}: ", label("sequence", v));
    let kids_of = [
        ("video_tracks", empty()),
        ("audio_tracks", empty()),
        ("markers", empty()),
        ("captions", empty()),
        ("master_effects", empty()),
    ];
    let (mut s, kids): (Sequence, _) = match shell(v, &kids_of) {
        Ok(x) => x,
        Err(_) => {
            // The settings may be what's broken: use the defaults rather than lose the edit.
            let mut o = v.clone();
            if let Some(obj) = o.as_object_mut() {
                obj.insert("settings".into(), serde_json::to_value(SequenceSettings::default()).map_err(|e| e.to_string())?);
            }
            let r = shell(&o, &kids_of)?;
            dropped.push(format!("{ctx}settings (couldn't be read; the default canvas is used)"));
            r
        }
    };
    s.video_tracks = list_with(kids.get("video_tracks"), "track", &ctx, dropped, |x, d| salvage_track(x, &ctx, d));
    s.audio_tracks = list_with(kids.get("audio_tracks"), "track", &ctx, dropped, |x, d| salvage_track(x, &ctx, d));
    s.markers = list(kids.get("markers"), "marker", &ctx, dropped);
    s.captions = list_with(kids.get("captions"), "captions", &ctx, dropped, salvage_captions);
    s.master_effects = list(kids.get("master_effects"), "effect", &ctx, dropped);
    Ok(s)
}

/// Build a project out of whatever in `v` reads.
fn salvage_project(v: &Value, version: u32, dropped: &mut Vec<String>) -> Project {
    if let Ok(p) = read::<Project>(v) {
        return p;
    }
    let o = v.as_object().cloned().unwrap_or_default();
    let name = match o.get("name").and_then(|n| n.as_str()) {
        Some(n) => n.to_string(),
        None => {
            dropped.push("the project name".into());
            "Recovered project".into()
        }
    };
    let settings = match o.get("settings").map(read::<ProjectSettings>) {
        Some(Ok(s)) => s,
        None => ProjectSettings::default(),
        Some(Err(e)) => {
            dropped.push(format!("project settings ({e}); the defaults are used"));
            ProjectSettings::default()
        }
    };
    let base = serde_json::json!({
        "version": version,
        "name": name,
        "next_id": o.get("next_id").and_then(|n| n.as_u64()).unwrap_or(0),
        "revision": o.get("revision").and_then(|n| n.as_u64()).unwrap_or(0),
        "settings": serde_json::to_value(&settings).unwrap_or(Value::Null),
        "media": [], "bins": [], "sequences": [],
    });
    let mut p: Project = read(&base).expect("a bare project always reads");
    p.media = list_with(o.get("media"), "media", "", dropped, salvage_media);
    p.bins = list(o.get("bins"), "bin", "", dropped);
    p.smart_bins = list(o.get("smart_bins"), "smart bin", "", dropped);
    p.sequences = list_with(o.get("sequences"), "sequence", "", dropped, salvage_sequence);
    p.multicams = list(o.get("multicams"), "multicam", "", dropped);
    p.subclips = list(o.get("subclips"), "subclip", "", dropped);
    p.title_styles = list(o.get("title_styles"), "title style", "", dropped);
    p.adjustment_layers = list(o.get("adjustment_layers"), "adjustment layer", "", dropped);
    p.active_sequence = o.get("active_sequence").and_then(|a| read(a).ok()).flatten();
    p
}

/// True when `out` with `fields` put back still reads as a project.
fn reads_with(out: &Value, fields: &[UnknownField]) -> bool {
    let mut v = out.clone();
    UnknownFields(fields.to_vec()).merge_into(&mut v);
    serde_json::from_value::<Project>(v).is_ok()
}

impl Project {
    /// Load project JSON robustly. See the module docs. Errors only when there's nothing to
    /// open: not JSON at all, not a project, a newer format (unless `allow_newer`), or unknown
    /// fields under `UnknownPolicy::Reject`.
    pub fn load_robust(text: &str, opts: &LoadOptions) -> Result<(Project, LoadReport), LoadError> {
        let mut rep = LoadReport::default();
        let text = match text.strip_prefix('\u{feff}') {
            Some(t) => {
                rep.notes.push("the file starts with a byte-order mark (saved by a text editor?); skipped it".into());
                t
            }
            None => text,
        };
        let (mut v, cut) = parse_salvaging(text).map_err(LoadError::NotAProject)?;
        rep.truncated = cut;
        let Value::Object(o) = &v else { return Err(LoadError::NotAProject("it's JSON, but not a project".into())) };
        if !["version", "sequences", "next_id", "media"].iter().any(|k| o.contains_key(*k)) {
            return Err(LoadError::NotAProject("none of a project's fields are in it".into()));
        }

        match migrate::migrate(&mut v) {
            Ok(m) => {
                rep.format = m.found;
                rep.migrations = m.steps;
                rep.notes.extend(m.notes);
            }
            Err(MigrateError::Newer { found, .. }) if opts.allow_newer => {
                rep.format = found;
                rep.read_only = true;
            }
            Err(e) => return Err(e.into()),
        }
        let version = migrate::read_version(&v).0;

        let n = clamp_floats(&mut v);
        if n > 0 {
            rep.notes.push(format!("{n} number(s) too large for any setting were clamped"));
        }

        let mut p = salvage_project(&v, version, &mut rep.dropped);

        let out = serde_json::to_value(&p).unwrap_or(Value::Null);
        let mut unknown = find_unknown(&v, &out);
        if opts.unknown == UnknownPolicy::Reject && !unknown.is_empty() {
            return Err(LoadError::UnknownFields(unknown.iter().map(|u| u.describe()).collect()));
        }
        // Keep only what the model can carry: a key inside a map with a fixed set of keys (an
        // analysis kind this build doesn't have) would make the saved file unreadable here.
        if !unknown.is_empty() && !reads_with(&out, &unknown) {
            unknown.retain(|f| {
                let ok = reads_with(&out, std::slice::from_ref(f));
                if !ok {
                    rep.dropped.push(format!("{} (from a newer Razor; this one can't keep it)", f.describe()));
                }
                ok
            });
        }
        rep.unknown_fields = unknown.iter().map(|u| u.describe()).collect();
        p.unknown = UnknownFields(unknown);

        if opts.repair {
            let r = p.repair();
            rep.repaired = r.fixed;
            rep.unfixed = r.unfixed;
        }
        Ok((p, rep))
    }

    /// `load_robust` on raw bytes: bytes that aren't UTF-8 are replaced and noted.
    pub fn load_robust_bytes(bytes: &[u8], opts: &LoadOptions) -> Result<(Project, LoadReport), LoadError> {
        match std::str::from_utf8(bytes) {
            Ok(s) => Project::load_robust(s, opts),
            Err(_) => {
                let s = String::from_utf8_lossy(bytes);
                let bad = s.chars().filter(|c| *c == '\u{fffd}').count();
                let (p, mut r) = Project::load_robust(&s, opts)?;
                r.notes.push(format!("{bad} damaged character(s) in the file were replaced"));
                Ok((p, r))
            }
        }
    }

    /// Open a project file: robust load of `path`, falling back to `path.bak` when the main
    /// file can't be opened at all. When the main file opened but lost something and a backup
    /// exists, the report names it so the UI can offer it.
    pub fn open(path: &Path, opts: &LoadOptions) -> Result<(Project, LoadReport), LoadError> {
        let bak = crate::atomic::backup_path(path);
        let read_opts = crate::atomic::SaveOptions::default();
        let main = match crate::atomic::read_with_retry(path, &read_opts) {
            Ok(b) => Project::load_robust_bytes(&b, opts),
            Err(err) => Err(LoadError::Io { path: path.to_path_buf(), err }),
        };
        match main {
            Ok((p, mut r)) => {
                r.path = Some(path.to_path_buf());
                if r.lost_data() && bak.exists() {
                    r.backup_available = Some(bak);
                }
                Ok((p, r))
            }
            // A newer format or a refused unknown field is about the file's content, not damage:
            // the backup won't be better.
            Err(e @ (LoadError::Format(_) | LoadError::UnknownFields(_))) => Err(e),
            Err(main_err) => {
                let Ok(b) = std::fs::read(&bak) else { return Err(main_err) };
                match Project::load_robust_bytes(&b, opts) {
                    Ok((p, mut r)) => {
                        r.path = Some(bak);
                        r.used_backup = true;
                        r.notes.insert(0, format!("the project file couldn't be opened: {main_err}"));
                        Ok((p, r))
                    }
                    Err(_) => Err(main_err),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix(s: &str) -> Option<String> {
        parse_salvaging(s).ok().map(|(v, _)| v.to_string())
    }

    #[test]
    fn salvages_cut_json() {
        assert_eq!(fix(r#"{"a":1,"b":[1,2,{"c":"x"}]}"#).unwrap(), r#"{"a":1,"b":[1,2,{"c":"x"}]}"#);
        assert_eq!(fix(r#"{"a":1,"b":[1,2,{"c":"x"#).unwrap(), r#"{"a":1,"b":[1,2,{}]}"#);
        assert_eq!(fix(r#"{"a":1,"b":[1,2"#).unwrap(), r#"{"a":1,"b":[1]}"#, "a number at the very end may be cut");
        assert_eq!(fix(r#"{"a":1,"b":[1,2,"#).unwrap(), r#"{"a":1,"b":[1,2]}"#);
        assert_eq!(fix(r#"{"a":1,"b""#).unwrap(), r#"{"a":1}"#);
        assert_eq!(fix(r#"{"a":1,"b":"#).unwrap(), r#"{"a":1}"#);
        assert_eq!(fix(r#"{"a":"x\"y"#).unwrap(), r#"{}"#);
        assert_eq!(fix(r#"{"a":true,"b":nul"#).unwrap(), r#"{"a":true}"#);
        assert_eq!(fix("{").unwrap(), "{}");
        // Damage in the middle: everything before it.
        assert_eq!(fix(r#"{"a":1,"b":[1,2,#,3],"c":5}"#).unwrap(), r#"{"a":1,"b":[1,2]}"#);
        assert_eq!(fix(r#"{"a":1,"b":tru,"c":5}"#).unwrap(), r#"{"a":1}"#);
        assert!(fix("").is_none());
        assert!(fix("   ").is_none());
        assert!(fix("garbage").is_none());
        assert!(fix("\"just a string").is_none());
        // Deep nesting doesn't blow the stack.
        let deep = "[".repeat(100_000);
        let _ = parse_salvaging(&deep);
    }

    #[test]
    fn unknown_fields_round_trip() {
        let a = serde_json::json!({"x": 1, "glow": 2, "list": [{"id": 4, "new": true, "k": 1}], "pairs": [[1, {"z": 1}]], "remap": []});
        let b = serde_json::json!({"x": 1, "list": [{"id": 4, "k": 1}], "pairs": [[1, {}]]});
        let u = find_unknown(&a, &b);
        let names: Vec<String> = u.iter().map(|f| f.describe()).collect();
        assert_eq!(names, ["glow", "list[id 4].new", "pairs[0][1].z"]);
        let mut back = b.clone();
        UnknownFields(u).merge_into(&mut back);
        let mut want = a.clone();
        want.as_object_mut().unwrap().remove("remap");
        assert_eq!(back, want);
    }
}
