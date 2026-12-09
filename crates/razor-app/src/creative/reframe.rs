//! Auto Reframe: Sequence > Auto Reframe makes a copy of the sequence at 9:16, 1:1 or 4:5 with
//! every clip following its subject; Clip > Auto Reframe follows the subject of the selected
//! clip on the current canvas. Subject detection runs on the render helper, one file at a time;
//! the camera solve is instant and lands as one undo step.

use super::ui::{self as cui, dim, faint, small};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use crate::theme;
use eframe::egui::{self, Ui, vec2};
use razor_core::*;
use razor_reframe::{Aspect, DetectJob, DetectRequest, ReframeOptions};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Sequence,
    Clip,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Preset {
    Default,
    Sports,
    TalkingHead,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Default, Preset::Sports, Preset::TalkingHead];
    pub fn label(self) -> &'static str {
        match self {
            Preset::Default => "Default",
            Preset::Sports => "Sports",
            Preset::TalkingHead => "Talking head",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Preset::Default => "Follows the main person with smooth pans; the group when a shot is crowded.",
            Preset::Sports => "Follows the group of players with quicker pans and a tight zone.",
            Preset::TalkingHead => "A locked-off camera that only moves when the speaker leaves the frame.",
        }
    }
    pub fn options(self) -> ReframeOptions {
        match self {
            Preset::Default => ReframeOptions::default(),
            Preset::Sports => ReframeOptions::sports(),
            Preset::TalkingHead => ReframeOptions::talking_head(),
        }
    }
}

pub const ASPECTS: [(Aspect, &str); 3] = [(Aspect::VERTICAL, "9:16 Vertical"), (Aspect::SQUARE, "1:1 Square"), (Aspect::PORTRAIT, "4:5 Portrait")];

/// Media a reframe of `target` needs detection for (no subject analysis yet), with its file.
pub fn needs_detection(p: &Project, seq: SequenceId, items: &[ItemId]) -> Vec<(MediaId, PathBuf)> {
    let Some(s) = p.sequence(seq) else { return Vec::new() };
    let mut out: Vec<(MediaId, PathBuf)> = Vec::new();
    for it in s.video_tracks.iter().flat_map(|t| t.items.iter()) {
        if !items.is_empty() && !items.contains(&it.id) {
            continue;
        }
        let ItemKind::Media { media, stream: Stream::Video, .. } = it.kind else { continue };
        if out.iter().any(|(m, _)| *m == media) || razor_reframe::analysis_for(p, media).is_some() {
            continue;
        }
        let Some(m) = p.media(media) else { continue };
        if m.offline || !m.info.has_video() || m.info.duration >= Time::MAX {
            continue;
        }
        out.push((media, PathBuf::from(&m.path)));
    }
    out
}

fn helper_config() -> razor_reframe::HelperConfig {
    let mut c = razor_reframe::HelperConfig::default();
    if std::env::var_os("RAZOR_HELPER_HOST").is_none() {
        c.host = super::helper::status().0;
    }
    c
}

pub struct Run {
    pub target: Target,
    pub seq: SequenceId,
    pub item: Option<ItemId>,
    pub aspect: Aspect,
    pub preset: Preset,
    queue: Vec<(MediaId, PathBuf)>,
    current: Option<(MediaId, String, DetectJob)>,
    pub total: usize,
    pub done: usize,
    pub errors: Vec<String>,
}

#[derive(Default)]
pub struct State {
    pub run: Option<Run>,
    pub last: Option<Result<String, String>>,
    /// Set by the menus: open the panel on this target.
    pub target: Option<Target>,
}

impl State {
    /// Screenshot mode: 9:16, default camera.
    pub fn start_for_script(&mut self, p: &Project, seq: SequenceId, target: Target, item: Option<ItemId>) {
        self.target = Some(target);
        self.start(p, seq, target, item, Aspect::VERTICAL, Preset::Default);
    }
    fn start(&mut self, cx_p: &Project, seq: SequenceId, target: Target, item: Option<ItemId>, aspect: Aspect, preset: Preset) {
        let items: Vec<ItemId> = item.into_iter().collect();
        let queue = needs_detection(cx_p, seq, &items);
        let total = queue.len();
        self.last = None;
        self.run = Some(Run { target, seq, item, aspect, preset, queue, current: None, total, done: 0, errors: Vec::new() });
    }
}

/// Drive detection jobs and apply when they're all done. Called every frame.
pub fn tick(cx: &mut AppCtx, ctx: &egui::Context) {
    let cache = crate::wire::cache_dir(&cx.project).join("Reframe");
    let Some(run) = cx.panels.creative.reframe.run.as_mut() else { return };
    ctx.request_repaint_after(Duration::from_millis(200));
    if let Some((media, name, job)) = &run.current {
        if !job.finished() {
            return;
        }
        let media = *media;
        let name = name.clone();
        let res = job.result();
        run.current = None;
        run.done += 1;
        match res {
            Some(Ok(out)) => {
                // Cache bookkeeping like analysis: outside undo.
                razor_reframe::record_analysis(&mut cx.project, media, &out.path);
            }
            Some(Err(e)) => run.errors.push(format!("{name}: {e}")),
            None => {}
        }
    }
    let run = cx.panels.creative.reframe.run.as_mut().expect("still running");
    if let Some((media, path)) = run.queue.first().cloned() {
        run.queue.remove(0);
        let name = cx.project.media(media).map(|m| m.name.clone()).unwrap_or_default();
        let _ = std::fs::create_dir_all(&cache);
        let job = DetectJob::submit(helper_config(), DetectRequest::new(path), cache.clone());
        run.current = Some((media, name, job));
        return;
    }
    let run = cx.panels.creative.reframe.run.take().expect("still running");
    let opts = run.preset.options();
    let result = match run.target {
        Target::Sequence => {
            let label = format!("Auto Reframe Sequence ({})", run.aspect.label());
            let r = cx.edit(&label, |p| razor_reframe::reframe_sequence(p, run.seq, run.aspect, &opts, &|p, m| razor_reframe::analysis_for(p, m)));
            match r {
                Some(out) => {
                    cx.seq = out.sequence;
                    cx.project.active_sequence = Some(out.sequence);
                    cx.selection = Default::default();
                    let mut msg = format!("New sequence at {}: {} clips follow their subject", run.aspect.label(), out.reframed.len());
                    if !out.centered.is_empty() {
                        msg.push_str(&format!(", {} centered ({})", out.centered.len(), out.centered.iter().map(|c| c.1.as_str()).collect::<Vec<_>>().join("; ")));
                    }
                    Ok(msg)
                }
                None => Err("Auto Reframe failed (see the status bar)".to_string()),
            }
        }
        Target::Clip => {
            let item = run.item.unwrap_or(ItemId(0));
            let media = cx.project.sequence(run.seq).and_then(|s| s.item(item)).and_then(|i| i.media());
            match media.and_then(|m| razor_reframe::analysis_for(&cx.project, m)) {
                Some(a) => match cx.edit("Auto Reframe", |p| razor_reframe::reframe_item(p, run.seq, item, &a, &opts)) {
                    Some(rep) => {
                        cx.highlight.push(item);
                        Ok(format!("{} shots, {} position keys, subject seen {:.0}% of the time", rep.shots, rep.position_keys, rep.coverage * 100.0))
                    }
                    None => Err("Auto Reframe failed (see the status bar)".to_string()),
                },
                None => Err(format!("No subject detection for this clip{}", run.errors.first().map(|e| format!(": {e}")).unwrap_or_default())),
            }
        }
    };
    let mut result = result;
    if let (Ok(m), false) = (&mut result, run.errors.is_empty()) {
        m.push_str(&format!(". Detection failed for {} files: {}", run.errors.len(), run.errors.join("; ")));
    }
    let (Ok(m) | Err(m)) = &result;
    cx.status(m.clone());
    cx.panels.creative.reframe.last = Some(result);
}

pub struct ReframePanel {
    target: Target,
    aspect: usize,
    preset: Preset,
}

impl Default for ReframePanel {
    fn default() -> Self {
        ReframePanel { target: Target::Sequence, aspect: 0, preset: Preset::Default }
    }
}

impl Panel for ReframePanel {
    fn title(&self) -> &str {
        super::REFRAME
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        if let Some(t) = cx.panels.creative.reframe.target.take() {
            self.target = t;
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.draw(ui, cx));
    }
}

impl ReframePanel {
    fn draw(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        let s = cx.sequence();
        let clip = cx.selection.items.iter().find_map(|id| s.item(*id)).filter(|i| matches!(i.kind, ItemKind::Media { stream: Stream::Video, .. }));
        egui::Grid::new("reframe-grid").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
            ui.label(dim("Reframe"));
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.target, Target::Sequence, small("Whole sequence (new copy)"));
                ui.radio_value(&mut self.target, Target::Clip, small("Selected clip"));
            });
            ui.end_row();
            if self.target == Target::Sequence {
                ui.label(dim("Canvas"));
                ui.horizontal(|ui| {
                    for (i, (a, l)) in ASPECTS.iter().enumerate() {
                        let (w, h) = a.canvas(&s.settings);
                        if ui.selectable_label(self.aspect == i, small(*l)).on_hover_text(format!("{w} x {h}")).clicked() {
                            self.aspect = i;
                        }
                    }
                });
                ui.end_row();
            }
            ui.label(dim("Camera"));
            ui.horizontal(|ui| {
                for p in Preset::ALL {
                    ui.radio_value(&mut self.preset, p, small(p.label()));
                }
            });
            ui.end_row();
        });
        ui.label(faint(self.preset.hint()));
        ui.add_space(4.0);
        let aspect = ASPECTS[self.aspect.min(ASPECTS.len() - 1)].0;
        let ok = match self.target {
            Target::Sequence => {
                let n = s.video_tracks.iter().flat_map(|t| t.items.iter()).filter(|i| matches!(i.kind, ItemKind::Media { stream: Stream::Video, .. })).count();
                let (w, h) = aspect.canvas(&s.settings);
                ui.label(small(format!("{} at {} x {}, {} video clips", s.name, w, h, n)).color(theme::TEXT));
                n > 0
            }
            Target::Clip => match clip {
                Some(c) => {
                    ui.label(small(format!("{} on the {} x {} canvas", c.name, s.settings.width, s.settings.height)).color(theme::TEXT));
                    let src = c.media().and_then(|m| cx.project.media(m)).and_then(|m| m.info.display_size());
                    if let Some((w, h)) = src {
                        let same = (w as f64 / h as f64 - s.settings.width as f64 / s.settings.height as f64).abs() < 0.01;
                        if same {
                            ui.label(faint("The clip already has the canvas's shape: change the canvas (Sequence > Canvas) first, or reframe the whole sequence."));
                        }
                    }
                    true
                }
                None => {
                    ui.label(dim("Select a video clip on the timeline."));
                    false
                }
            },
        };
        let items: Vec<ItemId> = if self.target == Target::Clip { clip.map(|c| vec![c.id]).unwrap_or_default() } else { Vec::new() };
        let need = needs_detection(&cx.project, cx.seq, &items);
        if !need.is_empty() {
            ui.label(faint(format!("{} file{} subject detection on the helper first (once per file).", need.len(), if need.len() == 1 { " needs" } else { "s need" })));
        }
        cui::helper_line(ui);
        let busy = cx.panels.creative.reframe.run.is_some();
        if cui::primary(ui, "Auto Reframe", ok && !busy).clicked() {
            let (seq, item, preset) = (cx.seq, clip.map(|c| c.id), self.preset);
            let target = self.target;
            let project = cx.project.clone();
            cx.panels.creative.reframe.start(&project, seq, target, item, aspect, preset);
        }
        let st = &mut cx.panels.creative.reframe;
        if let Some(run) = &st.run {
            let (label, frac, detail) = match &run.current {
                Some((_, name, job)) => {
                    let p = job.progress();
                    let k = (run.done as f64 + p.fraction) / run.total.max(1) as f64;
                    (format!("Detecting {} ({}/{})", name, run.done + 1, run.total), k as f32, p.message)
                }
                None => ("Solving the camera".to_string(), 1.0, String::new()),
            };
            let mut cancel = false;
            if cui::job_row(ui, &label, frac, &detail, true) {
                cancel = true;
            }
            if cancel {
                if let Some((_, _, j)) = &run.current {
                    j.cancel();
                }
                st.run = None;
                st.last = Some(Err("Cancelled".into()));
            }
        }
        match &st.last {
            Some(Ok(m)) => cui::note(ui, theme::OK, |ui| {
                ui.label(small(m).color(theme::TEXT));
            }),
            Some(Err(e)) => cui::error(ui, e),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::ops::PlaceMode;

    #[test]
    fn detection_list_skips_audio_and_dupes() {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let mut info = MediaInfo::audio_file(Time::from_secs(10.0), 48000, 2, "aac", "mp4", 10);
        info.video = Some(VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, codec: "h264".into(), ..Default::default() });
        info.kind = MediaKind::Video;
        let m = p.import_media("/tmp/a.mp4", info, None).unwrap();
        let (v1, a1) = { let s = p.sequence(seq).unwrap(); (s.video_tracks[0].id, s.audio_tracks[0].id) };
        p.add_clip(seq, m, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, m, None, Time::from_secs(10.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
        let need = needs_detection(&p, seq, &[]);
        assert_eq!(need.len(), 1);
        assert_eq!(need[0].0, m);
        assert_eq!(Preset::TalkingHead.options().mode, razor_reframe::CameraMode::Tripod);
    }
}
