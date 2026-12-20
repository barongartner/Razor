//! The editor window: menu bar, docked pages, status bar, shortcuts, playback clock, project
//! files, import and autosave. Repaints only while playing or when something changes, so an
//! idle Razor sits near 0% CPU.

use crate::ctx::{AppCtx, Command};
use crate::monitors::{MonitorAction, MonitorKind, MonitorSource, MonitorView, Transport};
use crate::panel::Panel;
use crate::shell::dock::{self, DockViewer, Focus};
use crate::shell::import::{self, Importer, MediaProber, Placement};
use crate::shell::keymap::{Keymap, ShortcutEditor};
use crate::shell::menus::{self, MenuCmd, MenuState};
use crate::shell::pages::{self, Page};
use crate::shell::project_io::{IoEvent, Pick, ProjectIo, Settings};
use crate::shell::shot::{Shooter, ShotPlan, Stats};
use crate::shell::status::{self, SaveState, StatusInfo, StatusLine};
use crate::theme;
use crate::timeline::script::{Script, ScriptKind};
use crate::timeline::visuals::{ClipVisuals, NoVisuals};
use crate::timeline::TimelineView;
use eframe::egui::{self, Color32, Frame, Margin};
use egui_dock::DockState;
use razor_core::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What to do once the "save changes?" question is answered.
#[derive(Clone, Debug)]
pub enum AfterConfirm {
    New,
    Open(Option<PathBuf>),
    Quit,
}

pub struct SpeedDialog {
    pub items: Vec<ItemId>,
    pub percent: f64,
    pub reverse: bool,
    pub ripple: bool,
    pub ramp: crate::timeline::edit::Ramp,
    /// Slow motion speed for a ramp, percent.
    pub slow: f64,
}

pub struct RazorApp {
    pub cx: AppCtx,
    pub timeline: TimelineView,
    /// The Cut page's own viewer mode and timelines.
    pub cut: crate::cut::CutPage,
    /// Window > Second Window: panels in a window of their own, for a second monitor.
    pub second: crate::shell::second::SecondWindow,
    pub program: MonitorView,
    pub source: MonitorView,
    pub panels: Vec<Box<dyn Panel>>,
    /// The playback engine after the merge. None draws the "no engine" frame.
    pub engine: Option<Box<dyn MonitorSource>>,
    pub visuals: Box<dyn ClipVisuals>,
    pub prober: Option<Arc<dyn MediaProber>>,
    pub importer: Importer,
    pub io: ProjectIo,
    pub settings: Settings,
    pub keymap: Keymap,
    pub shortcut_editor: ShortcutEditor,
    pub page: Page,
    pub docks: HashMap<Page, DockState<String>>,
    /// Maximized panel and layout-change tracking for the docks.
    pub dock_ui: dock::DockUi,
    pub focus: Focus,
    pub status: StatusLine,
    clock: Option<(Instant, Time, f64)>,
    /// Source monitor clock: started at, from, speed (negative plays backwards).
    source_clock: Option<(Instant, Time, f64)>,
    play_range: Option<TimeRange>,
    pub confirm: Option<AfterConfirm>,
    /// "Save" in the save-changes question: what to do once that save lands.
    after_save: Option<AfterConfirm>,
    pub speed_dialog: Option<SpeedDialog>,
    /// A seek that must wait until the engine has this frame's edit (`seek_after_edit`).
    pub seek_after_sync: Option<Time>,
    pub about: bool,
    pub gpu: String,
    pub fonts: theme::FontReport,
    pub(crate) frame_ms: f32,
    /// View > Developer > Show Frame Times: UI and timeline frame times in the status bar.
    pub show_frame_times: bool,
    title_shown: String,
    pub(crate) settings_dirty: bool,
    fullscreen: bool,
    pub(crate) quit_confirmed: bool,
    pub(crate) shooter: Option<Shooter>,
    bench: Vec<Stats>,
    bench_queue: Vec<(ScriptKind, String)>,
    pub(crate) last_cpu: f32,
    /// The real crates behind the shell (engine, GPU, hooks). None without a GPU.
    pub wire: Option<crate::wire::Wire>,
    /// The wire being built on a worker during the first frame (`wire::install_later`).
    pub wire_pending: Option<crate::wire::Pending>,
    /// Scripted steps for the screenshot mode.
    pub script: Option<crate::wire::script::Script>,
    /// Files dropped on the window this frame.
    dropped: Vec<PathBuf>,
    /// Import from phone, Premiere import, Project Manager (dialogs/).
    pub dialogs: crate::dialogs::Dialogs,
    /// Version history, workspaces, compare, ducking, recording (gaps/).
    pub gaps: crate::gaps::Gaps,
    /// File > Import / Export of captions and timelines, and their result toast.
    pub interchange: crate::shell::interchange::Interchange,
    /// Frames a plain screenshot run has waited for the program's first frame.
    pub shot_wait: u32,
    /// GPU hiccups (wire/recover.rs): the UI device's lost flag, surface reconfigure retries,
    /// UI frames drawn (for `RAZOR_FAULT`), faults asked for by the script, device recreations
    /// in a row, and when this app (device) started.
    pub gpu_watch: Option<Arc<razor_gpu::health::DeviceWatch>>,
    pub reconfig: crate::wire::recover::Reconfig,
    pub ui_frames: u64,
    pub faults: Vec<crate::wire::recover::Fault>,
    /// Faults that fire at the end of this UI frame (`recover::end_frame`).
    pub late_faults: Vec<crate::wire::recover::Fault>,
    pub gpu_restarts: u32,
    pub gpu_restarting: bool,
    pub started: Instant,
    /// The reopen offer left by the last crash (shell/crash.rs).
    pub crash_offer: Option<crate::shell::crash::Pending>,
    /// Rename, Audio Channels, Normalize, Frame as Image, Preferences, Render Previews, Auto
    /// Captions (items/).
    pub items: crate::items::Items,
    /// Command line files, launches from other Razor processes, the jump list (desktop/).
    pub desktop: crate::desktop::hook::State,
}

/// Bring the Export page forward (scripted exports show their queue).
pub fn show_export_page(app: &mut RazorApp) {
    app.set_page(Page::Export);
}

impl RazorApp {
    pub fn new(cc: &eframe::CreationContext<'_>, project: Project, path: Option<PathBuf>, shot: Option<ShotPlan>, gpu_ctx: Option<razor_gpu::GpuContext>) -> RazorApp {
        let mut laps = crate::desktop::startup::laps();
        let fonts = theme::install_fonts(&cc.egui_ctx);
        laps.lap("fonts");
        theme::apply(&cc.egui_ctx);
        if !crate::icons::load_atlas(&cc.egui_ctx) {
            eprintln!("Razor: icon atlas didn't load; icons won't draw");
        }
        laps.lap("theme and icon atlas");
        let settings = Settings::load();
        let keymap = Keymap::from_saved(&settings.keymap);
        let mut docks = HashMap::new();
        for p in Page::ALL {
            let saved = settings.layouts.get(p.key()).and_then(|v| serde_json::from_value::<DockState<String>>(v.clone()).ok());
            docks.insert(p, saved.unwrap_or_else(|| pages::default_layout(p)));
        }
        let second = crate::shell::second::SecondWindow::load(&settings.second_window, &settings.second_layouts, &mut docks);
        let gpu = cc
            .wgpu_render_state
            .as_ref()
            .map(|rs| {
                let i = rs.adapter.get_info();
                format!("{} ({:?})", i.name.trim(), i.backend)
            })
            .unwrap_or_else(|| "no GPU".into());
        eprintln!("Razor: GPU {gpu}");
        let mut timeline = TimelineView::default();
        timeline.snapping = settings.snapping;
        timeline.linked_selection = settings.linked_selection;
        timeline.show_waveforms = settings.show_waveforms;
        timeline.show_thumbnails = settings.show_thumbnails;
        let mut program = MonitorView::new(MonitorKind::Program);
        program.safe_margins = settings.safe_margins;
        let page = shot.as_ref().and_then(|s| s.page).or_else(|| Page::from_key(&settings.page)).unwrap_or(Page::Edit);
        let mut cx = AppCtx::new(project);
        cx.project_path = path.clone();
        let mut io = ProjectIo::default();
        io.reset_autosave(cx.project.revision);
        io.set_autosave(settings.autosave_minutes, settings.autosave_versions);
        razor_core::helper::set_helper_prefs(settings.helper_prefs());
        // .razorproj opens in this Razor (Windows, HKCU, on a background thread).
        crate::desktop::apply_file_type(settings.register_file_type, shot.is_some());
        laps.lap("settings and layouts");
        let prober = import::FfprobeProber::find().map(|p| Arc::new(p) as Arc<dyn MediaProber>);
        laps.lap("find ffprobe");
        let panels = dock::external_panels();
        laps.lap("panels");
        let crash_offer = crate::shell::crash::pending();
        laps.lap("crash check");
        let mut app = RazorApp {
            cx,
            timeline: TimelineView::default(),
            cut: crate::cut::CutPage::default(),
            program,
            source: MonitorView::new(MonitorKind::Source),
            panels,
            engine: None,
            visuals: Box::new(NoVisuals),
            prober,
            importer: Importer::default(),
            io,
            settings,
            keymap,
            shortcut_editor: ShortcutEditor::default(),
            page,
            docks,
            dock_ui: dock::DockUi::default(),
            second,
            focus: Focus::Timeline,
            status: StatusLine::default(),
            clock: None,
            source_clock: None,
            play_range: None,
            confirm: None,
            after_save: None,
            speed_dialog: None,
            seek_after_sync: None,
            about: false,
            gpu,
            fonts,
            frame_ms: 0.0,
            show_frame_times: std::env::var("RAZOR_FRAME_TIMES").is_ok_and(|v| v != "0" && !v.is_empty()),
            title_shown: String::new(),
            settings_dirty: false,
            fullscreen: false,
            quit_confirmed: false,
            shooter: None,
            bench: Vec::new(),
            bench_queue: Vec::new(),
            last_cpu: 0.0,
            wire: None,
            wire_pending: None,
            script: None,
            dropped: Vec::new(),
            dialogs: Default::default(),
            gaps: Default::default(),
            interchange: Default::default(),
            shot_wait: 0,
            gpu_watch: None,
            reconfig: Default::default(),
            ui_frames: 0,
            faults: Vec::new(),
            late_faults: Vec::new(),
            gpu_restarts: 0,
            gpu_restarting: false,
            started: Instant::now(),
            crash_offer,
            items: Default::default(),
            desktop: Default::default(),
        };
        crate::wire::recover::set_context(&cc.egui_ctx);
        app.panels.extend(crate::dialogs::panels());
        laps.lap("dialog panels");
        // Screenshot runs script their first frames, so they connect everything up front; a
        // normal start draws its first frame while the playback runtime is built.
        if shot.is_some() {
            crate::wire::install(&mut app, cc, gpu_ctx);
        } else {
            crate::wire::install_later(&mut app, cc, gpu_ctx);
        }
        laps.lap("wire (engine, AI, hooks)");
        std::mem::swap(&mut app.timeline, &mut timeline);
        if let Some(p) = path {
            app.settings.add_recent(&p);
            app.settings_dirty = true;
        }
        if app.prober.is_none() && app.wire_pending.is_none() {
            app.status.set("Import isn't wired: ffprobe.exe not found and razor-media's prober isn't connected yet".into());
        }
        if let Some(plan) = shot {
            app.script = crate::wire::script::Script::from_env();
            app.setup_shot(&plan);
            if let Some(q) = &plan.search {
                menus::set_search(&cc.egui_ctx, q);
                menus::request_open(&cc.egui_ctx, "Help");
            } else if let Some(m) = &plan.menu {
                menus::request_open(&cc.egui_ctx, m);
            }
            app.shooter = Some(Shooter::new(plan));
        }
        app
    }

    fn setup_shot(&mut self, plan: &ShotPlan) {
        if let Some(t) = plan.playhead {
            self.cx.playhead = Time::from_secs(t).round_frame(self.cx.rate());
        }
        if let Some(pps) = plan.pps {
            self.timeline.pps = pps;
            self.timeline.scroll = (self.cx.playhead.secs() - 900.0 / pps).max(0.0);
            // Keep the explicit zoom instead of fitting on the first frame.
            self.timeline.skip_fit(self.cx.seq);
        }
        if plan.select {
            let s = self.cx.sequence();
            let item = s.video_tracks.first().and_then(|t| t.item_at(self.cx.playhead).map(|i| t.items[i].id));
            if let Some(i) = item {
                self.cx.selection.items = self.cx.project.expand_linked(self.cx.seq, &[i]);
            }
        }
        if plan.safe {
            self.program.safe_margins = true;
        }
        if let Some(s) = &plan.second {
            let page = self.page;
            let names: Vec<String> =
                if s.trim() == "1" { vec![crate::shell::second::default_panel(page).to_string()] } else { s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect() };
            let main = self.docks.entry(page).or_insert_with(|| pages::default_layout(page));
            for n in names {
                self.second.take(page, main, &n);
            }
        }
        if let Some(t) = &plan.tool {
            if let Some(tool) = crate::timeline::Tool::ALL.iter().copied().find(|x| format!("{x:?}").eq_ignore_ascii_case(t)) {
                self.timeline.tool = tool;
            }
        }
        match plan.drag.as_deref() {
            Some("move") => self.timeline.script = Some(Script::new(ScriptKind::Move, 24, true)),
            Some("trim") => self.timeline.script = Some(Script::new(ScriptKind::Trim, 24, true)),
            Some("drop") => self.timeline.script = Some(Script::new(ScriptKind::BinDrop, 24, true)),
            _ => {}
        }
        if let Some(n) = plan.bench {
            self.bench_queue = vec![
                (ScriptKind::ZoomSweep, format!("Zoom sweep, fit to frame level and back ({n} frames)")),
                (ScriptKind::Scroll, format!("Scroll through the whole sequence ({n} frames)")),
                (ScriptKind::Move, format!("Dragging a linked clip with snapping and ghosts ({n} frames)")),
                (ScriptKind::Trim, format!("Live ripple trim, re-applied every frame ({n} frames)")),
                (ScriptKind::Pan, format!("Middle-button pan, left and right ({n} frames)")),
                (ScriptKind::ZoomSlider, format!("Zoom slider drag with the glide ({n} frames)")),
            ];
            self.bench_queue.reverse();
        }
    }

    pub fn page_dock(&mut self) -> &mut DockState<String> {
        let page = self.page;
        self.docks.entry(page).or_insert_with(|| pages::default_layout(page))
    }

    pub fn fullscreen_toggle(&mut self, ctx: &egui::Context) {
        // F11 with the second window in front is that window's.
        if ctx.viewport_id() == crate::shell::second::id() {
            crate::shell::second::toggle_fullscreen(self, ctx);
            return;
        }
        self.fullscreen = !self.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }

    pub fn mark_settings_dirty(&mut self) {
        self.settings_dirty = true;
    }

    pub fn set_page(&mut self, p: Page) {
        if self.page != p {
            self.page = p;
            self.settings.page = p.key().into();
            self.settings_dirty = true;
        }
    }

    // ---- playback ----------------------------------------------------------------------

    pub fn play(&mut self, speed: f64) {
        // One monitor plays at a time.
        if self.source.playing {
            self.source_stop();
        }
        // Play at the end starts over from the beginning (like Premiere).
        if speed > 0.0 && !self.cx.playing {
            let s = self.cx.sequence();
            let (dur, last) = (s.duration(), (s.duration() - self.cx.rate().frame_duration()).max(Time::ZERO));
            if dur > Time::ZERO && self.cx.playhead >= last {
                self.seek(Time::ZERO);
                self.timeline.reveal(Time::ZERO);
            }
        }
        self.cx.speed = speed;
        self.cx.playing = true;
        self.clock = Some((Instant::now(), self.cx.playhead, speed));
        if let Some(e) = &mut self.engine {
            e.transport(Transport::Play { speed });
        }
    }

    pub fn pause(&mut self) {
        self.cx.playing = false;
        self.clock = None;
        self.play_range = None;
        if let Some(e) = &mut self.engine {
            e.transport(Transport::Pause);
        }
    }

    pub fn toggle_play(&mut self) {
        if self.cx.playing {
            self.pause();
        } else {
            self.play(1.0);
        }
    }

    pub fn play_in_to_out(&mut self) {
        let s = self.cx.sequence();
        let a = s.mark_in.unwrap_or(Time::ZERO);
        let b = s.mark_out.unwrap_or(s.duration());
        if b <= a {
            return;
        }
        self.seek(a);
        self.play(1.0);
        self.play_range = Some(TimeRange::new(a, b));
    }

    /// Seek to where an edit just put the playhead. The engine only gets the edited project in
    /// this frame's wire tick; a seek sent before that was clamped to the old sequence's end, so
    /// after an overwrite at the end the program monitor showed the new clip's first frame.
    pub fn seek_after_edit(&mut self, t: Time) {
        self.cx.playhead = t.max(Time::ZERO);
        self.seek_after_sync = Some(self.cx.playhead);
    }

    pub fn seek(&mut self, t: Time) {
        let t = t.max(Time::ZERO);
        self.cx.playhead = t;
        if self.cx.playing {
            self.clock = Some((Instant::now(), t, self.cx.speed));
        }
        if let Some(e) = &mut self.engine {
            e.transport(Transport::Seek(t));
        }
    }

    /// J/K/L: each L doubles forward speed up to 8x, each J the same in reverse, K stops.
    pub fn shuttle(&mut self, dir: i32) {
        if dir == 0 {
            self.pause();
            self.cx.speed = 1.0;
            return;
        }
        let cur = if self.cx.playing { self.cx.speed } else { 0.0 };
        let next = if dir > 0 {
            if cur <= 0.0 { 1.0 } else { (cur * 2.0).min(8.0) }
        } else if cur >= 0.0 {
            -1.0
        } else {
            (cur * 2.0).max(-8.0)
        };
        self.play(next);
    }

    fn advance_playback(&mut self, ctx: &egui::Context) {
        if self.cx.playing {
            let end = self.cx.sequence().duration();
            let engine_now = self.engine.as_mut().and_then(|e| e.clock());
            let (t, engine_stopped) = match (engine_now, self.clock) {
                (Some((t, playing)), _) => (t, !playing),
                (None, Some((at, from, speed))) => (from + Time::from_secs(at.elapsed().as_secs_f64() * speed), false),
                _ => (self.cx.playhead, false),
            };
            let range = self.play_range.unwrap_or(TimeRange::new(Time::ZERO, end));
            let mut t = t.floor_frame(self.cx.rate());
            if engine_stopped && t < range.end && t > Time::ZERO {
                // The engine stopped by itself on the last frame: so does the shell (looping
                // starts the range again), so the next Play isn't spent pausing.
                if self.cx.loop_playback && range.duration() > Time::ZERO {
                    let speed = self.cx.speed;
                    self.seek(range.start);
                    self.play(speed);
                    t = range.start;
                } else {
                    self.pause();
                }
            } else if engine_stopped && t <= Time::ZERO {
                t = Time::ZERO;
                self.pause();
            } else if t >= range.end {
                if self.cx.loop_playback && range.duration() > Time::ZERO {
                    self.seek(range.start);
                    t = range.start;
                } else {
                    t = range.end;
                    self.pause();
                }
            } else if t <= Time::ZERO && self.cx.speed < 0.0 {
                t = Time::ZERO;
                self.pause();
            }
            self.cx.playhead = t;
            ctx.request_repaint();
        }
        if self.source.playing {
            let len = self.source_len();
            match self.engine.as_mut().and_then(|e| e.source_clock()) {
                // The source engine plays (with sound) and stops by itself at the out mark or
                // the end.
                Some((t, playing)) => {
                    self.cx.source_time = t;
                    if !playing {
                        self.source.playing = false;
                        self.source_clock = None;
                    }
                }
                // No engine, or its play command is still on the way: the shell keeps time.
                None => {
                    if let Some((at, from, speed)) = self.source_clock {
                        let mut t = from + Time::from_secs(at.elapsed().as_secs_f64() * speed);
                        let out = self.cx.source.and_then(|s| s.2).filter(|o| *o > from).unwrap_or(len).min(len);
                        let last = (out - self.source_frame()).max(Time::ZERO);
                        if speed > 0.0 && t >= last {
                            t = last;
                            self.source_stop();
                        } else if speed < 0.0 && t <= Time::ZERO {
                            t = Time::ZERO;
                            self.source_stop();
                        }
                        // The clock stops on whole source frames, so marks set while playing
                        // land on one.
                        self.cx.source_time = t.floor_frame(self.source_rate()).max(Time::ZERO);
                    }
                }
            }
            ctx.request_repaint();
        }
    }

    /// One frame of the source clip (its own rate; the sequence's for stills and sound).
    fn source_frame(&self) -> Time {
        self.source_rate().frame_duration()
    }

    fn source_len(&self) -> Time {
        self.cx
            .source
            .and_then(|(m, _, _)| self.cx.project.media(m))
            .map(|m| if m.info.duration >= Time::MAX { self.cx.project.default_still_duration() } else { m.info.duration })
            .unwrap_or(Time::ZERO)
    }

    pub fn source_toggle(&mut self) {
        if self.cx.source.is_none() {
            return;
        }
        if self.source.playing {
            self.source_stop();
        } else {
            self.source_play(1.0);
        }
    }

    /// Play the source monitor at a speed (with its sound; pauses the program). Forward from
    /// the out mark (or the end) starts over from the in mark (or the start), like Premiere.
    pub fn source_play(&mut self, speed: f64) {
        let Some((_, mark_in, mark_out)) = self.cx.source else { return };
        if self.cx.playing {
            self.pause();
        }
        let len = self.source_len();
        let frame = self.source_frame();
        let t = self.cx.source_time;
        let stop = mark_out.filter(|o| t < *o).unwrap_or(len).min(len);
        if speed > 0.0 && len > Time::ZERO && t >= (stop - frame).max(Time::ZERO) {
            let restart = mark_in.filter(|i| *i < (len - frame).max(Time::ZERO)).unwrap_or(Time::ZERO);
            self.source_seek(restart);
        }
        self.source.playing = true;
        self.source_clock = Some((Instant::now(), self.cx.source_time, speed));
        if let Some(e) = &mut self.engine {
            e.source_transport(Transport::Play { speed });
        }
    }

    pub fn source_stop(&mut self) {
        self.source.playing = false;
        self.source_clock = None;
        if let Some(e) = &mut self.engine {
            e.source_transport(Transport::Pause);
        }
    }

    /// J/K/L in the source monitor: each L doubles forward speed up to 8x, each J the same in
    /// reverse, K (0) stops.
    pub fn source_shuttle(&mut self, dir: i32) {
        if dir == 0 {
            self.source_stop();
            return;
        }
        let cur = if self.source.playing { self.source_clock.map(|c| c.2).unwrap_or(1.0) } else { 0.0 };
        let next = if dir > 0 {
            if cur <= 0.0 { 1.0 } else { (cur * 2.0).min(8.0) }
        } else if cur >= 0.0 {
            -1.0
        } else {
            (cur * 2.0).max(-8.0)
        };
        self.source_play(next);
    }

    /// Frame rate of the source monitor's clip (the sequence's for stills and sound).
    pub fn source_rate(&self) -> Rate {
        self.cx
            .source
            .and_then(|(m, _, _)| self.cx.project.media(m))
            .and_then(|m| m.info.video.as_ref().filter(|_| m.info.kind == MediaKind::Video).map(|v| v.rate))
            .filter(|r| r.num > 0 && r.den > 0)
            .unwrap_or_else(|| self.cx.rate())
    }

    pub fn source_seek(&mut self, t: Time) {
        let len = self.source_len();
        let rate = self.source_rate();
        // Whole frames only (the last one at most), so marks always land on a frame.
        let last = (len - rate.frame_duration()).max(Time::ZERO).floor_frame(rate);
        self.cx.source_time = t.round_frame(rate).clamp(Time::ZERO, last.max(Time::ZERO));
        if let Some(c) = &mut self.source_clock {
            (c.0, c.1) = (Instant::now(), self.cx.source_time);
        }
        if let Some(e) = &mut self.engine {
            e.source_transport(Transport::Seek(self.cx.source_time));
        }
    }

    // ---- commands from panels -------------------------------------------------------------

    fn run_commands(&mut self, ctx: &egui::Context) {
        let cmds = std::mem::take(&mut self.cx.commands);
        // The reshape note was already shown by edit's own status line; never tack it onto a
        // later, unrelated one.
        self.cx.shape_note = None;
        for c in cmds {
            match c {
                Command::Seek(t) => {
                    self.seek(t);
                    // Panels drew this frame before the seek; show it on the next one now.
                    ctx.request_repaint();
                }
                Command::Play => self.play(1.0),
                Command::Pause => self.pause(),
                Command::TogglePlay => self.toggle_play(),
                Command::Shuttle(s) => {
                    if s == 0.0 {
                        self.pause();
                    } else {
                        self.play(s);
                    }
                }
                Command::OpenSource(m) => {
                    if self.cx.source.map(|s| s.0) != Some(m) {
                        if self.source.playing {
                            self.source_stop();
                        }
                        let (i, o) = self.cx.project.source_marks(m);
                        self.cx.source = Some((m, i, o));
                        self.cx.source_time = Time::ZERO;
                    }
                    self.focus = Focus::Source;
                    self.show_panel(pages::SOURCE);
                }
                // The Media panel turns drops on the bin into Import; the window already
                // imported those files this frame, so skip the copy.
                Command::Import(paths) if !paths.is_empty() && paths == self.dropped => {}
                Command::Import(paths) => {
                    if paths.is_empty() {
                        self.io.pick(Pick::Import, None, ctx);
                    } else {
                        self.import(paths, None, ctx);
                    }
                }
                Command::Export => self.set_page(Page::Export),
                Command::SaveProject => self.save(false, ctx),
                Command::SaveProjectAs => self.save(true, ctx),
                Command::Status(s) => self.status.set(s),
                Command::Undo => self.undo(),
                Command::Redo => self.redo(),
                Command::NewProject => self.request(AfterConfirm::New, ctx),
                Command::OpenProject(p) => self.request(AfterConfirm::Open(p), ctx),
                Command::EditSource { overwrite } => crate::timeline::edit::edit_source(&mut self.cx, overwrite),
                Command::ShowPage(name) => {
                    if let Some(p) = Page::from_key(&name) {
                        self.set_page(p);
                    }
                }
                Command::ShowSequence { seq, at } => self.show_sequence(seq, at),
                Command::CloseSequence(seq) => self.close_sequence(seq),
                Command::DeleteSequence(seq) => self.delete_sequence(seq),
            }
        }
    }

    pub fn undo(&mut self) {
        if self.cx.history.in_transaction() {
            return;
        }
        let label = self.cx.history.undo_label().map(|s| s.to_string());
        if self.cx.history.undo(&mut self.cx.project) {
            self.ensure_sequence();
            self.cx.prune_selection();
            self.sync_source_marks();
            self.status.set(format!("Undo {}", label.unwrap_or_default()));
        }
    }

    pub fn redo(&mut self) {
        if self.cx.history.in_transaction() {
            return;
        }
        let label = self.cx.history.redo_label().map(|s| s.to_string());
        if self.cx.history.redo(&mut self.cx.project) {
            self.ensure_sequence();
            self.cx.prune_selection();
            self.sync_source_marks();
            self.status.set(format!("Redo {}", label.unwrap_or_default()));
        }
    }

    pub fn import(&mut self, paths: Vec<PathBuf>, place: Option<Placement>, ctx: &egui::Context) {
        match &self.prober {
            Some(p) => {
                self.importer.start(p.clone(), paths, place, ctx.clone());
                self.status.set("Importing...".into());
            }
            None => self.status.set("Import isn't wired yet: no prober (ffprobe.exe not found, razor-media not connected)".into()),
        }
    }

    // ---- project files -----------------------------------------------------------------

    pub fn save(&mut self, save_as: bool, ctx: &egui::Context) {
        match (&self.cx.project_path, save_as) {
            (Some(p), false) => {
                let p = p.clone();
                self.io.save(&self.cx.project, p, false, ctx);
            }
            _ => {
                let dir = self.cx.project_path.as_ref().and_then(|p| p.parent().map(|d| d.to_path_buf())).or_else(|| Some(crate::shell::paths::projects_dir()));
                if let Some(d) = &dir {
                    let _ = std::fs::create_dir_all(d);
                }
                self.io.pick(Pick::SaveAs, dir, ctx);
            }
        }
    }

    /// New/Open/Quit, asking about unsaved changes first.
    pub fn request(&mut self, what: AfterConfirm, ctx: &egui::Context) {
        if self.cx.dirty() {
            self.confirm = Some(what);
        } else {
            self.proceed(what, ctx);
        }
    }

    fn proceed(&mut self, what: AfterConfirm, ctx: &egui::Context) {
        match what {
            AfterConfirm::New => {
                self.pause();
                self.cx.replace_project(Project::new_blank("Untitled"), None);
                self.io.reset_autosave(self.cx.project.revision);
                self.timeline.tabs = Default::default();
                self.timeline.fit();
                self.status.set("New project".into());
            }
            AfterConfirm::Open(Some(p)) => self.io.open(p, ctx),
            AfterConfirm::Open(None) => {
                // No recent project yet: start in Razor's Projects folder, not the system's
                // default (on Baron's PC that's on C:, which is full).
                let dir = self.settings.recent.first().and_then(|p| p.parent().map(|d| d.to_path_buf())).or_else(|| Some(crate::shell::paths::projects_dir()));
                self.io.pick(Pick::Open, dir, ctx);
            }
            AfterConfirm::Quit => {
                self.quit_confirmed = true;
                // The main window, even when the key was pressed in the second one.
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
            }
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        for ev in self.io.poll() {
            match ev {
                IoEvent::Saved { path, revision, autosave } => {
                    if !autosave {
                        if self.cx.project_path.as_ref() != Some(&path) {
                            self.cx.project_path = Some(path.clone());
                        }
                        self.cx.saved_revision = self.cx.saved_revision.max(revision);
                        self.settings.add_recent(&path);
                        self.settings_dirty = true;
                        self.status.set(format!("Saved {}", path.display()));
                        if let Some(what) = self.after_save.take() {
                            self.proceed(what, ctx);
                        }
                    }
                }
                IoEvent::SaveFailed { path, error, autosave } => {
                    if !autosave {
                        self.after_save = None;
                    }
                    self.status.set(format!("{} failed for {}: {error}", if autosave { "Autosave" } else { "Save" }, path.display()));
                }
                IoEvent::Opened { path, project } => {
                    self.pause();
                    self.cx.replace_project(*project, Some(path.clone()));
                    self.io.reset_autosave(self.cx.project.revision);
                    self.timeline.tabs = Default::default();
                    self.timeline.fit();
                    self.settings.add_recent(&path);
                    self.settings_dirty = true;
                    self.status.set(format!("Opened {}", path.display()));
                    crate::desktop::hook::on_opened(self, &path, ctx);
                }
                IoEvent::OpenFailed { path, error } => {
                    crate::desktop::hook::on_open_failed(self, &path);
                    self.settings.recent.retain(|r| r != &path);
                    self.settings_dirty = true;
                    self.status.set(format!("Couldn't open {}: {error}", path.display()));
                }
                IoEvent::Picked { pick, paths } => match pick {
                    Pick::Open => {
                        if let Some(p) = paths.into_iter().next() {
                            self.io.open(p, ctx);
                        }
                    }
                    Pick::SaveAs => {
                        if let Some(mut p) = paths.into_iter().next() {
                            if p.extension().is_none() {
                                p.set_extension(PROJECT_EXT);
                            }
                            if let Some(stem) = p.file_stem() {
                                let name = stem.to_string_lossy().to_string();
                                self.cx.project.name = name;
                            }
                            self.io.save(&self.cx.project, p, false, ctx);
                        }
                    }
                    Pick::Import => {
                        if !paths.is_empty() {
                            self.import(paths, None, ctx);
                        }
                    }
                },
            }
        }
        for done in self.importer.poll() {
            let placed = done.place.is_some();
            let ids = import::apply(&mut self.cx, done);
            if let Some(w) = &self.wire {
                w.on_import(&self.cx.project, &ids);
            }
            crate::creative::on_import(&mut self.cx, &ids);
            if !placed {
                if let Some(first) = ids.first() {
                    if self.cx.source.is_none() {
                        self.cx.source = Some((*first, None, None));
                        self.cx.source_time = Time::ZERO;
                    }
                }
            } else {
                self.timeline.reveal(self.cx.playhead);
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let (files, pos) = ctx.input(|i| (i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>(), i.pointer.latest_pos()));
        self.dropped = files.clone();
        self.drop_files(files, pos, ctx);
    }

    /// Files dropped on the window at `pos` (None: not over the timeline, so into the bin).
    pub fn drop_files(&mut self, files: Vec<PathBuf>, pos: Option<egui::Pos2>, ctx: &egui::Context) {
        if files.is_empty() {
            return;
        }
        // A project file opens (asking about unsaved changes first); media imports.
        if let Some(proj) = files.iter().find(|f| f.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case(PROJECT_EXT)).unwrap_or(false)) {
            self.request(AfterConfirm::Open(Some(proj.clone())), ctx);
            return;
        }
        let place = pos.and_then(|p| self.drop_target(p)).map(|(video, audio, at)| Placement { video, audio, at });
        self.import(files, place, ctx);
    }

    /// Drops from the media bin (`MediaDrag`) and the effects browser (`EffectDrag`) onto the
    /// timeline. egui keeps a drag payload until the end of the frame the pointer is released
    /// in, so this runs every frame and acts only on that frame.
    fn handle_panel_drops(&mut self, ctx: &egui::Context) {
        let (released, pos, ctrl) = ctx.input(|i| (i.pointer.any_released(), i.pointer.latest_pos(), i.modifiers.command));
        if !released {
            return;
        }
        let Some(pos) = pos else { return };
        if let Some(drag) = egui::DragAndDrop::payload::<crate::panels::MediaDrag>(ctx) {
            let Some((video, audio, at)) = self.drop_target(pos) else { return };
            egui::DragAndDrop::clear_payload(ctx);
            let seq = self.cx.seq;
            let mode = if ctrl { ops::PlaceMode::Insert } else { ops::PlaceMode::Overwrite };
            let media = drag.media.clone();
            let label = if media.len() == 1 { "Add Clip".to_string() } else { format!("Add {} Clips", media.len()) };
            let placed = self.cx.edit(&label, |p| {
                let mut t = at;
                let mut ids = Vec::new();
                for m in &media {
                    let Some(info) = p.media(*m).map(|x| x.info.clone()) else { continue };
                    let len = if info.duration >= Time::MAX { p.default_still_duration() } else { info.duration };
                    let v = if info.video.is_some() { video } else { None };
                    let a = if !info.audio.is_empty() { audio } else { None };
                    if v.is_none() && a.is_none() {
                        continue;
                    }
                    ids.extend(p.add_clip(seq, *m, None, t, v, a, mode)?);
                    t += len;
                }
                Ok(ids)
            });
            if let Some(ids) = placed {
                self.cx.selection.items = ids;
                let msg = format!("{label} at {}", at.timecode(self.cx.rate()));
                self.cx.status(msg);
            }
            ctx.request_repaint();
            return;
        }
        if let Some(drag) = egui::DragAndDrop::payload::<crate::panels::BinThingDrag>(ctx) {
            let Some((video, audio, at)) = self.drop_target(pos) else { return };
            egui::DragAndDrop::clear_payload(ctx);
            let seq = self.cx.seq;
            let mode = if ctrl { ops::PlaceMode::Insert } else { ops::PlaceMode::Overwrite };
            let rate = self.cx.rate();
            match *drag {
                crate::panels::BinThingDrag::Sequence(inner) => {
                    if let Some(ids) = self.cx.edit("Add Nested Sequence", |p| p.place_sequence(seq, inner, video, audio, at, mode)) {
                        self.cx.selection.items = ids;
                        self.status.set(format!("Nested sequence at {}", at.timecode(rate)));
                    }
                }
                crate::panels::BinThingDrag::Adjustment(def) => match video {
                    Some(track) => {
                        if let Some(id) = self.cx.edit("Add Adjustment Layer", |p| p.place_adjustment_layer(seq, def, track, at)) {
                            self.cx.selection.items = vec![id];
                            self.status.set("Adjustment layer: effects on it change every track below".into());
                        }
                    }
                    None => self.status.set("Drop adjustment layers on a video track".into()),
                },
            }
            ctx.request_repaint();
            return;
        }
        if let Some(drag) = egui::DragAndDrop::payload::<crate::creative::TemplateDrag>(ctx) {
            let Some((video, _, at)) = self.timeline.drop_target(&self.cx, pos) else { return };
            egui::DragAndDrop::clear_payload(ctx);
            crate::creative::templates::drop_on_timeline(&mut self.cx, &drag, video, at);
            ctx.request_repaint();
            return;
        }
        if let Some(drag) = egui::DragAndDrop::payload::<crate::panels::EffectDrag>(ctx) {
            let Some((video, audio, at)) = self.drop_target(pos) else { return };
            egui::DragAndDrop::clear_payload(ctx);
            let s = self.cx.sequence();
            let track = video.or(audio);
            let item = track.and_then(|tid| s.track(tid)).and_then(|t| t.item_at(at).map(|i| t.items[i].id));
            // Transitions go to the edit point nearest the pointer, even when it's over a clip.
            let transition = matches!(drag.effect_kind, razor_core::registry::EffectKind::Transition | razor_core::registry::EffectKind::AudioTransition);
            let item = if transition { None } else { item };
            let target = match (item, track) {
                (Some(i), _) => crate::panels::DropTarget::Item(i),
                (None, Some(track)) => crate::panels::DropTarget::Track { track, at },
                (None, None) => return,
            };
            crate::panels::drop_effect(&mut self.cx, drag.kind, target);
            ctx.request_repaint();
        }
    }

    /// Track and time under a screen position on the current page's timeline.
    fn drop_target(&self, pos: egui::Pos2) -> Option<(Option<TrackId>, Option<TrackId>, Time)> {
        if self.page == Page::Cut {
            self.cut.drop_target(&self.cx, pos)
        } else {
            self.timeline.drop_target(&self.cx, pos)
        }
    }

    // ---- panels --------------------------------------------------------------------------

    /// Every panel name the Window menu offers.
    pub fn panel_names(&self) -> Vec<String> {
        let mut v: Vec<String> = pages::BUILT_IN.iter().map(|s| s.to_string()).collect();
        for e in pages::EXPECTED {
            v.push(e.to_string());
        }
        for p in &self.panels {
            let t = p.title().to_string();
            let taken = v.iter().any(|x| x.eq_ignore_ascii_case(&t)) || pages::EXPECTED.iter().any(|e| dock::find_panel(std::slice::from_ref(p), e).is_some());
            if !taken {
                v.push(t);
            }
        }
        v
    }

    /// Bring a panel forward on the current page, adding it if the page doesn't have it.
    pub fn show_panel(&mut self, name: &str) {
        // In the second window: bring it forward there.
        let page = self.page;
        if self.second.has(page, name)
            && let Some(d) = self.second.docks.get_mut(&page)
            && let Some(path) = d.find_tab(&name.to_string())
        {
            let _ = d.set_active_tab(path);
            self.second.focus_next = true;
            return;
        }
        let dock = self.page_dock();
        if let Some(path) = dock.find_tab(&name.to_string()) {
            let _ = dock.set_active_tab(path);
        } else {
            dock.push_to_focused_leaf(name.to_string());
        }
        self.settings_dirty = true;
    }

    /// Collect the settings; `now` writes them on this thread (on exit), otherwise a
    /// background writer does.
    fn save_settings(&mut self, now: bool) {
        self.settings.keymap = self.keymap.to_saved();
        self.settings.snapping = self.timeline.snapping;
        self.settings.linked_selection = self.timeline.linked_selection;
        self.settings.show_waveforms = self.timeline.show_waveforms;
        self.settings.show_thumbnails = self.timeline.show_thumbnails;
        self.settings.safe_margins = self.program.safe_margins;
        self.second.save(&mut self.settings.second_layouts);
        self.settings.second_window = crate::shell::second::Place { open: self.second.open, ..self.second.place.clone() };
        self.settings.layouts.clear();
        for (p, d) in &self.docks {
            if let Ok(v) = serde_json::to_value(d) {
                self.settings.layouts.insert(p.key().into(), v);
            }
        }
        if now {
            if let Err(e) = self.settings.save() {
                eprintln!("Razor: couldn't save settings: {e}");
            }
        } else {
            self.settings.save_in_background();
        }
        self.settings_dirty = false;
    }

    // ---- frame ---------------------------------------------------------------------------

    fn monitor_action(&mut self, ctx: &egui::Context, kind: MonitorKind, a: MonitorAction) {
        use crate::shell::keymap::Action;
        match (kind, a) {
            (MonitorKind::Source, MonitorAction::PlayPause) => self.source_toggle(),
            (MonitorKind::Source, MonitorAction::Seek(t)) => {
                self.source_seek(t);
                ctx.request_repaint();
            }
            (MonitorKind::Source, MonitorAction::Insert) => crate::timeline::edit::edit_source(&mut self.cx, false),
            (MonitorKind::Source, MonitorAction::Overwrite) => crate::timeline::edit::edit_source(&mut self.cx, true),
            (MonitorKind::Source, other) => {
                let prev = self.focus;
                self.focus = Focus::Source;
                let act = match other {
                    MonitorAction::StepBack => Some(Action::StepBack),
                    MonitorAction::StepForward => Some(Action::StepForward),
                    MonitorAction::ToIn => Some(Action::GoToIn),
                    MonitorAction::ToOut => Some(Action::GoToOut),
                    MonitorAction::MarkIn => Some(Action::MarkIn),
                    MonitorAction::MarkOut => Some(Action::MarkOut),
                    MonitorAction::ClearIn => Some(Action::ClearIn),
                    MonitorAction::ClearOut => Some(Action::ClearOut),
                    MonitorAction::ClearInOut => Some(Action::ClearInOut),
                    MonitorAction::ToggleLoop => Some(Action::ToggleLoop),
                    _ => None,
                };
                if let Some(act) = act {
                    self.run_action(ctx, act);
                }
                self.focus = prev;
            }
            (MonitorKind::Program, MonitorAction::Seek(t)) => {
                self.seek(t);
                self.timeline.reveal(t);
                // The timeline drew before this seek: draw the next frame now, not on the
                // next mouse move.
                ctx.request_repaint();
            }
            (MonitorKind::Program, MonitorAction::PlayPause) => self.toggle_play(),
            (MonitorKind::Program, other) => {
                let prev = self.focus;
                self.focus = Focus::Program;
                let act = match other {
                    MonitorAction::StepBack => Some(Action::StepBack),
                    MonitorAction::StepForward => Some(Action::StepForward),
                    MonitorAction::ToIn => Some(Action::GoToIn),
                    MonitorAction::ToOut => Some(Action::GoToOut),
                    MonitorAction::MarkIn => Some(Action::MarkIn),
                    MonitorAction::MarkOut => Some(Action::MarkOut),
                    MonitorAction::ClearIn => Some(Action::ClearIn),
                    MonitorAction::ClearOut => Some(Action::ClearOut),
                    MonitorAction::ClearInOut => Some(Action::ClearInOut),
                    MonitorAction::ToggleLoop => Some(Action::ToggleLoop),
                    MonitorAction::Insert => Some(Action::Insert),
                    MonitorAction::Overwrite => Some(Action::Overwrite),
                    _ => None,
                };
                if let Some(act) = act {
                    self.run_action(ctx, act);
                }
                self.focus = prev;
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        crate::wire::recover::crash_offer(self, ctx);
        if self.shortcut_editor.show(ctx, &mut self.keymap) {
            self.settings_dirty = true;
        }
        if let Some(what) = self.confirm.clone() {
            let name = self.cx.display_name();
            let mut choice = None;
            egui::Modal::new(egui::Id::new("confirm-save")).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(egui::RichText::new(format!("Save changes to \"{name}\"?")).font(theme::semibold(14.0)));
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Your changes are lost if you don't save them.").color(theme::TEXT_DIM));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        choice = Some(0);
                    }
                    if ui.button("Don't Save").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        choice = Some(2);
                    }
                });
            });
            match choice {
                Some(0) => {
                    self.confirm = None;
                    match self.cx.project_path.clone() {
                        // Saved on the background writer; New/Open/Quit goes ahead when it lands.
                        Some(p) => {
                            self.after_save = Some(what);
                            self.io.save(&self.cx.project, p, false, ctx);
                        }
                        None => {
                            self.status.set("Save the project first (Ctrl+Shift+S), then try again".into());
                            self.save(true, ctx);
                        }
                    }
                }
                Some(1) => {
                    self.confirm = None;
                    self.cx.saved_revision = self.cx.project.revision;
                    self.proceed(what, ctx);
                }
                Some(_) => self.confirm = None,
                None => {}
            }
        }
        if let Some(d) = &mut self.speed_dialog {
            let mut close = false;
            let mut apply = false;
            egui::Window::new("Speed / Duration").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                use crate::timeline::edit::Ramp;
                egui::Grid::new("speed").num_columns(2).show(ui, |ui| {
                    ui.label("Speed ramp");
                    egui::ComboBox::from_id_salt("speed_ramp").selected_text(d.ramp.label()).width(200.0).show_ui(ui, |ui| {
                        for r in Ramp::ALL {
                            ui.selectable_value(&mut d.ramp, r, r.label());
                        }
                    });
                    ui.end_row();
                    let ramped = d.ramp != Ramp::None;
                    ui.label("Speed");
                    ui.add_enabled(!ramped, egui::DragValue::new(&mut d.percent).range(1.0..=10000.0).suffix(" %").speed(1.0));
                    ui.end_row();
                    if ramped {
                        ui.label("Slow motion");
                        ui.add(egui::DragValue::new(&mut d.slow).range(1.0..=100.0).suffix(" %").speed(0.5)).on_hover_text("12.5% plays every frame of 240 fps footage in a 30 fps sequence");
                        ui.end_row();
                    }
                    if !ramped {
                        ui.label("");
                        ui.checkbox(&mut d.reverse, "Reverse Speed");
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(&mut d.ripple, "Ripple Edit, Shifting Trailing Clips");
                        ui.end_row();
                    } else {
                        ui.label("");
                        ui.label(egui::RichText::new("The clip keeps its length; the ramp plays less of the source.").color(theme::TEXT_FAINT));
                        ui.end_row();
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        apply = true;
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        close = true;
                    }
                });
            });
            if apply {
                let (items, pct, rev, rip) = (d.items.clone(), d.percent, d.reverse, d.ripple);
                if d.ramp == crate::timeline::edit::Ramp::None {
                    crate::timeline::edit::set_speed(&mut self.cx, &items, pct, rev, rip);
                } else {
                    let (ramp, slow) = (d.ramp, d.slow);
                    crate::timeline::edit::set_ramp(&mut self.cx, &items, ramp, slow);
                }
                close = true;
            }
            if close {
                self.speed_dialog = None;
            }
        }
        if self.about {
            let mut open = true;
            egui::Window::new("About Razor").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.label(egui::RichText::new("Razor").font(theme::semibold(18.0)).color(theme::ACCENT));
                ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                ui.add_space(6.0);
                egui::Grid::new("about").num_columns(2).show(ui, |ui| {
                    ui.label("GPU");
                    ui.label(&self.gpu);
                    ui.end_row();
                    ui.label("Preview engine");
                    ui.label(self.engine.as_ref().map(|e| e.name()).unwrap_or_else(|| "not connected".into()));
                    ui.end_row();
                    ui.label("Media prober");
                    ui.label(self.prober.as_ref().map(|p| p.name().to_string()).unwrap_or_else(|| "none".into()));
                    ui.end_row();
                    ui.label("Fonts");
                    ui.label(format!("{}, {}", self.fonts.ui, self.fonts.mono));
                    ui.end_row();
                    ui.label("Settings");
                    ui.label(crate::shell::paths::settings_file().display().to_string());
                    ui.end_row();
                    ui.label("Autosave");
                    ui.label(self.io.autosave_dir.display().to_string());
                    ui.end_row();
                });
            });
            self.about = open;
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let name = self.cx.display_name();
        let t = format!("Razor - {name}{}", if self.cx.dirty() { " *" } else { "" });
        if t != self.title_shown {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title_shown = t;
        }
    }

    fn bench_tick(&mut self) -> bool {
        if self.bench_queue.is_empty() && self.timeline.script.is_none() {
            return true;
        }
        if self.shooter.as_ref().map(|s| s.plan.bench.is_none()).unwrap_or(true) {
            // Screenshot of a held drag: ready once the drag reached its middle.
            return self.timeline.script.as_ref().map(|s| s.finished() || (s.hold && s.frame + 1 >= s.total / 2)).unwrap_or(true);
        }
        let n = self.shooter.as_ref().and_then(|s| s.plan.bench).unwrap_or(0);
        match &self.timeline.script {
            Some(s) if !s.finished() => {
                if let Some(st) = self.bench.last_mut() {
                    st.timeline_ms.push(self.timeline.last_ms);
                    st.ui_ms.push(self.frame_ms);
                    st.frame_ms.push(self.last_cpu);
                }
                false
            }
            _ => {
                self.timeline.script = None;
                if let Some((kind, name)) = self.bench_queue.pop() {
                    self.bench.push(Stats { name, ..Default::default() });
                    self.timeline.script = Some(Script::new(kind, n, false));
                    false
                } else {
                    self.finish_bench();
                    true
                }
            }
        }
    }

    fn finish_bench(&mut self) {
        let s = self.cx.sequence();
        let mut report = format!(
            "Razor timeline benchmark\nGPU: {}\nSequence: {} items on {} tracks, {}\n\n",
            self.gpu,
            s.items().count(),
            s.video_tracks.len() + s.audio_tracks.len(),
            s.duration().timecode(s.settings.rate)
        );
        for st in &self.bench {
            // Skip the first few frames of each phase (setup, galley cache warm-up).
            let mut st = st.clone();
            for v in [&mut st.timeline_ms, &mut st.ui_ms, &mut st.frame_ms] {
                if v.len() > 5 {
                    v.drain(..3);
                }
            }
            report.push_str(&st.report());
        }
        eprintln!("{report}");
        let out = self
            .shooter
            .as_ref()
            .and_then(|s| s.plan.bench_out.clone().or_else(|| s.plan.path.as_ref().map(|p| p.with_extension("bench.txt"))))
            .unwrap_or_else(|| crate::shell::paths::root().join("Bench.txt"));
        let _ = std::fs::write(&out, report);
        self.bench.clear();
    }
}

impl eframe::App for RazorApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let t0 = Instant::now();
        let ctx = ui.ctx().clone();
        self.last_cpu = frame.info().cpu_usage.unwrap_or(0.0) * 1000.0;
        let rev_before = self.cx.project.revision;
        self.ensure_sequence();
        // GPU hiccups: injected faults, surface reconfigure retries, a lost device (the window
        // closes and main runs the app again on a new device).
        if crate::wire::recover::app_frame(self, &ctx, frame) {
            return;
        }

        crate::desktop::hook::frame(self, &ctx);
        {
            let _s = crate::profile::span("poll background");
            self.poll_background(&ctx);
        }
        self.handle_dropped_files(&ctx);
        self.handle_panel_drops(&ctx);
        crate::gaps::record::keys(self, &ctx);
        {
            let _s = crate::profile::span("shortcuts");
            self.handle_shortcuts(&ctx);
        }
        {
            let _s = crate::profile::span("playback clock");
            self.advance_playback(&ctx);
        }
        let menu_span = crate::profile::span("menu bar");

        // Menu bar.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F1)) {
            menus::request_open(&ctx, "Help");
        }
        let mut menu_cmds = Vec::new();
        egui::Panel::top("razor-menu")
            .exact_size(28.0)
            .frame(Frame::new().fill(theme::BG0).inner_margin(Margin::symmetric(4, 0)))
            .show(ui, |ui| {
                let rect = ui.max_rect();
                let menus_right = ui.horizontal_centered(|ui| {
                    let names: Vec<(String, bool)> = self.panel_names().into_iter().map(|n| {
                        let open = self.docks.get(&self.page).is_some_and(|d| d.find_tab(&n).is_some()) || self.second.has(self.page, &n);
                        (n, open)
                    }).collect();
                    let ws_names: Vec<String> = self.settings.workspaces.keys().cloned().collect();
                    let ws_cur = crate::gaps::workspaces::current(self);
                    let st = MenuState {
                        workspaces: &ws_names,
                        workspace: &ws_cur,
                        recent: &self.settings.recent,
                        panels: &names,
                        page: self.page,
                        snapping: self.timeline.snapping,
                        linked: self.timeline.linked_selection,
                        waveforms: self.timeline.show_waveforms,
                        thumbnails: self.timeline.show_thumbnails,
                        safe_margins: self.program.safe_margins,
                        loop_playback: self.cx.loop_playback,
                        fullscreen: self.fullscreen,
                        second_window: self.second.open,
                        frame_times: self.show_frame_times,
                    };
                    menu_cmds = menus::menu_bar(ui, &self.cx, &self.keymap, &st, rect.bottom());
                    ui.min_rect().right()
                }).inner;
                menus::title(ui, rect, &self.cx, menus_right);
            });
        drop(menu_span);

        // Status and page bar.
        let mut page_pick = None;
        egui::Panel::bottom("razor-status").exact_size(30.0).frame(Frame::new().fill(theme::BG0)).show(ui, |ui| {
            let save = if self.io.busy() {
                SaveState::Saving
            } else if self.cx.dirty() {
                SaveState::Unsaved
            } else if self.cx.project_path.is_some() {
                SaveState::Saved
            } else {
                SaveState::NeverSaved
            };
            let dev = self.show_frame_times.then_some((self.frame_ms, self.timeline.last_ms, self.gpu.as_str()));
            let info = StatusInfo { page: self.page, save, busy: self.importer.busy() || self.io.busy(), dev };
            page_pick = status::bar(ui, &self.status, &info);
        });
        if let Some(p) = page_pick {
            self.set_page(p);
        }

        // The page.
        let dock_span = crate::profile::span("dock");
        let mut monitor_actions = Vec::new();
        let style = theme::dock_style(&ctx.global_style());
        let mut dock_cmds = Vec::new();
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let page = self.page;
            if page == Page::Cut {
                crate::cut::ui(self, ui, &mut monitor_actions);
                return;
            }
            let dock = self.docks.entry(page).or_insert_with(|| pages::default_layout(page));
            // The Color page's timeline is short: show the tracks with footage, sized to fit.
            self.timeline.chrome.fit_tracks = page == Page::Color;
            let mut viewer = DockViewer {
                cx: &mut self.cx,
                timeline: &mut self.timeline,
                program: &mut self.program,
                source: &mut self.source,
                panels: &mut self.panels,
                engine: self.engine.as_deref_mut(),
                visuals: self.visuals.as_mut(),
                keymap: &self.keymap,
                focus: &mut self.focus,
                monitor_actions: &mut monitor_actions,
                cmds: Vec::new(),
                maximized: false,
                second: false,
            };
            dock_cmds = dock::show(ui, page, dock, &mut self.dock_ui, &mut viewer, style);
        });
        {
            let _s = crate::profile::span("second window");
            crate::shell::second::frame(self, &ctx, &mut monitor_actions);
        }
        for c in dock_cmds {
            match c {
                dock::DockCmd::ResetLayout => self.menu_cmd(&ctx, MenuCmd::ResetLayout),
                dock::DockCmd::ToSecond(name) => {
                    let page = self.page;
                    let main = self.docks.entry(page).or_insert_with(|| pages::default_layout(page));
                    self.second.take(page, main, &name);
                    self.settings_dirty = true;
                }
                _ => {}
            }
        }
        // Layouts are saved when they change (a drop, a resize, a menu pick), not just on exit.
        if ctx.input(|i| i.pointer.any_released()) {
            let page = self.page;
            if let Some(d) = self.docks.get(&page)
                && self.dock_ui.layout_changed(page, d)
            {
                self.settings_dirty = true;
            }
        }
        drop(dock_span);
        let after_span = crate::profile::span("actions and commands");

        for (k, a) in monitor_actions {
            self.monitor_action(&ctx, k, a);
        }
        for a in std::mem::take(&mut self.timeline.actions) {
            self.run_action(&ctx, a);
        }
        for c in menu_cmds {
            self.menu_cmd(&ctx, c);
        }
        self.dialogs(&ctx);
        crate::dialogs::frame(self, &ctx);
        crate::gaps::frame(self, &ctx);
        crate::items::frame(self, &ctx);
        self.interchange.frame(&ctx, &mut self.cx, self.prober.as_ref());
        self.run_commands(&ctx);
        if self.cx.project.revision != rev_before {
            self.cx.prune_selection();
        }
        drop(after_span);
        // Source marks follow the project (undo, redo), and marks written straight into the
        // source (transcript clip mode) become an undoable edit.
        self.source.sync_source_marks(&mut self.cx);
        {
            let _s = crate::profile::span("wire tick");
            crate::wire::tick(self);
        }
        if let Some(t) = self.seek_after_sync.take() {
            self.seek(t);
        }
        crate::wire::recover::track_project(self);
        {
            let _s = crate::profile::span("creative tick");
            crate::creative::tick(&mut self.cx, &ctx);
        }
        let _tail = crate::profile::span("autosave, settings, script");

        // Quit with unsaved work asks first.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit_confirmed && self.cx.dirty() && self.shooter.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm = Some(AfterConfirm::Quit);
        }

        // Autosave and settings.
        if let Some(wait) = self.io.autosave_tick(&self.cx.project, &ctx) {
            ctx.request_repaint_after(wait);
        }
        // Scripted runs (RAZOR_SHOT) leave the saved layout and shortcuts alone.
        if self.settings_dirty && !ctx.input(|i| i.pointer.any_down()) && self.shooter.is_none() {
            self.save_settings(false);
        }
        if let Some(left) = self.status.remaining() {
            ctx.request_repaint_after(left.min(Duration::from_millis(250)));
        }
        self.update_title(&ctx);

        // Screenshot / benchmark.
        if self.shooter.is_some() {
            let ready = self.bench_tick() && crate::wire::script::tick(self, &ctx);
            let second = self.second.open;
            let close = self.shooter.as_mut().map(|s| s.tick(&ctx, ready, second)).unwrap_or(false);
            if close {
                self.quit_confirmed = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        drop(_tail);
        crate::wire::recover::end_frame(self, frame);
        self.frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
        crate::profile::end_frame(self.frame_ms);
    }

    fn on_exit(&mut self) {
        crate::profile::finish();
        if self.shooter.is_none() {
            self.save_settings(true);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        Color32::from_rgb(0x10, 0x11, 0x12).to_normalized_gamma_f32()
    }
}
