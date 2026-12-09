//! Every long job in one place: razor-analysis's queue (proxies, transcripts, scenes, beats,
//! stabilize, optical flow), footage search indexing, imports, card offloads, project manager
//! runs, exports, and anything else that registers a row here (AI masks, reframe, voice,
//! enhance). The Jobs panel lists them with status, progress, cancel and retry, plus whether
//! the render helper answers.

use super::task::clock;
use crate::ctx::AppCtx;
use crate::panel::Panel;
use crate::panels::hooks::JobState as ExportState;
use crate::theme;
use eframe::egui::{self, vec2, Color32, RichText, Sense, Stroke, Ui};
use parking_lot::Mutex;
use razor_analysis::jobs::{JobKind, JobQueue, JobState as AState, Lane};
use razor_core::MediaId;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---- the registry ---------------------------------------------------------------------------

/// What kind of work a registered job is (the panel groups and labels by it).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Import,
    Offload,
    Manage,
    Search,
    Mask,
    Reframe,
    Voice,
    Enhance,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Import => "Import",
            Group::Offload => "Offload",
            Group::Manage => "Project Manager",
            Group::Search => "Search index",
            Group::Mask => "AI mask",
            Group::Reframe => "Reframe",
            Group::Voice => "Voice",
            Group::Enhance => "Enhance",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Queued,
    Running,
    Done,
    Failed(String),
    Cancelled,
}

impl State {
    pub fn finished(&self) -> bool {
        matches!(self, State::Done | State::Failed(_) | State::Cancelled)
    }
}

/// What "Retry" does for a registered job.
#[derive(Clone, Debug, PartialEq)]
pub enum Retry {
    /// Index these media for footage search again.
    Index(Vec<MediaId>),
}

#[derive(Clone, Debug)]
pub struct AppJob {
    pub id: u64,
    pub group: Group,
    pub name: String,
    pub state: State,
    /// 0..1.
    pub progress: f32,
    pub message: String,
    /// Runs on the render helper.
    pub helper: bool,
    pub retry: Option<Retry>,
    cancel: Option<Arc<AtomicBool>>,
    started: Instant,
    took: Option<Duration>,
}

#[derive(Default)]
struct Inner {
    next: u64,
    jobs: Vec<AppJob>,
    /// Bumped on every change, so the panel knows when to look again.
    generation: u64,
}

/// Shared list of the app's own jobs. Clone it into worker threads.
#[derive(Clone, Default)]
pub struct Jobs(Arc<Mutex<Inner>>);

impl Jobs {
    /// Add a row. `cancel` is the flag the worker checks (None: can't be cancelled).
    pub fn add(&self, group: Group, name: impl Into<String>, cancel: Option<Arc<AtomicBool>>) -> JobHandle {
        let mut g = self.0.lock();
        g.next += 1;
        let id = g.next;
        g.generation += 1;
        g.jobs.push(AppJob { id, group, name: name.into(), state: State::Queued, progress: 0.0, message: String::new(), helper: false, retry: None, cancel, started: Instant::now(), took: None });
        JobHandle { jobs: self.clone(), id }
    }
    pub fn generation(&self) -> u64 {
        self.0.lock().generation
    }
    pub fn list(&self) -> Vec<AppJob> {
        self.0.lock().jobs.clone()
    }
    pub fn cancel(&self, id: u64) {
        let mut g = self.0.lock();
        g.generation += 1;
        if let Some(j) = g.jobs.iter_mut().find(|j| j.id == id) {
            if let Some(c) = &j.cancel {
                c.store(true, Ordering::Relaxed);
            }
            if j.state == State::Queued {
                j.state = State::Cancelled;
            }
        }
    }
    pub fn remove(&self, id: u64) {
        let mut g = self.0.lock();
        g.generation += 1;
        g.jobs.retain(|j| j.id != id);
    }
    pub fn clear_finished(&self) {
        let mut g = self.0.lock();
        g.generation += 1;
        g.jobs.retain(|j| !j.state.finished());
    }
    pub fn active(&self) -> usize {
        self.0.lock().jobs.iter().filter(|j| !j.state.finished()).count()
    }
}

/// One row of `Jobs`, held by whoever does the work.
#[derive(Clone)]
pub struct JobHandle {
    jobs: Jobs,
    pub id: u64,
}

impl JobHandle {
    fn with(&self, f: impl FnOnce(&mut AppJob)) {
        let mut g = self.jobs.0.lock();
        g.generation += 1;
        if let Some(j) = g.jobs.iter_mut().find(|j| j.id == self.id) {
            f(j)
        }
    }
    pub fn progress(&self, fraction: f32, message: impl Into<String>) {
        let m = message.into();
        self.with(|j| {
            if j.state == State::Queued {
                j.state = State::Running;
                j.started = Instant::now();
            }
            j.progress = fraction.clamp(0.0, 1.0);
            j.message = m;
        });
    }
    pub fn on_helper(&self, yes: bool) {
        self.with(|j| j.helper = yes);
    }
    pub fn retry_with(&self, r: Retry) {
        self.with(|j| j.retry = Some(r));
    }
    pub fn done(&self, message: impl Into<String>) {
        let m = message.into();
        self.with(|j| {
            j.state = State::Done;
            j.progress = 1.0;
            j.message = m;
            j.took = Some(j.started.elapsed());
        });
    }
    pub fn fail(&self, error: impl Into<String>) {
        let e = error.into();
        self.with(|j| {
            j.state = State::Failed(e);
            j.took = Some(j.started.elapsed());
        });
    }
    pub fn cancelled(&self) {
        self.with(|j| {
            j.state = State::Cancelled;
            j.took = Some(j.started.elapsed());
        });
    }
    pub fn is_cancelled(&self) -> bool {
        let mut c = false;
        self.with(|j| c = j.cancel.as_ref().map(|f| f.load(Ordering::Relaxed)).unwrap_or(false) || j.state == State::Cancelled);
        c
    }
}

// ---- render helper reachability -------------------------------------------------------------

/// Does the render helper answer? Checked off the UI thread (a TCP connect to its SSH port),
/// again at most every 30 seconds while something wants to know.
pub struct Helper {
    pub host: String,
    /// 0 not checked yet, 1 up, 2 down.
    state: AtomicU8,
    checking: AtomicBool,
    last: Mutex<Option<Instant>>,
}

impl Helper {
    pub fn new() -> Arc<Helper> {
        let host = razor_search::helper::helper_host();
        Arc::new(Helper { host, state: AtomicU8::new(0), checking: AtomicBool::new(false), last: Mutex::new(None) })
    }
    pub fn up(&self) -> Option<bool> {
        match self.state.load(Ordering::Relaxed) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        }
    }
    pub fn set(&self, up: bool) {
        self.state.store(if up { 1 } else { 2 }, Ordering::Relaxed);
        *self.last.lock() = Some(Instant::now());
    }
    pub fn checking(&self) -> bool {
        self.checking.load(Ordering::Relaxed)
    }
    /// The address in use: Preferences' when set, else `helper.conf`'s.
    pub fn current_host(&self) -> String {
        razor_core::helper::helper_host_override().unwrap_or_else(|| self.host.clone())
    }
    /// Start a check unless one ran in the last 30 s (`force`: now).
    pub fn check(self: &Arc<Helper>, ctx: Option<&egui::Context>, force: bool) {
        let recent = self.last.lock().map(|t| t.elapsed() < Duration::from_secs(30)).unwrap_or(false);
        // Turned off in Preferences: down, without knocking.
        if !razor_core::helper::helper_enabled() {
            self.set(false);
            return;
        }
        if (recent && !force) || self.checking.swap(true, Ordering::Relaxed) {
            return;
        }
        let me = self.clone();
        let ctx = ctx.cloned();
        let _ = std::thread::Builder::new().name("razor-helper-check".into()).spawn(move || {
            let up = reachable(&me.current_host(), Duration::from_millis(1500));
            me.set(up);
            me.checking.store(false, Ordering::Relaxed);
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }
}

/// A TCP connect to `host:22` (`host` may carry `user@`).
pub fn reachable(host: &str, timeout: Duration) -> bool {
    use std::net::ToSocketAddrs;
    let h = host.rsplit('@').next().unwrap_or(host);
    let Ok(addrs) = (h, 22).to_socket_addrs() else { return false };
    addrs.into_iter().any(|a| std::net::TcpStream::connect_timeout(&a, timeout).is_ok())
}

// ---- razor-analysis, one queue per project, opened off the UI thread -------------------------

pub struct AnalysisOpen {
    pub dir: PathBuf,
    rx: crossbeam_channel::Receiver<Result<JobQueue, String>>,
}

impl AnalysisOpen {
    pub fn start(dir: PathBuf, ctx: &egui::Context) -> AnalysisOpen {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let d = dir.clone();
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new().name("razor-analysis-open".into()).spawn(move || {
            let r = JobQueue::open(&d, Some(razor_analysis::HelperConfig::detect())).map_err(|e| e.to_string());
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        AnalysisOpen { dir, rx }
    }
    pub fn poll(&self) -> Option<Result<JobQueue, String>> {
        self.rx.try_recv().ok()
    }
}

/// Where a project's analysis queue lives.
pub fn analysis_dir(p: &razor_core::Project) -> PathBuf {
    crate::wire::cache_dir(p).join("Analysis")
}

// ---- the panel ------------------------------------------------------------------------------

#[derive(Copy, Clone, PartialEq, Eq)]
enum Filter {
    All,
    Active,
    Failed,
}

/// One line of the list, whatever it came from.
#[derive(Clone, Debug)]
struct Row {
    source: Source,
    kind: String,
    name: String,
    state: RowState,
    progress: f32,
    message: String,
    helper: bool,
    can_cancel: bool,
    can_retry: bool,
}

#[derive(Clone, Debug)]
enum Source {
    Analysis(u64),
    App(u64),
    Export(u64),
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum RowState {
    Queued,
    Waiting,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl RowState {
    fn label(self) -> &'static str {
        match self {
            RowState::Queued => "Queued",
            RowState::Waiting => "Waiting",
            RowState::Running => "Running",
            RowState::Done => "Done",
            RowState::Failed => "Failed",
            RowState::Cancelled => "Cancelled",
        }
    }
    fn color(self) -> Color32 {
        match self {
            RowState::Queued | RowState::Cancelled => theme::TEXT_FAINT,
            RowState::Waiting => STATUS_WARN,
            RowState::Running => STATUS_INFO,
            RowState::Done => theme::OK,
            RowState::Failed => STATUS_ERR_TEXT,
        }
    }
    fn active(self) -> bool {
        matches!(self, RowState::Queued | RowState::Waiting | RowState::Running)
    }
}

pub const STATUS_INFO: Color32 = Color32::from_rgb(0x6F, 0xA8, 0xFF);
pub const STATUS_WARN: Color32 = Color32::from_rgb(0xE8, 0xD1, 0x3A);
pub const STATUS_ERR_TEXT: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x64);

fn file_name(p: &str) -> String {
    Path::new(&p.replace('\\', "/")).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string())
}

fn analysis_row(j: &razor_analysis::Job) -> Row {
    let state = match j.state {
        AState::Queued => RowState::Queued,
        AState::Waiting => RowState::Waiting,
        AState::Uploading | AState::Running | AState::Downloading => RowState::Running,
        AState::Done => RowState::Done,
        AState::Failed => RowState::Failed,
        AState::Cancelled => RowState::Cancelled,
    };
    let message = match (&j.error, j.message.is_empty()) {
        (Some(e), _) if state == RowState::Failed => e.clone(),
        (_, false) => j.message.clone(),
        _ if state == RowState::Done => format!("took {}", clock(j.elapsed)),
        _ => String::new(),
    };
    Row {
        source: Source::Analysis(j.id),
        kind: j.kind.label().to_string(),
        name: file_name(&j.media.path),
        state,
        progress: j.progress,
        message,
        helper: j.kind.lane() == Lane::Helper,
        can_cancel: state.active(),
        can_retry: matches!(state, RowState::Failed | RowState::Cancelled),
    }
}

fn app_row(j: &AppJob) -> Row {
    let (state, msg) = match &j.state {
        State::Queued => (RowState::Queued, j.message.clone()),
        State::Running => (RowState::Running, j.message.clone()),
        State::Done => (RowState::Done, if j.message.is_empty() { j.took.map(|d| format!("took {}", clock(d.as_secs_f64()))).unwrap_or_default() } else { j.message.clone() }),
        State::Failed(e) => (RowState::Failed, e.clone()),
        State::Cancelled => (RowState::Cancelled, "cancelled".into()),
    };
    Row {
        source: Source::App(j.id),
        kind: j.group.label().into(),
        name: j.name.clone(),
        state,
        progress: j.progress,
        message: msg,
        helper: j.helper,
        can_cancel: state.active() && j.cancel.is_some(),
        can_retry: j.retry.is_some() && matches!(state, RowState::Failed | RowState::Cancelled),
    }
}

fn export_row(j: &crate::panels::hooks::ExportJob) -> Row {
    let (state, progress, message) = match &j.state {
        ExportState::Queued => (RowState::Queued, 0.0, String::new()),
        ExportState::Running { progress, eta_secs } => (RowState::Running, *progress, eta_secs.map(|e| format!("{} left", clock(e as f64))).unwrap_or_default()),
        ExportState::Done => (RowState::Done, 1.0, j.output.display().to_string()),
        ExportState::Failed(e) => (RowState::Failed, 0.0, e.clone()),
        ExportState::Cancelled => (RowState::Cancelled, 0.0, String::new()),
    };
    Row {
        source: Source::Export(j.id),
        kind: "Export".into(),
        name: j.name.clone(),
        state,
        progress,
        message,
        helper: j.location == crate::panels::hooks::ExportWhere::Helper,
        can_cancel: state.active(),
        can_retry: false,
    }
}

pub struct JobsPanel {
    filter: Filter,
    rows: Vec<Row>,
    refreshed: Option<Instant>,
    generation: u64,
}

impl Default for JobsPanel {
    fn default() -> Self {
        JobsPanel { filter: Filter::All, rows: Vec::new(), refreshed: None, generation: u64::MAX }
    }
}

enum Act {
    Cancel(Source),
    Retry(Source),
    Clear,
    CheckHelper,
}

impl Panel for JobsPanel {
    fn title(&self) -> &str {
        "Jobs"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        let ctx = ui.ctx().clone();
        cx.media.helper.check(Some(&ctx), false);
        // Refresh the list four times a second (and keep repainting while anything runs).
        let generation = cx.media.jobs.generation();
        if generation != self.generation || self.refreshed.map(|t| t.elapsed() > Duration::from_millis(250)).unwrap_or(true) {
            self.rows = collect_rows(cx);
            self.refreshed = Some(Instant::now());
            self.generation = generation;
        }
        if self.rows.iter().any(|r| r.state.active()) {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        let mut acts = Vec::new();

        // Header: helper status and filters.
        ui.horizontal(|ui| {
            ui.set_min_height(26.0);
            let (txt, col) = match (cx.media.helper.up(), cx.media.helper.checking()) {
                (_, true) | (None, _) => ("Checking the render helper...".to_string(), theme::TEXT_FAINT),
                (Some(true), _) => (format!("Render helper {} is reachable", cx.media.helper.current_host()), theme::OK),
                (Some(false), _) if !razor_core::helper::helper_enabled() => ("Render helper turned off in Preferences: helper jobs wait".to_string(), STATUS_ERR_TEXT),
                (Some(false), _) => (format!("Render helper {} isn't reachable: helper jobs wait, transcript search still works", cx.media.helper.current_host()), STATUS_ERR_TEXT),
            };
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 4.0, col);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Check").on_hover_text("Check the render helper now").clicked() {
                    acts.push(Act::CheckHelper);
                }
                ui.add(egui::Label::new(RichText::new(&txt).size(11.0).color(theme::TEXT_DIM)).truncate()).on_hover_text(&txt);
            });
        });
        ui.horizontal(|ui| {
            for (f, l) in [(Filter::All, "All"), (Filter::Active, "Active"), (Filter::Failed, "Failed")] {
                if ui.selectable_label(self.filter == f, l).clicked() {
                    self.filter = f;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Clear Finished").clicked() {
                    acts.push(Act::Clear);
                }
                let active = self.rows.iter().filter(|r| r.state.active()).count();
                ui.add(egui::Label::new(RichText::new(format!("{active} active, {} total", self.rows.len())).size(11.0).color(theme::TEXT_FAINT)).truncate());
            });
        });
        rule(ui);

        let shown: Vec<&Row> = self
            .rows
            .iter()
            .filter(|r| match self.filter {
                Filter::All => true,
                Filter::Active => r.state.active(),
                Filter::Failed => r.state == RowState::Failed,
            })
            .collect();
        if shown.is_empty() {
            empty(ui, if self.rows.is_empty() { "No jobs yet" } else { "Nothing here" }, "Proxies, transcripts, scene cuts, search indexing, imports and exports show up here while they run.");
        } else {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 40.0, shown.len(), |ui, range| {
                for r in &shown[range] {
                    if let Some(a) = row_ui(ui, r) {
                        acts.push(a);
                    }
                }
            });
        }

        for a in acts {
            match a {
                Act::CheckHelper => cx.media.helper.check(Some(&ctx), true),
                Act::Clear => {
                    cx.media.jobs.clear_finished();
                    if let Some(e) = cx.panels.hooks.export.as_mut() {
                        e.clear_finished();
                    }
                }
                Act::Cancel(Source::Analysis(id)) => {
                    if let Some(a) = &cx.media.analysis {
                        a.queue.cancel(id);
                    }
                }
                Act::Cancel(Source::App(id)) => cx.media.jobs.cancel(id),
                Act::Cancel(Source::Export(id)) => {
                    if let Some(e) = cx.panels.hooks.export.as_mut() {
                        e.cancel(id);
                    }
                }
                Act::Retry(Source::Analysis(id)) => retry_analysis(cx, id),
                Act::Retry(Source::App(id)) => {
                    let job = cx.media.jobs.list().into_iter().find(|j| j.id == id);
                    if let Some(Retry::Index(ids)) = job.and_then(|j| j.retry) {
                        cx.media.jobs.remove(id);
                        let p = cx.project.clone();
                        cx.media.search.queue_index(&p, &ids, &cx.media.jobs, &cx.media.helper);
                    }
                }
                Act::Retry(Source::Export(_)) => {}
            }
            self.refreshed = None;
        }
    }
}

fn retry_analysis(cx: &mut AppCtx, id: u64) {
    let Some(a) = cx.media.analysis.clone() else { return };
    let Some(j) = a.queue.job(id) else { return };
    let Some(m) = cx.project.media(j.media.id).or_else(|| cx.project.media.iter().find(|m| m.path.eq_ignore_ascii_case(&j.media.path))) else {
        cx.status(format!("Can't retry {}: the media isn't in this project", file_name(&j.media.path)));
        return;
    };
    a.queue.rerun(m, j.kind.clone());
    if j.kind.lane() == Lane::Helper && cx.media.helper.up() == Some(false) {
        cx.status("Queued again; it waits until the render helper answers");
    }
}

fn collect_rows(cx: &AppCtx) -> Vec<Row> {
    let mut rows = Vec::new();
    for j in cx.media.jobs.list().iter().rev() {
        rows.push(app_row(j));
    }
    if let Some(e) = cx.panels.hooks.export.as_ref() {
        for j in e.jobs().iter().rev() {
            rows.push(export_row(j));
        }
    }
    if let Some(a) = &cx.media.analysis {
        // The queue's cache folder can be shared by several projects: list this one's media.
        let paths: std::collections::HashSet<String> = cx.project.media.iter().map(|m| m.path.to_lowercase()).collect();
        let mut jobs = a.queue.jobs();
        jobs.retain(|j| paths.contains(&j.media.path.to_lowercase()));
        // Active first (by priority), then the most recent finished ones.
        jobs.sort_by_key(|j| (j.state.is_finished(), std::cmp::Reverse(j.finished.unwrap_or(u64::MAX)), std::cmp::Reverse(j.priority)));
        for j in jobs.iter().take(500) {
            rows.push(analysis_row(j));
        }
    }
    rows.sort_by_key(|r| !r.state.active());
    rows
}

fn row_ui(ui: &mut Ui, r: &Row) -> Option<Act> {
    let mut act = None;
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 40.0), Sense::hover());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::BG4);
    }
    let p = ui.painter();
    let x0 = rect.left() + 8.0;
    // Narrow panels get a narrower kind column and the buttons only on hover.
    let narrow = rect.width() < 460.0;
    let kind_w = if narrow { 76.0 } else { 104.0 };
    let show_btns = !narrow || resp.hovered();
    let btn_w = if show_btns && (r.can_cancel || r.can_retry) { 64.0 } else { 0.0 };
    // Line 1: kind, name, state.
    p.text(egui::pos2(x0, rect.top() + 11.0), egui::Align2::LEFT_CENTER, &r.kind, egui::FontId::proportional(11.0), theme::TEXT_DIM);
    let name_x = x0 + kind_w;
    let state_txt = if r.helper && !narrow { format!("{} (helper)", r.state.label()) } else { r.state.label().to_string() };
    let state_w = if narrow { 58.0 } else { 104.0 };
    let name_w = (rect.right() - name_x - btn_w - state_w - 8.0).max(30.0);
    p.text(egui::pos2(name_x, rect.top() + 11.0), egui::Align2::LEFT_CENTER, elide(&r.name, (name_w / 6.2) as usize), egui::FontId::proportional(12.0), theme::TEXT);
    p.text(egui::pos2(rect.right() - btn_w - 8.0, rect.top() + 11.0), egui::Align2::RIGHT_CENTER, state_txt, egui::FontId::proportional(11.0), r.state.color());
    // Line 2: progress bar and message.
    let bar = egui::Rect::from_min_size(egui::pos2(x0, rect.top() + 25.0), vec2(kind_w - 10.0, 4.0));
    p.rect_filled(bar, 2.0, theme::BG3);
    if r.state.active() || r.state == RowState::Done {
        let f = if r.state == RowState::Done { 1.0 } else { r.progress.clamp(0.0, 1.0) };
        p.rect_filled(egui::Rect::from_min_size(bar.min, vec2(bar.width() * f, bar.height())), 2.0, if r.state == RowState::Done { theme::OK } else { theme::ACCENT });
    }
    if !r.message.is_empty() {
        let col = if r.state == RowState::Failed { STATUS_ERR_TEXT } else { theme::TEXT_FAINT };
        p.text(egui::pos2(name_x, rect.top() + 27.0), egui::Align2::LEFT_CENTER, elide(&r.message, ((rect.right() - name_x - btn_w - 8.0) / 5.8) as usize), egui::FontId::proportional(11.0), col);
    }
    p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, theme::LINE_SOFT));
    // Buttons.
    if btn_w > 0.0 {
        let br = egui::Rect::from_min_max(egui::pos2(rect.right() - btn_w, rect.top() + 2.0), egui::pos2(rect.right() - 4.0, rect.bottom() - 2.0));
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(br).layout(egui::Layout::top_down(egui::Align::Max)));
        if r.can_cancel && bui.small_button("Cancel").clicked() {
            act = Some(Act::Cancel(r.source.clone()));
        }
        if r.can_retry && bui.small_button("Retry").clicked() {
            act = Some(Act::Retry(r.source.clone()));
        }
    }
    act
}

pub fn elide(s: &str, max: usize) -> String {
    let max = max.max(4);
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max - 3).collect();
        t.push_str("...");
        t
    }
}

pub fn rule(ui: &mut Ui) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 5.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, theme::LINE_SOFT));
}

/// Empty state: title in `display`-ish size, a line of help under it.
pub fn empty(ui: &mut Ui, title: &str, detail: &str) {
    let avail = ui.available_rect_before_wrap();
    let h = avail.height().clamp(80.0, 220.0);
    let (rect, _) = ui.allocate_exact_size(vec2(avail.width(), h), Sense::hover());
    let c = rect.center();
    ui.painter().text(c - vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, title, theme::semibold(15.0), theme::TEXT);
    let g = ui.painter().layout(detail.to_string(), egui::FontId::proportional(12.0), theme::TEXT_FAINT, (rect.width() - 48.0).clamp(80.0, 420.0));
    let pos = c + vec2(-g.size().x / 2.0, 4.0);
    ui.painter().galley(pos, g, theme::TEXT_FAINT);
}

/// Queue proxies and transcripts for freshly ingested media straight on the queue: they wait
/// there for the helper if it's away, and the Jobs panel says so.
pub fn queue_helper_work(a: &crate::wire::hooks::Analysis, p: &razor_core::Project, proxies: &[MediaId], transcripts: &[MediaId]) -> usize {
    let mut n = 0;
    for id in proxies {
        if let Some(m) = p.media(*id) {
            a.queue.submit(m, JobKind::Proxy);
            n += 1;
        }
    }
    for id in transcripts {
        if let Some(m) = p.media(*id) {
            a.queue.submit(m, JobKind::transcript());
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_tracks_state_and_cancel() {
        let jobs = Jobs::default();
        let flag = Arc::new(AtomicBool::new(false));
        let h = jobs.add(Group::Import, "Apple iPhone", Some(flag.clone()));
        assert_eq!(jobs.active(), 1);
        h.progress(0.5, "IMG_0001.MOV");
        let j = &jobs.list()[0];
        assert_eq!(j.state, State::Running);
        assert_eq!(j.message, "IMG_0001.MOV");
        jobs.cancel(h.id);
        assert!(flag.load(Ordering::Relaxed));
        assert!(h.is_cancelled());
        h.cancelled();
        assert_eq!(jobs.active(), 0);
        let h2 = jobs.add(Group::Search, "index", None);
        h2.fail("helper away");
        h2.retry_with(Retry::Index(vec![MediaId(3)]));
        let row = app_row(&jobs.list()[1]);
        assert_eq!(row.state, RowState::Failed);
        assert!(row.can_retry && !row.can_cancel);
        jobs.clear_finished();
        assert!(jobs.list().is_empty());
    }

    #[test]
    fn queued_job_cancels_without_a_worker() {
        let jobs = Jobs::default();
        let h = jobs.add(Group::Search, "x", Some(Arc::new(AtomicBool::new(false))));
        jobs.cancel(h.id);
        assert_eq!(jobs.list()[0].state, State::Cancelled);
    }

    #[test]
    fn unreachable_helper_says_so_quickly() {
        // TEST-NET-1 never answers; the connect times out.
        let t0 = Instant::now();
        assert!(!reachable("baron@192.0.2.1", Duration::from_millis(200)));
        assert!(t0.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn names_elide() {
        assert_eq!(elide("short", 10), "short");
        assert_eq!(elide("a very long file name.mov", 10), "a very ...");
        assert_eq!(file_name(r"F:\Media\Day 1\IMG_0001.MOV"), "IMG_0001.MOV");
    }
}
