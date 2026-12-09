//! Transcript and text-based editing. Shows the words of the timeline (each spoken clip's
//! transcript placed where the clip sits) or of one clip. Click a word to seek, drag or
//! Shift+click to select, Delete to ripple-delete the selected words from every track, search,
//! and filler words (um, uh, like) are tinted with a one-click "Cut fillers".

use super::hooks::TranscriptState;
use super::style::{self, Icon, ROW_H};
use crate::ctx::{AppCtx, Command};
use crate::panel::Panel;
use eframe::egui::{self, Color32, Id, Rect, Sense, Stroke, Ui, pos2, vec2};
use razor_core::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// A word placed in the time base the panel shows (timeline time, or source time in clip mode).
#[derive(Clone, Debug, PartialEq)]
pub struct TWord {
    pub start: Time,
    pub end: Time,
    pub text: String,
    pub filler: bool,
}

/// A clip whose transcript maps onto the timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpokenClip {
    pub item: ItemId,
    pub media: MediaId,
    pub start: Time,
    pub duration: Time,
    pub source_in: Time,
    pub rate: f64,
}

pub const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "er", "erm", "ah", "hmm", "mm", "like"];

pub fn is_filler(word: &str) -> bool {
    let w: String = word.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    FILLERS.contains(&w.as_str())
}

/// Audio clips on the timeline whose words can be placed: media audio, forward constant
/// speed. Duplicates (a file's second audio stream lined up with its first) count once.
pub fn spoken_clips(s: &Sequence) -> (Vec<SpokenClip>, usize) {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut skipped = 0;
    for t in &s.audio_tracks {
        for it in &t.items {
            let ItemKind::Media { media, source_in, speed, stream: Stream::Audio { .. } } = &it.kind else { continue };
            if speed.reverse || !speed.remap.is_empty() || speed.rate <= 0.0 {
                skipped += 1;
                continue;
            }
            if seen.insert((*media, it.start, *source_in, it.duration)) {
                out.push(SpokenClip { item: it.id, media: *media, start: it.start, duration: it.duration, source_in: *source_in, rate: speed.rate });
            }
        }
    }
    out.sort_by_key(|c| c.start);
    (out, skipped)
}

/// Place a clip's source-time words on the timeline. Words whose middle falls outside the
/// part of the source the clip uses are left out; the rest are clipped to it.
pub fn map_words(c: &SpokenClip, words: &[Word], out: &mut Vec<TWord>) {
    let span = c.duration.scale(c.rate);
    let (lo, hi) = (c.source_in, c.source_in + span);
    let to_tl = |t: Time| c.start + (t - c.source_in).scale(1.0 / c.rate);
    for w in words {
        let mid = Time((w.start.0 + w.end.0) / 2);
        if mid < lo || mid >= hi {
            continue;
        }
        out.push(TWord { start: to_tl(w.start.max(lo)), end: to_tl(w.end.min(hi)), text: w.text.clone(), filler: is_filler(&w.text) });
    }
}

/// Timeline ranges covering the selected words: each run of consecutive words is one range
/// from its first word's start to its last word's end; overlapping ranges merge. Ascending.
pub fn ranges_for(words: &[TWord], sel: &[usize]) -> Vec<TimeRange> {
    let mut idx: Vec<usize> = sel.iter().copied().filter(|&i| i < words.len()).collect();
    idx.sort_unstable();
    idx.dedup();
    let mut out: Vec<TimeRange> = Vec::new();
    let mut i = 0;
    while i < idx.len() {
        let mut j = i;
        while j + 1 < idx.len() && idx[j + 1] == idx[j] + 1 {
            j += 1;
        }
        let r = TimeRange::new(words[idx[i]].start, words[idx[j]].end);
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
        i = j + 1;
    }
    out.retain(|r| !r.is_empty());
    out
}

/// Cut the ranges out of the sequence on every unlocked track (so sync holds), last first so
/// earlier ranges stay put.
pub fn ripple_delete_ranges(p: &mut Project, seq: SequenceId, ranges: &[TimeRange]) -> EditResult<()> {
    for r in ranges.iter().rev() {
        p.ripple_delete_range(seq, *r, &[])?;
    }
    Ok(())
}

/// Word index ranges matching a (possibly multi-word) query, case-insensitive.
pub fn search(words: &[TWord], query: &str) -> Vec<Range<usize>> {
    let toks: Vec<&str> = query.split_whitespace().collect();
    if toks.is_empty() {
        return Vec::new();
    }
    let n = toks.len();
    (0..words.len().saturating_sub(n - 1)).filter(|&i| toks.iter().enumerate().all(|(k, t)| style::contains_ci(&words[i + k].text, t))).map(|i| i..i + n).collect()
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Mode {
    Timeline,
    Clip,
}

#[derive(Clone, PartialEq)]
struct Key {
    revision: u64,
    generation: u64,
    mode: Mode,
    media: Option<MediaId>,
}

struct Line {
    words: Range<usize>,
    /// First line of a paragraph (shows its time).
    para: bool,
}

pub struct Transcript {
    mode: Mode,
    key: Option<Key>,
    words: Vec<TWord>,
    widths: Vec<f32>,
    /// Measured word widths by text. Rebuilds (every revision) reuse them instead of shaping
    /// every word of the transcript again.
    measured: HashMap<String, f32>,
    status: Vec<String>,
    lines: Vec<Line>,
    lines_w: f32,
    sel: Option<(usize, usize)>,
    query: String,
    hits: Vec<Range<usize>>,
    hit_at: usize,
    show_fillers: bool,
    clip: Option<MediaId>,
}

impl Default for Transcript {
    fn default() -> Self {
        Transcript {
            mode: Mode::Timeline,
            key: None,
            words: Vec::new(),
            widths: Vec::new(),
            measured: HashMap::new(),
            status: Vec::new(),
            lines: Vec::new(),
            lines_w: 0.0,
            sel: None,
            query: String::new(),
            hits: Vec::new(),
            hit_at: 0,
            show_fillers: true,
            clip: None,
        }
    }
}

const GUTTER: f32 = 82.0;
const LINE_H: f32 = 20.0;
const PARA_GAP: Time = Time(705_600_000 + 705_600_000 / 5);

impl Transcript {
    fn rebuild(&mut self, cx: &mut AppCtx) {
        let Some(src) = cx.panels.hooks.transcripts.as_mut() else { return };
        let media = match self.mode {
            Mode::Timeline => None,
            Mode::Clip => cx.selection.media.first().copied().or(cx.source.map(|s| s.0)),
        };
        let key = Key { revision: cx.project.revision, generation: src.generation(), mode: self.mode, media };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.words.clear();
        self.status.clear();
        self.clip = media;
        match self.mode {
            Mode::Timeline => {
                let s = cx.project.sequence(cx.seq).expect("sequence");
                let (clips, skipped) = spoken_clips(s);
                let (mut pending, mut missing) = (0, 0);
                for c in &clips {
                    match src.words(c.media) {
                        TranscriptState::Ready(w) => map_words(c, w, &mut self.words),
                        TranscriptState::Pending => pending += 1,
                        TranscriptState::Missing => missing += 1,
                        TranscriptState::Failed(e) => self.status.push(format!("Transcript failed: {e}")),
                    }
                }
                self.words.sort_by_key(|w| w.start);
                if clips.is_empty() {
                    self.status.push("No audio clips on the timeline.".into());
                }
                if pending > 0 {
                    self.status.push(format!("{pending} clip(s) still transcribing on the helper."));
                }
                if missing > 0 {
                    self.status.push(format!("{missing} clip(s) have no transcript yet (Media bin: right-click, Analyze on Helper, Transcript)."));
                }
                if skipped > 0 {
                    self.status.push(format!("{skipped} reversed or speed-ramped clip(s) left out."));
                }
            }
            Mode::Clip => match media {
                None => self.status.push("Select a clip in the Media bin.".into()),
                Some(m) => match src.words(m) {
                    TranscriptState::Ready(w) => self.words.extend(w.iter().map(|w| TWord { start: w.start, end: w.end, text: w.text.clone(), filler: is_filler(&w.text) })),
                    TranscriptState::Pending => self.status.push("Transcribing on the helper...".into()),
                    TranscriptState::Missing => self.status.push("No transcript yet (Media bin: right-click, Analyze on Helper, Transcript).".into()),
                    TranscriptState::Failed(e) => self.status.push(format!("Transcript failed: {e}")),
                },
            },
        }
        self.key = Some(key);
        self.widths.clear();
        self.lines.clear();
        self.lines_w = 0.0;
        self.sel = None;
        self.hits = search(&self.words, &self.query);
    }

    fn layout(&mut self, ui: &Ui, width: f32) {
        if self.widths.len() != self.words.len() {
            let font = style::body();
            if self.measured.len() > 50_000 {
                self.measured.clear();
            }
            let measured = &mut self.measured;
            self.widths = self
                .words
                .iter()
                .map(|w| match measured.get(&w.text) {
                    Some(x) => *x,
                    None => {
                        let x = ui.painter().layout_no_wrap(w.text.clone(), font.clone(), Color32::WHITE).size().x;
                        measured.insert(w.text.clone(), x);
                        x
                    }
                })
                .collect();
        }
        if (self.lines_w - width).abs() < 0.5 && !self.lines.is_empty() {
            return;
        }
        self.lines.clear();
        self.lines_w = width;
        let space = 4.0;
        let avail = (width - GUTTER - 8.0).max(60.0);
        let mut start = 0;
        let mut x = 0.0;
        let mut para = true;
        for i in 0..self.words.len() {
            let gap_break = i > 0 && self.words[i].start - self.words[i - 1].end > PARA_GAP;
            let w = self.widths[i];
            if i > start && (gap_break || x + w > avail) {
                self.lines.push(Line { words: start..i, para });
                para = gap_break;
                start = i;
                x = 0.0;
            }
            x += w + space;
        }
        if start < self.words.len() {
            self.lines.push(Line { words: start..self.words.len(), para });
        }
    }

    fn selected(&self) -> Vec<usize> {
        match self.sel {
            Some((a, b)) => (a.min(b)..=a.max(b)).collect(),
            None => Vec::new(),
        }
    }
}

impl Panel for Transcript {
    fn title(&self) -> &str {
        "Transcript"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        if cx.panels.hooks.transcripts.is_none() {
            style::empty_note(ui, "Transcripts not connected", "Transcripts come from background analysis, which isn't hooked up in this build.");
            return;
        }
        self.rebuild(cx);
        let mut delete: Option<Vec<usize>> = None;
        let mut seek: Option<Time> = None;
        let mut set_inout: Option<(Time, Time)> = None;

        style::toolbar(ui, |ui| {
            for (m, name) in [(Mode::Timeline, "Timeline"), (Mode::Clip, "Clip")] {
                if ui.selectable_label(self.mode == m, egui::RichText::new(name).font(style::small())).clicked() && self.mode != m {
                    self.mode = m;
                    self.key = None;
                }
            }
            ui.separator();
            let (r, _) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::hover());
            style::paint_icon(ui.painter(), r, Icon::Search, style::dim(ui));
            let resp = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Find words").font(style::small()).desired_width(140.0));
            if resp.changed() {
                self.hits = search(&self.words, &self.query);
                self.hit_at = 0;
            }
            if !self.query.is_empty() {
                ui.label(egui::RichText::new(if self.hits.is_empty() { "0".to_string() } else { format!("{}/{}", self.hit_at + 1, self.hits.len()) }).font(style::small()).color(style::dim(ui)));
                let go = |i: usize, this: &mut Transcript, seek: &mut Option<Time>| {
                    if let Some(h) = this.hits.get(i) {
                        this.hit_at = i;
                        this.sel = Some((h.start, h.end - 1));
                        *seek = Some(this.words[h.start].start);
                    }
                };
                if style::icon_button(ui, Icon::Prev, false, "Previous match").clicked() && !self.hits.is_empty() {
                    go((self.hit_at + self.hits.len() - 1) % self.hits.len(), self, &mut seek);
                }
                if style::icon_button(ui, Icon::Next, false, "Next match (Enter)").clicked() || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    if !self.hits.is_empty() {
                        go((self.hit_at + 1) % self.hits.len(), self, &mut seek);
                    }
                }
            }
            ui.separator();
            let n_fill = self.words.iter().filter(|w| w.filler).count();
            ui.checkbox(&mut self.show_fillers, egui::RichText::new(format!("Fillers ({n_fill})")).font(style::small()));
            if self.mode == Mode::Timeline {
                ui.add_enabled_ui(n_fill > 0, |ui| {
                    if style::button(ui, "Cut Fillers").on_hover_text("Ripple-delete every filler word on all tracks").clicked() {
                        delete = Some(self.words.iter().enumerate().filter(|(_, w)| w.filler).map(|(i, _)| i).collect());
                    }
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let sel = self.selected();
                if !sel.is_empty() {
                    if self.mode == Mode::Timeline {
                        if style::button(ui, "Delete").on_hover_text("Ripple-delete the selected words (Delete)").clicked() {
                            delete = Some(sel.clone());
                        }
                    } else if style::button(ui, "Set In/Out").on_hover_text("Mark the selected words as the source in and out").clicked() {
                        set_inout = Some((self.words[sel[0]].start, self.words[*sel.last().unwrap()].end));
                    }
                    ui.label(egui::RichText::new(format!("{} words", sel.len())).font(style::small()).color(style::dim(ui)));
                }
            });
        });
        for s in &self.status {
            ui.label(egui::RichText::new(s).font(style::small()).color(style::WARN));
        }
        if self.words.is_empty() {
            if self.status.is_empty() {
                style::empty_note(ui, "No words", "Nothing has been said here.");
            }
            return;
        }

        let width = ui.available_width();
        self.layout(ui, width);
        let now = match self.mode {
            Mode::Timeline => cx.playhead,
            Mode::Clip => cx.source_time,
        };
        let rate = cx.sequence().settings.rate;
        let current = self.words.partition_point(|w| w.start <= now).checked_sub(1).filter(|&i| self.words[i].end > now);
        let hit_set: HashSet<usize> = self.hits.iter().flat_map(|r| r.clone()).collect();
        let (sel_lo, sel_hi) = self.sel.map(|(a, b)| (a.min(b), a.max(b))).unwrap_or((usize::MAX, 0));
        let drag_id = Id::unique("transcript_drag");
        let mut hovered_word: Option<usize> = None;
        let mut clicked_word: Option<usize> = None;
        let mut drag_started_on: Option<usize> = None;
        let (shift, down) = ui.input(|i| (i.modifiers.shift, i.pointer.primary_down()));
        let font = style::body();

        let area = egui::ScrollArea::vertical().id_salt("transcript_scroll").auto_shrink([false, false]).show_rows(ui, LINE_H, self.lines.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for li in range {
                let line = &self.lines[li];
                let (rect, resp) = ui.allocate_exact_size(vec2(width, LINE_H), Sense::click_and_drag());
                let p = ui.painter();
                if line.para {
                    let t = self.words[line.words.start].start;
                    p.text(pos2(rect.left() + 2.0, rect.center().y), egui::Align2::LEFT_CENTER, t.timecode(rate), egui::FontId::monospace(9.5), style::dim(ui));
                }
                let mut x = rect.left() + GUTTER;
                let hover = resp.hover_pos();
                for i in line.words.clone() {
                    let w = &self.words[i];
                    let ww = self.widths[i];
                    let wr = Rect::from_min_size(pos2(x - 2.0, rect.top() + 1.0), vec2(ww + 4.0, LINE_H - 2.0));
                    let is_sel = i >= sel_lo && i <= sel_hi;
                    if is_sel {
                        p.rect_filled(wr, 2.0, style::selected_fill(ui).gamma_multiply(0.7));
                    } else if hit_set.contains(&i) {
                        p.rect_filled(wr, 2.0, Color32::from_rgba_unmultiplied(230, 190, 60, 70));
                    }
                    let col = if Some(i) == current {
                        Color32::WHITE
                    } else if w.filler && self.show_fillers {
                        style::WARN
                    } else {
                        style::text(ui).gamma_multiply(0.9)
                    };
                    if Some(i) == current {
                        p.hline(wr.x_range(), wr.bottom(), Stroke::new(2.0, style::PLAYHEAD));
                    }
                    p.text(pos2(x, rect.center().y), egui::Align2::LEFT_CENTER, &w.text, font.clone(), col);
                    if let Some(h) = hover {
                        if h.x >= wr.left() && h.x < wr.right() + 2.0 {
                            hovered_word = Some(i);
                        }
                    }
                    x += ww + 4.0;
                }
                // Past the last word on a line counts as the last word.
                if hover.is_some() && hovered_word.is_none() {
                    hovered_word = Some(line.words.end - 1);
                }
                if resp.clicked() {
                    clicked_word = hovered_word;
                }
                if resp.drag_started() {
                    drag_started_on = hovered_word;
                }
            }
        });
        // Dragging across lines: the word under the pointer is the selection end.
        let dragging = ui.data(|d| d.get_temp::<bool>(drag_id)).unwrap_or(false);
        if let Some(i) = drag_started_on {
            self.sel = Some((i, i));
            ui.data_mut(|d| d.insert_temp(drag_id, true));
        } else if dragging && down {
            if let (Some(i), Some((a, _))) = (hovered_word, self.sel) {
                self.sel = Some((a, i));
            }
        } else if dragging {
            ui.data_mut(|d| d.insert_temp(drag_id, false));
        }
        if let Some(i) = clicked_word {
            match (shift, self.sel) {
                (true, Some((a, _))) => self.sel = Some((a, i)),
                _ => {
                    self.sel = Some((i, i));
                    seek = Some(self.words[i].start);
                }
            }
        }
        let hovered = ui.rect_contains_pointer(area.inner_rect);
        // Consumed, so the timeline's own Delete shortcut doesn't fire as well.
        if hovered && self.mode == Mode::Timeline && self.sel.is_some() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete) || i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)) {
            delete = Some(self.selected());
        }
        if hovered && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.sel = None;
        }

        if let Some(t) = seek {
            match self.mode {
                Mode::Timeline => cx.commands.push(Command::Seek(t)),
                Mode::Clip => {
                    if let Some(m) = self.clip {
                        if cx.source.map(|s| s.0) != Some(m) {
                            cx.commands.push(Command::OpenSource(m));
                        }
                        cx.source_time = t;
                    }
                }
            }
        }
        if let (Some((a, b)), Some(m)) = (set_inout, self.clip) {
            cx.source = Some((m, Some(a), Some(b)));
            cx.source_time = a;
        }
        if let Some(sel) = delete {
            let ranges = ranges_for(&self.words, &sel);
            if !ranges.is_empty() {
                let seq = cx.seq;
                let n = sel.len();
                if cx.edit(&format!("Delete {n} word{}", if n == 1 { "" } else { "s" }), |p| ripple_delete_ranges(p, seq, &ranges)).is_some() {
                    self.sel = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: f64) -> Time {
        Time::from_secs(s)
    }

    fn word(a: f64, b: f64, t: &str) -> Word {
        Word { start: secs(a), end: secs(b), text: t.into() }
    }

    /// 20 s talking-head clip with linked audio; its transcript in source time.
    fn setup(at: f64, source_in: f64, dur: f64) -> (Project, SequenceId, MediaId, Vec<Word>) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: "talk.mp4".into(),
            name: "talk".into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Video,
                duration: secs(20.0),
                video: Some(VideoInfo { width: 1080, height: 1920, ..Default::default() }),
                audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
                container: "mp4".into(),
                creation_time: None,
                timecode: None,
                file_size: 0,
            },
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        });
        let s = p.sequence(seq).unwrap();
        let (v1, a1) = (s.video_tracks[0].id, s.audio_tracks[0].id);
        p.add_clip(seq, id, Some(TimeRange::at(secs(source_in), secs(dur))), secs(at), Some(v1), Some(a1), ops::PlaceMode::Overwrite).unwrap();
        let words = vec![word(2.0, 2.4, "So"), word(2.5, 2.8, "um"), word(2.9, 3.3, "this"), word(3.4, 3.7, "is"), word(3.8, 4.3, "the"), word(4.4, 5.0, "play"), word(9.0, 9.5, "late")];
        (p, seq, id, words)
    }

    #[test]
    fn words_land_where_the_clip_sits() {
        // Clip uses source 2..8 s and sits at 10 s on the timeline.
        let (p, seq, _, words) = setup(10.0, 2.0, 6.0);
        let (clips, skipped) = spoken_clips(p.sequence(seq).unwrap());
        assert_eq!((clips.len(), skipped), (1, 0));
        let mut out = Vec::new();
        map_words(&clips[0], &words, &mut out);
        assert_eq!(out.len(), 6, "the word at 9 s is outside the clip");
        assert_eq!(out[0].start, secs(10.0));
        assert_eq!(out[1].text, "um");
        assert!(out[1].filler);
        assert_eq!(out[5].end, secs(13.0));
    }

    #[test]
    fn deleting_words_ripples_the_timeline() {
        let (mut p, seq, _, words) = setup(10.0, 2.0, 6.0);
        let (clips, _) = spoken_clips(p.sequence(seq).unwrap());
        let mut tw = Vec::new();
        map_words(&clips[0], &words, &mut tw);
        // Cut "um" (0.3 s) and "this is" (2.9..3.7 -> 10.9..11.7 on the timeline).
        let ranges = ranges_for(&tw, &[1, 2, 3]);
        assert_eq!(ranges, vec![TimeRange::new(secs(10.5), secs(11.7))]);
        let fill = ranges_for(&tw, &[1, 4]);
        assert_eq!(fill.len(), 2, "runs that don't touch stay separate");
        ripple_delete_ranges(&mut p, seq, &fill).unwrap();
        let s = p.sequence(seq).unwrap();
        // 6 s clip minus 0.3 s and 0.5 s, video and audio both.
        for t in [&s.video_tracks[0], &s.audio_tracks[0]] {
            let total: Time = t.items.iter().map(|i| i.duration).fold(Time::ZERO, |a, b| a + b);
            assert_eq!(total, secs(5.2));
            assert_eq!(t.items.len(), 3);
            assert_eq!(t.items.last().unwrap().end(), secs(15.2));
        }
        // The words after the cut now map 0.8 s earlier.
        let (clips, _) = spoken_clips(s);
        let mut again = Vec::new();
        for c in &clips {
            map_words(c, &words, &mut again);
        }
        again.sort_by_key(|w| w.start);
        let texts: Vec<&str> = again.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, vec!["So", "this", "is", "play"]);
        // "play" ended at 13.0 before; 0.8 s came out ahead of it.
        assert_eq!(again.last().unwrap().end, secs(12.2));
    }

    #[test]
    fn search_and_fillers() {
        let tw: Vec<TWord> = ["So", "um,", "TOP", "shelf", "like", "top", "corner"].iter().enumerate().map(|(i, t)| TWord { start: secs(i as f64), end: secs(i as f64 + 0.5), text: t.to_string(), filler: is_filler(t) }).collect();
        assert_eq!(search(&tw, "top shelf"), vec![2..4]);
        assert_eq!(search(&tw, "top").len(), 2);
        assert!(search(&tw, "  ").is_empty());
        assert_eq!(tw.iter().filter(|w| w.filler).count(), 2, "um, and like");
        assert!(!is_filler("umbrella"));
    }
}
