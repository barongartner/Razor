//! The Cut page: a fast, focused place to cut a sequence together. One big viewer (the clip in
//! the source, the whole bin as one long source tape, or the timeline), a compact media strip,
//! big buttons for the main edits, and two timelines from the same `TimelineView` as the Edit
//! page: an overview of the whole sequence that always fits, and a detail view that keeps the
//! playhead in the middle and moves the clips under it.
//!
//! On this page Delete ripples, dragging a clip edge ripples, and dropping a clip on another
//! one swaps them. No keyframes, effect stacks or track headers; the Edit page has all of that.

pub mod edits;
pub mod tape;

use crate::app::RazorApp;
use crate::ctx::Command;
use crate::monitors::{canvas_rect, FrameRequest, MonitorAction, MonitorKind};
use crate::panels::hooks::Picture;
use crate::panels::MediaDrag;
use crate::shell::dock::Focus;
use crate::shell::keymap::Action;
use crate::shell::widgets::{icon_button, timecode_field};
use crate::theme;
use crate::timeline::chrome::Chrome;
use crate::timeline::icons::{self, Icon};
use crate::timeline::TimelineView;
use edits::CutAct;
use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, UiBuilder};
use razor_core::*;
use tape::Tape;

/// What the viewer shows.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ViewMode {
    /// The clip picked in the media strip.
    Source,
    /// Every clip in the bin end to end.
    Tape,
    /// The sequence at the playhead.
    Timeline,
}

impl ViewMode {
    const ALL: [ViewMode; 3] = [ViewMode::Source, ViewMode::Tape, ViewMode::Timeline];
    fn label(self) -> &'static str {
        match self {
            ViewMode::Source => "Source",
            ViewMode::Tape => "Source Tape",
            ViewMode::Timeline => "Timeline",
        }
    }
}

/// Close up scales offered in the timeline bar (percent).
const CLOSE_UPS: [f64; 4] = [125.0, 150.0, 175.0, 200.0];
const GUTTER: f32 = 2.0;

pub struct CutPage {
    /// The whole sequence, always zoomed to fit.
    pub overview: TimelineView,
    /// Zoomed in around the playhead, which stays in the middle.
    pub detail: TimelineView,
    pub mode: ViewMode,
    pub tape: Tape,
    /// Punch-in for Close Up, percent.
    pub close_up: f64,
    /// Source tape playback was running last frame (to roll on into the next clip).
    tape_rolling: bool,
}

impl Default for CutPage {
    fn default() -> Self {
        let mut overview = TimelineView::default();
        overview.chrome = Chrome { fit_always: true, ruler_h: 22.0, ripple_trims: true, swap_moves: true, ..Chrome::bare() };
        let mut detail = TimelineView::default();
        detail.chrome = Chrome { follow: true, ripple_trims: true, swap_moves: true, ..Chrome::bare() };
        detail.pps = 90.0;
        CutPage { overview, detail, mode: ViewMode::Timeline, tape: Tape::default(), close_up: 150.0, tape_rolling: false }
    }
}

/// Draw the Cut page into the central area. Monitor requests go into `actions` for the shell to
/// run with the other monitors' (so transport, marks and seeking behave as on the Edit page).
pub fn ui(app: &mut RazorApp, ui: &mut egui::Ui, actions: &mut Vec<(MonitorKind, MonitorAction)>) {
    let mut page = std::mem::take(&mut app.cut);
    page.draw(app, ui, actions);
    app.cut = page;
}

/// Run a Cut page edit picked by a shortcut or menu (any page). True when `a` was one.
pub fn run_action(app: &mut RazorApp, a: Action) -> bool {
    let on_page = app.page == crate::shell::pages::Page::Cut;
    let act = match a {
        // Here Ripple Delete with nothing selected takes the shot under the playhead.
        Action::RippleDelete if on_page => CutAct::RippleDelete,
        a => match CutAct::from_action(a) {
            Some(c) => c,
            None => return false,
        },
    };
    if app.cx.history.in_transaction() {
        return true;
    }
    if edits::run(&mut app.cx, act, app.cut.close_up) {
        let t = app.cx.playhead;
        app.seek_after_edit(t);
    }
    true
}

/// Delete ripples on the Cut page (Shift+Delete still does too).
pub fn remap(a: Action) -> Action {
    match a {
        Action::Delete => Action::RippleDelete,
        a => a,
    }
}

impl CutPage {
    /// Track and time under a screen position on either timeline (drops from the media strip or
    /// Explorer).
    pub fn drop_target(&self, cx: &crate::ctx::AppCtx, pos: Pos2) -> Option<(Option<TrackId>, Option<TrackId>, Time)> {
        self.detail.drop_target(cx, pos).or_else(|| self.overview.drop_target(cx, pos))
    }

    fn draw(&mut self, app: &mut RazorApp, ui: &mut egui::Ui, actions: &mut Vec<(MonitorKind, MonitorAction)>) {
        let full = ui.available_rect_before_wrap();
        ui.allocate_rect(full, Sense::hover());
        ui.painter().rect_filled(full, CornerRadius::ZERO, theme::BG0);
        self.tape.sync(&app.cx.project);
        self.roll_tape(app);
        // The viewer always has a clip to cut in, like a bin with a selection: the first one.
        if app.cx.source.and_then(|s| app.cx.project.media(s.0)).is_none() {
            app.cx.source = self.tape.reels.iter().find(|r| r.video).or(self.tape.reels.first()).map(|r| (r.media, None, None));
            app.cx.source_time = Time::ZERO;
        }

        // Layout: media strip and viewer on top, the timeline bar, then the two timelines.
        let h = full.height();
        let over_h = (h * 0.12).clamp(72.0, 124.0);
        let bar_h = 36.0;
        let top_h = (h * 0.55).clamp(200.0, (h - over_h - bar_h - 160.0).max(200.0));
        let top = Rect::from_min_size(full.min, vec2(full.width(), top_h));
        let strip_w = (full.width() * 0.22).clamp(230.0, 380.0);
        let strip = Rect::from_min_max(top.min, pos2(top.left() + strip_w, top.bottom()));
        let viewer = Rect::from_min_max(pos2(strip.right() + GUTTER, top.top()), top.max);
        let bar = Rect::from_min_size(pos2(full.left(), top.bottom() + GUTTER), vec2(full.width(), bar_h));
        let over = Rect::from_min_size(pos2(full.left(), bar.bottom() + GUTTER), vec2(full.width(), over_h));
        let detail = Rect::from_min_max(pos2(full.left(), over.bottom() + GUTTER), full.max);

        self.media_strip(app, ui, strip);
        self.viewer(app, ui, viewer, actions);
        self.timeline_bar(app, ui, bar);
        self.timelines(app, ui, over, detail);

        // Keys follow what the viewer shows: I/O/J/K/L/Space go to the source in Source and
        // Tape, to the sequence otherwise.
        app.focus = if self.mode != ViewMode::Timeline && app.cx.source.is_some() { Focus::Source } else { Focus::Timeline };
    }

    /// Source tape playback rolls on into the next clip instead of stopping at the end of one.
    fn roll_tape(&mut self, app: &mut RazorApp) {
        let playing = app.source.playing;
        if self.mode == ViewMode::Tape && self.tape_rolling && !playing {
            if let Some((m, _, out)) = app.cx.source {
                let len = self.tape.index_of(m).map(|i| self.tape.reels[i].len).unwrap_or(Time::ZERO);
                let end = out.unwrap_or(len).min(len);
                let fd = app.cx.rate().frame_duration();
                let at_end = app.cx.source_time + fd >= end;
                let next = self.tape.index_of(m).map(|i| i + 1).filter(|i| *i < self.tape.reels.len());
                if let (true, Some(i)) = (at_end && out.is_none(), next) {
                    app.cx.source = Some((self.tape.reels[i].media, None, None));
                    app.cx.source_time = Time::ZERO;
                    app.source_toggle();
                }
            }
        }
        self.tape_rolling = self.mode == ViewMode::Tape && app.source.playing;
    }

    // ---- media strip -------------------------------------------------------------------------

    fn media_strip(&mut self, app: &mut RazorApp, ui: &mut egui::Ui, rect: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(rect, CornerRadius::ZERO, theme::BG1);
        let head = Rect::from_min_size(rect.min, vec2(rect.width(), 28.0));
        p.rect_filled(head, CornerRadius::ZERO, theme::BG2);
        p.hline(head.x_range(), head.bottom() - 0.5, Stroke::new(1.0, theme::LINE_SOFT));
        p.text(head.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, "Media", theme::semibold(12.5), theme::TEXT);
        let n = self.tape.reels.len();
        p.text(head.left_center() + vec2(58.0, 0.5), Align2::LEFT_CENTER, format!("{n} clip{}", if n == 1 { "" } else { "s" }), theme::body(11.0), theme::TEXT_FAINT);
        let imp = Rect::from_center_size(pos2(head.right() - 16.0, head.center().y), vec2(22.0, 22.0));
        if glyph_button(ui, imp, cid("cut-import"), "import", "Import Media (Ctrl+I)").clicked() {
            app.cx.commands.push(Command::Import(Vec::new()));
        }

        let body = Rect::from_min_max(pos2(rect.left(), head.bottom()), rect.max);
        if self.tape.is_empty() {
            p.text(body.center() - vec2(0.0, 8.0), Align2::CENTER_CENTER, "No media yet", theme::semibold(13.0), theme::TEXT_FAINT);
            p.text(body.center() + vec2(0.0, 10.0), Align2::CENTER_CENTER, "Drop files here or press Ctrl+I", theme::body(11.0), theme::TEXT_FAINT);
            return;
        }
        let pad = 8.0;
        let cols = ((body.width() - pad) / 150.0).floor().max(2.0) as usize;
        let tile_w = ((body.width() - pad * (cols as f32 + 1.0)) / cols as f32).floor();
        let thumb_h = (tile_w * 9.0 / 16.0).round();
        let tile_h = thumb_h + 22.0;
        let current = app.cx.source.map(|s| s.0);
        let mut picked: Option<(MediaId, bool)> = None;
        ui.scope_builder(UiBuilder::new().max_rect(body.shrink2(vec2(0.0, 2.0))).id_salt("cut-strip"), |ui| {
            egui::ScrollArea::vertical().id_salt("cut-strip-scroll").auto_shrink([false, false]).show(ui, |ui| {
                let rows = n.div_ceil(cols);
                let (area, _) = ui.allocate_exact_size(vec2(body.width(), pad + rows as f32 * (tile_h + pad)), Sense::hover());
                let clip = ui.clip_rect();
                for (i, reel) in self.tape.reels.iter().enumerate() {
                    let (c, r) = (i % cols, i / cols);
                    let tile = Rect::from_min_size(pos2(area.left() + pad + c as f32 * (tile_w + pad), area.top() + pad + r as f32 * (tile_h + pad)), vec2(tile_w, tile_h));
                    if !clip.intersects(tile) {
                        continue;
                    }
                    let resp = ui.interact(tile, cid(("cut-tile", reel.media)), Sense::click_and_drag());
                    resp.dnd_set_drag_payload(MediaDrag { media: vec![reel.media] });
                    if resp.double_clicked() {
                        picked = Some((reel.media, true));
                    } else if resp.clicked() {
                        picked = Some((reel.media, false));
                    }
                    let resp = resp.on_hover_text(format!("{}\nClick to view, double-click to append, drag to the timeline", reel.name));
                    let p = ui.painter();
                    let thumb = Rect::from_min_size(tile.min, vec2(tile_w, thumb_h));
                    p.rect_filled(thumb, CornerRadius::same(3), theme::VIEWER);
                    // Hover scrubs through the clip.
                    let at = match resp.hover_pos() {
                        Some(hp) if thumb.contains(hp) => reel.len.scale(((hp.x - thumb.left()) / thumb.width()).clamp(0.0, 1.0) as f64),
                        _ => reel.len.scale(0.1).min(Time::from_secs(1.0)),
                    };
                    paint_picture(p, app, reel.media, reel.video, at, thumb, (tile_w * 2.0) as u32);
                    if resp.hovered() {
                        if let Some(hp) = resp.hover_pos().filter(|hp| thumb.contains(*hp)) {
                            p.vline(hp.x, thumb.y_range(), Stroke::new(1.0, theme::ACCENT));
                        }
                    }
                    let dur = reel.len.timecode(app.cx.rate());
                    let g = p.layout_no_wrap(dur, theme::mono(9.5), theme::TEXT);
                    let br = Rect::from_min_size(thumb.right_bottom() - g.size() - vec2(7.0, 5.0), g.size() + vec2(6.0, 2.0));
                    p.rect_filled(br, CornerRadius::same(2), Color32::from_black_alpha(170));
                    p.galley(br.min + vec2(3.0, 1.0), g, theme::TEXT);
                    let selected = current == Some(reel.media);
                    if selected {
                        p.rect_stroke(thumb, CornerRadius::same(3), Stroke::new(2.0, theme::ACCENT), StrokeKind::Inside);
                    } else if resp.hovered() {
                        p.rect_stroke(thumb, CornerRadius::same(3), Stroke::new(1.0, theme::LINE_STRONG), StrokeKind::Inside);
                    }
                    let name_r = Rect::from_min_max(pos2(tile.left() + 1.0, thumb.bottom() + 3.0), tile.max);
                    p.with_clip_rect(name_r).text(name_r.left_top(), Align2::LEFT_TOP, &reel.name, theme::body(11.0), if selected { theme::TEXT } else { theme::TEXT_DIM });
                }
            });
        });
        if let Some((m, append)) = picked {
            self.open_source(app, m);
            if append {
                if edits::run(&mut app.cx, CutAct::Append, self.close_up) {
                    let t = app.cx.playhead;
                    app.seek(t);
                }
            }
        }
    }

    /// Load a clip into the viewer (keeping its marks if it's already there).
    fn open_source(&mut self, app: &mut RazorApp, m: MediaId) {
        if app.cx.source.map(|s| s.0) != Some(m) {
            app.cx.source = Some((m, None, None));
            app.cx.source_time = Time::ZERO;
            app.source.playing = false;
        }
        if self.mode == ViewMode::Timeline {
            self.mode = ViewMode::Source;
        }
    }

    // ---- viewer ------------------------------------------------------------------------------

    fn viewer(&mut self, app: &mut RazorApp, ui: &mut egui::Ui, rect: Rect, actions: &mut Vec<(MonitorKind, MonitorAction)>) {
        let p = ui.painter().clone();
        p.rect_filled(rect, CornerRadius::ZERO, theme::BG1);
        let head = Rect::from_min_size(rect.min, vec2(rect.width(), 30.0));
        let buttons = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 62.0), rect.max);
        let transport = Rect::from_min_max(pos2(rect.left(), buttons.top() - 38.0), pos2(rect.right(), buttons.top()));
        let scrub_h = if self.mode == ViewMode::Tape { 44.0 } else { 20.0 };
        let scrub = Rect::from_min_max(pos2(rect.left() + 12.0, transport.top() - scrub_h - 2.0), pos2(rect.right() - 12.0, transport.top() - 2.0));
        let area = Rect::from_min_max(pos2(rect.left(), head.bottom()), pos2(rect.right(), scrub.top() - 6.0));
        let id = cid("cut-viewer");

        // Header: the mode switch on the left, what's showing on the right.
        p.rect_filled(head, CornerRadius::ZERO, theme::BG2);
        let mut x = head.left() + 8.0;
        for m in ViewMode::ALL {
            let w = if m == ViewMode::Tape { 104.0 } else { 76.0 };
            let r = Rect::from_min_size(pos2(x, head.top() + 4.0), vec2(w, 22.0));
            let resp = ui.interact(r, id.with(("mode", m as u8)), Sense::click());
            let on = self.mode == m;
            let fill = if on { theme::BG_ACTIVE } else if resp.hovered() { theme::BG3 } else { Color32::TRANSPARENT };
            p.rect_filled(r, CornerRadius::same(4), fill);
            let ic = match m {
                ViewMode::Source => Icon::Play,
                ViewMode::Tape => Icon::SourceTape,
                ViewMode::Timeline => Icon::Overwrite,
            };
            let tint = if on { theme::ACCENT } else { theme::TEXT_FAINT };
            if m == ViewMode::Tape {
                icons::draw(&p, Rect::from_min_size(r.left_top() + vec2(6.0, 3.0), vec2(16.0, 16.0)), ic, tint);
                p.text(r.left_center() + vec2(26.0, 0.0), Align2::LEFT_CENTER, m.label(), theme::medium(11.5), if on { theme::TEXT } else { theme::TEXT_DIM });
            } else {
                p.text(r.center(), Align2::CENTER_CENTER, m.label(), theme::medium(11.5), if on { theme::TEXT } else { theme::TEXT_DIM });
            }
            if resp.clicked() {
                self.set_mode(app, m);
            }
            x += w + 4.0;
        }
        let title = match self.mode {
            ViewMode::Timeline => app.cx.sequence().name.clone(),
            _ => app.cx.source.and_then(|(m, _, _)| app.cx.project.media(m)).map(|m| m.name.clone()).unwrap_or_else(|| "No clip".into()),
        };
        let tr = Rect::from_min_max(pos2(x + 12.0, head.top()), pos2(head.right() - 10.0, head.bottom()));
        p.with_clip_rect(tr).text(pos2(tr.right(), tr.center().y), Align2::RIGHT_CENTER, title, theme::medium(11.5), theme::TEXT_DIM);

        // Picture.
        let rate = app.cx.rate();
        let s = app.cx.sequence();
        let (seq_w, seq_h) = (s.settings.width, s.settings.height);
        let (frame_px, time, media, dur, marks) = match self.mode {
            ViewMode::Timeline => ([seq_w, seq_h], app.cx.playhead, None, s.duration(), (s.mark_in, s.mark_out)),
            _ => match app.cx.source.and_then(|(m, i, o)| app.cx.project.media(m).map(|mi| (mi, i, o))) {
                Some((m, i, o)) => {
                    let (w, h) = m.info.display_size().unwrap_or((seq_w, seq_h));
                    let d = if m.info.duration >= Time::MAX { app.cx.project.default_still_duration() } else { m.info.duration };
                    ([w, h], app.cx.source_time, Some(m.id), d, (i, o))
                }
                None => ([seq_w, seq_h], Time::ZERO, None, Time::ZERO, (None, None)),
            },
        };
        let ppp = ui.ctx().pixels_per_point();
        let pic_area = area.shrink2(vec2(10.0, 8.0));
        let canvas = canvas_rect(pic_area, frame_px, 0.0, ppp);
        let pp = p.with_clip_rect(area);
        pp.rect_filled(area, CornerRadius::ZERO, theme::VIEWER);
        let wants = self.mode == ViewMode::Timeline || media.is_some();
        let max_size = [(canvas.width() * ppp).round().max(1.0) as u32, (canvas.height() * ppp).round().max(1.0) as u32];
        let seq = app.cx.seq;
        let image = if wants { app.engine.as_deref_mut().and_then(|e| e.frame(&FrameRequest { project: &app.cx.project, seq, time, media, max_size })) } else { None };
        match image {
            Some(img) => {
                pp.image(img.texture, canvas, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                pp.rect_filled(canvas, CornerRadius::ZERO, Color32::BLACK);
                pp.rect_stroke(canvas, CornerRadius::ZERO, Stroke::new(1.0, theme::LINE), StrokeKind::Outside);
                let (a, b) = match (self.mode, media) {
                    (ViewMode::Timeline, _) if app.cx.sequence().items().next().is_none() => ("Empty sequence", "Pick a clip and press Append, or drag it to the timeline"),
                    (ViewMode::Timeline, _) | (_, Some(_)) if app.engine.is_some() => ("Loading the frame...", ""),
                    (ViewMode::Timeline, _) | (_, Some(_)) => ("No preview engine connected", ""),
                    (_, None) => ("No clip in the viewer", "Click a clip in the media strip"),
                };
                pp.text(canvas.center() - vec2(0.0, 9.0), Align2::CENTER_CENTER, a, theme::semibold(13.0), theme::TEXT_FAINT);
                pp.text(canvas.center() + vec2(0.0, 10.0), Align2::CENTER_CENTER, b, theme::body(11.0), theme::TEXT_FAINT);
            }
        }
        let kind = if self.mode == ViewMode::Timeline { MonitorKind::Program } else { MonitorKind::Source };

        // Scrub: the source tape strip, or a bar for the clip or sequence.
        if self.mode == ViewMode::Tape {
            self.tape_strip(app, ui, scrub, actions);
        } else {
            scrub_bar(ui, &p, scrub, id.with(("scrub", kind as u8)), time, dur, marks, kind, actions);
        }

        // Transport: timecode, buttons, duration.
        let tc = Rect::from_min_size(pos2(transport.left() + 10.0, transport.top() + 6.0), vec2(132.0, 26.0));
        if let Some(t) = timecode_field(ui, id.with(("tc", kind as u8)), tc, time, rate, theme::ACCENT, 16.0) {
            actions.push((kind, MonitorAction::Seek(t.max(Time::ZERO))));
        }
        let dur_text = match marks {
            (Some(i), Some(o)) if o > i => format!("In to out {}", (o - i).timecode(rate)),
            _ => dur.timecode(rate),
        };
        p.text(pos2(transport.right() - 12.0, transport.center().y), Align2::RIGHT_CENTER, dur_text, theme::mono(12.0), theme::TEXT_DIM);
        let playing = if kind == MonitorKind::Program { app.cx.playing } else { app.source.playing };
        let km = &app.keymap;
        let tip = |label: &str, a: Action| {
            let k = km.text(a);
            if k.is_empty() { label.to_string() } else { format!("{label} ({k})") }
        };
        let row: [(Icon, MonitorAction, String, bool); 7] = [
            (Icon::MarkIn, MonitorAction::MarkIn, tip("Mark In", Action::MarkIn), false),
            (Icon::ToIn, MonitorAction::ToIn, tip("Go to In", Action::GoToIn), false),
            (Icon::StepBack, MonitorAction::StepBack, tip("Step Back", Action::StepBack), false),
            (if playing { Icon::Pause } else { Icon::Play }, MonitorAction::PlayPause, tip("Play / Pause", Action::PlayPause), playing),
            (Icon::StepForward, MonitorAction::StepForward, tip("Step Forward", Action::StepForward), false),
            (Icon::ToOut, MonitorAction::ToOut, tip("Go to Out", Action::GoToOut), false),
            (Icon::MarkOut, MonitorAction::MarkOut, tip("Mark Out", Action::MarkOut), false),
        ];
        let bw = 30.0;
        let mut x = transport.center().x - bw * row.len() as f32 / 2.0;
        for (i, (icon, act, tip, on)) in row.into_iter().enumerate() {
            let big = act == MonitorAction::PlayPause;
            let r = Rect::from_min_size(pos2(x, transport.top() + 5.0), vec2(bw - 2.0, 28.0));
            if icon_button(ui, if big { r } else { r.shrink(2.0) }, id.with(("t", i)), icon, on, &tip).clicked() {
                actions.push((kind, act));
            }
            x += bw;
        }

        // The edit buttons.
        self.edit_buttons(app, ui, buttons.shrink2(vec2(10.0, 8.0)));
    }

    fn set_mode(&mut self, app: &mut RazorApp, m: ViewMode) {
        self.mode = m;
        if m != ViewMode::Timeline && app.cx.source.is_none() {
            if let Some(r) = self.tape.reels.first() {
                app.cx.source = Some((r.media, None, None));
                app.cx.source_time = Time::ZERO;
            }
        }
        if m == ViewMode::Timeline {
            app.source.playing = false;
        } else if app.cx.playing {
            app.pause();
        }
    }

    /// The whole bin as one strip: a block per clip with its picture, the current clip's marks,
    /// and the tape head. Dragging anywhere scrubs the tape.
    fn tape_strip(&mut self, app: &mut RazorApp, ui: &mut egui::Ui, r: Rect, actions: &mut Vec<(MonitorKind, MonitorAction)>) {
        let p = ui.painter().with_clip_rect(r.expand(2.0));
        p.rect_filled(r, CornerRadius::same(3), theme::VIEWER);
        let total = self.tape.len();
        if total <= Time::ZERO {
            p.text(r.center(), Align2::CENTER_CENTER, "The bin is empty", theme::body(11.0), theme::TEXT_FAINT);
            return;
        }
        let x = |t: Time| r.left() + (t.secs() / total.secs()) as f32 * r.width();
        let band = Rect::from_min_max(pos2(r.left(), r.top() + 6.0), r.max);
        let current = app.cx.source.map(|s| s.0);
        for reel in &self.tape.reels {
            let seg = Rect::from_min_max(pos2(x(reel.start), band.top()), pos2(x(reel.start + reel.len), band.bottom())).shrink2(vec2(0.5, 0.0));
            if seg.width() < 1.0 {
                continue;
            }
            let on = current == Some(reel.media);
            let base = if reel.video { theme::VIDEO_CLIP } else { theme::AUDIO_CLIP };
            p.rect_filled(seg, CornerRadius::same(2), theme::darken(base, if on { 0.0 } else { 0.35 }));
            // One picture at the head of each block when it fits.
            let th = Rect::from_min_size(seg.min + vec2(1.0, 1.0), vec2((seg.height() - 2.0) * 16.0 / 9.0, seg.height() - 2.0));
            if seg.width() > th.width() + 6.0 && reel.video {
                paint_picture(&p.with_clip_rect(seg), app, reel.media, true, reel.len.scale(0.1).min(Time::from_secs(1.0)), th, 96);
            }
            if seg.width() > th.width() + 40.0 {
                let tx = if reel.video { th.right() + 5.0 } else { seg.left() + 5.0 };
                let nr = Rect::from_min_max(pos2(tx, seg.top()), seg.max);
                p.with_clip_rect(nr).text(pos2(tx, seg.center().y), Align2::LEFT_CENTER, &reel.name, theme::body(10.5), theme::TEXT_ON_CLIP);
            }
            if on {
                p.rect_stroke(seg, CornerRadius::same(2), Stroke::new(1.0, theme::ACCENT), StrokeKind::Inside);
                if let Some((_, i, o)) = app.cx.source {
                    if i.is_some() || o.is_some() {
                        let a = x(reel.start + i.unwrap_or(Time::ZERO));
                        let b = x(reel.start + o.unwrap_or(reel.len));
                        p.rect_filled(Rect::from_min_max(pos2(a, r.top()), pos2(b, r.top() + 4.0)), CornerRadius::ZERO, theme::alpha(theme::ACCENT, 0.7));
                    }
                }
            }
        }
        if let Some(t) = current.and_then(|m| self.tape.at(m, app.cx.source_time)) {
            let hx = x(t).round() + 0.5;
            p.add(Shape::convex_polygon(vec![pos2(hx - 5.0, r.top()), pos2(hx + 5.0, r.top()), pos2(hx, r.top() + 6.0)], theme::ACCENT, Stroke::NONE));
            p.vline(hx, band.y_range(), Stroke::new(1.5, theme::ACCENT));
        }
        let resp = ui.interact(r, cid("cut-tape"), Sense::click_and_drag()).on_hover_text("Source tape: every clip in the bin, end to end. Drag to scrub.");
        if resp.dragged() || resp.clicked() {
            if let Some(pt) = ui.input(|i| i.pointer.interact_pos()) {
                let k = ((pt.x - r.left()) / r.width()).clamp(0.0, 1.0) as f64;
                if let Some((i, local)) = self.tape.locate(total.scale(k)) {
                    let m = self.tape.reels[i].media;
                    if app.cx.source.map(|s| s.0) != Some(m) {
                        app.cx.source = Some((m, None, None));
                    }
                    let local = local.min(self.tape.reels[i].len - app.cx.rate().frame_duration()).max(Time::ZERO).floor_frame(app.cx.rate());
                    app.cx.source_time = local;
                    actions.push((MonitorKind::Source, MonitorAction::Seek(local)));
                }
            }
        }
    }

    fn edit_buttons(&mut self, app: &mut RazorApp, ui: &mut egui::Ui, r: Rect) {
        let n = CutAct::SOURCE.len() as f32;
        let gap = 8.0;
        let w = ((r.width() - gap * (n - 1.0)) / n).min(172.0);
        let total = w * n + gap * (n - 1.0);
        let mut x = r.center().x - total / 2.0;
        let has_source = app.cx.source.is_some();
        for (i, act) in CutAct::SOURCE.into_iter().enumerate() {
            let b = Rect::from_min_size(pos2(x, r.top()), vec2(w, r.height()));
            let enabled = !act.takes_source() || has_source;
            let key = app.keymap.text(act.action());
            let tip = if key.is_empty() { act.help().to_string() } else { format!("{}  ({key})", act.help()) };
            if big_button(ui, b, cid(("cut-edit", i)), act.icon(), act.label(), i == 0, enabled, &tip).clicked() {
                if edits::run(&mut app.cx, act, self.close_up) {
                    let t = app.cx.playhead;
                    app.seek(t);
                }
            }
            x += w + gap;
        }
    }

    // ---- timeline bar and timelines ----------------------------------------------------------

    fn timeline_bar(&mut self, app: &mut RazorApp, ui: &mut egui::Ui, r: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(r, CornerRadius::ZERO, theme::BG2);
        let rate = app.cx.rate();
        let id = cid("cut-bar");
        let tc = Rect::from_min_size(pos2(r.left() + 10.0, r.top() + 5.0), vec2(124.0, 26.0));
        if let Some(t) = timecode_field(ui, id.with("tc"), tc, app.cx.playhead, rate, theme::ACCENT, 15.5) {
            app.cx.commands.push(Command::Seek(t.max(Time::ZERO)));
        }
        let s = app.cx.sequence();
        let info = format!("{}   {} clips   {}", s.name, s.video_tracks.iter().map(|t| t.items.len()).sum::<usize>(), s.duration().timecode(rate));
        p.with_clip_rect(Rect::from_min_max(pos2(tc.right() + 10.0, r.top()), pos2(r.center().x - 150.0, r.bottom()))).text(
            pos2(tc.right() + 12.0, r.center().y),
            Align2::LEFT_CENTER,
            info,
            theme::body(11.0),
            theme::TEXT_FAINT,
        );

        // Timeline tools in the middle.
        let tools = [CutAct::Blade, CutAct::RippleDelete];
        let w = 128.0;
        let mut x = r.center().x - (w * tools.len() as f32 + 6.0) / 2.0;
        for (i, act) in tools.into_iter().enumerate() {
            let b = Rect::from_min_size(pos2(x, r.top() + 4.0), vec2(w, r.height() - 8.0));
            let key = app.keymap.text(act.action());
            let tip = if key.is_empty() { act.help().to_string() } else { format!("{}  ({key})", act.help()) };
            if big_button(ui, b, id.with(("tool", i)), act.icon(), act.label(), false, true, &tip).clicked() {
                if edits::run(&mut app.cx, act, self.close_up) {
                    let t = app.cx.playhead;
                    app.seek(t);
                }
            }
            x += w + 6.0;
        }

        // Right: snapping, close up scale, detail zoom.
        let mut rx = r.right() - 8.0;
        for (glyph, k, tip) in [("add", 1.5, "Zoom in on the detail timeline"), ("remove", 1.0 / 1.5, "Zoom out on the detail timeline")] {
            rx -= 28.0;
            let b = Rect::from_min_size(pos2(rx, r.top() + 6.0), vec2(24.0, 24.0));
            if glyph_button(ui, b, id.with(glyph), glyph, tip).clicked() {
                self.detail.pps = (self.detail.pps * k).clamp(4.0, crate::timeline::geom::MAX_PPS);
            }
        }
        p.text(pos2(rx - 6.0, r.center().y), Align2::RIGHT_CENTER, "Detail", theme::body(11.0), theme::TEXT_FAINT);
        rx -= 52.0;
        let snapping = app.timeline.snapping;
        rx -= 30.0;
        if icon_button(ui, Rect::from_min_size(pos2(rx, r.top() + 6.0), vec2(24.0, 24.0)), id.with("snap"), Icon::Magnet, snapping, "Snapping (S)").clicked() {
            app.timeline.snapping = !snapping;
            app.mark_settings_dirty();
        }
        let cr = Rect::from_min_size(pos2(rx - 128.0, r.top() + 7.0), vec2(118.0, 22.0));
        let mut v = self.close_up;
        ui.put(cr, |ui: &mut egui::Ui| {
            egui::ComboBox::from_id_salt(id.with("closeup"))
                .selected_text(format!("Close up {v:.0}%"))
                .width(118.0)
                .show_ui(ui, |ui| {
                    for z in CLOSE_UPS {
                        ui.selectable_value(&mut v, z, format!("{z:.0}%"));
                    }
                })
                .response
        });
        self.close_up = v;
        p.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, theme::LINE_SOFT));
    }

    fn timelines(&mut self, app: &mut RazorApp, ui: &mut egui::Ui, over: Rect, detail: Rect) {
        // The detail view keeps its own zoom (never fitted to the sequence).
        self.detail.skip_fit(app.cx.seq);
        for tv in [&mut self.overview, &mut self.detail] {
            tv.snapping = app.timeline.snapping;
            tv.linked_selection = app.timeline.linked_selection;
        }
        // Compact lanes in the overview; roomy ones in the detail view.
        let s = app.cx.sequence();
        let nv = s.video_tracks.len().max(1) as f32;
        let na = s.audio_tracks.len().max(1) as f32;
        let body = (over.height() - self.overview.chrome.ruler_h - 10.0).max(20.0);
        let lane = (body / (nv + na * 0.7)).clamp(8.0, 26.0);
        // The detail lanes share its height too, so every track is in view without scrolling.
        let dbody = (detail.height() - self.detail.chrome.ruler_h - 12.0).max(40.0);
        let dlane = (dbody / (nv + na * 0.7)).clamp(22.0, 64.0);
        for t in &s.video_tracks {
            self.overview.heights.insert(t.id, lane);
            self.detail.heights.insert(t.id, dlane);
        }
        for t in &s.audio_tracks {
            self.overview.heights.insert(t.id, (lane * 0.7).max(8.0));
            self.detail.heights.insert(t.id, (dlane * 0.7).max(22.0));
        }

        let pressed = ui.input(|i| i.pointer.any_pressed());
        let ptr = ui.input(|i| i.pointer.interact_pos());
        for (tv, r, salt) in [(&mut self.overview, over, "cut-overview"), (&mut self.detail, detail, "cut-detail")] {
            ui.scope_builder(UiBuilder::new().max_rect(r).id_salt(salt), |ui| {
                ui.set_clip_rect(r);
                tv.ui(ui, &mut app.cx, &app.keymap, app.visuals.as_mut());
            });
            app.timeline.actions.append(&mut tv.actions);
        }
        // Working in a timeline puts the viewer on the timeline.
        if pressed && ptr.map(|p| over.contains(p) || detail.contains(p)).unwrap_or(false) && self.mode != ViewMode::Timeline {
            self.mode = ViewMode::Timeline;
            app.source.playing = false;
        }
    }
}

/// A page-wide widget id (these widgets are drawn once per frame).
fn cid(salt: impl std::hash::Hash + std::fmt::Debug) -> Id {
    Id::NULL.with(salt)
}

/// A bin picture fitted into `r` (or a glyph when there's none).
fn paint_picture(p: &egui::Painter, app: &RazorApp, m: MediaId, video: bool, at: Time, r: Rect, width: u32) {
    let pic = match (video, app.cx.panels.hooks.frames.as_ref()) {
        (true, Some(fs)) => fs.picture(m, at, width),
        _ => Picture::Unavailable,
    };
    match pic {
        Picture::Ready { texture, size } => {
            let aspect = size[0] as f32 / size[1].max(1) as f32;
            let fit = if aspect > r.width() / r.height() { vec2(r.width(), r.width() / aspect) } else { vec2(r.height() * aspect, r.height()) };
            p.image(texture, Rect::from_center_size(r.center(), fit), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        Picture::Pending => {
            p.text(r.center(), Align2::CENTER_CENTER, "...", theme::body(11.0), theme::TEXT_FAINT);
        }
        Picture::Unavailable if video => {
            let side = (r.height() * 0.4).clamp(10.0, 22.0);
            icons::draw(p, Rect::from_center_size(r.center(), vec2(side, side)), Icon::Play, theme::TEXT_FAINT);
        }
        Picture::Unavailable => {
            p.text(r.center(), Align2::CENTER_CENTER, "Audio", theme::medium(11.0), theme::WAVEFORM);
        }
    }
}

/// A scrub bar for the clip or the sequence, with its in to out band.
#[allow(clippy::too_many_arguments)]
fn scrub_bar(ui: &mut egui::Ui, p: &egui::Painter, r: Rect, id: Id, time: Time, duration: Time, marks: (Option<Time>, Option<Time>), kind: MonitorKind, out: &mut Vec<(MonitorKind, MonitorAction)>) {
    let total = duration.max(Time::from_secs(1.0));
    let x = |t: Time| r.left() + (t.secs() / total.secs()) as f32 * r.width();
    let mid = r.center().y + 3.0;
    p.rect_filled(Rect::from_min_max(pos2(r.left(), mid - 1.5), pos2(r.right(), mid + 1.5)), CornerRadius::same(1), theme::BG3);
    if marks.0.is_some() || marks.1.is_some() {
        let a = x(marks.0.unwrap_or(Time::ZERO));
        let b = x(marks.1.unwrap_or(total));
        p.rect_filled(Rect::from_min_max(pos2(a, mid - 2.5), pos2(b, mid + 2.5)), CornerRadius::same(1), theme::alpha(theme::ACCENT, 0.55));
    }
    let px = x(time.min(total)).round() + 0.5;
    p.add(Shape::convex_polygon(vec![pos2(px - 5.0, r.top()), pos2(px + 5.0, r.top()), pos2(px, r.top() + 7.0)], theme::ACCENT, Stroke::NONE));
    p.vline(px, (r.top() + 6.0)..=r.bottom(), Stroke::new(1.0, theme::ACCENT));
    let resp = ui.interact(r, id, Sense::click_and_drag());
    if resp.dragged() || resp.clicked() {
        if let Some(pt) = ui.input(|i| i.pointer.interact_pos()) {
            let k = ((pt.x - r.left()) / r.width()).clamp(0.0, 1.0) as f64;
            out.push((kind, MonitorAction::Seek(Time::from_secs(total.secs() * k))));
        }
    }
}

/// A small square button with an atlas glyph (`glyph` is its name in atlas.json).
fn glyph_button(ui: &mut egui::Ui, r: Rect, id: Id, glyph: &str, tip: &str) -> egui::Response {
    let resp = ui.interact(r, id, Sense::click()).on_hover_text(tip);
    let p = ui.painter();
    if resp.is_pointer_button_down_on() {
        p.rect_filled(r, CornerRadius::same(3), theme::BG4);
    } else if resp.hovered() {
        p.rect_filled(r, CornerRadius::same(3), theme::BG3);
    }
    crate::icons::draw(p, r, glyph, if resp.hovered() { theme::TEXT } else { theme::TEXT_DIM });
    resp
}

/// A large labelled edit button: icon over label. `primary` is the amber one.
#[allow(clippy::too_many_arguments)]
fn big_button(ui: &mut egui::Ui, r: Rect, id: Id, icon: Icon, label: &str, primary: bool, enabled: bool, tip: &str) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(r, id, sense).on_hover_text(tip);
    let p = ui.painter();
    let down = resp.is_pointer_button_down_on();
    let hover = resp.hovered() && enabled;
    let (fill, fg) = match (primary && enabled, down, hover) {
        (true, true, _) => (theme::ACCENT_DEEP, theme::TEXT_ON_ACCENT),
        (true, _, true) => (theme::ACCENT_HOVER, theme::TEXT_ON_ACCENT),
        (true, _, _) => (theme::ACCENT, theme::TEXT_ON_ACCENT),
        (false, true, _) => (theme::BG_ACTIVE, theme::TEXT),
        (false, _, true) => (theme::BG4, theme::TEXT),
        (false, _, _) => (theme::BG3, if enabled { theme::TEXT } else { theme::TEXT_DISABLED }),
    };
    p.rect_filled(r, CornerRadius::same(4), fill);
    if !primary {
        p.rect_stroke(r, CornerRadius::same(4), Stroke::new(1.0, if hover { theme::LINE_STRONG } else { theme::LINE }), StrokeKind::Inside);
    }
    let icon_tint = if primary && enabled { theme::TEXT_ON_ACCENT } else if !enabled { theme::TEXT_DISABLED } else if hover { theme::TEXT } else { theme::TEXT_DIM };
    if r.height() >= 40.0 {
        // Stacked: icon over the label.
        let ic = Rect::from_center_size(pos2(r.center().x, r.top() + r.height() * 0.36), vec2(16.0, 16.0));
        icons::draw(p, ic, icon, icon_tint);
        p.text(pos2(r.center().x, r.top() + r.height() * 0.74), Align2::CENTER_CENTER, label, theme::semibold(12.0), fg);
    } else {
        // Inline: icon then label, centered together.
        let g = p.layout_no_wrap(label.to_string(), theme::medium(12.0), fg);
        let w = 16.0 + 6.0 + g.size().x;
        let x0 = r.center().x - w / 2.0;
        icons::draw(p, Rect::from_min_size(pos2(x0, r.center().y - 8.0), vec2(16.0, 16.0)), icon, icon_tint);
        p.galley(pos2(x0 + 22.0, r.center().y - g.size().y / 2.0), g, fg);
    }
    resp
}
