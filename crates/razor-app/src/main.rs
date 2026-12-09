//! Razor. The app-shell agent owns this file, `app.rs`, `ctx.rs`, `panel.rs`, `theme.rs`,
//! `timeline/` and `monitors/`. The panels agent owns `panels/`.

mod ctx;
mod panel;
mod panels;

use eframe::egui;

fn main() {
    let _ = std::mem::size_of::<ctx::AppCtx>();
    let _: Option<&dyn panel::Panel> = None;
    let _ = egui::Context::default;
    println!("Razor");
}
