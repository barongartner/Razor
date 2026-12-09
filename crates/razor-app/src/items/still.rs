//! File > Export > Frame as Image... (Premiere's Export Frame, Resolve's Grab Still > Export):
//! the program frame at the playhead, rendered at the sequence's full size by the same
//! razor-render path Ask AI's `look` uses, saved as PNG or JPEG. The folder defaults to the
//! one the project is saved in (the projects folder for an unsaved project), the name to the
//! sequence and timecode. "Import into project" puts the still in the bin, as Premiere does.

use crate::app::RazorApp;
use crate::theme;
use crate::wire::render::Offline;
use eframe::egui::{self, RichText};
use razor_core::*;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpg",
        }
    }
}

pub struct State {
    pub open: bool,
    pub name: String,
    pub folder: String,
    pub format: Format,
    pub import: bool,
    pub time: Time,
    pick: Option<crate::panels::dialogs::Pending<Option<PathBuf>>>,
    pub running: Option<Receiver<Result<PathBuf, String>>>,
    pub last: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        State { open: false, name: String::new(), folder: String::new(), format: Format::Png, import: false, time: Time::ZERO, pick: None, running: None, last: None }
    }
}

/// Where stills go unless the user picks another folder: next to the project file.
pub fn default_folder(app: &RazorApp) -> PathBuf {
    app.cx.project_path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(crate::shell::paths::projects_dir)
}

/// "Sequence 1 00;00;05;12" with characters Windows refuses in a file name swapped out.
pub fn default_name(seq: &str, t: Time, rate: Rate) -> String {
    let raw = format!("{seq} {}", t.timecode(rate));
    raw.chars().map(|c| if matches!(c, ':' | '/' | '\\' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect::<String>().trim().to_string()
}

pub fn open(app: &mut RazorApp) {
    let s = app.cx.sequence();
    let name = default_name(&s.name, app.cx.playhead, s.settings.rate);
    let folder = if app.items.still.folder.is_empty() || !Path::new(&app.items.still.folder).is_dir() { default_folder(app).display().to_string() } else { app.items.still.folder.clone() };
    let st = &mut app.items.still;
    st.open = true;
    st.name = name;
    st.folder = folder;
    st.time = app.cx.playhead;
    st.last = None;
}

/// The file `st` names, with the format's extension.
pub fn target(st: &State) -> PathBuf {
    let name = st.name.trim();
    let name = name.strip_suffix(".png").or_else(|| name.strip_suffix(".jpg")).or_else(|| name.strip_suffix(".jpeg")).unwrap_or(name);
    Path::new(&st.folder).join(format!("{name}.{}", st.format.ext()))
}

/// Render the frame and write it. Blocks.
pub fn write(gpu: &razor_gpu::Gpu, p: Arc<Project>, seq: SequenceId, t: Time, path: &Path, format: Format) -> Result<(), String> {
    let (w, h) = p.sequence(seq).map(|s| (s.settings.width, s.settings.height)).ok_or("no sequence")?;
    let mut off = Offline::new(gpu, p, seq);
    let px = off.rgba(t, w, h).map_err(|e| e.to_string())?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    match format {
        Format::Png => image::RgbaImage::from_raw(w, h, px).ok_or("short frame")?.save(path).map_err(|e| e.to_string()),
        Format::Jpeg => {
            let rgb: Vec<u8> = px.chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
            let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
            image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(f), 95).encode(&rgb, w, h, image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())
        }
    }
}

pub fn start(app: &mut RazorApp, ctx: &egui::Context) {
    let Some(gpu) = app.wire.as_ref().map(|w| w.gpu.clone()) else {
        app.items.still.last = Some("No GPU: frames can't be rendered".into());
        return;
    };
    let st = &app.items.still;
    if st.name.trim().is_empty() {
        app.items.still.last = Some("Give the image a name".into());
        return;
    }
    let path = target(st);
    let (p, seq, t, fmt) = (Arc::new(app.cx.project.clone()), app.cx.seq, st.time, st.format);
    let (tx, rx) = channel();
    let ctx2 = ctx.clone();
    std::thread::Builder::new()
        .name("razor-export-frame".into())
        .spawn(move || {
            let _ = tx.send(write(&gpu, p, seq, t, &path, fmt).map(|_| path));
            ctx2.request_repaint();
        })
        .expect("spawn export frame");
    app.items.still.running = Some(rx);
    app.items.still.last = Some("Rendering...".into());
}

pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    if let Some(rx) = &app.items.still.running {
        match rx.try_recv() {
            Ok(r) => {
                app.items.still.running = None;
                let msg = match r {
                    Ok(path) => {
                        if app.items.still.import {
                            if let Some(pr) = app.prober.clone() {
                                app.importer.start(pr, vec![path.clone()], None, ctx.clone());
                            }
                        }
                        app.items.still.open = false;
                        format!("Saved {}", path.display())
                    }
                    Err(e) => format!("Couldn't export the frame: {e}"),
                };
                app.status.set(msg.clone());
                app.items.still.last = Some(msg);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(50)),
            Err(_) => app.items.still.running = None,
        }
    }
    if let Some(pk) = &app.items.still.pick {
        if let Some(r) = pk.poll() {
            app.items.still.pick = None;
            if let Some(d) = r {
                app.items.still.folder = d.display().to_string();
            }
        }
    }
    if !app.items.still.open {
        return;
    }
    let rate = app.cx.rate();
    let (mut keep, mut go, mut browse) = (true, false, false);
    let busy = app.items.still.running.is_some();
    let st = &mut app.items.still;
    egui::Window::new("Export Frame").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_min_width(440.0);
        ui.label(RichText::new(format!("Program frame at {}", st.time.timecode(rate))).color(theme::TEXT_DIM));
        ui.add_space(4.0);
        egui::Grid::new("still-grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut st.name).desired_width(320.0));
            ui.end_row();
            ui.label("Format");
            ui.horizontal(|ui| {
                ui.radio_value(&mut st.format, Format::Png, "PNG");
                ui.radio_value(&mut st.format, Format::Jpeg, "JPEG");
            });
            ui.end_row();
            ui.label("Folder");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut st.folder).desired_width(250.0));
                if ui.button("Browse...").clicked() {
                    browse = true;
                }
            });
            ui.end_row();
        });
        ui.checkbox(&mut st.import, "Import into project");
        if let Some(m) = &st.last {
            ui.label(RichText::new(m).color(theme::TEXT_DIM));
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new("Export")).clicked() {
                go = true;
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep = false;
            }
        });
    });
    if browse {
        st.pick = Some(crate::panels::dialogs::pick_folder(ctx, "Export frame to"));
    }
    app.items.still.open = keep;
    if go {
        start(app, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_file_names() {
        let n = default_name("Reel: v2", Time::from_secs(5.5), Rate::FPS_30);
        assert_eq!(n, "Reel_ v2 00_00_05_15");
        let st = State { name: "shot.png".into(), folder: "/tmp/x".into(), format: Format::Jpeg, ..State::default() };
        assert_eq!(target(&st), PathBuf::from("/tmp/x/shot.jpg"));
    }
}
