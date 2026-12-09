//! The one GPU render thread. It owns the `Compositor`; engines (program and source monitor)
//! send it jobs through cloned `RenderHandle`s and get results back on their own channels.
//! Playback jobs go ahead of render-preview jobs.

use crate::{Compositor, DecodedFrame, FrameSet};
use crossbeam_channel::{Receiver, Sender, select, unbounded};
use razor_core::FrameGraph;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub enum RenderJob<F> {
    /// A sequence frame through the compositor.
    Graph { graph: FrameGraph, frames: FrameSet<F>, scale: f32 },
    /// One decoded frame fitted to a size (source monitor, render-preview playback).
    Single { frame: Option<DecodedFrame<F>>, width: u32, height: u32 },
}

pub struct RenderRequest<F, O> {
    pub tag: u64,
    pub job: RenderJob<F>,
    pub reply: Sender<RenderDone<O>>,
}

pub struct RenderDone<O> {
    pub tag: u64,
    pub result: Result<O, String>,
    /// Time the compositor took.
    pub took: Duration,
}

/// Sends jobs to the render thread. Cheap to clone; the thread exits when the last one drops.
pub struct RenderHandle<F, O> {
    high: Sender<RenderRequest<F, O>>,
    low: Sender<RenderRequest<F, O>>,
}

impl<F, O> Clone for RenderHandle<F, O> {
    fn clone(&self) -> Self {
        RenderHandle { high: self.high.clone(), low: self.low.clone() }
    }
}

impl<F, O> RenderHandle<F, O> {
    /// Queue a job. `background` jobs (render previews) wait behind playback jobs.
    pub fn submit(&self, req: RenderRequest<F, O>, background: bool) -> bool {
        let tx = if background { &self.low } else { &self.high };
        tx.send(req).is_ok()
    }
}

/// The receiving end, for running jobs yourself (tests, a headless exporter).
pub struct RenderQueue<F, O> {
    high: Receiver<RenderRequest<F, O>>,
    low: Receiver<RenderRequest<F, O>>,
}

impl<F, O> RenderQueue<F, O> {
    pub fn channel() -> (RenderHandle<F, O>, RenderQueue<F, O>) {
        let (ht, hr) = unbounded();
        let (lt, lr) = unbounded();
        (RenderHandle { high: ht, low: lt }, RenderQueue { high: hr, low: lr })
    }

    /// Next job, playback first. Blocks; None once every handle is gone.
    pub fn recv(&self) -> Option<RenderRequest<F, O>> {
        if let Ok(r) = self.high.try_recv() {
            return Some(r);
        }
        select! {
            recv(self.high) -> r => r.ok().or_else(|| self.low.recv().ok()),
            recv(self.low) -> r => r.ok().or_else(|| self.high.recv().ok()),
        }
    }

    pub fn try_recv(&self) -> Option<RenderRequest<F, O>> {
        self.high.try_recv().or_else(|_| self.low.try_recv()).ok()
    }
}

/// Run one job on a compositor, turning errors and panics into `Err` so one bad frame never
/// takes the render thread down.
pub fn run_job<C: Compositor>(c: &mut C, job: RenderJob<C::Input>) -> Result<C::Output, String> {
    let r = catch_unwind(AssertUnwindSafe(|| match &job {
        RenderJob::Graph { graph, frames, scale } => c.render(graph, frames, *scale),
        RenderJob::Single { frame, width, height } => c.render_single(frame.as_ref(), *width, *height),
    }));
    match r {
        Ok(Ok(o)) => Ok(o),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(_) => Err("compositor panicked".into()),
    }
}

pub struct RenderThread<F, O> {
    handle: RenderHandle<F, O>,
    _join: JoinHandle<()>,
}

impl<F: Send + 'static, O: Send + 'static> RenderThread<F, O> {
    /// Start the render thread. The compositor moves onto it and lives there.
    pub fn spawn<C: Compositor<Input = F, Output = O>>(mut compositor: C) -> RenderThread<F, O> {
        let (handle, queue) = RenderQueue::channel();
        let join = std::thread::Builder::new()
            .name("razor-render".into())
            .spawn(move || {
                while let Some(req) = queue.recv() {
                    let t0 = Instant::now();
                    let result = run_job(&mut compositor, req.job);
                    let _ = req.reply.send(RenderDone { tag: req.tag, result, took: t0.elapsed() });
                }
            })
            .expect("spawn render thread");
        RenderThread { handle, _join: join }
    }

    pub fn handle(&self) -> RenderHandle<F, O> {
        self.handle.clone()
    }
}
