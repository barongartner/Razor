//! The bottom bar: status messages on the left, the page switcher in the middle (Resolve keeps
//! its pages down here too), the save state on the right. Frame times and the GPU name only
//! show with View > Developer > Show Frame Times (or `RAZOR_FRAME_TIMES=1`).

use super::pages::Page;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Align2, CornerRadius, Rect, Sense, Stroke};
use std::time::{Duration, Instant};

/// Width of one page tab in the middle of the bar.
const PAGE_W: f32 = 84.0;

pub const STATUS_HOLD: Duration = Duration::from_secs(8);

#[derive(Default)]
pub struct StatusLine {
    pub message: String,
    pub at: Option<Instant>,
}

impl StatusLine {
    pub fn set(&mut self, msg: String) {
        self.message = msg;
        self.at = Some(Instant::now());
    }
    /// Time left before the message fades, so the app can sleep until then.
    pub fn remaining(&self) -> Option<Duration> {
        let at = self.at?;
        STATUS_HOLD.checked_sub(at.elapsed())
    }
}

/// Where the project stands on disk, for the calm indicator at the right.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SaveState {
    Saving,
    Unsaved,
    Saved,
    NeverSaved,
}

impl SaveState {
    pub fn label(self) -> &'static str {
        match self {
            SaveState::Saving => "Saving...",
            SaveState::Unsaved => "Edited",
            SaveState::Saved => "Saved",
            SaveState::NeverSaved => "Not saved yet",
        }
    }
}

pub struct StatusInfo<'a> {
    pub page: Page,
    pub save: SaveState,
    pub busy: bool,
    /// Developer readout (UI and timeline frame times, GPU); None hides it.
    pub dev: Option<(f32, f32, &'a str)>,
}

/// Returns a page the user clicked.
pub fn bar(ui: &mut egui::Ui, status: &StatusLine, info: &StatusInfo) -> Option<Page> {
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, theme::BG0);
    p.hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, theme::LINE));

    // The page tabs sit in the middle; the message and the busy dots stay left of them.
    let tabs_left = rect.center().x - PAGE_W * Page::ALL.len() as f32 / 2.0;
    let dots_x = tabs_left - 30.0;

    // Status message, fading out at the end of its hold. A long one ends in an ellipsis before
    // the page tabs (before the busy dots when they show); the whole text is its tooltip.
    if let Some(left) = status.remaining() {
        let a = (left.as_secs_f32() / 1.0).clamp(0.0, 1.0);
        let c = theme::alpha(theme::TEXT, 0.25 + 0.75 * a);
        let x0 = rect.left() + 10.0;
        let max_w = (if info.busy { dots_x - 10.0 } else { tabs_left - 12.0 }) - x0;
        if max_w > 20.0 {
            let mut job = egui::text::LayoutJob::single_section(status.message.clone(), egui::TextFormat::simple(theme::body(11.5), c));
            job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
            let g = p.layout_job(job);
            let r = Rect::from_min_size(pos2(x0, rect.center().y - g.size().y / 2.0), g.size());
            let cut = g.elided;
            p.galley(r.min, g, c);
            if cut {
                ui.interact(r, ui.scope_id().with("status_msg"), Sense::hover()).on_hover_text(&status.message);
            }
        }
    }
    if info.busy {
        let t = ui.input(|i| i.time) as f32;
        let x = dots_x;
        for k in 0..3 {
            let a = ((t * 4.0 - k as f32).sin() * 0.5 + 0.5).clamp(0.2, 1.0);
            p.circle_filled(pos2(x + k as f32 * 7.0, rect.center().y), 2.0, theme::alpha(theme::ACCENT, a));
        }
        ui.ctx().request_repaint_after(Duration::from_millis(60));
    }

    // Pages.
    let mut picked = None;
    let w = PAGE_W;
    let total = w * Page::ALL.len() as f32;
    let mut x = rect.center().x - total / 2.0;
    for page in Page::ALL {
        let r = Rect::from_min_size(pos2(x, rect.top() + 1.0), vec2(w, rect.height() - 1.0));
        let resp = ui.interact(r, ui.scope_id().with(("page", page.key())), Sense::click());
        let active = page == info.page;
        if resp.hovered() && !active {
            p.rect_filled(r, CornerRadius::ZERO, theme::BG2);
        }
        let color = if active { theme::TEXT } else if resp.hovered() { theme::TEXT_DIM } else { theme::TEXT_FAINT };
        p.text(r.center(), Align2::CENTER_CENTER, page.label(), if active { theme::semibold(12.0) } else { theme::medium(12.0) }, color);
        if active {
            p.hline((r.left() + 22.0)..=(r.right() - 22.0), r.top() + 1.5, Stroke::new(2.5, theme::ACCENT));
        }
        if resp.clicked() {
            picked = Some(page);
        }
        x += w;
    }

    // Right side: the save state, and the developer readout when it's on.
    let clip = Rect::from_min_max(pos2(rect.center().x + total / 2.0 + 10.0, rect.top()), rect.max);
    let pc = p.with_clip_rect(clip);
    let mut x = rect.right() - 12.0;
    let cy = rect.center().y;
    let (dot, text_c) = match info.save {
        SaveState::Saving => (theme::alpha(theme::ACCENT, 0.8), theme::TEXT_DIM),
        SaveState::Unsaved => (theme::ACCENT, theme::TEXT_DIM),
        SaveState::Saved => (theme::alpha(theme::OK, 0.85), theme::TEXT_FAINT),
        SaveState::NeverSaved => (theme::TEXT_DISABLED, theme::TEXT_FAINT),
    };
    let g = pc.layout_no_wrap(info.save.label().to_string(), theme::body(11.5), text_c);
    x -= g.size().x;
    pc.galley(pos2(x, cy - g.size().y / 2.0), g, text_c);
    pc.circle_filled(pos2(x - 8.0, cy), 3.0, dot);
    x -= 22.0;
    if let Some((ui_ms, tl_ms, gpu)) = info.dev {
        let s = format!("UI {ui_ms:>4.1} ms   Timeline {tl_ms:>4.1} ms   {gpu}");
        pc.text(pos2(x, cy), Align2::RIGHT_CENTER, s, theme::mono(10.5), theme::TEXT_FAINT);
    }
    picked
}
