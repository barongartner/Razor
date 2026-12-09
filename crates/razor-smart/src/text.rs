//! Words to terms: normalizing, a light English stemmer and a stopword list, shared by auto
//! chapters (lexical cohesion and chapter names) and B-roll placement (keyword matching).

use crate::silence::normalize_word;
use std::collections::HashMap;

/// Common English words that carry no topic, plus spoken fillers.
pub const STOPWORDS: &[&str] = &[
    "a", "about", "above", "actually", "after", "again", "against", "ah", "all", "also", "am", "an", "and", "any", "are", "around", "as",
    "at", "back", "basically", "be", "because", "been", "before", "being", "below", "between", "both", "but", "by", "can", "could",
    "did", "do", "does", "doing", "don't", "done", "down", "during", "each", "even", "every", "few", "for", "from", "get", "gets",
    "getting", "go", "goes", "going", "gonna", "good", "got", "gotta", "had", "has", "have", "having", "he", "her", "here", "hers",
    "him", "his", "how", "i", "i'm", "if", "in", "into", "is", "it", "it's", "its", "just", "kind", "know", "let", "let's", "like",
    "literally", "lot", "made", "make", "many", "maybe", "me", "mean", "might", "more", "most", "much", "must", "my", "need", "new",
    "no", "not", "now", "of", "off", "oh", "ok", "okay", "on", "once", "one", "only", "or", "other", "our", "out", "over", "own",
    "pretty", "really", "right", "said", "same", "say", "see", "she", "should", "so", "some", "something", "sort", "still", "such",
    "sure", "take", "than", "that", "that's", "the", "their", "them", "then", "there", "there's", "these", "they", "thing", "things",
    "think", "this", "those", "through", "to", "too", "uh", "um", "under", "until", "up", "us", "use", "very", "want", "was", "way",
    "we", "we're", "well", "went", "were", "what", "when", "where", "which", "while", "who", "why", "will", "with", "would", "yeah",
    "yes", "yet", "you", "you're", "your", "yours", "erm", "hmm", "mm", "mhm", "uhm", "gonna", "wanna", "two", "three", "first",
    "time", "today", "great", "stuff", "guys", "awesome", "cool", "everything", "anything", "nothing", "bit", "can't", "didn't", "doesn't", "isn't", "wasn't", "won't", "i've", "i'll", "you've", "we've", "they're", "look",
];

/// Lowercase, punctuation stripped (see `silence::normalize_word`).
pub fn norm(s: &str) -> String {
    normalize_word(s)
}

pub fn is_stopword(w: &str) -> bool {
    w.chars().count() < 3 || STOPWORDS.contains(&w) || w.chars().all(|c| c.is_ascii_digit())
}

/// A light suffix stripper: plurals, "-ing", "-ed", a final "e" and "y", so "skates", "skating",
/// "skated" and "skate" meet, and so do "goalie" and "goalies", "story" and "stories".
pub fn stem(w: &str) -> String {
    if !w.is_ascii() {
        return w.to_string();
    }
    let n = w.len();
    let mut s = if n > 4 && w.ends_with("ies") {
        w[..n - 3].to_string() + "i"
    } else if n > 5 && w.ends_with("ing") {
        undouble(w[..n - 3].to_string())
    } else if n > 4 && w.ends_with("ed") && !w.ends_with("eed") {
        undouble(w[..n - 2].to_string())
    } else if n > 3 && w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us") && !w.ends_with("is") {
        w[..n - 1].to_string()
    } else {
        w.to_string()
    };
    if s.len() > 4 && s.ends_with('e') {
        s.pop();
    }
    if s.len() > 3 && s.ends_with('y') {
        s.pop();
        s.push('i');
    }
    s
}

fn undouble(s: String) -> String {
    let b = s.as_bytes();
    let n = b.len();
    if n > 3 && b[n - 1] == b[n - 2] && !matches!(b[n - 1], b'l' | b's' | b'z') {
        return s[..n - 1].to_string();
    }
    s
}

/// Interns terms so windows can count them in flat arrays.
#[derive(Default)]
pub struct Vocab {
    ids: HashMap<String, u32>,
    pub terms: Vec<String>,
    /// Surface forms seen per term with counts, for naming.
    surface: Vec<HashMap<String, u32>>,
}

impl Vocab {
    pub fn id(&mut self, stem: &str, surface: &str) -> u32 {
        let id = match self.ids.get(stem) {
            Some(i) => *i,
            None => {
                let i = self.terms.len() as u32;
                self.ids.insert(stem.to_string(), i);
                self.terms.push(stem.to_string());
                self.surface.push(HashMap::new());
                i
            }
        };
        *self.surface[id as usize].entry(surface.to_string()).or_insert(0) += 1;
        id
    }
    pub fn len(&self) -> usize {
        self.terms.len()
    }
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }
    /// Most common surface form (ties go to the alphabetically first, so it's deterministic).
    pub fn surface(&self, id: u32) -> &str {
        self.surface[id as usize].iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0))).map(|x| x.0.as_str()).unwrap_or("")
    }
}

/// Content term id for each word (None for stopwords and empties).
pub fn content_terms<'a>(words: impl Iterator<Item = &'a str>, vocab: &mut Vocab) -> Vec<Option<u32>> {
    words
        .map(|w| {
            let n = norm(w);
            if n.is_empty() || is_stopword(&n) {
                return None;
            }
            Some(vocab.id(&stem(&n), &n))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_meet() {
        let groups: &[&[&str]] = &[
            &["skate", "skates", "skating", "skated"],
            &["goalie", "goalies"],
            &["story", "stories"],
            &["play", "plays", "played", "playing"],
            &["run", "running", "runs"],
            &["stop", "stopped", "stops"],
            &["pass", "passes"],
        ];
        for g in groups {
            let s0 = stem(g[0]);
            for w in *g {
                assert_eq!(stem(w), s0, "{w} vs {}", g[0]);
            }
        }
        assert_ne!(stem("bus"), stem("but"));
        assert_eq!(stem("café"), "café");
        assert_eq!(stem("game"), "game");
    }

    #[test]
    fn stopwords_and_surface() {
        assert!(is_stopword("the") && is_stopword("um") && is_stopword("42") && is_stopword("ab"));
        assert!(!is_stopword("goalie"));
        let mut v = Vocab::default();
        let t = content_terms(["The", "Goalies", "goalie,", "um", "goalie"].into_iter(), &mut v);
        assert_eq!(t[0], None);
        assert_eq!(t[3], None);
        assert_eq!(t[1], t[2]);
        assert_eq!(v.surface(t[2].unwrap()), "goalie");
    }
}
