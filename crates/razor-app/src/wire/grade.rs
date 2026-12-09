//! Auto Color and Match Color on a worker thread: `AppFrames` gives razor-color's solvers the
//! clip frames (drawn alone by the offline renderer, so HDR clips are measured after their
//! conversion to SDR, exactly what Basic Correction gets), and `Grader` runs the jobs the Color
//! page and the Color menu start. The Ask AI tools use `AppFrames` through the editor host.

use super::render::Offline;
use crate::panels::hooks::{self, GradeDone, GradeJob, GradeKind};
use parking_lot::Mutex;
use razor_color::auto::{self, FrameSource, Plan, Rgba8};
use razor_core::{ItemId, MediaId, Project, SequenceId, Time};
use razor_gpu::Gpu;
use std::sync::Arc;

/// Width the measured frames are drawn at.
pub const MEASURE_W: u32 = 320;

/// Clip and media frames for the solvers, from the offline renderer.
pub struct AppFrames {
    off: Offline,
}

impl AppFrames {
    pub fn new(gpu: &Gpu, project: Arc<Project>, seq: SequenceId) -> AppFrames {
        AppFrames { off: Offline::new(gpu, project, seq) }
    }
}

impl FrameSource for AppFrames {
    fn clip_frames(&mut self, seq: SequenceId, item: ItemId, times: &[Time], graded: bool) -> Result<Vec<Rgba8>, String> {
        let p = self.off.project.clone();
        self.off.set_project(p, seq);
        let (w, h) = self.off.size_for_width(MEASURE_W);
        times.iter().map(|t| self.off.clip_rgba(item, *t, w, h, graded).map(|data| Rgba8 { width: w, height: h, data }).map_err(|e| format!("{e:#}"))).collect()
    }

    fn media_frames(&mut self, media: MediaId, times: &[Time]) -> Result<Vec<Rgba8>, String> {
        times
            .iter()
            .map(|t| {
                let (w, h, data) = self.off.media_rgba(media, *t, MEASURE_W).map_err(|e| format!("{e:#}"))?;
                Ok(Rgba8 { width: w, height: h, data })
            })
            .collect()
    }
}

/// Run a grade job to the end: measure every clip, collect the plans.
pub fn run(job: &GradeJob, src: &mut dyn FrameSource, progress: &dyn Fn(String)) -> GradeDone {
    let (p, seq) = (&*job.project, job.seq);
    let mut plans: Vec<Plan> = Vec::new();
    let mut failed: Vec<(ItemId, String)> = Vec::new();
    let (label, is_match) = match &job.kind {
        GradeKind::Auto { items, playhead } => {
            for (i, it) in items.iter().enumerate() {
                progress(format!("Auto Color: measuring clip {} of {}", i + 1, items.len()));
                match auto::plan_auto(p, seq, *it, Some(*playhead), src) {
                    Ok(pl) => plans.push(pl),
                    Err(e) => failed.push((*it, e)),
                }
            }
            ("Auto Color".to_string(), false)
        }
        GradeKind::Match { items, reference, all } => {
            progress("Match Color: measuring the reference".into());
            let label = if *all { "Match All Clips" } else { "Match Color" }.to_string();
            match auto::reference_pool(p, seq, reference, src) {
                Ok(rp) => {
                    for (i, it) in items.iter().enumerate() {
                        progress(format!("Match Color: clip {} of {}", i + 1, items.len()));
                        match auto::plan_match(p, seq, *it, &rp, src) {
                            Ok(pl) => plans.push(pl),
                            Err(e) => failed.push((*it, e)),
                        }
                    }
                }
                Err(e) => failed.extend(items.iter().map(|it| (*it, format!("reference: {e}")))),
            }
            (label, true)
        }
    };
    for pl in &plans {
        eprintln!(
            "Razor: {label} {}: {} | black {:.3}->{:.3} median {:.3}->{:.3} white {:.3}->{:.3} cast {:.4}->{:.4} {:?}",
            pl.item,
            pl.summary(),
            pl.before.black,
            pl.after.black,
            pl.before.median,
            pl.after.median,
            pl.before.white,
            pl.after.white,
            pl.before.neutral_chroma,
            pl.after.neutral_chroma,
            pl.notes
        );
    }
    GradeDone { seq, label, is_match, plans, failed }
}

#[derive(Default)]
struct State {
    running: bool,
    progress: Option<String>,
    done: Option<GradeDone>,
}

/// The `Grader` hook: one job at a time on its own thread.
pub struct Grader {
    gpu: Gpu,
    ctx: eframe::egui::Context,
    state: Arc<Mutex<State>>,
}

impl Grader {
    pub fn new(gpu: &Gpu, ctx: eframe::egui::Context) -> Grader {
        Grader { gpu: gpu.clone(), ctx, state: Arc::default() }
    }
}

impl hooks::Grader for Grader {
    fn start(&self, job: GradeJob) -> bool {
        {
            let mut st = self.state.lock();
            if st.running {
                return false;
            }
            st.running = true;
            st.progress = Some("Measuring...".into());
        }
        let (gpu, ctx, state) = (self.gpu.clone(), self.ctx.clone(), self.state.clone());
        let spawned = std::thread::Builder::new().name("razor-grade".into()).spawn(move || {
            let mut src = AppFrames::new(&gpu, job.project.clone(), job.seq);
            let st2 = state.clone();
            let c2 = ctx.clone();
            let done = run(&job, &mut src, &move |m| {
                st2.lock().progress = Some(m);
                c2.request_repaint();
            });
            let mut st = state.lock();
            st.running = false;
            st.progress = None;
            st.done = Some(done);
            ctx.request_repaint();
        });
        if spawned.is_err() {
            let mut st = self.state.lock();
            st.running = false;
            st.progress = None;
            return false;
        }
        true
    }

    fn poll(&self) -> Option<GradeDone> {
        self.state.lock().done.take()
    }

    fn progress(&self) -> Option<String> {
        let st = self.state.lock();
        if st.running { st.progress.clone().or_else(|| Some("Measuring...".into())) } else { None }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shrink_keeps_aspect_and_averages() {
        let px: Vec<u8> = (0..16 * 8).flat_map(|i| [if i % 2 == 0 { 0 } else { 200 }, 100, 50, 255]).collect();
        let (w, h, out) = crate::wire::render::shrink_rgba(&px, 16, 8, 8);
        assert_eq!((w, h), (8, 4));
        assert_eq!(out.len(), 8 * 4 * 4);
        assert_eq!(&out[0..4], &[100, 100, 50, 255]);
    }
}
