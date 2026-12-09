//! Source monitor in and out marks, kept per media file on the project so they undo like
//! sequence marks and come back when the clip is opened again.

use super::common::*;
use crate::*;

impl Project {
    /// Set or clear a media file's source in and out marks.
    pub fn set_source_marks(&mut self, media: MediaId, mark_in: Option<Time>, mark_out: Option<Time>) -> EditResult<()> {
        if self.media(media).is_none() {
            return Err(not_found(media));
        }
        if let (Some(i), Some(o)) = (mark_in, mark_out) {
            if o < i {
                return Err(invalid("the out mark has to be after the in mark"));
            }
        }
        if mark_in.map(|t| t < Time::ZERO).unwrap_or(false) || mark_out.map(|t| t < Time::ZERO).unwrap_or(false) {
            return Err(invalid("marks can't be before zero"));
        }
        if mark_in.is_none() && mark_out.is_none() {
            self.source_marks.remove(&media);
        } else {
            self.source_marks.insert(media, (mark_in, mark_out));
        }
        Ok(())
    }

    /// A media file's source in and out marks.
    pub fn source_marks(&self, media: MediaId) -> (Option<Time>, Option<Time>) {
        self.source_marks.get(&media).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    #[test]
    fn source_marks_undo_and_persist() {
        let mut p = Project::new("t");
        let m = crate::testutil::add_media(&mut p, "a", 10.0, true, 1);
        let mut h = History::default();
        let s = Time::from_secs;
        h.apply("Mark In", &mut p, |p| p.set_source_marks(m, Some(s(1.0)), None)).unwrap();
        h.apply("Mark Out", &mut p, |p| p.set_source_marks(m, Some(s(1.0)), Some(s(3.0)))).unwrap();
        assert_eq!(p.source_marks(m), (Some(s(1.0)), Some(s(3.0))));
        assert!(p.set_source_marks(m, Some(s(3.0)), Some(s(1.0))).is_err());
        let back: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.source_marks(m), (Some(s(1.0)), Some(s(3.0))));
        h.undo(&mut p);
        assert_eq!(p.source_marks(m), (Some(s(1.0)), None));
        h.undo(&mut p);
        assert_eq!(p.source_marks(m), (None, None));
        h.redo(&mut p);
        assert_eq!(p.source_marks(m), (Some(s(1.0)), None));
    }
}
