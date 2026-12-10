//! File > Import and File > Export for captions (SRT, WebVTT) and timelines (EDL, FCPXML,
//! Final Cut / Premiere XML, OpenTimelineIO), through razor-interchange. Each import is one
//! undo step; every run ends with a toast saying what happened (and what didn't survive).

use super::import::MediaProber;
use crate::ctx::AppCtx;
use crate::panels::dialogs::{self as files, Pending};
use crate::theme;
use eframe::egui::{self, Align2, Color32, RichText, vec2};
use razor_core::*;
use razor_interchange::captions::{self as cap, CaptionReadOptions, CaptionWriteOptions};
use razor_interchange::{Format, ImportOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CaptionFormat {
    Srt,
    Vtt,
}

impl CaptionFormat {
    pub fn extension(self) -> &'static str {
        match self {
            CaptionFormat::Srt => "srt",
            CaptionFormat::Vtt => "vtt",
        }
    }
}

/// What a File menu entry asks for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Xfer {
    ImportCaptions,
    ExportCaptions(CaptionFormat),
    ImportTimeline,
    ExportTimeline(Format),
}

/// Menu name of a timeline format.
pub fn format_name(f: Format) -> &'static str {
    match f {
        Format::Edl => "EDL (CMX 3600)",
        Format::Fcpxml => "FCPXML",
        Format::Xmeml => "Final Cut XML (xmeml)",
        Format::Otio => "OpenTimelineIO",
    }
}

/// A finished import or export, shown in the corner for a few seconds.
#[derive(Clone, Debug)]
pub struct Toast {
    pub ok: bool,
    pub title: String,
    pub lines: Vec<String>,
    at: Instant,
}

impl Toast {
    pub fn ok(title: impl Into<String>, lines: Vec<String>) -> Toast {
        Toast { ok: true, title: title.into(), lines, at: Instant::now() }
    }
    pub fn err(title: impl Into<String>, lines: Vec<String>) -> Toast {
        Toast { ok: false, title: title.into(), lines, at: Instant::now() }
    }
    /// One line for the status bar and the script log.
    pub fn summary(&self) -> String {
        match self.lines.first() {
            Some(l) => format!("{}: {l}", self.title),
            None => self.title.clone(),
        }
    }
}

/// How long a toast stays: longer when it has more to say.
fn hold(t: &Toast) -> Duration {
    Duration::from_secs(5 + (t.lines.len() as u64).min(6))
}

#[derive(Default)]
pub struct Interchange {
    pending: Option<(Xfer, Pending<Option<PathBuf>>)>,
    pub toast: Option<Toast>,
}

impl Interchange {
    /// Open the file dialog for `x`.
    pub fn start(&mut self, ctx: &egui::Context, cx: &AppCtx, x: Xfer) {
        if self.pending.is_some() {
            return;
        }
        const CAPS: &[&str] = &["srt", "vtt"];
        const TIMELINES: &[&str] = &["edl", "fcpxml", "fcpxmld", "xml", "otio"];
        let p = match x {
            Xfer::ImportCaptions => files::pick_file(ctx, "Import captions", CAPS),
            Xfer::ImportTimeline => files::pick_file(ctx, "Import timeline", TIMELINES),
            Xfer::ExportCaptions(f) => {
                let name = caption_track_for_export(cx).map(|t| t.name.clone()).unwrap_or_else(|| "Captions".into());
                files::save_file(ctx, "Export captions", suggested(cx, &name, f.extension()), f.extension().into())
            }
            Xfer::ExportTimeline(f) => files::save_file(ctx, "Export timeline", suggested(cx, &cx.sequence().name, f.extension()), f.extension().into()),
        };
        self.pending = Some((x, p));
    }

    /// Finish a dialog that closed, run it, and draw the toast.
    pub fn frame(&mut self, ctx: &egui::Context, cx: &mut AppCtx, prober: Option<&Arc<dyn MediaProber>>) {
        if let Some((x, p)) = &self.pending {
            if let Some(answer) = p.poll() {
                let x = *x;
                self.pending = None;
                if let Some(path) = answer {
                    let t = run(cx, x, &path, prober);
                    self.show(cx, t);
                }
            }
        }
        self.draw(ctx);
    }

    pub fn show(&mut self, cx: &mut AppCtx, t: Toast) {
        cx.status(t.summary());
        self.toast = Some(t);
    }

    fn draw(&mut self, ctx: &egui::Context) {
        let Some(t) = &self.toast else { return };
        let left = hold(t).checked_sub(t.at.elapsed());
        let Some(left) = left else {
            self.toast = None;
            return;
        };
        ctx.request_repaint_after(left.min(Duration::from_millis(500)));
        let mut close = false;
        egui::Area::new(egui::Id::unique("razor-interchange-toast"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -44.0))
            .order(egui::Order::Foreground)
            .interactable(true)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::POPOVER)
                    .stroke(egui::Stroke::new(1.0, theme::LINE))
                    .corner_radius(6.0)
                    .shadow(egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(128) })
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_max_width(380.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
                            ui.painter().circle_filled(r.center(), 4.0, if t.ok { theme::OK } else { theme::DANGER });
                            ui.label(RichText::new(&t.title).color(theme::TEXT).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let x = ui.add(egui::Button::new("").frame(false).min_size(vec2(18.0, 18.0))).on_hover_text("Dismiss");
                                crate::icons::draw(ui.painter(), x.rect, "close", if x.hovered() { theme::TEXT } else { theme::TEXT_FAINT });
                                if x.clicked() {
                                    close = true;
                                }
                            });
                        });
                        for l in t.lines.iter().take(8) {
                            ui.label(RichText::new(l).color(theme::TEXT_DIM).small());
                        }
                        if t.lines.len() > 8 {
                            ui.label(RichText::new(format!("and {} more", t.lines.len() - 8)).color(theme::TEXT_FAINT).small());
                        }
                    });
            });
        if close {
            self.toast = None;
        }
    }
}

/// `<project folder>/<name>.<ext>`, else the name alone.
fn suggested(cx: &AppCtx, name: &str, ext: &str) -> PathBuf {
    let clean: String = name.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' }).collect();
    let file = format!("{}.{ext}", clean.trim());
    match cx.project_path.as_ref().and_then(|p| p.parent()) {
        Some(dir) => dir.join(file),
        None => PathBuf::from(file),
    }
}

/// The caption track an export writes: the one picked on the timeline, else the first with cues.
pub fn caption_track_for_export(cx: &AppCtx) -> Option<&CaptionTrack> {
    let s = cx.sequence();
    cx.selection.caption_track.and_then(|id| s.captions.iter().find(|c| c.id == id)).or_else(|| s.captions.iter().find(|c| !c.cues.is_empty())).or(s.captions.first())
}

/// Run one import or export against `path`.
pub fn run(cx: &mut AppCtx, x: Xfer, path: &Path, prober: Option<&Arc<dyn MediaProber>>) -> Toast {
    match x {
        Xfer::ImportCaptions => import_captions(cx, path),
        Xfer::ExportCaptions(f) => export_captions(cx, f, path),
        Xfer::ImportTimeline => import_timeline(cx, path, prober),
        Xfer::ExportTimeline(f) => export_timeline(cx, f, path),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string())
}

/// Read an SRT or VTT file into a new caption track on the current sequence.
pub fn import_captions(cx: &mut AppCtx, path: &Path) -> Toast {
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8(b).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect()),
        Err(e) => return Toast::err("Couldn't import captions", vec![format!("{}: {e}", file_name(path))]),
    };
    let vtt = text.trim_start_matches('\u{feff}').trim_start().starts_with("WEBVTT") || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("vtt"));
    let opts = CaptionReadOptions::default();
    let parsed = if vtt { cap::parse_vtt(&text, &opts, cx.project.ids()) } else { cap::parse_srt(&text, &opts, cx.project.ids()) };
    if parsed.cues.is_empty() {
        let mut lines = vec![format!("No captions found in {}", file_name(path))];
        lines.extend(parsed.warnings);
        return Toast::err("Couldn't import captions", lines);
    }
    let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Captions".into());
    let n = parsed.cues.len();
    let seq = cx.seq;
    let cues = parsed.cues;
    let made = cx.edit("Import Captions", |p| {
        let t = cap::caption_track(p, &name, "en", cues);
        let id = t.id;
        p.seq_mut(seq)?.captions.push(t);
        Ok(id)
    });
    match made {
        Some(id) => {
            cx.selection.caption_track = Some(id);
            let mut lines = vec![format!("{n} caption{} from {} on the new track \"{name}\"", if n == 1 { "" } else { "s" }, file_name(path))];
            lines.extend(parsed.warnings);
            Toast::ok("Captions imported", lines)
        }
        None => Toast::err("Couldn't import captions", vec!["The sequence refused the new track".into()]),
    }
}

/// Write the picked caption track as SRT or VTT.
pub fn export_captions(cx: &mut AppCtx, f: CaptionFormat, path: &Path) -> Toast {
    let Some(t) = caption_track_for_export(cx) else {
        return Toast::err("Nothing to export", vec!["This sequence has no caption track".into()]);
    };
    if t.cues.is_empty() {
        return Toast::err("Nothing to export", vec![format!("\"{}\" has no captions", t.name)]);
    }
    let opts = CaptionWriteOptions { crlf: f == CaptionFormat::Srt, word_timestamps: false };
    let text = match f {
        CaptionFormat::Srt => cap::write_srt(&t.cues, &opts),
        CaptionFormat::Vtt => cap::write_vtt(&t.cues, &opts),
    };
    let (n, name) = (t.cues.len(), t.name.clone());
    match std::fs::write(path, text) {
        Ok(()) => Toast::ok("Captions exported", vec![format!("{n} caption{} from \"{name}\" to {}", if n == 1 { "" } else { "s" }, file_name(path))]),
        Err(e) => Toast::err("Couldn't export captions", vec![format!("{}: {e}", path.display())]),
    }
}

/// Write the current sequence as a timeline document.
pub fn export_timeline(cx: &mut AppCtx, f: Format, path: &Path) -> Toast {
    let out = match razor_interchange::export_sequence(&cx.project, cx.seq, f) {
        Ok(o) => o,
        Err(e) => return Toast::err(format!("Couldn't export {}", format_name(f)), vec![e.to_string()]),
    };
    if let Err(e) = std::fs::write(path, &out.text) {
        return Toast::err(format!("Couldn't export {}", format_name(f)), vec![format!("{}: {e}", path.display())]);
    }
    let mut lines = vec![format!("\"{}\" to {}", cx.sequence().name, file_name(path))];
    if !out.warnings.is_empty() {
        lines.push(format!("Not carried over ({}):", out.warnings.len()));
        lines.extend(out.warnings);
    }
    Toast::ok(format!("{} exported", format_name(f)), lines)
}

/// Add a timeline document as a new sequence (with its media) and open it.
pub fn import_timeline(cx: &mut AppCtx, path: &Path, prober: Option<&Arc<dyn MediaProber>>) -> Toast {
    let probe = prober.map(|p| {
        let p = p.clone();
        move |path: &str| p.probe(Path::new(path)).ok()
    });
    let opts = ImportOptions { probe: probe.as_ref().map(|f| f as &dyn razor_interchange::MediaProbe), ..Default::default() };
    let mut failed = None;
    let report = cx.edit("Import Timeline", |p| match razor_interchange::import_file(path, p, &opts) {
        Ok(r) => {
            if let Some(&s) = r.sequences.first() {
                p.active_sequence = Some(s);
            }
            Ok(r)
        }
        Err(e) => {
            failed = Some(e.to_string());
            Err(EditError::Invalid(e.to_string()))
        }
    });
    let Some(r) = report else {
        return Toast::err("Couldn't import the timeline", vec![failed.unwrap_or_else(|| "unknown error".into())]);
    };
    let Some(&seq) = r.sequences.first() else {
        return Toast::err("Couldn't import the timeline", vec![format!("{} had no sequence in it", file_name(path))]);
    };
    cx.seq = seq;
    cx.selection = Default::default();
    let name = cx.sequence().name.clone();
    let clips: usize = cx.sequence().tracks().map(|t| t.items.len()).sum();
    let mut lines = vec![format!("\"{name}\" from {}: {clips} clips, {} new media, {} reused", file_name(path), r.media_added.len(), r.media_reused.len())];
    if !r.missing.is_empty() {
        lines.push(format!("{} media offline (relink them):", r.missing.len()));
        lines.extend(r.missing.iter().map(|m| format!("  {}", m.path)));
    }
    lines.extend(r.warnings.iter().cloned());
    Toast::ok("Timeline imported", lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: f64) -> Time {
        Time::from_secs(s)
    }

    fn cx() -> AppCtx {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let info = MediaInfo {
            kind: MediaKind::Video,
            duration: secs(60.0),
            video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        };
        let m = p.import_media("/nowhere/clip.mp4", info, None).unwrap();
        let (v1, v2, a1) = {
            let s = p.sequence(seq).unwrap();
            (s.video_tracks[0].id, s.video_tracks[1].id, s.audio_tracks[0].id)
        };
        p.add_clip(seq, m, Some(TimeRange::at(secs(0.0), secs(4.0))), secs(0.0), Some(v1), Some(a1), ops::PlaceMode::Overwrite).unwrap();
        p.add_clip(seq, m, Some(TimeRange::at(secs(10.0), secs(3.0))), secs(4.0), Some(v1), Some(a1), ops::PlaceMode::Overwrite).unwrap();
        p.add_text(seq, v2, secs(1.0), secs(2.0), "One").unwrap();
        AppCtx::new(p)
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("razor-xfer-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    #[test]
    fn captions_round_trip_through_srt_and_vtt() {
        let mut cx = cx();
        let src = tmp("in.srt");
        std::fs::write(&src, "1\n00:00:01,000 --> 00:00:02,500\nHello there\n\n2\n00:00:03,000 --> 00:00:04,000\nSecond line\n").unwrap();
        let t = import_captions(&mut cx, &src);
        assert!(t.ok, "{t:?}");
        assert_eq!(cx.sequence().captions.len(), 1);
        assert_eq!(cx.sequence().captions[0].cues.len(), 2);
        assert_eq!(cx.history.undo_label(), Some("Import Captions"));
        for f in [CaptionFormat::Srt, CaptionFormat::Vtt] {
            let out = tmp(&format!("out.{}", f.extension()));
            assert!(export_captions(&mut cx, f, &out).ok);
            let back = import_captions(&mut cx, &out);
            assert!(back.ok);
            let s = cx.sequence();
            let (a, b) = (&s.captions[0].cues, &s.captions.last().unwrap().cues);
            assert_eq!(a.len(), b.len());
            for (x, y) in a.iter().zip(b) {
                assert_eq!((x.start, x.end, &x.text), (y.start, y.end, &y.text));
            }
        }
        cx.history.undo(&mut cx.project);
        assert_eq!(cx.sequence().captions.len(), 2);
    }

    #[test]
    fn timeline_round_trip_opens_the_new_sequence_and_undoes() {
        for f in [Format::Otio, Format::Fcpxml, Format::Xmeml, Format::Edl] {
            let mut cx = cx();
            let first = cx.seq;
            let out = tmp(&format!("t.{}", f.extension()));
            assert!(export_timeline(&mut cx, f, &out).ok, "{f:?}");
            let t = import_timeline(&mut cx, &out, None);
            assert!(t.ok, "{f:?}: {t:?}");
            assert_ne!(cx.seq, first);
            assert_eq!(cx.project.sequences.len(), 2);
            let cuts = |s: &Sequence| s.video_tracks[0].items.iter().map(|i| (i.start, i.duration, i.source_in())).collect::<Vec<_>>();
            assert_eq!(cuts(cx.sequence()), cuts(cx.project.sequence(first).unwrap()), "{f:?}: V1 cuts survive");
            cx.history.undo(&mut cx.project);
            assert_eq!(cx.project.sequences.len(), 1);
            cx.prune_selection();
            assert_eq!(cx.seq, first, "undo goes back to the sequence that's left");
        }
    }

    #[test]
    fn exporting_without_captions_says_so() {
        let mut cx = cx();
        let t = export_captions(&mut cx, CaptionFormat::Srt, &tmp("none.srt"));
        assert!(!t.ok);
    }
}
