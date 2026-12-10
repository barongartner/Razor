//! Reading background-analysis results (transcripts, silences, scenes, beats, loudness) and
//! mapping them from source time onto the timeline.
//!
//! The file formats belong to razor-analysis (`razor_analysis::formats`). This module reads
//! them defensively instead of compiling against those types: it accepts the shapes that
//! faster-whisper, ffmpeg silencedetect / scdet and the analysis agent are likely to write
//! (seconds, milliseconds or flicks; `words` or `segments`; arrays or objects), so the AI tools
//! keep working while the formats settle. Anything it can't read comes back as raw JSON.

use razor_core::*;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// One spoken word, in seconds of source time.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    pub words: Vec<Word>,
    pub language: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loudness {
    pub integrated_lufs: Option<f64>,
    pub range_lu: Option<f64>,
    pub true_peak_db: Option<f64>,
    /// (seconds, LUFS) short-term or momentary loudness, when the file has a series.
    pub series: Vec<(f64, f64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Beats {
    pub beats: Vec<f64>,
    pub downbeats: Vec<f64>,
    pub bpm: Option<f64>,
    /// 0..1 when the analysis reports it; below about 0.3 the grid is not a steady pulse.
    pub confidence: Option<f64>,
}

const FLICKS: f64 = FLICKS_PER_SECOND as f64;

/// Seconds from a JSON number. Integers too big to be seconds (over about 11 days) are flicks:
/// razor-core serializes `Time` as raw flicks.
fn secs_of(v: &Value) -> Option<f64> {
    let x = v.as_f64()?;
    if !x.is_finite() {
        return None;
    }
    if v.is_i64() || v.is_u64() {
        if x.abs() > 1.0e6 {
            return Some(x / FLICKS);
        }
    }
    Some(x)
}

/// Read a time field trying `base`, `base_s`, `base_sec`, `base_ms`, `base_flicks` and friends.
fn time_field(o: &serde_json::Map<String, Value>, bases: &[&str]) -> Option<f64> {
    for b in bases {
        if let Some(v) = o.get(*b) {
            if let Some(s) = secs_of(v) {
                return Some(s);
            }
            // {"start": {"secs": 1.0}} style nesting.
            if let Some(inner) = v.as_object() {
                if let Some(s) = time_field(inner, &["secs", "seconds", "s"]) {
                    return Some(s);
                }
            }
        }
        for suf in ["_s", "_sec", "_secs", "_seconds"] {
            if let Some(s) = o.get(&format!("{b}{suf}")).and_then(|v| v.as_f64()) {
                return Some(s);
            }
        }
        if let Some(ms) = o.get(&format!("{b}_ms")).and_then(|v| v.as_f64()) {
            return Some(ms / 1000.0);
        }
        if let Some(f) = o.get(&format!("{b}_flicks")).and_then(|v| v.as_f64()) {
            return Some(f / FLICKS);
        }
    }
    None
}

const START_KEYS: &[&str] = &["start", "from", "begin", "in", "silence_start", "t0"];
const END_KEYS: &[&str] = &["end", "to", "stop", "out", "silence_end", "t1"];
const POINT_KEYS: &[&str] = &["time", "t", "at", "pts_time", "start", "position"];

/// First array found under any of `keys` (or the value itself when it is an array).
fn find_array<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Vec<Value>> {
    if let Some(a) = v.as_array() {
        return Some(a);
    }
    let o = v.as_object()?;
    for k in keys {
        if let Some(a) = o.get(*k).and_then(|x| x.as_array()) {
            return Some(a);
        }
    }
    // One level down: {"result": {"silences": [...]}}.
    for (_, inner) in o {
        if inner.is_object() {
            if let Some(a) = find_array(inner, keys) {
                return Some(a);
            }
        }
    }
    None
}

fn range_of(v: &Value) -> Option<(f64, f64)> {
    if let Some(a) = v.as_array() {
        if a.len() >= 2 {
            return Some((secs_of(&a[0])?, secs_of(&a[1])?));
        }
        return None;
    }
    let o = v.as_object()?;
    let s = time_field(o, START_KEYS)?;
    let e = time_field(o, END_KEYS).or_else(|| {
        let d = time_field(o, &["duration", "dur", "silence_duration", "length"])?;
        Some(s + d)
    })?;
    Some((s, e))
}

fn point_of(v: &Value) -> Option<f64> {
    if let Some(s) = secs_of(v) {
        return Some(s);
    }
    time_field(v.as_object()?, POINT_KEYS)
}

fn clean_word(s: &str) -> String {
    s.trim().to_string()
}

fn word_of(v: &Value) -> Option<Word> {
    let o = v.as_object()?;
    let text = ["text", "word", "w", "token"].iter().find_map(|k| o.get(*k).and_then(|x| x.as_str()))?;
    let start = time_field(o, &["start", "s", "t", "from", "begin"])?;
    let end = time_field(o, &["end", "e", "to", "stop"]).unwrap_or(start);
    let text = clean_word(text);
    if text.is_empty() {
        return None;
    }
    Some(Word { start, end: end.max(start), text })
}

/// Segment without word timings: spread its words evenly over its span so word-level tools
/// still have something to work with.
fn spread_segment(o: &serde_json::Map<String, Value>, out: &mut Vec<Word>) {
    let (Some(s), Some(e)) = (time_field(o, &["start", "from"]), time_field(o, &["end", "to"])) else { return };
    let Some(text) = o.get("text").and_then(|t| t.as_str()) else { return };
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return;
    }
    let step = (e - s).max(0.0) / words.len() as f64;
    for (i, w) in words.iter().enumerate() {
        out.push(Word { start: s + step * i as f64, end: s + step * (i + 1) as f64, text: w.to_string() });
    }
}

pub fn parse_transcript(v: &Value) -> Option<Transcript> {
    let language = v.get("language").and_then(|l| l.as_str()).map(str::to_string);
    let mut words = Vec::new();
    if let Some(ws) = v.get("words").and_then(|w| w.as_array()) {
        words.extend(ws.iter().filter_map(word_of));
    }
    if words.is_empty() {
        if let Some(segs) = find_array(v, &["segments", "cues", "results", "chunks"]) {
            for seg in segs.iter().filter(|s| !hallucinated(s)) {
                if let Some(ws) = seg.get("words").and_then(|w| w.as_array()) {
                    let before = words.len();
                    words.extend(ws.iter().filter_map(word_of));
                    if words.len() > before {
                        continue;
                    }
                }
                if let Some(w) = word_of(seg) {
                    // A top-level array of words looks like segments with one word each.
                    if !w.text.contains(' ') {
                        words.push(w);
                        continue;
                    }
                }
                if let Some(o) = seg.as_object() {
                    spread_segment(o, &mut words);
                }
            }
        }
    }
    if words.is_empty() {
        // A transcript that found nobody talking (`"segments": []`, the usual result for
        // crowd, rink and music audio) is a real answer, not an unreadable file.
        let known = ["words", "segments", "cues", "results", "chunks"].iter().any(|k| v.get(*k).map(|x| x.is_array()).unwrap_or(false));
        return known.then(|| Transcript { words, language });
    }
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    Some(Transcript { words, language })
}

/// Whisper invents speech in crowd noise, wind and music ("Thank you very much.", "Oh"): a
/// segment it rated likely silent and wasn't confident about is dropped. Stricter than
/// Whisper's own skip (0.6 and -1.0), because rink audio fools it often.
fn hallucinated(seg: &Value) -> bool {
    let f = |k: &str| seg.get(k).and_then(|x| x.as_f64());
    match (f("no_speech_prob"), f("avg_logprob")) {
        (Some(ns), Some(lp)) => ns > 0.5 && lp < -0.7,
        (Some(ns), None) => ns > 0.8,
        _ => false,
    }
}

/// Silence ranges in source seconds, sorted.
pub fn parse_ranges(v: &Value) -> Option<Vec<(f64, f64)>> {
    let arr = find_array(v, &["silences", "silence", "ranges", "regions", "segments", "items"])?;
    let mut out: Vec<(f64, f64)> = arr.iter().filter_map(range_of).filter(|(s, e)| e > s).collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(out)
}

/// Scene cut times in source seconds. Scene lists given as ranges count each start after 0.
pub fn parse_scenes(v: &Value) -> Option<Vec<f64>> {
    let arr = find_array(v, &["cuts", "scenes", "scene_changes", "changes", "shots", "times"])?;
    let mut out: Vec<f64> = arr
        .iter()
        .filter_map(|x| if x.get("end").is_some() && x.get("time").is_none() { range_of(x).map(|r| r.0) } else { point_of(x) })
        .filter(|t| *t > 0.0)
        .collect();
    out.sort_by(f64::total_cmp);
    out.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    Some(out)
}

pub fn parse_beats(v: &Value) -> Option<Beats> {
    let beats_arr = find_array(v, &["beats", "beat_times", "times", "onsets"])?;
    let mut beats: Vec<f64> = beats_arr.iter().filter_map(point_of).collect();
    beats.sort_by(f64::total_cmp);
    let mut downbeats: Vec<f64> = v
        .get("downbeats")
        .and_then(|d| d.as_array())
        .map(|a| a.iter().filter_map(point_of).collect())
        .unwrap_or_default();
    downbeats.sort_by(f64::total_cmp);
    let bpm = ["bpm", "tempo"].iter().find_map(|k| v.get(*k).and_then(|x| x.as_f64()));
    let confidence = v.get("confidence").and_then(|x| x.as_f64());
    Some(Beats { beats, downbeats, bpm, confidence })
}

pub fn parse_loudness(v: &Value) -> Option<Loudness> {
    let num = |keys: &[&str]| -> Option<f64> {
        for k in keys {
            if let Some(x) = v.get(*k) {
                if let Some(f) = x.as_f64() {
                    return Some(f);
                }
                if let Some(s) = x.as_str().and_then(|s| s.trim().parse::<f64>().ok()) {
                    return Some(s);
                }
            }
        }
        None
    };
    let mut l = Loudness {
        integrated_lufs: num(&["integrated_lufs", "integrated", "input_i", "i", "lufs"]),
        range_lu: num(&["range_lu", "lra", "loudness_range", "input_lra", "range"]),
        true_peak_db: num(&["true_peak_db", "true_peak", "tp", "input_tp", "peak_db"]),
        series: Vec::new(),
    };
    if let Some(arr) = ["short_term", "momentary", "series", "curve"].iter().find_map(|k| v.get(*k).and_then(|x| x.as_array())) {
        for (i, x) in arr.iter().enumerate() {
            if let Some(a) = x.as_array() {
                if a.len() >= 2 {
                    if let (Some(t), Some(y)) = (a[0].as_f64(), a[1].as_f64()) {
                        l.series.push((t, y));
                    }
                }
            } else if let Some(o) = x.as_object() {
                if let (Some(t), Some(y)) = (time_field(o, POINT_KEYS), ["lufs", "value", "v", "l"].iter().find_map(|k| o.get(*k).and_then(|y| y.as_f64()))) {
                    l.series.push((t, y));
                }
            } else if let Some(y) = x.as_f64() {
                // Plain list. razor-analysis writes `step` and value i covers the window ending at
                // (i + 1) * step; other writers give `interval` starting at 0 (default 0.1 s).
                match v.get("step").and_then(|s| s.as_f64()) {
                    Some(step) => l.series.push(((i + 1) as f64 * step, y)),
                    None => {
                        let step = v.get("interval").and_then(|s| s.as_f64()).unwrap_or(0.1);
                        l.series.push((i as f64 * step, y));
                    }
                }
            }
        }
    }
    if l.integrated_lufs.is_none() && l.series.is_empty() {
        return None;
    }
    Some(l)
}

/// Gaps of at least `min` seconds between words (and before the first / after the last word
/// within `span`). Used when a media item has a transcript but no silence analysis.
pub fn silences_from_words(words: &[Word], span: (f64, f64), min: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut cursor = span.0;
    for w in words {
        if w.end <= span.0 || w.start >= span.1 {
            continue;
        }
        if w.start - cursor >= min {
            out.push((cursor, w.start));
        }
        cursor = cursor.max(w.end);
    }
    if span.1 - cursor >= min && span.1.is_finite() {
        out.push((cursor, span.1));
    }
    out
}

/// Parsed JSON files keyed by path, reloaded when the file changes on disk.
#[derive(Default)]
pub struct JsonCache {
    map: Mutex<HashMap<PathBuf, (Option<SystemTime>, u64, Arc<Value>)>>,
}

impl JsonCache {
    pub fn load(&self, path: &Path) -> Result<Arc<Value>, String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
        let stamp = (meta.modified().ok(), meta.len());
        if let Some((m, n, v)) = self.map.lock().unwrap().get(path) {
            if (*m, *n) == stamp {
                return Ok(v.clone());
            }
        }
        let text = std::fs::read(path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
        let v: Value = serde_json::from_slice(&text).map_err(|e| format!("{} is not JSON: {e}", path.display()))?;
        let v = Arc::new(v);
        self.map.lock().unwrap().insert(path.to_path_buf(), (stamp.0, stamp.1, v.clone()));
        Ok(v)
    }
}

/// Where an item sits on the timeline and which part of its source it plays, for mapping
/// analysis times (source seconds) to timeline seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub item: ItemId,
    pub track: TrackId,
    pub track_name: String,
    pub media: MediaId,
    pub audio: bool,
    pub link: Option<LinkId>,
    /// Timeline seconds.
    pub start: f64,
    pub end: f64,
    /// Source seconds of the first frame (for reversed clips, the lowest source time used).
    pub src_lo: f64,
    pub src_hi: f64,
    pub rate: f64,
    pub reverse: bool,
}

impl Placement {
    pub fn from_item(it: &Item, track: &Track) -> Option<Placement> {
        let ItemKind::Media { media, source_in, speed, stream } = &it.kind else { return None };
        if !speed.remap.is_empty() || speed.rate <= 0.0 {
            // Speed ramps and freeze frames don't map one to one; skip them.
            return None;
        }
        let span = it.source_span().secs();
        let lo = source_in.secs();
        Some(Placement {
            item: it.id,
            track: track.id,
            track_name: track.name.clone(),
            media: *media,
            audio: matches!(stream, Stream::Audio { .. }),
            link: it.link,
            start: it.start.secs(),
            end: it.end().secs(),
            src_lo: lo,
            src_hi: lo + span,
            rate: speed.rate,
            reverse: speed.reverse,
        })
    }

    /// Timeline seconds where source second `s` plays (s inside [src_lo, src_hi]).
    pub fn to_timeline(&self, s: f64) -> f64 {
        if self.reverse {
            self.start + (self.src_hi - s) / self.rate
        } else {
            self.start + (s - self.src_lo) / self.rate
        }
    }

    /// Source range [a, b) clipped to what this item plays, as a timeline range (start < end).
    pub fn map_range(&self, a: f64, b: f64) -> Option<(f64, f64)> {
        let a = a.max(self.src_lo);
        let b = b.min(self.src_hi);
        if b <= a {
            return None;
        }
        let (x, y) = (self.to_timeline(a), self.to_timeline(b));
        Some(if x <= y { (x, y) } else { (y, x) })
    }
}

/// Media items on enabled, unmuted tracks of `seq` that play `media` content, audio first.
/// Linked duplicates (several audio streams of one clip) collapse to one placement.
pub fn placements(seq: &Sequence, audio: bool) -> Vec<Placement> {
    let tracks: Vec<&Track> = if audio { seq.audio_tracks.iter().collect() } else { seq.video_tracks.iter().collect() };
    let mut out: Vec<Placement> = Vec::new();
    for t in tracks {
        if t.muted || (!audio && t.hidden) {
            continue;
        }
        for it in &t.items {
            if !it.enabled {
                continue;
            }
            if let Some(p) = Placement::from_item(it, t) {
                let dup = out.iter().any(|q| q.media == p.media && q.start == p.start && q.end == p.end && q.src_lo == p.src_lo);
                if !dup {
                    out.push(p);
                }
            }
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// Merge ranges that touch or sit closer than `gap` seconds.
pub fn merge_ranges(mut r: Vec<(f64, f64)>, gap: f64) -> Vec<(f64, f64)> {
    r.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(r.len());
    for (s, e) in r {
        if let Some(last) = out.last_mut() {
            if s <= last.1 + gap {
                last.1 = last.1.max(e);
                continue;
            }
        }
        out.push((s, e));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_speech_is_an_empty_transcript_and_hallucinations_go() {
        // faster-whisper on a rink clip: nobody talking.
        let t = parse_transcript(&json!({"version": 1, "language": "en", "segments": [], "elapsed": 0.1})).unwrap();
        assert!(t.words.is_empty());
        // Crowd noise read as words (real outputs from Baron's clips) next to real speech.
        let v = json!({"segments": [
            {"start": 0.3, "end": 1.68, "text": "Thank you very much.", "no_speech_prob": 0.712, "avg_logprob": -0.852, "words": [{"start": 0.3, "end": 0.84, "text": "Thank"}]},
            {"start": 3.48, "end": 5.12, "text": "This is setting up a step up.", "no_speech_prob": 0.519, "avg_logprob": -1.124, "words": [{"start": 3.48, "end": 3.92, "text": "This"}]},
            {"start": 6.0, "end": 7.0, "text": "Let's go boys", "no_speech_prob": 0.02, "avg_logprob": -0.31, "words": [{"start": 6.0, "end": 6.4, "text": "Let's"}, {"start": 6.4, "end": 6.6, "text": "go"}, {"start": 6.6, "end": 7.0, "text": "boys"}]}
        ]});
        let t = parse_transcript(&v).unwrap();
        assert_eq!(t.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), vec!["Let's", "go", "boys"]);
        // Nothing transcript-like at all is still unreadable.
        assert!(parse_transcript(&json!({"oops": 1})).is_none());
    }

    #[test]
    fn transcript_shapes() {
        let words = json!({"words": [{"start": 1.0, "end": 1.4, "text": "hello"}, {"start": 1.5, "end": 1.9, "word": " world"}]});
        let t = parse_transcript(&words).unwrap();
        assert_eq!(t.words.len(), 2);
        assert_eq!(t.words[1].text, "world");

        let whisper = json!({"language": "en", "segments": [{"start": 0.0, "end": 2.0, "text": " hi there", "words": [
            {"start": 0.1, "end": 0.4, "word": " hi"}, {"start": 0.5, "end": 0.9, "word": " there"}]}]});
        let t = parse_transcript(&whisper).unwrap();
        assert_eq!(t.words.len(), 2);
        assert_eq!(t.language.as_deref(), Some("en"));

        let no_words = json!({"segments": [{"start": 0.0, "end": 2.0, "text": "one two three four"}]});
        let t = parse_transcript(&no_words).unwrap();
        assert_eq!(t.words.len(), 4);
        assert!((t.words[2].start - 1.0).abs() < 1e-9);

        let flicks = json!({"words": [{"start": 705_600_000i64, "end": 1_058_400_000i64, "text": "x"}]});
        let t = parse_transcript(&flicks).unwrap();
        assert!((t.words[0].start - 1.0).abs() < 1e-9 && (t.words[0].end - 1.5).abs() < 1e-9);

        let ms = json!([{"start_ms": 500, "end_ms": 900, "text": "ms"}]);
        let t = parse_transcript(&ms).unwrap();
        assert!((t.words[0].start - 0.5).abs() < 1e-9);
        assert!(parse_transcript(&json!({"nothing": 1})).is_none());
    }

    #[test]
    fn ranges_points_loudness() {
        assert_eq!(parse_ranges(&json!({"silences": [{"start": 1, "end": 2.5}, [4.0, 5.0]]})).unwrap(), vec![(1.0, 2.5), (4.0, 5.0)]);
        assert_eq!(parse_ranges(&json!([{"silence_start": 3.0, "silence_duration": 1.0}])).unwrap(), vec![(3.0, 4.0)]);
        assert_eq!(parse_scenes(&json!({"scenes": [{"time": 2.0, "score": 0.4}, 5.5]})).unwrap(), vec![2.0, 5.5]);
        assert_eq!(parse_scenes(&json!({"shots": [{"start": 0.0, "end": 3.0}, {"start": 3.0, "end": 6.0}]})).unwrap(), vec![3.0]);
        let b = parse_beats(&json!({"bpm": 120, "beats": [0.5, 1.0, 1.5], "downbeats": [0.5]})).unwrap();
        assert_eq!(b.bpm, Some(120.0));
        assert_eq!(b.beats.len(), 3);
        let l = parse_loudness(&json!({"input_i": "-18.2", "input_lra": 6.1, "input_tp": -1.5, "short_term": [-20.0, -19.0]})).unwrap();
        assert_eq!(l.integrated_lufs, Some(-18.2));
        assert_eq!(l.series, vec![(0.0, -20.0), (0.1, -19.0)]);
    }

    /// The exact shapes razor-analysis writes (razor_analysis::formats, version 1).
    #[test]
    fn razor_analysis_formats() {
        let t = json!({"version": 1, "model": "small.en", "language": "en", "language_prob": 1.0, "duration": 61.2,
            "segments": [{"start": 0.0, "end": 4.1, "text": "Hello there.", "no_speech_prob": 0.01,
                "words": [{"start": 0.0, "end": 0.42, "text": "Hello", "prob": 0.98}, {"start": 0.5, "end": 0.9, "text": "there.", "prob": 0.9}]}]});
        let t = parse_transcript(&t).unwrap();
        assert_eq!(t.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["Hello", "there."]);
        let s = json!({"version": 1, "threshold_db": -40.0, "min_duration": 0.3, "noise_floor_db": -60.0, "speech_level_db": -20.0,
            "ranges": [{"start": 1.0, "end": 2.0, "level_db": -55.0}], "level_step": 0.01, "levels": [-20.0, -60.0], "duration": 4.0});
        assert_eq!(parse_ranges(&s).unwrap(), vec![(1.0, 2.0)]);
        let sc = json!({"version": 1, "threshold": 10.0, "cuts": [{"t": 3.2, "score": 40.0}], "candidates": [{"t": 1.0, "score": 4.0}, {"t": 3.2, "score": 40.0}], "duration": 9.0, "frames": 270});
        assert_eq!(parse_scenes(&sc).unwrap(), vec![3.2]);
        let b = json!({"version": 1, "bpm": 128.0, "confidence": 0.8, "beats_per_bar": 4, "beats": [0.1, 0.57], "downbeats": [0.1], "onsets": [0.1, 0.3], "duration": 5.0});
        let b = parse_beats(&b).unwrap();
        assert_eq!((b.bpm, b.confidence, b.beats.len()), (Some(128.0), Some(0.8), 2));
        let l = json!({"version": 1, "integrated": -16.5, "range": 7.2, "sample_peak_db": -1.0, "true_peak_db": -0.7, "max_momentary": -9.0,
            "max_short_term": -11.0, "step": 0.1, "short_term": [-18.0, -17.0], "momentary": [-15.0], "duration": 5.0});
        let l = parse_loudness(&l).unwrap();
        assert_eq!((l.integrated_lufs, l.range_lu, l.true_peak_db), (Some(-16.5), Some(7.2), Some(-0.7)));
        assert_eq!(l.series, vec![(0.1, -18.0), (0.2, -17.0)]);
    }

    #[test]
    fn word_gaps() {
        let w = |s: f64, e: f64| Word { start: s, end: e, text: "w".into() };
        let words = vec![w(1.0, 1.5), w(1.6, 2.0), w(3.0, 3.5)];
        assert_eq!(silences_from_words(&words, (0.0, 5.0), 0.5), vec![(0.0, 1.0), (2.0, 3.0), (3.5, 5.0)]);
    }

    #[test]
    fn placement_maps_speed_and_reverse() {
        let p = Placement {
            item: ItemId(1),
            track: TrackId(1),
            track_name: "A1".into(),
            media: MediaId(1),
            audio: true,
            link: None,
            start: 10.0,
            end: 15.0,
            src_lo: 2.0,
            src_hi: 12.0,
            rate: 2.0,
            reverse: false,
        };
        assert_eq!(p.to_timeline(4.0), 11.0);
        assert_eq!(p.map_range(0.0, 4.0), Some((10.0, 11.0)));
        assert_eq!(p.map_range(13.0, 14.0), None);
        let r = Placement { reverse: true, ..p };
        assert_eq!(r.map_range(10.0, 12.0), Some((10.0, 11.0)));
        assert_eq!(merge_ranges(vec![(0.0, 1.0), (1.2, 2.0), (5.0, 6.0)], 0.3), vec![(0.0, 2.0), (5.0, 6.0)]);
    }
}
