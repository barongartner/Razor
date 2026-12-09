//! Keywords (Final Cut keyword collections) and favorite / reject ranges on media.
//!
//! A keyword sits on a whole file or on a range of it, in source time. Ranges of one keyword on
//! one file never overlap: adding a keyword over a range that touches or overlaps the same
//! keyword merges them, and removing a keyword from part of a range cuts it. Keywords match
//! without regard to case; the first spelling used is kept.
//!
//! Every keyword is a keyword collection (`keyword_collections`), and smart bins can collect by
//! keyword with `SmartRule::Keyword`.
//!
//! Favorites and rejects are ranges too. A moment of a file is a favorite, a reject or neither:
//! rating a range takes that range out of any other rated range first. `Rating::None` unrates.

use super::common::*;
use crate::ids::*;
use crate::media::*;
use crate::project::Project;
use crate::time::{Time, TimeRange};
use crate::validate::Check;
use crate::EditResult;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeywordRange {
    pub id: KeywordRangeId,
    pub media: MediaId,
    pub keyword: String,
    /// Source time. The whole file is `[0, duration)`.
    pub range: TimeRange,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RatedRange {
    pub id: RatedRangeId,
    pub media: MediaId,
    /// `Favorite` or `Reject`.
    pub rating: Rating,
    /// Source time.
    pub range: TimeRange,
}

/// One keyword collection: a keyword and the files that have it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct KeywordCollection {
    pub keyword: String,
    pub media: Vec<MediaId>,
    pub ranges: usize,
}

fn same_kw(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// `r` minus `cut`: zero, one or two pieces.
fn subtract(r: TimeRange, cut: TimeRange) -> Vec<TimeRange> {
    if !r.overlaps(cut) {
        return vec![r];
    }
    let mut out = Vec::new();
    if r.start < cut.start {
        out.push(TimeRange::new(r.start, cut.start));
    }
    if cut.end < r.end {
        out.push(TimeRange::new(cut.end, r.end));
    }
    out
}

/// True when the two ranges overlap or touch.
fn touches(a: TimeRange, b: TimeRange) -> bool {
    a.start <= b.end && b.start <= a.end
}

impl Project {
    /// The whole file, or `range` clipped to it. Refuses an empty result.
    fn media_range(&self, media: MediaId, range: Option<TimeRange>) -> EditResult<TimeRange> {
        let m = self.media(media).ok_or_else(|| not_found(media))?;
        let full = TimeRange::new(Time::ZERO, m.info.duration);
        let r = match range {
            None => full,
            Some(r) => TimeRange::new(r.start.max(Time::ZERO), r.end.min(m.info.duration)),
        };
        if r.is_empty() {
            return Err(invalid("that range is outside the file"));
        }
        Ok(r)
    }

    /// Tag a file, or a range of it, with a keyword. Merges with ranges of the same keyword it
    /// touches. Returns the range that now holds it.
    pub fn add_keyword(&mut self, media: MediaId, range: Option<TimeRange>, keyword: &str) -> EditResult<KeywordRangeId> {
        let kw = keyword.trim();
        if kw.is_empty() {
            return Err(invalid("a keyword needs some text"));
        }
        let mut r = self.media_range(media, range)?;
        // Keep the spelling the project already uses for this keyword.
        let spelling = self.keyword_ranges.iter().find(|k| same_kw(&k.keyword, kw)).map(|k| k.keyword.clone()).unwrap_or_else(|| kw.to_string());
        let mut keep_id = None;
        self.keyword_ranges.retain(|k| {
            if k.media == media && same_kw(&k.keyword, kw) && touches(k.range, r) {
                r = TimeRange::new(r.start.min(k.range.start), r.end.max(k.range.end));
                keep_id = keep_id.or(Some(k.id));
                false
            } else {
                true
            }
        });
        let id = keep_id.unwrap_or_else(|| self.alloc());
        self.keyword_ranges.push(KeywordRange { id, media, keyword: spelling, range: r });
        self.sort_keyword_ranges();
        Ok(id)
    }

    /// Several keywords on the same file or range.
    pub fn add_keywords(&mut self, media: MediaId, range: Option<TimeRange>, keywords: &[&str]) -> EditResult<Vec<KeywordRangeId>> {
        keywords.iter().map(|k| self.add_keyword(media, range, k)).collect()
    }

    fn sort_keyword_ranges(&mut self) {
        self.keyword_ranges.sort_by(|a, b| (a.media, a.keyword.to_lowercase(), a.range.start).cmp(&(b.media, b.keyword.to_lowercase(), b.range.start)));
    }

    /// Take a keyword off a file (`range` None) or off part of it; ranges are cut around the
    /// part. Returns how many ranges were touched; an error when the keyword wasn't there.
    pub fn remove_keyword(&mut self, media: MediaId, range: Option<TimeRange>, keyword: &str) -> EditResult<usize> {
        let cut = self.media_range(media, range)?;
        let mut touched = 0;
        let mut out = Vec::new();
        let old = std::mem::take(&mut self.keyword_ranges);
        for k in old {
            if k.media == media && same_kw(&k.keyword, keyword) && k.range.overlaps(cut) {
                touched += 1;
                for (i, piece) in subtract(k.range, cut).into_iter().enumerate() {
                    let id = if i == 0 { k.id } else { self.alloc() };
                    out.push(KeywordRange { id, range: piece, ..k.clone() });
                }
            } else {
                out.push(k);
            }
        }
        self.keyword_ranges = out;
        self.sort_keyword_ranges();
        if touched == 0 {
            return Err(not_found(format!("keyword {keyword} on {media}")));
        }
        Ok(touched)
    }

    pub fn remove_keyword_range(&mut self, id: KeywordRangeId) -> EditResult<()> {
        let n = self.keyword_ranges.len();
        self.keyword_ranges.retain(|k| k.id != id);
        if n == self.keyword_ranges.len() { Err(not_found(id)) } else { Ok(()) }
    }

    /// Rename a keyword everywhere (renaming a keyword collection). Renaming onto a keyword that
    /// exists merges the two collections.
    pub fn rename_keyword(&mut self, from: &str, to: &str) -> EditResult<()> {
        let to = to.trim();
        if to.is_empty() {
            return Err(invalid("a keyword needs some text"));
        }
        let moving: Vec<KeywordRange> = self.keyword_ranges.iter().filter(|k| same_kw(&k.keyword, from)).cloned().collect();
        if moving.is_empty() {
            return Err(not_found(format!("keyword {from}")));
        }
        self.keyword_ranges.retain(|k| !same_kw(&k.keyword, from));
        // Re-adding merges with the target keyword's ranges (and adopts its spelling if it has one).
        if !self.keyword_ranges.iter().any(|k| same_kw(&k.keyword, to)) {
            for k in &moving {
                self.keyword_ranges.push(KeywordRange { keyword: to.to_string(), ..k.clone() });
            }
            self.sort_keyword_ranges();
            return Ok(());
        }
        for k in moving {
            self.add_keyword(k.media, Some(k.range), to)?;
        }
        Ok(())
    }

    /// Delete a keyword collection: the keyword comes off every file.
    pub fn delete_keyword(&mut self, keyword: &str) -> EditResult<usize> {
        let n = self.keyword_ranges.len();
        self.keyword_ranges.retain(|k| !same_kw(&k.keyword, keyword));
        match n - self.keyword_ranges.len() {
            0 => Err(not_found(format!("keyword {keyword}"))),
            d => Ok(d),
        }
    }

    /// Keyword ranges on one file, in time order per keyword.
    pub fn keywords_of(&self, media: MediaId) -> Vec<&KeywordRange> {
        self.keyword_ranges.iter().filter(|k| k.media == media).collect()
    }

    /// Keywords on a file at a source time.
    pub fn keywords_at(&self, media: MediaId, t: Time) -> Vec<&str> {
        self.keyword_ranges.iter().filter(|k| k.media == media && k.range.contains(t)).map(|k| k.keyword.as_str()).collect()
    }

    /// Every range of one keyword, across files.
    pub fn keyword_ranges_of(&self, keyword: &str) -> Vec<&KeywordRange> {
        self.keyword_ranges.iter().filter(|k| same_kw(&k.keyword, keyword)).collect()
    }

    /// Keyword collections, sorted by name.
    pub fn keyword_collections(&self) -> Vec<KeywordCollection> {
        let mut out: Vec<KeywordCollection> = Vec::new();
        for k in &self.keyword_ranges {
            match out.iter_mut().find(|c| same_kw(&c.keyword, &k.keyword)) {
                Some(c) => {
                    c.ranges += 1;
                    if !c.media.contains(&k.media) {
                        c.media.push(k.media);
                    }
                }
                None => out.push(KeywordCollection { keyword: k.keyword.clone(), media: vec![k.media], ranges: 1 }),
            }
        }
        out.sort_by_key(|c| c.keyword.to_lowercase());
        out
    }

    /// Mark a file or part of it a favorite or a reject (`Rating::None` clears ratings there).
    /// The range is taken out of every rated range of the file first, so a moment never has two
    /// ratings. A new range touching one with the same rating merges with it. Returns the range
    /// that now holds the rating (None when unrating).
    pub fn rate_range(&mut self, media: MediaId, range: Option<TimeRange>, rating: Rating) -> EditResult<Option<RatedRangeId>> {
        let mut r = self.media_range(media, range)?;
        let old = std::mem::take(&mut self.rated_ranges);
        let mut out = Vec::new();
        for k in old {
            if k.media != media || !k.range.overlaps(r) {
                out.push(k);
                continue;
            }
            for (i, piece) in subtract(k.range, r).into_iter().enumerate() {
                let id = if i == 0 { k.id } else { self.alloc() };
                out.push(RatedRange { id, range: piece, ..k.clone() });
            }
        }
        let mut result = None;
        if rating != Rating::None {
            let mut keep = None;
            out.retain(|k| {
                if k.media == media && k.rating == rating && touches(k.range, r) {
                    r = TimeRange::new(r.start.min(k.range.start), r.end.max(k.range.end));
                    keep = keep.or(Some(k.id));
                    false
                } else {
                    true
                }
            });
            let id = keep.unwrap_or_else(|| self.alloc());
            out.push(RatedRange { id, media, rating, range: r });
            result = Some(id);
        }
        out.sort_by_key(|k| (k.media, k.range.start));
        self.rated_ranges = out;
        Ok(result)
    }

    pub fn rated_ranges_of(&self, media: MediaId) -> Vec<&RatedRange> {
        self.rated_ranges.iter().filter(|k| k.media == media).collect()
    }

    /// Favorite, reject or none at a source time of a file.
    pub fn rating_at(&self, media: MediaId, t: Time) -> Rating {
        self.rated_ranges.iter().find(|k| k.media == media && k.range.contains(t)).map(|k| k.rating).unwrap_or(Rating::None)
    }

    pub(crate) fn validate_keywords(&self, c: &mut Check) {
        let check_range = |c: &mut Check, what: &str, media: MediaId, r: TimeRange| match self.media(media) {
            None => c.err(format!("{what} points at missing media {media}")),
            Some(m) => {
                if r.is_empty() || r.start < Time::ZERO || r.end > m.info.duration {
                    c.err(format!("{what} range is outside {}", m.name));
                }
            }
        };
        for (i, k) in self.keyword_ranges.iter().enumerate() {
            let what = format!("keyword {} ({})", k.id, k.keyword);
            c.id("keyword range", k.id.0, &what);
            if k.keyword.trim().is_empty() {
                c.err(format!("{what} has no text"));
            }
            check_range(c, &what, k.media, k.range);
            for o in &self.keyword_ranges[i + 1..] {
                if o.media == k.media && same_kw(&o.keyword, &k.keyword) && o.range.overlaps(k.range) {
                    c.err(format!("{what} overlaps {} of the same keyword", o.id));
                }
            }
        }
        for (i, k) in self.rated_ranges.iter().enumerate() {
            let what = format!("rated range {}", k.id);
            c.id("rated range", k.id.0, &what);
            if k.rating == Rating::None {
                c.err(format!("{what} has no rating"));
            }
            check_range(c, &what, k.media, k.range);
            for o in &self.rated_ranges[i + 1..] {
                if o.media == k.media && o.range.overlaps(k.range) {
                    c.err(format!("{what} overlaps rated range {}", o.id));
                }
            }
        }
    }
}

impl SmartRule {
    /// `matches` with the project at hand, so keyword rules can see keyword ranges. Use this
    /// one; plain `matches` has no project and never matches a keyword rule.
    pub fn matches_in(&self, p: &Project, m: &MediaItem, transcript: Option<&str>) -> bool {
        match self {
            SmartRule::Keyword { keyword } => p.keyword_ranges.iter().any(|k| k.media == m.id && same_kw(&k.keyword, keyword)),
            SmartRule::All { rules } => rules.iter().all(|r| r.matches_in(p, m, transcript)),
            SmartRule::Any { rules } => rules.iter().any(|r| r.matches_in(p, m, transcript)),
            other => other.matches(m, transcript),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    fn r(a: f64, b: f64) -> TimeRange {
        TimeRange::new(secs(a), secs(b))
    }

    fn spans(p: &Project, m: MediaId, kw: &str) -> Vec<(f64, f64)> {
        p.keywords_of(m).iter().filter(|k| same_kw(&k.keyword, kw)).map(|k| (k.range.start.secs(), k.range.end.secs())).collect()
    }

    #[test]
    fn add_merge_and_cut() {
        let (mut p, _, m) = project();
        let a = p.add_keyword(m, Some(r(1.0, 3.0)), "Goal").unwrap();
        p.add_keyword(m, Some(r(5.0, 6.0)), "goal").unwrap();
        assert_valid(&p);
        assert_eq!(spans(&p, m, "goal"), vec![(1.0, 3.0), (5.0, 6.0)]);
        // Overlapping 2..5 joins both into one, keeping the first id and spelling.
        let b = p.add_keyword(m, Some(r(2.0, 5.0)), "GOAL").unwrap();
        assert_eq!(a, b);
        assert_eq!(spans(&p, m, "goal"), vec![(1.0, 6.0)]);
        assert_eq!(p.keywords_of(m)[0].keyword, "Goal");
        // Cut the middle out: two pieces.
        assert_eq!(p.remove_keyword(m, Some(r(2.0, 3.0)), "goal").unwrap(), 1);
        assert_valid(&p);
        assert_eq!(spans(&p, m, "goal"), vec![(1.0, 2.0), (3.0, 6.0)]);
        assert_eq!(p.keywords_at(m, secs(4.0)), vec!["Goal"]);
        assert!(p.keywords_at(m, secs(2.5)).is_empty());
        assert!(p.remove_keyword(m, Some(r(10.0, 11.0)), "goal").is_err());
        // Ranges clamp to the file; whole-file keyword.
        p.add_keyword(m, Some(r(18.0, 99.0)), "end").unwrap();
        assert_eq!(spans(&p, m, "end"), vec![(18.0, 20.0)]);
        p.add_keyword(m, None, "whole").unwrap();
        assert_eq!(spans(&p, m, "whole"), vec![(0.0, 20.0)]);
        assert!(p.add_keyword(m, Some(r(30.0, 40.0)), "x").is_err());
        assert!(p.add_keyword(m, None, "  ").is_err());
        assert_valid(&p);
    }

    #[test]
    fn collections_rename_delete_and_smart_bins() {
        let (mut p, _, m) = project();
        let m2 = add_media(&mut p, "two", 10.0, true, 1);
        p.add_keywords(m, Some(r(0.0, 2.0)), &["Crowd", "Night"]).unwrap();
        p.add_keyword(m2, None, "crowd").unwrap();
        p.add_keyword(m2, Some(r(0.0, 1.0)), "Fans").unwrap();
        let cols = p.keyword_collections();
        assert_eq!(cols.iter().map(|c| c.keyword.as_str()).collect::<Vec<_>>(), vec!["Crowd", "Fans", "Night"]);
        assert_eq!(cols[0].media, vec![m, m2]);
        let bin = p.add_smart_bin("Crowd", SmartRule::Keyword { keyword: "crowd".into() });
        assert_eq!(p.smart_bin_items(bin, &|_| None).unwrap(), vec![m, m2]);
        let both = p.add_smart_bin("Night crowd", SmartRule::All { rules: vec![SmartRule::Keyword { keyword: "night".into() }, SmartRule::Kind { kind: MediaKind::Video }] });
        assert_eq!(p.smart_bin_items(both, &|_| None).unwrap(), vec![m]);
        // Renaming Fans onto Crowd merges the 0..1 range into m2's whole-file Crowd range.
        p.rename_keyword("fans", "Crowd").unwrap();
        assert_valid(&p);
        assert_eq!(spans(&p, m2, "crowd"), vec![(0.0, 10.0)]);
        p.rename_keyword("night", "Dark").unwrap();
        assert_eq!(spans(&p, m, "dark"), vec![(0.0, 2.0)]);
        assert_eq!(p.delete_keyword("crowd").unwrap(), 2);
        assert!(p.smart_bin_items(bin, &|_| None).unwrap().is_empty());
        assert!(p.delete_keyword("crowd").is_err());
        // Removing a file takes its keywords with it.
        p.remove_media(&[m], true).unwrap();
        assert!(p.keyword_ranges.is_empty());
        assert_valid(&p);
        let j = p.to_json();
        assert_eq!(Project::from_json(&j).unwrap(), p);
    }

    #[test]
    fn favorites_and_rejects_never_overlap() {
        let (mut p, _, m) = project();
        let f = p.rate_range(m, Some(r(0.0, 10.0)), Rating::Favorite).unwrap().unwrap();
        p.rate_range(m, Some(r(4.0, 6.0)), Rating::Reject).unwrap();
        assert_valid(&p);
        let got: Vec<(f64, f64, Rating)> = p.rated_ranges_of(m).iter().map(|k| (k.range.start.secs(), k.range.end.secs(), k.rating)).collect();
        assert_eq!(got, vec![(0.0, 4.0, Rating::Favorite), (4.0, 6.0, Rating::Reject), (6.0, 10.0, Rating::Favorite)]);
        assert_eq!(p.rated_ranges_of(m)[0].id, f);
        assert_eq!(p.rating_at(m, secs(5.0)), Rating::Reject);
        assert_eq!(p.rating_at(m, secs(15.0)), Rating::None);
        // Favoriting the reject again joins everything back into one favorite.
        p.rate_range(m, Some(r(4.0, 6.0)), Rating::Favorite).unwrap();
        assert_eq!(p.rated_ranges_of(m).len(), 1);
        assert_eq!(p.rated_ranges_of(m)[0].range, r(0.0, 10.0));
        // Unrate a piece.
        assert_eq!(p.rate_range(m, Some(r(9.0, 12.0)), Rating::None).unwrap(), None);
        assert_eq!(p.rated_ranges_of(m)[0].range, r(0.0, 9.0));
        assert_valid(&p);
    }

    #[test]
    fn validate_catches_bad_ranges() {
        let (mut p, _, m) = project();
        p.add_keyword(m, Some(r(1.0, 2.0)), "a").unwrap();
        p.rate_range(m, Some(r(1.0, 2.0)), Rating::Favorite).unwrap();
        let mut bad = p.clone();
        let mut k = bad.keyword_ranges[0].clone();
        k.id = bad.alloc();
        k.keyword = "A".into();
        bad.keyword_ranges.push(k);
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("overlaps")));
        let mut bad = p.clone();
        bad.keyword_ranges[0].range.end = secs(50.0);
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("outside")));
        let mut bad = p.clone();
        bad.rated_ranges[0].rating = Rating::None;
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("no rating")));
        let mut bad = p.clone();
        bad.keyword_ranges[0].media = MediaId(999);
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("missing media")));
    }
}
