//! Searching what's said. Transcripts are razor-analysis's `transcript.json` (faster-whisper
//! segments with word timestamps), read defensively here so a format tweak or an older file
//! never breaks search: any JSON with word-ish objects (`start`/`end` plus `text` or `word`)
//! anywhere in it works, and segments without word timings fall back to spreading the segment's
//! words evenly over its span.

use serde_json::Value;
use std::path::Path;

/// One spoken word, media time in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct SpokenWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// A transcript match inside one media file.
#[derive(Clone, Debug, PartialEq)]
pub struct SaidMatch {
    pub start: f64,
    pub end: f64,
    /// 0..1: 1 = the exact phrase, lower for partial or fuzzy matches.
    pub score: f32,
    /// The matched words with a little context, as spoken.
    pub text: String,
}

pub fn load_words(path: &Path) -> Vec<SpokenWord> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).map(|v| parse_words(&v)).unwrap_or_default()
}

/// Pull timed words out of any transcript-shaped JSON.
pub fn parse_words(v: &Value) -> Vec<SpokenWord> {
    let mut out = Vec::new();
    collect(v, &mut out, 0);
    out.retain(|w| !w.text.trim().is_empty() && w.end >= w.start && w.start.is_finite() && w.end.is_finite());
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    // Times stored as flicks (Razor's Time) instead of seconds: nothing real is 30 years long.
    if out.iter().any(|w| w.end > 1.0e9) {
        let k = razor_core::FLICKS_PER_SECOND as f64;
        for w in &mut out {
            w.start /= k;
            w.end /= k;
        }
    }
    out
}

fn num(v: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| v.get(*k)).and_then(|x| x.as_f64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
}

fn text_of(v: &Value) -> Option<String> {
    ["text", "word", "w"].iter().find_map(|k| v.get(*k)).and_then(|x| x.as_str()).map(|s| s.trim().to_string())
}

fn collect(v: &Value, out: &mut Vec<SpokenWord>, depth: usize) {
    if depth > 6 {
        return;
    }
    match v {
        Value::Array(a) => a.iter().for_each(|x| collect(x, out, depth + 1)),
        Value::Object(o) => {
            let start = num(v, &["start", "t0", "from", "start_secs"]);
            let end = num(v, &["end", "t1", "to", "end_secs"]);
            let words = o.get("words").and_then(|w| w.as_array());
            match (start, end, text_of(v), words) {
                // A segment with word timings: use the words.
                (_, _, _, Some(ws)) if !ws.is_empty() => ws.iter().for_each(|x| collect(x, out, depth + 1)),
                // A timed piece of text: one word, or a segment without word timings.
                (Some(s), Some(e), Some(t), _) => {
                    let parts: Vec<&str> = t.split_whitespace().collect();
                    if parts.len() <= 1 {
                        out.push(SpokenWord { start: s, end: e, text: t });
                    } else {
                        let step = (e - s).max(0.0) / parts.len() as f64;
                        for (i, p) in parts.iter().enumerate() {
                            let a = s + step * i as f64;
                            out.push(SpokenWord { start: a, end: a + step, text: p.to_string() });
                        }
                    }
                }
                _ => {
                    for (k, x) in o {
                        if matches!(k.as_str(), "segments" | "words" | "results" | "transcript" | "items" | "chunks") || x.is_array() {
                            collect(x, out, depth + 1);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

const STOP: &[&str] = &[
    "a", "an", "the", "of", "to", "and", "or", "in", "on", "at", "is", "it", "for", "with", "that", "this", "i", "me", "my", "we",
    "you", "he", "she", "they", "be", "was", "are", "so", "um", "uh", "like", "where", "when", "what", "who", "says", "said",
    "say", "saying", "talks", "talking", "about", "part",
];

/// Lowercase, keep letters and digits, drop apostrophes ("what's" -> "whats").
pub fn norm_word(w: &str) -> String {
    w.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// Crude English stem so "saves", "saved", "saving" all meet "save".
pub fn stem(w: &str) -> &str {
    let mut s = w;
    for suf in ["ing", "ed", "es", "s"] {
        if s.len() > suf.len() + 2 && s.ends_with(suf) {
            s = &s[..s.len() - suf.len()];
            break;
        }
    }
    // "save" and "sav(ing)" meet at "sav".
    if s.len() > 3 && s.ends_with('e') { &s[..s.len() - 1] } else { s }
}

fn edit1(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (mut i, mut j, mut d) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            i += 1;
            j += 1;
            continue;
        }
        d += 1;
        if d > 1 {
            return false;
        }
        if a.len() > b.len() {
            i += 1;
        } else if b.len() > a.len() {
            j += 1;
        } else {
            i += 1;
            j += 1;
        }
    }
    d + (a.len() - i) + (b.len() - j) <= 1
}

/// How well a spoken word matches a query word: 1 exact, 0.9 same stem, 0.7 one typo (long
/// words only, Whisper misspells names), 0 otherwise.
pub fn word_match(spoken: &str, query: &str) -> f32 {
    if spoken.is_empty() || query.is_empty() {
        return 0.0;
    }
    if spoken == query {
        return 1.0;
    }
    if stem(spoken) == stem(query) {
        return 0.9;
    }
    if query.chars().count() >= 5 && edit1(spoken, query) {
        return 0.7;
    }
    0.0
}

/// Query words worth matching (stopwords dropped unless that leaves nothing).
pub fn query_terms(query: &str) -> (Vec<String>, Vec<String>) {
    let all: Vec<String> = query.split_whitespace().map(norm_word).filter(|w| !w.is_empty()).collect();
    let content: Vec<String> = all.iter().filter(|w| !STOP.contains(&w.as_str())).cloned().collect();
    let content = if content.is_empty() { all.clone() } else { content };
    (all, content)
}

/// Find a query in one transcript. Exact phrase runs score highest; otherwise windows holding
/// most of the query's content words score by how many they hold.
pub fn search_words(words: &[SpokenWord], query: &str) -> Vec<SaidMatch> {
    let (all, content) = query_terms(query);
    if content.is_empty() || words.is_empty() {
        return Vec::new();
    }
    let normed: Vec<String> = words.iter().map(|w| norm_word(&w.text)).collect();
    let mut out: Vec<(usize, usize, f32)> = Vec::new();

    // 1. Phrase: every query word in order (stopwords included).
    if all.len() >= 2 {
        let n = all.len();
        for i in 0..normed.len().saturating_sub(n - 1) {
            let s: f32 = (0..n).map(|k| word_match(&normed[i + k], &all[k])).fold(1.0, |acc, m| acc * m);
            if s > 0.0 {
                out.push((i, i + n - 1, s.max(0.5)));
            }
        }
    }

    // 2. Window: content words close together, any order.
    let win = content.len() + 4;
    for i in 0..normed.len() {
        let m0 = content.iter().map(|q| word_match(&normed[i], q)).fold(0.0f32, f32::max);
        if m0 == 0.0 {
            continue;
        }
        let end = (i + win).min(normed.len());
        let mut last = i;
        let mut total = 0.0f32;
        for q in &content {
            let mut best = 0.0f32;
            let mut at = i;
            for (j, w) in normed.iter().enumerate().take(end).skip(i) {
                let m = word_match(w, q);
                if m > best {
                    best = m;
                    at = j;
                }
            }
            if best > 0.0 {
                last = last.max(at);
            }
            total += best;
        }
        let cover = total / content.len() as f32;
        if content.len() == 1 {
            out.push((i, i, 0.85 * cover));
        } else if cover >= 0.5 {
            out.push((i, last, 0.75 * cover));
        }
    }

    // Best match per overlapping cluster.
    out.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut kept: Vec<(usize, usize, f32)> = Vec::new();
    for m in out {
        if !kept.iter().any(|k| m.0 <= k.1 + 1 && k.0 <= m.1 + 1) {
            kept.push(m);
        }
    }
    kept.into_iter()
        .map(|(a, b, s)| {
            let lo = a.saturating_sub(4);
            let hi = (b + 5).min(words.len());
            SaidMatch {
                start: (words[a].start - 0.15).max(0.0),
                end: words[b].end + 0.15,
                score: s,
                text: words[lo..hi].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn w(t: &str, s: f64) -> SpokenWord {
        SpokenWord { start: s, end: s + 0.3, text: t.into() }
    }

    #[test]
    fn parses_razor_analysis_format() {
        let v = json!({"version":1,"model":"base.en","language":"en","duration":3.0,"segments":[
            {"start":0.0,"end":2.0,"text":" Great save!","words":[
                {"start":0.1,"end":0.5,"text":"Great","prob":0.9},{"start":0.6,"end":1.0,"text":"save!","prob":0.8}]}]});
        let ws = parse_words(&v);
        assert_eq!(ws.len(), 2);
        assert_eq!(ws[1].text, "save!");
        assert_eq!(ws[1].start, 0.6);
    }

    #[test]
    fn parses_other_shapes() {
        // Bare word array with "word" keys.
        let ws = parse_words(&json!([{"start":1.0,"end":1.2,"word":"hello"},{"start":1.3,"end":1.5,"word":"there"}]));
        assert_eq!(ws.len(), 2);
        // Segments without word timings get spread evenly.
        let ws = parse_words(&json!({"segments":[{"start":0.0,"end":2.0,"text":"one two three four"}]}));
        assert_eq!(ws.len(), 4);
        assert!((ws[2].start - 1.0).abs() < 1e-9);
        // Times in flicks.
        let f = razor_core::FLICKS_PER_SECOND as f64;
        let ws = parse_words(&json!({"words":[{"start": 2.0 * f, "end": 2.5 * f, "text":"goal"}]}));
        assert!((ws[0].start - 2.0).abs() < 1e-9);
        // Garbage is empty, not a panic.
        assert!(parse_words(&json!({"nope": 3})).is_empty());
        assert!(parse_words(&json!("text")).is_empty());
    }

    #[test]
    fn one_unbounded_word_does_not_rescale_the_rest() {
        // Times written as strings parse with f64's parser, which takes "inf". That one word
        // used to pass the filter and trip the flicks check, dividing every real time by
        // 705,600,000 (every spoken hit landed at 0 s).
        let ws = parse_words(&json!({"segments":[
            {"start":1.0,"end":2.0,"text":"hello"},
            {"start":"3","end":"inf","text":"bad"},
            {"start":"-inf","end":"4","text":"worse"}]}));
        assert_eq!(ws.len(), 1, "{ws:?}");
        assert_eq!((ws[0].start, ws[0].end), (1.0, 2.0));
    }

    #[test]
    fn stems_and_typos() {
        assert_eq!(word_match("saves", "save"), 0.9);
        assert_eq!(word_match("saving", "save"), 0.9);
        assert_eq!(word_match("mcknigt", "mcknight"), 0.7);
        assert_eq!(word_match("cat", "car"), 0.0);
        assert_eq!(norm_word("What's,"), "whats");
    }

    #[test]
    fn phrase_beats_scattered_words() {
        let words = vec![
            w("the", 0.0),
            w("goalie", 0.4),
            w("made", 0.8),
            w("a", 1.2),
            w("save", 1.6),
            w("later", 5.0),
            w("what", 9.0),
            w("a", 9.3),
            w("save", 9.6),
            w("by", 9.9),
            w("the", 10.2),
            w("goalie", 10.5),
        ];
        let m = search_words(&words, "goalie save");
        assert!(m.len() >= 2);
        // The phrase "save by the goalie" isn't "goalie save" in order; both clusters are window
        // matches with full coverage.
        assert!(m.iter().all(|x| x.score > 0.7));
        let m = search_words(&words, "made a save");
        assert_eq!(m[0].score, 1.0);
        assert!((m[0].start - 0.65).abs() < 1e-9);
        assert!(m[0].text.contains("made a save"));
    }

    #[test]
    fn single_word_and_misses() {
        let words = vec![w("hockey", 1.0), w("practice", 1.5)];
        let m = search_words(&words, "hockey");
        assert_eq!(m.len(), 1);
        assert!((m[0].score - 0.85).abs() < 1e-6);
        assert!(search_words(&words, "basketball").is_empty());
        assert!(search_words(&[], "hockey").is_empty());
        assert!(search_words(&words, "   ").is_empty());
    }
}
