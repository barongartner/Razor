//! Footage search ("what's on screen or said") for the media bin, over razor-search.
//!
//! - One `Index` per open project (in the project's cache folder), built and refreshed off the
//!   UI thread: new media and finished transcripts are added as the project changes.
//! - Queries run on a worker: the query's text embedding comes from the helper's query server
//!   when the helper answers; without it, cached queries still search visually and transcript
//!   matches always work.
//! - Indexing runs one batch at a time on a worker after import (frames go to the render
//!   helper to be embedded). Each batch is a row in the Jobs panel; with the helper away it
//!   fails at once with a Retry.

use super::jobs::{Group, Helper, JobHandle, Jobs, Retry};
use super::task::Task;
use crate::ctx::{AppCtx, Command};
use crate::panels::hooks::Picture;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Rect, RichText, Sense, Stroke, Ui};
use parking_lot::Mutex;
use razor_core::{AnalysisKind, MediaId, MediaItem, MediaKind, Project, Time};
use razor_search::{Hit, Index, Indexer, Progress, SearchOpts, Why};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

pub const MODEL: &str = "mobileclip2-s0";

/// What makes an index entry stale: the file and its finished transcript.
fn signature(m: &MediaItem) -> (String, Option<String>) {
    (m.path.clone(), m.analysis_done(AnalysisKind::Transcript).map(|s| s.to_string()))
}

/// Media whose index entry needs (re)loading, and entries to drop. Pure, for tests.
pub fn diff(known: &HashMap<MediaId, (String, Option<String>)>, p: &Project) -> (Vec<MediaId>, Vec<MediaId>) {
    let mut add = Vec::new();
    for m in &p.media {
        if known.get(&m.id) != Some(&signature(m)) {
            add.push(m.id);
        }
    }
    let gone = known.keys().filter(|id| p.media(**id).is_none()).copied().collect();
    (add, gone)
}

struct Batch {
    items: Vec<MediaItem>,
    job: JobHandle,
}

type QueryResult = Result<(Vec<Hit>, String), String>;

/// The project's search index and the work around it. Lives in `AppCtx::media`.
/// Index changes waiting to be applied (by whichever worker takes the index lock next).
#[derive(Default)]
struct Pending {
    add: Vec<MediaItem>,
    gone: Vec<MediaId>,
}

/// Apply waiting changes. Call with the index locked, before using it.
fn apply_pending(ix: &mut Index, pending: &Mutex<Pending>) {
    let p = std::mem::take(&mut *pending.lock());
    for g in p.gone {
        ix.remove_media(g);
    }
    for m in &p.add {
        ix.add_media(m);
    }
}

pub struct FootageSearch {
    index: Arc<Mutex<Index>>,
    pending: Arc<Mutex<Pending>>,
    cache: PathBuf,
    known: HashMap<MediaId, (String, Option<String>)>,
    rev: u64,
    /// (cache setting, revision, media count) last looked at.
    seen: Option<(String, u64, usize)>,
    encoder: Arc<Mutex<razor_search::HelperTextEncoder>>,
    query: Option<Task<(), QueryResult>>,
    pub hits: Vec<Hit>,
    pub searched: String,
    /// One line under the results: what was searched and how.
    pub note: String,
    pub error: Option<String>,
    queue: Arc<Mutex<VecDeque<Batch>>>,
    worker: Arc<Mutex<bool>>,
    /// Media indexed since the last refresh (the worker adds, `sync` reloads them).
    indexed: Arc<Mutex<Vec<MediaId>>>,
    ctx: Option<egui::Context>,
}

impl Default for FootageSearch {
    fn default() -> Self {
        FootageSearch {
            index: Arc::new(Mutex::new(Index::new(std::env::temp_dir().join("razor-vsearch-none"), MODEL))),
            pending: Default::default(),
            cache: PathBuf::new(),
            known: HashMap::new(),
            rev: u64::MAX,
            seen: None,
            encoder: Arc::new(Mutex::new(razor_search::HelperTextEncoder::new(razor_search::HelperConfig::default()))),
            query: None,
            hits: Vec::new(),
            searched: String::new(),
            note: String::new(),
            error: None,
            queue: Default::default(),
            worker: Default::default(),
            indexed: Default::default(),
            ctx: None,
        }
    }
}

impl FootageSearch {
    /// Once a frame from the shell: follow the project (new project, new media, finished
    /// transcripts, freshly indexed media) and take finished queries.
    pub fn tick(&mut self, p: &Project, ctx: &egui::Context) {
        self.ctx.get_or_insert_with(|| ctx.clone());
        if let Some(q) = &mut self.query {
            if q.poll() {
                match q.take() {
                    Some(Ok((hits, note))) => {
                        self.hits = hits;
                        self.note = note;
                        self.error = None;
                    }
                    Some(Err(e)) => {
                        self.hits.clear();
                        self.error = Some(e);
                    }
                    None => {}
                }
                self.query = None;
            }
        }
        self.sync(p);
    }

    /// Follow the project: a new cache folder starts a new index; new and changed media (a
    /// transcript finished) and freshly indexed media are queued for the index.
    pub fn sync(&mut self, p: &Project) {
        // Cheap test first: nothing to do unless the project (or its cache setting) changed or
        // indexing finished something. `cache_dir` looks at the disk, so not every frame.
        let same = self.seen.as_ref().map(|(c, r, n)| *c == p.settings.cache_dir && *r == p.revision && *n == p.media.len()).unwrap_or(false);
        if same && self.indexed.lock().is_empty() {
            return;
        }
        self.seen = Some((p.settings.cache_dir.clone(), p.revision, p.media.len()));
        let cache = crate::wire::cache_dir(p);
        if cache != self.cache {
            // Another project (or its cache moved): start a new index.
            self.cache = cache.clone();
            self.index = Arc::new(Mutex::new(Index::new(&cache, MODEL)));
            *self.pending.lock() = Pending::default();
            self.known.clear();
            self.hits.clear();
            self.rev = u64::MAX;
        }
        let fresh: Vec<MediaId> = std::mem::take(&mut *self.indexed.lock());
        for id in &fresh {
            self.known.remove(id);
        }
        if p.revision == self.rev && fresh.is_empty() {
            return;
        }
        self.rev = p.revision;
        let (add, gone) = diff(&self.known, p);
        if add.is_empty() && gone.is_empty() {
            return;
        }
        let items: Vec<MediaItem> = add.iter().filter_map(|id| p.media(*id).cloned()).collect();
        for m in &items {
            self.known.insert(m.id, signature(m));
        }
        for g in &gone {
            self.known.remove(g);
        }
        // Loading embeddings reads files: off the UI thread. A query that starts first applies
        // them itself, so it never misses a change made before it.
        {
            let mut p = self.pending.lock();
            p.gone.extend(gone);
            p.add.extend(items);
        }
        let ix = self.index.clone();
        let pending = self.pending.clone();
        let _ = std::thread::Builder::new().name("razor-search-refresh".into()).spawn(move || apply_pending(&mut ix.lock(), &pending));
    }

    pub fn busy(&self) -> bool {
        self.query.is_some()
    }

    /// How much of the library is searchable: (visual, with transcripts, all).
    pub fn coverage(&self) -> Option<(usize, usize, usize)> {
        let ix = self.index.try_lock()?;
        let e = ix.entries();
        Some((e.iter().filter(|x| x.emb.is_some()).count(), e.iter().filter(|x| !x.words.is_empty()).count(), e.len()))
    }

    /// Search. Visual matching needs the query's embedding from the helper unless the query was
    /// searched before; transcript matches never need the helper.
    pub fn run(&mut self, text: &str, helper: &Arc<Helper>, ctx: &egui::Context) {
        let text = text.trim().to_string();
        if text.is_empty() {
            self.hits.clear();
            self.searched.clear();
            self.error = None;
            return;
        }
        if let Some(q) = &self.query {
            q.cancel();
        }
        self.searched = text.clone();
        let ix = self.index.clone();
        let pending = self.pending.clone();
        let enc = self.encoder.clone();
        let helper_up = helper.up() == Some(true);
        let host = helper.current_host();
        self.query = Some(Task::spawn("footage-search", Some(ctx.clone()), move |r| {
            let opts = SearchOpts::default();
            let mut ix = ix.lock();
            apply_pending(&mut ix, &pending);
            if r.cancelled() {
                return Err("cancelled".into());
            }
            let visual_lib = ix.entries().iter().any(|e| e.emb.is_some());
            let cached = ix.prompts().get(&text).is_some();
            let mut note = String::new();
            let hits = if helper_up && visual_lib && !cached {
                let mut e = enc.lock();
                match ix.query(Some(&mut *e as &mut dyn razor_search::TextEncoder), &text, &opts) {
                    Ok(h) => h,
                    Err(err) => {
                        note = format!("Visual search failed on the helper ({err}); showing transcript matches");
                        ix.query(None, &text, &opts).map_err(|e| e.to_string())?
                    }
                }
            } else {
                if visual_lib && !cached && !helper_up {
                    note = format!("Render helper {host} isn't reachable: showing transcript matches only");
                } else if !visual_lib {
                    note = "No footage is indexed for visual search yet: showing transcript matches".into();
                }
                ix.query(None, &text, &opts).map_err(|e| e.to_string())?
            };
            Ok((hits, note))
        }));
    }

    /// Queue indexing for these media (video and stills only). One batch, one Jobs row.
    pub fn queue_index(&mut self, p: &Project, ids: &[MediaId], jobs: &Jobs, helper: &Arc<Helper>) {
        let items: Vec<MediaItem> = ids.iter().filter_map(|id| p.media(*id)).filter(|m| m.info.kind != MediaKind::Audio && !m.offline).cloned().collect();
        if items.is_empty() {
            return;
        }
        let name = if items.len() == 1 { items[0].name.clone() } else { format!("{} clips", items.len()) };
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let job = jobs.add(Group::Search, name, Some(cancel));
        job.on_helper(true);
        job.retry_with(Retry::Index(items.iter().map(|m| m.id).collect()));
        if helper.up() == Some(false) {
            job.fail(format!("render helper {} isn't reachable; transcript search still works", helper.host));
            return;
        }
        self.queue.lock().push_back(Batch { items, job });
        self.start_worker();
    }

    fn start_worker(&self) {
        let mut running = self.worker.lock();
        if *running {
            return;
        }
        *running = true;
        let queue = self.queue.clone();
        let flag = self.worker.clone();
        let indexed = self.indexed.clone();
        let cache = self.cache.clone();
        let ctx = self.ctx.clone();
        let _ = std::thread::Builder::new().name("razor-search-index".into()).spawn(move || {
            loop {
                let next = queue.lock().pop_front();
                let Some(b) = next else { break };
                index_batch(&cache, b, &indexed);
                if let Some(c) = &ctx {
                    c.request_repaint();
                }
            }
            *flag.lock() = false;
        });
    }
}

fn index_batch(cache: &std::path::Path, b: Batch, indexed: &Arc<Mutex<Vec<MediaId>>>) {
    if b.job.is_cancelled() {
        b.job.cancelled();
        return;
    }
    let host = razor_search::helper::helper_host();
    if !super::jobs::reachable(&host, std::time::Duration::from_millis(1500)) {
        b.job.fail(format!("render helper {host} isn't reachable; transcript search still works"));
        return;
    }
    let mut ix = Index::new(cache, MODEL);
    let indexer = Indexer::default();
    let total = b.items.len();
    let mut ok = 0;
    let mut failed = Vec::new();
    for (i, m) in b.items.iter().enumerate() {
        if b.job.is_cancelled() {
            b.job.cancelled();
            indexed.lock().extend(b.items[..i].iter().map(|m| m.id));
            return;
        }
        b.job.progress(i as f32 / total as f32, format!("{} ({} of {total})", m.name, i + 1));
        let job = b.job.clone();
        let name = m.name.clone();
        let r = indexer.run(&mut ix, &[m], &mut |p| match p {
            Progress::WaitingForHelper => job.progress(i as f32 / total as f32, "waiting for the render helper"),
            Progress::Embedding { done, total: t, .. } => {
                let f = (i as f32 + done as f32 / t.max(1) as f32) / total as f32;
                job.progress(f, format!("{name}: embedding {done} of {t} frames"));
            }
            Progress::Extracting { .. } => job.progress(i as f32 / total as f32, format!("{name}: reading frames")),
            _ => {}
        });
        match r {
            Ok(rep) => {
                ok += rep.indexed.len();
                failed.extend(rep.failed.into_iter().map(|(_, e)| e));
            }
            Err(e) => {
                b.job.fail(format!("{}: {e}", m.name));
                indexed.lock().extend(b.items[..i].iter().map(|m| m.id));
                return;
            }
        }
    }
    indexed.lock().extend(b.items.iter().map(|m| m.id));
    if failed.is_empty() {
        b.job.done(format!("{ok} indexed"));
    } else {
        b.job.fail(format!("{ok} indexed, {} failed: {}", failed.len(), failed[0]));
    }
}

// ---- the media bin's search mode ------------------------------------------------------------

/// Per-panel state of the bin's footage search mode.
#[derive(Default)]
pub struct BinSearch {
    pub on: bool,
    /// The query the results are for (the bin's search box drives it).
    last: String,
    selected: Option<usize>,
    /// Enter was pressed in the bin's search box (the bin sets it, the results take it).
    pub enter: bool,
}

impl BinSearch {
    /// Toolbar toggle; the bin's own search box becomes the query.
    pub fn toggle_ui(&mut self, ui: &mut Ui) {
        let label = RichText::new("Footage").size(11.0).color(if self.on { theme::TEXT_ON_ACCENT } else { theme::TEXT_DIM });
        let b = egui::Button::new(label).fill(if self.on { theme::ACCENT } else { theme::BG3 }).corner_radius(4.0);
        if ui.add(b).on_hover_text("Search what's on screen or said in your footage").clicked() {
            self.on = !self.on;
        }
    }

    /// Take a request to search (`Shared::bin_request`): footage mode on, the query in the box.
    pub fn take_request(&mut self, cx: &mut AppCtx, search: &mut String) {
        if let Some(q) = cx.media.bin_request.take() {
            self.on = true;
            *search = q;
            self.enter = true;
        }
    }

    /// The hint for a narrow search box.
    pub fn hint_short(&self) -> &'static str {
        if self.on { "Search footage" } else { "Search" }
    }

    pub fn hint(&self) -> &'static str {
        if self.on { "What's on screen or said (Enter)" } else { "Search name, notes, path" }
    }

    /// The results list, drawn in the bin's list area. `query` is the bin's search text; a
    /// search runs when Enter was pressed in it.
    pub fn results_ui(&mut self, ui: &mut Ui, cx: &mut AppCtx, query: &str) {
        let enter = std::mem::take(&mut self.enter);
        let ctx = ui.ctx().clone();
        cx.media.helper.check(Some(&ctx), false);
        let q = query.trim();
        if enter && !q.is_empty() {
            self.last = q.to_string();
            self.selected = None;
            cx.media.search.sync(&cx.project);
            let helper = cx.media.helper.clone();
            cx.media.search.run(q, &helper, &ctx);
        }
        let s = &cx.media.search;
        // Status line.
        ui.horizontal(|ui| {
            ui.set_min_height(20.0);
            let (txt, col) = if s.busy() {
                (format!("Searching for \"{}\"...", s.searched), theme::TEXT_DIM)
            } else if let Some(e) = &s.error {
                (format!("Search failed: {e}"), super::jobs::STATUS_ERR_TEXT)
            } else if !s.searched.is_empty() {
                (format!("{} for \"{}\"", super::phone::plural(s.hits.len(), "result"), s.searched), theme::TEXT_DIM)
            } else {
                ("Type what you're looking for and press Enter".into(), theme::TEXT_FAINT)
            };
            ui.label(RichText::new(txt).size(11.0).color(col));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some((v, t, n)) = s.coverage() {
                    ui.label(RichText::new(format!("{v} of {n} indexed, {t} with transcripts")).size(10.0).color(theme::TEXT_FAINT));
                }
            });
        });
        if !s.note.is_empty() && !s.busy() {
            ui.label(RichText::new(&s.note).size(11.0).color(super::jobs::STATUS_WARN));
        }
        if s.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if s.hits.is_empty() {
            if !s.searched.is_empty() && !s.busy() && s.error.is_none() {
                super::jobs::empty(ui, "No matches", "Nothing on screen or in the transcripts matches. Try other words, or wait for indexing and transcripts to finish (Window > Jobs).");
            }
            return;
        }
        let hits = s.hits.clone();
        let rate = cx.sequence().settings.rate;
        let mut open: Option<(MediaId, Time)> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 58.0, hits.len(), |ui, range| {
            for i in range {
                let h = &hits[i];
                let w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 58.0), Sense::click());
                let sel = self.selected == Some(i);
                if sel {
                    ui.painter().rect_filled(rect, 0.0, theme::ACCENT_MUTED);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 0.0, theme::BG4);
                }
                // Thumbnail at the hit's best frame.
                let th = Rect::from_min_size(rect.min + vec2(6.0, 5.0), vec2(85.0, 48.0));
                ui.painter().rect_filled(th, 2.0, theme::VIEWER);
                let pic = cx.panels.hooks.frames.as_ref().map(|f| f.picture(h.media, h.best, 170)).unwrap_or(Picture::Unavailable);
                match pic {
                    Picture::Ready { texture, size } => {
                        let a = size[0] as f32 / size[1].max(1) as f32;
                        let fit = if a > th.width() / th.height() { vec2(th.width(), th.width() / a) } else { vec2(th.height() * a, th.height()) };
                        let r = Rect::from_center_size(th.center(), fit);
                        ui.painter().image(texture, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
                    }
                    Picture::Pending => {
                        ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    }
                    Picture::Unavailable => {}
                }
                let x = th.right() + 8.0;
                let p = ui.painter();
                p.text(pos2(x, rect.top() + 12.0), egui::Align2::LEFT_CENTER, &h.name, egui::FontId::proportional(12.0), theme::TEXT);
                let range = format!("{} - {}", h.range.start.timecode(rate), h.range.end.timecode(rate));
                p.text(pos2(x, rect.top() + 28.0), egui::Align2::LEFT_CENTER, range, theme::mono(11.0), theme::TEXT_DIM);
                let why = match h.why {
                    Why::Visual => "on screen",
                    Why::Said => "said",
                    Why::Both => "on screen and said",
                };
                let mut line = format!("{why}, {:.0}%", h.score * 100.0);
                if let Some(t) = &h.text {
                    line.push_str(&format!("  \"{}\"", super::jobs::elide(t, 60)));
                }
                p.text(pos2(x, rect.top() + 44.0), egui::Align2::LEFT_CENTER, line, egui::FontId::proportional(11.0), theme::TEXT_FAINT);
                p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, theme::LINE_SOFT));
                if resp.clicked() {
                    self.selected = Some(i);
                }
                if resp.double_clicked() {
                    open = Some((h.media, h.best));
                }
                resp.on_hover_text("Double-click to open in the source monitor at this moment");
            }
        });
        if let Some((m, t)) = open {
            open_source_at(cx, m, t);
        }
    }
}

/// Show `media` in the source monitor at source time `t`.
pub fn open_source_at(cx: &mut AppCtx, media: MediaId, t: Time) {
    // Setting the source first means the shell's OpenSource keeps this time instead of 0.
    cx.source = Some((media, None, None));
    cx.source_time = t;
    cx.selection.media = vec![media];
    cx.commands.push(Command::OpenSource(media));
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{AnalysisEntry, JobStatus, MediaInfo};

    fn proj() -> (Project, MediaId, MediaId) {
        let mut p = Project::new("t");
        let a = p.import_media("/a.mov", MediaInfo { kind: MediaKind::Video, duration: Time::from_secs(5.0), video: None, audio: vec![], container: String::new(), creation_time: None, timecode: None, file_size: 0 }, None).unwrap();
        let b = p.import_media("/b.mov", MediaInfo { kind: MediaKind::Video, duration: Time::from_secs(5.0), video: None, audio: vec![], container: String::new(), creation_time: None, timecode: None, file_size: 0 }, None).unwrap();
        (p, a, b)
    }

    #[test]
    fn diff_follows_new_media_transcripts_and_removals() {
        let (mut p, a, b) = proj();
        let mut known = HashMap::new();
        let (add, gone) = diff(&known, &p);
        assert_eq!(add, vec![a, b]);
        assert!(gone.is_empty());
        for m in &p.media {
            known.insert(m.id, signature(m));
        }
        assert_eq!(diff(&known, &p), (vec![], vec![]));
        // A transcript finishes for b.
        let m = p.media.iter_mut().find(|m| m.id == b).unwrap();
        m.analysis.insert(AnalysisKind::Transcript, AnalysisEntry { path: "/t.json".into(), status: JobStatus::Done, error: None });
        assert_eq!(diff(&known, &p).0, vec![b]);
        // a is removed.
        p.media.retain(|m| m.id != a);
        assert_eq!(diff(&known, &p).1, vec![a]);
    }

    #[test]
    fn index_with_helper_away_fails_with_retry() {
        let (p, a, _) = proj();
        let jobs = Jobs::default();
        let helper = Helper::new();
        helper.set(false);
        let mut s = FootageSearch::default();
        s.queue_index(&p, &[a], &jobs, &helper);
        let l = jobs.list();
        assert_eq!(l.len(), 1);
        assert!(matches!(l[0].state, super::super::jobs::State::Failed(_)));
        assert_eq!(l[0].retry, Some(Retry::Index(vec![a])));
    }

    #[test]
    fn transcript_search_works_without_the_helper() {
        let dir = std::env::temp_dir().join(format!("razor-search-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let words = dir.join("words.json");
        std::fs::write(&words, r#"{"words":[{"start":1.0,"end":1.4,"text":"touchdown"},{"start":1.4,"end":1.8,"text":"baby"}]}"#).unwrap();
        let (mut p, _, b) = proj();
        p.settings.cache_dir = dir.display().to_string();
        let m = p.media.iter_mut().find(|m| m.id == b).unwrap();
        m.analysis.insert(AnalysisKind::Transcript, AnalysisEntry { path: words.display().to_string(), status: JobStatus::Done, error: None });
        let mut ix = Index::new(&dir, MODEL);
        for m in &p.media {
            ix.add_media(m);
        }
        let hits = ix.query(None, "touchdown", &SearchOpts::default()).unwrap();
        assert!(hits.iter().any(|h| h.media == b && h.why == Why::Said), "{hits:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
