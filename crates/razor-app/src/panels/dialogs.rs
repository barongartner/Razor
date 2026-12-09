//! Native file dialogs on a worker thread, so the UI keeps drawing while one is open.

use eframe::egui;
use std::path::PathBuf;

pub struct Pending<T> {
    rx: crossbeam_channel::Receiver<T>,
}

impl<T: Send + 'static> Pending<T> {
    pub fn spawn(ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) -> Pending<T> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("razor-file-dialog".into())
            .spawn(move || {
                let _ = tx.send(f());
                ctx.request_repaint();
            })
            .expect("spawn dialog thread");
        Pending { rx }
    }

    /// The answer once the dialog closed.
    pub fn poll(&self) -> Option<T> {
        self.rx.try_recv().ok()
    }
}

/// Media files Razor imports.
pub const MEDIA_EXTS: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mxf", "mts", "m2ts", "png", "jpg", "jpeg", "heic", "tif", "tiff", "bmp", "webp", "wav", "mp3", "aac",
    "m4a", "flac", "ogg", "aif", "aiff",
];

pub fn pick_media(ctx: &egui::Context) -> Pending<Vec<PathBuf>> {
    Pending::spawn(ctx, || rfd::FileDialog::new().set_title("Import media").add_filter("Media", MEDIA_EXTS).add_filter("All files", &["*"]).pick_files().unwrap_or_default())
}

/// Pick one file. `exts` empty means any file.
pub fn pick_file(ctx: &egui::Context, title: &str, exts: &'static [&'static str]) -> Pending<Option<PathBuf>> {
    let title = title.to_string();
    Pending::spawn(ctx, move || {
        let mut d = rfd::FileDialog::new().set_title(title);
        if !exts.is_empty() {
            d = d.add_filter("Supported", exts);
        }
        d.pick_file()
    })
}

pub fn pick_folder(ctx: &egui::Context, title: &str) -> Pending<Option<PathBuf>> {
    let title = title.to_string();
    Pending::spawn(ctx, move || rfd::FileDialog::new().set_title(title).pick_folder())
}

pub fn save_file(ctx: &egui::Context, title: &str, suggested: PathBuf, ext: String) -> Pending<Option<PathBuf>> {
    let title = title.to_string();
    Pending::spawn(ctx, move || {
        let mut d = rfd::FileDialog::new().set_title(title);
        if let Some(dir) = suggested.parent() {
            d = d.set_directory(dir);
        }
        if let Some(name) = suggested.file_name().and_then(|n| n.to_str()) {
            d = d.set_file_name(name);
        }
        if !ext.is_empty() {
            d = d.add_filter(ext.to_uppercase(), &[ext.as_str()]);
        }
        d.save_file()
    })
}
