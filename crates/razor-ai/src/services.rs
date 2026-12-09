//! Helper-backed jobs the AI tools wait on: voiceovers, footage search, AI masks, subject
//! detection for Auto Reframe, and the Enhance Speech / Isolate Voice renders.
//!
//! These run on the render helper (10.0.0.9), so the tools reach them through the `Services`
//! trait instead of calling the crates directly. `HelperServices` is the real thing (each
//! crate's own job API); the app uses it as is, and tests plug in fakes. A tool calls a service
//! while preparing its edit, outside the project lock, then applies the result inside the AI
//! message's History transaction like any other edit.

use razor_core::{MediaId, Project};
use serde_json::Value as J;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// A subject analysis and, when it was just made, the file to record it under.
pub type Subject = (razor_reframe::SubjectAnalysis, Option<PathBuf>);

/// Jobs the AI tools run on the render helper. Every method blocks until the job is done (or
/// fails) and returns plain values; progress is not reported to Claude.
pub trait Services: Send + Sync {
    /// Speak a script (razor-voice), cached by script and voice. The WAV and its transcript
    /// land in the project cache.
    fn voiceover(&self, project: &Project, req: &razor_voice::VoiceRequest) -> Result<razor_voice::VoiceResult, String>;

    /// Run the `search_footage` tool (razor-search) over the project's media.
    fn search_footage(&self, project: &Project, args: &J) -> Result<J, String>;

    /// Make an AI matte (razor-segment). Returns the finished matte folder.
    fn segment(&self, project: &Project, req: razor_segment::SegmentRequest) -> Result<PathBuf, String>;

    /// Subject analysis of one media file for Auto Reframe (razor-reframe): the finished one
    /// when the project has it, otherwise a detection on the helper. Returns the analysis and,
    /// for a fresh one, the file to record as the media's Subject analysis.
    fn subject(&self, project: &Project, media: MediaId) -> Result<Subject, String>;

    /// Start rendering the AI audio (Enhance Speech, Isolate Voice) the project needs but the
    /// cache doesn't have (razor-enhance). Returns at once with how many jobs were queued; the
    /// engine plays the original until the rendered audio is ready.
    fn render_ai_audio(&self, project: &Project) -> Result<usize, String>;
}

/// The real services: each crate's job API on the render helper.
#[derive(Default)]
pub struct HelperServices {
    search: Mutex<Option<SearchState>>,
    enhance: OnceLock<razor_enhance::Jobs>,
}

struct SearchState {
    root: PathBuf,
    index: razor_search::Index,
    encoder: razor_search::HelperTextEncoder,
}

/// One `HelperServices` for the whole app (the search index and the enhance queue are shared).
pub fn helper() -> Arc<dyn Services> {
    static S: OnceLock<Arc<HelperServices>> = OnceLock::new();
    S.get_or_init(|| Arc::new(HelperServices::default())).clone()
}

const SEARCH_MODEL: &str = "mobileclip2-s0";

impl Services for HelperServices {
    fn voiceover(&self, project: &Project, req: &razor_voice::VoiceRequest) -> Result<razor_voice::VoiceResult, String> {
        let job = razor_voice::Generator::for_project(project).generate(req);
        match job.wait_timeout(Duration::from_secs(15 * 60)) {
            Some(r) => r.map_err(|e| e.to_string()),
            None => {
                job.cancel();
                Err("the voiceover took more than 15 minutes on the render helper; cancelled".into())
            }
        }
    }

    fn search_footage(&self, project: &Project, args: &J) -> Result<J, String> {
        let mut g = self.search.lock().unwrap_or_else(|e| e.into_inner());
        let root = PathBuf::from(&project.settings.cache_dir);
        if g.as_ref().map(|s| s.root != root).unwrap_or(true) {
            *g = Some(SearchState {
                root,
                index: razor_search::Index::for_project(project, SEARCH_MODEL),
                encoder: razor_search::HelperTextEncoder::new(razor_search::HelperConfig::default()),
            });
        }
        let st = g.as_mut().expect("set above");
        // Keep the index in step with the bin (new media, finished transcripts).
        let known: Vec<MediaId> = st.index.entries().iter().map(|e| e.media).collect();
        for m in &project.media {
            // New media, or a transcript that finished since it was added.
            let stale = st.index.entry(m.id).map(|e| e.words.is_empty() && m.analysis_done(razor_core::AnalysisKind::Transcript).is_some()).unwrap_or(true);
            if stale {
                st.index.add_media(m);
            }
        }
        for id in known.iter().filter(|id| project.media(**id).is_none()) {
            st.index.remove_media(*id);
        }
        match razor_search::tool::run(&mut st.index, Some(&mut st.encoder), args) {
            Ok(v) => Ok(v),
            // Helper offline: still answer from transcripts and cached query vectors.
            Err(e) => razor_search::tool::run(&mut st.index, None, args)
                .map(|mut v| {
                    v["note"] = J::String(format!("visual search unavailable ({e}); results are from what is said"));
                    v
                })
                .map_err(|e2| e2.to_string()),
        }
    }

    fn segment(&self, project: &Project, req: razor_segment::SegmentRequest) -> Result<PathBuf, String> {
        let cfg = razor_segment::HelperConfig::detect(&project.settings.cache_dir);
        razor_segment::run_blocking(&cfg, req).map(|r| r.dir).map_err(|e| e.to_string())
    }

    fn subject(&self, project: &Project, media: MediaId) -> Result<Subject, String> {
        if let Some(a) = razor_reframe::analysis_for(project, media) {
            return Ok((a, None));
        }
        let m = project.media(media).ok_or_else(|| format!("no media {media}"))?;
        let req = razor_reframe::DetectRequest::new(&m.path);
        let out = razor_reframe::DetectJob::submit(razor_reframe::HelperConfig::default(), req, &project.settings.cache_dir).wait()?;
        Ok((out.analysis, Some(out.path)))
    }

    fn render_ai_audio(&self, project: &Project) -> Result<usize, String> {
        let cache = Path::new(&project.settings.cache_dir);
        let jobs = self.enhance.get_or_init(|| {
            let cfg = razor_enhance::EnhanceConfig { work_dir: cache.join("ai_audio").join("work"), ..Default::default() };
            razor_enhance::Jobs::new(cfg)
        });
        let specs = razor_enhance::JobSpec::render_missing(project, cache);
        let n = specs.len();
        for s in specs {
            jobs.submit(s);
        }
        Ok(n)
    }
}

/// Caches per-media service results for one tool call (several items of one media share one
/// detection).
pub(crate) fn subjects(
    svc: &dyn Services,
    project: &Project,
    media: impl IntoIterator<Item = MediaId>,
) -> (HashMap<MediaId, Subject>, Vec<String>) {
    let mut out = HashMap::new();
    let mut errors = Vec::new();
    for m in media {
        if out.contains_key(&m) {
            continue;
        }
        match svc.subject(project, m) {
            Ok(a) => {
                out.insert(m, a);
            }
            Err(e) => errors.push(format!("{m}: {e}")),
        }
    }
    (out, errors)
}
