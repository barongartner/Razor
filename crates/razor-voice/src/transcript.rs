//! Generated voiceover gets a transcript file in the same format razor-analysis writes for
//! footage (`transcript.json`, faster-whisper style: segments of words, seconds as f64), so
//! everything that reads transcripts (captions, text-based editing, transcript search, Claude's
//! `transcript` tool) works on it unchanged. The words are Kokoro's own timings, so they are
//! exact rather than recognised: `prob` is 1 for every word.
//!
//! The structs mirror `razor_analysis::formats::Transcript` field for field (razor-voice doesn't
//! depend on razor-analysis, which pulls in FFmpeg).

use razor_core::{Time, Word};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub version: u32,
    pub model: String,
    pub language: String,
    pub language_prob: f32,
    pub duration: f64,
    pub segments: Vec<Segment>,
    pub elapsed: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub no_speech_prob: f32,
    pub avg_logprob: f32,
    pub words: Vec<TranscriptWord>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TranscriptWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub prob: f32,
}

fn ends_sentence(w: &str) -> bool {
    let w = w.trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}']);
    w.ends_with(['.', '!', '?', '\u{2026}'])
}

impl Transcript {
    /// One segment per sentence.
    pub fn from_words(words: &[Word], duration: Time, model: &str, elapsed: f64) -> Transcript {
        let mut segments = Vec::new();
        let mut cur: Vec<&Word> = Vec::new();
        let mut flush = |cur: &mut Vec<&Word>| {
            if cur.is_empty() {
                return;
            }
            segments.push(Segment {
                start: cur[0].start.secs(),
                end: cur[cur.len() - 1].end.secs(),
                text: cur.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "),
                no_speech_prob: 0.0,
                avg_logprob: 0.0,
                words: cur.iter().map(|w| TranscriptWord { start: w.start.secs(), end: w.end.secs(), text: w.text.clone(), prob: 1.0 }).collect(),
            });
            cur.clear();
        };
        for w in words {
            cur.push(w);
            if ends_sentence(&w.text) {
                flush(&mut cur);
            }
        }
        flush(&mut cur);
        Transcript { version: 1, model: model.to_string(), language: "en".into(), language_prob: 1.0, duration: duration.secs(), segments, elapsed }
    }

    pub fn words(&self) -> Vec<Word> {
        self.segments
            .iter()
            .flat_map(|s| s.words.iter())
            .map(|w| Word { start: Time::from_secs(w.start), end: Time::from_secs(w.end), text: w.text.clone() })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_become_segments() {
        let w = |s: f64, e: f64, t: &str| Word { start: Time::from_secs(s), end: Time::from_secs(e), text: t.into() };
        let words = vec![w(0.1, 0.3, "Meet"), w(0.3, 0.8, "Razor."), w(1.0, 1.2, "It's"), w(1.2, 1.6, "fast!"), w(1.8, 2.0, "Really")];
        let t = Transcript::from_words(&words, Time::from_secs(2.2), "kokoro-82m-v1.0", 1.5);
        assert_eq!(t.segments.len(), 3);
        assert_eq!(t.segments[0].text, "Meet Razor.");
        assert_eq!(t.segments[1].start, 1.0);
        assert_eq!(t.segments[2].words[0].prob, 1.0);
        assert_eq!(t.words(), words);
        // The field names razor-analysis reads.
        let j: serde_json::Value = serde_json::to_value(&t).unwrap();
        for k in ["version", "model", "language", "language_prob", "duration", "segments", "elapsed"] {
            assert!(j.get(k).is_some(), "{k}");
        }
        for k in ["start", "end", "text", "no_speech_prob", "avg_logprob", "words"] {
            assert!(j["segments"][0].get(k).is_some(), "{k}");
        }
    }
}
