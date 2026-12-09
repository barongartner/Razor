//! Menu items QA round 2 found disabled (QA.md), built the way Premiere and Resolve do them:
//! File > Export > Frame as Image, Edit > Preferences, Clip > Audio Channels, Scale to Frame
//! Size, Set to Frame Size and Rename, Sequence > Render Previews, Titles > Auto Captions,
//! Audio > Normalize, and View > Show Waveforms / Show Thumbnails. Every edit is one undo step.
//! The shell holds `Items` on `RazorApp`, runs `frame` once per frame and hands menu picks to
//! `menu`.

pub mod autocap;
pub mod channels;
pub mod normalize;
pub mod prefs;
pub mod previews;
pub mod rename;
pub mod script;
pub mod still;

use crate::app::RazorApp;
use eframe::egui;

/// Menu picks for this module (`MenuCmd::Item`).
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    ToggleWaveforms,
    ToggleThumbnails,
    Rename,
    /// Clip > Scale to Frame Size: switch the transform's fit on (true) or off.
    ScaleToFrame(bool),
    SetToFrame,
    AudioChannels,
    Normalize,
    FrameAsImage,
    Preferences,
    RenderPreviews,
    DeleteRenderFiles,
    AutoCaptions,
}

#[derive(Default)]
pub struct Items {
    pub rename: rename::State,
    pub channels: channels::State,
    pub normalize: normalize::State,
    pub still: still::State,
    pub prefs: prefs::State,
    /// Render Previews was started and hasn't reported done yet.
    pub previews_started: bool,
    pub autocap: autocap::State,
    /// Scripted Ask AI tool call in flight (`item:aitool:`).
    pub ai_call: Option<std::sync::mpsc::Receiver<String>>,
}

pub fn menu(app: &mut RazorApp, _ctx: &egui::Context, c: Cmd) {
    match c {
        Cmd::ToggleWaveforms => {
            app.timeline.show_waveforms = !app.timeline.show_waveforms;
            app.settings_dirty = true;
            app.status.set(format!("Waveforms {}", if app.timeline.show_waveforms { "shown" } else { "hidden" }));
        }
        Cmd::Rename => rename::open(app),
        Cmd::AudioChannels => channels::open(app),
        Cmd::Normalize => normalize::open(app),
        Cmd::FrameAsImage => still::open(app),
        Cmd::Preferences => prefs::open(app),
        Cmd::RenderPreviews => previews::render(app),
        Cmd::DeleteRenderFiles => previews::delete(app),
        Cmd::AutoCaptions => autocap::open(app),
        Cmd::ScaleToFrame(on) => {
            let (seq, sel) = (app.cx.seq, app.cx.selection.items.clone());
            if let Some(n) = app.cx.edit("Scale to Frame Size", |p| p.scale_to_frame_size(seq, &sel, on)) {
                let what = if on { "scaled to the frame" } else { "at native size" };
                app.status.set(format!("{n} clip{} {what}", if n == 1 { "" } else { "s" }));
            }
        }
        Cmd::SetToFrame => {
            let (seq, sel) = (app.cx.seq, app.cx.selection.items.clone());
            if let Some(v) = app.cx.edit("Set to Frame Size", |p| p.set_to_frame_size(seq, &sel)) {
                let msg = match v.as_slice() {
                    [(_, pct)] => format!("Scale set to {pct:.1}% to fit the frame"),
                    _ => format!("{} clips set to the frame size", v.len()),
                };
                app.status.set(msg);
            }
        }
        Cmd::ToggleThumbnails => {
            app.timeline.show_thumbnails = !app.timeline.show_thumbnails;
            app.settings_dirty = true;
            app.status.set(format!("Thumbnails {}", if app.timeline.show_thumbnails { "shown" } else { "hidden" }));
        }
    }
}

pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    rename::frame(app, ctx);
    channels::frame(app, ctx);
    normalize::frame(app, ctx);
    still::frame(app, ctx);
    prefs::frame(app, ctx);
    previews::frame(app, ctx);
    autocap::frame(app, ctx);
}

/// Clip menu state for Scale to Frame Size: (any selected clip has a picture, all of those are
/// scaled to the frame, any differs from the frame size).
pub fn frame_size_state(cx: &crate::ctx::AppCtx) -> (bool, bool, bool) {
    let p = &cx.project;
    let s = cx.sequence();
    let pics: Vec<_> = cx.selection.items.iter().copied().filter(|i| p.item_picture_size(cx.seq, *i).is_some()).collect();
    let fitted = |i: &razor_core::ItemId| {
        s.item(*i).and_then(|it| it.effect("razor.transform")).and_then(|e| e.params.get("fit")).map(|f| !matches!(&f.value, razor_core::Value::Choice(c) if c == "none")).unwrap_or(true)
    };
    (!pics.is_empty(), !pics.is_empty() && pics.iter().all(fitted), pics.iter().any(|i| p.item_differs_from_frame(cx.seq, *i)))
}
