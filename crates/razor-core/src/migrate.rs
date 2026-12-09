//! Project format versions and the migrations between them.
//!
//! `Project.version` is the format number (`PROJECT_VERSION` is what this build writes). Adding
//! a field with `#[serde(default)]` is not a format change: old files read with the default,
//! and an older Razor keeps the new field it doesn't know about (see `load`'s unknown-field
//! preservation). Bump the format only for a change old files can't be read through: a rename,
//! a field changing type or meaning, a restructure. Then:
//!
//! 1. Raise `PROJECT_VERSION` by one.
//! 2. Add a `Migration { from: old, to: new, .. }` to `MIGRATIONS` that rewrites the old JSON
//!    into the new shape (it works on `serde_json::Value`, before the typed model sees it, so
//!    it can read anything the old format had).
//! 3. Save a fixture of the new format in `tests/fixtures/` and keep every older one: the
//!    `fixtures` test loads all of them, forever.
//!
//! Files with no version at all read as format 1 (the first format; every file Razor has
//! written carries a version, so a missing one means a hand-made or cut-down file). A file
//! newer than this build is refused with a message that says so, unless the caller opens it
//! read-only.

use crate::project::PROJECT_VERSION;
use serde_json::Value;

/// One step from format `from` to format `to` (always `from + 1`).
#[derive(Copy, Clone)]
pub struct Migration {
    pub from: u32,
    pub to: u32,
    /// What it changes, for the load report ("format 1 to 2: tracks gain ...").
    pub what: &'static str,
    pub run: fn(&mut Value) -> Result<(), String>,
}

impl std::fmt::Debug for Migration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Migration({} to {}: {})", self.from, self.to, self.what)
    }
}

/// Every migration, oldest first. Format 1 is the first format, so there are none yet.
pub const MIGRATIONS: &[Migration] = &[];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MigrateError {
    #[error("this project is format {found}, from a newer Razor; this build reads formats up to {supported}. Update Razor to open it")]
    Newer { found: u32, supported: u32 },
    #[error("no migration from project format {0}; this build can't read it")]
    NoPath(u32),
    #[error("migrating the project from format {from} to {to} failed: {why}")]
    Step { from: u32, to: u32, why: String },
    #[error("the file isn't a project (it's JSON, but not an object)")]
    NotAnObject,
}

/// What `migrate` found and did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Migrated {
    /// Format the file said it was (after reading a missing or odd version as 1).
    pub found: u32,
    /// One line per step run.
    pub steps: Vec<String>,
    /// Notes about the version field itself (missing, not a number).
    pub notes: Vec<String>,
}

/// Read the format number out of project JSON. Missing, zero or unreadable reads as 1, with a
/// note saying so.
pub fn read_version(v: &Value) -> (u32, Option<String>) {
    match v.get("version") {
        None => (1, Some("the file has no format version; read as format 1".into())),
        Some(x) => {
            let n = x.as_u64().or_else(|| x.as_str().and_then(|s| s.trim().parse().ok())).or_else(|| x.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0).map(|f| f as u64));
            match n {
                Some(0) => (1, Some("the file says format 0; read as format 1".into())),
                Some(n) if n <= u32::MAX as u64 => (n as u32, x.as_u64().is_none().then(|| format!("the format version was written as {x}; read as {n}"))),
                Some(n) => (u32::MAX, Some(format!("the format version {n} is out of range"))),
                None => (1, Some(format!("the format version {x} isn't a number; read as format 1"))),
            }
        }
    }
}

/// Bring project JSON up to this build's format in place, with the built-in migrations.
pub fn migrate(v: &mut Value) -> Result<Migrated, MigrateError> {
    migrate_with(v, MIGRATIONS, PROJECT_VERSION)
}

/// `migrate` with an explicit migration list and target format (tests use their own chains).
pub fn migrate_with(v: &mut Value, steps: &[Migration], current: u32) -> Result<Migrated, MigrateError> {
    if !v.is_object() {
        return Err(MigrateError::NotAnObject);
    }
    let (found, note) = read_version(v);
    let mut out = Migrated { found, steps: Vec::new(), notes: note.into_iter().collect() };
    if found > current {
        return Err(MigrateError::Newer { found, supported: current });
    }
    let mut ver = found;
    while ver < current {
        let Some(step) = steps.iter().find(|m| m.from == ver) else { return Err(MigrateError::NoPath(ver)) };
        if step.to <= step.from {
            return Err(MigrateError::Step { from: step.from, to: step.to, why: "a migration must move the format forward".into() });
        }
        (step.run)(v).map_err(|why| MigrateError::Step { from: step.from, to: step.to, why })?;
        if !v.is_object() {
            return Err(MigrateError::Step { from: step.from, to: step.to, why: "the migration didn't leave an object".into() });
        }
        ver = step.to;
        v["version"] = Value::from(ver);
        out.steps.push(format!("format {} to {}: {}", step.from, step.to, step.what));
    }
    // Normalize an odd version field (missing, string) to the number the model expects.
    v["version"] = Value::from(ver);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // A pretend history: format 1 called it "title", format 2 renamed it "name", format 3 moved
    // every track's items into "clips".
    fn v1_to_2(v: &mut Value) -> Result<(), String> {
        let o = v.as_object_mut().ok_or("not an object")?;
        if let Some(t) = o.remove("title") {
            o.insert("name".into(), t);
        }
        Ok(())
    }
    fn v2_to_3(v: &mut Value) -> Result<(), String> {
        for t in v.get_mut("tracks").and_then(|t| t.as_array_mut()).into_iter().flatten() {
            let items = t.as_object_mut().ok_or("track isn't an object")?.remove("items").unwrap_or(json!([]));
            t["clips"] = items;
        }
        Ok(())
    }
    fn broken(_: &mut Value) -> Result<(), String> {
        Err("can't".into())
    }
    const CHAIN: &[Migration] = &[
        Migration { from: 2, to: 3, what: "items are clips", run: v2_to_3 },
        Migration { from: 1, to: 2, what: "title is name", run: v1_to_2 },
    ];

    #[test]
    fn runs_the_chain_in_order() {
        let mut v = json!({"version": 1, "title": "Reel", "tracks": [{"items": [1, 2]}]});
        let m = migrate_with(&mut v, CHAIN, 3).unwrap();
        assert_eq!(m.found, 1);
        assert_eq!(m.steps.len(), 2);
        assert_eq!(v, json!({"version": 3, "name": "Reel", "tracks": [{"clips": [1, 2]}]}));
        // Already current: untouched.
        let before = v.clone();
        assert!(migrate_with(&mut v, CHAIN, 3).unwrap().steps.is_empty());
        assert_eq!(v, before);
        // Starts part way.
        let mut v = json!({"version": 2, "name": "Reel", "tracks": []});
        assert_eq!(migrate_with(&mut v, CHAIN, 3).unwrap().steps, ["format 2 to 3: items are clips"]);
    }

    #[test]
    fn refuses_newer_and_gaps() {
        let mut v = json!({"version": 9});
        let e = migrate_with(&mut v, CHAIN, 3).unwrap_err();
        assert_eq!(e, MigrateError::Newer { found: 9, supported: 3 });
        assert!(e.to_string().contains("newer Razor"), "{e}");
        let mut v = json!({"version": 1});
        assert_eq!(migrate_with(&mut v, &CHAIN[..1], 3).unwrap_err(), MigrateError::NoPath(1));
        let bad = [Migration { from: 1, to: 2, what: "x", run: broken }];
        assert!(matches!(migrate_with(&mut json!({"version": 1}), &bad, 2), Err(MigrateError::Step { .. })));
        assert_eq!(migrate_with(&mut json!([1]), CHAIN, 3).unwrap_err(), MigrateError::NotAnObject);
    }

    #[test]
    fn odd_version_fields() {
        let mut v = json!({"name": "x"});
        let m = migrate_with(&mut v, &[], 1).unwrap();
        assert_eq!((m.found, m.notes.len()), (1, 1));
        assert_eq!(v["version"], 1);
        for (field, want) in [(json!("1"), 1), (json!(1.0), 1), (json!(0), 1), (json!(null), 1), (json!([]), 1)] {
            let mut v = json!({ "version": field });
            assert_eq!(read_version(&v).0, want, "{field}");
            migrate_with(&mut v, &[], 1).unwrap();
            assert_eq!(v["version"], 1);
        }
        assert_eq!(read_version(&json!({"version": 99_999_999_999u64})).0, u32::MAX);
        assert!(migrate_with(&mut json!({"version": -3}), &[], 1).is_ok());
    }

    #[test]
    fn the_real_chain_reaches_this_build() {
        // Every format from 1 up to PROJECT_VERSION has a step: bumping the format without a
        // migration fails here.
        let mut from = 1;
        while from < PROJECT_VERSION {
            let n = MIGRATIONS.iter().filter(|m| m.from == from).count();
            assert_eq!(n, 1, "format {from} needs exactly one migration");
            from += 1;
        }
        for m in MIGRATIONS {
            assert_eq!(m.to, m.from + 1, "{m:?}");
        }
        let mut v = json!({"version": 1});
        assert!(migrate(&mut v).is_ok());
    }
}
