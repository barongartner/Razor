//! GPU hiccups that must never kill Razor.
//!
//! wgpu's default uncaptured-error handler panics. On Baron's R7 (Vulkan, 2022 driver) a
//! `Surface::configure` during playback can fail with "Failed to wait for GPU to come idle
//! before reconfiguring the Surface" (another thread submitted while the UI thread was
//! reconfiguring, or the card was busy with another app), and that panic took the editor down.
//!
//! This module:
//! - `watch_device` installs an uncaptured-error handler and a device-lost callback on a device.
//!   Errors are logged (rate limited) and counted, never fatal. Call it on every device Razor
//!   creates (razor-gpu's `open_context` does it for the shared device).
//! - `classify` sorts an error into a `GpuErrorClass` (surface configure, surface acquire,
//!   device lost, out of memory, validation, internal), so callers decide what to do.
//! - `surface_action` maps a failed frame acquire to "skip", "reconfigure" or "recreate".
//! - `Backoff` spaces out retries (surface reconfigures, device recreation).
//!
//! Counters are process-wide (`stats()`), for the crash log and the status bar.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// What kind of GPU trouble an error is.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum GpuErrorClass {
    /// `Surface::configure` failed (GPU idle wait, invalid surface). Retry on a later frame.
    SurfaceConfigure,
    /// Getting the next surface texture failed. Skip the frame.
    SurfaceAcquire,
    /// The device is gone (driver reset, TDR, another app took the card). Recreate it.
    DeviceLost,
    /// Out of GPU memory. Drop caches and carry on.
    OutOfMemory,
    /// Any other validation error (a Razor bug, logged once per kind).
    Validation,
    /// wgpu internal error.
    Internal,
}

impl GpuErrorClass {
    pub const ALL: [GpuErrorClass; 6] = [
        GpuErrorClass::SurfaceConfigure,
        GpuErrorClass::SurfaceAcquire,
        GpuErrorClass::DeviceLost,
        GpuErrorClass::OutOfMemory,
        GpuErrorClass::Validation,
        GpuErrorClass::Internal,
    ];
    fn index(self) -> usize {
        self as usize
    }
    pub fn name(self) -> &'static str {
        match self {
            GpuErrorClass::SurfaceConfigure => "surface configure",
            GpuErrorClass::SurfaceAcquire => "surface acquire",
            GpuErrorClass::DeviceLost => "device lost",
            GpuErrorClass::OutOfMemory => "out of memory",
            GpuErrorClass::Validation => "validation",
            GpuErrorClass::Internal => "internal",
        }
    }
}

/// The kind wgpu gave the error.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Validation,
    OutOfMemory,
    Internal,
}

/// Classify by wgpu's error kind and its message (the full error text, sources included).
/// wgpu names the failing call in the message ("In Surface::configure", "In
/// Surface::get_current_texture_view"), and lost devices say "lost" or "Device is invalid".
pub fn classify_message(kind: ErrorKind, message: &str) -> GpuErrorClass {
    let m = message.to_ascii_lowercase();
    if kind == ErrorKind::OutOfMemory || m.contains("out of memory") || m.contains("outofmemory") {
        return GpuErrorClass::OutOfMemory;
    }
    if m.contains("device is lost")
        || m.contains("device lost")
        || m.contains("devicelost")
        || m.contains("parent device is lost")
        || m.contains("device is invalid")
        || m.contains("device_lost")
    {
        return GpuErrorClass::DeviceLost;
    }
    if m.contains("surface::configure") || m.contains("reconfiguring the surface") || m.contains("configure_surface") {
        return GpuErrorClass::SurfaceConfigure;
    }
    if m.contains("get_current_texture") || m.contains("surface::present") || m.contains("acquire") && m.contains("surface") {
        return GpuErrorClass::SurfaceAcquire;
    }
    match kind {
        ErrorKind::Internal => GpuErrorClass::Internal,
        _ => GpuErrorClass::Validation,
    }
}

/// The full text of a wgpu error, its source chain included.
pub fn error_text(err: &wgpu::Error) -> String {
    use std::error::Error as _;
    let mut s = err.to_string();
    let mut src = err.source();
    while let Some(e) = src {
        let t = e.to_string();
        if !s.contains(&t) {
            s.push_str(": ");
            s.push_str(&t);
        }
        src = e.source();
    }
    s
}

pub fn classify(err: &wgpu::Error) -> GpuErrorClass {
    let kind = match err {
        wgpu::Error::OutOfMemory { .. } => ErrorKind::OutOfMemory,
        wgpu::Error::Validation { .. } => ErrorKind::Validation,
        wgpu::Error::Internal { .. } => ErrorKind::Internal,
    };
    classify_message(kind, &error_text(err))
}

/// What to do when the frame's surface texture can't be had.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SurfaceAction {
    /// Draw nothing this frame, try again next frame.
    Skip,
    /// Configure the surface again, then skip the frame.
    Reconfigure,
    /// Make a new surface (the old one is gone), then skip the frame.
    Recreate,
}

/// How a failed acquire looked, without the texture (testable without a GPU).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AcquireStatus {
    Timeout,
    Occluded,
    Outdated,
    Lost,
    Validation,
}

impl AcquireStatus {
    /// None for a success (or a suboptimal frame, which egui draws and reconfigures after).
    pub fn of(status: &wgpu::CurrentSurfaceTexture) -> Option<AcquireStatus> {
        Some(match status {
            wgpu::CurrentSurfaceTexture::Success(_) | wgpu::CurrentSurfaceTexture::Suboptimal(_) => return None,
            wgpu::CurrentSurfaceTexture::Timeout => AcquireStatus::Timeout,
            wgpu::CurrentSurfaceTexture::Occluded => AcquireStatus::Occluded,
            wgpu::CurrentSurfaceTexture::Outdated => AcquireStatus::Outdated,
            wgpu::CurrentSurfaceTexture::Lost => AcquireStatus::Lost,
            wgpu::CurrentSurfaceTexture::Validation => AcquireStatus::Validation,
        })
    }
}

/// Failed acquires in a row after which a reconfigure becomes a new surface.
pub const RECREATE_AFTER: u32 = 4;

/// The action for a failed acquire. `failures` counts failed acquires in a row, this one
/// included. Timeouts and validation errors (a configure that failed earlier, a busy GPU) skip
/// the first time and reconfigure after; reconfigures that keep failing make a new surface.
pub fn surface_action(status: AcquireStatus, failures: u32) -> SurfaceAction {
    match status {
        AcquireStatus::Occluded => SurfaceAction::Skip,
        AcquireStatus::Lost => SurfaceAction::Recreate,
        AcquireStatus::Outdated | AcquireStatus::Timeout | AcquireStatus::Validation => {
            if failures >= RECREATE_AFTER {
                SurfaceAction::Recreate
            } else if status == AcquireStatus::Outdated || failures >= 2 {
                SurfaceAction::Reconfigure
            } else {
                SurfaceAction::Skip
            }
        }
    }
}

/// Exponential backoff: `base`, 2x, 4x... up to `max`, reset by a success.
#[derive(Clone, Debug)]
pub struct Backoff {
    pub base: Duration,
    pub max: Duration,
    failures: u32,
    next: Option<Instant>,
}

impl Backoff {
    pub fn new(base: Duration, max: Duration) -> Backoff {
        Backoff { base, max, failures: 0, next: None }
    }
    /// The wait after `failures` failures in a row (0 for none).
    pub fn delay_for(&self, failures: u32) -> Duration {
        if failures == 0 {
            return Duration::ZERO;
        }
        let shift = (failures - 1).min(16);
        self.base.saturating_mul(1u32 << shift).min(self.max)
    }
    /// Record a failure at `now`; returns how long to wait before the next try.
    pub fn fail(&mut self, now: Instant) -> Duration {
        self.failures = self.failures.saturating_add(1);
        let d = self.delay_for(self.failures);
        self.next = Some(now + d);
        d
    }
    pub fn succeed(&mut self) {
        self.failures = 0;
        self.next = None;
    }
    pub fn failures(&self) -> u32 {
        self.failures
    }
    /// True when a try is allowed at `now`.
    pub fn ready(&self, now: Instant) -> bool {
        self.next.is_none_or(|t| now >= t)
    }
    /// Time left before the next try (zero when ready).
    pub fn remaining(&self, now: Instant) -> Duration {
        self.next.map(|t| t.saturating_duration_since(now)).unwrap_or(Duration::ZERO)
    }
}

/// Process-wide counters.
struct Counters {
    by_class: [AtomicU64; 6],
    surface_retry: AtomicBool,
    last: std::sync::Mutex<Option<String>>,
}

fn counters() -> &'static Counters {
    use std::sync::OnceLock;
    static C: OnceLock<Counters> = OnceLock::new();
    C.get_or_init(|| Counters {
        by_class: Default::default(),
        surface_retry: AtomicBool::new(false),
        last: Default::default(),
    })
}

/// Errors seen so far, by class.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuErrorStats {
    pub counts: Vec<(GpuErrorClass, u64)>,
    pub last: Option<String>,
}

impl GpuErrorStats {
    pub fn total(&self) -> u64 {
        self.counts.iter().map(|c| c.1).sum()
    }
    pub fn count(&self, class: GpuErrorClass) -> u64 {
        self.counts.iter().find(|c| c.0 == class).map(|c| c.1).unwrap_or(0)
    }
    /// "surface configure 2, validation 1" (empty when there were none).
    pub fn summary(&self) -> String {
        self.counts.iter().filter(|c| c.1 > 0).map(|(k, n)| format!("{} {n}", k.name())).collect::<Vec<_>>().join(", ")
    }
}

pub fn stats() -> GpuErrorStats {
    let c = counters();
    GpuErrorStats {
        counts: GpuErrorClass::ALL.iter().map(|k| (*k, c.by_class[k.index()].load(Ordering::Relaxed))).collect(),
        last: c.last.lock().ok().and_then(|l| l.clone()),
    }
}

/// A failed surface configure asks the UI to configure again on a later frame. Returns true
/// (once) when one is pending.
pub fn take_surface_retry() -> bool {
    counters().surface_retry.swap(false, Ordering::AcqRel)
}

/// Ask the UI to configure the surface again without counting an error (a run of acquire
/// failures that wants a reconfigure).
pub fn request_surface_retry() {
    counters().surface_retry.store(true, Ordering::Release);
}

/// Log lines per class before the log goes quiet (then every 100th).
const LOG_FIRST: u64 = 5;

/// Count and log an error. This is what the uncaptured-error handler calls; tests and the
/// fault injection call it directly. Returns the class.
pub fn report(label: &str, class: GpuErrorClass, text: &str) -> GpuErrorClass {
    let c = counters();
    let n = c.by_class[class.index()].fetch_add(1, Ordering::Relaxed) + 1;
    if let Ok(mut l) = c.last.lock() {
        *l = Some(format!("{}: {text}", class.name()));
    }
    if class == GpuErrorClass::SurfaceConfigure {
        c.surface_retry.store(true, Ordering::Release);
    }
    if n <= LOG_FIRST || n % 100 == 0 {
        let first_line = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" | ");
        eprintln!("Razor: GPU error on {label} ({}, #{n}), carrying on: {first_line}", class.name());
    }
    class
}

/// The lost flag of one device. A new device gets a new watch.
#[derive(Debug, Default)]
pub struct DeviceWatch {
    lost: AtomicBool,
    reason: std::sync::Mutex<Option<String>>,
    /// Set before dropping the device on purpose, so the lost callback that wgpu fires on drop
    /// isn't taken for a crash.
    retiring: AtomicBool,
}

impl DeviceWatch {
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }
    pub fn reason(&self) -> Option<String> {
        self.reason.lock().ok().and_then(|r| r.clone())
    }
    /// Mark lost (the device-lost callback, a lost-device error, or a test).
    pub fn mark_lost(&self, reason: &str) {
        if self.retiring.load(Ordering::Acquire) {
            return;
        }
        if !self.lost.swap(true, Ordering::AcqRel) {
            eprintln!("Razor: GPU device lost ({reason}); Razor will make a new one");
        }
        if let Ok(mut r) = self.reason.lock() {
            r.get_or_insert_with(|| reason.to_string());
        }
    }
    /// The device is being dropped on purpose (shutdown, recreation).
    pub fn retire(&self) {
        self.retiring.store(true, Ordering::Release);
    }
}

/// Install Razor's uncaptured-error handler and device-lost callback on `device`. Errors are
/// logged and counted instead of panicking; a lost device sets the returned watch's flag.
/// `RAZOR_GPU_STRICT=1` keeps wgpu's panicking default (to catch Razor bugs in tests).
pub fn watch_device(device: &wgpu::Device, label: &str) -> Arc<DeviceWatch> {
    let watch = Arc::new(DeviceWatch::default());
    if std::env::var_os("RAZOR_GPU_STRICT").is_some_and(|v| v != "0") {
        return watch;
    }
    let w = watch.clone();
    let l = label.to_string();
    device.on_uncaptured_error(Arc::new(move |err: wgpu::Error| {
        let text = error_text(&err);
        let class = report(&l, classify(&err), &text);
        if class == GpuErrorClass::DeviceLost {
            w.mark_lost(&text);
        }
    }));
    let w = watch.clone();
    device.set_device_lost_callback(move |reason, msg| {
        w.mark_lost(&format!("{reason:?}: {msg}"));
    });
    watch
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_crash_message_is_a_surface_configure_error() {
        let msg = "Validation Error\n\nCaused by:\n  In Surface::configure\n    Failed to wait for GPU to come idle before reconfiguring the Surface\n";
        assert_eq!(classify_message(ErrorKind::Validation, msg), GpuErrorClass::SurfaceConfigure);
        // Even without the call name.
        assert_eq!(
            classify_message(ErrorKind::Validation, "Failed to wait for GPU to come idle before reconfiguring the Surface"),
            GpuErrorClass::SurfaceConfigure
        );
    }

    #[test]
    fn classes() {
        use ErrorKind::*;
        assert_eq!(classify_message(Validation, "In Surface::get_current_texture_view: Surface is not configured"), GpuErrorClass::SurfaceAcquire);
        assert_eq!(classify_message(Validation, "In Queue::submit: Parent device is lost"), GpuErrorClass::DeviceLost);
        assert_eq!(classify_message(Internal, "Device is invalid"), GpuErrorClass::DeviceLost);
        assert_eq!(classify_message(OutOfMemory, "whatever"), GpuErrorClass::OutOfMemory);
        assert_eq!(classify_message(Validation, "In Device::create_texture: Not enough memory left (Out of memory)"), GpuErrorClass::OutOfMemory);
        assert_eq!(classify_message(Validation, "In Device::create_buffer: Buffer usages MAP_READ | MAP_WRITE"), GpuErrorClass::Validation);
        assert_eq!(classify_message(Internal, "shader translation failed"), GpuErrorClass::Internal);
        // Lost beats surface: a configure on a lost device needs a new device, not a retry.
        assert_eq!(classify_message(Validation, "In Surface::configure: Parent device is lost"), GpuErrorClass::DeviceLost);
    }

    #[test]
    fn real_wgpu_errors_classify() {
        let e = wgpu::Error::Validation {
            source: Box::new(std::io::Error::other("Failed to wait for GPU to come idle before reconfiguring the Surface")),
            description: "Validation Error\n\nCaused by:\n  In Surface::configure\n".into(),
        };
        assert_eq!(classify(&e), GpuErrorClass::SurfaceConfigure);
        assert!(error_text(&e).contains("come idle"));
        let e = wgpu::Error::OutOfMemory { source: Box::new(std::io::Error::other("oom")) };
        assert_eq!(classify(&e), GpuErrorClass::OutOfMemory);
    }

    #[test]
    fn acquire_actions() {
        use AcquireStatus::*;
        assert_eq!(surface_action(Occluded, 1), SurfaceAction::Skip);
        assert_eq!(surface_action(Occluded, 50), SurfaceAction::Skip);
        assert_eq!(surface_action(Outdated, 1), SurfaceAction::Reconfigure);
        assert_eq!(surface_action(Lost, 1), SurfaceAction::Recreate);
        // A timeout skips first, reconfigures if it keeps happening, then makes a new surface.
        assert_eq!(surface_action(Timeout, 1), SurfaceAction::Skip);
        assert_eq!(surface_action(Timeout, 2), SurfaceAction::Reconfigure);
        assert_eq!(surface_action(Timeout, 3), SurfaceAction::Reconfigure);
        assert_eq!(surface_action(Timeout, RECREATE_AFTER), SurfaceAction::Recreate);
        assert_eq!(surface_action(Validation, 1), SurfaceAction::Skip);
        assert_eq!(surface_action(Outdated, RECREATE_AFTER + 3), SurfaceAction::Recreate);
    }

    #[test]
    fn backoff_doubles_caps_and_resets() {
        let t0 = Instant::now();
        let mut b = Backoff::new(Duration::from_millis(50), Duration::from_millis(400));
        assert!(b.ready(t0));
        assert_eq!(b.fail(t0), Duration::from_millis(50));
        assert!(!b.ready(t0));
        assert!(b.ready(t0 + Duration::from_millis(50)));
        assert_eq!(b.remaining(t0 + Duration::from_millis(20)), Duration::from_millis(30));
        assert_eq!(b.fail(t0), Duration::from_millis(100));
        assert_eq!(b.fail(t0), Duration::from_millis(200));
        assert_eq!(b.fail(t0), Duration::from_millis(400));
        assert_eq!(b.fail(t0), Duration::from_millis(400));
        assert_eq!(b.failures(), 5);
        // Huge failure counts don't overflow.
        assert_eq!(b.delay_for(u32::MAX), Duration::from_millis(400));
        b.succeed();
        assert_eq!(b.failures(), 0);
        assert!(b.ready(t0));
        assert_eq!(b.delay_for(0), Duration::ZERO);
    }

    #[test]
    fn reports_count_and_ask_for_a_surface_retry() {
        let before = stats().count(GpuErrorClass::SurfaceConfigure);
        let _ = take_surface_retry();
        report("test", GpuErrorClass::SurfaceConfigure, "In Surface::configure: Failed to wait for GPU to come idle");
        let s = stats();
        assert_eq!(s.count(GpuErrorClass::SurfaceConfigure), before + 1);
        assert!(s.summary().contains("surface configure"));
        assert!(take_surface_retry());
        assert!(!take_surface_retry());
    }

    #[test]
    fn watch_flags() {
        let w = DeviceWatch::default();
        assert!(!w.is_lost());
        w.mark_lost("Unknown: test");
        assert!(w.is_lost());
        assert_eq!(w.reason().as_deref(), Some("Unknown: test"));
        // A device dropped on purpose isn't a loss.
        let w = DeviceWatch::default();
        w.retire();
        w.mark_lost("Destroyed: dropped");
        assert!(!w.is_lost());
    }

    /// On a real device (software Vulkan or any GPU): a validation error goes to the handler
    /// and is counted instead of panicking. Skipped when the machine has no adapter.
    #[test]
    fn real_device_errors_do_not_panic() {
        let Ok(ctx) = crate::open_context(&crate::OpenOptions { backend: Some("vulkan".into()), adapter: Some("llvmpipe".into()) })
            .or_else(|_| crate::open_context(&crate::OpenOptions::default()))
        else {
            eprintln!("no GPU adapter here; skipped");
            return;
        };
        let before = stats().count(GpuErrorClass::Validation);
        // MAP_READ with MAP_WRITE is invalid: wgpu's default handler would panic here.
        let _b = ctx.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("invalid on purpose"),
            size: 16,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        assert!(stats().count(GpuErrorClass::Validation) > before);
        assert!(!ctx.watch.is_lost());
        // Destroying the device fires the lost callback.
        ctx.gpu.device.destroy();
        let _ = ctx.gpu.device.poll(wgpu::PollType::Poll);
        assert!(ctx.watch.is_lost());
    }
}
