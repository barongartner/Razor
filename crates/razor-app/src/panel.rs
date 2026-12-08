//! A dockable panel. Owned by the app-shell agent; every panel in `panels/` implements it.

use crate::ctx::AppCtx;
use eframe::egui;

pub trait Panel {
    fn title(&self) -> &str;
    fn ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx);
}
