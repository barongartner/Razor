//! The UI side of surviving GPU hiccups (see `razor_gpu::health` for the device side).
//!
//! - Frame acquire failures (Timeout, Outdated, Lost, a validation error from a failed
//!   configure): eframe calls `on_surface_status`; `SurfaceGuard` picks skip, reconfigure or a
//!   new surface, spaces repeated reconfigures with a backoff, and asks egui for a repaint so a
//!   skipped frame is drawn again (Razor only repaints on demand).
//! - A failed `Surface::configure` (the crash on Baron's R7: "Failed to wait for GPU to come
//!   idle") is logged and counted by the device's error handler, which asks for a retry;
//!   `Reconfig` configures the surface again on a later frame, with backoff. eframe has no
//!   "reconfigure now" call, so it goes through `Frame::set_wgpu_surface_config`: back to the
//!   wanted config when the current one differs, else one frame on a neighbour config (one more
//!   frame of latency) and back.
//! - A lost device: the app saves a crash autosave, hands its project and undo history to
//!   `request_restart`, and closes the window; `main` opens a new device and runs the app again
//!   on it (new compositor, monitors, scopes, egui renderer), which shows a quiet status line.
//!   eframe 0.38 has no way to give its painter a new device, so a new `run_native` is how its
//!   egui renderer is rebuilt. Until the window is gone eframe still paints on the dead device;
//!   the vendored egui-wgpu (vendor/egui-wgpu/RAZOR.md) skips those frames instead of
//!   panicking, and a skipped frame counts as a loss here too. Before the new device opens,
//!   `wait_released` checks that the old runtime and Ask AI let go of the old one.
//! - `RAZOR_FAULT=<kind>@<frame>[,<kind>@<frame>...]` (or the script step `fault:<kind>`) injects
//!   failures to prove all of this: `configure` (the real crash: a worker thread submits GPU work
//!   while the UI configures the surface every frame, so wgpu's idle wait fails),
//!   `configure-idle` (the crash's own error text through the handler), `acquire` (frame
//!   timeouts through `on_surface_status`), `validation` (a real invalid call on the device),
//!   `lost` (a real `Device::destroy` at the end of the UI frame, after the whole UI is drawn,
//!   so eframe paints that frame on the dead device as in the crash) and `panic` (a
//!   panic on the UI thread: crash autosave, crash log, reopen offer on the next start).

use eframe::egui;
use eframe::egui_wgpu::{SurfaceConfig, SurfaceErrorAction};
use eframe::wgpu;
use razor_gpu::health::{self, AcquireStatus, Backoff, SurfaceAction};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A failure this long after the previous one starts a new streak.
const STREAK_GAP: Duration = Duration::from_secs(2);

/// Decides what a failed frame acquire does.
pub struct SurfaceGuard {
    failures: u32,
    last: Option<Instant>,
    backoff: Backoff,
}

impl Default for SurfaceGuard {
    fn default() -> Self {
        SurfaceGuard { failures: 0, last: None, backoff: Backoff::new(Duration::from_millis(30), Duration::from_secs(2)) }
    }
}

impl SurfaceGuard {
    /// The action for a failed acquire at `now`, and when to draw again.
    pub fn on_failure(&mut self, status: AcquireStatus, now: Instant) -> (SurfaceAction, Duration) {
        if self.last.is_none_or(|t| now.saturating_duration_since(t) > STREAK_GAP) {
            self.failures = 0;
            self.backoff.succeed();
        }
        self.last = Some(now);
        self.failures = self.failures.saturating_add(1);
        let action = health::surface_action(status, self.failures);
        let retry = match status {
            AcquireStatus::Occluded => Duration::from_millis(250),
            _ => Duration::from_millis(16),
        };
        if action == SurfaceAction::Skip {
            return (action, retry);
        }
        // Reconfigure and recreate are the costly ones (a GPU idle wait): space them out.
        if !self.backoff.ready(now) {
            return (SurfaceAction::Skip, self.backoff.remaining(now).max(retry));
        }
        self.backoff.fail(now);
        (action, Duration::ZERO)
    }
    pub fn failures(&self) -> u32 {
        self.failures
    }
}

fn guard() -> &'static Mutex<SurfaceGuard> {
    static G: OnceLock<Mutex<SurfaceGuard>> = OnceLock::new();
    G.get_or_init(Default::default)
}

fn egui_ctx() -> &'static Mutex<Option<egui::Context>> {
    static C: Mutex<Option<egui::Context>> = Mutex::new(None);
    &C
}

/// The app's egui context, so a skipped frame can ask for the next one (a new one after a
/// device recreation).
pub fn set_context(ctx: &egui::Context) {
    *egui_ctx().lock().unwrap_or_else(|p| p.into_inner()) = Some(ctx.clone());
}

fn repaint_after(d: Duration) {
    let c = egui_ctx().lock().ok().and_then(|c| c.clone());
    if let Some(c) = c {
        if d.is_zero() {
            c.request_repaint();
        } else {
            c.request_repaint_after(d);
        }
    }
}

/// Run a failed acquire through the guard (eframe's callback and the fault injection).
pub fn handle_acquire(status: AcquireStatus) -> SurfaceAction {
    let (action, again) = guard().lock().unwrap_or_else(|p| p.into_inner()).on_failure(status, Instant::now());
    let n = guard().lock().map(|g| g.failures()).unwrap_or(0);
    if status != AcquireStatus::Occluded && (n <= 3 || n % 100 == 0) {
        eprintln!("Razor: frame skipped ({status:?}, {n} in a row): {action:?}, next try in {} ms", again.as_millis());
    }
    if status != AcquireStatus::Occluded {
        health::report("surface", health::GpuErrorClass::SurfaceAcquire, &format!("acquire {status:?}"));
    }
    repaint_after(again);
    action
}

/// eframe's `on_surface_status`: never panics, never gives up.
pub fn on_surface_status() -> Arc<dyn Fn(&wgpu::CurrentSurfaceTexture) -> SurfaceErrorAction + Send + Sync> {
    Arc::new(|status| {
        let Some(s) = AcquireStatus::of(status) else {
            return SurfaceErrorAction::SkipFrame;
        };
        match handle_acquire(s) {
            SurfaceAction::Skip => SurfaceErrorAction::SkipFrame,
            SurfaceAction::Reconfigure => SurfaceErrorAction::Reconfigure,
            SurfaceAction::Recreate => SurfaceErrorAction::RecreateSurface,
        }
    })
}

/// Configure-again after a failed `Surface::configure`, one frame at a time.
pub struct Reconfig {
    /// The config Razor wants (read on the first frame).
    pub base: Option<SurfaceConfig>,
    backoff: Backoff,
    pending: bool,
    /// The neighbour config is set; put `base` back next frame.
    restore_next: bool,
    last_retry: Option<Instant>,
}

impl Default for Reconfig {
    fn default() -> Self {
        Reconfig { base: None, backoff: Backoff::new(Duration::from_millis(50), Duration::from_secs(4)), pending: false, restore_next: false, last_retry: None }
    }
}

/// `base` with one more frame of latency: a different config, so eframe configures again.
pub fn neighbour(base: SurfaceConfig) -> SurfaceConfig {
    SurfaceConfig { desired_maximum_frame_latency: Some(base.desired_maximum_frame_latency.unwrap_or(2) + 1), ..base }
}

/// Quiet this long after a retry: the surface is fine again, the backoff starts over.
const QUIET: Duration = Duration::from_secs(5);

impl Reconfig {
    /// One UI frame. `failed`: a configure failed since the last frame. `current`: the config
    /// eframe has. Returns the config to set this frame (None: leave it) and when to look again.
    pub fn step(&mut self, now: Instant, failed: bool, current: SurfaceConfig) -> (Option<SurfaceConfig>, Option<Duration>) {
        let base = *self.base.get_or_insert(current);
        if failed {
            self.pending = true;
            self.restore_next = false;
            let wait = self.backoff.fail(now);
            eprintln!("Razor: surface needs configuring again (try {}); in {} ms", self.backoff.failures(), wait.as_millis());
        } else if !self.pending && self.backoff.failures() > 0 && self.last_retry.is_some_and(|t| now.saturating_duration_since(t) > QUIET) {
            self.backoff.succeed();
        }
        if self.restore_next {
            self.restore_next = false;
            return (Some(base), None);
        }
        if !self.pending {
            return (None, None);
        }
        if !self.backoff.ready(now) {
            return (None, Some(self.backoff.remaining(now)));
        }
        self.pending = false;
        self.last_retry = Some(now);
        eprintln!("Razor: configuring the surface again");
        if current != base {
            (Some(base), None)
        } else {
            self.restore_next = true;
            (Some(neighbour(base)), Some(Duration::ZERO))
        }
    }
}

/// Per frame, from the app: apply surface reconfigure retries.
pub fn frame(re: &mut Reconfig, frame: &mut eframe::Frame, ctx: &egui::Context) {
    let Some(current) = frame.wgpu_surface_config() else {
        return;
    };
    // The `configure` fault: a configure every frame while a worker submits (see `start_race`).
    if racing() {
        let base = *re.base.get_or_insert(current);
        frame.set_wgpu_surface_config(if current == base { neighbour(base) } else { base });
        ctx.request_repaint();
        return;
    }
    // Race over: back to the wanted config.
    if race_until().lock().ok().is_some_and(|mut r| r.take().is_some()) {
        if let Some(base) = re.base.filter(|b| *b != current) {
            frame.set_wgpu_surface_config(base);
            ctx.request_repaint();
        }
    }
    let failed = health::take_surface_retry();
    let (set, again) = re.step(Instant::now(), failed, current);
    if let Some(c) = set {
        frame.set_wgpu_surface_config(c);
        ctx.request_repaint();
    }
    if let Some(d) = again {
        ctx.request_repaint_after(d);
    }
}

/// What carries over a device recreation.
pub struct Restart {
    pub project: razor_core::Project,
    pub history: razor_core::History,
    pub path: Option<PathBuf>,
    pub saved_revision: u64,
    pub seq: razor_core::SequenceId,
    pub playhead: razor_core::Time,
    pub reason: String,
    /// Recreations so far this run (main gives up after a few in a row).
    pub attempts: u32,
    /// The screenshot run continues on the new device (its script isn't run again).
    pub shot: Option<crate::shell::shot::ShotPlan>,
    /// The crash autosave written at the loss (the self-restart fallback reopens it).
    pub autosave: Option<PathBuf>,
    /// Where Baron was: the page, every page's dock layout, the selection, the source clip and
    /// the timeline view.
    pub view: ViewState,
}

/// The editor state around the project that a device change keeps.
pub struct ViewState {
    pub page: crate::shell::pages::Page,
    pub docks: std::collections::HashMap<crate::shell::pages::Page, egui_dock::DockState<String>>,
    pub selection: crate::ctx::Selection,
    pub source: Option<(razor_core::MediaId, Option<razor_core::Time>, Option<razor_core::Time>)>,
    pub pps: f64,
    pub scroll: f64,
    pub scroll_y: f32,
    pub heights: std::collections::HashMap<razor_core::TrackId, f32>,
    pub tool: crate::timeline::Tool,
    pub snapping: bool,
    pub linked_selection: bool,
}

impl ViewState {
    pub fn of(app: &RazorApp) -> ViewState {
        let t = &app.timeline;
        ViewState {
            page: app.page,
            docks: app.docks.clone(),
            selection: app.cx.selection.clone(),
            source: app.cx.source,
            pps: t.pps,
            scroll: t.scroll,
            scroll_y: t.scroll_y,
            heights: t.heights.clone(),
            tool: t.tool,
            snapping: t.snapping,
            linked_selection: t.linked_selection,
        }
    }

    pub fn apply(self, app: &mut RazorApp) {
        app.page = self.page;
        app.docks = self.docks;
        app.cx.selection = self.selection;
        app.cx.source = self.source;
        let t = &mut app.timeline;
        t.pps = self.pps;
        t.scroll = self.scroll;
        t.scroll_y = self.scroll_y;
        t.heights = self.heights;
        t.tool = self.tool;
        t.snapping = self.snapping;
        t.linked_selection = self.linked_selection;
    }
}

fn restart_slot() -> &'static Mutex<Option<Restart>> {
    static R: Mutex<Option<Restart>> = Mutex::new(None);
    &R
}

pub fn request_restart(r: Restart) {
    *restart_slot().lock().unwrap_or_else(|p| p.into_inner()) = Some(r);
}

pub fn take_restart() -> Option<Restart> {
    restart_slot().lock().unwrap_or_else(|p| p.into_inner()).take()
}

/// The old app's GPU users (playback runtime with its compositor and decoders, Ask AI's
/// renders), watched until they are gone: after a device loss nothing may keep using the dead
/// device. Everything else on it (monitors, scopes, thumbnails, previews, export, egui's
/// renderer) belongs to the app or to eframe and goes with them.
struct Retired {
    runtime: Option<std::sync::Weak<razor_runtime::Runtime<razor_runtime::GpuFrame>>>,
    ai: Option<std::sync::Weak<crate::wire::ai::AiShared>>,
}

fn retired() -> &'static Mutex<Option<Retired>> {
    static R: Mutex<Option<Retired>> = Mutex::new(None);
    &R
}

fn track_retired(app: &RazorApp) {
    let w = app.wire.as_ref();
    *retired().lock().unwrap_or_else(|p| p.into_inner()) = Some(Retired {
        runtime: w.map(|w| Arc::downgrade(&w.rt)),
        ai: w.and_then(|w| w.ai.as_ref()).map(Arc::downgrade),
    });
}

/// After the old app closed: wait (up to `within`) for its GPU users to let go of the old
/// device. Returns the ones still alive (empty: all released) and logs the outcome.
pub fn wait_released(within: Duration) -> Vec<&'static str> {
    let Some(r) = retired().lock().unwrap_or_else(|p| p.into_inner()).take() else {
        return Vec::new();
    };
    let alive = |r: &Retired| {
        let mut v = Vec::new();
        if r.runtime.as_ref().is_some_and(|w| w.strong_count() > 0) {
            v.push("playback runtime");
        }
        if r.ai.as_ref().is_some_and(|w| w.strong_count() > 0) {
            v.push("Ask AI");
        }
        v
    };
    let t0 = Instant::now();
    let mut left = alive(&r);
    while !left.is_empty() && t0.elapsed() < within {
        std::thread::sleep(Duration::from_millis(20));
        left = alive(&r);
    }
    if left.is_empty() {
        eprintln!("Razor: the old device's GPU users are released ({} ms)", t0.elapsed().as_millis());
    } else {
        eprintln!("Razor: still holding the old device after {} ms: {}", t0.elapsed().as_millis(), left.join(", "));
    }
    left
}

/// Where Baron was, next to the crash autosave (`<autosave>.view.json`), for the self-restart
/// fallback: the new process reopens the page, sequence, playhead and selection. (Dock layouts
/// are in Razor's settings, which the old app saves as its window closes.)
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
pub struct ViewFile {
    pub page: String,
    pub seq: razor_core::SequenceId,
    pub playhead: razor_core::Time,
    #[serde(default)]
    pub items: Vec<razor_core::ItemId>,
    #[serde(default)]
    pub media: Vec<razor_core::MediaId>,
}

impl ViewFile {
    pub fn path(autosave: &std::path::Path) -> PathBuf {
        autosave.with_extension("view.json")
    }
    fn of(app: &RazorApp) -> ViewFile {
        ViewFile {
            page: app.page.key().to_string(),
            seq: app.cx.seq,
            playhead: app.cx.playhead,
            items: app.cx.selection.items.clone(),
            media: app.cx.selection.media.clone(),
        }
    }
    fn write(&self, autosave: &std::path::Path) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(autosave), s);
        }
    }
    pub fn read(autosave: &std::path::Path) -> Option<ViewFile> {
        serde_json::from_str(&std::fs::read_to_string(Self::path(autosave)).ok()?).ok()
    }
    /// On the new process's app, right after `RazorApp::new`.
    pub fn apply(self, app: &mut RazorApp) {
        if let Some(p) = crate::shell::pages::Page::from_key(&self.page) {
            app.set_page(p);
        }
        if app.cx.project.sequence(self.seq).is_some() {
            app.cx.seq = self.seq;
        }
        app.cx.playhead = self.playhead;
        app.cx.selection.items = self.items;
        app.cx.selection.media = self.media;
        app.status.set("The GPU reset. Razor restarted on your edit; undo history starts here.".into());
    }
}

/// The fallback when eframe can't start again on the new device: run Razor.exe anew on the crash
/// autosave (`--reopen-autosave <file> [--as <project>]`) and let this process exit quietly.
/// The new process has the project (unsaved, Save goes to the original file) but not the undo
/// history. Returns false when there's nothing to reopen or the launch failed.
pub fn relaunch(autosave: Option<&std::path::Path>, original: Option<&std::path::Path>) -> bool {
    let (Some(a), Ok(exe)) = (autosave, std::env::current_exe()) else {
        return false;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--reopen-autosave").arg(a);
    if let Some(o) = original {
        cmd.arg("--as").arg(o);
    }
    // Faults were for this process, and a scripted run's steps aren't run again (as on a new
    // device in-process): the new process only takes the screenshot.
    cmd.env_remove("RAZOR_FAULT");
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy();
        if k.starts_with("RAZOR_SHOT_") && k != "RAZOR_SHOT_SIZE" && k != "RAZOR_SHOT_RECOVER" {
            cmd.env_remove(k.as_ref());
        }
    }
    match cmd.spawn() {
        Ok(_) => {
            eprintln!("Razor: started a new Razor on {}", a.display());
            true
        }
        Err(e) => {
            eprintln!("Razor: couldn't start a new Razor ({e}); the crash autosave has the project: {}", a.display());
            false
        }
    }
}

/// `--reopen-autosave <file> [--as <project>]` (see `relaunch`): the project to open and the
/// path Save goes to.
pub fn reopen_args(args: &[String]) -> Option<(PathBuf, Option<PathBuf>)> {
    let i = args.iter().position(|a| a == "--reopen-autosave")?;
    let file = PathBuf::from(args.get(i + 1)?);
    let original = args.iter().position(|a| a == "--as").and_then(|j| args.get(j + 1)).map(PathBuf::from);
    Some((file, original))
}

/// Device recreations in a row before Razor stops trying (and exits with the crash autosave).
pub const MAX_RESTARTS: u32 = 5;

/// Wait before opening a new device after the `attempts`th loss (the driver needs a moment
/// after a reset).
pub fn restart_delay(attempts: u32) -> Duration {
    Backoff::new(Duration::from_millis(250), Duration::from_secs(4)).delay_for(attempts)
}

// Fault injection.

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Configure,
    ConfigureIdle,
    Acquire,
    Validation,
    Lost,
    Panic,
}

impl Fault {
    pub fn parse(s: &str) -> Option<Fault> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "configure" | "surface" => Fault::Configure,
            "configure-idle" | "idle" => Fault::ConfigureIdle,
            "acquire" | "timeout" => Fault::Acquire,
            "validation" => Fault::Validation,
            "lost" | "device-lost" => Fault::Lost,
            "panic" | "crash" => Fault::Panic,
            _ => return None,
        })
    }
}

/// `RAZOR_FAULT=lost@120,panic@400`: faults and the UI frame each fires on (default 60).
pub fn parse_faults(spec: &str) -> Vec<(Fault, u64)> {
    spec.split([',', ';'])
        .filter_map(|p| {
            let (k, at) = p.split_once('@').map(|(k, a)| (k, a.trim().parse().ok())).unwrap_or((p, Some(60)));
            Some((Fault::parse(k)?, at?))
        })
        .collect()
}

/// Faults still to fire this process (a device recreation doesn't fire them again).
fn fault_plan() -> &'static Mutex<Vec<(Fault, u64)>> {
    static P: OnceLock<Mutex<Vec<(Fault, u64)>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(std::env::var("RAZOR_FAULT").map(|s| parse_faults(&s)).unwrap_or_default()))
}

/// Faults due at UI frame `n` (each fires once).
pub fn due_faults(n: u64) -> Vec<Fault> {
    let mut plan = fault_plan().lock().unwrap_or_else(|p| p.into_inner());
    let due: Vec<Fault> = plan.iter().filter(|f| f.1 <= n).map(|f| f.0).collect();
    plan.retain(|f| f.1 > n);
    due
}

/// The exact error from the crash on Baron's PC.
pub const IDLE_ERROR: &str = "Validation Error\n\nCaused by:\n  In Surface::configure\n    Failed to wait for GPU to come idle before reconfiguring the Surface\n";

/// Fire one fault. `device`: the UI's device. Returns a line for the log.
pub fn fire(fault: Fault, rs: Option<&eframe::egui_wgpu::RenderState>) -> String {
    match fault {
        Fault::Configure => match rs {
            Some(rs) => {
                start_race(&rs.device, &rs.queue, RACE_FOR);
                format!("{} s of GPU submits from a worker thread while the UI configures the surface every frame", RACE_FOR.as_secs())
            }
            None => "no device".into(),
        },
        Fault::ConfigureIdle => {
            health::report("surface (injected)", health::classify_message(health::ErrorKind::Validation, IDLE_ERROR), IDLE_ERROR);
            "Surface::configure idle-wait error".into()
        }
        Fault::Acquire => {
            let actions: Vec<SurfaceAction> = (0..5).map(|_| handle_acquire(AcquireStatus::Timeout)).collect();
            // eframe only acts on the real callback; here a reconfigure goes through the same
            // retry as a failed configure.
            if actions.iter().any(|a| *a != SurfaceAction::Skip) {
                health::request_surface_retry();
            }
            format!("5 frame timeouts: {actions:?}")
        }
        Fault::Validation => match rs.map(|r| &r.device) {
            Some(d) => {
                let _b = d.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("RAZOR_FAULT validation"),
                    size: 16,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
                "invalid buffer on the UI device".into()
            }
            None => "no device".into(),
        },
        Fault::Lost => match rs.map(|r| &r.device) {
            Some(d) => {
                d.destroy();
                let _ = d.poll(wgpu::PollType::Poll);
                "Device::destroy on the UI device".into()
            }
            None => "no device".into(),
        },
        Fault::Panic => panic!("RAZOR_FAULT panic: a crash on the UI thread, on purpose"),
    }
}

/// How long the `configure` fault races.
const RACE_FOR: Duration = Duration::from_secs(3);

fn race_until() -> &'static Mutex<Option<Instant>> {
    static R: Mutex<Option<Instant>> = Mutex::new(None);
    &R
}

fn racing() -> bool {
    race_until().lock().ok().and_then(|r| *r).is_some_and(|t| Instant::now() < t)
}

/// The crash on Baron's PC, for real: wgpu's `Surface::configure` waits for the GPU to go idle
/// and fails when another thread submitted meanwhile (the playback compositor does that). A
/// worker submits clears of a 2K texture back to back while `frame` makes eframe configure the
/// surface on every UI frame.
fn start_race(device: &wgpu::Device, queue: &wgpu::Queue, len: Duration) {
    let until = Instant::now() + len;
    *race_until().lock().unwrap_or_else(|p| p.into_inner()) = Some(until);
    let (device, queue) = (device.clone(), queue.clone());
    let _ = std::thread::Builder::new().name("razor-fault-race".into()).spawn(move || {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("RAZOR_FAULT race"),
            size: wgpu::Extent3d { width: 2048, height: 2048, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let mut n = 0u64;
        while Instant::now() < until {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let _p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
            }
            queue.submit([enc.finish()]);
            n += 1;
        }
        eprintln!("Razor: RAZOR_FAULT race done ({n} submits)");
    });
}

// The app side.

use crate::app::RazorApp;
use crate::shell::crash;

/// Once per UI frame, first thing. True when the device is gone and the window is closing
/// (main runs the app again on a new device).
pub fn app_frame(app: &mut RazorApp, ctx: &egui::Context, frame: &mut eframe::Frame) -> bool {
    if app.gpu_restarting {
        return true;
    }
    app.ui_frames += 1;
    let mut faults = due_faults(app.ui_frames);
    faults.append(&mut app.faults);
    // A lost device fires at the end of the frame (`end_frame`), after the whole UI is drawn.
    let (late, faults): (Vec<Fault>, Vec<Fault>) = faults.into_iter().partition(|f| *f == Fault::Lost);
    app.late_faults.extend(late);
    if !faults.is_empty() {
        let rs = frame.wgpu_render_state().cloned();
        for f in faults {
            let what = fire(f, rs.as_ref());
            eprintln!("Razor: RAZOR_FAULT {f:?} at UI frame {}: {what}", app.ui_frames);
        }
    }
    // The vendored egui-wgpu gives up on a frame the device can't take (no staging memory: the
    // device is lost) instead of panicking. That is a loss too, should the device-lost callback
    // be late or never come. The other way round, a loss the watch saw goes to the renderer, so
    // eframe's painter leaves the surface alone from now on (an acquire on a surface whose
    // configure failed on the dead device is a fatal wgpu error).
    if let (Some(w), Some(rs)) = (&app.gpu_watch, frame.wgpu_render_state()) {
        let renderer_lost = rs.renderer.read().device_lost();
        if renderer_lost && !w.is_lost() {
            w.mark_lost("the UI renderer couldn't upload a frame");
        }
        if w.is_lost() && !renderer_lost {
            rs.renderer.write().mark_device_lost();
        }
    }
    if let Some(w) = &app.gpu_watch {
        if w.is_lost() {
            let reason = w.reason().unwrap_or_else(|| "device lost".into());
            begin_restart(app, ctx, &reason);
            return true;
        }
    }
    // Surface retries only on a live device.
    frame_reconfig(app, frame, ctx);
    false
}

/// Last thing in a UI frame: the `lost` fault. A driver reset can hit any time, and the worst
/// moment is this one: the full UI is drawn and eframe is about to paint it. On Baron's PC the
/// device-lost callback came late on its own; on Linux (lavapipe) it fires inside `destroy`, so
/// firing at the start of the frame let the app skip drawing and hid the crash. Here eframe
/// paints a whole frame on the destroyed device either way, as it did in the crash.
pub fn end_frame(app: &mut RazorApp, frame: &eframe::Frame) {
    if app.late_faults.is_empty() {
        return;
    }
    let rs = frame.wgpu_render_state().cloned();
    for f in std::mem::take(&mut app.late_faults) {
        let what = fire(f, rs.as_ref());
        eprintln!("Razor: RAZOR_FAULT {f:?} at the end of UI frame {}: {what}", app.ui_frames);
    }
}

fn frame_reconfig(app: &mut RazorApp, frame: &mut eframe::Frame, ctx: &egui::Context) {
    self::frame(&mut app.reconfig, frame, ctx);
}

/// Save everything, hand the project to main and close the window.
fn begin_restart(app: &mut RazorApp, ctx: &egui::Context, reason: &str) {
    app.pause();
    // In case the new device never comes: the crash autosave and a log first.
    let report = format!("GPU device lost: {reason}\nRazor is making a new device and keeps the project open.\n");
    let files = crash::write_crash(&crate::shell::paths::root(), Some((&app.cx.project, app.cx.project_path.as_deref())), &report, false);
    // Losses far apart are separate incidents; only quick repeats count toward giving up.
    let attempts = if app.started.elapsed() > Duration::from_secs(60) { 1 } else { app.gpu_restarts + 1 };
    eprintln!(
        "Razor: GPU device lost ({reason}); saved {}; making a new device (attempt {attempts})",
        files.autosave.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "nothing".into())
    );
    if let Some(w) = &app.gpu_watch {
        w.retire();
    }
    if let Some(a) = &files.autosave {
        ViewFile::of(app).write(a);
    }
    track_retired(app);
    request_restart(Restart {
        project: app.cx.project.clone(),
        history: std::mem::take(&mut app.cx.history),
        path: app.cx.project_path.clone(),
        saved_revision: app.cx.saved_revision,
        seq: app.cx.seq,
        playhead: app.cx.playhead,
        reason: reason.to_string(),
        attempts,
        shot: app.shooter.as_ref().map(|s| s.plan.clone()),
        autosave: files.autosave.clone(),
        view: ViewState::of(app),
    });
    app.gpu_restarting = true;
    app.quit_confirmed = true;
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
}

/// Right after `RazorApp::new` on the new device: the undo history, the playhead and the
/// saved state come back, and a quiet status line says what happened.
pub fn restore(app: &mut RazorApp, r: Restart) {
    app.cx.history = r.history;
    app.cx.saved_revision = r.saved_revision;
    if app.cx.project.sequence(r.seq).is_some() {
        app.cx.seq = r.seq;
    }
    app.cx.playhead = r.playhead;
    r.view.apply(app);
    app.gpu_restarts = r.attempts;
    // A scripted run doesn't run its steps (and faults) again.
    app.script = None;
    // The crash autosave of the device loss isn't a crash to offer back.
    app.crash_offer = None;
    let items = app.cx.project.sequence(app.cx.seq).map(|s| s.items().count()).unwrap_or(0);
    eprintln!(
        "Razor: running on a new GPU device after: {}. Project {} items, revision {}, undo {:?}, playhead {:.3} s",
        r.reason,
        items,
        app.cx.project.revision,
        app.cx.history.undo_label(),
        app.cx.playhead.secs()
    );
    app.status.set("The GPU reset. Razor made a new device; your edit is as it was.".into());
}

/// Keep the crash autosave's copy current (after `wire::tick`, which makes the engine's copy).
pub fn track_project(app: &RazorApp) {
    let rev = app.cx.project.revision;
    let path = app.cx.project_path.as_deref();
    crash::track_if_changed(rev, path, || {
        if let Some(w) = &app.wire {
            let s = w.snapshot.lock().clone();
            if s.revision == rev {
                return s;
            }
        }
        Arc::new(app.cx.project.clone())
    });
}

/// The "Razor closed unexpectedly" question. `RAZOR_SHOT_RECOVER=reopen|dismiss` answers it in
/// scripted runs.
pub fn crash_offer(app: &mut RazorApp, ctx: &egui::Context) {
    let Some(p) = app.crash_offer.clone() else {
        return;
    };
    let auto = std::env::var("RAZOR_SHOT_RECOVER").ok().map(|v| v.trim().to_ascii_lowercase());
    let mut choice = match auto.as_deref() {
        Some("reopen") => Some(true),
        Some("dismiss") => Some(false),
        _ => None,
    };
    let when = razor_core::versions::stamp(p.when_ms);
    egui::Modal::new(egui::Id::unique("crash-offer")).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(egui::RichText::new("Razor closed unexpectedly").font(crate::theme::semibold(14.0)));
        ui.add_space(4.0);
        let name = if p.name.is_empty() { "your project".to_string() } else { format!("\"{}\"", p.name) };
        ui.label(format!("Razor saved {name} as it was when it closed ({when} UTC). Reopen it?"));
        ui.add_space(2.0);
        ui.label(egui::RichText::new(format!("Crash log: {}", p.log.display())).color(crate::theme::TEXT_DIM).small());
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button("Reopen").clicked() {
                choice = Some(true);
            }
            if ui.button("Not Now").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                choice = Some(false);
            }
        });
    });
    let Some(reopen) = choice else {
        return;
    };
    app.crash_offer = None;
    crash::dismiss();
    if !reopen {
        return;
    }
    match razor_core::Project::load(&p.autosave) {
        Ok(project) => {
            app.pause();
            app.cx.replace_project(project, p.project_path.clone());
            // Unsaved until Baron saves it (Save goes to the original file).
            app.cx.project.revision += 1;
            app.timeline.tabs = Default::default();
            app.timeline.fit();
            app.status.set(format!("Reopened the crash autosave of {}", p.name));
            eprintln!("Razor: reopened the crash autosave {}", p.autosave.display());
        }
        Err(e) => app.status.set(format!("Couldn't reopen the crash autosave {}: {e}", p.autosave.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(latency: Option<u32>) -> SurfaceConfig {
        SurfaceConfig { present_mode: wgpu::PresentMode::AutoVsync, desired_maximum_frame_latency: latency }
    }

    #[test]
    fn guard_skips_then_reconfigures_then_backs_off() {
        let t = Instant::now();
        let mut g = SurfaceGuard::default();
        assert_eq!(g.on_failure(AcquireStatus::Timeout, t).0, SurfaceAction::Skip);
        let (a, d) = g.on_failure(AcquireStatus::Timeout, t + Duration::from_millis(16));
        assert_eq!((a, d), (SurfaceAction::Reconfigure, Duration::ZERO));
        // Right after a reconfigure another one waits for the backoff.
        let (a, d) = g.on_failure(AcquireStatus::Timeout, t + Duration::from_millis(20));
        assert_eq!(a, SurfaceAction::Skip);
        assert!(d > Duration::ZERO);
        // Once the backoff passed, the streak (4 failures) asks for a new surface.
        let (a, _) = g.on_failure(AcquireStatus::Timeout, t + Duration::from_millis(200));
        assert_eq!(a, SurfaceAction::Recreate);
        // After a quiet spell a timeout starts a fresh streak.
        let (a, _) = g.on_failure(AcquireStatus::Timeout, t + Duration::from_secs(10));
        assert_eq!(a, SurfaceAction::Skip);
        assert_eq!(g.failures(), 1);
    }

    #[test]
    fn guard_lost_and_occluded() {
        let t = Instant::now();
        let mut g = SurfaceGuard::default();
        assert_eq!(g.on_failure(AcquireStatus::Lost, t).0, SurfaceAction::Recreate);
        let (a, d) = g.on_failure(AcquireStatus::Occluded, t + Duration::from_secs(5));
        assert_eq!(a, SurfaceAction::Skip);
        assert_eq!(d, Duration::from_millis(250));
        assert_eq!(g.on_failure(AcquireStatus::Outdated, t + Duration::from_secs(10)).0, SurfaceAction::Reconfigure);
    }

    #[test]
    fn reconfig_toggles_and_restores() {
        let t = Instant::now();
        let base = cfg(Some(1));
        let mut r = Reconfig::default();
        assert_eq!(r.step(t, false, base), (None, None));
        assert_eq!(r.base, Some(base));
        // A failed configure: wait for the first backoff step.
        let (set, again) = r.step(t, true, base);
        assert_eq!(set, None);
        assert_eq!(again, Some(Duration::from_millis(50)));
        // Then the neighbour config one frame, and back.
        let (set, _) = r.step(t + Duration::from_millis(60), false, base);
        assert_eq!(set, Some(neighbour(base)));
        assert_eq!(neighbour(base).desired_maximum_frame_latency, Some(2));
        assert_eq!(r.step(t + Duration::from_millis(76), false, neighbour(base)).0, Some(base));
        assert_eq!(r.step(t + Duration::from_millis(92), false, base).0, None);
    }

    #[test]
    fn reconfig_puts_back_a_changed_config_and_backs_off() {
        let t = Instant::now();
        let base = cfg(Some(1));
        let bad = SurfaceConfig { present_mode: wgpu::PresentMode::Mailbox, ..base };
        let mut r = Reconfig::default();
        r.step(t, false, base);
        r.step(t, true, bad);
        assert_eq!(r.step(t + Duration::from_millis(50), false, bad).0, Some(base));
        // It failed again: the wait doubles.
        assert_eq!(r.step(t + Duration::from_millis(60), true, base).1, Some(Duration::from_millis(100)));
        assert_eq!(r.step(t + Duration::from_millis(100), false, base).0, None);
        assert_eq!(r.step(t + Duration::from_millis(160), false, base).0, Some(neighbour(base)));
        // A quiet spell resets the backoff: the next failure waits the base step again.
        r.step(t + Duration::from_millis(176), false, neighbour(base));
        r.step(t + Duration::from_secs(10), false, base);
        assert_eq!(r.step(t + Duration::from_secs(11), true, base).1, Some(Duration::from_millis(50)));
    }

    #[test]
    fn fault_specs() {
        assert_eq!(parse_faults("lost@120, panic@400"), vec![(Fault::Lost, 120), (Fault::Panic, 400)]);
        assert_eq!(parse_faults("configure"), vec![(Fault::Configure, 60)]);
        assert_eq!(parse_faults("nope@3,acquire@5;idle@7"), vec![(Fault::Acquire, 5), (Fault::ConfigureIdle, 7)]);
        assert!(parse_faults("").is_empty());
    }

    /// One frame of real egui content: a grid of `n` labelled rows (about 30 indices per row).
    fn egui_frame(ctx: &egui::Context, n: usize) -> (Vec<egui::ClippedPrimitive>, egui::TexturesDelta) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 20000.0))),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            egui::Grid::new("rows").show(ui, |ui| {
                for i in 0..n {
                    ui.label(format!("Clip {i}"));
                    ui.label("00:00:12:05");
                    let _ = ui.button("Trim");
                    ui.end_row();
                }
            });
        });
        let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
        (prims, out.textures_delta)
    }

    /// What eframe's painter does with a frame: upload textures and meshes, draw into a target,
    /// submit. Returns the index count and whether the renderer gave up on the frame.
    fn paint(rs: &eframe::egui_wgpu::RenderState, target: &wgpu::TextureView, prims: &[egui::ClippedPrimitive], delta: &mut egui::TexturesDelta) -> (usize, bool) {
        use eframe::egui_wgpu::ScreenDescriptor;
        let indices = prims
            .iter()
            .map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) => m.indices.len(),
                _ => 0,
            })
            .sum();
        let screen = ScreenDescriptor { size_in_pixels: [1600, 2000], pixels_per_point: 1.0 };
        let mut enc = rs.device.create_command_encoder(&Default::default());
        let mut r = rs.renderer.write();
        for (id, ds) in &delta.set {
            for d in ds {
                r.update_texture(&rs.device, &rs.queue, *id, d);
            }
        }
        // Applied: epaint asserts (debug builds) that a dropped delta is empty.
        delta.clear();
        let bufs = r.update_buffers(&rs.device, &rs.queue, &mut enc, prims, &screen);
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui test"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            r.render(&mut pass, prims, &screen);
        }
        rs.queue.submit(bufs.into_iter().chain([enc.finish()]));
        (indices, r.device_lost())
    }

    /// The crash on Baron's PC (`RAZOR_FAULT=lost`): eframe painted a frame with real egui
    /// content on the destroyed device and egui-wgpu panicked ("Failed to create staging buffer
    /// for index data"). With the vendored egui-wgpu the renderer gives up on such frames, frame
    /// after frame, without panicking, and the app sees the loss. Skipped without an adapter.
    #[test]
    fn frames_after_a_lost_device_do_not_panic() {
        let Ok(gc) = razor_gpu::open_context(&razor_gpu::OpenOptions { backend: Some("vulkan".into()), adapter: Some("llvmpipe".into()) })
            .or_else(|_| razor_gpu::open_context(&razor_gpu::OpenOptions::default()))
        else {
            eprintln!("no GPU adapter here; skipped");
            return;
        };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let renderer = eframe::egui_wgpu::Renderer::new(&gc.gpu.device, format, Default::default());
        let rs = eframe::egui_wgpu::RenderState {
            adapter: gc.adapter.clone(),
            available_adapters: vec![gc.adapter.clone()],
            instance: gc.instance.clone(),
            device: gc.gpu.device.clone(),
            queue: gc.gpu.queue.clone(),
            target_format: format,
            renderer: Arc::new(eframe::egui::mutex::RwLock::new(renderer)),
        };
        let target = gc.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("egui test target"),
            size: wgpu::Extent3d { width: 1600, height: 2000, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let ctx = egui::Context::default();

        // A healthy device draws.
        for _ in 0..3 {
            let (prims, mut delta) = egui_frame(&ctx, 400);
            let (indices, lost) = paint(&rs, &view, &prims, &mut delta);
            assert!(indices > 26_028, "{indices} indices: as much as the crash had");
            assert!(!lost);
        }
        assert!(!gc.watch.is_lost());

        // RAZOR_FAULT=lost: the same Device::destroy the app fires.
        let line = fire(Fault::Lost, Some(&rs));
        assert!(line.contains("Device::destroy"), "{line}");

        // eframe keeps painting until the window closes: frames with as many indices, then
        // more than the buffers hold (they grow on the dead device), then a new font texture.
        for n in [400, 400, 1600, 3200, 400] {
            let (prims, mut delta) = egui_frame(&ctx, n);
            let (indices, lost) = paint(&rs, &view, &prims, &mut delta);
            assert!(indices > 26_028);
            assert!(lost, "a frame on the destroyed device should be skipped");
        }
        let _ = gc.gpu.device.poll(wgpu::PollType::Poll);
        assert!(gc.watch.is_lost(), "the app must see the loss to make a new device");
    }

    #[test]
    fn reopen_arguments() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(reopen_args(&a(&["Razor", "--reopen-autosave", "x.razorproj"])), Some((PathBuf::from("x.razorproj"), None)));
        assert_eq!(
            reopen_args(&a(&["Razor", "--reopen-autosave", "x.razorproj", "--as", "F:/p.razorproj"])),
            Some((PathBuf::from("x.razorproj"), Some(PathBuf::from("F:/p.razorproj"))))
        );
        assert_eq!(reopen_args(&a(&["Razor", "p.razorproj"])), None);
    }

    #[test]
    fn view_file_round_trip() {
        let dir = std::env::temp_dir().join(format!("razor-view-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let autosave = dir.join("Untitled 2026-12-09.razorproj");
        let mut p = razor_core::Project::new("t");
        let seq = p.add_sequence("S", Default::default());
        let v = ViewFile { page: "color".into(), seq, playhead: razor_core::Time::from_secs(2.5), items: vec![], media: vec![] };
        v.write(&autosave);
        assert_eq!(ViewFile::path(&autosave).file_name().unwrap().to_string_lossy(), "Untitled 2026-12-09.view.json");
        assert_eq!(ViewFile::read(&autosave), Some(v));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_delays_grow() {
        assert_eq!(restart_delay(0), Duration::ZERO);
        assert_eq!(restart_delay(1), Duration::from_millis(250));
        assert_eq!(restart_delay(2), Duration::from_millis(500));
        assert_eq!(restart_delay(10), Duration::from_secs(4));
    }
}
