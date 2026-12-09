//! Menu picks that aren't keymap actions: clip grouping, nesting, labels, subclips, tracks,
//! generators, the developer readout and the user guide. `actions::menu_cmd` hands them here.

use super::menus::{MenuCmd, ShapeChoice};
use crate::app::{AfterConfirm, RazorApp};
use eframe::egui;
use razor_core::*;
use std::path::PathBuf;

impl RazorApp {
    pub fn menu_cmd_more(&mut self, ctx: &egui::Context, c: MenuCmd) {
        let seq = self.cx.seq;
        let sel = self.cx.selection.items.clone();
        match c {
            MenuCmd::RevertToSaved => {
                if let Some(p) = self.cx.project_path.clone() {
                    self.request(AfterConfirm::Open(Some(p)), ctx);
                }
            }
            MenuCmd::DeleteTrack(t) => {
                self.cx.edit("Delete Track", |p| p.remove_track(seq, t));
            }
            MenuCmd::Group => self.group_selection(),
            MenuCmd::Ungroup => self.ungroup_selection(),
            MenuCmd::Nest => self.nest_selection(),
            MenuCmd::MakeSubclip => {
                if let Some((m, Some(i), Some(o))) = self.cx.source {
                    let name = self.cx.project.media(m).map(|x| format!("{} Subclip", x.name)).unwrap_or_else(|| "Subclip".into());
                    if self.cx.edit("Make Subclip", |p| p.create_subclip(m, TimeRange::new(i, o), &name, None)).is_some() {
                        self.status.set(format!("Made \"{name}\" in the bin"));
                    }
                }
            }
            MenuCmd::SetLabel(l) => {
                self.cx.edit("Label", |p| p.set_items_label(seq, &sel, l));
            }
            MenuCmd::AddShape(kind) => {
                let id = match kind {
                    ShapeChoice::Rectangle => "razor.shape.rect",
                    ShapeChoice::Ellipse => "razor.shape.ellipse",
                    ShapeChoice::Line => "razor.shape.line",
                };
                let shape = crate::panels::shape_for(id).expect("shape id");
                let label = match kind {
                    ShapeChoice::Rectangle => "New Rectangle",
                    ShapeChoice::Ellipse => "New Ellipse",
                    ShapeChoice::Line => "New Line",
                };
                self.add_generated(label, move |p, track, at, d| p.add_shape(seq, track, at, d, shape));
            }
            MenuCmd::Xfer(x) => self.interchange.start(ctx, &self.cx, x),
            MenuCmd::OpenSequence(s) => {
                if self.cx.project.sequence(s).is_some() && s != self.cx.seq {
                    self.cx.seq = s;
                    self.cx.project.active_sequence = Some(s);
                    self.cx.selection = Default::default();
                    self.timeline.fit();
                }
            }
            MenuCmd::AddColorMatte => self.add_generated("New Color Matte", move |p, track, at, d| p.add_color_matte(seq, track, at, d, Rgba::BLACK)),
            MenuCmd::AddAdjustmentLayer => self.add_generated("New Adjustment Layer", move |p, track, at, d| p.add_adjustment_layer(seq, track, at, d)),
            MenuCmd::ToggleFrameTimes => self.show_frame_times = !self.show_frame_times,
            MenuCmd::Dialog(o) => crate::dialogs::request(ctx, o),
            MenuCmd::Gap(c) => crate::gaps::menu(self, ctx, c),
            MenuCmd::Item(c) => crate::items::menu(self, ctx, c),
            MenuCmd::AddEffect { kind, panel } => self.add_effect_to_clips(kind, panel),
            MenuCmd::UserGuide => match user_guide() {
                Some(p) => {
                    if let Err(e) = open_file(&p) {
                        self.status.set(format!("Couldn't open the user guide: {e}"));
                    }
                }
                None => self.status.set("The user guide isn't installed next to Razor".into()),
            },
            // The rest run in `actions::menu_cmd`.
            _ => {}
        }
    }

    /// Add `kind` to every selected clip on a track of its kind (video effects on video tracks,
    /// audio on audio), else to the clip under the playhead on the first targeted track, as one
    /// undo step, select them and show `panel`.
    fn add_effect_to_clips(&mut self, kind: &'static str, panel: &str) {
        let Some(d) = registry::get(kind) else { return };
        let tk = if d.kind == registry::EffectKind::Audio { TrackKind::Audio } else { TrackKind::Video };
        let seq = self.cx.seq;
        let s = self.cx.sequence();
        let on_kind = |id: &ItemId| s.track_of(*id).map(|t| t.kind == tk).unwrap_or(false);
        let mut items: Vec<ItemId> = self.cx.selection.items.iter().copied().filter(on_kind).collect();
        if items.is_empty() {
            let ph = self.cx.playhead;
            let mut tracks = crate::timeline::edit::targeted(&self.cx, tk);
            tracks.extend(s.tracks().filter(|t| t.kind == tk).map(|t| t.id));
            items.extend(tracks.iter().filter_map(|t| s.track(*t)).find_map(|t| t.item_at(ph).map(|i| t.items[i].id)));
        }
        if items.is_empty() {
            let what = if tk == TrackKind::Audio { "an audio" } else { "a video" };
            self.status.set(format!("Select {what} clip (or park the playhead over one) for {}", d.name));
            return;
        }
        let n = items.len();
        let list = items.clone();
        if self.cx.edit(&format!("Add {}", d.name), |p| list.iter().try_for_each(|i| p.add_effect(seq, *i, kind, None).map(|_| ()))).is_some() {
            self.cx.selection.items = items;
            self.show_panel(panel);
            self.status.set(format!("{} added to {n} clip{}", d.name, if n == 1 { "" } else { "s" }));
        }
    }

    /// Put a five second generated clip at the playhead on the first video track with room,
    /// adding a track when none has, and select it.
    fn add_generated(&mut self, label: &str, f: impl FnOnce(&mut Project, TrackId, Time, Time) -> EditResult<ItemId>) {
        let seq = self.cx.seq;
        let at = self.cx.playhead;
        let d = Time::from_secs(5.0);
        let r = TimeRange::at(at, d);
        let free = self.cx.sequence().video_tracks.iter().find(|t| !t.locked && !t.items.iter().any(|i| i.range().overlaps(r))).map(|t| t.id);
        let id = self.cx.edit(label, |p| {
            let track = match free {
                Some(t) => t,
                None => p.add_track(seq, TrackKind::Video, None)?,
            };
            f(p, track, at, d)
        });
        if let Some(id) = id {
            self.cx.selection.items = vec![id];
        }
    }
}

/// `docs/User Guide.md`, next to the exe (installed) or in the source tree (dev builds).
fn user_guide() -> Option<PathBuf> {
    let name = "User Guide.md";
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        dirs.extend(exe.ancestors().skip(1).take(4).map(|d| d.join("docs")));
    }
    dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs"));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn open_file(p: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let mut c = {
        let mut c = std::process::Command::new("explorer");
        c.arg(p);
        c
    };
    #[cfg(target_os = "macos")]
    let mut c = {
        let mut c = std::process::Command::new("open");
        c.arg(p);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut c = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(p);
        c
    };
    c.spawn().map(|_| ())
}
