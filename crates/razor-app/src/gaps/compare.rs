//! Before and after on the Color page's program monitor. "Before" is the same frame with every
//! color tool (`razor.color.*` effects) switched off, drawn by `wire::render::Offline` on a
//! worker thread whenever the playhead, the grade or the monitor size changes; "after" is the
//! live program frame. Two layouts:
//!
//! - Wipe: before on the left of a divider you drag, after on the right.
//! - Side by side: before and after next to each other, each fitted to half the monitor.
//!
//! The Compare menu in the monitor's header and Ctrl+W (cycles Off, Wipe, Side by Side) turn
//! it on. While playing, the before frame holds at the last paused position.

use crate::app::RazorApp;
use crate::ctx::AppCtx;
use crate::shell::pages::Page;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, Id, Rect, Sense, Stroke, TextureId};
use razor_core::{Project, SequenceId, Time};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    Wipe,
    Side,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Off, Mode::Wipe, Mode::Side];
    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Compare Off",
            Mode::Wipe => "Wipe",
            Mode::Side => "Side by Side",
        }
    }
    pub fn next(self) -> Mode {
        match self {
            Mode::Off => Mode::Wipe,
            Mode::Wipe => Mode::Side,
            Mode::Side => Mode::Off,
        }
    }
}

/// Which before frame: project revision, sequence, time, pixel size.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub revision: u64,
    pub seq: SequenceId,
    pub time: Time,
    pub size: [u32; 2],
}

struct Job {
    key: Key,
    project: Arc<Project>,
}

struct Worker {
    tx: Sender<Job>,
    rx: Receiver<(Key, Result<Vec<u8>, String>)>,
}

/// Lives on `AppCtx` so the program monitor can draw it.
pub struct Compare {
    pub mode: Mode,
    /// Divider position across the picture, 0 to 1.
    pub wipe: f32,
    /// The Color page is showing (compare only draws there).
    pub color_page: bool,
    /// What the monitor wants drawn now (set while drawing, sent by `tick`).
    pub want: Option<Key>,
    pub before: Option<(Key, egui::TextureHandle)>,
    pub error: Option<String>,
    sent: Option<Key>,
    worker: Option<Worker>,
}

impl Default for Compare {
    fn default() -> Self {
        Compare { mode: Mode::Off, wipe: 0.5, color_page: false, want: None, before: None, error: None, sent: None, worker: None }
    }
}

impl Compare {
    pub fn active(&self) -> bool {
        self.mode != Mode::Off && self.color_page
    }
}

/// The project with every color tool switched off.
pub fn ungraded(p: &Project) -> Project {
    let mut p = p.clone();
    for s in &mut p.sequences {
        for t in s.tracks_mut() {
            for it in &mut t.items {
                for e in &mut it.effects {
                    if e.kind.starts_with("razor.color.") {
                        e.enabled = false;
                    }
                }
            }
        }
    }
    p
}

/// Ctrl+W: Off, Wipe, Side by Side. Brings the Color page up if it isn't showing.
pub fn cycle(app: &mut RazorApp) {
    if app.page != Page::Color {
        app.set_page(Page::Color);
        if app.cx.compare.mode == Mode::Off {
            app.cx.compare.mode = Mode::Wipe;
        }
    } else {
        app.cx.compare.mode = app.cx.compare.mode.next();
    }
    let m = app.cx.compare.mode;
    app.status.set(format!("Before and after: {}", m.label()));
}

fn start_worker(gpu: razor_gpu::Gpu, ctx: egui::Context) -> Worker {
    let (tx, jobs) = channel::<Job>();
    let (done, rx) = channel();
    std::thread::Builder::new()
        .name("razor-compare".into())
        .spawn(move || {
            let mut off: Option<crate::wire::render::Offline> = None;
            while let Ok(mut job) = jobs.recv() {
                // Only the newest request matters.
                while let Ok(j) = jobs.try_recv() {
                    job = j;
                }
                let k = job.key;
                let o = off.get_or_insert_with(|| crate::wire::render::Offline::new(&gpu, job.project.clone(), k.seq));
                o.set_project(job.project, k.seq);
                let r = o.rgba(k.time, k.size[0], k.size[1]).map_err(|e| e.to_string());
                if done.send((k, r)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        })
        .expect("spawn compare worker");
    Worker { tx, rx }
}

/// Once per frame: follow the page, send the newest request, pick up finished frames.
pub fn tick(app: &mut RazorApp, ctx: &egui::Context) {
    app.cx.compare.color_page = app.page == Page::Color;
    if !app.cx.compare.active() {
        return;
    }
    if app.cx.compare.worker.is_none() {
        let Some(w) = &app.wire else {
            app.cx.compare.error = Some("No GPU renderer for the before frame".into());
            return;
        };
        app.cx.compare.worker = Some(start_worker(w.gpu.clone(), ctx.clone()));
    }
    let cmp = &mut app.cx.compare;
    if let Some(w) = &cmp.worker {
        while let Ok((k, r)) = w.rx.try_recv() {
            match r {
                Ok(px) => {
                    let img = egui::ColorImage::from_rgba_unmultiplied([k.size[0] as usize, k.size[1] as usize], &px);
                    let tex = ctx.load_texture("razor-compare-before", img, egui::TextureOptions::LINEAR);
                    cmp.before = Some((k, tex));
                    cmp.error = None;
                }
                Err(e) => cmp.error = Some(e),
            }
        }
    }
    // Paused only: playback keeps the last before frame.
    if app.cx.playing {
        return;
    }
    let Some(want) = cmp.want else { return };
    let have = cmp.before.as_ref().map(|b| b.0);
    if have == Some(want) || cmp.sent == Some(want) {
        return;
    }
    if let Some(w) = &cmp.worker {
        let project = Arc::new(ungraded(&app.cx.project));
        if w.tx.send(Job { key: want, project }).is_ok() {
            cmp.sent = Some(want);
        }
    }
}

/// The header control: a small menu next to Safe Margins.
pub fn header(ui: &mut egui::Ui, cx: &mut AppCtx, rect: Rect, id: Id) {
    let mut mode = cx.compare.mode;
    ui.put(rect, |ui: &mut egui::Ui| {
        egui::ComboBox::from_id_salt(id.with("compare"))
            .selected_text(if mode == Mode::Off { "Compare".to_string() } else { mode.label().to_string() })
            .width(rect.width() - 8.0)
            .show_ui(ui, |ui| {
                for m in Mode::ALL {
                    ui.selectable_value(&mut mode, m, m.label());
                }
            })
            .response
            .on_hover_text("Before and after (Ctrl+W)")
    });
    cx.compare.mode = mode;
}

/// Draw the program picture with compare on. Returns the rect the "after" picture took (for
/// the overlays), or None when compare is off (the caller draws as usual).
pub fn paint(ui: &mut egui::Ui, cx: &mut AppCtx, p: &egui::Painter, area: Rect, canvas: Rect, frame_px: [u32; 2], ppp: f32, after: TextureId, time: Time, id: Id) -> Option<Rect> {
    if !cx.compare.active() {
        return None;
    }
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let side = cx.compare.mode == Mode::Side;
    let (bc, ac) = if side {
        let gap = 6.0;
        let half = (area.width() - gap) / 2.0;
        let l = Rect::from_min_size(area.min, vec2(half, area.height()));
        let r = Rect::from_min_size(pos2(area.left() + half + gap, area.top()), vec2(half, area.height()));
        (crate::monitors::canvas_rect(l, frame_px, 0.0, ppp), crate::monitors::canvas_rect(r, frame_px, 0.0, ppp))
    } else {
        (canvas, canvas)
    };
    // Ask for a before frame the size it's drawn at (at most the canvas size).
    let w = ((bc.width() * ppp).round() as u32).clamp(16, frame_px[0].max(16));
    let h = ((w as f64 * frame_px[1] as f64 / frame_px[0].max(1) as f64).round() as u32).max(1);
    cx.compare.want = Some(Key { revision: cx.project.revision, seq: cx.seq, time, size: [w, h] });
    let before = cx.compare.before.as_ref().filter(|b| b.0.seq == cx.seq).map(|b| (b.1.id(), b.0 == cx.compare.want.unwrap()));
    p.image(after, ac, uv, Color32::WHITE);
    let label = |r: Rect, at: Align2, text: &str| {
        let pos = match at {
            Align2::LEFT_TOP => r.left_top() + vec2(8.0, 8.0),
            _ => r.right_top() + vec2(-8.0, 8.0),
        };
        let g = p.layout_no_wrap(text.to_string(), theme::medium(11.0), theme::TEXT);
        let bg = at.anchor_size(pos, g.size()).expand2(vec2(5.0, 2.0));
        p.rect_filled(bg, CornerRadius::same(3), Color32::from_black_alpha(150));
        p.galley(bg.min + vec2(5.0, 2.0), g, theme::TEXT);
    };
    let stale = before.map(|b| !b.1).unwrap_or(true);
    let before_text = if stale && cx.compare.error.is_none() { "Before (updating)" } else { "Before" };
    if side {
        match before {
            Some((t, _)) => {
                p.image(t, bc, uv, Color32::WHITE);
            }
            None => {
                p.rect_filled(bc, CornerRadius::ZERO, Color32::BLACK);
            }
        }
        label(bc, Align2::LEFT_TOP, before_text);
        label(ac, Align2::RIGHT_TOP, "After");
    } else {
        let x = canvas.left() + canvas.width() * cx.compare.wipe.clamp(0.0, 1.0);
        let left = Rect::from_min_max(canvas.min, pos2(x, canvas.bottom()));
        if let Some((t, _)) = before {
            p.with_clip_rect(left.intersect(area)).image(t, canvas, uv, Color32::WHITE);
        } else {
            p.with_clip_rect(left.intersect(area)).rect_filled(canvas, CornerRadius::ZERO, Color32::from_black_alpha(160));
        }
        // Divider with a grab handle.
        let line = Rect::from_center_size(pos2(x, canvas.center().y), vec2(12.0, canvas.height()));
        let r = ui.interact(line.intersect(area), id.with("compare-wipe"), Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if r.dragged() {
            if let Some(pos) = r.interact_pointer_pos() {
                cx.compare.wipe = ((pos.x - canvas.left()) / canvas.width().max(1.0)).clamp(0.0, 1.0);
            }
        }
        let col = if r.hovered() || r.dragged() { theme::ACCENT } else { Color32::WHITE };
        p.line_segment([pos2(x, canvas.top()), pos2(x, canvas.bottom())], Stroke::new(1.5, col));
        p.circle_filled(pos2(x, canvas.center().y), 6.0, col);
        label(canvas, Align2::LEFT_TOP, before_text);
        label(canvas, Align2::RIGHT_TOP, "After");
    }
    if let Some(e) = &cx.compare.error {
        p.text(bc.center_bottom() - vec2(0.0, 14.0), Align2::CENTER_CENTER, format!("Before frame: {e}"), theme::body(11.0), theme::DANGER);
    }
    Some(ac)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ungraded_turns_off_only_color_tools() {
        let mut p = Project::new("P");
        let seq = p.active_sequence.unwrap();
        let t = p.add_track(seq, razor_core::TrackKind::Video, None).unwrap();
        let it = p.add_color_matte(seq, t, Time::ZERO, Time::from_secs(1.0), razor_core::Rgba::BLACK).unwrap();
        p.add_effect(seq, it, "razor.color.basic", None).unwrap();
        p.add_effect(seq, it, "razor.blur.gaussian", None).unwrap();
        let u = ungraded(&p);
        let item = u.sequence(seq).unwrap().item(it).unwrap();
        let on: Vec<(&str, bool)> = item.effects.iter().map(|e| (e.kind.as_str(), e.enabled)).collect();
        assert!(on.contains(&("razor.color.basic", false)), "{on:?}");
        assert!(on.contains(&("razor.blur.gaussian", true)), "{on:?}");
    }

    #[test]
    fn cycle_order() {
        assert_eq!(Mode::Off.next(), Mode::Wipe);
        assert_eq!(Mode::Wipe.next(), Mode::Side);
        assert_eq!(Mode::Side.next(), Mode::Off);
    }
}
