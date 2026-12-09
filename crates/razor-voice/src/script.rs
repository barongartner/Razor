//! Scripts to speakable chunks. A script is plain text with a few optional markers:
//!
//! | Write | Gets |
//! |---|---|
//! | A blank line | A paragraph pause |
//! | A line break after a line with no end punctuation | A short beat (scripts written one line per shot) |
//! | `[pause]`, `[pause 1.5s]`, `[pause 400ms]`, `[pause 2]`, `[break ...]` | Silence that long (`[pause]` is half a second) |
//! | `<break time="800ms"/>`, `<break/>` | Same, SSML style |
//! | `*word*`, `**words**`, `<emphasis>words</emphasis>` | Stress lifted on those words (misaki's `[text](+1)` and `(+2)`) |
//! | `<emphasis level="reduced">words</emphasis>` | Stress lowered (`(-1)`) |
//! | `[Razor](/ɹˈAzəɹ/)` | Passed through: misaki's own spelled-out pronunciation |
//!
//! Kokoro has no real emphasis control: raising stress only changes words that weren't already
//! stressed (small words like "you" or "this"), so `*word*` is a nudge, not a shout.
//!
//! Text is then cut into chunks of whole sentences up to `MAX_CHUNK_CHARS` each. Each chunk is
//! one model call on the helper and one progress step. Between chunks the planner puts the same
//! pause a sentence boundary gets, so the cut can't be heard.

use serde::{Deserialize, Serialize};

/// Longest chunk (in characters) the planner builds from several sentences. A single sentence
/// longer than this stays whole: the helper splits it at punctuation itself, which sounds better
/// than any cut made here.
pub const MAX_CHUNK_CHARS: usize = 200;

/// Silence the helper leaves around every spoken chunk after trimming it (LEAD_PAD + TAIL_PAD in
/// razor_tts.py). Pauses between chunks are planned on top of this, so a gap's total silence is
/// this plus the pause.
pub const CHUNK_PADDING: f64 = 0.17;

/// Longest pause one marker can ask for.
pub const MAX_PAUSE: f64 = 10.0;

/// `[pause]` with no length.
pub const DEFAULT_PAUSE: f64 = 0.5;

/// Silence between words at the natural breaks, in seconds at rate 1 (faster speech gets
/// proportionally shorter gaps).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pacing {
    /// Between sentences that landed in different chunks (Kokoro leaves about this much between
    /// sentences inside one chunk).
    pub sentence: f64,
    /// At a line break in a paragraph.
    pub line: f64,
    /// At a blank line.
    pub paragraph: f64,
}

impl Default for Pacing {
    fn default() -> Self {
        Pacing { sentence: 0.3, line: 0.45, paragraph: 0.75 }
    }
}

/// One step of a speech job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Chunk {
    /// Text for misaki (may hold `[text](...)` markup).
    Speech { text: String },
    /// Seconds of silence added on top of the chunks' own padding.
    Pause { secs: f64 },
}

impl Chunk {
    pub fn is_speech(&self) -> bool {
        matches!(self, Chunk::Speech { .. })
    }
}

/// Text with misaki markup removed: `[Razor](/ɹˈAzəɹ/)` reads `Razor`.
pub fn plain_text(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        match link_at(&rest[i..]) {
            Some((inner, len)) => {
                out.push_str(inner);
                rest = &rest[i + len..];
            }
            None => {
                out.push('[');
                rest = &rest[i + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A misaki link `[text](feature)` at the start of `s`: (text, byte length).
fn link_at(s: &str) -> Option<(&str, usize)> {
    if !s.starts_with('[') {
        return None;
    }
    let close = s.find(']')?;
    let inner = &s[1..close];
    if inner.is_empty() || inner.contains('[') {
        return None;
    }
    let after = &s[close + 1..];
    if !after.starts_with('(') {
        return None;
    }
    let end = after.find(')')?;
    if after[1..end].contains('(') {
        return None;
    }
    Some((inner, close + 1 + end + 1))
}

/// Parsed script: text runs and the breaks between them.
#[derive(Clone, Debug, PartialEq)]
enum Piece {
    Text(String),
    /// An explicit pause, seconds of total silence.
    Pause(f64),
    Line,
    Paragraph,
}

fn parse_secs(arg: &str) -> Option<f64> {
    let a = arg.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_ascii_lowercase();
    if a.is_empty() {
        return Some(DEFAULT_PAUSE);
    }
    let (num, scale) = if let Some(n) = a.strip_suffix("ms") {
        (n, 0.001)
    } else if let Some(n) = a.strip_suffix("sec").or_else(|| a.strip_suffix("secs")).or_else(|| a.strip_suffix('s')) {
        (n, 1.0)
    } else {
        (a.as_str(), 1.0)
    };
    let v: f64 = num.trim().parse().ok()?;
    (v.is_finite() && v >= 0.0).then(|| (v * scale).min(MAX_PAUSE))
}

/// `[pause ...]` or `[break ...]` at the start of `s` (and not a misaki link): (secs, length).
fn bracket_pause(s: &str) -> Option<(f64, usize)> {
    let close = s.find(']')?;
    let inner = s[1..close].trim();
    let lower = inner.to_ascii_lowercase();
    let arg = lower.strip_prefix("pause").or_else(|| lower.strip_prefix("break"))?;
    if !(arg.is_empty() || arg.starts_with(' ') || arg.starts_with(':') || arg.starts_with('=')) {
        return None;
    }
    if s[close + 1..].starts_with('(') {
        return None;
    }
    let arg = arg.trim_start_matches([' ', ':', '=']);
    Some((parse_secs(arg)?, close + 1))
}

/// Value of `name="..."` in an SSML tag body.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let i = lower.find(&format!("{name}="))?;
    let rest = &tag[i + name.len() + 1..];
    let q = rest.chars().next()?;
    if q == '"' || q == '\'' {
        let end = rest[1..].find(q)?;
        Some(&rest[1..1 + end])
    } else {
        Some(rest.split(|c: char| c.is_whitespace() || c == '/' || c == '>').next().unwrap_or(""))
    }
}

/// `<break .../>` at the start of `s`: (secs, length).
fn ssml_break(s: &str) -> Option<(f64, usize)> {
    let lower = s.get(..6)?.to_ascii_lowercase();
    if lower != "<break" {
        return None;
    }
    let end = s.find('>')?;
    let tag = &s[..end + 1];
    let secs = match attr(tag, "time") {
        Some(t) => parse_secs(t)?,
        None => match attr(tag, "strength").map(|x| x.to_ascii_lowercase()).as_deref() {
            Some("none") => 0.0,
            Some("x-weak") => 0.15,
            Some("weak") => 0.3,
            Some("strong") => 0.8,
            Some("x-strong") => 1.2,
            _ => DEFAULT_PAUSE,
        },
    };
    Some((secs, end + 1))
}

/// `<emphasis ...>text</emphasis>` at the start of `s`: (stress, text, length).
fn ssml_emphasis(s: &str) -> Option<(i32, &str, usize)> {
    if !s.get(..9)?.eq_ignore_ascii_case("<emphasis") {
        return None;
    }
    let open_end = s.find('>')?;
    let tag = &s[..open_end + 1];
    let level = match attr(tag, "level").map(|x| x.to_ascii_lowercase()).as_deref() {
        Some("reduced") | Some("none") => -1,
        Some("moderate") => 1,
        _ => 2,
    };
    let body = &s[open_end + 1..];
    let close = body.to_ascii_lowercase().find("</emphasis>")?;
    Some((level, &body[..close], open_end + 1 + close + "</emphasis>".len()))
}

/// `*text*` or `**text**` at the start of `s`: (stress, text, length).
fn star_emphasis(s: &str) -> Option<(i32, &str, usize)> {
    let (marker, level) = if s.starts_with("**") { ("**", 2) } else { ("*", 1) };
    let body = &s[marker.len()..];
    if body.starts_with(char::is_whitespace) || body.is_empty() {
        return None;
    }
    let close = body.find(marker)?;
    let inner = &body[..close];
    if inner.is_empty() || inner.ends_with(char::is_whitespace) || inner.contains('\n') {
        return None;
    }
    Some((level, inner, marker.len() + close + marker.len()))
}

fn emphasize(text: &str, level: i32) -> String {
    let t: String = text.chars().filter(|c| *c != '[' && *c != ']' && *c != '*').collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return String::new();
    }
    format!("[{t}]({}{level})", if level > 0 { "+" } else { "" })
}

/// Markers inside one line of text to text pieces and pauses.
fn parse_line(line: &str, out: &mut Vec<Piece>) {
    let mut text = String::new();
    let mut i = 0;
    let push_text = |text: &mut String, out: &mut Vec<Piece>| {
        if !text.trim().is_empty() {
            out.push(Piece::Text(std::mem::take(text)));
        } else {
            text.clear();
        }
    };
    while i < line.len() {
        let rest = &line[i..];
        let c = rest.chars().next().unwrap();
        if c == '[' {
            if let Some((secs, len)) = bracket_pause(rest) {
                push_text(&mut text, out);
                out.push(Piece::Pause(secs));
                i += len;
                continue;
            }
            if let Some((_, len)) = link_at(rest) {
                text.push_str(&rest[..len]);
                i += len;
                continue;
            }
        } else if c == '<' {
            if let Some((secs, len)) = ssml_break(rest) {
                push_text(&mut text, out);
                out.push(Piece::Pause(secs));
                i += len;
                continue;
            }
            if let Some((level, inner, len)) = ssml_emphasis(rest) {
                text.push_str(&emphasize(inner, level));
                i += len;
                continue;
            }
        } else if c == '*' {
            if let Some((level, inner, len)) = star_emphasis(rest) {
                text.push_str(&emphasize(inner, level));
                i += len;
                continue;
            }
            // A stray asterisk isn't read out.
            i += 1;
            continue;
        }
        text.push(c);
        i += c.len_utf8();
    }
    push_text(&mut text, out);
}

fn ends_with_stop(text: &str) -> bool {
    let t = plain_text(text);
    let t = t.trim_end().trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}']);
    t.ends_with(['.', '!', '?', '\u{2026}', ':', ';', ','])
}

fn parse(script: &str) -> Vec<Piece> {
    let script = script.replace("\r\n", "\n").replace('\r', "\n");
    let mut out: Vec<Piece> = Vec::new();
    let mut blank = false;
    let mut prev_text: Option<String> = None;
    for line in script.split('\n') {
        if line.trim().is_empty() {
            blank = true;
            continue;
        }
        let mut beat = false;
        if prev_text.is_some() || out.iter().any(|p| matches!(p, Piece::Text(_) | Piece::Pause(_))) {
            if blank {
                out.push(Piece::Paragraph);
                beat = true;
            } else if prev_text.as_deref().is_some_and(|t| !ends_with_stop(t)) {
                out.push(Piece::Line);
                beat = true;
            }
        }
        blank = false;
        let mut pieces = Vec::new();
        parse_line(line, &mut pieces);
        // The last text on the line decides whether the next line break needs a beat.
        prev_text = match pieces.last() {
            Some(Piece::Text(t)) => Some(t.clone()),
            Some(_) => Some(".".into()),
            None => prev_text,
        };
        // A line that follows a finished sentence just carries on: same chunk, natural prosody.
        let mut pieces = pieces.into_iter();
        if !beat {
            if let (Some(Piece::Text(prev)), Some(Piece::Text(_))) = (out.last_mut(), pieces.as_slice().first()) {
                if let Some(Piece::Text(t)) = pieces.next() {
                    prev.push(' ');
                    prev.push_str(&t);
                }
            }
        }
        out.extend(pieces);
    }
    out
}

/// True when `s[..i]` ends with a word that takes a period without ending a sentence.
fn is_abbreviation(before: &str) -> bool {
    const ABBR: &[&str] = &[
        "mr", "mrs", "ms", "dr", "st", "vs", "etc", "jr", "sr", "prof", "inc", "ltd", "fig", "approx", "dept", "e.g", "i.e", "u.s", "a.m", "p.m", "mt", "ft",
    ];
    let word = before.rsplit(|c: char| c.is_whitespace() || c == '(' || c == '"').next().unwrap_or("");
    let w = word.to_ascii_lowercase();
    // Initials: "J." "U.S."
    (w.len() == 1 && w.chars().all(|c| c.is_alphabetic())) || ABBR.contains(&w.as_str())
}

/// Split text into sentences (each keeps its trailing punctuation and closing quotes). Never
/// splits inside misaki markup, after abbreviations or initials, or inside numbers.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = text.as_bytes();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with('[') {
            if let Some((_, len)) = link_at(rest) {
                i += len;
                continue;
            }
        }
        let c = rest.chars().next().unwrap();
        if matches!(c, '.' | '!' | '?' | '\u{2026}') {
            let mut j = i + c.len_utf8();
            // Runs like "?!" and "...", then closing quotes and brackets.
            while j < text.len() {
                let d = text[j..].chars().next().unwrap();
                if matches!(d, '.' | '!' | '?' | '\u{2026}' | '"' | '\'' | ')' | ']' | '\u{201d}' | '\u{2019}') {
                    j += d.len_utf8();
                } else {
                    break;
                }
            }
            let at_end = j >= text.len();
            let next_space = !at_end && b[j].is_ascii_whitespace();
            if (at_end || next_space) && !(c == '.' && j == i + 1 && is_abbreviation(&text[start..i])) {
                let s = text[start..j].trim();
                if !s.is_empty() {
                    out.push(s.to_string());
                }
                start = j;
            }
            i = j;
            continue;
        }
        i += c.len_utf8();
    }
    let s = text[start..].trim();
    if !s.is_empty() {
        out.push(s.to_string());
    }
    out
}

fn speakable(text: &str) -> bool {
    plain_text(text).chars().any(|c| c.is_alphanumeric())
}

/// Turn a script into chunks and pauses for a speech job at `rate` (1 = normal). Automatic
/// pauses shrink as the rate goes up; explicit `[pause]` markers are exact. Pauses at the very
/// start or end are kept only when written explicitly. Neighbouring pauses merge.
pub fn plan_chunks(script: &str, rate: f64, pacing: &Pacing) -> Vec<Chunk> {
    let rate = rate.clamp(0.25, 4.0);
    let auto = |secs: f64| (secs / rate - CHUNK_PADDING).max(0.0);
    let exact = |secs: f64| (secs - CHUNK_PADDING).max(0.0);
    // (chunk, whether a pause was written explicitly)
    let mut out: Vec<(Chunk, bool)> = Vec::new();
    let push_pause = |out: &mut Vec<(Chunk, bool)>, secs: f64, explicit: bool| match out.last_mut() {
        Some((Chunk::Pause { secs: s }, e)) => {
            // Two breaks in a row: the longer automatic one, plus anything written.
            if explicit && *e {
                *s += secs;
            } else if explicit {
                *s = secs.max(*s);
                *e = true;
            } else {
                *s = s.max(secs);
            }
        }
        _ => out.push((Chunk::Pause { secs }, explicit)),
    };
    for piece in parse(script) {
        match piece {
            Piece::Pause(s) => push_pause(&mut out, exact(s), true),
            Piece::Line => push_pause(&mut out, auto(pacing.line), false),
            Piece::Paragraph => push_pause(&mut out, auto(pacing.paragraph), false),
            Piece::Text(t) => {
                let mut cur = String::new();
                let sents: Vec<String> = sentences(&t).into_iter().filter(|s| speakable(s)).collect();
                for s in sents {
                    let len = plain_text(&s).chars().count();
                    let cur_len = plain_text(&cur).chars().count();
                    if !cur.is_empty() && cur_len + 1 + len > MAX_CHUNK_CHARS {
                        out.push((Chunk::Speech { text: std::mem::take(&mut cur) }, false));
                        push_pause(&mut out, auto(pacing.sentence), false);
                    }
                    if !cur.is_empty() {
                        cur.push(' ');
                    }
                    cur.push_str(&s);
                }
                if !cur.is_empty() {
                    out.push((Chunk::Speech { text: cur }, false));
                }
            }
        }
    }
    // Automatic pauses only belong between speech.
    while matches!(out.first(), Some((Chunk::Pause { .. }, false))) {
        out.remove(0);
    }
    while matches!(out.last(), Some((Chunk::Pause { .. }, false))) {
        out.pop();
    }
    // A pause that came out as zero adds nothing; the chunks' own padding is the gap.
    out.into_iter().map(|(c, _)| c).filter(|c| !matches!(c, Chunk::Pause { secs } if *secs <= 0.0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speech(chunks: &[Chunk]) -> Vec<String> {
        chunks.iter().filter_map(|c| if let Chunk::Speech { text } = c { Some(text.clone()) } else { None }).collect()
    }

    fn pauses(chunks: &[Chunk]) -> Vec<f64> {
        chunks.iter().filter_map(|c| if let Chunk::Pause { secs } = c { Some((secs * 1000.0).round() / 1000.0) } else { None }).collect()
    }

    #[test]
    fn splits_sentences() {
        let s = sentences("Dr. Smith went to Washington. He said \"wow!\" Then e.g. 3.5 apples... Really?! J. K. wrote it. Done");
        assert_eq!(s, vec!["Dr. Smith went to Washington.", "He said \"wow!\"", "Then e.g. 3.5 apples...", "Really?!", "J. K. wrote it.", "Done"]);
        // Markup is never split.
        assert_eq!(sentences("Say [Mr. X](/mˈɪstəɹ ˈɛks/) now. Ok."), vec!["Say [Mr. X](/mˈɪstəɹ ˈɛks/) now.", "Ok."]);
        assert_eq!(sentences("The U.S. team won. Nice."), vec!["The U.S. team won.", "Nice."]);
    }

    #[test]
    fn long_scripts_split_at_sentences() {
        let sentence = "Razor cuts your footage into a tight reel while you grab a coffee.";
        let script = vec![sentence; 12].join(" ");
        let chunks = plan_chunks(&script, 1.0, &Pacing::default());
        let sp = speech(&chunks);
        assert!(sp.len() >= 4, "{}", sp.len());
        for t in &sp {
            assert!(t.chars().count() <= MAX_CHUNK_CHARS, "{t}");
            assert!(t.ends_with('.'), "chunks end on a sentence: {t}");
            assert!(t.starts_with("Razor"));
        }
        // Every sentence lands in exactly one chunk, in order.
        assert_eq!(sp.join(" "), script);
        // Between chunks: the sentence gap minus the helper's padding.
        assert_eq!(pauses(&chunks), vec![0.13; sp.len() - 1]);
        // Chunks alternate with pauses.
        for w in chunks.windows(2) {
            assert!(w[0].is_speech() != w[1].is_speech());
        }
    }

    #[test]
    fn one_huge_sentence_stays_whole() {
        let s = format!("{} end.", vec!["word"; 120].join(", "));
        let chunks = plan_chunks(&s, 1.0, &Pacing::default());
        assert_eq!(chunks.len(), 1);
    }

    #[test]
    fn pauses_and_breaks() {
        let script = "Hello there. [pause 1.5s] How are you?\nGood\nGreat.\n\nNew paragraph <break time=\"400ms\"/> here [pause] and [break 2] done.";
        let c = plan_chunks(script, 1.0, &Pacing::default());
        assert_eq!(speech(&c), vec!["Hello there.", "How are you? Good", "Great.", "New paragraph", "here", "and", "done."]);
        // 1.5 s written; "you?" ends with punctuation, so the next line carries on in the same
        // chunk; "Good" has none, so it gets a line beat; then a paragraph; then exact markers.
        assert_eq!(pauses(&c), vec![1.33, 0.28, 0.58, 0.23, 0.33, 1.83]);
        // Faster speech, shorter automatic gaps; written pauses don't change.
        let fast = plan_chunks(script, 2.0, &Pacing::default());
        assert_eq!(pauses(&fast), vec![1.33, 0.055, 0.205, 0.23, 0.33, 1.83]);
    }

    #[test]
    fn units_and_edges() {
        assert_eq!(parse_secs("400ms"), Some(0.4));
        assert_eq!(parse_secs("2"), Some(2.0));
        assert_eq!(parse_secs("1.5 s"), Some(1.5));
        assert_eq!(parse_secs("3sec"), Some(3.0));
        assert_eq!(parse_secs("99"), Some(MAX_PAUSE));
        assert_eq!(parse_secs("soon"), None);
        // A written pause at the start stays; automatic ones at the edges go.
        let c = plan_chunks("[pause 1]Hi.\n\n", 1.0, &Pacing::default());
        assert_eq!(c, vec![Chunk::Pause { secs: 0.83 }, Chunk::Speech { text: "Hi.".into() }]);
        let c = plan_chunks("\n\nHi.\n\n\n", 1.0, &Pacing::default());
        assert_eq!(c, vec![Chunk::Speech { text: "Hi.".into() }]);
        // A paragraph break next to a written pause: the written one wins.
        let c = plan_chunks("One.\n\n[pause 2s]\n\nTwo.", 1.0, &Pacing::default());
        assert_eq!(pauses(&c), vec![1.83]);
        // Nothing to say.
        assert!(plan_chunks("  [pause 2] ... *  ", 1.0, &Pacing::default()).iter().all(|c| !c.is_speech()));
        // "[pause](...)" is a misaki link, read as the word "pause".
        assert_eq!(speech(&plan_chunks("[pause](+1) now.", 1.0, &Pacing::default())), vec!["[pause](+1) now."]);
    }

    #[test]
    fn emphasis_markup() {
        let c = plan_chunks("This is *your* editor. **Not** theirs. <emphasis>Really</emphasis> <emphasis level=\"reduced\">quietly</emphasis>. A * star.", 1.0, &Pacing::default());
        assert_eq!(
            speech(&c),
            vec!["This is [your](+1) editor. [Not](+2) theirs. [Really](+2) [quietly](-1). A  star."]
        );
        // Custom pronunciations pass straight through.
        let c = plan_chunks("Open [Razor](/ɹˈAzəɹ/) now.", 1.0, &Pacing::default());
        assert_eq!(speech(&c), vec!["Open [Razor](/ɹˈAzəɹ/) now."]);
        assert_eq!(plain_text("Open [Razor](/ɹˈAzəɹ/) and [this](+2)."), "Open Razor and this.");
        // An unclosed star is dropped, not read.
        assert_eq!(speech(&plan_chunks("5 * 3 is fifteen.", 1.0, &Pacing::default())), vec!["5  3 is fifteen."]);
    }
}
