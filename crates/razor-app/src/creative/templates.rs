//! Templates browser (razor-templates' library with thumbnails, shelves and search; drag a tile
//! onto the timeline or double-click to add at the playhead) and the Inspector section that
//! edits a placed template's fields (text, colors, fonts, logo) through `razor_templates::update`.

use super::ui::{self as cui, dim, faint, small};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use crate::theme;
use eframe::egui::{self, Color32, ColorImage, CornerRadius, Rect, RichText, Sense, TextureHandle, Ui, pos2, vec2};
use razor_core::*;
use razor_templates::{Fields, FieldKind, Template};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

/// Drag payload out of the Templates browser (the timeline drops it with `drop_on_timeline`).
#[derive(Clone, Debug, PartialEq)]
pub struct TemplateDrag {
    pub id: String,
}

/// Where the shipped assets are: `RAZOR_ASSETS`, an `assets` folder next to the exe or above
/// it, or the repo this build came from.
pub fn assets_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RAZOR_ASSETS").map(PathBuf::from).filter(|d| d.is_dir()) {
        return d;
    }
    if let Ok(exe) = std::env::current_exe() {
        for a in exe.ancestors().skip(1).take(5) {
            let d = a.join("assets");
            if d.join("templates").is_dir() {
                return d;
            }
        }
    }
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets"))
}

pub fn preview_path(id: &str) -> PathBuf {
    assets_dir().join("templates").join("previews").join(format!("{id}.png"))
}

/// Lay templates out again after the canvas changed (same undo step as the change).
pub fn relayout(p: &mut Project, seq: SequenceId) -> EditResult<()> {
    if p.template_instances(seq).is_empty() {
        return Ok(());
    }
    razor_templates::relayout(p, seq).map(|_| ())
}

/// Add a template as one undo step. `track` is the video track it was dropped on (its layers go
/// from there up); None stacks it above whatever is at `at`.
pub fn add(cx: &mut AppCtx, id: &str, track: Option<TrackId>, at: Time) -> bool {
    let Some(t) = razor_templates::get(id).cloned() else {
        cx.status(format!("No template {id}"));
        return false;
    };
    let seq = cx.seq;
    let base = track.and_then(|tid| cx.sequence().video_tracks.iter().position(|x| x.id == tid));
    let placed = cx.edit(&format!("Add {}", t.name), |p| razor_templates::add(p, seq, &t, at, None, &Fields::new(), base));
    match placed {
        Some(pl) => {
            let ids: Vec<ItemId> = pl.items.iter().map(|(_, i)| *i).collect();
            cx.selection.items = ids.first().copied().into_iter().collect();
            cx.highlight.extend(ids);
            cx.status(format!("Added {} at {}", t.name, at.timecode(cx.rate())));
            true
        }
        None => false,
    }
}

/// The timeline's drop handler for `TemplateDrag`.
pub fn drop_on_timeline(cx: &mut AppCtx, drag: &TemplateDrag, video: Option<TrackId>, at: Time) {
    add(cx, &drag.id, video, at);
}

/// Templates matching the search on one shelf (None: every shelf).
pub fn filter(query: &str, shelf: Option<&str>) -> Vec<&'static Template> {
    let list: Vec<&'static Template> = if query.trim().is_empty() { razor_templates::library().iter().collect() } else { razor_templates::search(query) };
    list.into_iter().filter(|t| shelf.map(|s| t.category == s).unwrap_or(true)).collect()
}

struct Thumbs {
    tex: HashMap<String, TextureHandle>,
    rx: Option<Receiver<(String, ColorImage)>>,
}

impl Thumbs {
    fn start(ctx: &egui::Context) -> Thumbs {
        let (tx, rx) = channel();
        let c = ctx.clone();
        let ids: Vec<String> = razor_templates::library().iter().map(|t| t.id.clone()).collect();
        let _ = std::thread::Builder::new().name("razor-template-thumbs".into()).spawn(move || {
            for id in ids {
                let Ok(img) = image::open(preview_path(&id)) else { continue };
                let img = img.thumbnail(320, 320).to_rgba8();
                let ci = ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                if tx.send((id, ci)).is_err() {
                    return;
                }
                c.request_repaint();
            }
        });
        Thumbs { tex: HashMap::new(), rx: Some(rx) }
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        loop {
            match rx.try_recv() {
                Ok((id, img)) => {
                    let t = ctx.load_texture(format!("template-{id}"), img, egui::TextureOptions::LINEAR);
                    self.tex.insert(id, t);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(_) => {
                    self.rx = None;
                    break;
                }
            }
        }
    }
}

#[derive(Default)]
pub struct TemplatesPanel {
    search: String,
    shelf: Option<&'static str>,
    thumbs: Option<Thumbs>,
    selected: Option<String>,
}

const TILE_W: f32 = 148.0;
const THUMB_H: f32 = 84.0;

impl Panel for TemplatesPanel {
    fn title(&self) -> &str {
        super::TEMPLATES
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        let thumbs = self.thumbs.get_or_insert_with(|| Thumbs::start(ui.ctx()));
        thumbs.poll(ui.ctx());
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search templates").font(theme::body(12.0)).desired_width(ui.available_width().min(260.0)));
            if !self.search.is_empty() && ui.small_button("Clear").clicked() {
                self.search.clear();
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            if ui.selectable_label(self.shelf.is_none(), small("All")).clicked() {
                self.shelf = None;
            }
            for (id, name) in razor_templates::CATEGORIES {
                if ui.selectable_label(self.shelf == Some(*id), small(*name)).clicked() {
                    self.shelf = Some(id);
                }
            }
        });
        ui.add_space(2.0);
        let list = filter(&self.search, self.shelf);
        if list.is_empty() {
            ui.label(dim("No templates match."));
            return;
        }
        let mut add_now: Option<String> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let cols = ((ui.available_width() + 6.0) / (TILE_W + 6.0)).floor().max(1.0) as usize;
            let w = ((ui.available_width() - 6.0 * (cols as f32 - 1.0)) / cols as f32).max(90.0);
            let mut last_shelf = "";
            let mut i = 0;
            let rows: Vec<Vec<&Template>> = {
                // Group by shelf when showing everything, so headers can sit between them.
                let mut out: Vec<Vec<&Template>> = Vec::new();
                for t in &list {
                    if self.shelf.is_none() && self.search.trim().is_empty() && t.category != last_shelf {
                        last_shelf = &t.category;
                        out.push(Vec::new());
                        i = 0;
                    }
                    if out.is_empty() || i % cols == 0 {
                        out.push(Vec::new());
                    }
                    out.last_mut().unwrap().push(*t);
                    i += 1;
                }
                out.into_iter().filter(|r| !r.is_empty()).collect()
            };
            let mut shown_shelf = String::new();
            for row in rows {
                if self.shelf.is_none() && self.search.trim().is_empty() && row[0].category != shown_shelf {
                    shown_shelf = row[0].category.clone();
                    let name = razor_templates::CATEGORIES.iter().find(|(id, _)| *id == shown_shelf).map(|(_, n)| *n).unwrap_or("Other");
                    ui.add_space(4.0);
                    ui.label(RichText::new(name).font(theme::semibold(12.0)).color(theme::TEXT_DIM));
                }
                ui.horizontal(|ui| {
                    for t in row {
                        let sel = self.selected.as_deref() == Some(t.id.as_str());
                        let resp = tile(ui, t, thumbs.tex.get(&t.id), w, sel);
                        if resp.drag_started() {
                            resp.dnd_set_drag_payload(TemplateDrag { id: t.id.clone() });
                        }
                        if resp.clicked() {
                            self.selected = Some(t.id.clone());
                        }
                        if resp.double_clicked() {
                            add_now = Some(t.id.clone());
                        }
                        resp.on_hover_ui(|ui| {
                            ui.set_max_width(280.0);
                            ui.label(RichText::new(&t.name).font(theme::semibold(12.0)));
                            ui.label(small(&t.description));
                            ui.label(faint(format!("{:.1} s  -  {} fields  -  drag to the timeline or double-click", t.duration, t.fields.len())));
                        });
                    }
                });
            }
        });
        if let Some(id) = add_now {
            let at = cx.playhead;
            add(cx, &id, None, at);
        }
        if let Some(id) = &self.selected {
            if let Some(t) = razor_templates::get(id) {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(small(&t.name).color(theme::TEXT));
                    if cui::primary(ui, "Add at Playhead", true).clicked() {
                        let at = cx.playhead;
                        let id = id.clone();
                        add(cx, &id, None, at);
                    }
                });
            }
        }
    }
}

fn tile(ui: &mut Ui, t: &Template, tex: Option<&TextureHandle>, w: f32, sel: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(w, THUMB_H * w / TILE_W + 20.0), Sense::click_and_drag());
    let thumb = Rect::from_min_size(r.min, vec2(w, r.height() - 20.0));
    let p = ui.painter();
    p.rect_filled(thumb, CornerRadius::same(3), theme::BG0);
    match tex {
        Some(tx) => {
            let [iw, ih] = tx.resolution();
            let k = (thumb.width() / iw as f32).min(thumb.height() / ih as f32);
            let img = Rect::from_center_size(thumb.center(), vec2(iw as f32 * k, ih as f32 * k));
            p.image(tx.id(), img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            p.text(thumb.center(), egui::Align2::CENTER_CENTER, "No preview", theme::body(10.0), theme::TEXT_FAINT);
        }
    }
    if resp.hovered() && !sel {
        p.rect_filled(thumb, CornerRadius::same(3), Color32::from_white_alpha(10));
    }
    cui::outline(ui, thumb, sel);
    let name = Rect::from_min_max(pos2(r.left(), thumb.bottom()), r.max);
    let g = ui.painter().layout(t.name.clone(), theme::body(11.0), if sel { theme::ACCENT } else { theme::TEXT }, w);
    ui.painter().with_clip_rect(name).galley(pos2(name.left() + 2.0, name.top() + 3.0), g, theme::TEXT);
    resp
}

// ---- Inspector ----------------------------------------------------------------------------

/// Field edits the Inspector collected while drawing (it draws from a shared borrow).
#[derive(Default)]
pub struct FieldEditor {
    pending: Option<(ItemId, Fields)>,
    /// Text being typed, by field id (committed on Enter or when the field loses focus).
    text: HashMap<(ItemId, String), String>,
    /// Colors being dragged, committed on release.
    color: HashMap<(ItemId, String), Color32>,
}

pub fn parse_color(s: &str) -> Option<Color32> {
    let c = razor_core::template::parse_color(s)?;
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(Color32::from_rgba_unmultiplied(u(c.r), u(c.g), u(c.b), u(c.a)))
}

pub fn color_hex(c: Color32) -> String {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    if a == 255 { format!("#{r:02x}{g:02x}{b:02x}") } else { format!("#{r:02x}{g:02x}{b:02x}{a:02x}") }
}

impl FieldEditor {
    /// The template section, when `item` is part of a template instance.
    pub fn ui(&mut self, ui: &mut Ui, cx: &AppCtx, item: ItemId) {
        let Some(inst) = cx.project.template_instance(cx.seq, item) else { return };
        let t = cx.project.template_def(&inst.template).cloned().or_else(|| razor_templates::get(&inst.template).cloned());
        let Some(t) = t else {
            ui.label(dim(format!("Template {} isn't in this build.", inst.template)));
            return;
        };
        let fonts: Vec<String> = cx.panels.hooks.fonts.as_ref().map(|f| f.families().to_vec()).unwrap_or_default();
        egui::Frame::new().fill(theme::BG2).corner_radius(3).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Template: {}", t.name)).font(theme::semibold(12.0)).color(theme::TEXT));
                ui.label(faint(format!("{} layers", inst.items.len())));
            });
            ui.label(faint("Edit the fields; the graphic lays itself out again."));
            let mut changes = Fields::new();
            egui::Grid::new(("tpl-fields", item)).num_columns(2).spacing(vec2(8.0, 4.0)).show(ui, |ui| {
                for f in &t.fields {
                    let cur = inst.fields.get(&f.id).cloned().unwrap_or_else(|| f.default.clone());
                    ui.label(dim(&f.label)).on_hover_text(&f.help);
                    let key = (item, f.id.clone());
                    match f.kind {
                        FieldKind::Text => {
                            let buf = self.text.entry(key.clone()).or_insert_with(|| cur.clone());
                            let w = ui.available_width().max(120.0);
                            let r = if f.multiline {
                                ui.add(egui::TextEdit::multiline(buf).desired_rows(2).desired_width(w).font(theme::body(12.0)))
                            } else {
                                ui.add(egui::TextEdit::singleline(buf).desired_width(w).font(theme::body(12.0)))
                            };
                            let enter = !f.multiline && r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (r.lost_focus() || enter) && *buf != cur {
                                changes.insert(f.id.clone(), buf.clone());
                            }
                            if !r.has_focus() && !r.lost_focus() && *buf != cur {
                                // Someone else changed it (undo, Ask AI): follow.
                                *buf = cur.clone();
                            }
                        }
                        FieldKind::Color => {
                            let base = parse_color(&cur).unwrap_or(Color32::WHITE);
                            let mut c = *self.color.get(&key).unwrap_or(&base);
                            ui.horizontal(|ui| {
                                let r = egui::color_picker::color_edit_button_srgba(ui, &mut c, egui::color_picker::Alpha::OnlyBlend);
                                ui.label(faint(color_hex(c)));
                                if r.changed() || c != base {
                                    self.color.insert(key.clone(), c);
                                }
                            });
                            let down = ui.input(|i| i.pointer.any_down());
                            if !down && c != base && self.color.contains_key(&key) {
                                changes.insert(f.id.clone(), color_hex(c));
                                self.color.remove(&key);
                            } else if c == base {
                                self.color.remove(&key);
                            }
                        }
                        FieldKind::Font => {
                            let mut pick = cur.clone();
                            egui::ComboBox::from_id_salt(("tpl-font", item, &f.id)).selected_text(small(&cur)).width(ui.available_width().max(140.0)).show_ui(ui, |ui| {
                                if fonts.is_empty() {
                                    ui.label(faint("Fonts are still loading"));
                                }
                                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                    for fam in &fonts {
                                        ui.selectable_value(&mut pick, fam.clone(), small(fam));
                                    }
                                });
                            });
                            if pick != cur {
                                changes.insert(f.id.clone(), pick);
                            }
                        }
                        FieldKind::Image => {
                            ui.horizontal(|ui| {
                                let name = std::path::Path::new(&cur).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "(none)".into());
                                ui.label(small(name)).on_hover_text(&cur);
                                if ui.small_button("Choose...").clicked() {
                                    if let Some(p) = rfd::FileDialog::new().add_filter("Pictures", &["png", "jpg", "jpeg"]).pick_file() {
                                        changes.insert(f.id.clone(), p.to_string_lossy().to_string());
                                    }
                                }
                                if !cur.is_empty() && ui.small_button("Clear").clicked() {
                                    changes.insert(f.id.clone(), String::new());
                                }
                            });
                        }
                    }
                    ui.end_row();
                }
                // Size, every template has it.
                let scale = inst.fields.get(razor_templates::FIELD_SCALE).and_then(|v| v.parse::<f64>().ok()).unwrap_or(100.0);
                ui.label(dim("Size"));
                let mut s = scale;
                let r = ui.add(egui::Slider::new(&mut s, 40.0..=200.0).suffix("%").step_by(1.0));
                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                    if (s - scale).abs() > 0.01 {
                        changes.insert(razor_templates::FIELD_SCALE.to_string(), format!("{s:.0}"));
                    }
                }
                ui.end_row();
            });
            if !changes.is_empty() {
                self.pending = Some((item, changes));
            }
        });
    }

    /// Apply what `ui` collected, as one undo step.
    pub fn apply(&mut self, cx: &mut AppCtx) {
        let Some((item, changes)) = self.pending.take() else { return };
        let seq = cx.seq;
        let label = if changes.len() == 1 { format!("Edit {}", changes.keys().next().unwrap()) } else { "Edit Template".to_string() };
        if cx.edit(&label, |p| razor_templates::update(p, seq, item, &changes)).is_some() {
            for k in changes.keys() {
                self.text.remove(&(item, k.clone()));
            }
            cx.prune_selection();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_has_previews_and_shelves() {
        let all = filter("", None);
        assert!(all.len() >= 20, "{}", all.len());
        let lt = filter("", Some("lower_third"));
        assert!(!lt.is_empty() && lt.iter().all(|t| t.category == "lower_third"));
        assert!(filter("score", None).iter().any(|t| t.id == "score-bug"));
        let missing: Vec<_> = all.iter().filter(|t| !preview_path(&t.id).is_file()).map(|t| t.id.clone()).collect();
        assert!(missing.is_empty(), "no preview for {missing:?}");
    }

    #[test]
    fn colors_round_trip() {
        let c = parse_color("#ff8000").unwrap();
        assert_eq!(color_hex(c), "#ff8000");
        // See-through colors keep their alpha (egui premultiplies, so channels may round).
        let h = color_hex(Color32::from_rgba_unmultiplied(200, 100, 50, 128));
        assert!(h.len() == 9 && h.ends_with("80"), "{h}");
    }

    #[test]
    fn add_then_edit_a_field_relayouts() {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let t = razor_templates::get("lower-third-jcut").or_else(|| razor_templates::library().first()).unwrap().clone();
        let placed = razor_templates::add(&mut p, seq, &t, Time::ZERO, None, &Fields::new(), None).unwrap();
        let item = placed.items[0].1;
        let text_field = t.fields.iter().find(|f| f.kind == FieldKind::Text).unwrap();
        let mut ch = Fields::new();
        ch.insert(text_field.id.clone(), "Baron Gartner".into());
        razor_templates::update(&mut p, seq, item, &ch).unwrap();
        let inst = p.template_instance(seq, item).unwrap();
        assert_eq!(inst.fields.get(&text_field.id).map(|s| s.as_str()), Some("Baron Gartner"));
        // A canvas change lays it out again.
        let mut st = p.sequence(seq).unwrap().settings.clone();
        st.width = 1080;
        st.height = 1920;
        p.set_sequence_settings(seq, st).unwrap();
        relayout(&mut p, seq).unwrap();
    }
}
