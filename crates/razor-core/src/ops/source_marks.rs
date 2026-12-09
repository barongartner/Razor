//! Source monitor in and out marks, kept per media item in the project (Premiere keeps them on
//! the master clip), so marking a clip is an undoable edit like any other and the marks are
//! still there when the clip is opened again or the project is reopened.

use super::common::*;
use crate::ids::MediaId;
use crate::project::{Project, SourceMarks};
use crate::time::Time;
use crate::EditResult;

impl Project {
    /// The source monitor marks of a media item: (in, out).
    pub fn source_marks(&self, media: MediaId) -> (Option<Time>, Option<Time>) {
        self.source_marks.iter().find(|m| m.media == media).map(|m| (m.mark_in, m.mark_out)).unwrap_or((None, None))
    }

    /// Set (or clear, with `None`) a media item's source in and out marks. The out mark is
    /// exclusive, like the sequence's: it sits after the last frame that's in.
    pub fn set_source_marks(&mut self, media: MediaId, mark_in: Option<Time>, mark_out: Option<Time>) -> EditResult<()> {
        if self.media(media).is_none() {
            return Err(not_found(media));
        }
        if let (Some(i), Some(o)) = (mark_in, mark_out) {
            if o <= i {
                return Err(invalid("the out mark has to be after the in mark"));
            }
        }
        if mark_in.is_some_and(|t| t < Time::ZERO) || mark_out.is_some_and(|t| t < Time::ZERO) {
            return Err(invalid("marks can't be before zero"));
        }
        self.source_marks.retain(|m| m.media != media);
        if mark_in.is_some() || mark_out.is_some() {
            self.source_marks.push(SourceMarks { media, mark_in, mark_out });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::history::History;
    use crate::ids::MediaId;
    use crate::time::Time;

    fn s(x: f64) -> Time {
        Time::from_secs(x)
    }

    #[test]
    fn marks_are_undoable_and_clearable() {
        let (mut p, _, m) = crate::testutil::project();
        let mut h = History::default();
        assert_eq!(p.source_marks(m), (None, None));
        h.apply("Mark In", &mut p, |p| p.set_source_marks(m, Some(s(1.0)), None)).unwrap();
        h.apply("Mark Out", &mut p, |p| p.set_source_marks(m, Some(s(1.0)), Some(s(2.0)))).unwrap();
        assert_eq!(p.source_marks(m), (Some(s(1.0)), Some(s(2.0))));
        assert!(h.apply("Mark Out", &mut p, |p| p.set_source_marks(m, Some(s(1.0)), Some(s(0.5)))).is_err());
        assert_eq!(h.undo_label(), Some("Mark Out"));
        h.undo(&mut p);
        assert_eq!(p.source_marks(m), (Some(s(1.0)), None));
        h.undo(&mut p);
        assert_eq!(p.source_marks(m), (None, None));
        h.redo(&mut p);
        h.apply("Clear In and Out", &mut p, |p| p.set_source_marks(m, None, None)).unwrap();
        assert!(p.source_marks.is_empty());
        assert!(p.set_source_marks(MediaId(999_999), Some(s(1.0)), None).is_err());
        assert!(p.validate().is_ok());
    }
}
