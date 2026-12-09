//! SRT and WebVTT captions. Parsing is forgiving the way real files need: byte order marks,
//! CRLF or bare CR, missing blank lines and cue numbers, dots for commas, short hours, styling
//! tags (stripped or kept as text), cue settings and positions (ignored).

use razor_core::{CaptionLook, CaptionTrack, Cue, CueId, IdCounter, Project, Rgba, TextStyle, Time, Word};

#[derive(Clone, Debug)]
pub struct CaptionReadOptions {
    /// Keep `<i>`, `<font ...>`, `{\an8}` and VTT tags in the text instead of stripping them.
    pub keep_tags: bool,
}

impl Default for CaptionReadOptions {
    fn default() -> Self {
        CaptionReadOptions { keep_tags: false }
    }
}

#[derive(Clone, Debug)]
pub struct CaptionWriteOptions {
    /// Line ending. SRT traditionally uses CRLF.
    pub crlf: bool,
    /// WebVTT only: write word timings as karaoke timestamp tags (`<00:00:01.500>`).
    pub word_timestamps: bool,
}

impl Default for CaptionWriteOptions {
    fn default() -> Self {
        CaptionWriteOptions { crlf: true, word_timestamps: false }
    }
}

/// Parsed cues plus what got skipped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CaptionParse {
    pub cues: Vec<Cue>,
    pub warnings: Vec<String>,
}

fn normalize(text: &str) -> String {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    t.replace("\r\n", "\n").replace('\r', "\n").replace('\u{feff}', "")
}

/// `HH:MM:SS,mmm`, `H:MM:SS.mmm`, `MM:SS.mmm`, `HH:MM:SS` and short fractions (`,5` is half a
/// second). Returns None for anything else.
fn parse_stamp(s: &str) -> Option<Time> {
    let s = s.trim();
    let (clock, frac) = match s.find([',', '.']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let nums: Vec<i64> = parts.iter().map(|p| p.parse::<i64>().ok()).collect::<Option<_>>()?;
    let (h, m, sec) = if nums.len() == 3 { (nums[0], nums[1], nums[2]) } else { (0, nums[0], nums[1]) };
    if h >= 1000 || m >= 60 || sec >= 60 {
        return None;
    }
    let ms = match frac {
        None => 0,
        Some(f) => {
            if f.is_empty() || f.len() > 9 || !f.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            // Scale to milliseconds whatever the digit count.
            let v: i64 = f.parse().ok()?;
            let digits = f.len() as u32;
            if digits <= 3 { v * 10i64.pow(3 - digits) } else { (v + 10i64.pow(digits - 3) / 2) / 10i64.pow(digits - 3) }
        }
    };
    Some(Time::from_millis(((h * 60 + m) * 60 + sec) * 1000 + ms))
}

/// Split a timing line `a --> b [settings]` into times.
fn parse_timing(line: &str) -> Option<(Time, Time)> {
    let (a, b) = line.split_once("-->")?;
    let a = parse_stamp(a.trim())?;
    let b_tok = b.trim().split_whitespace().next()?;
    let b = parse_stamp(b_tok)?;
    Some((a, b))
}

fn is_timing(line: &str) -> bool {
    parse_timing(line).is_some()
}

/// Remove SRT styling: HTML-ish tags (`<i>`, `</font>`) and ASS override blocks (`{\an8}`).
fn strip_srt_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '<' {
            if let Some(end) = s[i..].find('>') {
                let inner = &s[i + 1..i + end];
                let name = inner.trim_start_matches('/').trim();
                if name.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) && !inner.contains('<') {
                    for _ in 0..inner.chars().count() + 1 {
                        chars.next();
                    }
                    continue;
                }
            }
        }
        if c == '{' && s[i..].starts_with("{\\") {
            if let Some(end) = s[i..].find('}') {
                for _ in 0..s[i..i + end].chars().count() {
                    chars.next();
                }
                continue;
            }
        }
        out.push(c);
    }
    out
}

fn finish_text(lines: &[&str]) -> String {
    let mut v: Vec<String> = lines.iter().map(|l| l.trim_end().to_string()).collect();
    while v.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        v.pop();
    }
    v.join("\n")
}

/// Parse SRT text into cues with fresh ids from `ids` (`project.ids()`).
pub fn parse_srt(text: &str, opts: &CaptionReadOptions, ids: &IdCounter) -> CaptionParse {
    let text = normalize(text);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = CaptionParse::default();
    let mut i = 0;
    while i < lines.len() {
        let Some((start, end)) = parse_timing(lines[i]) else {
            i += 1;
            continue;
        };
        i += 1;
        let first = i;
        while i < lines.len() {
            let l = lines[i];
            if l.trim().is_empty() {
                break;
            }
            // Missing blank line: the next cue starts here (a number then a timing line, or a
            // timing line on its own).
            if is_timing(l) {
                break;
            }
            if l.trim().chars().all(|c| c.is_ascii_digit()) && i + 1 < lines.len() && is_timing(lines[i + 1]) {
                break;
            }
            i += 1;
        }
        let raw = finish_text(&lines[first..i]);
        let body = if opts.keep_tags { raw } else { strip_srt_tags(&raw).lines().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n").trim().to_string() };
        push_cue(&mut out, ids, start, end, body, Vec::new());
    }
    out
}

fn push_cue(out: &mut CaptionParse, ids: &IdCounter, start: Time, end: Time, text: String, words: Vec<Word>) {
    if text.trim().is_empty() {
        out.warnings.push(format!("skipped an empty cue at {start}"));
        return;
    }
    let end = if end <= start {
        out.warnings.push(format!("cue at {start} ends before it starts; given one second"));
        start + Time::from_secs(1.0)
    } else {
        end
    };
    let id: CueId = ids.next();
    out.cues.push(Cue { id, start, end, text, words });
}

fn stamp(t: Time, sep: char) -> String {
    let ms_total = ((t.0.max(0) as i128 * 1000 + razor_core::FLICKS_PER_SECOND as i128 / 2) / razor_core::FLICKS_PER_SECOND as i128) as i64;
    let ms = ms_total % 1000;
    let s = ms_total / 1000;
    format!("{:02}:{:02}:{:02}{sep}{:03}", s / 3600, (s / 60) % 60, s % 60, ms)
}

/// Write cues as SRT, numbered from 1, in time order.
pub fn write_srt(cues: &[Cue], opts: &CaptionWriteOptions) -> String {
    let nl = if opts.crlf { "\r\n" } else { "\n" };
    let mut sorted: Vec<&Cue> = cues.iter().collect();
    sorted.sort_by_key(|c| (c.start, c.end));
    let mut s = String::new();
    for (n, c) in sorted.iter().enumerate() {
        s.push_str(&format!("{}{nl}{} --> {}{nl}", n + 1, stamp(c.start, ','), stamp(c.end, ',')));
        // A blank line inside the text would end the cue early; drop empty lines.
        for l in c.text.lines().filter(|l| !l.trim().is_empty()) {
            s.push_str(l);
            s.push_str(nl);
        }
        s.push_str(nl);
    }
    s
}

fn decode_vtt_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let semi = tail[1..].find(';').map(|j| j + 1).filter(|&j| j <= 10);
        let decoded = semi.and_then(|j| {
            let name = &tail[1..j];
            let ch = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "nbsp" => Some('\u{a0}'),
                "lrm" => Some('\u{200e}'),
                "rlm" => Some('\u{200f}'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => {
                    let n = name.strip_prefix('#')?;
                    let v = match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(v)
                }
            }?;
            Some((ch, j + 1))
        });
        match decoded {
            Some((ch, len)) => {
                out.push(ch);
                rest = &tail[len..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Strip VTT tags and turn timestamp tags into word timings. Returns (text, words).
fn vtt_payload(raw: &str, start: Time, end: Time, keep_tags: bool) -> (String, Vec<Word>) {
    let mut text = String::new();
    // (segment start time, segment text) for karaoke timing.
    let mut segs: Vec<(Time, String)> = vec![(start, String::new())];
    let mut has_stamps = false;
    let mut i = 0;
    let b = raw;
    while i < b.len() {
        let c = b[i..].chars().next().unwrap();
        if c == '<' {
            if let Some(j) = b[i..].find('>') {
                let inner = &b[i + 1..i + j];
                if let Some(t) = parse_stamp(inner) {
                    has_stamps = true;
                    segs.push((t.clamp(start, end), String::new()));
                    if keep_tags {
                        text.push_str(&b[i..i + j + 1]);
                    }
                    i += j + 1;
                    continue;
                }
                if !keep_tags {
                    i += j + 1;
                    continue;
                }
            }
        }
        text.push(c);
        segs.last_mut().unwrap().1.push(c);
        i += c.len_utf8();
    }
    let text = if keep_tags { text } else { decode_vtt_entities(&text) };
    let mut words = Vec::new();
    if has_stamps {
        for (k, (t0, seg)) in segs.iter().enumerate() {
            let t1 = segs.get(k + 1).map(|s| s.0).unwrap_or(end).max(*t0);
            let seg = decode_vtt_entities(seg);
            let ws: Vec<&str> = seg.split_whitespace().collect();
            if ws.is_empty() {
                continue;
            }
            let step = Time((t1 - *t0).0 / ws.len() as i64);
            for (n, w) in ws.iter().enumerate() {
                let ws_start = *t0 + Time(step.0 * n as i64);
                let ws_end = if n + 1 == ws.len() { t1 } else { ws_start + step };
                words.push(Word { start: ws_start, end: ws_end, text: w.to_string() });
            }
        }
    }
    (text, words)
}

/// Parse WebVTT into cues. NOTE, STYLE and REGION blocks are skipped, cue settings ignored.
pub fn parse_vtt(text: &str, opts: &CaptionReadOptions, ids: &IdCounter) -> CaptionParse {
    let text = normalize(text);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = CaptionParse::default();
    let mut i = 0;
    if lines.first().map(|l| l.trim_start().starts_with("WEBVTT")).unwrap_or(false) {
        // Header runs to the first blank line.
        while i < lines.len() && !lines[i].trim().is_empty() {
            i += 1;
        }
    } else {
        out.warnings.push("no WEBVTT header; parsed anyway".into());
    }
    while i < lines.len() {
        let l = lines[i];
        if l.trim().is_empty() {
            i += 1;
            continue;
        }
        let head = l.trim_start();
        if (head.starts_with("NOTE") || head.starts_with("STYLE") || head.starts_with("REGION")) && !is_timing(l) {
            while i < lines.len() && !lines[i].trim().is_empty() {
                i += 1;
            }
            continue;
        }
        // Optional cue identifier line before the timing line.
        let timing_at = if is_timing(l) {
            i
        } else if i + 1 < lines.len() && is_timing(lines[i + 1]) {
            i + 1
        } else {
            i += 1;
            continue;
        };
        let (start, end) = parse_timing(lines[timing_at]).unwrap();
        i = timing_at + 1;
        let first = i;
        while i < lines.len() && !lines[i].trim().is_empty() && !is_timing(lines[i]) {
            // A cue id right before the next timing line (missing blank line).
            if i + 1 < lines.len() && is_timing(lines[i + 1]) && i > first {
                break;
            }
            i += 1;
        }
        let raw = finish_text(&lines[first..i]);
        let (body, words) = vtt_payload(&raw, start, end.max(start), opts.keep_tags);
        push_cue(&mut out, ids, start, end, body.trim().to_string(), words);
    }
    out
}

fn escape_vtt(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Write cues as WebVTT.
pub fn write_vtt(cues: &[Cue], opts: &CaptionWriteOptions) -> String {
    let nl = if opts.crlf { "\r\n" } else { "\n" };
    let mut sorted: Vec<&Cue> = cues.iter().collect();
    sorted.sort_by_key(|c| (c.start, c.end));
    let mut s = format!("WEBVTT{nl}{nl}");
    for c in sorted {
        s.push_str(&format!("{} --> {}{nl}", stamp(c.start, '.'), stamp(c.end, '.')));
        let body = if opts.word_timestamps && !c.words.is_empty() {
            let mut b = String::new();
            for (n, w) in c.words.iter().enumerate() {
                if n > 0 {
                    b.push(' ');
                    if w.start > c.start && w.start < c.end {
                        b.push_str(&format!("<{}>", stamp(w.start, '.')));
                    }
                }
                b.push_str(&escape_vtt(&w.text));
            }
            b
        } else {
            c.text.lines().filter(|l| !l.trim().is_empty()).map(escape_vtt).collect::<Vec<_>>().join(nl)
        };
        s.push_str(&body);
        s.push_str(nl);
        s.push_str(nl);
    }
    s
}

/// A caption track (Razor's default subtitle look) holding `cues`, ready for
/// `Sequence::captions`.
pub fn caption_track(project: &Project, name: &str, language: &str, cues: Vec<Cue>) -> CaptionTrack {
    CaptionTrack {
        id: project.alloc(),
        name: name.to_string(),
        language: language.to_string(),
        style: TextStyle { size: 64.0, weight: 600, ..TextStyle::default() },
        look: CaptionLook::Subtitle,
        highlight: Some(Rgba::rgb(1.0, 0.85, 0.1)),
        position: [0.5, 0.85],
        cues,
        burn_in: true,
        enabled: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::Project;

    fn ms(n: i64) -> Time {
        Time::from_millis(n)
    }

    #[test]
    fn ugly_srt() {
        // BOM, CRLF, a missing blank line, a missing cue number, dot separator, short hours,
        // one-digit fraction, coordinates after the timing, tags, ASS override, empty cue.
        let s = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>Hello</i> <font color=\"#ff0\">there</font>\r\n2\r\n00:00:03,000 --> 00:00:04,000  X1:100 X2:200 Y1:10 Y2:20\r\n{\\an8}Top line\r\nsecond line\r\n\r\n00:00:05.250 --> 00:00:06.000\r\nno number\r\n\r\n\r\n4\r\n0:00:07,5 --> 0:00:08,75\r\nshort stamps\r\n\r\n5\r\n00:00:09,000 --> 00:00:10,000\r\n\r\n";
        let p = Project::new("t");
        let r = parse_srt(s, &CaptionReadOptions::default(), p.ids());
        let got: Vec<(Time, Time, &str)> = r.cues.iter().map(|c| (c.start, c.end, c.text.as_str())).collect();
        assert_eq!(
            got,
            vec![
                (ms(1000), ms(2500), "Hello there"),
                (ms(3000), ms(4000), "Top line\nsecond line"),
                (ms(5250), ms(6000), "no number"),
                (ms(7500), ms(8750), "short stamps"),
            ]
        );
        assert_eq!(r.warnings.len(), 1, "{:?}", r.warnings);
        let kept = parse_srt(s, &CaptionReadOptions { keep_tags: true }, p.ids());
        assert_eq!(kept.cues[0].text, "<i>Hello</i> <font color=\"#ff0\">there</font>");
        assert_eq!(kept.cues[1].text, "{\\an8}Top line\nsecond line");
    }

    #[test]
    fn srt_round_trip() {
        let p = Project::new("t");
        let cues = vec![
            Cue { id: p.alloc(), start: ms(0), end: ms(1234), text: "One".into(), words: vec![] },
            Cue { id: p.alloc(), start: ms(1234), end: ms(3_600_000 + 61_001), text: "Two\nlines & <stuff>".into(), words: vec![] },
        ];
        for crlf in [true, false] {
            let s = write_srt(&cues, &CaptionWriteOptions { crlf, ..Default::default() });
            let back = parse_srt(&s, &CaptionReadOptions { keep_tags: true }, p.ids()).cues;
            assert_eq!(back.len(), 2);
            for (a, b) in cues.iter().zip(&back) {
                assert_eq!((a.start, a.end, &a.text), (b.start, b.end, &b.text));
            }
        }
        assert!(write_srt(&cues, &CaptionWriteOptions::default()).contains("01:01:01,001"));
    }

    #[test]
    fn ugly_vtt() {
        let s = "\u{feff}WEBVTT - Some title\r\nKind: captions\r\n\r\nNOTE this is\r\na comment\r\n\r\nSTYLE\r\n::cue { color: lime }\r\n\r\nintro\r\n00:01.000 --> 00:02.000 position:10% align:start\r\n<v Roger>Hi &amp; <c.yellow>welcome</c></v>\r\n00:00:03.000 --> 00:00:04.000\r\nmissing blank line\r\n\r\n00:00:05.000 --> 00:00:07.000\r\nSay <00:00:05.500>it <00:00:06.000>now\r\n";
        let p = Project::new("t");
        let r = parse_vtt(s, &CaptionReadOptions::default(), p.ids());
        let got: Vec<(Time, Time, &str)> = r.cues.iter().map(|c| (c.start, c.end, c.text.as_str())).collect();
        assert_eq!(
            got,
            vec![(ms(1000), ms(2000), "Hi & welcome"), (ms(3000), ms(4000), "missing blank line"), (ms(5000), ms(7000), "Say it now")]
        );
        let w: Vec<(Time, Time, &str)> = r.cues[2].words.iter().map(|w| (w.start, w.end, w.text.as_str())).collect();
        assert_eq!(w, vec![(ms(5000), ms(5500), "Say"), (ms(5500), ms(6000), "it"), (ms(6000), ms(7000), "now")]);
        assert!(r.cues[0].words.is_empty());
        let kept = parse_vtt(s, &CaptionReadOptions { keep_tags: true }, p.ids());
        assert_eq!(kept.cues[0].text, "<v Roger>Hi &amp; <c.yellow>welcome</c></v>");
    }

    #[test]
    fn vtt_round_trip_with_words() {
        let p = Project::new("t");
        let words = vec![
            Word { start: ms(1000), end: ms(1400), text: "Cut".into() },
            Word { start: ms(1400), end: ms(1800), text: "the".into() },
            Word { start: ms(1800), end: ms(2600), text: "<dead>".into() },
        ];
        let cues = vec![
            Cue { id: p.alloc(), start: ms(1000), end: ms(2600), text: "Cut the <dead>".into(), words },
            Cue { id: p.alloc(), start: ms(3000), end: ms(4000), text: "A & B\nline two".into(), words: vec![] },
        ];
        let s = write_vtt(&cues, &CaptionWriteOptions { crlf: false, word_timestamps: true });
        assert!(s.starts_with("WEBVTT\n\n00:00:01.000 --> 00:00:02.600\nCut <00:00:01.400>the <00:00:01.800>&lt;dead&gt;\n"), "{s}");
        let back = parse_vtt(&s, &CaptionReadOptions::default(), p.ids()).cues;
        assert_eq!(back.len(), 2);
        for (a, b) in cues.iter().zip(&back) {
            assert_eq!((a.start, a.end, &a.text, &a.words), (b.start, b.end, &b.text, &b.words));
        }
    }

    #[test]
    fn stamps() {
        assert_eq!(parse_stamp("01:02:03,004"), Some(ms(3_723_004)));
        assert_eq!(parse_stamp("02:03.4"), Some(ms(123_400)));
        assert_eq!(parse_stamp("00:00:01.0005"), Some(ms(1001)));
        assert_eq!(parse_stamp("1:2:3"), Some(ms(3_723_000)));
        assert_eq!(parse_stamp("00:61:00,000"), None);
        assert_eq!(parse_stamp("abc"), None);
    }
}
