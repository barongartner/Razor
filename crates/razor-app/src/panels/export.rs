//! Export panel: pick a preset, see what it makes, choose the range (whole sequence or in to
//! out), the output file and where it renders (the helper by default, or here at full power),
//! then add it to the queue. The queue list shows progress, ETA, failures and cancel. Presets
//! and the queue live in razor-export behind the `ExportQueue` hook.

use super::dialogs::{self, Pending};
use super::hooks::{ExportJob, ExportPreset, ExportRequest, ExportWhere, JobState};
use super::style::{self, Icon, ROW_H, row};
use crate::ctx::{AppCtx, Command};
use crate::panel::Panel;
use eframe::egui::{self, Color32, Rect, Sense, Ui, pos2, vec2};
use razor_core::*;
use std::path::{Path, PathBuf};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RangeMode {
    Whole,
    InOut,
}

pub struct Export {
    preset: Option<String>,
    range: RangeMode,
    output: String,
    location: ExportWhere,
    save: Option<Pending<Option<PathBuf>>>,
    out_dir: Option<PathBuf>,
    exists: ExistsCheck,
}

impl Default for Export {
    fn default() -> Self {
        Export { preset: None, range: RangeMode::Whole, output: String::new(), location: ExportWhere::Helper, save: None, out_dir: None, exists: ExistsCheck::default() }
    }
}

/// "Does the output file exist?", asked off the UI thread (the output can be on a network
/// share that takes seconds to answer) and asked again when the path changes or every 2 s.
#[derive(Default)]
struct ExistsCheck {
    path: String,
    asked: Option<std::time::Instant>,
    answer: std::sync::Arc<std::sync::Mutex<Option<(String, bool)>>>,
}

impl ExistsCheck {
    fn get(&mut self, path: &str, ctx: &egui::Context) -> bool {
        let stale = self.asked.map(|t| t.elapsed() > std::time::Duration::from_secs(2)).unwrap_or(true);
        if path != self.path || stale {
            self.path = path.to_string();
            self.asked = Some(std::time::Instant::now());
            let (p, slot, ctx) = (path.to_string(), self.answer.clone(), ctx.clone());
            std::thread::spawn(move || {
                let e = !p.trim().is_empty() && Path::new(&p).exists();
                if let Ok(mut g) = slot.lock() {
                    *g = Some((p, e));
                }
                ctx.request_repaint();
            });
        }
        self.answer.lock().ok().and_then(|g| g.as_ref().filter(|(p, _)| p == path).map(|(_, e)| *e)).unwrap_or(false)
    }
}

/// The time range an export covers. None when there's nothing to export.
pub fn export_range(s: &Sequence, mode: RangeMode) -> Option<TimeRange> {
    let end = s.duration();
    let r = match mode {
        RangeMode::Whole => TimeRange::new(Time::ZERO, end),
        RangeMode::InOut => TimeRange::new(s.mark_in.unwrap_or(Time::ZERO), s.mark_out.unwrap_or(end)),
    };
    (!r.is_empty()).then_some(r)
}

/// `path` with its extension swapped for the preset's container.
pub fn with_ext(path: &str, ext: &str) -> String {
    if path.is_empty() || ext.is_empty() {
        return path.to_string();
    }
    Path::new(path).with_extension(ext).to_string_lossy().into_owned()
}

/// Where exports go by default: Videos\NEW, named after the sequence.
pub fn default_output(dir: &Path, seq_name: &str, ext: &str) -> String {
    let clean: String = seq_name.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) { ' ' } else { c }).collect();
    let name = if clean.trim().is_empty() { "Export".to_string() } else { clean.trim().to_string() };
    dir.join(format!("{name}.{ext}")).to_string_lossy().into_owned()
}

fn summary(p: &ExportPreset, s: &SequenceSettings) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    if !p.video_codec.is_empty() {
        let (w, h) = if p.width == 0 { (s.width, s.height) } else { (p.width, p.height) };
        let rate = p.rate.unwrap_or(s.rate);
        v.push(("Video", format!("{}  {w}x{h}  {:.3} fps", p.video_codec, rate.fps()).replace(".000 fps", " fps")));
        if p.video_kbps > 0 {
            v.push(("Bitrate", format!("{:.1} Mbps", p.video_kbps as f64 / 1000.0)));
        }
    }
    if !p.audio_codec.is_empty() {
        v.push(("Audio", format!("{}  {} kHz  {} kbps", p.audio_codec, p.sample_rate as f64 / 1000.0, p.audio_kbps)));
    }
    v.push(("Container", p.container.to_uppercase()));
    v
}

impl Panel for Export {
    fn title(&self) -> &str {
        "Export"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        if let Some(d) = &self.save {
            if let Some(res) = d.poll() {
                self.save = None;
                if let Some(p) = res {
                    self.output = p.to_string_lossy().into_owned();
                }
            }
        }
        if self.out_dir.is_none() {
            self.out_dir = Some(directories::UserDirs::new().and_then(|u| u.video_dir().map(|v| v.join("NEW"))).unwrap_or_else(|| PathBuf::from(".")));
        }
        let Some(q) = cx.panels.hooks.export.as_ref() else {
            style::empty_note(ui, "Export not connected", "The render queue isn't hooked up in this build, so there's nothing to export with yet.");
            return;
        };
        let presets = q.presets();
        if self.preset.as_ref().map(|id| !presets.iter().any(|p| &p.id == id)).unwrap_or(true) {
            self.preset = presets.first().map(|p| p.id.clone());
        }
        let s = cx.project.sequence(cx.seq).expect("active sequence");
        let preset = presets.iter().find(|p| Some(&p.id) == self.preset.as_ref());
        let ext = preset.map(|p| p.container.as_str()).unwrap_or("mp4");
        if self.output.is_empty() {
            self.output = default_output(self.out_dir.as_deref().unwrap(), &s.name, ext);
        }
        let mut add: Option<ExportRequest> = None;
        let mut cancel: Option<u64> = None;
        let mut clear = false;

        let top_h = (ui.available_height() * 0.58).max(200.0);
        let full = ui.available_rect_before_wrap();
        let list_w = (full.width() * 0.34).clamp(150.0, 240.0);
        let left = Rect::from_min_size(full.min, vec2(list_w, top_h));
        let right = Rect::from_min_max(pos2(full.left() + list_w + 10.0, full.top()), pos2(full.right(), full.top() + top_h));
        ui.painter().vline(full.left() + list_w + 5.0, left.y_range(), egui::Stroke::new(1.0, style::line(ui)));

        // Presets.
        let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("presets"));
        egui::ScrollArea::vertical().id_salt("preset_scroll").auto_shrink([false, false]).show(&mut lui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut group = "";
            for p in presets {
                if p.group != group {
                    group = &p.group;
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(group.to_uppercase()).font(egui::FontId::proportional(9.5)).color(style::dim(ui)));
                }
                let on = self.preset.as_ref() == Some(&p.id);
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                if on {
                    ui.painter().rect_filled(r, 2.0, style::selected_fill(ui).gamma_multiply(0.6));
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 2.0, style::hover_fill(ui));
                }
                ui.painter().text(pos2(r.left() + 6.0, r.center().y), egui::Align2::LEFT_CENTER, &p.name, style::small(), style::text(ui));
                if resp.clicked() && !on {
                    self.preset = Some(p.id.clone());
                    self.output = with_ext(&self.output, &p.container);
                }
            }
        });

        // Settings.
        let mut rui = ui.new_child(egui::UiBuilder::new().max_rect(right).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("export_settings"));
        rui.spacing_mut().item_spacing = vec2(4.0, 3.0);
        if let Some(p) = preset {
            rui.label(egui::RichText::new(&p.name).font(egui::FontId::proportional(13.0)).strong());
            for (k, v) in summary(p, &s.settings) {
                row(&mut rui, k, |ui| ui.label(egui::RichText::new(v).font(style::small())));
            }
        }
        style::rule(&mut rui);
        let rate = s.settings.rate;
        row(&mut rui, "Range", |ui| {
            ui.selectable_value(&mut self.range, RangeMode::Whole, egui::RichText::new("Whole sequence").font(style::small()));
            let has_marks = s.mark_in.is_some() || s.mark_out.is_some();
            ui.add_enabled_ui(has_marks, |ui| {
                ui.selectable_value(&mut self.range, RangeMode::InOut, egui::RichText::new("In to Out").font(style::small())).on_disabled_hover_text("Set an in or out point on the timeline first");
            });
        });
        if self.range == RangeMode::InOut && s.mark_in.is_none() && s.mark_out.is_none() {
            self.range = RangeMode::Whole;
        }
        let range = export_range(s, self.range);
        row(&mut rui, "", |ui| {
            let txt = match range {
                Some(r) => format!("{} to {}   ({})", r.start.timecode(rate), r.end.timecode(rate), r.duration().timecode(rate)),
                None => "Nothing on the timeline".into(),
            };
            ui.label(egui::RichText::new(txt).font(style::mono()).color(style::dim(ui)));
        });
        row(&mut rui, "Output", |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.output).font(style::small()).desired_width(ui.available_width() - 30.0));
            if style::icon_button(ui, Icon::Folder, false, "Choose where to save").clicked() && self.save.is_none() {
                self.save = Some(dialogs::save_file(ui.ctx(), "Export to", PathBuf::from(&self.output), ext.to_string()));
            }
        });
        row(&mut rui, "Render On", |ui| {
            ui.selectable_value(&mut self.location, ExportWhere::Helper, egui::RichText::new("Render helper").font(style::small())).on_hover_text("The OptiPlex in the laundry room renders it; this PC stays free");
            ui.selectable_value(&mut self.location, ExportWhere::Local, egui::RichText::new("This PC (full power)").font(style::small())).on_hover_text("Renders here. Uses this PC's CPU and GPU");
        });
        let exists = self.exists.get(&self.output, rui.ctx());
        if exists {
            rui.label(egui::RichText::new("A file with that name exists: it will be replaced.").font(style::small()).color(style::WARN));
        }
        rui.add_space(4.0);
        rui.horizontal(|ui| {
            let ok = preset.is_some() && range.is_some() && !self.output.trim().is_empty();
            ui.add_enabled_ui(ok, |ui| {
                if ui.add(egui::Button::new(egui::RichText::new("Add to Queue").font(style::body()).color(Color32::WHITE)).fill(style::ACCENT).min_size(vec2(120.0, 24.0))).clicked() {
                    add = Some(ExportRequest { preset: self.preset.clone().unwrap_or_default(), sequence: cx.seq, range: range.unwrap_or_default(), output: PathBuf::from(self.output.trim()), location: self.location });
                }
            });
        });

        // Queue.
        let qr = Rect::from_min_max(pos2(full.left(), full.top() + top_h + 6.0), full.max);
        ui.painter().hline(full.x_range(), qr.top() - 3.0, egui::Stroke::new(1.0, style::line(ui)));
        let mut qui = ui.new_child(egui::UiBuilder::new().max_rect(qr).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("export_queue"));
        let jobs = q.jobs();
        qui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!("QUEUE  ({})", jobs.len())).font(egui::FontId::proportional(9.5)).color(style::dim(ui)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if jobs.iter().any(|j| matches!(j.state, JobState::Done | JobState::Failed(_) | JobState::Cancelled)) && ui.small_button(egui::RichText::new("Clear finished").font(style::small())).clicked() {
                    clear = true;
                }
            });
        });
        if jobs.is_empty() {
            qui.label(egui::RichText::new("Nothing queued.").font(style::small()).color(style::dim(&qui)));
        }
        egui::ScrollArea::vertical().id_salt("queue_scroll").auto_shrink([false, false]).show(&mut qui, |ui| {
            for j in jobs.iter().rev() {
                job_row(ui, j, &mut cancel);
            }
        });
        ui.allocate_rect(full, Sense::hover());

        if let Some(req) = add {
            let name = req.output.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let q = cx.panels.hooks.export.as_mut().unwrap();
            match q.add(&cx.project, req) {
                Ok(_) => cx.commands.push(Command::Status(format!("Queued {name}"))),
                Err(e) => cx.commands.push(Command::Status(format!("Export failed to queue: {e}"))),
            }
        }
        if let Some(id) = cancel {
            cx.panels.hooks.export.as_mut().unwrap().cancel(id);
        }
        if clear {
            cx.panels.hooks.export.as_mut().unwrap().clear_finished();
        }
        if cx.panels.hooks.export.as_ref().map(|q| q.jobs().iter().any(|j| matches!(j.state, JobState::Running { .. } | JobState::Queued))).unwrap_or(false) {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

fn job_row(ui: &mut Ui, j: &ExportJob, cancel: &mut Option<u64>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 2.0, ui.visuals().faint_bg_color);
    let where_ = match j.location {
        ExportWhere::Helper => "helper",
        ExportWhere::Local => "this PC",
    };
    p.text(pos2(r.left() + 6.0, r.top() + 4.0), egui::Align2::LEFT_TOP, &j.name, style::small(), style::text(ui));
    p.text(pos2(r.left() + 6.0, r.top() + 18.0), egui::Align2::LEFT_TOP, format!("{}  -  {where_}", j.output.display()), egui::FontId::proportional(9.5), style::dim(ui));
    let bar = Rect::from_min_size(pos2(r.right() - 230.0, r.center().y - 4.0), vec2(150.0, 8.0));
    let (frac, label, col) = match &j.state {
        JobState::Queued => (0.0, "Queued".to_string(), style::dim(ui)),
        JobState::Running { progress, eta_secs } => (*progress, match eta_secs {
            Some(e) => format!("{:.0}%  {}:{:02} left", progress * 100.0, (*e as u32) / 60, (*e as u32) % 60),
            None => format!("{:.0}%", progress * 100.0),
        }, style::ACCENT),
        JobState::Done => (1.0, "Done, checked".to_string(), style::GOOD),
        JobState::Failed(e) => (1.0, format!("Failed: {e}"), style::BAD),
        JobState::Cancelled => (0.0, "Cancelled".to_string(), style::dim(ui)),
    };
    if matches!(j.state, JobState::Running { .. } | JobState::Queued) {
        p.rect_filled(bar, 3.0, style::well(ui));
        p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * frac.clamp(0.0, 1.0), bar.height())), 3.0, col);
        p.text(pos2(bar.left(), bar.top() - 2.0), egui::Align2::LEFT_BOTTOM, label, egui::FontId::proportional(9.5), style::dim(ui));
        let cr = Rect::from_center_size(pos2(r.right() - 14.0, r.center().y), vec2(18.0, 18.0));
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(cr).id_salt(("cancel", j.id)));
        if style::icon_button(&mut c, Icon::Close, false, "Cancel").clicked() {
            *cancel = Some(j.id);
        }
    } else {
        let g = p.layout(label, style::small(), col, 220.0);
        p.galley(pos2(r.right() - 230.0, r.center().y - g.size().y / 2.0), g, col);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_and_paths() {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let s = p.sequence(seq).unwrap();
        assert_eq!(export_range(s, RangeMode::Whole), None, "empty sequence");
        let v1 = s.video_tracks[0].id;
        let g = p.new_effect("razor.gen.solid").unwrap();
        let it = Item {
            id: p.alloc(),
            name: "x".into(),
            start: Time::ZERO,
            duration: Time::from_secs(10.0),
            kind: ItemKind::Generator(g),
            effects: vec![],
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        };
        p.place_item(seq, v1, it, ops::PlaceMode::Overwrite).unwrap();
        p.sequence_mut(seq).unwrap().mark_in = Some(Time::from_secs(2.0));
        let s = p.sequence(seq).unwrap();
        assert_eq!(export_range(s, RangeMode::Whole), Some(TimeRange::new(Time::ZERO, Time::from_secs(10.0))));
        assert_eq!(export_range(s, RangeMode::InOut), Some(TimeRange::new(Time::from_secs(2.0), Time::from_secs(10.0))));
        // Backslash paths only parse as folders on Windows.
        if cfg!(windows) {
            assert_eq!(with_ext(r"C:\v\Reel.mp4", "mov"), r"C:\v\Reel.mov");
            assert_eq!(default_output(Path::new(r"C:\v"), "Game 3: Recap", "mp4"), r"C:\v\Game 3  Recap.mp4");
        }
        assert_eq!(with_ext("v/Reel.mp4", "mov"), "v/Reel.mov");
    }
}
