//! The editor's side of `desktop`: files from the command line and from later launches, and
//! the jump list kept in step with File > Open Recent.

use super::instance::Instance;
use super::jumplist;
use super::launch::Launch;
use crate::app::{AfterConfirm, RazorApp};
use eframe::egui;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Default)]
pub struct State {
    /// Launches from other Razor processes arrive here.
    instance: Option<Arc<Instance>>,
    /// Media named on this process's command line, imported once the window is up.
    startup_imports: Vec<PathBuf>,
    /// Media to import once this project finishes opening (a launch with a project and media).
    after_open: Option<(PathBuf, Vec<PathBuf>)>,
    jump: jumplist::Sync,
    frames: u64,
}

impl State {
    pub fn attach(&mut self, instance: Option<Arc<Instance>>, imports: Vec<PathBuf>, ctx: &egui::Context) {
        if let Some(i) = &instance {
            i.set_context(ctx);
        }
        self.instance = instance;
        self.startup_imports = imports;
    }
}

/// Raise the window: un-minimize, then focus. The launch that sent the files also raises it
/// from its side (Windows only lets the foreground process do that reliably).
fn to_front(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}

/// What to do with a launch: open the project (asking about unsaved changes first) and import
/// the media after it opened, or import the media into the open project.
pub fn handle(app: &mut RazorApp, l: Launch, ctx: &egui::Context) {
    let Launch { project, imports } = l;
    match project {
        Some(p) if app.cx.project_path.as_ref().is_some_and(|cur| same_file(cur, &p)) => {
            app.status.set(format!("{} is already open", p.display()));
            if !imports.is_empty() {
                app.import(imports, None, ctx);
            }
        }
        Some(p) => {
            app.desktop.after_open = (!imports.is_empty()).then(|| (p.clone(), imports));
            app.request(AfterConfirm::Open(Some(p)), ctx);
        }
        None if !imports.is_empty() => app.import(imports, None, ctx),
        None => {}
    }
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// Once a frame, early in `ui`.
pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    app.desktop.frames += 1;
    if app.desktop.frames == 2 {
        super::startup::record("first UI frame (layout)", std::time::Duration::from_secs_f32(app.frame_ms / 1000.0));
    }
    super::startup::ui_frame(ctx);
    // The playback runtime built during the first frame (wire::install_later).
    crate::wire::poll_pending(app, app.desktop.frames >= 2);
    // Command line media: after the first frame is on screen.
    if app.desktop.frames == 2 && !app.desktop.startup_imports.is_empty() {
        let files = std::mem::take(&mut app.desktop.startup_imports);
        app.import(files, None, ctx);
    }
    let launches: Vec<Launch> = app.desktop.instance.as_ref().map(|i| i.rx.try_iter().collect()).unwrap_or_default();
    for l in launches {
        // A bare `Razor.exe` launch just brings this window forward.
        to_front(ctx);
        if !l.is_empty() {
            handle(app, l, ctx);
        }
    }
    if cfg!(windows) && app.shooter.is_none() && app.desktop.jump.stale(&app.settings.recent) {
        let recent = app.settings.recent.clone();
        app.desktop.jump.update(&recent);
    }
}

/// A project finished opening: import the media that came with it.
pub fn on_opened(app: &mut RazorApp, path: &std::path::Path, ctx: &egui::Context) {
    if let Some((p, files)) = app.desktop.after_open.take() {
        if p == path {
            app.import(files, None, ctx);
        }
    }
}

/// Opening failed: drop the media that was waiting for it.
pub fn on_open_failed(app: &mut RazorApp, path: &std::path::Path) {
    if app.desktop.after_open.as_ref().is_some_and(|(p, _)| p == path) {
        app.desktop.after_open = None;
    }
}
