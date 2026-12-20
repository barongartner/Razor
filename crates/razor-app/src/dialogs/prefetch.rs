//! The import window's quick-preview workers: two background threads making small previews
//! (`razor_import::preview`) of the iCloud clips on screen. The clip clicked last goes first,
//! then the clips on screen top to bottom, then a couple of dozen below them, so scrolling finds
//! them ready. Clips already on disk play as they are and get no preview. They pause while an
//! import copies and stop when the window closes.
//!
//! Two, because iCloud for Windows can stall on one clip for Windows' whole 60 s deadline (or
//! fail it outright when Apple's server doesn't have the original yet, as with clips shot an
//! hour ago) while the next clip comes in at once.

use eframe::egui;
use razor_import::preview::{PreviewCache, CACHE_CAP};
use razor_import::{cloud, CancelToken};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How many clips below the last one on screen get a preview ahead of time.
const AHEAD: usize = 24;
/// Previews made at once.
const WORKERS: usize = 2;
/// Download retries for a clip someone clicked, and for one made ahead of time.
const CLICKED_RETRIES: usize = 3;
const AHEAD_RETRIES: usize = 1;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// The preview file, ready to play.
    Ready(PathBuf),
    Making,
    Failed(String),
    /// Not started (or on disk already, so it needs none).
    Queued,
}

#[derive(Default)]
struct State {
    /// Every video in the grid, in grid order.
    order: Vec<PathBuf>,
    /// The videos on screen, top to bottom.
    visible: Vec<PathBuf>,
    /// Clicked: next.
    bump: Option<PathBuf>,
    ready: HashMap<PathBuf, PathBuf>,
    failed: HashMap<PathBuf, String>,
    /// On disk already: it plays as it is.
    skip: HashSet<PathBuf>,
    /// The previews being made, oldest first, each with what cancels it (a click on another
    /// clip when every worker is busy, or the window closing).
    current: Vec<(PathBuf, CancelToken)>,
    paused: bool,
    stop: bool,
}

pub struct Prefetch {
    cache: Arc<PreviewCache>,
    shared: Arc<(Mutex<State>, Condvar)>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Prefetch {
    pub fn start(cache: PreviewCache, ctx: egui::Context) -> Prefetch {
        let cache = Arc::new(cache);
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        cache.trim(CACHE_CAP);
        let threads = (0..WORKERS)
            .filter_map(|i| {
                let (c2, s2, ctx) = (cache.clone(), shared.clone(), ctx.clone());
                std::thread::Builder::new().name(format!("import-previews-{i}")).spawn(move || work(&c2, &s2, &ctx)).ok()
            })
            .collect();
        Prefetch { cache, shared, threads }
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let (m, cv) = &*self.shared;
        let r = f(&mut m.lock().unwrap_or_else(|e| e.into_inner()));
        cv.notify_all();
        r
    }

    pub fn set_order(&self, order: Vec<PathBuf>) {
        self.with(|s| {
            if s.order != order {
                s.order = order;
            }
        });
    }

    pub fn set_visible(&self, visible: Vec<PathBuf>) {
        self.with(|s| {
            if s.visible != visible {
                s.visible = visible;
            }
        });
    }

    /// Make this clip's preview next (again, if it failed before). With every worker busy on
    /// other clips, the newest of those is dropped to make room; it comes round again later.
    pub fn bump(&self, file: PathBuf) {
        self.with(|s| {
            let running = s.current.iter().any(|(c, _)| *c == file);
            if !running
                && s.current.len() >= WORKERS
                && let Some((_, j)) = s.current.last()
            {
                j.cancel();
            }
            s.failed.remove(&file);
            s.bump = Some(file);
        });
    }

    pub fn pause(&self, paused: bool) {
        self.with(|s| s.paused = paused);
    }

    pub fn status(&self, file: &Path) -> Status {
        self.with(|s| {
            if let Some(p) = s.ready.get(file) {
                Status::Ready(p.clone())
            } else if let Some(e) = s.failed.get(file) {
                Status::Failed(e.clone())
            } else if s.current.iter().any(|(c, _)| c == file) {
                Status::Making
            } else {
                Status::Queued
            }
        })
    }

    /// The clips whose previews are being made now.
    pub fn making(&self) -> Vec<PathBuf> {
        self.with(|s| s.current.iter().map(|(c, _)| c.clone()).collect())
    }

    /// A preview made before (another time the window was open), straight from the cache.
    pub fn cached(&self, file: &Path) -> Option<PathBuf> {
        self.cache.cached(file)
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        self.with(|s| {
            s.stop = true;
            for (_, j) in &s.current {
                j.cancel();
            }
        });
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// The next clip to make a preview of: the clicked one, then the ones on screen, then the next
/// few below them.
fn pick(s: &State) -> Option<PathBuf> {
    let todo = |p: &PathBuf| !s.ready.contains_key(p) && !s.failed.contains_key(p) && !s.skip.contains(p) && !s.current.iter().any(|(c, _)| c == p);
    if let Some(b) = s.bump.as_ref().filter(|b| todo(b)) {
        return Some(b.clone());
    }
    if let Some(v) = s.visible.iter().find(|p| todo(p)) {
        return Some(v.clone());
    }
    let last = s.visible.last().and_then(|l| s.order.iter().position(|p| p == l))?;
    s.order.iter().skip(last + 1).take(AHEAD).find(|p| todo(p)).cloned()
}

fn work(cache: &PreviewCache, shared: &(Mutex<State>, Condvar), ctx: &egui::Context) {
    let (m, cv) = shared;
    loop {
        let (file, job, clicked) = {
            let mut s = m.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if s.stop {
                    return;
                }
                if !s.paused
                    && let Some(p) = pick(&s)
                {
                    let job = CancelToken::new();
                    let clicked = s.bump.as_ref() == Some(&p);
                    s.current.push((p.clone(), job.clone()));
                    break (p, job, clicked);
                }
                s = cv.wait_timeout(s, Duration::from_millis(500)).unwrap_or_else(|e| e.into_inner()).0;
            }
        };
        let t = std::time::Instant::now();
        let retries = if clicked { CLICKED_RETRIES } else { AHEAD_RETRIES };
        // A clip already on disk plays as it is, unless a preview was made before.
        let result = if cloud::is_cloud_only(&file) || cache.cached(&file).is_some() { Some(cache.make(&file, &job, retries)) } else { None };
        let mut s = m.lock().unwrap_or_else(|e| e.into_inner());
        s.current.retain(|(c, _)| *c != file);
        if s.bump.as_ref() == Some(&file) && !job.is_cancelled() {
            s.bump = None;
        }
        match result {
            None => {
                s.skip.insert(file);
            }
            Some(Ok(p)) => {
                eprintln!("import preview: {} in {:.1} s", file.display(), t.elapsed().as_secs_f64());
                s.ready.insert(file, p);
            }
            // Dropped for a click on another clip: it comes round again.
            Some(Err(e)) if razor_import::hash::is_cancelled(&e) => {}
            Some(Err(e)) => {
                eprintln!("import preview: {} failed: {e:#}", file.display());
                s.failed.insert(file, format!("{e:#}"));
            }
        }
        drop(s);
        cv.notify_all();
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn the_clicked_clip_goes_first_then_the_screen_then_below_it() {
        let mut s = State { order: (0..40).map(|i| p(&format!("{i}.MOV"))).collect(), ..Default::default() };
        assert_eq!(pick(&s), None, "nothing on screen yet");
        s.visible = vec![p("10.MOV"), p("11.MOV")];
        assert_eq!(pick(&s), Some(p("10.MOV")));
        s.ready.insert(p("10.MOV"), p("a.mp4"));
        s.skip.insert(p("11.MOV"));
        assert_eq!(pick(&s), Some(p("12.MOV")), "then below the screen");
        s.bump = Some(p("3.MOV"));
        assert_eq!(pick(&s), Some(p("3.MOV")), "a click goes first, even off screen");
        s.current.push((p("3.MOV"), CancelToken::new()));
        assert_eq!(pick(&s), Some(p("12.MOV")), "the other worker takes the next one");
        s.current.clear();
        s.bump = None;
        for i in 12..40 {
            s.ready.insert(p(&format!("{i}.MOV")), p("x.mp4"));
        }
        s.ready.remove(&p("36.MOV"));
        assert_eq!(pick(&s), None, "only 24 ahead: 36 is too far below");
    }
}
