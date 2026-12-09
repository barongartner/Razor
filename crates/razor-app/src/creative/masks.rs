//! AI masks in the Inspector: "Select Person" (Robust Video Matting, no clicks) and "Select
//! Object" (click include / exclude points on the program monitor, MobileSAM tracks it through
//! the clip). The model runs on the render helper; the finished matte goes onto the chosen
//! effect's mask as one undo step. Refine (feather, grow / shrink, smoothness, invert) is baked
//! into the matte files, so changing it renders the matte again.

use super::ui::{self as cui, dim, faint, small};
use crate::ctx::AppCtx;
use crate::monitors::overlay::{self, Xform};
use crate::theme;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use razor_core::registry::{self, EffectKind};
use razor_core::*;
use razor_segment::{SegmentJob, SegmentRequest};

/// Clicks being collected for an object mask.
#[derive(Clone, Debug, PartialEq)]
pub struct Picking {
    pub item: ItemId,
    pub effect: EffectId,
    /// Item-local time of the frame the clicks are on.
    pub at: Time,
    pub points: Vec<MattePoint>,
}

pub struct Running {
    pub item: ItemId,
    pub effect: EffectId,
    /// Some: re-render this shape (new refine); None: add a new shape.
    pub shape: Option<usize>,
    pub kind: MatteKind,
    pub prompt: MattePrompt,
    pub refine: MatteRefine,
    pub job: SegmentJob,
    pub seq: SequenceId,
}

#[derive(Default)]
pub struct State {
    pub picking: Option<Picking>,
    pub running: Vec<Running>,
    pub last_error: Option<String>,
    /// Refine values being edited, per (effect, shape).
    refine: std::collections::HashMap<(EffectId, usize), MatteRefine>,
}

/// Effects on a video item that can carry a mask, with the default pick (the last one added).
pub fn mask_targets(item: &Item) -> Vec<(EffectId, &'static str)> {
    item.effects
        .iter()
        .filter_map(|e| registry::get(&e.kind).filter(|d| d.kind == EffectKind::Video).map(|d| (e.id, d.name)))
        .collect()
}

fn config(p: &Project) -> razor_segment::HelperConfig {
    let mut c = razor_segment::HelperConfig::detect(crate::wire::cache_dir(p));
    if std::env::var_os("RAZOR_HELPER_HOST").is_none() {
        c.host = super::helper::status().0;
    }
    c
}

/// Start a matte job. Errors (offline media, not a video clip) come back at once.
#[allow(clippy::too_many_arguments)]
pub fn submit(cx: &mut AppCtx, item: ItemId, effect: EffectId, kind: MatteKind, clicks: Option<(Time, Vec<MattePoint>)>, refine: MatteRefine, shape: Option<usize>) {
    let seq = cx.seq;
    let req = SegmentRequest::for_item(&cx.project, seq, item, kind, clicks.map(|(t, pts)| (t, pts, None)), refine.clone());
    let st = &mut cx.panels.creative.masks;
    match req {
        Ok(req) => {
            let job = razor_segment::submit(&config(&cx.project), req.clone());
            st.last_error = None;
            st.running.push(Running { item, effect, shape, kind, prompt: req.prompt, refine: req.refine, job, seq });
        }
        Err(e) => st.last_error = Some(e.to_string()),
    }
}

/// Re-render an existing AI mask shape with a new refine (same prompt).
pub fn rerefine(cx: &mut AppCtx, item: ItemId, effect: EffectId, shape: usize, refine: MatteRefine) {
    let Some(sh) = cx.sequence().item(item).and_then(|i| i.effects.iter().find(|e| e.id == effect)).and_then(|e| e.mask.as_ref()).and_then(|m| m.shapes.get(shape)).cloned() else { return };
    let Some(prompt) = sh.matte_prompt.clone() else { return };
    match SegmentRequest::new(&cx.project, prompt, refine) {
        Ok(req) => {
            let job = razor_segment::submit(&config(&cx.project), req.clone());
            let seq = cx.seq;
            cx.panels.creative.masks.running.push(Running { item, effect, shape: Some(shape), kind: req.prompt.kind, prompt: req.prompt, refine: req.refine, job, seq });
        }
        Err(e) => cx.panels.creative.masks.last_error = Some(e.to_string()),
    }
}

/// Finished jobs land on their effect. Called every frame.
pub fn tick(cx: &mut AppCtx, ctx: &egui::Context) {
    if cx.panels.creative.masks.running.is_empty() {
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(200));
    let mut i = 0;
    while i < cx.panels.creative.masks.running.len() {
        if !cx.panels.creative.masks.running[i].job.is_finished() {
            i += 1;
            continue;
        }
        let r = cx.panels.creative.masks.running.remove(i);
        match r.job.wait() {
            Ok(done) => {
                let dir = done.dir_string();
                let label = match (r.shape, r.kind) {
                    (Some(_), _) => "Refine AI Mask",
                    (None, MatteKind::Person) => "Select Person",
                    (None, MatteKind::Object) => "Select Object",
                };
                let (seq, item, effect, prompt, refine) = (r.seq, r.item, r.effect, r.prompt.clone(), r.refine.clone());
                let ok = match r.shape {
                    Some(shape) => cx.edit(label, |p| p.set_matte_mask(seq, item, effect, shape, &dir, Some(prompt), refine)).is_some(),
                    None => cx.edit(label, |p| p.add_matte_mask(seq, item, effect, &dir, prompt, refine, MaskMode::Add).map(|_| ())).is_some(),
                };
                if ok {
                    cx.highlight.push(item);
                    cx.status(format!("{label}: {} frames{}", done.matte.len(), if done.cached { " (from the cache)" } else { "" }));
                }
            }
            Err(e) => {
                let msg = e.to_string();
                if msg != "cancelled" {
                    cx.status(format!("AI mask: {msg}"));
                }
                cx.panels.creative.masks.last_error = Some(msg);
            }
        }
    }
}

/// Normalized upright media point under frame point `p`, given the item's corners in the frame
/// (top-left, top-right, bottom-right, bottom-left). None outside the picture.
pub fn frame_to_media(q: &[[f64; 2]; 4], p: [f64; 2]) -> Option<[f64; 2]> {
    let e1 = [q[1][0] - q[0][0], q[1][1] - q[0][1]];
    let e2 = [q[3][0] - q[0][0], q[3][1] - q[0][1]];
    let d = [p[0] - q[0][0], p[1] - q[0][1]];
    let l1 = e1[0] * e1[0] + e1[1] * e1[1];
    let l2 = e2[0] * e2[0] + e2[1] * e2[1];
    if l1 <= 0.0 || l2 <= 0.0 {
        return None;
    }
    let u = (d[0] * e1[0] + d[1] * e1[1]) / l1;
    let v = (d[0] * e2[0] + d[1] * e2[1]) / l2;
    ((0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v)).then_some([u, v])
}

pub fn media_to_frame(q: &[[f64; 2]; 4], uv: [f64; 2]) -> [f64; 2] {
    [q[0][0] + uv[0] * (q[1][0] - q[0][0]) + uv[1] * (q[3][0] - q[0][0]), q[0][1] + uv[0] * (q[1][1] - q[0][1]) + uv[1] * (q[3][1] - q[0][1])]
}

/// The item's corners in frame pixels from its transform at item-local `local`.
fn corners(cx: &AppCtx, item: &Item, local: Time) -> Option<[[f64; 2]; 4]> {
    let s = cx.sequence();
    let frame = [s.settings.width as f64, s.settings.height as f64];
    let e = item.effect("razor.transform")?;
    let f = |n: &str, d: f64| e.get(n, local).map(|v| v.f()).unwrap_or(d);
    let v2 = |n: &str, d: [f64; 2]| e.get(n, local).map(|v| v.as_vec2()).unwrap_or(d);
    let x = Xform {
        fit: e.get("fit", local).map(|v| v.as_str().to_string()).unwrap_or_else(|| "fit".into()),
        position: v2("position", [0.5, 0.5]),
        scale: f("scale", 100.0),
        scale_x: f("scale_x", 100.0),
        scale_y: f("scale_y", 100.0),
        rotation: f("rotation", 0.0),
        anchor: v2("anchor", [0.5, 0.5]),
    };
    let media = item.media().and_then(|m| cx.project.media(m)).and_then(|m| m.info.display_size()).map(|(w, h)| [w as f64, h as f64]).unwrap_or(frame);
    Some(overlay::corners(&x, media, frame))
}

/// Program monitor overlay while picking object points. Returns true when it took the monitor
/// (the transform handles stay off meanwhile).
pub fn monitor_overlay(ui: &mut Ui, cx: &mut AppCtx, canvas: Rect, frame_px: [u32; 2], id: egui::Id) -> bool {
    let Some(pick) = cx.panels.creative.masks.picking.clone() else { return false };
    let Some(item) = cx.sequence().item(pick.item).cloned() else {
        cx.panels.creative.masks.picking = None;
        return false;
    };
    let local = (cx.playhead - item.start).clamp(Time::ZERO, item.duration);
    let Some(q) = corners(cx, &item, local) else { return false };
    let k = canvas.width() as f64 / (frame_px[0] as f64).max(1.0);
    let to_screen = |p: [f64; 2]| pos2(canvas.left() + (p[0] * k) as f32, canvas.top() + (p[1] * k) as f32);
    let to_frame = |p: Pos2| [((p.x - canvas.left()) as f64) / k, ((p.y - canvas.top()) as f64) / k];
    let painter = ui.painter().with_clip_rect(canvas);
    let pts: Vec<Pos2> = q.iter().map(|c| to_screen(*c)).collect();
    painter.add(egui::Shape::closed_line(pts, Stroke::new(1.0, theme::alpha(theme::AI, 0.7))));
    let on_frame = item.range().contains(cx.playhead);
    let resp = ui.interact(canvas, id.with("mask-pick"), Sense::click());
    if on_frame {
        let hint = "Click the object to include it. Alt+click or right-click to exclude.";
        let g = painter.layout(hint.to_string(), theme::body(11.0), theme::AI, (canvas.width() - 16.0).max(80.0));
        let box_ = Rect::from_min_size(canvas.left_top() + vec2(4.0, 4.0), g.size() + vec2(8.0, 6.0));
        painter.rect_filled(box_, 3.0, Color32::from_black_alpha(170));
        painter.galley(box_.min + vec2(4.0, 3.0), g, theme::AI);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        let click = if resp.clicked() { Some(!ui.input(|i| i.modifiers.alt)) } else if resp.secondary_clicked() { Some(false) } else { None };
        if let (Some(include), Some(ptr)) = (click, resp.interact_pointer_pos()) {
            if let Some(uv) = frame_to_media(&q, to_frame(ptr)) {
                let p = cx.panels.creative.masks.picking.as_mut().expect("picking");
                if p.points.is_empty() {
                    p.at = local;
                }
                p.points.push(MattePoint { x: uv[0], y: uv[1], include });
            }
        }
    } else {
        painter.text(canvas.center(), egui::Align2::CENTER_CENTER, "Move the playhead onto the clip to pick points", theme::body(12.0), theme::AI);
    }
    for pt in &pick.points {
        let c = to_screen(media_to_frame(&q, [pt.x, pt.y]));
        let col = if pt.include { Color32::from_rgb(0x3C, 0xCB, 0x6E) } else { Color32::from_rgb(0xF0, 0x45, 0x3F) };
        painter.circle(c, 6.0, col, Stroke::new(1.5, Color32::BLACK));
        let sign = if pt.include { "+" } else { "-" };
        painter.text(c, egui::Align2::CENTER_CENTER, sign, theme::semibold(11.0), Color32::BLACK);
    }
    true
}

/// The Inspector's AI mask section for a video item. Draws from a shared borrow and records what
/// to do in `acts`; `apply` runs them.
#[derive(Default)]
pub struct MaskSection {
    target: Option<(ItemId, EffectId)>,
    acts: Vec<Act>,
}

enum Act {
    Person(ItemId, EffectId),
    StartPicking(ItemId, EffectId),
    TrackObject,
    CancelPicking,
    ClearPoints,
    Cancel(usize),
    Refine(ItemId, EffectId, usize, MatteRefine),
    Remove(ItemId, EffectId, usize),
}

impl MaskSection {
    pub fn ui(&mut self, ui: &mut Ui, cx: &AppCtx, item: &Item) {
        let Some(track) = cx.sequence().track_of(item.id) else { return };
        if track.kind != TrackKind::Video || !matches!(item.kind, ItemKind::Media { stream: Stream::Video, .. }) {
            return;
        }
        let targets = mask_targets(item);
        if targets.is_empty() {
            return;
        }
        let st = &cx.panels.creative.masks;
        let mut target = self.target.filter(|(i, e)| *i == item.id && targets.iter().any(|t| t.0 == *e)).map(|t| t.1).unwrap_or(targets.last().unwrap().0);
        egui::CollapsingHeader::new(egui::RichText::new("AI Mask").font(theme::semibold(12.0))).id_salt(("ai-mask", item.id)).default_open(true).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(dim("Limit"));
                let name = targets.iter().find(|t| t.0 == target).map(|t| t.1).unwrap_or("?");
                egui::ComboBox::from_id_salt(("ai-mask-target", item.id)).selected_text(small(name)).show_ui(ui, |ui| {
                    for (e, n) in &targets {
                        ui.selectable_value(&mut target, *e, small(*n));
                    }
                });
                ui.label(faint("to the mask"));
            });
            let picking = st.picking.as_ref().filter(|p| p.item == item.id);
            ui.horizontal(|ui| {
                if ui.button(small("Select Person")).on_hover_text("Every person in the shot, soft hair edges. Runs on the render helper.").clicked() {
                    self.acts.push(Act::Person(item.id, target));
                }
                if picking.is_none() && ui.button(small("Select Object")).on_hover_text("Click the object on the program monitor; it's tracked through the clip").clicked() {
                    self.acts.push(Act::StartPicking(item.id, target));
                }
            });
            if let Some(p) = picking {
                cui::note(ui, theme::AI, |ui| {
                    let inc = p.points.iter().filter(|x| x.include).count();
                    ui.label(small(format!("{inc} include, {} exclude points", p.points.len() - inc)).color(theme::TEXT));
                    ui.label(faint("Click on the program monitor. Alt+click or right-click excludes."));
                    ui.horizontal(|ui| {
                        if cui::primary(ui, "Track Object", inc > 0).clicked() {
                            self.acts.push(Act::TrackObject);
                        }
                        if !p.points.is_empty() && ui.small_button("Clear").clicked() {
                            self.acts.push(Act::ClearPoints);
                        }
                        if ui.small_button("Cancel").clicked() {
                            self.acts.push(Act::CancelPicking);
                        }
                    });
                });
            }
            for (i, r) in st.running.iter().enumerate().filter(|(_, r)| r.item == item.id) {
                let p = r.job.progress();
                let what = match r.kind {
                    MatteKind::Person => "Person mask",
                    MatteKind::Object => "Object mask",
                };
                let stage = format!("{:?}", p.stage).to_lowercase();
                let mut detail = if p.frames_total > 0 { format!("{stage}: frame {}/{}", p.frames_done, p.frames_total) } else { stage };
                if let Some(eta) = p.eta_secs {
                    detail.push_str(&format!(", about {eta:.0} s left"));
                }
                if cui::job_row(ui, what, p.fraction, &detail, true) {
                    self.acts.push(Act::Cancel(i));
                }
            }
            if let Some(e) = &st.last_error {
                ui.label(faint(e).color(theme::DANGER));
            }
            cui::helper_line(ui);
            // Existing AI mask shapes on the chosen effect.
            let Some(eff) = item.effects.iter().find(|e| e.id == target) else { return };
            let shapes: Vec<(usize, &MaskShape)> = eff.mask.iter().flat_map(|m| m.shapes.iter().enumerate()).filter(|(_, s)| s.kind == MaskKind::Matte).collect();
            for (si, sh) in shapes {
                ui.separator();
                let kind = sh.matte_prompt.as_ref().map(|p| if p.kind == MatteKind::Person { "Person" } else { "Object" }).unwrap_or("AI");
                ui.horizontal(|ui| {
                    ui.label(small(format!("{kind} mask {}", si + 1)).color(theme::TEXT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Remove").clicked() {
                            self.acts.push(Act::Remove(item.id, target, si));
                        }
                    });
                });
                let busy = st.running.iter().any(|r| r.item == item.id && r.effect == target && r.shape == Some(si));
                let edit = self.refine_edit(cx, target, si, sh);
                let mut r = edit.clone();
                egui::Grid::new(("refine", item.id, target, si)).num_columns(2).spacing(vec2(8.0, 3.0)).show(ui, |ui| {
                    ui.label(dim("Feather"));
                    ui.add(egui::Slider::new(&mut r.feather, 0.0..=50.0).suffix(" px"));
                    ui.end_row();
                    ui.label(dim("Grow / shrink"));
                    ui.add(egui::Slider::new(&mut r.grow, -30.0..=30.0).suffix(" px"));
                    ui.end_row();
                    ui.label(dim("Smoothness"));
                    ui.add(egui::Slider::new(&mut r.temporal, 0.0..=1.0)).on_hover_text("Steadies flicker from frame to frame");
                    ui.end_row();
                    ui.label(dim("Edges"));
                    ui.add(egui::Slider::new(&mut r.smooth, 0.0..=16.0).suffix(" px")).on_hover_text("Snaps the edge to edges in the picture");
                    ui.end_row();
                    ui.label(dim("Invert"));
                    ui.checkbox(&mut r.invert, small("Everything but the subject"));
                    ui.end_row();
                });
                let changed = r != sh.matte_refine;
                ui.horizontal(|ui| {
                    if ui.add_enabled(changed && !busy, egui::Button::new(small("Apply Refine"))).on_hover_text("Renders the matte again on the helper with these settings").clicked() {
                        self.acts.push(Act::Refine(item.id, target, si, r.clone()));
                    }
                    if changed && ui.small_button("Revert").clicked() {
                        r = sh.matte_refine.clone();
                    }
                });
                if r != edit {
                    self.acts.push(Act::Refine(ItemId(u64::MAX), target, si, r));
                }
            }
        });
        self.target = Some((item.id, target));
    }

    fn refine_edit(&self, cx: &AppCtx, effect: EffectId, shape: usize, sh: &MaskShape) -> MatteRefine {
        cx.panels.creative.masks.refine.get(&(effect, shape)).cloned().unwrap_or_else(|| sh.matte_refine.clone())
    }

    pub fn apply(&mut self, cx: &mut AppCtx) {
        for a in std::mem::take(&mut self.acts) {
            match a {
                Act::Person(item, effect) => submit(cx, item, effect, MatteKind::Person, None, MatteRefine::suggested(MatteKind::Person), None),
                Act::StartPicking(item, effect) => {
                    let at = cx.sequence().item(item).map(|i| (cx.playhead - i.start).clamp(Time::ZERO, i.duration)).unwrap_or(Time::ZERO);
                    cx.panels.creative.masks.picking = Some(Picking { item, effect, at, points: Vec::new() });
                }
                Act::TrackObject => {
                    if let Some(p) = cx.panels.creative.masks.picking.take() {
                        submit(cx, p.item, p.effect, MatteKind::Object, Some((p.at, p.points)), MatteRefine::suggested(MatteKind::Object), None);
                    }
                }
                Act::CancelPicking => cx.panels.creative.masks.picking = None,
                Act::ClearPoints => {
                    if let Some(p) = cx.panels.creative.masks.picking.as_mut() {
                        p.points.clear();
                    }
                }
                Act::Cancel(i) => {
                    if let Some(r) = cx.panels.creative.masks.running.get(i) {
                        r.job.cancel();
                    }
                }
                Act::Refine(item, effect, shape, r) if item == ItemId(u64::MAX) => {
                    cx.panels.creative.masks.refine.insert((effect, shape), r);
                }
                Act::Refine(item, effect, shape, r) => {
                    cx.panels.creative.masks.refine.remove(&(effect, shape));
                    rerefine(cx, item, effect, shape, r);
                }
                Act::Remove(item, effect, shape) => {
                    let seq = cx.seq;
                    cx.edit("Remove AI Mask", |p| p.remove_matte_mask(seq, item, effect, shape));
                    cx.panels.creative.masks.refine.remove(&(effect, shape));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_mapping_round_trips() {
        // A 1920x1080 clip fit into a 1080x1920 canvas: letterboxed band in the middle.
        let x = Xform::default();
        let q = overlay::corners(&x, [1920.0, 1080.0], [1080.0, 1920.0]);
        let p = media_to_frame(&q, [0.25, 0.75]);
        let uv = frame_to_media(&q, p).unwrap();
        assert!((uv[0] - 0.25).abs() < 1e-9 && (uv[1] - 0.75).abs() < 1e-9);
        // Above the band is outside the picture.
        assert!(frame_to_media(&q, [540.0, 100.0]).is_none());
        // Center of the frame is the center of the picture.
        let c = frame_to_media(&q, [540.0, 960.0]).unwrap();
        assert!((c[0] - 0.5).abs() < 1e-9 && (c[1] - 0.5).abs() < 1e-9);
    }
}
