//! File > Revert To...: the open project's autosaves (every two minutes while it changes) and
//! saved versions (a copy of every manual save), newest first, each with its time and a short
//! summary of what changed since the version before it.
//!
//! - Open Read-Only shows a version in the editor without touching the open project. Edits are
//!   refused (any change snaps back), a banner offers Restore and Back, and Back puts the open
//!   project, its undo history and its path back exactly as they were.
//! - Restore replaces the open project's contents with the version as one undo step, so a
//!   restore is itself undoable, and the project keeps its path (Save writes it there).

use crate::app::RazorApp;
use crate::theme;
use eframe::egui::{self, RichText};
use razor_core::{History, Project, SequenceId, VersionInfo, VersionStore};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Autosave,
    Saved,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Autosave => "Autosave",
            Kind::Saved => "Saved",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub kind: Kind,
    pub info: VersionInfo,
    /// What changed since the version before it (or "First version").
    pub summary: String,
}

/// The open project as it was before a version was opened read-only.
pub struct Stash {
    project: Project,
    history: History,
    path: Option<PathBuf>,
    saved_revision: u64,
    seq: SequenceId,
    playhead: razor_core::Time,
}

#[derive(Default)]
pub struct State {
    pub open: bool,
    pub rows: Vec<Row>,
    pub loading: Option<Receiver<Vec<Row>>>,
    pub selected: Option<usize>,
    pub error: Option<String>,
    /// A version shown read-only: which one, its revision, and the project to go back to.
    pub viewing: Option<(Row, u64)>,
    pub stash: Option<Box<Stash>>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// "2026-12-09 21:14 UTC (5 min ago)".
pub fn when(ms: u64, now: u64) -> String {
    let s = razor_core::versions::stamp(ms);
    // "YYYY-MM-DD HH-MM-SS-mmm" -> "YYYY-MM-DD HH:MM".
    let short = format!("{} {}:{}", &s[..10], &s[11..13], &s[14..16]);
    let ago = now.saturating_sub(ms) / 1000;
    let rel = match ago {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", ago / 60),
        3600..=86_399 => format!("{} h ago", ago / 3600),
        _ => format!("{} days ago", ago / 86_400),
    };
    format!("{short} UTC ({rel})")
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

fn mmss(t: razor_core::Time) -> String {
    let s = t.secs().max(0.0);
    format!("{}:{:04.1}", (s / 60.0) as u64, s % 60.0)
}

/// A short, plain description of how `new` differs from `old`.
pub fn summary(old: &Project, new: &Project) -> String {
    let mut parts = Vec::new();
    let items = |p: &Project| p.sequences.iter().flat_map(|s| s.items().map(|i| (i.id, i.clone()))).collect::<BTreeMap<_, _>>();
    let (a, b) = (items(old), items(new));
    let added = b.keys().filter(|k| !a.contains_key(k)).count();
    let removed = a.keys().filter(|k| !b.contains_key(k)).count();
    let changed = b.iter().filter(|(k, v)| a.get(k).is_some_and(|o| o != *v)).count();
    if added > 0 {
        parts.push(format!("{} added", plural(added, "clip")));
    }
    if removed > 0 {
        parts.push(format!("{} removed", plural(removed, "clip")));
    }
    if changed > 0 {
        parts.push(format!("{} changed", plural(changed, "clip")));
    }
    let markers = |p: &Project| p.sequences.iter().map(|s| s.markers.len()).sum::<usize>();
    let (ma, mb) = (markers(old), markers(new));
    if mb > ma {
        parts.push(format!("{} added", plural(mb - ma, "marker")));
    } else if ma > mb {
        parts.push(format!("{} removed", plural(ma - mb, "marker")));
    }
    let tracks = |p: &Project| p.sequences.iter().map(|s| s.video_tracks.len() + s.audio_tracks.len()).sum::<usize>();
    let (ta, tb) = (tracks(old), tracks(new));
    if tb > ta {
        parts.push(format!("{} added", plural(tb - ta, "track")));
    } else if ta > tb {
        parts.push(format!("{} removed", plural(ta - tb, "track")));
    }
    if new.media.len() > old.media.len() {
        parts.push(format!("{} imported", plural(new.media.len() - old.media.len(), "file")));
    }
    if new.sequences.len() != old.sequences.len() {
        parts.push(format!("{} sequences (was {})", new.sequences.len(), old.sequences.len()));
    }
    let dur = |p: &Project| p.active_sequence.and_then(|s| p.sequence(s)).map(|s| s.duration()).unwrap_or_default();
    let (da, db) = (dur(old), dur(new));
    if da != db {
        parts.push(format!("length {} to {}", mmss(da), mmss(db)));
    }
    if parts.is_empty() {
        let mut o = old.clone();
        o.revision = new.revision;
        if o == *new { "No changes".into() } else { "Settings or effects changed".into() }
    } else {
        let mut s = parts.join(", ");
        if let Some(c) = s.get_mut(0..1) {
            c.make_ascii_uppercase();
        }
        s
    }
}

fn stores(app: &RazorApp) -> [(Kind, VersionStore); 2] {
    let stem = crate::shell::project_io::sanitize(&app.cx.project.name);
    [
        (Kind::Autosave, VersionStore::new(app.io.autosave_dir.clone(), &stem, crate::shell::project_io::AUTOSAVE_KEEP)),
        (Kind::Saved, VersionStore::new(app.io.versions_dir.clone(), &stem, crate::shell::project_io::SAVED_KEEP)),
    ]
}

/// Every version of the open project, newest first, with summaries. Disk work: run it off the
/// UI thread.
pub fn list(stores: &[(Kind, VersionStore)]) -> Result<Vec<Row>, String> {
    let mut all: Vec<(Kind, VersionInfo)> = Vec::new();
    for (k, s) in stores {
        all.extend(s.list().map_err(|e| e.to_string())?.into_iter().map(|v| (*k, v)));
    }
    all.sort_by(|a, b| b.1.saved_ms.cmp(&a.1.saved_ms));
    let loaded: Vec<Option<Project>> = all.iter().map(|(_, v)| Project::load(&v.path).ok()).collect();
    Ok(all
        .iter()
        .enumerate()
        .map(|(i, (k, v))| {
            let summary = match (&loaded[i], loaded.get(i + 1)) {
                (None, _) => "Couldn't read this version".into(),
                (Some(_), None) => "First version".into(),
                (Some(p), Some(Some(prev))) => summary(prev, p),
                (Some(_), Some(None)) => "Version before it is unreadable".into(),
            };
            Row { kind: *k, info: v.clone(), summary }
        })
        .collect())
}

pub fn open_dialog(app: &mut RazorApp, ctx: &egui::Context) {
    let st = &mut app.gaps.versions;
    st.open = true;
    st.selected = None;
    st.error = None;
    let stores = stores(app);
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let rows = list(&stores).unwrap_or_default();
        let _ = tx.send(rows);
        ctx.request_repaint();
    });
    app.gaps.versions.loading = Some(rx);
}

/// Load the version and show it read-only, keeping the open project to come back to.
pub fn view(app: &mut RazorApp, row: Row) {
    let p = match Project::load(&row.info.path) {
        Ok(p) => p,
        Err(e) => {
            app.status.set(format!("Couldn't open that version: {e}"));
            return;
        }
    };
    app.pause();
    if app.gaps.versions.stash.is_none() {
        let cx = &mut app.cx;
        let stash = Stash {
            project: std::mem::replace(&mut cx.project, Project::new("")),
            history: std::mem::take(&mut cx.history),
            path: cx.project_path.take(),
            saved_revision: cx.saved_revision,
            seq: cx.seq,
            playhead: cx.playhead,
        };
        app.gaps.versions.stash = Some(Box::new(stash));
    }
    app.cx.replace_project(p, None);
    app.timeline.fit();
    let rev = app.cx.project.revision;
    app.status.set(format!("Showing the {} version from {} read-only", row.kind.label().to_lowercase(), when(row.info.saved_ms, now_ms())));
    app.gaps.versions.viewing = Some((row, rev));
}

/// Put the open project back as it was before `view`.
pub fn back(app: &mut RazorApp) {
    let Some(s) = app.gaps.versions.stash.take() else { return };
    app.pause();
    app.gaps.versions.viewing = None;
    let s = *s;
    app.cx.replace_project(s.project, s.path);
    app.cx.history = s.history;
    app.cx.saved_revision = s.saved_revision;
    if app.cx.project.sequence(s.seq).is_some() {
        app.cx.seq = s.seq;
    }
    app.timeline.fit();
    app.seek(s.playhead);
    app.status.set("Back to the open project".into());
}

/// Replace the open project's contents with the version, as one undo step.
pub fn restore(app: &mut RazorApp, row: &Row) {
    let v = match Project::load(&row.info.path) {
        Ok(p) => p,
        Err(e) => {
            app.status.set(format!("Couldn't restore that version: {e}"));
            return;
        }
    };
    if app.gaps.versions.stash.is_some() {
        back(app);
    }
    app.pause();
    let label = format!("Restore {} Version", row.kind.label());
    let ok = app.cx.edit(&label, move |p| {
        let rev = p.revision;
        let high = p.ids().peek();
        *p = v;
        p.revision = rev;
        p.ids().keep_at_least(high);
        Ok::<(), razor_core::EditError>(())
    });
    if ok.is_some() {
        if app.cx.project.sequence(app.cx.seq).is_none() {
            app.cx.seq = app.cx.project.active_sequence.or_else(|| app.cx.project.sequences.first().map(|s| s.id)).expect("project has a sequence");
        }
        app.cx.prune_selection();
        app.timeline.fit();
        app.status.set(format!("Restored the version from {} (Ctrl+Z undoes it)", when(row.info.saved_ms, now_ms())));
    }
}

/// Once per frame: the dialog, the read-only banner, and the read-only guard.
pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    // Read-only guard: any change to a version being viewed snaps back.
    if let Some((row, rev)) = app.gaps.versions.viewing.clone() {
        if app.cx.project.revision != rev && !app.cx.history.in_transaction() {
            match Project::load(&row.info.path) {
                Ok(p) => {
                    let seq = app.cx.seq;
                    app.cx.replace_project(p, None);
                    if app.cx.project.sequence(seq).is_some() {
                        app.cx.seq = seq;
                    }
                    let r = app.cx.project.revision;
                    app.gaps.versions.viewing = Some((row.clone(), r));
                }
                Err(_) => back(app),
            }
            app.status.set("This version is read-only: Restore it to edit, or go Back to the open project".into());
        }
        banner(app, ctx, &row);
    }
    let st = &mut app.gaps.versions;
    if let Some(rx) = &st.loading {
        if let Ok(rows) = rx.try_recv() {
            st.rows = rows;
            st.loading = None;
            st.selected = (!st.rows.is_empty()).then_some(0);
        }
    }
    if !st.open {
        return;
    }
    let mut open = true;
    let mut act: Option<(bool, Row)> = None;
    let now = now_ms();
    let name = app.cx.project.name.clone();
    let st = &mut app.gaps.versions;
    egui::Window::new("Revert To")
        .id(egui::Id::unique("razor-revert-to"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(620.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(RichText::new(format!("Versions of \"{name}\"")).font(theme::semibold(13.0)));
            ui.label(RichText::new("Autosaves are kept every two minutes while you work; every Save keeps a saved version.").color(theme::TEXT_DIM));
            ui.add_space(6.0);
            if st.loading.is_some() {
                ui.label("Reading versions...");
                return;
            }
            if st.rows.is_empty() {
                ui.label(RichText::new("No versions yet. Save the project, or keep working: an autosave lands every two minutes.").color(theme::TEXT_DIM));
                return;
            }
            egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                egui::Grid::new("razor-versions").num_columns(3).striped(true).spacing([14.0, 6.0]).show(ui, |ui| {
                    ui.label(RichText::new("Kind").color(theme::TEXT_FAINT));
                    ui.label(RichText::new("When").color(theme::TEXT_FAINT));
                    ui.label(RichText::new("What changed").color(theme::TEXT_FAINT));
                    ui.end_row();
                    for (i, r) in st.rows.iter().enumerate() {
                        let sel = st.selected == Some(i);
                        let kind = RichText::new(r.kind.label()).color(if r.kind == Kind::Saved { theme::ACCENT } else { theme::TEXT_DIM });
                        if ui.selectable_label(sel, kind).clicked() {
                            st.selected = Some(i);
                        }
                        let w = ui.selectable_label(sel, when(r.info.saved_ms, now));
                        if w.clicked() {
                            st.selected = Some(i);
                        }
                        if w.double_clicked() {
                            act = Some((false, r.clone()));
                        }
                        if ui.selectable_label(sel, &r.summary).clicked() {
                            st.selected = Some(i);
                        }
                        ui.end_row();
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let pick = st.selected.and_then(|i| st.rows.get(i)).cloned();
                if ui.add_enabled(pick.is_some(), egui::Button::new("Open Read-Only")).clicked() {
                    act = pick.clone().map(|r| (false, r));
                }
                if ui.add_enabled(pick.is_some(), egui::Button::new(RichText::new("Restore").color(theme::ACCENT))).on_hover_text("Replace the open project with this version (one undo step)").clicked() {
                    act = pick.map(|r| (true, r));
                }
            });
        });
    if !open {
        app.gaps.versions.open = false;
    }
    if let Some((restore_it, row)) = act {
        app.gaps.versions.open = false;
        if restore_it {
            restore(app, &row);
        } else {
            view(app, row);
        }
    }
}

fn banner(app: &mut RazorApp, ctx: &egui::Context, row: &Row) {
    let mut act = 0;
    egui::Area::new(egui::Id::unique("razor-version-banner")).anchor(egui::Align2::CENTER_TOP, [0.0, 34.0]).order(egui::Order::Foreground).show(ctx, |ui| {
        egui::Frame::new().fill(theme::ACCENT_MUTED).stroke(egui::Stroke::new(1.0, theme::ACCENT)).corner_radius(4).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Read-only: {} version from {}", row.kind.label().to_lowercase(), when(row.info.saved_ms, now_ms()))).color(theme::TEXT));
                if ui.button("Restore This Version").clicked() {
                    act = 1;
                }
                if ui.button("Back to Open Project").clicked() {
                    act = 2;
                }
            });
        });
    });
    match act {
        1 => restore(app, row),
        2 => back(app),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{Time, TrackKind};

    #[test]
    fn summary_names_clips_markers_and_length() {
        let a = Project::new("P");
        let mut b = a.clone();
        let seq = b.active_sequence.unwrap();
        let t = b.sequence(seq).unwrap().video_tracks.first().map(|t| t.id).unwrap_or_else(|| b.add_track(seq, TrackKind::Video, None).unwrap());
        b.add_color_matte(seq, t, Time::ZERO, Time::from_secs(5.0), razor_core::Rgba::BLACK).unwrap();
        let s = summary(&a, &b);
        assert!(s.starts_with("1 clip added"), "{s}");
        assert!(s.contains("length 0:00.0 to 0:05.0"), "{s}");
        assert_eq!(summary(&a, &a), "No changes");
        assert!(!s.contains('\u{2013}') && !s.contains('\u{2014}'));
    }

    #[test]
    fn list_merges_autosaves_and_saves_newest_first() {
        let d = std::env::temp_dir().join(format!("razor-versions-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let auto = VersionStore::new(d.join("a"), "P", 10);
        let saved = VersionStore::new(d.join("s"), "P", 10);
        let mut p = Project::new("P");
        auto.save_at(&p, 1_000).unwrap();
        let seq = p.active_sequence.unwrap();
        let t = p.add_track(seq, TrackKind::Video, None).unwrap();
        p.add_color_matte(seq, t, Time::ZERO, Time::from_secs(2.0), razor_core::Rgba::BLACK).unwrap();
        saved.save_at(&p, 2_000).unwrap();
        let rows = list(&[(Kind::Autosave, auto), (Kind::Saved, saved)]).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, Kind::Saved);
        assert!(rows[0].summary.contains("1 clip added"), "{}", rows[0].summary);
        assert_eq!(rows[1].summary, "First version");
        let _ = std::fs::remove_dir_all(&d);
    }
}
