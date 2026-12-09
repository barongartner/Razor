//! Voiceover panel: type a script, pick a voice, Generate. razor-voice speaks it on the render
//! helper (Kokoro), and the clip lands on a free audio track at the playhead, with captions if
//! asked, in one undo step.

use super::ui::{self as cui, dim, faint, small};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use crate::theme;
use eframe::egui::{self, RichText, Ui, vec2};
use razor_core::ops::{CueRules, VoiceoverOptions};
use razor_core::{ItemId, Project, SequenceId, Time};
use razor_voice::{Generator, VoiceJob, VoiceRequest, VoiceResult, voices};
use std::path::PathBuf;
use std::time::Instant;

/// A generate in flight, with where its clip goes.
pub struct Running {
    pub job: VoiceJob,
    pub seq: SequenceId,
    pub at: Time,
    pub captions: bool,
    pub started: Instant,
}

/// Job state the shell ticks even while the panel is hidden.
#[derive(Default)]
pub struct State {
    pub running: Option<Running>,
    pub last: Option<Result<(VoiceResult, Vec<ItemId>), String>>,
    pub previews: Option<razor_voice::Job<Vec<(String, PathBuf)>>>,
    pub previews_error: Option<String>,
    pub player: Option<Player>,
    /// A script to put in the panel (screenshot mode, Ask AI).
    pub draft: Option<String>,
}

pub fn generator(p: &Project) -> Generator {
    Generator::new(crate::wire::cache_dir(p))
}

/// Captions from a voiceover: short social cues.
pub fn options(at: Time, captions: bool) -> VoiceoverOptions {
    let o = VoiceoverOptions::at(at);
    if captions { o.with_captions(CueRules::social()) } else { o }
}

/// Put a finished clip on the timeline as one undo step.
pub fn place(cx: &mut AppCtx, r: &VoiceResult, seq: SequenceId, at: Time, captions: bool) -> Option<Vec<ItemId>> {
    let opts = options(at, captions);
    let placed = cx.edit("Add Voiceover", |p| r.place(p, seq, &opts))?;
    cx.selection.items = placed.items.clone();
    cx.highlight.extend(placed.items.iter().copied());
    cx.status(format!("Voiceover added: {} ({:.1} s){}", r.name, r.duration.secs(), if placed.captions.is_some() { ", with captions" } else { "" }));
    Some(placed.items)
}

pub fn tick(cx: &mut AppCtx, ctx: &egui::Context) {
    let st = &mut cx.panels.creative.voice;
    if let Some(job) = &st.previews {
        if job.is_finished() {
            if let Some(Err(e)) = job.try_result() {
                st.previews_error = Some(e.to_string());
            }
            st.previews = None;
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }
    if let Some(p) = &st.player {
        if p.finished() {
            st.player = None;
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }
    let Some(run) = &st.running else { return };
    if !run.job.is_finished() {
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
        return;
    }
    let run = st.running.take().expect("checked");
    match run.job.try_result() {
        Some(Ok(r)) => {
            let items = place(cx, &r, run.seq, run.at, run.captions).unwrap_or_default();
            cx.panels.creative.voice.last = Some(Ok((r, items)));
        }
        Some(Err(e)) => {
            cx.status(format!("Voiceover: {e}"));
            cx.panels.creative.voice.last = Some(Err(e.to_string()));
        }
        None => {}
    }
}

/// Plays a voice sample through its own audio output; dropping it stops.
pub struct Player {
    out: razor_audio::AudioOutput,
    pub voice: String,
    until: Instant,
}

impl Player {
    pub fn start(path: &std::path::Path, voice: &str) -> Result<Player, String> {
        let info = razor_voice::wav::media_info(path)?;
        let mut p = Project::new("preview");
        let len = info.duration;
        let m = p.import_media(&path.to_string_lossy(), info, None).map_err(|e| e.to_string())?;
        let provider = razor_runtime::MediaAudio::new();
        let graph = razor_runtime::source_graph(&p, m);
        provider.set_project(std::sync::Arc::new(p));
        let out = razor_audio::AudioOutput::start(provider, razor_audio::OutputConfig::default());
        out.set_graph(graph);
        out.play(Time::ZERO, 1.0);
        Ok(Player { out, voice: voice.to_string(), until: Instant::now() + std::time::Duration::from_secs_f64(len.secs() + 0.3) })
    }
    pub fn finished(&self) -> bool {
        Instant::now() >= self.until || !self.out.is_playing()
    }
}

/// A small play / stop button (painted: the UI font has no media glyphs).
fn play_button(ui: &mut Ui, enabled: bool, playing: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(22.0, 18.0), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let p = ui.painter();
    let bg = if resp.hovered() && enabled { theme::BG4 } else { theme::BG3 };
    p.rect_filled(r, 3.0, bg);
    let c = if !enabled {
        theme::TEXT_DISABLED
    } else if playing {
        theme::ACCENT
    } else {
        theme::TEXT
    };
    let m = r.center();
    if playing {
        p.rect_filled(egui::Rect::from_center_size(m, vec2(7.0, 7.0)), 1.0, c);
    } else {
        p.add(egui::Shape::convex_polygon(vec![m + vec2(-3.0, -4.5), m + vec2(4.5, 0.0), m + vec2(-3.0, 4.5)], c, egui::Stroke::NONE));
    }
    resp
}

const MARKERS: &[(&str, &str)] = &[
    ("A blank line", "Paragraph pause"),
    ("Line break, no end punctuation", "Short beat (one line per shot)"),
    ("[pause]  [pause 1.5s]  [pause 400ms]", "Silence that long ([pause] is 0.5 s)"),
    ("<break time=\"800ms\"/>", "Same, SSML style"),
    ("*word*  **words**", "Lift the stress on those words"),
    ("<emphasis level=\"reduced\">..</emphasis>", "Lower the stress"),
    ("[Razor](/\u{0279}\u{02C8}Az\u{0259}\u{0279}/)", "Spell out a pronunciation"),
];

pub struct VoiceoverPanel {
    script: String,
    voice: usize,
    rate: f32,
    pitch: f32,
    captions: bool,
    help: bool,
}

impl Default for VoiceoverPanel {
    fn default() -> Self {
        VoiceoverPanel { script: String::new(), voice: 0, rate: 1.0, pitch: 0.0, captions: true, help: false }
    }
}

impl VoiceoverPanel {
    fn request(&self) -> VoiceRequest {
        let v = voices::all().get(self.voice).unwrap_or(voices::default_voice());
        let mut r = VoiceRequest::new(self.script.clone(), v.id, self.rate);
        r.pitch = self.pitch;
        r
    }
}

impl Panel for VoiceoverPanel {
    fn title(&self) -> &str {
        super::VOICEOVER
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.draw(ui, cx));
    }
}

impl VoiceoverPanel {
    fn draw(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        if let Some(d) = cx.panels.creative.voice.draft.take() {
            self.script = d;
        }
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        ui.horizontal(|ui| {
            cui::title(ui, "Script");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.selectable_label(self.help, small("Markers")).on_hover_text("Pauses, emphasis and pronunciations").clicked() {
                    self.help = !self.help;
                }
            });
        });
        if self.help {
            cui::note(ui, theme::LINE_STRONG, |ui| {
                egui::Grid::new("vo-markers").num_columns(2).spacing(vec2(12.0, 3.0)).show(ui, |ui| {
                    for (w, g) in MARKERS {
                        ui.label(RichText::new(*w).font(theme::mono(10.5)).color(theme::TEXT));
                        ui.label(dim(*g));
                        ui.end_row();
                    }
                });
            });
        }
        ui.add(
            egui::TextEdit::multiline(&mut self.script)
                .hint_text("Type what the voice should say.\n\nMeet Razor. [pause] It edits while you sleep.")
                .font(theme::body(12.0))
                .desired_rows(7)
                .desired_width(f32::INFINITY),
        );
        let plan = razor_voice::JobPlan::new(&self.request()).ok();
        if let Some(pl) = &plan {
            ui.label(faint(format!("About {:.0} s of speech, {} chunks", pl.estimated_secs(), pl.speech_chunks())));
        }
        ui.add_space(4.0);

        // Voices.
        cui::title(ui, "Voice");
        let g = generator(&cx.project);
        let st = &mut cx.panels.creative.voice;
        let mut play: Option<(PathBuf, String)> = None;
        let mut stop = false;
        let mut make_previews = false;
        egui::Frame::new().fill(theme::BG0).corner_radius(3).inner_margin(egui::Margin::same(4)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (i, v) in voices::all().iter().enumerate() {
                ui.horizontal(|ui| {
                    let sel = self.voice == i;
                    let playing = st.player.as_ref().map(|p| p.voice == v.id).unwrap_or(false);
                    let sample = g.preview_path(v);
                    let have = sample.exists();
                    let b = play_button(ui, have || playing, playing);
                    let b = if have { b.on_hover_text("Play a sample") } else { b.on_disabled_hover_text("No sample yet: Make Samples runs on the helper") };
                    if b.clicked() {
                        if playing {
                            stop = true;
                        } else {
                            play = Some((sample, v.id.to_string()));
                        }
                    }
                    let r = ui.selectable_label(sel, RichText::new(format!("{}  ", v.name)).font(theme::medium(12.0)).color(if sel { theme::ACCENT } else { theme::TEXT }));
                    if r.clicked() {
                        self.voice = i;
                    }
                    ui.label(faint(format!("{}  {}", v.kind(), v.grade))).on_hover_text(v.blurb);
                });
            }
        });
        if let Some(v) = voices::all().get(self.voice) {
            ui.label(faint(v.blurb));
        }
        ui.horizontal(|ui| {
            match &st.previews {
                Some(j) => {
                    ui.spinner();
                    ui.label(faint(j.progress().describe()));
                }
                None => {
                    let missing = voices::all().iter().filter(|v| !g.preview_path(v).exists()).count();
                    if missing > 0 && ui.small_button(format!("Make Samples ({missing})")).on_hover_text("Speak a short sample of each voice on the render helper").clicked() {
                        make_previews = true;
                    }
                }
            }
        });
        if let Some(e) = &st.previews_error {
            ui.label(faint(format!("Samples: {e}")).color(theme::DANGER));
        }
        if stop {
            st.player = None;
        }
        if let Some((path, id)) = play {
            st.player = None;
            match Player::start(&path, &id) {
                Ok(p) => st.player = Some(p),
                Err(e) => cx.commands.push(crate::ctx::Command::Status(format!("Can't play the sample: {e}"))),
            }
        }
        let st = &mut cx.panels.creative.voice;
        if make_previews {
            st.previews_error = None;
            st.previews = Some(g.previews(&[]));
        }
        ui.add_space(4.0);

        egui::Grid::new("vo-params").num_columns(2).spacing(vec2(10.0, 4.0)).show(ui, |ui| {
            ui.label(dim("Rate"));
            ui.add(egui::Slider::new(&mut self.rate, razor_voice::plan::MIN_RATE..=razor_voice::plan::MAX_RATE).step_by(0.05).suffix("x"));
            ui.end_row();
            ui.label(dim("Pitch"));
            ui.add(egui::Slider::new(&mut self.pitch, -razor_voice::plan::MAX_PITCH..=razor_voice::plan::MAX_PITCH).step_by(0.5).suffix(" st"));
            ui.end_row();
            ui.label(dim("Captions"));
            ui.checkbox(&mut self.captions, small("Add captions from the words"));
            ui.end_row();
        });
        ui.add_space(6.0);
        cui::helper_line(ui);

        // Generate.
        let busy = st.running.is_some();
        let can = !busy && plan.is_some();
        let (seq, at, rate) = (cx.seq, cx.playhead, cx.rate());
        let mut go = false;
        ui.horizontal(|ui| {
            go = cui::primary(ui, "Generate", can).on_hover_text("Speak it on the render helper, then place it at the playhead").clicked();
            ui.label(faint(format!("Places at {}", at.timecode(rate))));
        });
        if go {
            let job = g.generate(&self.request());
            let st = &mut cx.panels.creative.voice;
            st.running = Some(Running { job, seq, at, captions: self.captions, started: Instant::now() });
            st.last = None;
        }
        let st = &mut cx.panels.creative.voice;
        if let Some(run) = &st.running {
            let p = run.job.progress();
            let detail = format!("{:.0} s", run.started.elapsed().as_secs_f64());
            if cui::job_row(ui, &p.describe(), p.fraction, &detail, true) {
                run.job.cancel();
            }
        }
        match &st.last {
            Some(Ok((r, _))) => {
                let mut again = false;
                cui::note(ui, theme::OK, |ui| {
                    ui.label(small(format!("{} ({:.1} s){}", r.name, r.duration.secs(), if r.cached { ", from the cache" } else { "" })).color(theme::TEXT));
                    if let Some(s) = &r.stats {
                        ui.label(faint(format!("{:.2}x real time on the helper, {:.0} s in all", s.rtf, s.total_secs)));
                    }
                    again = ui.small_button("Place again at the playhead").clicked();
                });
                if again {
                    let r = r.clone();
                    let (seq, at) = (cx.seq, cx.playhead);
                    place(cx, &r, seq, at, self.captions);
                }
            }
            Some(Err(e)) => cui::error(ui, &format!("Voiceover failed: {e}")),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_voice::helper::{HelperOutput, HelperWord};
    use razor_voice::{JobCtx, JobPlan, Voice, VoiceError};
    use std::path::Path;

    /// Stands in for the helper: a silent 48 kHz WAV with a word every 0.4 s.
    struct Fake;

    fn write_wav(path: &Path, secs: f64) {
        let n = (secs * 48000.0).round() as u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + n * 2).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&48000u32.to_le_bytes());
        b.extend_from_slice(&96000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(n * 2).to_le_bytes());
        b.resize(b.len() + n as usize * 2, 0);
        std::fs::write(path, b).unwrap();
    }

    impl razor_voice::Backend for Fake {
        fn synth(&self, plan: &JobPlan, wav: &Path, _: &JobCtx) -> Result<HelperOutput, VoiceError> {
            let words: Vec<HelperWord> = plan.plain_text().split_whitespace().enumerate().map(|(i, w)| HelperWord { start: i as f64 * 0.4, end: i as f64 * 0.4 + 0.3, text: w.to_string() }).collect();
            let duration = words.len() as f64 * 0.4 + 0.2;
            write_wav(wav, duration);
            Ok(HelperOutput { duration, sample_rate: 48000, words, voice: plan.voice.clone(), rate: plan.rate, model: "fake".into(), load_secs: 0.0, synth_secs: 0.1, rtf: 0.1, peak_mb: 1.0 })
        }
        fn previews(&self, _: &[&'static Voice], _: &Path, _: &JobCtx) -> Result<(), VoiceError> {
            Ok(())
        }
    }

    #[test]
    fn generate_then_place_is_one_undo_step_with_captions() {
        let dir = std::env::temp_dir().join(format!("razor-vo-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let g = Generator::with_backend(&dir, std::sync::Arc::new(Fake));
        let r = g.generate(&VoiceRequest::new("Meet Razor. It edits while you sleep.", "Heart", 1.0)).wait().unwrap();
        assert_eq!(r.words.len(), 7);
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let mut h = razor_core::History::default();
        let at = Time::from_secs(2.0);
        let placed = h.apply("Add Voiceover", &mut p, |p| r.place(p, seq, &options(at, true))).unwrap();
        assert!(placed.captions.is_some());
        let s = p.sequence(seq).unwrap();
        let it = s.item(placed.items[0]).unwrap();
        assert_eq!(it.start, at);
        assert!(p.media(placed.media).unwrap().analysis_done(razor_core::AnalysisKind::Transcript).is_some(), "the words become the clip's transcript");
        assert!(h.undo(&mut p));
        assert!(p.sequence(seq).unwrap().item(placed.items[0]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn captions_option() {
        assert!(options(Time::ZERO, true).captions.is_some());
        assert!(options(Time::from_secs(2.0), false).captions.is_none());
        assert_eq!(options(Time::from_secs(2.0), false).at, Time::from_secs(2.0));
    }

    #[test]
    fn marker_help_has_no_long_dashes() {
        for (a, b) in MARKERS {
            assert!(!a.contains('\u{2014}') && !b.contains('\u{2014}') && !a.contains('\u{2013}') && !b.contains('\u{2013}'));
        }
    }
}
