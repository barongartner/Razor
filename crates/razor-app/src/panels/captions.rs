//! Captions: caption tracks on the sequence, their cues (text, in, out) and style (look,
//! highlight color, position, burn-in, text style). "Generate" builds cues from the timeline
//! transcript (words grouped into short lines, split on pauses and sentence ends).

use super::edit::{self, Change};
use super::hooks::TranscriptState;
use super::style::{self, Icon, ROW_H, row};
use super::transcript::{self, TWord};
use super::widgets::text_style::{color_button, text_style_ui};
use super::widgets::{ValueSlider, timecode};
use crate::ctx::{AppCtx, Command};
use crate::panel::Panel;
use eframe::egui::{self, Id, Sense, Ui, pos2, vec2};
use razor_core::*;

/// Shortest cue the panel will make.
pub const MIN_CUE: Time = Time(705_600_000 / 5);

fn track_mut(p: &mut Project, seq: SequenceId, id: CaptionTrackId) -> EditResult<&mut CaptionTrack> {
    p.seq_mut(seq)?.captions.iter_mut().find(|c| c.id == id).ok_or_else(|| EditError::NotFound(id.to_string()))
}

/// Add a cue; its end stops at the next cue. Refuses a start inside another cue.
pub fn insert_cue(t: &mut CaptionTrack, id: CueId, start: Time, end: Time, text: &str) -> EditResult<()> {
    if t.cues.iter().any(|q| start >= q.start && start < q.end) {
        return Err(EditError::Invalid("there's already a caption there".into()));
    }
    let next = t.cues.iter().filter(|q| q.start > start).map(|q| q.start).min().unwrap_or(Time::MAX);
    let end = end.min(next);
    if end - start < MIN_CUE {
        return Err(EditError::Invalid("no room for a caption there".into()));
    }
    let i = t.cues.partition_point(|q| q.start < start);
    t.cues.insert(i, Cue { id, start, end, text: text.to_string(), words: vec![] });
    Ok(())
}

/// Move a cue's in and out, kept between its neighbours and at least `MIN_CUE` long.
pub fn set_cue_times(t: &mut CaptionTrack, id: CueId, start: Time, end: Time) -> EditResult<()> {
    let i = t.cues.iter().position(|q| q.id == id).ok_or_else(|| EditError::NotFound(id.to_string()))?;
    let lo = if i == 0 { Time::ZERO } else { t.cues[i - 1].end };
    let hi = t.cues.get(i + 1).map(|q| q.start).unwrap_or(Time::MAX);
    let s = start.clamp(lo, hi - MIN_CUE);
    let e = end.clamp(s + MIN_CUE, hi);
    let q = &mut t.cues[i];
    // Word timings move with the cue's start.
    let d = s - q.start;
    for w in &mut q.words {
        w.start += d;
        w.end += d;
    }
    q.start = s;
    q.end = e;
    Ok(())
}

/// New text for a cue. Word timings survive when the word count is unchanged.
pub fn set_cue_text(t: &mut CaptionTrack, id: CueId, text: &str) -> EditResult<()> {
    let q = t.cues.iter_mut().find(|q| q.id == id).ok_or_else(|| EditError::NotFound(id.to_string()))?;
    let toks: Vec<&str> = text.split_whitespace().collect();
    if toks.len() == q.words.len() {
        for (w, tk) in q.words.iter_mut().zip(toks) {
            w.text = tk.to_string();
        }
    } else {
        q.words.clear();
    }
    q.text = text.to_string();
    Ok(())
}

pub fn remove_cue(t: &mut CaptionTrack, id: CueId) -> EditResult<()> {
    let n = t.cues.len();
    t.cues.retain(|q| q.id != id);
    if n == t.cues.len() { Err(EditError::NotFound(id.to_string())) } else { Ok(()) }
}

#[derive(Copy, Clone, Debug)]
pub struct CueOpts {
    pub max_chars: usize,
    pub max_dur: Time,
    /// A pause this long starts a new cue.
    pub gap: Time,
}

impl Default for CueOpts {
    fn default() -> Self {
        CueOpts { max_chars: 32, max_dur: Time::from_secs(3.0), gap: Time::from_millis(600) }
    }
}

/// Group words into caption cues: (start, end, text, words).
pub fn build_cues(words: &[TWord], o: CueOpts) -> Vec<(Time, Time, String, Vec<Word>)> {
    let mut out: Vec<(Time, Time, String, Vec<Word>)> = Vec::new();
    let mut cur: Vec<&TWord> = Vec::new();
    let flush = |cur: &mut Vec<&TWord>, out: &mut Vec<(Time, Time, String, Vec<Word>)>| {
        if let (Some(a), Some(b)) = (cur.first(), cur.last()) {
            let text = cur.iter().map(|w| w.text.trim()).collect::<Vec<_>>().join(" ");
            let words = cur.iter().map(|w| Word { start: w.start, end: w.end, text: w.text.trim().to_string() }).collect();
            out.push((a.start, b.end, text, words));
        }
        cur.clear();
    };
    for w in words {
        if w.text.trim().is_empty() {
            continue;
        }
        if let (Some(first), Some(last)) = (cur.first(), cur.last()) {
            let chars: usize = cur.iter().map(|x| x.text.trim().chars().count() + 1).sum::<usize>() + w.text.trim().chars().count();
            let sentence_end = last.text.trim_end().ends_with(['.', '?', '!']);
            if w.start - last.end >= o.gap || chars > o.max_chars || w.end - first.start > o.max_dur || sentence_end {
                flush(&mut cur, &mut out);
            }
        }
        cur.push(w);
    }
    flush(&mut cur, &mut out);
    out
}

/// A caption track styled for vertical social video.
pub fn new_track(p: &Project, name: &str) -> CaptionTrack {
    CaptionTrack {
        id: p.alloc(),
        name: name.to_string(),
        language: "en".into(),
        style: TextStyle { size: 64.0, weight: 800, stroke: Some((Rgba::BLACK, 6.0)), ..TextStyle::default() },
        look: CaptionLook::Highlight,
        highlight: Some(Rgba::rgb(1.0, 0.84, 0.2)),
        position: [0.5, 0.72],
        cues: vec![],
        burn_in: true,
        enabled: true,
    }
}

/// Everything about a caption track except its cues (style edits leave cues alone).
#[derive(Clone, Debug, PartialEq)]
struct Look {
    style: TextStyle,
    look: CaptionLook,
    highlight: Option<Rgba>,
    position: [f64; 2],
    burn_in: bool,
    enabled: bool,
    name: String,
}

impl Look {
    fn of(t: &CaptionTrack) -> Look {
        Look { style: t.style.clone(), look: t.look, highlight: t.highlight, position: t.position, burn_in: t.burn_in, enabled: t.enabled, name: t.name.clone() }
    }
    fn put(self, t: &mut CaptionTrack) {
        t.style = self.style;
        t.look = self.look;
        t.highlight = self.highlight;
        t.position = self.position;
        t.burn_in = self.burn_in;
        t.enabled = self.enabled;
        t.name = self.name;
    }
}

enum Act {
    NewTrack,
    DeleteTrack(CaptionTrackId),
    Generate(CaptionTrackId, bool),
    AddCue(CaptionTrackId),
    Text(CaptionTrackId, CueId, Change<String>),
    Times(CaptionTrackId, CueId, Change<(Time, Time)>),
    Remove(CaptionTrackId, CueId),
    Look(CaptionTrackId, Change<Look>),
    Seek(Time),
}

#[derive(Default)]
pub struct Captions {
    track: Option<CaptionTrackId>,
    acts: Vec<Act>,
    confirm_replace: bool,
    /// The caption track last picked on the timeline; a new pick brings it up here.
    seen_pick: Option<CaptionTrackId>,
}

impl Panel for Captions {
    fn title(&self) -> &str {
        "Captions"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        self.draw(ui, cx);
        self.apply(cx);
    }
}

impl Captions {
    fn draw(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let s = cx.sequence();
        if cx.selection.caption_track != self.seen_pick {
            self.seen_pick = cx.selection.caption_track;
            if self.seen_pick.is_some() {
                self.track = self.seen_pick;
            }
        }
        if self.track.map(|id| !s.captions.iter().any(|c| c.id == id)).unwrap_or(true) {
            self.track = s.captions.first().map(|c| c.id);
        }
        let rate = s.settings.rate;
        let can_generate = cx.panels.hooks.transcripts.is_some();
        style::toolbar(ui, |ui| {
            egui::ComboBox::from_id_salt("cap_track").width(150.0).selected_text(egui::RichText::new(s.captions.iter().find(|c| Some(c.id) == self.track).map(|c| c.name.as_str()).unwrap_or("No caption track")).font(style::small())).show_ui(ui, |ui| {
                for c in &s.captions {
                    if ui.selectable_label(Some(c.id) == self.track, format!("{}  ({} cues)", c.name, c.cues.len())).clicked() {
                        self.track = Some(c.id);
                    }
                }
            });
            if style::icon_button(ui, Icon::Plus, false, "New caption track").clicked() {
                self.acts.push(Act::NewTrack);
            }
            if let Some(id) = self.track {
                if style::icon_button(ui, Icon::Trash, false, "Delete this caption track").clicked() {
                    self.acts.push(Act::DeleteTrack(id));
                }
            }
            ui.separator();
            ui.add_enabled_ui(can_generate, |ui| {
                let r = style::button(ui, "Generate from Transcript").on_disabled_hover_text("Transcripts aren't connected in this build");
                if r.clicked() {
                    match self.track.and_then(|id| s.captions.iter().find(|c| c.id == id)) {
                        Some(t) if !t.cues.is_empty() => self.confirm_replace = true,
                        Some(t) => self.acts.push(Act::Generate(t.id, true)),
                        None => self.acts.push(Act::Generate(CaptionTrackId(0), false)),
                    }
                }
            });
            if self.confirm_replace {
                ui.label(egui::RichText::new("Replace its cues?").font(style::small()).color(style::WARN));
                if style::button(ui, "Replace").clicked() {
                    if let Some(id) = self.track {
                        self.acts.push(Act::Generate(id, true));
                    }
                    self.confirm_replace = false;
                }
                if style::button(ui, "New Track").clicked() {
                    self.acts.push(Act::Generate(CaptionTrackId(0), false));
                    self.confirm_replace = false;
                }
                if style::button(ui, "Cancel").clicked() {
                    self.confirm_replace = false;
                }
            }
        });
        let Some(t) = self.track.and_then(|id| s.captions.iter().find(|c| c.id == id)) else {
            style::empty_note(ui, "No captions", "Make a caption track with +, or generate one from the transcript.");
            return;
        };

        // Style.
        let (open, _) = style::section(ui, Id::unique(("cap_style", t.id)), "Style", false, |_| {});
        if open {
            let look = Look::of(t);
            let mut new: Option<Look> = None;
            let id = Id::unique(("cap_look", t.id));
            row(ui, "Name", |ui| {
                let mut n = t.name.clone();
                if ui.add(egui::TextEdit::singleline(&mut n).font(style::small()).desired_width(ui.available_width())).changed() {
                    new = Some(Look { name: n, ..look.clone() });
                }
            });
            row(ui, "Look", |ui| {
                for (l, name) in [(CaptionLook::Subtitle, "Subtitle"), (CaptionLook::Highlight, "Highlight"), (CaptionLook::WordPop, "Word Pop")] {
                    if ui.selectable_label(t.look == l, egui::RichText::new(name).font(style::small())).clicked() && t.look != l {
                        new = Some(Look { look: l, ..look.clone() });
                    }
                }
            });
            row(ui, "Highlight", |ui| {
                let mut on = t.highlight.is_some();
                if ui.checkbox(&mut on, "").changed() {
                    new = Some(Look { highlight: on.then_some(Rgba::rgb(1.0, 0.84, 0.2)), ..look.clone() });
                }
                if let Some(c) = t.highlight {
                    if let Some(nc) = color_button(ui, c) {
                        new = Some(Look { highlight: Some(nc), ..look.clone() });
                    }
                }
                ui.add_space(12.0);
                let mut burn = t.burn_in;
                if ui.checkbox(&mut burn, egui::RichText::new("Burn in").font(style::small())).on_hover_text("Off: exported as an SRT next to the video only").changed() {
                    new = Some(Look { burn_in: burn, ..look.clone() });
                }
                let mut en = t.enabled;
                if ui.checkbox(&mut en, egui::RichText::new("Show").font(style::small())).changed() {
                    new = Some(Look { enabled: en, ..look.clone() });
                }
            });
            let frame = [s.settings.width as f64, s.settings.height as f64];
            row(ui, "Position", |ui| {
                let w = (ui.available_width() - 6.0) / 2.0;
                for k in 0..2 {
                    if let (_, Some(v)) = ValueSlider::new(t.position[k], -0.5, 1.5).soft(Some((0.0, 1.0))).step(1.0 / frame[k]).scale(frame[k]).unit("px").decimals(0).width(w).show(ui, id.with(("pos", k))) {
                        let mut pos = t.position;
                        pos[k] = v;
                        new = Some(Look { position: pos, ..look.clone() });
                    }
                }
            });
            let fonts: &[String] = cx.panels.hooks.fonts.as_ref().map(|f| f.families()).unwrap_or(&[]);
            if let Some(st) = text_style_ui(ui, id.with("text"), &t.style, fonts) {
                new = Some(Look { style: st, ..look.clone() });
            }
            let ch = edit::track(ui, id, &look, new);
            if !ch.is_none() {
                self.acts.push(Act::Look(t.id, ch));
            }
            style::rule(ui);
        }

        // Cues.
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(crate::dialogs::phone::plural(t.cues.len(), "cue")).font(style::small()).color(style::dim(ui)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if style::glyph_button(ui, "add", "Cue at Playhead").clicked() {
                    self.acts.push(Act::AddCue(t.id));
                }
            });
        });
        let now = cx.playhead;
        let row_h = ROW_H + 2.0;
        egui::ScrollArea::vertical().id_salt("cues").auto_shrink([false, false]).show_rows(ui, row_h, t.cues.len(), |ui, range| {
            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
            for i in range {
                let q = &t.cues[i];
                let current = now >= q.start && now < q.end;
                ui.horizontal(|ui| {
                    ui.set_height(row_h);
                    let full = ui.max_rect();
                    if current {
                        ui.painter().rect_filled(egui::Rect::from_min_size(full.min, vec2(full.width(), row_h)), 2.0, style::selected_fill(ui).gamma_multiply(0.35));
                    }
                    let (nr, nresp) = ui.allocate_exact_size(vec2(30.0, row_h), Sense::click());
                    ui.painter().text(pos2(nr.right() - 4.0, nr.center().y), egui::Align2::RIGHT_CENTER, format!("{}", i + 1), style::small(), style::dim(ui));
                    if nresp.on_hover_text("Go to this caption").clicked() {
                        self.acts.push(Act::Seek(q.start));
                    }
                    let tid = Id::unique(("cue_t", q.id));
                    let (_, ns) = timecode::timecode_field(ui, tid.with("in"), q.start, rate, 84.0);
                    let (_, ne) = timecode::timecode_field(ui, tid.with("out"), q.end, rate, 84.0);
                    let new = match (ns, ne) {
                        (Some(a), _) => Some((a, q.end - q.start + a)),
                        (None, Some(b)) => Some((q.start, b)),
                        _ => None,
                    };
                    let ch = edit::track(ui, tid, &(q.start, q.end), new);
                    if !ch.is_none() {
                        self.acts.push(Act::Times(t.id, q.id, ch));
                    }
                    let mut text = q.text.clone();
                    let r = ui.add(egui::TextEdit::singleline(&mut text).font(style::body()).desired_width(ui.available_width() - 24.0));
                    let ch = edit::track_with(ui, r.id, &q.text, r.changed().then_some(text), r.has_focus());
                    if !ch.is_none() {
                        self.acts.push(Act::Text(t.id, q.id, ch));
                    }
                    if style::icon_button(ui, Icon::Trash, false, "Delete caption").clicked() {
                        self.acts.push(Act::Remove(t.id, q.id));
                    }
                });
            }
        });
    }

    fn apply(&mut self, cx: &mut AppCtx) {
        let seq = cx.seq;
        for a in std::mem::take(&mut self.acts) {
            match a {
                Act::NewTrack => {
                    let n = cx.sequence().captions.len() + 1;
                    let t = new_track(&cx.project, &format!("Captions {n}"));
                    let id = t.id;
                    if cx.edit("New caption track", |p| Ok(p.seq_mut(seq)?.captions.push(t))).is_some() {
                        self.track = Some(id);
                    }
                }
                Act::DeleteTrack(id) => {
                    cx.edit("Delete caption track", |p| {
                        let s = p.seq_mut(seq)?;
                        s.captions.retain(|c| c.id != id);
                        Ok(())
                    });
                }
                Act::Generate(id, replace) => {
                    let words = timeline_words(cx);
                    if words.is_empty() {
                        cx.commands.push(Command::Status("No transcript words on the timeline yet".into()));
                        continue;
                    }
                    let cues = build_cues(&words, CueOpts::default());
                    let n = cues.len();
                    let made = cx.edit("Generate captions", |p| {
                        let fresh: Vec<Cue> = cues.into_iter().map(|(start, end, text, words)| Cue { id: p.alloc(), start, end, text, words }).collect();
                        if replace {
                            track_mut(p, seq, id)?.cues = fresh;
                            Ok(id)
                        } else {
                            let k = p.seq(seq)?.captions.len() + 1;
                            let mut t = new_track(p, &format!("Captions {k}"));
                            t.cues = fresh;
                            let tid = t.id;
                            p.seq_mut(seq)?.captions.push(t);
                            Ok(tid)
                        }
                    });
                    if let Some(tid) = made {
                        self.track = Some(tid);
                        cx.commands.push(Command::Status(format!("Made {n} captions")));
                    }
                }
                Act::AddCue(id) => {
                    let at = cx.playhead;
                    cx.edit("Add caption", |p| {
                        let q: CueId = p.alloc();
                        insert_cue(track_mut(p, seq, id)?, q, at, at + Time::from_secs(2.0), "Caption")
                    });
                }
                Act::Text(t, q, ch) => edit::apply(cx, "Edit caption", ch, |p, s| set_cue_text(track_mut(p, seq, t)?, q, &s)),
                Act::Times(t, q, ch) => edit::apply(cx, "Retime caption", ch, |p, (a, b)| set_cue_times(track_mut(p, seq, t)?, q, a, b)),
                Act::Remove(t, q) => {
                    cx.edit("Delete caption", |p| remove_cue(track_mut(p, seq, t)?, q));
                }
                Act::Look(t, ch) => edit::apply(cx, "Caption style", ch, |p, l| {
                    l.put(track_mut(p, seq, t)?);
                    Ok(())
                }),
                Act::Seek(t) => cx.commands.push(Command::Seek(t)),
            }
        }
    }
}

/// The timeline's words, from the transcripts that are loaded.
fn timeline_words(cx: &mut AppCtx) -> Vec<TWord> {
    let Some(src) = cx.panels.hooks.transcripts.as_mut() else { return Vec::new() };
    let s = cx.project.sequence(cx.seq).expect("sequence");
    let (clips, _) = transcript::spoken_clips(s);
    let mut out = Vec::new();
    for c in &clips {
        if let TranscriptState::Ready(w) = src.words(c.media) {
            transcript::map_words(c, w, &mut out);
        }
    }
    out.sort_by_key(|w| w.start);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: f64) -> Time {
        Time::from_secs(s)
    }

    fn track() -> CaptionTrack {
        let p = Project::new("t");
        new_track(&p, "C")
    }

    #[test]
    fn cues_keep_order_and_room() {
        let mut t = track();
        insert_cue(&mut t, CueId(1), secs(5.0), secs(7.0), "b").unwrap();
        insert_cue(&mut t, CueId(2), secs(1.0), secs(9.0), "a").unwrap();
        assert_eq!(t.cues[0].id, CueId(2));
        assert_eq!(t.cues[0].end, secs(5.0), "stops at the next cue");
        assert!(insert_cue(&mut t, CueId(3), secs(6.0), secs(8.0), "x").is_err());
        set_cue_times(&mut t, CueId(1), secs(3.0), secs(12.0)).unwrap();
        assert_eq!((t.cues[1].start, t.cues[1].end), (secs(5.0), secs(12.0)), "can't start inside the cue before");
        set_cue_times(&mut t, CueId(2), secs(2.0), secs(2.05)).unwrap();
        assert_eq!(t.cues[0].end - t.cues[0].start, MIN_CUE);
        remove_cue(&mut t, CueId(2)).unwrap();
        assert_eq!(t.cues.len(), 1);
    }

    #[test]
    fn text_edits_keep_word_timing_when_they_can() {
        let mut t = track();
        insert_cue(&mut t, CueId(1), secs(0.0), secs(2.0), "top shelf").unwrap();
        t.cues[0].words = vec![Word { start: secs(0.0), end: secs(0.5), text: "top".into() }, Word { start: secs(0.6), end: secs(1.2), text: "shelf".into() }];
        set_cue_text(&mut t, CueId(1), "TOP SHELF").unwrap();
        assert_eq!(t.cues[0].words[1].text, "SHELF");
        set_cue_times(&mut t, CueId(1), secs(1.0), secs(3.0)).unwrap();
        assert_eq!(t.cues[0].words[1].start, secs(1.6), "words move with the cue");
        set_cue_text(&mut t, CueId(1), "what a shot").unwrap();
        assert!(t.cues[0].words.is_empty());
    }

    #[test]
    fn cues_from_words() {
        let mk = |a: f64, b: f64, t: &str| TWord { start: secs(a), end: secs(b), text: t.into(), filler: false };
        let words = vec![
            mk(0.0, 0.3, "He"),
            mk(0.35, 0.6, "shoots,"),
            mk(0.65, 1.0, "he"),
            mk(1.05, 1.5, "scores."),
            mk(1.6, 2.0, "What"),
            mk(2.05, 2.2, "a"),
            mk(2.25, 2.6, "game"),
            mk(4.0, 4.4, "tonight"),
        ];
        let cues = build_cues(&words, CueOpts::default());
        let texts: Vec<&str> = cues.iter().map(|c| c.2.as_str()).collect();
        assert_eq!(texts, vec!["He shoots, he scores.", "What a game", "tonight"]);
        assert_eq!(cues[1].0, secs(1.6));
        assert_eq!(cues[1].1, secs(2.6));
        assert_eq!(cues[1].3.len(), 3);
        let tight = build_cues(&words, CueOpts { max_chars: 10, ..CueOpts::default() });
        assert!(tight.iter().all(|c| c.2.chars().count() <= 10 || c.3.len() == 1));
    }
}
