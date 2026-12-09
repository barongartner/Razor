//! Sequence index (Premiere's Sequence Index, Final Cut's Timeline Index): one query over a
//! sequence that lists what is in it with timeline times, filtered by name, kind, role, label,
//! track or time range.
//!
//! It lists items (clips, titles, shapes, generators, adjustment layers, nested and multicam
//! clips), transitions, sequence markers, clip markers (the item's own and its file's markers
//! where the clip shows them), caption cues, and keywords, favorites and rejects where a clip
//! shows a tagged source range. Linked sound of a clip doesn't repeat its picture's keywords and
//! file markers.

use super::{local_ranges_for_source, local_times_for_source, text_matches, AudioRole};
use crate::ids::*;
use crate::media::{Label, Rating};
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Time, TimeRange};
use crate::EditResult;
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexKind {
    Clip,
    Nested,
    Multicam,
    Title,
    Shape,
    Generator,
    Adjustment,
    Transition,
    Marker,
    ClipMarker,
    Caption,
    Keyword,
    Favorite,
    Reject,
}

/// What an entry points at, so the UI can select it and Claude can edit it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IndexTarget {
    Item { item: ItemId },
    Transition { transition: TransitionId },
    Marker { marker: MarkerId },
    /// A marker on the item itself.
    ItemMarker { item: ItemId, marker: MarkerId },
    /// A marker on the item's media file.
    MediaMarker { item: ItemId, media: MediaId, marker: MarkerId },
    Cue { track: CaptionTrackId, cue: CueId },
    Keyword { item: ItemId, range: KeywordRangeId },
    Rated { item: ItemId, range: RatedRangeId },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub kind: IndexKind,
    pub target: IndexTarget,
    /// Item name, marker name, keyword, caption text, transition name.
    pub name: String,
    /// Marker note, title text, the clip a keyword sits on, the caption track.
    pub detail: String,
    /// Timeline time. Point markers have `end == start`.
    pub start: Time,
    pub end: Time,
    pub track: Option<TrackId>,
    pub track_name: String,
    /// Items on audio tracks and what sits on them.
    pub role: Option<AudioRole>,
    pub label: Label,
    pub enabled: bool,
}

/// What to keep. Empty lists keep everything.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IndexFilter {
    /// Every word must appear (any case) in the name, detail or track name.
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub kinds: Vec<IndexKind>,
    /// A role without a subrole matches all its subroles. Entries without a role (picture) never
    /// match a role filter.
    #[serde(default)]
    pub roles: Vec<AudioRole>,
    #[serde(default)]
    pub labels: Vec<Label>,
    #[serde(default)]
    pub tracks: Vec<TrackId>,
    /// Entries touching this range.
    #[serde(default)]
    pub range: Option<TimeRange>,
    /// Leave out disabled items (and what sits on them).
    #[serde(default)]
    pub enabled_only: bool,
}

impl IndexFilter {
    fn keeps(&self, e: &IndexEntry) -> bool {
        if !self.kinds.is_empty() && !self.kinds.contains(&e.kind) {
            return false;
        }
        if !self.labels.is_empty() && !self.labels.contains(&e.label) {
            return false;
        }
        if !self.tracks.is_empty() && !e.track.map(|t| self.tracks.contains(&t)).unwrap_or(false) {
            return false;
        }
        if self.enabled_only && !e.enabled {
            return false;
        }
        if !self.roles.is_empty() {
            let Some(r) = &e.role else { return false };
            let hit = self.roles.iter().any(|f| {
                f.role.name().eq_ignore_ascii_case(r.role.name())
                    && match &f.subrole {
                        None => true,
                        Some(s) => r.subrole.as_deref().map(|x| x.eq_ignore_ascii_case(s)).unwrap_or(false),
                    }
            });
            if !hit {
                return false;
            }
        }
        if let Some(r) = self.range {
            let inside = if e.end > e.start { TimeRange::new(e.start, e.end).overlaps(r) } else { e.start >= r.start && e.start <= r.end };
            if !inside {
                return false;
            }
        }
        if let Some(q) = &self.text {
            if !text_matches(q, &[&e.name, &e.detail, &e.track_name]) {
                return false;
            }
        }
        true
    }
}

fn item_kind(it: &Item) -> (IndexKind, String) {
    match &it.kind {
        ItemKind::Media { .. } => (IndexKind::Clip, String::new()),
        ItemKind::Nested { .. } => (IndexKind::Nested, String::new()),
        ItemKind::Multicam { angle, .. } => (IndexKind::Multicam, format!("angle {}", angle + 1)),
        ItemKind::Title(t) => (IndexKind::Title, t.text.clone()),
        ItemKind::Shape(_) => (IndexKind::Shape, String::new()),
        ItemKind::Generator(g) => (IndexKind::Generator, crate::registry::get(&g.kind).map(|d| d.name.to_string()).unwrap_or_else(|| g.kind.clone())),
        ItemKind::Adjustment => (IndexKind::Adjustment, String::new()),
    }
}

impl Project {
    /// Everything in a sequence that passes `filter`, in timeline order.
    pub fn sequence_index(&self, seq: SequenceId, filter: &IndexFilter) -> EditResult<Vec<IndexEntry>> {
        let s = self.seq(seq)?;
        let mut out: Vec<(usize, IndexEntry)> = Vec::new();
        let mut order = 0usize;
        let mut push = |e: IndexEntry, out: &mut Vec<(usize, IndexEntry)>| {
            if filter.keeps(&e) {
                out.push((order, e));
            }
            order += 1;
        };
        for t in s.tracks() {
            for it in &t.items {
                let role = s.effective_role(it.id);
                let base = |kind: IndexKind, target: IndexTarget, name: String, detail: String, start: Time, end: Time, label: Label| IndexEntry {
                    kind,
                    target,
                    name,
                    detail,
                    start,
                    end,
                    track: Some(t.id),
                    track_name: t.name.clone(),
                    role: role.clone(),
                    label,
                    enabled: it.enabled,
                };
                let (kind, detail) = item_kind(it);
                push(base(kind, IndexTarget::Item { item: it.id }, it.name.clone(), detail, it.start, it.end(), it.label), &mut out);
                for m in it.markers.iter().filter(|m| m.time >= Time::ZERO && m.time < it.duration) {
                    let at = it.start + m.time;
                    push(base(IndexKind::ClipMarker, IndexTarget::ItemMarker { item: it.id, marker: m.id }, m.name.clone(), m.note.clone(), at, at + m.duration, m.color), &mut out);
                }
                // What the clip's file carries, where the clip shows it. Linked sound of a clip
                // with picture of the same file leaves this to the picture.
                let Some(media) = it.media() else { continue };
                if t.kind == TrackKind::Audio && it.link.is_some() && s.items().any(|o| o.link == it.link && o.media() == Some(media) && matches!(o.kind, ItemKind::Media { stream: Stream::Video, .. })) {
                    continue;
                }
                let Some(m) = self.media(media) else { continue };
                for mk in &m.markers {
                    for local in local_times_for_source(it, mk.time) {
                        let at = it.start + local;
                        push(base(IndexKind::ClipMarker, IndexTarget::MediaMarker { item: it.id, media, marker: mk.id }, mk.name.clone(), mk.note.clone(), at, at + mk.duration, mk.color), &mut out);
                    }
                }
                for k in self.keyword_ranges.iter().filter(|k| k.media == media) {
                    for r in local_ranges_for_source(it, k.range) {
                        push(base(IndexKind::Keyword, IndexTarget::Keyword { item: it.id, range: k.id }, k.keyword.clone(), it.name.clone(), it.start + r.start, it.start + r.end, it.label), &mut out);
                    }
                }
                for k in self.rated_ranges.iter().filter(|k| k.media == media) {
                    let kind = if k.rating == Rating::Reject { IndexKind::Reject } else { IndexKind::Favorite };
                    let name = if k.rating == Rating::Reject { "Reject" } else { "Favorite" };
                    for r in local_ranges_for_source(it, k.range) {
                        push(base(kind, IndexTarget::Rated { item: it.id, range: k.id }, name.into(), it.name.clone(), it.start + r.start, it.start + r.end, it.label), &mut out);
                    }
                }
            }
            for x in &t.transitions {
                let r = t.transition_range(x);
                let name = crate::registry::get(&x.kind).map(|d| d.name.to_string()).unwrap_or_else(|| x.kind.clone());
                let role = t.items.iter().find(|i| i.start == x.at || i.end() == x.at).and_then(|i| s.effective_role(i.id));
                let e = IndexEntry {
                    kind: IndexKind::Transition,
                    target: IndexTarget::Transition { transition: x.id },
                    name,
                    detail: String::new(),
                    start: r.start,
                    end: r.end,
                    track: Some(t.id),
                    track_name: t.name.clone(),
                    role,
                    label: Label::None,
                    enabled: true,
                };
                push(e, &mut out);
            }
        }
        for m in &s.markers {
            let e = IndexEntry {
                kind: IndexKind::Marker,
                target: IndexTarget::Marker { marker: m.id },
                name: m.name.clone(),
                detail: m.note.clone(),
                start: m.time,
                end: m.time + m.duration,
                track: None,
                track_name: String::new(),
                role: None,
                label: m.color,
                enabled: true,
            };
            push(e, &mut out);
        }
        for c in &s.captions {
            for q in &c.cues {
                let e = IndexEntry {
                    kind: IndexKind::Caption,
                    target: IndexTarget::Cue { track: c.id, cue: q.id },
                    name: q.text.replace('\n', " "),
                    detail: c.name.clone(),
                    start: q.start,
                    end: q.end,
                    track: None,
                    track_name: c.name.clone(),
                    role: None,
                    label: Label::None,
                    enabled: c.enabled,
                };
                push(e, &mut out);
            }
        }
        out.sort_by_key(|(o, e)| (e.start, *o));
        Ok(out.into_iter().map(|(_, e)| e).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::PlaceMode;
    use crate::testutil::*;

    /// A clip 0..10 showing source 5..15 (picture and sound), music on A2, a title, a marker,
    /// a caption, keywords and a reject on the clip's file.
    fn setup() -> (Project, SequenceId, MediaId, Vec<ItemId>) {
        let (mut p, seq, m) = project();
        let music = add_media(&mut p, "song", 30.0, false, 1);
        let (v, a) = tracks(&p, seq);
        let cam = p.add_clip(seq, m, Some(TimeRange::at(secs(5.0), secs(10.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let mu = p.add_clip(seq, music, Some(TimeRange::at(Time::ZERO, secs(10.0))), Time::ZERO, None, Some(a[1]), PlaceMode::Overwrite).unwrap()[0];
        p.set_track_role(seq, a[1], Some(AudioRole::music())).unwrap();
        let title = p.add_text(seq, v[1], secs(1.0), secs(2.0), "Big Game").unwrap();
        p.rename_item(seq, title, "Opener").unwrap();
        p.add_marker(seq, secs(4.0), "Goal", MarkerKind::Standard, Label::Red).unwrap();
        let ct = p.add_caption_track(seq, "English", "en").unwrap();
        p.add_cue(seq, ct, secs(6.0), secs(7.0), "What a goal").unwrap();
        p.add_keyword(m, Some(TimeRange::new(secs(7.0), secs(9.0))), "Crowd").unwrap();
        p.add_keyword(m, Some(TimeRange::new(secs(0.0), secs(1.0))), "Unused").unwrap();
        p.rate_range(m, Some(TimeRange::new(secs(13.0), secs(20.0))), Rating::Reject).unwrap();
        p.add_media_marker(m, secs(8.0), "Shot on goal", MarkerKind::Standard, Label::None).unwrap();
        p.add_item_marker(seq, cam[0], secs(9.0), "Note", MarkerKind::Todo, Label::Blue).unwrap();
        (p, seq, m, vec![cam[0], cam[1], mu, title])
    }

    fn rows(v: &[IndexEntry]) -> Vec<(IndexKind, String, f64, f64)> {
        v.iter().map(|e| (e.kind, e.name.clone(), e.start.secs(), e.end.secs())).collect()
    }

    #[test]
    fn lists_everything_in_time_order_with_timeline_times() {
        let (p, seq, _, ids) = setup();
        let all = p.sequence_index(seq, &IndexFilter::default()).unwrap();
        let got = rows(&all);
        assert_eq!(
            got,
            vec![
                (IndexKind::Clip, "clip".into(), 0.0, 10.0),
                (IndexKind::Clip, "clip".into(), 0.0, 10.0),
                (IndexKind::Clip, "song".into(), 0.0, 10.0),
                (IndexKind::Title, "Opener".into(), 1.0, 3.0),
                (IndexKind::Keyword, "Crowd".into(), 2.0, 4.0),
                (IndexKind::ClipMarker, "Shot on goal".into(), 3.0, 3.0),
                (IndexKind::Marker, "Goal".into(), 4.0, 4.0),
                (IndexKind::Caption, "What a goal".into(), 6.0, 7.0),
                (IndexKind::Reject, "Reject".into(), 8.0, 10.0),
                (IndexKind::ClipMarker, "Note".into(), 9.0, 9.0),
            ]
        );
        // Keywords and file markers come once, from the picture, not again from its sound.
        assert!(matches!(all[4].target, IndexTarget::Keyword { item, .. } if item == ids[0]));
        assert_eq!(all[3].detail, "Big Game");
    }

    #[test]
    fn filters_by_name_kind_role_label_track_and_range() {
        let (mut p, seq, _, ids) = setup();
        let q = |p: &Project, f: IndexFilter| rows(&p.sequence_index(seq, &f).unwrap());
        let goal = q(&p, IndexFilter { text: Some("GOAL".into()), ..Default::default() });
        assert_eq!(goal.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(), vec!["Shot on goal", "Goal", "What a goal"]);
        let kw = q(&p, IndexFilter { kinds: vec![IndexKind::Keyword, IndexKind::Reject], ..Default::default() });
        assert_eq!(kw.len(), 2);
        let music = q(&p, IndexFilter { roles: vec![AudioRole::music()], ..Default::default() });
        assert_eq!(music, vec![(IndexKind::Clip, "song".into(), 0.0, 10.0)]);
        let dialogue = p.sequence_index(seq, &IndexFilter { roles: vec![AudioRole::dialogue()], ..Default::default() }).unwrap();
        assert_eq!(dialogue.len(), 1);
        assert!(matches!(dialogue[0].target, IndexTarget::Item { item } if item == ids[1]));
        let red = q(&p, IndexFilter { labels: vec![Label::Red], ..Default::default() });
        assert_eq!(red, vec![(IndexKind::Marker, "Goal".into(), 4.0, 4.0)]);
        let (v, _) = tracks(&p, seq);
        let v2 = q(&p, IndexFilter { tracks: vec![v[1]], ..Default::default() });
        assert_eq!(v2, vec![(IndexKind::Title, "Opener".into(), 1.0, 3.0)]);
        let late = q(&p, IndexFilter { range: Some(TimeRange::new(secs(8.5), secs(20.0))), kinds: vec![IndexKind::Reject, IndexKind::ClipMarker, IndexKind::Caption], ..Default::default() });
        assert_eq!(late.iter().map(|r| r.0).collect::<Vec<_>>(), vec![IndexKind::Reject, IndexKind::ClipMarker]);
        // Disabled items and what sits on them drop out with enabled_only.
        p.set_items_enabled(seq, &[ids[0]], false).unwrap();
        let on = q(&p, IndexFilter { enabled_only: true, kinds: vec![IndexKind::Keyword, IndexKind::Clip], ..Default::default() });
        assert_eq!(on.len(), 2, "sound of the clip and the song");
    }

    #[test]
    fn follows_speed_and_transitions_show() {
        let (mut p, seq, _, ids) = setup();
        // Double speed: source 5..25 would need 20 s of a 20 s file; the clip is 0..5 now.
        p.set_speed(seq, ids[0], 2.0, false, false).unwrap();
        let kw = p.sequence_index(seq, &IndexFilter { kinds: vec![IndexKind::Keyword], ..Default::default() }).unwrap();
        assert_eq!(rows(&kw), vec![(IndexKind::Keyword, "Crowd".into(), 1.0, 2.0)]);
        let (v, _) = tracks(&p, seq);
        p.add_transition(seq, v[1], secs(3.0), "razor.transition.cross_dissolve", secs(1.0), TransitionAlign::EndAtCut).unwrap();
        let x = p.sequence_index(seq, &IndexFilter { kinds: vec![IndexKind::Transition], ..Default::default() }).unwrap();
        assert_eq!(rows(&x), vec![(IndexKind::Transition, "Cross Dissolve".into(), 2.0, 3.0)]);
        let json = serde_json::to_string(&x).unwrap();
        assert!(json.contains("\"kind\":\"transition\""));
        assert!(p.sequence_index(SequenceId(9999), &IndexFilter::default()).is_err());
    }
}
