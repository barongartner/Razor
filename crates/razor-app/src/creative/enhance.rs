//! Enhance Speech and Isolate Voice (razor-enhance): when a clip gets one of those effects (or
//! its quality changes) the missing audio blocks are rendered on the render helper; the
//! Inspector shows the state in the effect's header; the runtime's audio provider swaps the
//! rendered audio in as it lands (see razor-runtime's `MediaAudio::read_segment`). After an
//! import, new audio is tagged dialogue / music / effects / ambience and the roles are stored in
//! one undo step.

use super::ui::faint;
use crate::ctx::AppCtx;
use crate::theme;
use eframe::egui::{self, Ui};
use razor_core::*;
use razor_enhance::{EnhanceConfig, JobId, JobOutput, JobSpec, Jobs, TagBackend};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// What a clip's AI audio is doing, for its effect header.
#[derive(Clone, Debug, PartialEq)]
pub enum AiState {
    Ready,
    Rendering { fraction: f32, stage: String },
    /// Waiting to be rendered (helper busy or down, or not submitted yet).
    Missing { blocks: usize },
    Failed(String),
}

pub struct RenderJob {
    pub id: JobId,
    pub media: MediaId,
    pub effect_kind: &'static str,
}

pub struct State {
    jobs: Option<Jobs>,
    cache: Option<PathBuf>,
    pub render: Vec<RenderJob>,
    pub tag: Vec<JobId>,
    /// Revision the render plan was last checked at.
    planned_rev: u64,
    planned_at: Option<Instant>,
    /// (media, effect kind) -> missing block count, from the last plan.
    missing: HashMap<(MediaId, &'static str), usize>,
    /// (media, effect kind) -> last error; no automatic resubmit until Retry or a minute passes.
    failed: HashMap<(MediaId, &'static str), (String, Instant)>,
    /// Tell the audio provider to drop its cached blocks.
    pub reset_audio: bool,
    /// Roles that came back during an open transaction (a drag, an Ask AI turn): stored once
    /// it closes, so they never join someone else's undo step.
    tag_later: Vec<(MediaId, Option<AudioRole>)>,
}

impl Default for State {
    fn default() -> Self {
        State { jobs: None, cache: None, render: Vec::new(), tag: Vec::new(), planned_rev: u64::MAX, planned_at: None, missing: HashMap::new(), failed: HashMap::new(), reset_audio: false, tag_later: Vec::new() }
    }
}

fn kind_of(effect_id: &str) -> Option<&'static str> {
    razor_enhance::AiKind::from_effect_id(effect_id).map(|k| k.effect_id())
}

impl State {
    fn jobs(&mut self, cache: &std::path::Path) -> &Jobs {
        if self.jobs.is_none() || self.cache.as_deref() != Some(cache) {
            let mut cfg = EnhanceConfig { work_dir: cache.join("ai_audio").join("work"), ..Default::default() };
            if std::env::var_os("RAZOR_HELPER_HOST").is_none() {
                cfg.helper.host = super::helper::status().0;
            }
            self.jobs = Some(Jobs::new(cfg));
            self.cache = Some(cache.to_path_buf());
        }
        self.jobs.as_ref().unwrap()
    }

    /// State for one clip's AI effect (read by the Inspector).
    pub fn state(&self, media: MediaId, effect_id: &str) -> AiState {
        let Some(k) = kind_of(effect_id) else { return AiState::Ready };
        if let Some(r) = self.render.iter().find(|r| r.media == media && r.effect_kind == k) {
            if let Some(p) = self.jobs.as_ref().and_then(|j| j.progress(r.id)) {
                return AiState::Rendering { fraction: p.fraction, stage: p.stage };
            }
        }
        if let Some((e, _)) = self.failed.get(&(media, k)) {
            return AiState::Failed(e.clone());
        }
        match self.missing.get(&(media, k)) {
            Some(n) if *n > 0 => AiState::Missing { blocks: *n },
            _ => AiState::Ready,
        }
    }

    pub fn retry(&mut self, media: MediaId, effect_id: &str) {
        if let Some(k) = kind_of(effect_id) {
            self.failed.remove(&(media, k));
            self.planned_rev = u64::MAX;
        }
    }
}

fn has_ai(p: &Project) -> bool {
    p.sequences.iter().any(|s| s.tracks().any(|t| t.items.iter().any(|i| i.effects.iter().any(|e| razor_enhance::substitute::is_ai_effect(&e.kind)))))
}

/// Submit renders for missing AI audio and collect finished jobs. Called every frame.
pub fn tick(cx: &mut AppCtx, ctx: &egui::Context) {
    let cache = crate::wire::cache_dir(&cx.project);
    let rev = cx.project.revision;
    let st = &mut cx.panels.creative.enhance;

    // Finished renders.
    let mut changed = false;
    if let Some(jobs) = &st.jobs {
        let mut i = 0;
        while i < st.render.len() {
            let r = &st.render[i];
            match jobs.result(r.id) {
                Some(res) => {
                    if let Err(e) = res {
                        if e != "cancelled" {
                            st.failed.insert((r.media, r.effect_kind), (e, Instant::now()));
                        }
                    }
                    st.render.remove(i);
                    changed = true;
                }
                None => i += 1,
            }
        }
    }
    if changed {
        st.reset_audio = true;
        st.planned_rev = u64::MAX;
    }

    // Tagging results, stored without an undo step (see below).
    let mut roles: Vec<(MediaId, Option<AudioRole>)> = std::mem::take(&mut st.tag_later);
    if let Some(jobs) = &st.jobs {
        st.tag.retain(|id| match jobs.result(*id) {
            Some(Ok(JobOutput::TaggedMany { results, .. })) => {
                roles.extend(results.into_iter().map(|r| (r.media, r.role)));
                false
            }
            Some(Ok(JobOutput::Tagged { .. })) | Some(Ok(JobOutput::Rendered { .. })) | Some(Err(_)) => false,
            None => true,
        });
    }
    if !st.render.is_empty() || !st.tag.is_empty() {
        ctx.request_repaint_after(Duration::from_millis(300));
    }

    // Plan again when the project changed (an AI effect was added, its quality changed, a clip
    // was trimmed into new audio), and every few seconds while renders run.
    let due = st.planned_rev != rev || (!st.render.is_empty() && st.planned_at.map(|t| t.elapsed() > Duration::from_secs(3)).unwrap_or(true));
    if due {
        st.planned_rev = rev;
        st.planned_at = Some(Instant::now());
        st.missing.clear();
        if has_ai(&cx.project) {
            let needs = razor_enhance::plan(&cx.project, &cache);
            for n in &needs {
                *st.missing.entry((n.media, n.recipe.kind.effect_id())).or_default() += n.missing.len();
            }
            // A minute after a failure, try again on its own.
            st.failed.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(60));
            // Renders only go out while the helper answers; meanwhile the original plays.
            let helper_down = super::helper::status().1 == super::helper::HelperState::Down;
            let specs: Vec<JobSpec> = needs.iter().filter_map(|n| JobSpec::render(&cx.project, n, &cache)).collect();
            for spec in specs {
                let k = match &spec.kind {
                    razor_enhance::JobKind::Render(r) => r.kind.effect_id(),
                    _ => continue,
                };
                let busy = st.render.iter().any(|r| r.media == spec.media && r.effect_kind == k);
                if busy || helper_down || st.failed.contains_key(&(spec.media, k)) {
                    continue;
                }
                let media = spec.media;
                let id = st.jobs(&cache).submit(spec);
                st.render.push(RenderJob { id, media, effect_kind: k });
            }
        }
    }

    if !roles.is_empty() {
        // Analysis bookkeeping, not an edit: no undo step. As one, it sat on top of the import,
        // so the first Ctrl+Z after an import silently undid the tags instead of the import.
        // History notices the change and bridges it (razor-core history.rs).
        store_roles(cx, roles);
    }
}

/// Store tagging results as analysis bookkeeping (no undo step), or later when a transaction
/// is open.
fn store_roles(cx: &mut AppCtx, roles: Vec<(MediaId, Option<AudioRole>)>) {
    if cx.history.in_transaction() {
        cx.panels.creative.enhance.tag_later = roles;
        return;
    }
    // Media deleted (or an import undone) while tagging ran: skip it, keep the rest.
    let roles: Vec<_> = roles.into_iter().filter(|(m, _)| cx.project.media(*m).is_some()).collect();
    if roles.is_empty() {
        return;
    }
    let msg = tag_message(&roles);
    if cx.project.set_audio_roles(&roles).is_ok() {
        cx.project.revision += 1;
        cx.status(msg);
    }
}

/// "Tagged 3 audio clips: 2 Ambience, 1 Music", naming only the roles found (it used to list
/// all four whatever the result, which read as if every clip had every role).
fn tag_message(roles: &[(MediaId, Option<AudioRole>)]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for r in roles.iter().filter_map(|r| r.1.as_ref()) {
        let l = r.label();
        match counts.iter_mut().find(|c| c.0 == l) {
            Some(c) => c.1 += 1,
            None => counts.push((l, 1)),
        }
    }
    let n: usize = counts.iter().map(|c| c.1).sum();
    if n == 0 {
        return format!("Imported audio left untagged ({} clip{}: no clear dialogue, music, effects or ambience)", roles.len(), if roles.len() == 1 { "" } else { "s" });
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let list: Vec<String> = counts.iter().map(|(l, c)| format!("{c} {l}")).collect();
    format!("Tagged {n} audio clip{}: {}", if n == 1 { "" } else { "s" }, list.join(", "))
}

/// After an import: tag the new audio in one helper run (the heuristic here when the helper is
/// down).
pub fn on_import(cx: &mut AppCtx, ids: &[MediaId]) {
    let streams: Vec<(MediaId, u32)> = ids
        .iter()
        .filter_map(|id| cx.project.media(*id))
        .filter(|m| m.audio_role.is_none())
        .filter_map(|m| m.info.audio.first().map(|a| (m.id, a.stream_index)))
        .collect();
    if streams.is_empty() {
        return;
    }
    let cache = crate::wire::cache_dir(&cx.project);
    let Some(spec) = JobSpec::tag_many(&cx.project, &streams, TagBackend::Auto, &cache) else { return };
    let st = &mut cx.panels.creative.enhance;
    let id = st.jobs(&cache).submit(spec);
    st.tag.push(id);
}

/// The status line under an Enhance Speech / Isolate Voice effect header. Returns true when
/// Retry was clicked.
pub fn effect_status(ui: &mut Ui, cx: &AppCtx, item: &Item, e: &EffectInstance) -> bool {
    if !razor_enhance::substitute::is_ai_effect(&e.kind) {
        return false;
    }
    // Only the first enabled AI effect plays (they don't stack).
    if razor_enhance::substitute::source_stage(&item.effects).map(|f| f.id != e.id).unwrap_or(false) && e.enabled {
        ui.label(faint("Not playing: only the first AI audio effect on a clip is used.").color(theme::DANGER));
        return false;
    }
    let Some(media) = item.media() else { return false };
    let mut retry = false;
    ui.horizontal(|ui| {
        let (txt, color) = match cx.panels.creative.enhance.state(media, &e.kind) {
            AiState::Ready => ("Rendered on the helper: playing the processed audio".to_string(), theme::OK),
            AiState::Rendering { fraction, stage } => (format!("Rendering on the helper {:.0}%: {stage}. The original plays until it's done.", fraction * 100.0), egui::Color32::from_rgb(0x6F, 0xA8, 0xFF)),
            AiState::Missing { blocks } => {
                let why = if super::helper::status().1 == super::helper::HelperState::Down { "the render helper is offline" } else { "queued" };
                (format!("Waiting to render {blocks} block{} ({why}). The original plays meanwhile.", if blocks == 1 { "" } else { "s" }), egui::Color32::from_rgb(0xE8, 0xD1, 0x3A))
            }
            AiState::Failed(err) => {
                retry = ui.small_button("Retry").clicked();
                (format!("Render failed: {err}"), theme::DANGER)
            }
        };
        let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 12.0), egui::Sense::hover());
        ui.painter().circle_filled(r.center(), 3.0, color);
        ui.label(faint(txt));
    });
    retry
}

#[cfg(test)]
mod tag_message_tests {
    use super::*;

    #[test]
    fn names_only_the_roles_found() {
        let mut p = Project::new("t");
        let (a, b, c): (MediaId, MediaId, MediaId) = (p.alloc(), p.alloc(), p.alloc());
        let roles = vec![(a, Some(AudioRole::ambience())), (b, Some(AudioRole::music())), (c, Some(AudioRole::ambience()))];
        assert_eq!(tag_message(&roles), "Tagged 3 audio clips: 2 Ambience, 1 Music");
        assert_eq!(tag_message(&[(a, Some(AudioRole::music()))]), "Tagged 1 audio clip: 1 Music");
        assert!(tag_message(&[(a, None)]).starts_with("Imported audio left untagged (1 clip"));
    }

    #[test]
    fn tags_are_no_undo_step_so_undo_takes_back_the_import() {
        let mut cx = AppCtx::new(Project::new("t"));
        let m = cx.edit("Import", |p| {
            let id: MediaId = p.alloc();
            let info = MediaInfo { kind: MediaKind::Audio, duration: Time::from_secs(10.0), video: None, audio: vec![], container: "wav".into(), creation_time: None, timecode: None, file_size: 0 };
            p.media.push(MediaItem { id, path: "crowd.wav".into(), name: "crowd".into(), bin: None, info, proxy: None, label: Label::None, rating: Rating::None, notes: String::new(), analysis: Default::default(), offline: false, markers: vec![], audio_role: None });
            Ok(id)
        });
        let m = m.unwrap();
        store_roles(&mut cx, vec![(m, Some(AudioRole::ambience()))]);
        assert_eq!(cx.history.undo_label(), Some("Import"));
        assert_eq!(cx.project.media(m).unwrap().audio_role, Some(AudioRole::ambience()));
        // During a drag or an Ask AI turn the roles wait for the transaction to close.
        cx.history.begin("Drag", &cx.project);
        store_roles(&mut cx, vec![(m, Some(AudioRole::music()))]);
        assert_eq!(cx.panels.creative.enhance.tag_later.len(), 1);
        assert_eq!(cx.project.media(m).unwrap().audio_role, Some(AudioRole::ambience()));
        cx.history.abort(&mut cx.project);
        // Undo takes back the import itself; a role for media that's gone is skipped.
        assert!(cx.history.undo(&mut cx.project));
        assert!(cx.project.media(m).is_none());
        store_roles(&mut cx, vec![(m, Some(AudioRole::music()))]);
        assert!(cx.project.media.is_empty());
    }
}
