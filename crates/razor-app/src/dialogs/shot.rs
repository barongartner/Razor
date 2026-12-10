//! Screenshot-mode steps for the media dialogs (`wire/script.rs` runs them after its own):
//!
//! - `RAZOR_SHOT_PHONE=<folder>`: open Import from iPhone or Camera with that folder as the
//!   device and wait for its scan. `RAZOR_SHOT_PHONE_IMPORT=1` then imports into the project
//!   and waits (destination: `RAZOR_SHOT_PHONE_DEST`, else the default).
//! - `RAZOR_SHOT_OFFLOAD=<card>|<dest>[|<dest2>]`: open Offload Card with those folders and run it.
//! - `RAZOR_SHOT_PRPROJ=<file.prproj>`: import a Premiere project (`RAZOR_SHOT_PRPROJ_INTO=current`
//!   merges into the open project, else it opens as a new one) and wait for the report.
//! - `RAZOR_SHOT_MANAGER=copy|archive|missing|unused|space`: open the Project Manager on a tab
//!   (`RAZOR_SHOT_MANAGER_PRESS=estimate,collect` presses those buttons in order; also `clean`,
//!   `preview`, `remove-unused`, `archive`).
//! - `RAZOR_SHOT_WORDS=<words.json>`: give the first media item that transcript (as if
//!   razor-analysis made it), so transcript search can be checked without the helper.
//! - `RAZOR_SHOT_SEARCH=<query>`: footage search in the media bin (`RAZOR_SHOT_SEARCH_OPEN=1`
//!   then opens the first hit in the source monitor, like a double-click).
//! - `RAZOR_SHOT_JOBS=1`: show the Jobs panel.
//! - `RAZOR_SHOT_DIALOG=phone|offload|premiere|manager`: just open that dialog.

use super::manager::Tab;
use super::premiere::Into;
use crate::app::RazorApp;
use eframe::egui;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum Step {
    Phone(PathBuf),
    WaitScan(Instant),
    PhoneImport,
    WaitImport(Instant),
    Offload(Vec<String>),
    WaitOffload(Instant),
    Prproj(PathBuf, Into),
    WaitPrproj(Instant),
    Manager(Tab, Vec<String>),
    WaitManager(Instant),
    Words(PathBuf),
    Search(String),
    OpenHit,
    WaitSearch(Instant),
    Jobs,
    Dialog(String),
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

pub fn from_env() -> Vec<Step> {
    let mut v = Vec::new();
    if let Some(d) = env("RAZOR_SHOT_DIALOG") {
        v.push(Step::Dialog(d));
    }
    if let Some(f) = env("RAZOR_SHOT_PHONE") {
        v.push(Step::Phone(PathBuf::from(f)));
        if env("RAZOR_SHOT_PHONE_IMPORT").is_some() {
            v.push(Step::PhoneImport);
        }
    }
    if let Some(o) = env("RAZOR_SHOT_OFFLOAD") {
        v.push(Step::Offload(o.split('|').map(|s| s.to_string()).collect()));
    }
    if let Some(p) = env("RAZOR_SHOT_PRPROJ") {
        let into = if env("RAZOR_SHOT_PRPROJ_INTO").map(|s| s.eq_ignore_ascii_case("current")).unwrap_or(false) { Into::Current } else { Into::NewProject };
        v.push(Step::Prproj(PathBuf::from(p), into));
    }
    if let Some(t) = env("RAZOR_SHOT_MANAGER") {
        let tab = match t.to_ascii_lowercase().as_str() {
            "archive" => Tab::Archive,
            "missing" => Tab::Missing,
            "unused" => Tab::Unused,
            "space" => Tab::Space,
            _ => Tab::Copy,
        };
        // RAZOR_SHOT_MANAGER_PRESS=estimate,collect presses those buttons in order.
        let press = env("RAZOR_SHOT_MANAGER_PRESS").map(|s| s.split(',').map(|x| x.trim().to_string()).collect()).unwrap_or_default();
        v.push(Step::Manager(tab, press));
    }
    if let Some(w) = env("RAZOR_SHOT_WORDS") {
        v.push(Step::Words(PathBuf::from(w)));
    }
    if let Some(q) = env("RAZOR_SHOT_SEARCH") {
        v.push(Step::Search(q));
        if env("RAZOR_SHOT_SEARCH_OPEN").is_some() {
            v.push(Step::OpenHit);
        }
    }
    if env("RAZOR_SHOT_JOBS").is_some() {
        v.push(Step::Jobs);
    }
    v
}

fn waited(t: Instant, secs: u64, what: &str) -> bool {
    if t.elapsed() > Duration::from_secs(secs) {
        eprintln!("script: gave up waiting for {what}");
        return true;
    }
    false
}

/// Run one step. False: not done yet, call again next frame (the step may have changed).
pub fn run(app: &mut RazorApp, ctx: &egui::Context, step: &mut Step) -> bool {
    match step {
        Step::Dialog(d) => {
            let o = match d.to_ascii_lowercase().as_str() {
                "phone" => super::Open::PhoneImport,
                "icloud" => super::Open::ICloudImport,
                "offload" => super::Open::OffloadCard,
                "premiere" => super::Open::Premiere,
                "manager" => super::Open::ProjectManager,
                _ => super::Open::Jobs,
            };
            super::request(ctx, o);
            eprintln!("script: open dialog {d}");
            true
        }
        Step::Phone(dir) => {
            let mut d = std::mem::take(&mut app.dialogs);
            d.phone.visible = true;
            d.phone.add_folder(dir.clone(), ctx);
            app.dialogs = d;
            eprintln!("script: phone import from folder {}", dir.display());
            *step = Step::WaitScan(Instant::now());
            false
        }
        Step::WaitScan(t) => {
            if app.dialogs.phone.scanning() && !waited(*t, 60, "the device scan") {
                return false;
            }
            eprintln!("script: device scanned: {}", app.dialogs.phone.describe());
            true
        }
        Step::PhoneImport => {
            if !app.dialogs.phone.ready() {
                return false;
            }
            let mut d = std::mem::take(&mut app.dialogs);
            if let Some(dest) = env("RAZOR_SHOT_PHONE_DEST") {
                d.phone.set_dest(&dest);
            }
            d.phone.start_import(app, ctx);
            app.dialogs = d;
            eprintln!("script: phone import started");
            *step = Step::WaitImport(Instant::now());
            false
        }
        Step::WaitImport(t) => {
            if app.dialogs.phone.importing() && !waited(*t, 300, "the import") {
                return false;
            }
            eprintln!("script: import done: {}; project has {} media in {} bins", app.dialogs.phone.describe(), app.cx.project.media.len(), app.cx.project.bins.len());
            true
        }
        Step::Offload(parts) => {
            let mut d = std::mem::take(&mut app.dialogs);
            d.offload.visible = true;
            let dests: Vec<&str> = parts.iter().skip(1).map(|s| s.as_str()).collect();
            d.offload.set(&parts[0], &dests);
            d.offload.start(app, ctx);
            app.dialogs = d;
            eprintln!("script: offload {} to {:?}", parts[0], dests);
            *step = Step::WaitOffload(Instant::now());
            false
        }
        Step::WaitOffload(t) => {
            if app.dialogs.offload.running() && !waited(*t, 300, "the offload") {
                return false;
            }
            eprintln!("script: offload done: {}", app.dialogs.offload.describe());
            true
        }
        Step::Prproj(p, into) => {
            let mut d = std::mem::take(&mut app.dialogs);
            d.premiere.start(app, ctx, p.clone(), *into);
            app.dialogs = d;
            eprintln!("script: Premiere import {} ({into:?})", p.display());
            *step = Step::WaitPrproj(Instant::now());
            false
        }
        Step::WaitPrproj(t) => {
            if app.dialogs.premiere.running() && !waited(*t, 120, "the Premiere import") {
                return false;
            }
            eprintln!("script: Premiere import done: {}", app.dialogs.premiere.describe());
            eprintln!("script: project now has {} media, {} sequences, {} bins; undo top {:?}", app.cx.project.media.len(), app.cx.project.sequences.len(), app.cx.project.bins.len(), app.cx.history.undo_label());
            true
        }
        Step::Manager(tab, press) => {
            app.dialogs.manager.open(&app.cx);
            app.dialogs.manager.tab = *tab;
            for p in press.iter() {
                app.dialogs.manager.press(p);
            }
            eprintln!("script: Project Manager on {tab:?}");
            *step = Step::WaitManager(Instant::now());
            false
        }
        Step::WaitManager(t) => {
            if app.dialogs.manager.working() && !waited(*t, 120, "the Project Manager") {
                return false;
            }
            // Give the tab's own first job (missing media, space report) a frame to start.
            if t.elapsed() < Duration::from_millis(400) {
                return false;
            }
            eprintln!("script: Project Manager: {}", app.dialogs.manager.describe());
            true
        }
        Step::Search(q) => {
            app.cx.media.bin_request = Some(q.clone());
            app.show_panel(crate::shell::pages::MEDIA);
            eprintln!("script: footage search \"{q}\"");
            *step = Step::WaitSearch(Instant::now());
            false
        }
        Step::WaitSearch(t) => {
            let s = &app.cx.media.search;
            if (app.cx.media.bin_request.is_some() || s.busy() || s.searched.is_empty()) && !waited(*t, 60, "the search") {
                return false;
            }
            eprintln!("script: search \"{}\": {} hits {}", s.searched, s.hits.len(), s.note);
            for h in s.hits.iter().take(5) {
                eprintln!("script:   {} {:.2}-{:.2} s {:?} {:.2}", h.name, h.range.start.secs(), h.range.end.secs(), h.why, h.score);
            }
            true
        }
        Step::Words(path) => {
            // A finished transcript for the first media item, as analysis cache (not an edit).
            let Some(m) = app.cx.project.media.first_mut() else { return true };
            m.analysis.insert(razor_core::AnalysisKind::Transcript, razor_core::AnalysisEntry { path: path.display().to_string(), status: razor_core::JobStatus::Done, error: None });
            app.cx.project.revision += 1;
            eprintln!("script: transcript {} on {}", path.display(), m.name);
            true
        }
        Step::OpenHit => {
            let Some(h) = app.cx.media.search.hits.first().cloned() else {
                eprintln!("script: no hit to open");
                return true;
            };
            super::search::open_source_at(&mut app.cx, h.media, h.best);
            eprintln!("script: opened {} in the source monitor at {:.2} s", h.name, h.best.secs());
            true
        }
        Step::Jobs => {
            app.show_panel("Jobs");
            true
        }
    }
}
