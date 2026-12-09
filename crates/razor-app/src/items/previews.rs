//! Sequence > Render Previews and Delete Render Files (Premiere's Render In to Out, Resolve's
//! render cache), on razor-engine's render previews: the range is drawn by the compositor
//! (razor-render) and written to `<cache>/Render Previews` (`wire::preview_enc`), and playback
//! reads those files instead of compositing again until an edit changes a frame.
//!
//! The range: the sequence in and out marks, else the selected clips, else the whole sequence.
//! The render bar under the ruler is red where playback dropped frames, yellow where clips
//! carry effects or transitions (may play, may not), green where previews play.

use crate::app::RazorApp;
use crate::theme;
use eframe::egui::{self, Color32};
use razor_core::*;

pub const YELLOW: Color32 = Color32::from_rgb(0xE8, 0xC5, 0x3A);

/// What Render Previews renders: the in to out range, else the selection, else everything.
pub fn render_range(cx: &crate::ctx::AppCtx) -> Option<TimeRange> {
    let s = cx.sequence();
    let end = s.duration();
    if end <= Time::ZERO {
        return None;
    }
    if let (Some(i), Some(o)) = (s.mark_in, s.mark_out) {
        if o > i {
            return Some(TimeRange::new(i, o.min(end)));
        }
    }
    let sel: Vec<TimeRange> = cx.selection.items.iter().filter_map(|i| s.item(*i)).map(|i| i.range()).collect();
    if let (Some(a), Some(b)) = (sel.iter().map(|r| r.start).min(), sel.iter().map(|r| r.end).max()) {
        return Some(TimeRange::new(a, b));
    }
    Some(TimeRange::new(Time::ZERO, end))
}

pub fn render(app: &mut RazorApp) {
    if app.wire.is_none() {
        app.status.set("No GPU: previews can't be rendered".into());
        return;
    }
    let Some(r) = render_range(&app.cx) else {
        app.status.set("The sequence is empty: nothing to render".into());
        return;
    };
    if app.cx.playing {
        app.pause();
    }
    if let Some(w) = &app.wire {
        w.rt.program().render_previews(Some(r));
    }
    let rate = app.cx.rate();
    app.items.previews_started = true;
    app.status.set(format!("Rendering previews {} to {}", r.start.timecode(rate), r.end.timecode(rate)));
}

pub fn delete(app: &mut RazorApp) {
    if let Some(w) = &app.wire {
        w.rt.program().cancel_previews();
        w.rt.program().clear_previews();
        app.status.set("Render files deleted".into());
    }
}

/// Ranges in `a` not covered by any of `cut`.
pub fn subtract(a: &[TimeRange], cut: &[TimeRange]) -> Vec<TimeRange> {
    let mut out = Vec::new();
    for r in a {
        let mut parts = vec![*r];
        for c in cut {
            parts = parts
                .into_iter()
                .flat_map(|p| {
                    if !p.overlaps(*c) {
                        return vec![p];
                    }
                    let mut v = Vec::new();
                    if c.start > p.start {
                        v.push(TimeRange::new(p.start, c.start));
                    }
                    if c.end < p.end {
                        v.push(TimeRange::new(c.end, p.end));
                    }
                    v
                })
                .collect();
        }
        out.extend(parts.into_iter().filter(|p| !p.is_empty()));
    }
    out
}

/// Where the sequence has effects or transitions on picture: clips with effects beyond the
/// intrinsic ones, nested and multicam clips, and transitions.
pub fn effect_ranges(s: &Sequence) -> Vec<TimeRange> {
    const INTRINSIC: [&str; 2] = ["razor.transform", "razor.opacity"];
    let mut v = Vec::new();
    for t in s.video_tracks.iter().filter(|t| !t.hidden) {
        for it in t.items.iter().filter(|i| i.enabled) {
            let fx = it.effects.iter().any(|e| e.enabled && !INTRINSIC.contains(&e.kind.as_str()));
            if fx || matches!(it.kind, ItemKind::Nested { .. } | ItemKind::Multicam { .. }) {
                v.push(it.range());
            }
        }
        v.extend(t.transitions.iter().map(|x| x.range()));
    }
    v
}

/// The render bar: (range, color), drawn in order.
pub fn bar(s: &Sequence, heavy: &[TimeRange], rendered: &[TimeRange]) -> Vec<(TimeRange, Color32)> {
    let red = subtract(heavy, rendered);
    let mut cut = red.clone();
    cut.extend_from_slice(rendered);
    let yellow = subtract(&effect_ranges(s), &cut);
    let mut out: Vec<(TimeRange, Color32)> = yellow.into_iter().map(|r| (r, YELLOW)).collect();
    out.extend(red.into_iter().map(|r| (r, theme::DANGER)));
    out.extend(rendered.iter().map(|r| (*r, theme::OK)));
    out
}

/// Each frame: the render bar from the engine, and a status line while previews render.
pub fn frame(app: &mut RazorApp, ctx: &egui::Context) {
    let Some(w) = &app.wire else { return };
    let eng = w.rt.program();
    let (heavy, rendered) = (eng.heavy_ranges(), eng.rendered_ranges());
    let progress = eng.stats().preview_progress;
    app.timeline.render_bar = bar(app.cx.sequence(), &heavy, &rendered);
    match progress {
        Some(p) => {
            app.status.set(format!("Rendering previews: {:.0}%", p * 100.0));
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        None if app.items.previews_started => {
            app.items.previews_started = false;
            app.status.set("Render previews done".into());
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(a: f64, b: f64) -> TimeRange {
        TimeRange::new(Time::from_secs(a), Time::from_secs(b))
    }

    #[test]
    fn subtract_cuts_holes() {
        assert_eq!(subtract(&[r(0.0, 10.0)], &[r(2.0, 3.0), r(9.0, 12.0)]), vec![r(0.0, 2.0), r(3.0, 9.0)]);
        assert_eq!(subtract(&[r(0.0, 1.0)], &[r(0.0, 1.0)]), vec![]);
    }
}
