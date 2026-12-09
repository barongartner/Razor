//! Timing helpers for speed tests: warm-up then timed runs with percentiles, frame-time
//! tracking for UI and playback, process RAM and CPU sampling, and a JSON report. The targets
//! and how each one gets measured are in `BENCH.md`.
//!
//! ```ignore
//! use razor_testkit::bench::{Bench, Report, Target, Metric};
//! let stats = Bench::new("resolve_frame").warmup(5).iters(200).run(|| resolve(&p, seq, t));
//! let mut r = Report::new("graph");
//! r.add(stats).expect(Target::new("resolve_frame", Metric::P95, 2.0));
//! r.write_default().unwrap();
//! assert!(r.passed(), "{}", r.summary());
//! ```

use serde::{Deserialize, Serialize};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Where reports go unless told otherwise: `$RAZOR_BENCH_DIR`, else `F:\Space\Razor\Bench` on
/// Windows and `~/razor/bench` elsewhere.
pub fn default_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RAZOR_BENCH_DIR") {
        return PathBuf::from(d);
    }
    if cfg!(windows) {
        PathBuf::from(r"F:\Space\Razor\Bench")
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        home.join("razor").join("bench")
    }
}

/// Time one call.
pub fn time<T>(f: impl FnOnce() -> T) -> (T, Duration) {
    let t = Instant::now();
    let v = f();
    (v, t.elapsed())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// A repeated measurement: `warmup` untimed runs, then up to `iters` timed runs (stopping early
/// once `max_time` is used up, after at least 3 samples).
#[derive(Clone, Debug)]
pub struct Bench {
    pub name: String,
    pub warmup: usize,
    pub iters: usize,
    pub max_time: Option<Duration>,
}

impl Bench {
    pub fn new(name: impl Into<String>) -> Bench {
        Bench { name: name.into(), warmup: 3, iters: 30, max_time: None }
    }
    pub fn warmup(mut self, n: usize) -> Bench {
        self.warmup = n;
        self
    }
    pub fn iters(mut self, n: usize) -> Bench {
        self.iters = n.max(1);
        self
    }
    pub fn max_time(mut self, d: Duration) -> Bench {
        self.max_time = Some(d);
        self
    }

    pub fn run<T>(&self, mut f: impl FnMut() -> T) -> Stats {
        self.run_with_setup(|| (), |_| f())
    }

    /// `setup` runs before every call and isn't timed (fresh state for each sample).
    pub fn run_with_setup<S, T>(&self, mut setup: impl FnMut() -> S, mut f: impl FnMut(S) -> T) -> Stats {
        for _ in 0..self.warmup {
            let s = setup();
            black_box(f(black_box(s)));
        }
        let start = Instant::now();
        let mut samples = Vec::with_capacity(self.iters);
        for _ in 0..self.iters {
            let s = setup();
            let t = Instant::now();
            black_box(f(black_box(s)));
            samples.push(t.elapsed());
            if let Some(m) = self.max_time {
                if samples.len() >= 3 && start.elapsed() > m {
                    break;
                }
            }
        }
        Stats::from_durations(&self.name, &samples)
    }
}

/// Summary of samples in milliseconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub name: String,
    pub n: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub median: f64,
    pub p90: f64,
    pub p95: f64,
    pub p99: f64,
    pub stddev: f64,
    pub total: f64,
    /// Every sample, in run order.
    pub samples: Vec<f64>,
}

impl Stats {
    pub fn from_durations(name: &str, d: &[Duration]) -> Stats {
        Stats::from_ms(name, d.iter().map(|d| ms(*d)).collect())
    }

    /// From samples already in milliseconds.
    pub fn from_ms(name: &str, samples: Vec<f64>) -> Stats {
        let n = samples.len();
        let mut sorted = samples.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let total: f64 = samples.iter().sum();
        let mean = if n > 0 { total / n as f64 } else { 0.0 };
        let var = if n > 1 { samples.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64 } else { 0.0 };
        Stats {
            name: name.to_string(),
            n,
            min: sorted.first().copied().unwrap_or(0.0),
            max: sorted.last().copied().unwrap_or(0.0),
            mean,
            median: percentile(&sorted, 50.0),
            p90: percentile(&sorted, 90.0),
            p95: percentile(&sorted, 95.0),
            p99: percentile(&sorted, 99.0),
            stddev: var.sqrt(),
            total,
            samples,
        }
    }

    pub fn metric(&self, m: Metric) -> f64 {
        match m {
            Metric::Min => self.min,
            Metric::Max => self.max,
            Metric::Mean => self.mean,
            Metric::Median => self.median,
            Metric::P90 => self.p90,
            Metric::P95 => self.p95,
            Metric::P99 => self.p99,
        }
    }

    pub fn line(&self) -> String {
        format!(
            "{:<32} n={:<5} min {:>8.3}  med {:>8.3}  p95 {:>8.3}  p99 {:>8.3}  max {:>8.3} ms",
            self.name, self.n, self.min, self.median, self.p95, self.p99, self.max
        )
    }
}

/// Percentile of sorted samples, linear between neighbours.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    match sorted.len() {
        0 => 0.0,
        1 => sorted[0],
        n => {
            let r = (p / 100.0).clamp(0.0, 1.0) * (n - 1) as f64;
            let (lo, hi) = (r.floor() as usize, r.ceil() as usize);
            sorted[lo] + (sorted[hi] - sorted[lo]) * (r - lo as f64)
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Min,
    Max,
    Mean,
    Median,
    P90,
    P95,
    P99,
}

/// A limit a measurement must stay under (or over, for `at_least`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Target {
    /// Name of the `Stats` (or report value) it applies to.
    pub name: String,
    /// Which statistic; ignored for plain values.
    pub metric: Metric,
    pub limit: f64,
    pub unit: String,
    /// True when the value must be at least `limit` (frame rates).
    #[serde(default)]
    pub at_least: bool,
}

impl Target {
    /// `metric` of the named stats must be at most `limit_ms`.
    pub fn new(name: impl Into<String>, metric: Metric, limit_ms: f64) -> Target {
        Target { name: name.into(), metric, limit: limit_ms, unit: "ms".into(), at_least: false }
    }
    /// A plain report value must be at most `limit`.
    pub fn value_max(name: impl Into<String>, limit: f64, unit: &str) -> Target {
        Target { name: name.into(), metric: Metric::Max, limit, unit: unit.into(), at_least: false }
    }
    /// A plain report value must be at least `limit`.
    pub fn value_min(name: impl Into<String>, limit: f64, unit: &str) -> Target {
        Target { name: name.into(), metric: Metric::Min, limit, unit: unit.into(), at_least: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub target: Target,
    pub value: Option<f64>,
    pub passed: bool,
}

/// A named number that isn't a timing (MB of RAM, CPU %, fps).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Measure {
    pub name: String,
    pub value: f64,
    pub unit: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub host: String,
    pub os: String,
    pub arch: String,
    pub threads: usize,
    pub debug_build: bool,
}

impl Machine {
    pub fn here() -> Machine {
        let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| {
            std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_default()
        });
        Machine {
            host,
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
            debug_build: cfg!(debug_assertions),
        }
    }
}

/// Everything one bench run measured, plus pass/fail against targets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub suite: String,
    /// Seconds since the Unix epoch when the report was made.
    pub unix_time: u64,
    pub machine: Machine,
    pub stats: Vec<Stats>,
    pub values: Vec<Measure>,
    pub checks: Vec<Check>,
    #[serde(default)]
    pub notes: Vec<String>,
}

impl Report {
    pub fn new(suite: impl Into<String>) -> Report {
        Report {
            suite: suite.into(),
            unix_time: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            machine: Machine::here(),
            stats: Vec::new(),
            values: Vec::new(),
            checks: Vec::new(),
            notes: Vec::new(),
        }
    }
    pub fn add(&mut self, s: Stats) -> &mut Report {
        self.stats.push(s);
        self
    }
    pub fn value(&mut self, name: impl Into<String>, value: f64, unit: &str) -> &mut Report {
        self.values.push(Measure { name: name.into(), value, unit: unit.into() });
        self
    }
    pub fn note(&mut self, n: impl Into<String>) -> &mut Report {
        self.notes.push(n.into());
        self
    }
    /// Check a target against what's been added so far (stats first, then values).
    pub fn expect(&mut self, t: Target) -> &mut Report {
        let value = self
            .stats
            .iter()
            .find(|s| s.name == t.name)
            .map(|s| s.metric(t.metric))
            .or_else(|| self.values.iter().find(|v| v.name == t.name).map(|v| v.value));
        let passed = match value {
            Some(v) if t.at_least => v >= t.limit,
            Some(v) => v <= t.limit,
            None => false,
        };
        self.checks.push(Check { target: t, value, passed });
        self
    }
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|c| c.passed)
    }
    pub fn summary(&self) -> String {
        let mut s = format!("{} on {} ({}{})\n", self.suite, self.machine.host, self.machine.os, if self.machine.debug_build { ", debug build" } else { "" });
        for st in &self.stats {
            s += &st.line();
            s.push('\n');
        }
        for v in &self.values {
            s += &format!("{:<32} {:.3} {}\n", v.name, v.value, v.unit);
        }
        for c in &self.checks {
            let op = if c.target.at_least { ">=" } else { "<=" };
            let val = c.value.map(|v| format!("{v:.3}")).unwrap_or_else(|| "missing".into());
            s += &format!(
                "{} {} {:?} {val} {op} {} {}\n",
                if c.passed { "PASS" } else { "FAIL" },
                c.target.name,
                c.target.metric,
                c.target.limit,
                c.target.unit
            );
        }
        s
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("report serializes")
    }
    /// Write `<dir>/<suite> <unix time>.json` and return the path.
    pub fn write(&self, dir: &Path) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{} {}.json", self.suite, self.unix_time));
        std::fs::write(&path, self.to_json())?;
        Ok(path)
    }
    pub fn write_default(&self) -> std::io::Result<PathBuf> {
        self.write(&default_dir())
    }
}

/// Frame-to-frame intervals of a UI or playback loop: call `tick()` once per presented frame.
#[derive(Clone, Debug)]
pub struct FrameTimes {
    pub target_fps: f64,
    last: Option<Instant>,
    intervals: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameSummary {
    pub frames: usize,
    pub seconds: f64,
    pub fps: f64,
    /// Intervals longer than 1.5 frame periods (a frame shown twice or later).
    pub dropped: usize,
    pub dropped_percent: f64,
    pub interval: Stats,
}

impl FrameTimes {
    pub fn new(target_fps: f64) -> FrameTimes {
        FrameTimes { target_fps, last: None, intervals: Vec::new() }
    }
    pub fn tick(&mut self) {
        let now = Instant::now();
        if let Some(l) = self.last {
            self.intervals.push(ms(now - l));
        }
        self.last = Some(now);
    }
    /// Add an interval measured elsewhere (from present timestamps in a log).
    pub fn push_ms(&mut self, interval_ms: f64) {
        self.intervals.push(interval_ms);
    }
    pub fn summary(&self, name: &str) -> FrameSummary {
        let budget = 1000.0 / self.target_fps;
        let seconds: f64 = self.intervals.iter().sum::<f64>() / 1000.0;
        let dropped = self.intervals.iter().filter(|i| **i > budget * 1.5).count();
        let n = self.intervals.len();
        FrameSummary {
            frames: n,
            seconds,
            fps: if seconds > 0.0 { n as f64 / seconds } else { 0.0 },
            dropped,
            dropped_percent: if n > 0 { dropped as f64 * 100.0 / n as f64 } else { 0.0 },
            interval: Stats::from_ms(name, self.intervals.clone()),
        }
    }
}

/// Memory and CPU time of a process.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcStats {
    /// Resident set (working set on Windows), bytes.
    pub rss: u64,
    pub peak_rss: u64,
    /// Private (commit) bytes on Windows; 0 where unknown.
    pub private: u64,
    /// User plus kernel CPU time, seconds.
    pub cpu_seconds: f64,
}

impl ProcStats {
    pub fn rss_mb(&self) -> f64 {
        self.rss as f64 / 1_048_576.0
    }
    pub fn peak_mb(&self) -> f64 {
        self.peak_rss as f64 / 1_048_576.0
    }
}

/// This process.
pub fn proc_stats() -> Option<ProcStats> {
    imp::stats(None)
}

/// Another process by id (Razor.exe launched by a bench harness).
pub fn proc_stats_of(pid: u32) -> Option<ProcStats> {
    imp::stats(Some(pid))
}

/// Average CPU use of a process over a window, in percent of one core (100 = one core busy).
/// Start it, wait (or play, or idle), then read `percent()`.
pub struct CpuMeter {
    pid: Option<u32>,
    wall: Instant,
    cpu: f64,
}

impl CpuMeter {
    pub fn start(pid: Option<u32>) -> Option<CpuMeter> {
        let s = imp::stats(pid)?;
        Some(CpuMeter { pid, wall: Instant::now(), cpu: s.cpu_seconds })
    }
    pub fn percent(&self) -> Option<f64> {
        let s = imp::stats(self.pid)?;
        let wall = self.wall.elapsed().as_secs_f64();
        (wall > 0.0).then(|| (s.cpu_seconds - self.cpu) * 100.0 / wall)
    }
    /// Percent of the whole machine (all threads).
    pub fn percent_of_machine(&self) -> Option<f64> {
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
        self.percent().map(|p| p / threads)
    }
}

/// One line of the app's bench event log (JSON lines, see BENCH.md): `t_ms` since process
/// start, an event name, optional data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub t_ms: f64,
    pub event: String,
    #[serde(default)]
    pub data: serde_json::Value,
}

/// Read a bench event log. Bad lines are skipped.
pub fn read_events(path: &Path) -> std::io::Result<Vec<Event>> {
    let s = std::fs::read_to_string(path)?;
    Ok(s.lines().filter_map(|l| serde_json::from_str(l.trim()).ok()).collect())
}

/// Time from each `from` event to the next `to` event (scrub request to frame shown), in ms.
pub fn pair_latencies(events: &[Event], from: &str, to: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let mut pending: Option<f64> = None;
    for e in events {
        if e.event == from {
            pending = Some(e.t_ms);
        } else if e.event == to {
            if let Some(t0) = pending.take() {
                out.push(e.t_ms - t0);
            }
        }
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::ProcStats;
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    #[allow(non_snake_case)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
        PrivateUsage: usize,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    struct FileTime {
        lo: u32,
        hi: u32,
    }

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_VM_READ: u32 = 0x0010;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
        fn K32GetProcessMemoryInfo(h: *mut c_void, counters: *mut ProcessMemoryCountersEx, cb: u32) -> i32;
        fn GetProcessTimes(h: *mut c_void, created: *mut FileTime, exited: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    }

    fn secs(f: FileTime) -> f64 {
        (((f.hi as u64) << 32) | f.lo as u64) as f64 / 1e7
    }

    pub fn stats(pid: Option<u32>) -> Option<ProcStats> {
        // SAFETY: plain Win32 calls with owned out-structs; the handle from OpenProcess is
        // closed before returning, and the pseudo handle needs no closing.
        unsafe {
            let (h, owned) = match pid {
                None => (GetCurrentProcess(), false),
                Some(p) => {
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, p);
                    if h.is_null() {
                        return None;
                    }
                    (h, true)
                }
            };
            let mut m = ProcessMemoryCountersEx { cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32, ..Default::default() };
            let ok_m = K32GetProcessMemoryInfo(h, &mut m, m.cb) != 0;
            let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
            let ok_t = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
            if owned {
                CloseHandle(h);
            }
            if !ok_m && !ok_t {
                return None;
            }
            Some(ProcStats {
                rss: m.WorkingSetSize as u64,
                peak_rss: m.PeakWorkingSetSize as u64,
                private: m.PrivateUsage as u64,
                cpu_seconds: if ok_t { secs(k) + secs(u) } else { 0.0 },
            })
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::ProcStats;

    pub fn stats(pid: Option<u32>) -> Option<ProcStats> {
        let dir = match pid {
            Some(p) => format!("/proc/{p}"),
            None => "/proc/self".to_string(),
        };
        let status = std::fs::read_to_string(format!("{dir}/status")).ok()?;
        let kb = |key: &str| -> u64 {
            status
                .lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                * 1024
        };
        let stat = std::fs::read_to_string(format!("{dir}/stat")).ok()?;
        // Fields after the ")" that ends the command name: utime is 14th, stime 15th overall.
        let rest = stat.rsplit_once(')')?.1;
        let f: Vec<&str> = rest.split_whitespace().collect();
        let ticks = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        let hz = 100.0; // USER_HZ on Linux
        Some(ProcStats { rss: kb("VmRSS:"), peak_rss: kb("VmHWM:"), private: 0, cpu_seconds: (ticks(11) + ticks(12)) / hz })
    }
}
