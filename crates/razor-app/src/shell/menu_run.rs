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
            MenuCmd::Group => {
                self.cx.edit("Group", |p| p.group_items(seq, &sel).map(|_| ()));
            }
            MenuCmd::Ungroup => {
                self.cx.edit("Ungroup", |p| p.ungroup_items(seq, &sel));
            }
            MenuCmd::Nest => {
                if let Some(r) = self.cx.edit("Nest", |p| p.nest_items(seq, &sel, "Nested Sequence")) {
                    self.cx.selection.items = r.items;
                }
            }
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
