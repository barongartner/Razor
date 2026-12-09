//! "Search footage by what's said": an index over every media item's transcript. A query is a
//! word or phrase; hits are (media, time range) with the surrounding words for context.
//! Matching ignores case and punctuation ("Don't." matches "dont"), and the last query word
//! matches as a prefix so results show up while typing.

use crate::formats::Transcript;
use razor_core::{MediaId, Time, TimeRange};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Hit {
    pub media: MediaId,
    /// Media time of the matched words.
    pub range: TimeRange,
    /// The matched words as spoken.
    pub text: String,
    /// A few words either side.
    pub context: String,
    /// Mean Whisper word probability of the match, 0..1.
    pub confidence: f32,
}

struct Doc {
    media: MediaId,
    /// (normalized, original, start, end, prob)
    words: Vec<(String, String, Time, Time, f32)>,
}

#[derive(Default)]
pub struct TranscriptIndex {
    docs: Vec<Doc>,
    /// Normalized word to (doc, word index).
    postings: HashMap<String, Vec<(u32, u32)>>,
}

/// Lowercase, keep letters and digits only.
pub fn normalize(word: &str) -> String {
    word.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

fn tokens(q: &str) -> Vec<String> {
    q.split_whitespace().map(normalize).filter(|w| !w.is_empty()).collect()
}

impl TranscriptIndex {
    pub fn new() -> TranscriptIndex {
        TranscriptIndex::default()
    }

    /// Index every finished transcript in a project (reads the files; call off the UI thread
    /// for big projects, then keep the index and `add` new transcripts as they land).
    pub fn from_project(p: &razor_core::Project) -> TranscriptIndex {
        let mut ix = TranscriptIndex::new();
        for m in &p.media {
            if let Some(path) = m.analysis_done(razor_core::AnalysisKind::Transcript) {
                if let Ok(t) = crate::formats::load::<Transcript>(path) {
                    ix.add(m.id, &t);
                }
            }
        }
        ix
    }

    /// Add (or replace) one media item's transcript.
    pub fn add(&mut self, media: MediaId, t: &Transcript) {
        self.remove(media);
        let di = self.docs.len() as u32;
        let words: Vec<_> = t
            .words()
            .map(|w| (normalize(&w.text), w.text.trim().to_string(), Time::from_secs(w.start), Time::from_secs(w.end), w.prob))
            .filter(|w| !w.0.is_empty())
            .collect();
        for (i, w) in words.iter().enumerate() {
            self.postings.entry(w.0.clone()).or_default().push((di, i as u32));
        }
        self.docs.push(Doc { media, words });
    }

    pub fn remove(&mut self, media: MediaId) {
        if let Some(i) = self.docs.iter().position(|d| d.media == media) {
            self.docs.remove(i);
            let i = i as u32;
            self.postings.retain(|_, v| {
                v.retain(|p| p.0 != i);
                for p in v.iter_mut() {
                    if p.0 > i {
                        p.0 -= 1;
                    }
                }
                !v.is_empty()
            });
        }
    }

    pub fn len(&self) -> usize {
        self.docs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// Every place the phrase is said, in media order then time order, at most `limit`.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        let q = tokens(query);
        if q.is_empty() {
            return Vec::new();
        }
        let last = q.len() - 1;
        // Starting positions: exact postings of the first word (or prefix matches when the
        // query is a single word).
        let mut starts: Vec<(u32, u32)> = if last == 0 {
            self.postings.iter().filter(|(k, _)| k.starts_with(&q[0])).flat_map(|(_, v)| v.iter().copied()).collect()
        } else {
            self.postings.get(&q[0]).cloned().unwrap_or_default()
        };
        starts.sort_unstable();
        let mut hits = Vec::new();
        for (d, i) in starts {
            let doc = &self.docs[d as usize];
            let i = i as usize;
            if i + q.len() > doc.words.len() {
                continue;
            }
            let ok = q.iter().enumerate().all(|(k, qw)| {
                let w = &doc.words[i + k].0;
                if k == last { w.starts_with(qw.as_str()) } else { w == qw }
            });
            if !ok {
                continue;
            }
            let m = &doc.words[i..i + q.len()];
            let ctx_a = i.saturating_sub(5);
            let ctx_b = (i + q.len() + 5).min(doc.words.len());
            hits.push(Hit {
                media: doc.media,
                range: TimeRange::new(m[0].2, m[m.len() - 1].3),
                text: m.iter().map(|w| w.1.as_str()).collect::<Vec<_>>().join(" "),
                context: doc.words[ctx_a..ctx_b].iter().map(|w| w.1.as_str()).collect::<Vec<_>>().join(" "),
                confidence: m.iter().map(|w| w.4).sum::<f32>() / m.len() as f32,
            });
            if hits.len() >= limit {
                break;
            }
        }
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::{Segment, TranscriptWord};

    fn tr(words: &[(&str, f64)]) -> Transcript {
        Transcript {
            segments: vec![Segment {
                words: words.iter().map(|(w, t)| TranscriptWord { start: *t, end: t + 0.3, text: w.to_string(), prob: 0.9 }).collect(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn phrase_and_prefix() {
        let mut ix = TranscriptIndex::new();
        ix.add(MediaId(1), &tr(&[("Okay,", 0.0), ("so", 0.5), ("the", 1.0), ("Mustangs", 1.5), ("won", 2.0), ("tonight.", 2.5)]));
        ix.add(MediaId(2), &tr(&[("We", 0.0), ("won!", 0.4), ("Don't", 1.0), ("stop.", 1.4)]));
        let h = ix.search("the mustangs", 10);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].media, MediaId(1));
        assert_eq!(h[0].range.start, Time::from_secs(1.0));
        assert_eq!(h[0].text, "the Mustangs");
        let h = ix.search("WON", 10);
        assert_eq!(h.len(), 2);
        assert_eq!(ix.search("dont stop", 10).len(), 1);
        assert_eq!(ix.search("mustangs w", 10).len(), 1, "prefix on the last word");
        assert!(ix.search("lost", 10).is_empty());
        ix.add(MediaId(1), &tr(&[("nothing", 0.0)]));
        assert!(ix.search("mustangs", 10).is_empty(), "re-adding replaces");
        assert_eq!(ix.search("won", 10).len(), 1);
        ix.remove(MediaId(2));
        assert!(ix.search("won", 10).is_empty());
    }
}
