//! What `ctx.rs` and the media bin use from `dialogs/`, as no-ops, for the `panels` example
//! (it builds the panels without the rest of the app). Keep in step with `search::BinSearch`
//! and `Shared`.

#[derive(Default)]
pub struct Shared {
    pub bin_request: Option<String>,
}

pub mod search {
    use crate::ctx::AppCtx;
    use eframe::egui::Ui;

    #[derive(Default)]
    pub struct BinSearch {
        pub on: bool,
        pub enter: bool,
    }

    impl BinSearch {
        pub fn toggle_ui(&mut self, _ui: &mut Ui) {}
        pub fn hint(&self) -> &'static str {
            "Search name, notes, path"
        }
        pub fn hint_short(&self) -> &'static str {
            "Search"
        }
        pub fn take_request(&mut self, _cx: &mut AppCtx, _search: &mut String) {}
        pub fn results_ui(&mut self, _ui: &mut Ui, _cx: &mut AppCtx, _query: &str) {}
    }
}
