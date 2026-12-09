//! Program and source monitors. Pictures come from a `MonitorSource` (the playback engine after
//! the merge); with none connected the monitor draws an honest empty frame, never fake video.
//! The program monitor also carries the transform handles for the selected clip.

pub mod overlay;

use crate::ctx::AppCtx;
use crate::shell::widgets::{icon_button, timecode_field};
use crate::theme;
use crate::timeline::icons::Icon;
use crate::timeline::visuals::ClipVisuals;
use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextureId};
use overlay::Xform;
use razor_core::*;

/// What a monitor asks the engine for.
pub struct FrameRequest<'a> {
    pub project: &'a Project,
    pub seq: SequenceId,
    /// Sequence time (program) or source time (source monitor).
    pub time: Time,
    /// Source monitor media; None for the program monitor.
    pub media: Option<MediaId>,
    /// Largest useful size in physical pixels (the engine may render smaller while scrubbing).
    pub max_size: [u32; 2],
}

/// A picture already registered with egui (the engine registers its wgpu texture through
/// `egui_wgpu::Renderer::register_native_texture` and hands back the id).
#[derive(Copy, Clone, Debug)]
pub struct MonitorImage {
    pub texture: TextureId,
    pub size: [u32; 2],
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Transport {
    Play { speed: f64 },
    Pause,
    Seek(Time),
}

/// The playback engine behind both monitors (`wire::monitor::EngineMonitor`).
pub trait MonitorSource {
    /// For the About box and status bar ("razor-engine, DX12").
    fn name(&self) -> String;
    /// The picture for `req`, or None while it isn't ready (draws the empty frame, never stale
    /// video from another time).
    fn frame(&mut self, req: &FrameRequest) -> Option<MonitorImage>;
    /// While the program plays: the engine's clock (audio is master) and whether the engine is
    /// still playing (false once it stopped by itself at the end). None lets the shell keep
    /// time (the play command hasn't reached the engine yet).
    fn clock(&mut self) -> Option<(Time, bool)>;
    fn transport(&mut self, cmd: Transport);
    /// The same two for the source monitor. Only one monitor plays at a time: playing one
    /// pauses the other, and the one playing has the sound.
    fn source_clock(&mut self) -> Option<(Time, bool)> {
        None
    }
    fn source_transport(&mut self, _cmd: Transport) {}
    /// Playback numbers since the last call (for logs): presented, dropped, underruns, fps.
    fn report(&mut self, _source: bool) -> Option<String> {
        None
    }
}

/// For the engine adapter: show a wgpu texture view in a monitor. Register once, then update
/// the same id when the engine swaps textures (no per-frame bind group churn).
#[allow(dead_code)] // The engine adapter calls this after the merge.
pub fn register_wgpu_view(rs: &eframe::egui_wgpu::RenderState, view: &eframe::wgpu::TextureView, old: Option<TextureId>) -> TextureId {
    let mut r = rs.renderer.write();
    match old {
        Some(id) => {
            r.update_egui_texture_from_wgpu_texture(&rs.device, view, eframe::wgpu::FilterMode::Linear, id);
            id
        }
        None => r.register_native_texture(&rs.device, view, eframe::wgpu::FilterMode::Linear),
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MonitorKind {
    Program,
    Source,
}

/// Requests from the monitor's buttons, run by the shell in the right context.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum MonitorAction {
    PlayPause,
    StepBack,
    StepForward,
    ToIn,
    ToOut,
    MarkIn,
    MarkOut,
    ClearIn,
    ClearOut,
    ClearInOut,
    ToggleLoop,
    Insert,
    Overwrite,
    Seek(Time),
}

#[derive(Default)]
pub struct MonitorOut {
    pub focused: bool,
    pub actions: Vec<MonitorAction>,
}

#[derive(Clone, Debug)]
enum HandleDrag {
    Move { from: Pos2, x0: Xform },
    Scale { from: Pos2, x0: Xform },
    Rotate { from: Pos2, x0: Xform },
}

/// 0 means fit.
pub const ZOOMS: [f32; 5] = [0.0, 25.0, 50.0, 100.0, 200.0];

pub struct MonitorView {
    pub kind: MonitorKind,
    pub zoom: f32,
    pub safe_margins: bool,
    /// Source monitor transport (the program uses `AppCtx::playing`).
    pub playing: bool,
    drag: Option<(ItemId, EffectId, HandleDrag)>,
    /// Source monitor: the marks last mirrored from the project into `AppCtx::source`.
    seen_marks: Option<(MediaId, Option<Time>, Option<Time>)>,
    /// Waveform peaks for a sound-only source, reused every frame.
    peaks: Vec<(f32, f32)>,
    /// The last title measured for its handles: (what was measured, its box in the layer).
    title_box: Option<(String, [f64; 4])>,
}

impl MonitorView {
    pub fn new(kind: MonitorKind) -> MonitorView {
        MonitorView { kind, zoom: 0.0, safe_margins: false, playing: false, drag: None, seen_marks: None, peaks: Vec::new(), title_box: None }
    }

    /// Source monitor: keep `AppCtx::source`'s in and out equal to the project's source marks
    /// (so undo and redo move them). Marks something wrote into `AppCtx::source` directly (the
    /// transcript's clip mode) become an undoable edit first. Call once per frame.
    pub fn sync_source_marks(&mut self, cx: &mut AppCtx) {
        let Some((m, i, o)) = cx.source else {
            self.seen_marks = None;
            return;
        };
        let stored = cx.project.source_marks(m);
        let direct = match self.seen_marks {
            Some((sm, si, so)) if sm == m => (si, so) != (i, o),
            // A clip opened with marks already set.
            _ => (i.is_some() || o.is_some()) && (i, o) != stored,
        };
        if direct && (i, o) != stored && cx.project.media(m).is_some() {
            let label = match (i == stored.0, o == stored.1) {
                (false, true) => if i.is_some() { "Mark In" } else { "Clear In" },
                (true, false) => if o.is_some() { "Mark Out" } else { "Clear Out" },
                _ => if i.is_none() && o.is_none() { "Clear In and Out" } else { "Mark In and Out" },
            };
            cx.edit(label, |p| p.set_source_marks(m, i, o));
        }
        let (i, o) = cx.project.source_marks(m);
        cx.source = Some((m, i, o));
        self.seen_marks = cx.source;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, engine: Option<&mut (dyn MonitorSource + 'static)>, vis: &mut dyn ClipVisuals) -> MonitorOut {
        let mut out = MonitorOut::default();
        let full = ui.available_rect_before_wrap();
        ui.allocate_rect(full, Sense::hover());
        if ui.rect_contains_pointer(full) && ui.input(|i| i.pointer.any_pressed()) {
            out.focused = true;
        }
        let id = ui.scope_id().with(("monitor", self.kind as u8));
        let p = ui.painter().clone();
        p.rect_filled(full, CornerRadius::ZERO, theme::BG1);
        let top = Rect::from_min_size(full.min, vec2(full.width(), 24.0));
        let transport = Rect::from_min_max(pos2(full.left(), full.bottom() - 38.0), full.max);
        let scrub = Rect::from_min_max(pos2(full.left() + 10.0, transport.top() - 16.0), pos2(full.right() - 10.0, transport.top() - 2.0));
        let area = Rect::from_min_max(pos2(full.left() + 8.0, top.bottom() + 4.0), pos2(full.right() - 8.0, scrub.top() - 6.0));

        let rate = cx.rate();
        let (frame_px, title, time, duration, marks, media) = self.subject(cx);

        // Header: what's showing, zoom, safe margins.
        p.text(top.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, &title, theme::medium(11.5), theme::TEXT_DIM);
        let zr = Rect::from_min_size(pos2(top.right() - 76.0, top.top() + 3.0), vec2(68.0, 18.0));
        let zlabel = if self.zoom == 0.0 { "Fit".to_string() } else { format!("{:.0}%", self.zoom) };
        let mut zoom = self.zoom;
        ui.put(zr, |ui: &mut egui::Ui| {
            egui::ComboBox::from_id_salt(id.with("zoom"))
                .selected_text(zlabel)
                .width(60.0)
                .show_ui(ui, |ui| {
                    for z in ZOOMS {
                        let l = if z == 0.0 { "Fit".to_string() } else { format!("{z:.0}%") };
                        ui.selectable_value(&mut zoom, z, l);
                    }
                })
                .response
        });
        self.zoom = zoom;
        let sm = Rect::from_min_size(pos2(zr.left() - 26.0, top.top() + 2.0), vec2(20.0, 20.0));
        if icon_button(ui, sm, id.with("safe"), Icon::SafeMargins, self.safe_margins, "Safe Margins").clicked() {
            self.safe_margins = !self.safe_margins;
        }
        if self.kind == MonitorKind::Program && cx.compare.color_page {
            let cr = Rect::from_min_size(pos2(sm.left() - 124.0, top.top() + 3.0), vec2(118.0, 18.0));
            crate::gaps::compare::header(ui, cx, cr, id);
        }

        // Picture.
        let ppp = ui.ctx().pixels_per_point();
        let canvas = canvas_rect(area, frame_px, self.zoom, ppp);
        let pp = p.with_clip_rect(area);
        pp.rect_filled(area, CornerRadius::ZERO, theme::VIEWER);
        let max_size = [(canvas.width() * ppp).round().max(1.0) as u32, (canvas.height() * ppp).round().max(1.0) as u32];
        // An empty source monitor has nothing to ask for (media None means the program).
        let empty_source = self.kind == MonitorKind::Source && media.is_none();
        // A song (or any file without picture) shows its waveform, so it can be marked by ear
        // and by eye; there's no frame to ask the engine for.
        let sound_only = media.and_then(|m| cx.project.media(m)).filter(|m| m.info.video.is_none() && !m.info.audio.is_empty()).map(|m| (m.id, m.info.audio[0].stream_index));
        if let Some((m, stream)) = sound_only {
            self.waveform(ui, &pp, area, id, m, stream, time, duration, marks, vis, &mut out);
        }
        let connected = engine.is_some();
        let image = engine.filter(|_| !empty_source && sound_only.is_none()).and_then(|e| {
            let req = FrameRequest { project: &cx.project, seq: cx.seq, time, media, max_size };
            e.frame(&req)
        });
        match image {
            Some(img) => {
                let compared = self.kind == MonitorKind::Program && crate::gaps::compare::paint(ui, cx, &pp, area, canvas, frame_px, ppp, img.texture, time, id).is_some();
                if !compared {
                    pp.image(img.texture, canvas, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
            }
            None if sound_only.is_some() => {}
            None => {
                pp.rect_filled(canvas, CornerRadius::ZERO, Color32::BLACK);
                pp.rect_stroke(canvas, CornerRadius::ZERO, Stroke::new(1.0, theme::LINE), StrokeKind::Outside);
                let msg = match (self.kind, media) {
                    (MonitorKind::Source, None) => "No clip loaded\nDouble-click media in the bin",
                    // Attached, but the first frame of this spot isn't decoded yet.
                    _ if connected => "Loading the frame...",
                    _ => "No preview engine connected",
                };
                let fps = rate.fps();
                let fps_txt = if (fps - fps.round()).abs() < 0.001 { format!("{fps:.0}") } else { format!("{fps:.3}") };
                let info = format!("{} x {}   {} fps", frame_px[0], frame_px[1], fps_txt);
                for (li, line) in msg.lines().enumerate() {
                    pp.text(canvas.center() - vec2(0.0, 10.0 + 8.0 * (msg.lines().count() as f32 - 1.0) - 16.0 * li as f32), Align2::CENTER_CENTER, line, theme::body(12.0), theme::TEXT_FAINT);
                }
                pp.text(canvas.center() + vec2(0.0, 18.0), Align2::CENTER_CENTER, info, theme::mono(10.5), theme::alpha(theme::TEXT_FAINT, 0.7));
            }
        }
        if self.safe_margins && sound_only.is_none() {
            let st = Stroke::new(1.0, Color32::from_white_alpha(70));
            for k in [0.9, 0.8] {
                let r = Rect::from_center_size(canvas.center(), canvas.size() * k);
                pp.rect_stroke(r, CornerRadius::ZERO, st, StrokeKind::Middle);
            }
            let c = canvas.center();
            pp.line_segment([c - vec2(8.0, 0.0), c + vec2(8.0, 0.0)], st);
            pp.line_segment([c - vec2(0.0, 8.0), c + vec2(0.0, 8.0)], st);
        }
        // AI mask object clicks take the program monitor while they're being picked.
        if self.kind == MonitorKind::Program && !cx.compare.active() && !crate::creative::masks::monitor_overlay(ui, cx, canvas, frame_px, id) {
            self.handles(ui, cx, canvas, frame_px, id);
        }

        // Scrub bar.
        self.scrub_bar(ui, &p, scrub, id, time, duration, marks, &mut out);

        // Transport.
        let tc = Rect::from_min_size(pos2(transport.left() + 8.0, transport.top() + 7.0), vec2(118.0, 24.0));
        if let Some(t) = timecode_field(ui, id.with("tc"), tc, time, rate, theme::ACCENT, 14.0) {
            out.actions.push(MonitorAction::Seek(t.max(Time::ZERO)));
        }
        let dur_text = match marks {
            (Some(i), Some(o)) => format!("{}", (o - i).timecode(rate)),
            _ => duration.timecode(rate),
        };
        let playing = match self.kind {
            MonitorKind::Program => cx.playing,
            MonitorKind::Source => self.playing,
        };
        let mut buttons: Vec<(Icon, MonitorAction, &str, bool)> = vec![
            (Icon::MarkIn, MonitorAction::MarkIn, "Mark In (I)", false),
            (Icon::MarkOut, MonitorAction::MarkOut, "Mark Out (O)", false),
            (Icon::ToIn, MonitorAction::ToIn, "Go to In (Shift+I)", false),
            (Icon::StepBack, MonitorAction::StepBack, "Step Back (Left)", false),
            (if playing { Icon::Pause } else { Icon::Play }, MonitorAction::PlayPause, "Play / Pause (Space)", playing),
            (Icon::StepForward, MonitorAction::StepForward, "Step Forward (Right)", false),
            (Icon::ToOut, MonitorAction::ToOut, "Go to Out (Shift+O)", false),
            (Icon::Loop, MonitorAction::ToggleLoop, "Loop", cx.loop_playback),
        ];
        if self.kind == MonitorKind::Source {
            buttons.push((Icon::Insert, MonitorAction::Insert, "Insert (,)", false));
            buttons.push((Icon::Overwrite, MonitorAction::Overwrite, "Overwrite (.)", false));
        }
        let bw = 28.0;
        // Spacers before the step buttons, Loop and the edit buttons.
        let spaced = |a: MonitorAction| matches!(a, MonitorAction::StepBack | MonitorAction::ToggleLoop | MonitorAction::Insert);
        let width = |b: &[(Icon, MonitorAction, &str, bool)]| b.iter().map(|x| bw + if spaced(x.1) { 5.0 } else { 0.0 }).sum::<f32>();
        // A narrow monitor: the buttons stay clear of the timecode field, the duration goes
        // first, then Go to In/Out and Loop.
        let dur = p.layout_no_wrap(dur_text, theme::mono(12.0), theme::TEXT_DIM);
        let left = tc.right() + 8.0;
        let with_dur = transport.right() - 10.0 - dur.size().x - 8.0;
        let show_dur = width(&buttons) <= with_dur - left;
        let right = if show_dur { with_dur } else { transport.right() - 6.0 };
        if width(&buttons) > right - left {
            buttons.retain(|b| !matches!(b.1, MonitorAction::ToIn | MonitorAction::ToOut | MonitorAction::ToggleLoop));
        }
        if show_dur {
            p.galley(pos2(transport.right() - 10.0 - dur.size().x, transport.center().y - dur.size().y / 2.0), dur, theme::TEXT_DIM);
        }
        let total = width(&buttons);
        let mut x = (transport.center().x - total / 2.0).min(right - total).max(left);
        for (i, (icon, act, tip, on)) in buttons.into_iter().enumerate() {
            if spaced(act) {
                x += 5.0;
            }
            let r = Rect::from_min_size(pos2(x, transport.top() + 6.0), vec2(bw - 2.0, 26.0));
            let big = act == MonitorAction::PlayPause;
            let resp = icon_button(ui, if big { r } else { r.shrink(2.0) }, id.with(("btn", i)), icon, on, tip);
            if resp.clicked() {
                out.actions.push(act);
            }
            x += bw;
        }
        out
    }

    /// (frame size in pixels, title, current time, duration, (in, out), source media).
    fn subject(&self, cx: &AppCtx) -> ([u32; 2], String, Time, Time, (Option<Time>, Option<Time>), Option<MediaId>) {
        let s = cx.sequence();
        match self.kind {
            MonitorKind::Program => ([s.settings.width, s.settings.height], format!("Program: {}", s.name), cx.playhead, s.duration(), (s.mark_in, s.mark_out), None),
            MonitorKind::Source => match cx.source.and_then(|(m, i, o)| cx.project.media(m).map(|mi| (mi, i, o))) {
                Some((m, i, o)) => {
                    let (w, h) = m.info.display_size().unwrap_or((s.settings.width, s.settings.height));
                    let d = if m.info.duration >= Time::MAX { cx.project.default_still_duration() } else { m.info.duration };
                    ([w, h], format!("Source: {}", m.name), cx.source_time, d, (i, o), Some(m.id))
                }
                None => ([s.settings.width, s.settings.height], "Source: (no clip)".into(), Time::ZERO, Time::ZERO, (None, None), None),
            },
        }
    }

    /// A sound-only source: the whole file's waveform across the picture area, the in to out
    /// range lit, everything outside it dimmed, in and out brackets and the playhead. Click or
    /// drag to move the playhead, as on the scrub bar.
    #[allow(clippy::too_many_arguments)]
    fn waveform(&mut self, ui: &mut egui::Ui, p: &egui::Painter, area: Rect, id: Id, media: MediaId, stream: u32, time: Time, duration: Time, marks: (Option<Time>, Option<Time>), vis: &mut dyn ClipVisuals, out: &mut MonitorOut) {
        let r = area.shrink2(vec2(12.0, 16.0));
        if r.width() < 8.0 || r.height() < 8.0 {
            return;
        }
        let total = duration.max(Time::from_frames(1, Rate::FPS_30));
        let x = |t: Time| r.left() + (t.secs() / total.secs()).clamp(0.0, 1.0) as f32 * r.width();
        let resp = ui.interact(r, id.with("wave"), Sense::click_and_drag());
        let mut time = time;
        if resp.is_pointer_button_down_on()
            && let Some(pt) = ui.input(|i| i.pointer.latest_pos())
        {
            let t = Time::from_secs(total.secs() * ((pt.x - r.left()) / r.width()).clamp(0.0, 1.0) as f64);
            if t != time {
                time = t;
                out.actions.push(MonitorAction::Seek(t));
                ui.ctx().request_repaint();
            }
        }
        p.rect_filled(r, CornerRadius::same(2), theme::BG1);
        let mid = r.center().y;
        p.hline(r.x_range(), mid, Stroke::new(1.0, theme::LINE));
        let cols = (r.width().floor() as usize).clamp(1, 4096);
        if vis.peaks(media, stream, TimeRange::new(Time::ZERO, total), cols, &mut self.peaks) {
            let amp = r.height() * 0.46;
            let step = r.width() / cols as f32;
            let mut mesh = egui::Mesh::default();
            for (i, (lo, hi)) in self.peaks.iter().take(cols).enumerate() {
                let x0 = r.left() + i as f32 * step;
                let top = mid - hi.clamp(-1.0, 1.0) * amp - 0.5;
                let bot = mid - lo.clamp(-1.0, 1.0) * amp + 0.5;
                mesh.add_colored_rect(Rect::from_min_max(pos2(x0, top), pos2((x0 + step.max(1.0)).min(r.right()), bot)), theme::WAVEFORM);
            }
            p.add(Shape::mesh(mesh));
        } else {
            p.text(r.center() - vec2(0.0, 14.0), Align2::CENTER_CENTER, "Reading the waveform...", theme::body(12.0), theme::TEXT_FAINT);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
        // Outside in to out goes dark; the range gets the ruler's in/out band along the top.
        if marks.0.is_some() || marks.1.is_some() {
            let a = x(marks.0.unwrap_or(Time::ZERO));
            let b = x(marks.1.unwrap_or(total));
            let shade = Color32::from_black_alpha(150);
            p.rect_filled(Rect::from_min_max(r.min, pos2(a, r.bottom())), CornerRadius::ZERO, shade);
            p.rect_filled(Rect::from_min_max(pos2(b, r.top()), r.max), CornerRadius::ZERO, shade);
            p.rect_filled(Rect::from_min_max(pos2(a, r.top()), pos2(b, r.top() + 4.0)), CornerRadius::ZERO, theme::alpha(theme::ACCENT, 0.3));
            let bracket = |t: Time, inward: f32| {
                let px = x(t);
                let st = Stroke::new(2.0, theme::ACCENT);
                p.vline(px, r.y_range(), st);
                p.line_segment([pos2(px, r.top() + 1.0), pos2(px + 6.0 * inward, r.top() + 1.0)], st);
                p.line_segment([pos2(px, r.bottom() - 1.0), pos2(px + 6.0 * inward, r.bottom() - 1.0)], st);
            };
            if let Some(t) = marks.0 {
                bracket(t, 1.0);
            }
            if let Some(t) = marks.1 {
                bracket(t, -1.0);
            }
        }
        let ppp = ui.ctx().pixels_per_point();
        let px = (x(time) * ppp).round() / ppp;
        p.vline(px, r.y_range(), Stroke::new(2.0, theme::ACCENT));
        p.add(Shape::convex_polygon(vec![pos2(px - 6.0, r.top() - 8.0), pos2(px + 6.0, r.top() - 8.0), pos2(px, r.top())], theme::ACCENT, Stroke::NONE));
    }

    #[allow(clippy::too_many_arguments)]
    fn scrub_bar(&mut self, ui: &mut egui::Ui, p: &egui::Painter, r: Rect, id: Id, time: Time, duration: Time, marks: (Option<Time>, Option<Time>), out: &mut MonitorOut) {
        let total = duration.max(Time::from_secs(1.0));
        let x = |t: Time| r.left() + (t.secs() / total.secs()) as f32 * r.width();
        // Take the pointer first, from the press on (no 6 px drag threshold), and draw the head
        // where it is now: the shell only seeks after the panels have drawn.
        let resp = ui.interact(r, id.with("scrub"), Sense::click_and_drag());
        let mut time = time;
        if resp.is_pointer_button_down_on() {
            if let Some(pt) = ui.input(|i| i.pointer.latest_pos()) {
                let k = ((pt.x - r.left()) / r.width()).clamp(0.0, 1.0) as f64;
                let t = Time::from_secs(total.secs() * k);
                if t != time {
                    time = t;
                    out.actions.push(MonitorAction::Seek(t));
                    ui.ctx().request_repaint();
                }
            }
        }
        let mid = r.center().y;
        p.rect_filled(Rect::from_min_max(pos2(r.left(), mid - 1.5), pos2(r.right(), mid + 1.5)), CornerRadius::same(1), theme::BG3);
        if marks.0.is_some() || marks.1.is_some() {
            let a = x(marks.0.unwrap_or(Time::ZERO));
            let b = x(marks.1.unwrap_or(total));
            p.rect_filled(Rect::from_min_max(pos2(a, mid - 2.5), pos2(b, mid + 2.5)), CornerRadius::same(1), theme::alpha(theme::ACCENT, 0.5));
        }
        // Same build as the timeline's playhead: a 2 px line on whole pixels under a head.
        let px = (x(time.min(total)) * ui.ctx().pixels_per_point()).round() / ui.ctx().pixels_per_point();
        p.vline(px, (r.top() + 6.0)..=r.bottom(), Stroke::new(2.0, theme::ACCENT));
        p.add(Shape::convex_polygon(vec![pos2(px - 6.0, r.top()), pos2(px + 6.0, r.top()), pos2(px, r.top() + 8.0)], theme::ACCENT, Stroke::NONE));
        // In and out ticks, so a mark sitting alone is visible too.
        let tick = |t: Time, inward: f32| {
            let px = x(t.min(total));
            let st = Stroke::new(1.5, theme::ACCENT);
            p.line_segment([pos2(px, r.top() + 2.0), pos2(px, r.bottom() - 2.0)], st);
            p.line_segment([pos2(px, r.top() + 2.0), pos2(px + 3.0 * inward, r.top() + 2.0)], st);
            p.line_segment([pos2(px, r.bottom() - 2.0), pos2(px + 3.0 * inward, r.bottom() - 2.0)], st);
        };
        if let Some(t) = marks.0 {
            tick(t, 1.0);
        }
        if let Some(t) = marks.1 {
            tick(t, -1.0);
        }
        // Right click: the marking menu (Premiere has these on the monitor's context menu).
        resp.context_menu(|ui| {
            let mut item = |ui: &mut egui::Ui, label: &str, keys: &str, enabled: bool, act: MonitorAction| {
                let b = egui::Button::new(label).shortcut_text(keys);
                if ui.add_enabled(enabled, b).clicked() {
                    out.actions.push(act);
                    ui.close();
                }
            };
            item(ui, "Mark In", "I", true, MonitorAction::MarkIn);
            item(ui, "Mark Out", "O", true, MonitorAction::MarkOut);
            ui.separator();
            item(ui, "Clear In", "Ctrl+Shift+I", marks.0.is_some(), MonitorAction::ClearIn);
            item(ui, "Clear Out", "Ctrl+Shift+O", marks.1.is_some(), MonitorAction::ClearOut);
            item(ui, "Clear In and Out", "Ctrl+Shift+X", marks.0.is_some() || marks.1.is_some(), MonitorAction::ClearInOut);
        });
    }

    /// Transform handles for the first selected video clip under the playhead.
    fn handles(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, canvas: Rect, frame_px: [u32; 2], id: Id) {
        let frame = [frame_px[0] as f64, frame_px[1] as f64];
        let k = canvas.width() as f64 / frame[0].max(1.0);
        let to_screen = |q: [f64; 2]| pos2(canvas.left() + (q[0] * k) as f32, canvas.top() + (q[1] * k) as f32);
        let to_frame = |p: Pos2| [((p.x - canvas.left()) as f64) / k, ((p.y - canvas.top()) as f64) / k];

        let target = transform_target(cx);
        let Some((item, effect, local, x, media_px)) = target else {
            if let Some(_d) = self.drag.take() {
                cx.history.commit(&mut cx.project);
            }
            return;
        };
        // Titles and shapes fill the frame as a layer; the box goes around what's drawn on it.
        let part = match cx.sequence().item(item).map(|it| &it.kind) {
            Some(ItemKind::Title(t)) => self.title_part(t, frame),
            Some(ItemKind::Shape(sh)) => [sh.rect[0].min(sh.rect[0] + sh.rect[2]), sh.rect[1].min(sh.rect[1] + sh.rect[3]), sh.rect[0].max(sh.rect[0] + sh.rect[2]), sh.rect[1].max(sh.rect[1] + sh.rect[3])],
            _ => overlay::WHOLE,
        };
        // Scale and rotate about the middle of the box for a part, the pivot for a whole layer.
        let about = |x: &Xform| if part == overlay::WHOLE { overlay::pivot(x, frame) } else { overlay::center(&overlay::part_corners(x, media_px, frame, part)) };
        let q = overlay::part_corners(&x, media_px, frame, part);
        let rh = overlay::part_rotate_handle(&x, media_px, frame, part, 26.0 / k);
        let pts: Vec<Pos2> = q.iter().map(|c| to_screen(*c)).collect();
        let p = ui.painter().with_clip_rect(canvas.expand(40.0));
        p.add(Shape::closed_line(pts.clone(), Stroke::new(1.0, theme::ACCENT)));
        let top_mid = pos2((pts[0].x + pts[1].x) / 2.0, (pts[0].y + pts[1].y) / 2.0);
        let rh_s = to_screen(rh);
        p.line_segment([top_mid, rh_s], Stroke::new(1.0, theme::alpha(theme::ACCENT, 0.7)));
        p.circle(rh_s, 4.5, theme::BG0, Stroke::new(1.5, theme::ACCENT));
        for c in &pts {
            let r = Rect::from_center_size(*c, vec2(8.0, 8.0));
            p.rect(r, CornerRadius::ZERO, theme::BG0, Stroke::new(1.5, theme::ACCENT), StrokeKind::Middle);
        }
        p.circle_stroke(to_screen(about(&x)), 3.0, Stroke::new(1.0, theme::alpha(theme::ACCENT, 0.8)));

        let resp = ui.interact(canvas.expand(30.0), id.with("handles"), Sense::click_and_drag());
        let ptr = ui.input(|i| i.pointer.latest_pos());
        let hover_kind = |pt: Pos2| -> Option<u8> {
            if pt.distance(rh_s) <= 8.0 {
                Some(2)
            } else if pts.iter().any(|c| c.distance(pt) <= 8.0) {
                Some(1)
            } else if overlay::inside(&q, to_frame(pt)) {
                Some(0)
            } else {
                None
            }
        };
        if let Some(pt) = ptr {
            if resp.hovered() || resp.dragged() {
                let kind = match &self.drag {
                    Some((_, _, HandleDrag::Move { .. })) => Some(0),
                    Some((_, _, HandleDrag::Scale { .. })) => Some(1),
                    Some((_, _, HandleDrag::Rotate { .. })) => Some(2),
                    None => hover_kind(pt),
                };
                match kind {
                    Some(0) => ui.ctx().set_cursor_icon(egui::CursorIcon::Move),
                    Some(1) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe),
                    Some(2) => ui.ctx().set_cursor_icon(egui::CursorIcon::Alias),
                    _ => {}
                }
            }
        }
        if resp.drag_started() {
            if let Some(start) = ui.input(|i| i.pointer.press_origin()) {
                let d = match hover_kind(start) {
                    Some(0) => Some(HandleDrag::Move { from: start, x0: x.clone() }),
                    Some(1) => Some(HandleDrag::Scale { from: start, x0: x.clone() }),
                    Some(2) => Some(HandleDrag::Rotate { from: start, x0: x.clone() }),
                    _ => None,
                };
                if let Some(d) = d {
                    let label = match d {
                        HandleDrag::Move { .. } => "Move in Frame",
                        HandleDrag::Scale { .. } => "Scale",
                        HandleDrag::Rotate { .. } => "Rotate",
                    };
                    cx.history.begin(label, &cx.project);
                    self.drag = Some((item, effect, d));
                }
            }
        }
        if let (Some((it, eff, d)), Some(pt)) = (&self.drag, ptr) {
            if resp.dragged() {
                let seq = cx.seq;
                let shift = ui.input(|i| i.modifiers.shift);
                let (name, value, pos) = match d {
                    HandleDrag::Move { from, x0 } => {
                        let df = [((pt.x - from.x) as f64) / k, ((pt.y - from.y) as f64) / k];
                        ("position", Value::Vec2(overlay::moved(x0, frame, df)), None)
                    }
                    HandleDrag::Scale { from, x0 } => {
                        let (sc, pos) = overlay::scaled_about(x0, frame, about(x0), to_frame(*from), to_frame(pt));
                        ("scale", Value::Float(sc), Some(pos))
                    }
                    HandleDrag::Rotate { from, x0 } => {
                        let (r, pos) = overlay::rotated_about(x0, frame, about(x0), to_frame(*from), to_frame(pt), shift);
                        ("rotation", Value::Float(r), Some(pos))
                    }
                };
                let _ = cx.project.set_param(seq, *it, *eff, name, value, Some(local));
                // Turning or scaling about anything but the pivot moves the layer too.
                if let Some(pos) = pos.filter(|_| part != overlay::WHOLE) {
                    let _ = cx.project.set_param(seq, *it, *eff, "position", Value::Vec2(pos), Some(local));
                }
            }
        }
        if resp.drag_stopped() && self.drag.take().is_some() {
            cx.history.commit(&mut cx.project);
        }
    }
}

impl MonitorView {
    /// Where a title's text block sits on its full-frame layer, `[x0, y0, x1, y1]` normalized:
    /// measured with the same fonts and units as the renderer (a 1080 design unit on the
    /// frame's short side, wrapped at `max_width`), centered on the title's position, plus its
    /// background box padding. Cached while the title doesn't change.
    fn title_part(&mut self, t: &Title, frame: [f64; 2]) -> [f64; 4] {
        use razor_core::template::TextMeasure;
        let key = format!("{:?}|{:?}|{:?}|{}|{:?}", t.text, t.style, t.position, t.max_width, frame);
        if let Some((k, b)) = &self.title_box
            && *k == key
        {
            return *b;
        }
        let unit = frame[0].min(frame[1]) / 1080.0;
        let wrap = (t.max_width > 0.0).then(|| t.max_width * frame[0] / unit);
        let m = razor_templates::fonts::FontMeasure::shared().measure(&t.text, &t.style, wrap);
        let b = if m.block[0] <= 0.0 || m.block[1] <= 0.0 {
            overlay::WHOLE
        } else {
            let pad = t.style.background.map(|(_, p)| p.max(0.0)).unwrap_or(0.0) + t.style.stroke.map(|(_, w)| w.max(0.0) / 2.0).unwrap_or(0.0);
            let (w, h) = ((m.block[0] + 2.0 * pad) * unit, (m.block[1] + 2.0 * pad) * unit);
            let (cx, cy) = (t.position[0] * frame[0], t.position[1] * frame[1]);
            [(cx - w / 2.0) / frame[0], (cy - h / 2.0) / frame[1], (cx + w / 2.0) / frame[0], (cy + h / 2.0) / frame[1]]
        };
        self.title_box = Some((key, b));
        b
    }
}

/// Selected video clip under the playhead with a transform: (item, effect, local time, values,
/// media pixel size).
fn transform_target(cx: &AppCtx) -> Option<(ItemId, EffectId, Time, Xform, [f64; 2])> {
    let s = cx.sequence();
    let frame = [s.settings.width as f64, s.settings.height as f64];
    for id in &cx.selection.items {
        let Some(track) = s.track_of(*id) else { continue };
        if track.kind != TrackKind::Video || track.hidden {
            continue;
        }
        let Some(it) = s.item(*id) else { continue };
        if !it.enabled || !it.range().contains(cx.playhead) {
            continue;
        }
        let Some(e) = it.effect("razor.transform") else { continue };
        let local = cx.playhead - it.start;
        let f = |n: &str, d: f64| e.get(n, local).map(|v| v.f()).unwrap_or(d);
        let v2 = |n: &str, d: [f64; 2]| e.get(n, local).map(|v| v.as_vec2()).unwrap_or(d);
        let x = Xform {
            fit: e.get("fit", local).map(|v| v.as_str().to_string()).unwrap_or_else(|| "fit".into()),
            position: v2("position", [0.5, 0.5]),
            scale: f("scale", 100.0),
            scale_x: f("scale_x", 100.0),
            scale_y: f("scale_y", 100.0),
            rotation: f("rotation", 0.0),
            anchor: v2("anchor", [0.5, 0.5]),
        };
        let media_px = match &it.kind {
            ItemKind::Media { media, .. } => cx.project.media(*media).and_then(|m| m.info.display_size()).map(|(w, h)| [w as f64, h as f64]).unwrap_or(frame),
            _ => frame,
        };
        return Some((it.id, e.id, local, x, media_px));
    }
    None
}

/// Where the picture goes in the monitor: fit (zoom 0) or a fixed percentage of the frame's
/// pixel size, centered.
pub fn canvas_rect(area: Rect, frame_px: [u32; 2], zoom: f32, ppp: f32) -> Rect {
    let (fw, fh) = (frame_px[0].max(1) as f32, frame_px[1].max(1) as f32);
    let size = if zoom <= 0.0 {
        let k = (area.width() / fw).min(area.height() / fh);
        vec2(fw * k, fh * k)
    } else {
        vec2(fw, fh) * (zoom / 100.0) / ppp
    };
    let r = Rect::from_center_size(area.center(), size);
    // Snap to whole pixels so the frame border stays crisp.
    Rect::from_min_size(pos2(r.left().round(), r.top().round()), vec2(r.width().round(), r.height().round()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_fits_and_zooms() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let fit = canvas_rect(area, [1080, 1920], 0.0, 1.0);
        assert_eq!(fit.height(), 600.0);
        assert!((fit.width() - 337.5).abs() <= 1.0);
        assert!((fit.center().x - 400.0).abs() <= 1.0);
        let half = canvas_rect(area, [1920, 1080], 50.0, 1.0);
        assert_eq!(half.width(), 960.0);
        let hidpi = canvas_rect(area, [1920, 1080], 100.0, 2.0);
        assert_eq!(hidpi.width(), 960.0);
    }
}
