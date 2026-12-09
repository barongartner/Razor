//! The bottom bar: status messages on the left, the page switcher in the middle (Resolve keeps
//! its pages down here too), frame time, GPU and save state on the right.

use super::pages::Page;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Align2, CornerRadius, Rect, Sense, Stroke};
use std::time::{Duration, Instant};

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

pub struct StatusInfo<'a> {
    pub page: Page,
    pub frame_ms: f32,
    pub timeline_ms: f32,
    pub gpu: &'a str,
    pub saved: &'a str,
    pub busy: bool,
}

/// Returns a page the user clicked.
pub fn bar(ui: &mut egui::Ui, status: &StatusLine, info: &StatusInfo) -> Option<Page> {
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, theme::BG0);
    p.hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, theme::LINE));

    // Status message, fading out at the end of its hold.
    if let Some(left) = status.remaining() {
        let a = (left.as_secs_f32() / 1.0).clamp(0.0, 1.0);
        let c = theme::alpha(theme::TEXT, 0.25 + 0.75 * a);
        let clip = Rect::from_min_max(rect.min, pos2(rect.center().x - 230.0, rect.bottom()));
        p.with_clip_rect(clip).text(pos2(rect.left() + 10.0, rect.center().y), Align2::LEFT_CENTER, &status.message, theme::body(11.5), c);
    }
    if info.busy {
        let t = ui.input(|i| i.time) as f32;
        let x = rect.center().x - 250.0;
        for k in 0..3 {
            let a = ((t * 4.0 - k as f32).sin() * 0.5 + 0.5).clamp(0.2, 1.0);
            p.circle_filled(pos2(x + k as f32 * 7.0, rect.center().y), 2.0, theme::alpha(theme::ACCENT, a));
        }
        ui.ctx().request_repaint_after(Duration::from_millis(60));
    }

    // Pages.
    let mut picked = None;
    let w = 84.0;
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

    // Right side.
    let right = format!("{}   UI {:.1} ms   timeline {:.1} ms   {}", info.saved, info.frame_ms, info.timeline_ms, info.gpu);
    let clip = Rect::from_min_max(pos2(rect.center().x + total / 2.0 + 10.0, rect.top()), rect.max);
    p.with_clip_rect(clip).text(pos2(rect.right() - 10.0, rect.center().y), Align2::RIGHT_CENTER, right, theme::body(11.0), theme::TEXT_FAINT);
    picked
}
