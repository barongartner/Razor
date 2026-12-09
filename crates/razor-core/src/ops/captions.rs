//! Captions: caption tracks and cues, readable cues built from transcript words, split, merge,
//! shift, style and look. Cue times are sequence time. Cues on a track are sorted and never
//! overlap; every op here keeps that.

use super::common::*;
use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Rate, Time, TimeRange};
use crate::value::Rgba;
use crate::EditResult;
use serde::{Deserialize, Serialize};

/// How transcript words become cues. The defaults follow broadcast subtitle practice
/// (42 characters, two lines, 17 characters a second, two-frame gaps).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CueRules {
    pub max_chars_per_line: usize,
    pub max_lines: usize,
    /// A cue never runs longer than this.
    pub max_duration: Time,
    /// A cue stays up at least this long (it lingers past its last word when there's room).
    pub min_duration: Time,
    /// Reading speed: a cue stays up at least `chars / max_cps` seconds when there's room.
    pub max_cps: f64,
    /// Space left between one cue and the next.
    pub min_gap: Time,
    /// A silence this long between words always starts a new cue.
    pub pause: Time,
    /// Gaps between cues shorter than this close down to `min_gap`, so captions don't blink.
    pub chain_gap: Time,
}

impl Default for CueRules {
    fn default() -> Self {
        CueRules {
            max_chars_per_line: 42,
            max_lines: 2,
            max_duration: Time::from_secs(6.0),
            min_duration: Time::from_secs(0.8),
            max_cps: 17.0,
            min_gap: Time::from_frames(2, Rate::FPS_30),
            pause: Time::from_secs(0.7),
            chain_gap: Time::from_secs(0.5),
        }
    }
}

impl CueRules {
    /// Plain subtitles (the default).
    pub fn subtitles() -> CueRules {
        CueRules::default()
    }
    /// Big social captions for vertical reels: a few words at a time.
    pub fn social() -> CueRules {
        CueRules { max_chars_per_line: 18, max_lines: 2, max_duration: Time::from_secs(2.5), min_duration: Time::from_secs(0.4), ..CueRules::default() }
    }
}

/// A cue before it gets an id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CueDraft {
    pub start: Time,
    pub end: Time,
    /// Lines separated by `\n`.
    pub text: String,
    pub words: Vec<Word>,
}

fn tokens_of(words: &[Word]) -> impl Iterator<Item = &str> {
    words.iter().flat_map(|w| w.text.split_whitespace())
}

/// True when the cue text is exactly its words (ignoring line breaks and spacing).
pub fn text_matches_words(text: &str, words: &[Word]) -> bool {
    text.split_whitespace().eq(tokens_of(words))
}

/// Characters in the longest line.
pub fn longest_line(text: &str) -> usize {
    text.lines().map(|l| l.chars().count()).max().unwrap_or(0)
}

/// Words joined into balanced lines no longer than `max_chars` (as many lines as it takes).
pub fn wrap_words(words: &[Word], max_chars: usize) -> String {
    let toks: Vec<&str> = tokens_of(words).collect();
    wrap_tokens(&toks, max_chars.max(1), usize::MAX).unwrap_or_else(|| toks.join(" "))
}

/// Text broken into the fewest lines of at most `max_chars` that fit in `max_lines`, with the
/// line lengths as even as possible (ties put the shorter line on top). None when it can't fit.
pub fn wrap_text(text: &str, max_chars: usize, max_lines: usize) -> Option<String> {
    let toks: Vec<&str> = text.split_whitespace().collect();
    wrap_tokens(&toks, max_chars.max(1), max_lines.max(1))
}

fn wrap_tokens(toks: &[&str], max_chars: usize, max_lines: usize) -> Option<String> {
    let n = toks.len();
    if n == 0 {
        return Some(String::new());
    }
    let lens: Vec<usize> = toks.iter().map(|t| t.chars().count()).collect();
    let width = |i: usize, j: usize| lens[i..j].iter().sum::<usize>() + (j - i - 1);
    // A single word longer than a line still gets a line of its own.
    let fits = |i: usize, j: usize| j - i == 1 || width(i, j) <= max_chars;
    for lines in 1..=max_lines.min(n) {
        // best[k][j]: tokens 0..j on k lines -> (widest line, starts of lines 2..k).
        let mut best: Vec<Vec<Option<(usize, Vec<usize>)>>> = vec![vec![None; n + 1]; lines + 1];
        best[0][0] = Some((0, Vec::new()));
        for k in 1..=lines {
            for j in k..=n {
                let mut pick: Option<(usize, Vec<usize>)> = None;
                for i in (k - 1)..j {
                    let Some((w0, br)) = &best[k - 1][i] else { continue };
                    if !fits(i, j) {
                        continue;
                    }
                    let w = width(i, j).max(*w0);
                    let mut cand = br.clone();
                    if k > 1 {
                        cand.push(i);
                    }
                    let better = match &pick {
                        None => true,
                        Some((pw, pb)) => w < *pw || (w == *pw && cand < *pb),
                    };
                    if better {
                        pick = Some((w, cand));
                    }
                }
                best[k][j] = pick;
            }
        }
        if let Some((_, breaks)) = &best[lines][n] {
            let mut out = String::new();
            let mut from = 0;
            for &b in breaks.iter().chain(std::iter::once(&n)) {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&toks[from..b].join(" "));
                from = b;
            }
            return Some(out);
        }
    }
    None
}

fn ends_sentence(w: &str) -> bool {
    let w = w.trim_end_matches(['"', '\'', ')', ']']);
    w.ends_with('.') || w.ends_with('?') || w.ends_with('!')
}

fn ends_clause(w: &str) -> bool {
    w.ends_with(',') || w.ends_with(';') || w.ends_with(':')
}

/// Group transcript words (sequence time) into readable cues. A new cue starts after a sentence
/// ends, after a pause, when the text would no longer fit `max_lines` lines, when it would run
/// past `max_duration`, and after a comma once the cue is more than half full. Cues linger for
/// reading time where there's room, small gaps close up, and no two cues overlap.
pub fn cues_from_words(words: &[Word], rules: &CueRules) -> Vec<CueDraft> {
    let mut ws: Vec<Word> = words
        .iter()
        .filter(|w| !w.text.trim().is_empty())
        .map(|w| Word { start: w.start, end: w.end.max(w.start), text: w.text.split_whitespace().collect::<Vec<_>>().join(" ") })
        .collect();
    ws.sort_by_key(|w| w.start);
    let capacity = rules.max_chars_per_line * rules.max_lines.max(1);
    let mut groups: Vec<Vec<Word>> = Vec::new();
    let mut cur: Vec<Word> = Vec::new();
    let mut cur_chars = 0usize;
    for w in ws {
        if let Some(last) = cur.last() {
            let gap = w.start - last.end;
            let too_long = w.end - cur[0].start > rules.max_duration;
            let clause = ends_clause(&last.text) && cur_chars * 2 >= capacity;
            let overflow = || {
                let toks: Vec<&str> = tokens_of(&cur).chain(w.text.split_whitespace()).collect();
                wrap_tokens(&toks, rules.max_chars_per_line.max(1), rules.max_lines.max(1)).is_none()
            };
            if gap >= rules.pause || too_long || ends_sentence(&last.text) || clause || overflow() {
                groups.push(std::mem::take(&mut cur));
                cur_chars = 0;
            }
        }
        cur_chars += w.text.chars().count() + usize::from(!cur.is_empty());
        cur.push(w);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }

    let mut out: Vec<CueDraft> = groups
        .into_iter()
        .map(|g| {
            let toks: Vec<&str> = tokens_of(&g).collect();
            let text = wrap_tokens(&toks, rules.max_chars_per_line.max(1), usize::MAX).unwrap_or_else(|| toks.join(" "));
            CueDraft { start: g[0].start, end: g[g.len() - 1].end, text, words: g }
        })
        .collect();

    for i in 0..out.len() {
        let next = out.get(i + 1).map(|d| d.start);
        let d = &mut out[i];
        let chars = d.text.chars().filter(|c| *c != '\n').count();
        let read = Time::from_secs(chars as f64 / rules.max_cps.max(1.0));
        let mut end = d.end.max(d.start + rules.min_duration.max(read)).min(d.start + rules.max_duration.max(d.end - d.start));
        if let Some(ns) = next {
            let limit = ns - rules.min_gap;
            if ns - end < rules.chain_gap {
                end = end.max(limit);
            }
            end = end.min(limit);
            if end <= d.start {
                end = ns;
            }
        }
        d.end = end;
    }
    out.retain(|d| d.end > d.start);
    // Whisper words can overlap a little; never let cues do the same.
    for i in 1..out.len() {
        if out[i].start < out[i - 1].end {
            out[i - 1].end = out[i].start;
        }
    }
    out.retain(|d| d.end > d.start);
    out
}

fn check_cues(cues: &[Cue]) -> EditResult<()> {
    for (i, q) in cues.iter().enumerate() {
        if q.end <= q.start || q.start < Time::ZERO {
            return Err(invalid("a cue needs a positive length at a positive time"));
        }
        if let Some(n) = cues.get(i + 1) {
            if n.start < q.end {
                return Err(invalid("cues can't overlap"));
            }
        }
    }
    Ok(())
}

impl Project {
    fn caption_track_mut(&mut self, seq: SequenceId, track: CaptionTrackId) -> EditResult<&mut CaptionTrack> {
        self.seq_mut(seq)?.captions.iter_mut().find(|c| c.id == track).ok_or_else(|| not_found(track))
    }

    pub fn caption_track(&self, seq: SequenceId, track: CaptionTrackId) -> EditResult<&CaptionTrack> {
        self.seq(seq)?.captions.iter().find(|c| c.id == track).ok_or_else(|| not_found(track))
    }

    /// New empty caption track styled for the sequence's shape: bold white text with a soft
    /// shadow, low in the frame (higher on vertical canvases, clear of the app buttons).
    pub fn add_caption_track(&mut self, seq: SequenceId, name: &str, language: &str) -> EditResult<CaptionTrackId> {
        let id: CaptionTrackId = self.alloc();
        let s = self.seq_mut(seq)?;
        let portrait = s.settings.height > s.settings.width;
        let style = TextStyle {
            size: if portrait { 64.0 } else { 52.0 },
            weight: 700,
            shadow: Some(Shadow { color: Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.7 }, offset: [0.0, 3.0], blur: 8.0 }),
            ..TextStyle::default()
        };
        s.captions.push(CaptionTrack {
            id,
            name: if name.is_empty() { format!("Captions {}", s.captions.len() + 1) } else { name.to_string() },
            language: language.to_string(),
            style,
            look: CaptionLook::Subtitle,
            highlight: None,
            position: [0.5, if portrait { 0.7 } else { 0.88 }],
            cues: Vec::new(),
            burn_in: true,
            enabled: true,
        });
        Ok(id)
    }

    pub fn remove_caption_track(&mut self, seq: SequenceId, track: CaptionTrackId) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        let n = s.captions.len();
        s.captions.retain(|c| c.id != track);
        if n == s.captions.len() { Err(not_found(track)) } else { Ok(()) }
    }

    /// Change a caption track's settings (name, position, burn in, enabled...). Checked on a copy:
    /// the id can't change and cues must stay in order without overlapping.
    pub fn update_caption_track(&mut self, seq: SequenceId, track: CaptionTrackId, f: impl FnOnce(&mut CaptionTrack)) -> EditResult<()> {
        let c = self.caption_track_mut(seq, track)?;
        let mut copy = c.clone();
        f(&mut copy);
        if copy.id != c.id {
            return Err(invalid("a caption track's id can't change"));
        }
        check_cues(&copy.cues)?;
        *c = copy;
        Ok(())
    }

    pub fn set_caption_style(&mut self, seq: SequenceId, track: CaptionTrackId, style: TextStyle) -> EditResult<()> {
        self.caption_track_mut(seq, track)?.style = style;
        Ok(())
    }

    /// Look (plain subtitle, highlighted current word, one word at a time) and highlight color.
    pub fn set_caption_look(&mut self, seq: SequenceId, track: CaptionTrackId, look: CaptionLook, highlight: Option<Rgba>) -> EditResult<()> {
        let c = self.caption_track_mut(seq, track)?;
        c.look = look;
        c.highlight = highlight;
        Ok(())
    }

    /// Add one cue. It may not overlap another.
    pub fn add_cue(&mut self, seq: SequenceId, track: CaptionTrackId, start: Time, end: Time, text: &str) -> EditResult<CueId> {
        if end <= start || start < Time::ZERO {
            return Err(invalid("a cue needs a positive length at a positive time"));
        }
        let id: CueId = self.alloc();
        let c = self.caption_track_mut(seq, track)?;
        let r = TimeRange::new(start, end);
        if c.cues.iter().any(|q| TimeRange::new(q.start, q.end).overlaps(r)) {
            return Err(invalid("cues can't overlap"));
        }
        let at = c.cues.partition_point(|q| q.start < start);
        c.cues.insert(at, Cue { id, start, end, text: text.trim().to_string(), words: Vec::new() });
        Ok(id)
    }

    pub fn remove_cues(&mut self, seq: SequenceId, track: CaptionTrackId, cues: &[CueId]) -> EditResult<()> {
        let c = self.caption_track_mut(seq, track)?;
        c.cues.retain(|q| !cues.contains(&q.id));
        Ok(())
    }

    /// Replace a cue's text. When it still has as many words as its word timings, the timings
    /// stay (a fixed typo keeps its karaoke highlight); otherwise the timings go.
    pub fn set_cue_text(&mut self, seq: SequenceId, track: CaptionTrackId, cue: CueId, text: &str) -> EditResult<()> {
        let c = self.caption_track_mut(seq, track)?;
        let q = c.cues.iter_mut().find(|q| q.id == cue).ok_or_else(|| not_found(cue))?;
        let toks: Vec<&str> = text.split_whitespace().collect();
        if toks.is_empty() {
            return Err(invalid("empty caption; remove the cue instead"));
        }
        if toks.len() == q.words.len() {
            for (w, t) in q.words.iter_mut().zip(&toks) {
                w.text = t.to_string();
            }
        } else {
            q.words.clear();
        }
        q.text = text.trim().to_string();
        Ok(())
    }

    /// Move a cue's start and end. Word timings shift with it, or stretch to fit when the length
    /// changes. It may not overlap a neighbour.
    pub fn set_cue_timing(&mut self, seq: SequenceId, track: CaptionTrackId, cue: CueId, start: Time, end: Time) -> EditResult<()> {
        if end <= start || start < Time::ZERO {
            return Err(invalid("a cue needs a positive length at a positive time"));
        }
        let c = self.caption_track_mut(seq, track)?;
        let i = c.cues.iter().position(|q| q.id == cue).ok_or_else(|| not_found(cue))?;
        if i > 0 && c.cues[i - 1].end > start || c.cues.get(i + 1).map(|n| n.start < end).unwrap_or(false) {
            return Err(invalid("cues can't overlap"));
        }
        let q = &mut c.cues[i];
        let (os, oe) = (q.start, q.end);
        let k = (end - start).0 as f64 / (oe - os).0.max(1) as f64;
        for w in &mut q.words {
            w.start = start + (w.start - os).scale(k);
            w.end = start + (w.end - os).scale(k);
        }
        q.start = start;
        q.end = end;
        Ok(())
    }

    /// Split a cue at sequence time `at`. Splits between words when it has word timings,
    /// otherwise at the word boundary closest to the same fraction of its text. Returns the new
    /// (second) cue.
    pub fn split_cue(&mut self, seq: SequenceId, track: CaptionTrackId, cue: CueId, at: Time) -> EditResult<CueId> {
        let id: CueId = self.alloc();
        let c = self.caption_track_mut(seq, track)?;
        let i = c.cues.iter().position(|q| q.id == cue).ok_or_else(|| not_found(cue))?;
        let q = &c.cues[i];
        if !(at > q.start && at < q.end) {
            return Err(invalid("split point has to be inside the cue"));
        }
        let width = longest_line(&q.text).max(1);
        let toks: Vec<&str> = q.text.split_whitespace().collect();
        let by_words = text_matches_words(&q.text, &q.words) && q.words.iter().any(|w| w.start < at) && q.words.iter().any(|w| w.start >= at);
        let (lt, rt, lw, rw): (Vec<String>, Vec<String>, Vec<Word>, Vec<Word>) = if by_words {
            let (lw, rw): (Vec<Word>, Vec<Word>) = q.words.iter().cloned().partition(|w| w.start < at);
            (tokens_of(&lw).map(String::from).collect(), tokens_of(&rw).map(String::from).collect(), lw, rw)
        } else {
            if toks.len() < 2 {
                return Err(invalid("a one-word cue can't be split"));
            }
            let frac = (at - q.start).0 as f64 / (q.end - q.start).0 as f64;
            let total: usize = toks.iter().map(|t| t.chars().count() + 1).sum();
            let mut best = (f64::MAX, 1);
            let mut acc = 0usize;
            for k in 1..toks.len() {
                acc += toks[k - 1].chars().count() + 1;
                let e = (acc as f64 / total as f64 - frac).abs();
                if e < best.0 {
                    best = (e, k);
                }
            }
            let k = best.1;
            let (lw, rw): (Vec<Word>, Vec<Word>) = q.words.iter().cloned().partition(|w| w.start < at);
            (toks[..k].iter().map(|s| s.to_string()).collect(), toks[k..].iter().map(|s| s.to_string()).collect(), lw, rw)
        };
        let wrap = |t: &[String]| {
            let v: Vec<&str> = t.iter().map(|s| s.as_str()).collect();
            wrap_tokens(&v, width, usize::MAX).unwrap_or_else(|| v.join(" "))
        };
        let right = Cue { id, start: at, end: q.end, text: wrap(&rt), words: rw };
        let left_text = wrap(&lt);
        let q = &mut c.cues[i];
        q.end = at;
        q.text = left_text;
        q.words = lw;
        c.cues.insert(i + 1, right);
        Ok(id)
    }

    /// Merge a cue with the one after it. Returns the merged cue (the first one's id).
    pub fn merge_cues(&mut self, seq: SequenceId, track: CaptionTrackId, first: CueId) -> EditResult<CueId> {
        let c = self.caption_track_mut(seq, track)?;
        let i = c.cues.iter().position(|q| q.id == first).ok_or_else(|| not_found(first))?;
        if i + 1 >= c.cues.len() {
            return Err(invalid("there's no cue after this one"));
        }
        let b = c.cues.remove(i + 1);
        let a = &mut c.cues[i];
        let width = longest_line(&a.text).max(longest_line(&b.text)).max(1);
        let keep_words = text_matches_words(&a.text, &a.words) && text_matches_words(&b.text, &b.words);
        let toks: Vec<&str> = a.text.split_whitespace().chain(b.text.split_whitespace()).collect();
        a.text = wrap_tokens(&toks, width, usize::MAX).unwrap_or_else(|| toks.join(" "));
        if keep_words {
            a.words.extend(b.words);
        } else {
            a.words.clear();
        }
        a.end = b.end;
        Ok(first)
    }

    /// Move cues by `delta` (all cues when `cues` is empty). Stops at zero and at cues that
    /// aren't moving. Returns the delta applied.
    pub fn shift_cues(&mut self, seq: SequenceId, track: CaptionTrackId, cues: &[CueId], delta: Time) -> EditResult<Time> {
        let c = self.caption_track_mut(seq, track)?;
        let sel = |q: &Cue| cues.is_empty() || cues.contains(&q.id);
        let (mut lo, mut hi) = (-Time::MAX, Time::MAX);
        for (i, q) in c.cues.iter().enumerate() {
            if !sel(q) {
                continue;
            }
            lo = lo.max(-q.start);
            if i > 0 && !sel(&c.cues[i - 1]) {
                lo = lo.max(c.cues[i - 1].end - q.start);
            }
            if let Some(n) = c.cues.get(i + 1) {
                if !sel(n) {
                    hi = hi.min(n.start - q.end);
                }
            }
        }
        let d = delta.clamp(lo, hi);
        if d == Time::ZERO || lo > hi {
            return Ok(Time::ZERO);
        }
        for q in c.cues.iter_mut() {
            if cues.is_empty() || cues.contains(&q.id) {
                q.start += d;
                q.end += d;
                for w in &mut q.words {
                    w.start += d;
                    w.end += d;
                }
            }
        }
        Ok(d)
    }

    /// Replace every cue on the track with cues built from `words` (sequence time).
    pub fn set_cues_from_words(&mut self, seq: SequenceId, track: CaptionTrackId, words: &[Word], rules: &CueRules) -> EditResult<Vec<CueId>> {
        let drafts = cues_from_words(words, rules);
        let cues: Vec<Cue> = drafts.into_iter().map(|d| Cue { id: self.alloc(), start: d.start, end: d.end, text: d.text, words: d.words }).collect();
        let ids = cues.iter().map(|q| q.id).collect();
        check_cues(&cues)?;
        self.caption_track_mut(seq, track)?.cues = cues;
        Ok(ids)
    }

    /// Where transcript words (source time of `media`) are heard on the timeline, as sequence
    /// time words. Words are taken from the clip that carries the sound: the audio item of each
    /// linked clip, or the video item when there's no audio item. Words cut out of the edit are
    /// left out; a word counts when its middle is on the timeline.
    pub fn timeline_words(&self, seq: SequenceId, media: MediaId, words: &[Word]) -> Vec<Word> {
        let Some(s) = self.sequence(seq) else { return Vec::new() };
        let mut out = Vec::new();
        for it in speech_items(s, media) {
            for w in words {
                let mid = Time((w.start.0 + w.end.0) / 2);
                if crate::ops::local_times_for_source(it, mid).is_empty() {
                    continue;
                }
                let r = crate::ops::local_ranges_for_source(it, TimeRange::new(w.start, w.end.max(w.start + Time(1))));
                let (Some(a), Some(b)) = (r.first(), r.last()) else { continue };
                out.push(Word { start: it.start + a.start, end: it.start + b.end, text: w.text.clone() });
            }
        }
        out.sort_by_key(|w| w.start);
        out.dedup_by(|b, a| a.start == b.start && a.text == b.text);
        out
    }

    /// New caption track with cues for everything said in these clips' transcripts (each word
    /// list in its media's source time). Returns the track.
    pub fn captions_from_transcripts(&mut self, seq: SequenceId, sources: &[(MediaId, &[Word])], rules: &CueRules, name: &str) -> EditResult<CaptionTrackId> {
        let mut words: Vec<Word> = Vec::new();
        for (m, ws) in sources {
            words.extend(self.timeline_words(seq, *m, ws));
        }
        if words.is_empty() {
            return Err(invalid("none of those words are on the timeline"));
        }
        words.sort_by_key(|w| w.start);
        let track = self.add_caption_track(seq, name, "en")?;
        self.set_cues_from_words(seq, track, &words, rules)?;
        Ok(track)
    }
}

/// The items that carry a media file's speech: per linked clip, its first audio item of that
/// media, else its video item. Unlinked items stand alone.
pub(crate) fn speech_items(s: &Sequence, media: MediaId) -> Vec<&Item> {
    let mut picked: Vec<&Item> = Vec::new();
    let mut seen_links: Vec<LinkId> = Vec::new();
    let of_media: Vec<(&Item, bool)> = s
        .video_tracks
        .iter()
        .flat_map(|t| t.items.iter().map(|i| (i, false)))
        .chain(s.audio_tracks.iter().flat_map(|t| t.items.iter().map(|i| (i, true))))
        .filter(|(i, _)| i.media() == Some(media))
        .collect();
    for &(it, _) in &of_media {
        match it.link {
            None => picked.push(it),
            Some(l) => {
                if seen_links.contains(&l) {
                    continue;
                }
                let group: Vec<&(&Item, bool)> = of_media.iter().filter(|(i, _)| i.link == Some(l)).collect();
                let pick = group.iter().find(|(_, a)| *a).or_else(|| group.first()).map(|(i, _)| *i).unwrap_or(it);
                seen_links.push(l);
                picked.push(pick);
            }
        }
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::PlaceMode;
    use crate::testutil::*;

    fn words(spec: &[(f64, f64, &str)]) -> Vec<Word> {
        spec.iter().map(|&(s, e, t)| Word { start: secs(s), end: secs(e), text: t.into() }).collect()
    }

    /// A long run of evenly spoken words with a few sentence ends and one long pause.
    fn speech() -> Vec<Word> {
        let text = "so today I want to show you how the new editor handles captions, because \
                    getting them readable matters more than people think. the trick is short \
                    lines and steady timing. after a long pause the next cue should start fresh \
                    and never overlap the one before it";
        let mut t = 0.0;
        let mut out = Vec::new();
        for (i, w) in text.split_whitespace().enumerate() {
            if i == 30 {
                t += 1.5;
            }
            let len = 0.12 + 0.04 * w.len() as f64;
            out.push(Word { start: secs(t), end: secs(t + len), text: w.into() });
            t += len + 0.08;
        }
        out
    }

    #[test]
    fn wraps_balanced_lines() {
        assert_eq!(wrap_text("short one", 42, 2).unwrap(), "short one");
        let two = wrap_text("this caption is long enough that it needs two lines", 30, 2).unwrap();
        let lines: Vec<&str> = two.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| l.len() <= 30));
        // As even as the words allow.
        assert!((lines[1].len() as i64 - lines[0].len() as i64).abs() < 12, "{two}");
        // When two breaks are equally even, the shorter line goes on top.
        assert_eq!(wrap_text("aa bb cc", 5, 2).unwrap(), "aa
bb cc");
        assert!(wrap_text("far too many words to ever fit in a tiny single line", 10, 1).is_none());
    }

    #[test]
    fn cues_are_readable() {
        let rules = CueRules::default();
        let ws = speech();
        let cues = cues_from_words(&ws, &rules);
        assert!(cues.len() >= 4, "{}", cues.len());
        let total_words: usize = cues.iter().map(|c| c.words.len()).sum();
        assert_eq!(total_words, ws.len(), "every word lands in exactly one cue");
        for (i, c) in cues.iter().enumerate() {
            assert!(c.text.lines().count() <= rules.max_lines, "{:?}", c.text);
            assert!(c.text.lines().all(|l| l.chars().count() <= rules.max_chars_per_line), "{:?}", c.text);
            assert!(c.end - c.start <= rules.max_duration, "{:?}", c);
            assert!(text_matches_words(&c.text, &c.words));
            if let Some(n) = cues.get(i + 1) {
                assert!(n.start - c.end >= rules.min_gap, "gap too small after {:?}", c.text);
                // Small gaps are closed so captions don't blink.
                assert!(!(n.start - c.end > rules.min_gap + Time(10) && n.start - c.end < rules.chain_gap), "blink gap after {:?}", c.text);
            }
        }
        // Sentence ends close a cue.
        assert!(cues.iter().any(|c| c.text.ends_with("think.")));
        assert!(cues.iter().any(|c| c.text.starts_with("the trick")));
        // The long pause starts a new cue.
        assert!(cues.iter().any(|c| c.words[0].text == ws[30].text));
    }

    #[test]
    fn short_social_cues() {
        let rules = CueRules::social();
        let cues = cues_from_words(&speech(), &rules);
        for c in &cues {
            assert!(c.text.lines().all(|l| l.chars().count() <= 18 || !l.contains(' ')), "{:?}", c.text);
            assert!(c.end - c.start <= rules.max_duration);
        }
    }

    #[test]
    fn cue_crud_split_merge_shift() {
        let (mut p, seq, _) = project();
        let ct = p.add_caption_track(seq, "", "en").unwrap();
        let ws = words(&[(0.0, 0.4, "hello"), (0.5, 0.9, "there"), (1.0, 1.4, "big"), (1.5, 2.0, "world")]);
        let ids = p.set_cues_from_words(seq, ct, &ws, &CueRules::default()).unwrap();
        assert_eq!(ids.len(), 1);
        let right = p.split_cue(seq, ct, ids[0], secs(0.95)).unwrap();
        {
            let c = p.caption_track(seq, ct).unwrap();
            assert_eq!(c.cues[0].text, "hello there");
            assert_eq!(c.cues[1].text, "big world");
            assert_eq!(c.cues[1].id, right);
            assert_eq!(c.cues[1].words.len(), 2);
        }
        assert_valid(&p);
        // Can't overlap a neighbour.
        assert!(p.set_cue_timing(seq, ct, ids[0], secs(0.0), secs(1.2)).is_err());
        // Shift the second cue left: it stops at the first.
        assert_eq!(p.shift_cues(seq, ct, &[right], secs(-5.0)).unwrap(), secs(0.0) - secs(0.0));
        let merged = p.merge_cues(seq, ct, ids[0]).unwrap();
        let c = p.caption_track(seq, ct).unwrap();
        assert_eq!(c.cues.len(), 1);
        assert_eq!(c.cues[0].id, merged);
        assert_eq!(c.cues[0].text.split_whitespace().count(), 4);
        assert_eq!(c.cues[0].words.len(), 4);
        // Everything moves right together.
        assert_eq!(p.shift_cues(seq, ct, &[], secs(1.0)).unwrap(), secs(1.0));
        assert_eq!(p.caption_track(seq, ct).unwrap().cues[0].words[0].start, secs(1.0));
        // A typo fix keeps word timings.
        p.set_cue_text(seq, ct, merged, "hello there big World").unwrap();
        assert_eq!(p.caption_track(seq, ct).unwrap().cues[0].words[3].text, "World");
        assert_valid(&p);
    }

    #[test]
    fn split_without_words_uses_text() {
        let (mut p, seq, _) = project();
        let ct = p.add_caption_track(seq, "Subs", "en").unwrap();
        let q = p.add_cue(seq, ct, secs(0.0), secs(4.0), "one two three four").unwrap();
        p.split_cue(seq, ct, q, secs(2.0)).unwrap();
        let c = p.caption_track(seq, ct).unwrap();
        assert_eq!(c.cues[0].text, "one two");
        assert_eq!(c.cues[1].text, "three four");
        assert!(p.add_cue(seq, ct, secs(1.0), secs(3.0), "overlap").is_err());
    }

    #[test]
    fn captions_follow_the_edit() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        // Source 2..8 s placed at 10 s on the timeline.
        p.add_clip(seq, m, Some(TimeRange::new(secs(2.0), secs(8.0))), secs(10.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let ws = words(&[(1.0, 1.5, "cut"), (3.0, 3.5, "kept"), (4.0, 4.5, "words."), (9.0, 9.5, "gone")]);
        let tw = p.timeline_words(seq, m, &ws);
        assert_eq!(tw.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), vec!["kept", "words."]);
        assert_eq!(tw[0].start, secs(11.0));
        let ct = p.captions_from_transcripts(seq, &[(m, &ws)], &CueRules::default(), "Auto").unwrap();
        assert_eq!(p.caption_track(seq, ct).unwrap().cues[0].text, "kept words.");
        // Ripple-deleting the first word's time cuts it out of the caption.
        p.ripple_delete_range(seq, TimeRange::new(secs(11.0), secs(11.8)), &[]).unwrap();
        let c = p.caption_track(seq, ct).unwrap();
        assert_eq!(c.cues[0].text, "words.");
        assert_eq!(c.cues[0].start, secs(11.0));
        assert_valid(&p);
    }
}
