//! Core features the QA pass found without UI (QA.md): version history (File > Revert To...),
//! named workspaces (Window > Workspaces), before/after compare on the Color page, auto
//! ducking, voiceover recording and the audio clip inspector. The shell holds `Gaps` on
//! `RazorApp`, runs `frame` once per frame and hands menu picks to `menu`.

pub mod audio_clip;
pub mod compare;
pub mod duck;
pub mod record;
pub mod script;
pub mod versions;
pub mod workspaces;

use crate::app::RazorApp;
use eframe::egui;

/// Menu picks for this module (`MenuCmd::Gap`).
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    RevertTo,
    AutoDuck,
    RecordVoiceover,
    WorkspaceSaveAs,
    Workspace(String),
    WorkspaceDelete(String),
    WorkspaceReset,
}

#[derive(Default)]
pub struct Gaps {
    pub versions: versions::State,
    pub workspaces: workspaces::State,
    pub duck: duck::State,
    pub record: record::State,
}

pub fn menu(app: &mut RazorApp, ctx: &egui::Context, c: Cmd) {
    match c {
        Cmd::RevertTo => versions::open_dialog(app, ctx),
        Cmd::AutoDuck => duck::open(app),
        Cmd::RecordVoiceover => record::open(app),
        Cmd::WorkspaceSaveAs => {
            let cur = workspaces::current(app);
            app.gaps.workspaces.naming = Some(if cur == workspaces::DEFAULT { String::new() } else { cur });
        }
        Cmd::Workspace(n) => workspaces::switch(app, &n),
        Cmd::WorkspaceDelete(n) => workspaces::delete(app, &n),
        Cmd::WorkspaceReset => workspaces::reset(app),
    }
}

pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    versions::frame(app, ctx);
    compare::tick(app, ctx);
    duck::frame(app, ctx);
    record::frame(app, ctx);
    workspaces::frame(app, ctx);
}
