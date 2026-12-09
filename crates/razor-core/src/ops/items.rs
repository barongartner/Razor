//! Items that make their own picture (titles, shapes, generators, color mattes, adjustment
//! layers) and item housekeeping: copy, paste, duplicate, enable, rename, label, groups, clip
//! markers and saved title styles.

use super::common::*;
use super::timeline::{item_fits_track, locate, PlaceMode, MIN_DURATION};
use crate::ids::*;
use crate::media::Label;
use crate::project::Project;
use crate::registry;
use crate::sequence::*;
use crate::time::Time;
use crate::value::{Rgba, Value};
use crate::EditResult;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Copied clips, ready to paste anywhere.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Clipboard {
    /// (track kind, track index, item). Starts are relative to the earliest copied clip.
    pub items: Vec<(TrackKind, usize, Item)>,
    /// Transitions between copied clips, positioned the same way.
    pub transitions: Vec<(TrackKind, usize, Transition)>,
    /// From the first clip's start to the last clip's end.
    pub span: Time,
}

/// A title with the default style, centered.
pub fn default_title(text: &str) -> Title {
    Title {
        text: text.to_string(),
        style: TextStyle::default(),
        position: [0.5, 0.5],
        max_width: 0.9,
        anim_in: TextAnim::None,
        anim_out: TextAnim::None,
        anim_duration: Time::from_millis(400),
    }
}

impl Project {
    fn item_edit(&mut self, seq: SequenceId, item: ItemId) -> EditResult<&mut Item> {
        let s = self.seq_mut(seq)?;
        if s.track_of(item).ok_or_else(|| not_found(item))?.locked {
            return Err(crate::EditError::Locked);
        }
        Ok(s.item_mut(item).unwrap())
    }

    fn picture_item(&self, name: &str, start: Time, duration: Time, kind: ItemKind) -> Item {
        Item {
            id: self.alloc(),
            name: name.to_string(),
            start,
            duration,
            kind,
            effects: self.intrinsic_effects(true, false),
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: Vec::new(),
        }
    }

    fn add_picture(&mut self, seq: SequenceId, track: TrackId, item: Item) -> EditResult<ItemId> {
        if item.duration < MIN_DURATION || item.start < Time::ZERO {
            return Err(invalid("needs a positive length at a positive time"));
        }
        let kind = self.seq(seq)?.track(track).ok_or_else(|| not_found(track))?.kind;
        if !item_fits_track(&item, kind) {
            return Err(invalid("titles, shapes, generators and adjustment layers go on video tracks"));
        }
        self.place_item(seq, track, item, PlaceMode::Overwrite)
    }

    /// Put a title on a video track (overwrites what's under it).
    pub fn add_title(&mut self, seq: SequenceId, track: TrackId, start: Time, duration: Time, title: Title) -> EditResult<ItemId> {
        let name = title.text.lines().next().unwrap_or("Title").chars().take(40).collect::<String>();
        let it = self.picture_item(&name, start, duration, ItemKind::Title(title));
        self.add_picture(seq, track, it)
    }

    /// A title with the default style, centered.
    pub fn add_text(&mut self, seq: SequenceId, track: TrackId, start: Time, duration: Time, text: &str) -> EditResult<ItemId> {
        self.add_title(seq, track, start, duration, default_title(text))
    }

    pub fn add_shape(&mut self, seq: SequenceId, track: TrackId, start: Time, duration: Time, shape: Shape) -> EditResult<ItemId> {
        let name = match shape.kind {
            ShapeKind::Rect { .. } => "Rectangle",
            ShapeKind::Ellipse => "Ellipse",
            ShapeKind::Line => "Line",
        };
        let it = self.picture_item(name, start, duration, ItemKind::Shape(shape));
        self.add_picture(seq, track, it)
    }

    /// A generator from the registry (`razor.gen.*`) with its default settings.
    pub fn add_generator(&mut self, seq: SequenceId, track: TrackId, start: Time, duration: Time, kind: &str) -> EditResult<ItemId> {
        let d = registry::get(kind).ok_or_else(|| not_found(format!("generator {kind}")))?;
        if d.kind != registry::EffectKind::Generator {
            return Err(invalid(format!("{kind} isn't a generator")));
        }
        let e = d.instantiate(self.alloc());
        let it = self.picture_item(d.name, start, duration, ItemKind::Generator(e));
        self.add_picture(seq, track, it)
    }

    /// A solid color filling the frame.
    pub fn add_color_matte(&mut self, seq: SequenceId, track: TrackId, start: Time, duration: Time, color: Rgba) -> EditResult<ItemId> {
        let d = registry::get("razor.gen.solid").ok_or_else(|| not_found("generator razor.gen.solid"))?;
        let mut e = d.instantiate(self.alloc());
        if let Some(p) = e.params.get_mut("color") {
            p.value = Value::Color(color);
        }
        let it = self.picture_item("Color Matte", start, duration, ItemKind::Generator(e));
        self.add_picture(seq, track, it)
    }

    /// An adjustment layer: its effects apply to everything below it.
    pub fn add_adjustment_layer(&mut self, seq: SequenceId, track: TrackId, start: Time, duration: Time) -> EditResult<ItemId> {
        let it = self.picture_item("Adjustment Layer", start, duration, ItemKind::Adjustment);
        self.add_picture(seq, track, it)
    }

    /// Change a title's text, style, position or animation.
    pub fn update_title(&mut self, seq: SequenceId, item: ItemId, f: impl FnOnce(&mut Title)) -> EditResult<()> {
        match &mut self.item_edit(seq, item)?.kind {
            ItemKind::Title(t) => {
                f(t);
                Ok(())
            }
            _ => Err(invalid("not a title")),
        }
    }

    pub fn update_shape(&mut self, seq: SequenceId, item: ItemId, f: impl FnOnce(&mut Shape)) -> EditResult<()> {
        match &mut self.item_edit(seq, item)?.kind {
            ItemKind::Shape(s) => {
                f(s);
                Ok(())
            }
            _ => Err(invalid("not a shape")),
        }
    }

    /// Save a title style under a name (replacing one with the same name).
    pub fn save_title_style(&mut self, name: &str, style: TextStyle) {
        match self.title_styles.iter_mut().find(|(n, _)| n == name) {
            Some((_, s)) => *s = style,
            None => self.title_styles.push((name.to_string(), style)),
        }
    }

    pub fn remove_title_style(&mut self, name: &str) -> EditResult<()> {
        let n = self.title_styles.len();
        self.title_styles.retain(|(x, _)| x != name);
        if n == self.title_styles.len() { Err(not_found(format!("title style {name}"))) } else { Ok(()) }
    }

    /// Give titles a saved style.
    pub fn apply_title_style(&mut self, seq: SequenceId, items: &[ItemId], name: &str) -> EditResult<()> {
        let style = self.title_styles.iter().find(|(n, _)| n == name).map(|(_, s)| s.clone()).ok_or_else(|| not_found(format!("title style {name}")))?;
        for id in items {
            self.update_title(seq, *id, |t| t.style = style.clone())?;
        }
        Ok(())
    }

    /// Copy clips (and the transitions between them).
    pub fn copy_items(&self, seq: SequenceId, items: &[ItemId]) -> EditResult<Clipboard> {
        let s = self.seq(seq)?;
        let mut got: Vec<(TrackKind, usize, Item)> = Vec::new();
        for id in items {
            if got.iter().any(|(_, _, i)| i.id == *id) {
                continue;
            }
            let (v, ti, ii) = locate(s, *id).ok_or_else(|| not_found(id))?;
            let t = if v { &s.video_tracks[ti] } else { &s.audio_tracks[ti] };
            got.push((t.kind, ti, t.items[ii].clone()));
        }
        let Some(first) = got.iter().map(|(_, _, i)| i.start).min() else { return Ok(Clipboard::default()) };
        let last = got.iter().map(|(_, _, i)| i.end()).max().unwrap();
        let ids: HashSet<ItemId> = got.iter().map(|(_, _, i)| i.id).collect();
        let mut transitions = Vec::new();
        let mut seen = HashSet::new();
        for (kind, ti, _) in &got {
            if !seen.insert((*kind, *ti)) {
                continue;
            }
            let t = &tracks_of(s, *kind)[*ti];
            for x in &t.transitions {
                let touch: Vec<&Item> = t.items.iter().filter(|i| i.start == x.at || i.end() == x.at).collect();
                if !touch.is_empty() && touch.iter().all(|i| ids.contains(&i.id)) {
                    transitions.push((*kind, *ti, Transition { at: x.at - first, ..x.clone() }));
                }
            }
        }
        for (_, _, it) in &mut got {
            it.start -= first;
        }
        Ok(Clipboard { items: got, transitions, span: last - first })
    }

    /// Paste copied clips with their first clip at `at`, on the tracks they came from (tracks
    /// are added when the sequence has fewer). Copies get fresh ids; copies of linked or grouped
    /// clips are linked or grouped with each other. Insert opens room first.
    pub fn paste_items(&mut self, seq: SequenceId, clip: &Clipboard, at: Time, mode: PlaceMode) -> EditResult<Vec<ItemId>> {
        if clip.items.is_empty() {
            return Ok(Vec::new());
        }
        if at < Time::ZERO {
            return Err(invalid("can't paste before the start"));
        }
        for (kind, idx, _) in &clip.items {
            while tracks_of(self.seq(seq)?, *kind).len() <= *idx {
                self.add_track(seq, *kind, None)?;
            }
        }
        let mut fresh = Fresh::default();
        let mut parts = Vec::new();
        {
            let s = self.seq(seq)?;
            for (kind, idx, it) in &clip.items {
                let t = &tracks_of(s, *kind)[*idx];
                let mut c = fresh.item(it, self.ids());
                c.start = at + it.start;
                parts.push((t.id, c));
            }
        }
        let out = self.place_items(seq, parts, mode)?;
        let trans: Vec<(TrackKind, usize, Transition)> =
            clip.transitions.iter().map(|(k, i, x)| (*k, *i, Transition { at: at + x.at, ..fresh.transition(x, self.ids()) })).collect();
        let s = self.seq_mut(seq)?;
        for (kind, idx, x) in trans {
            let t = &mut tracks_of_mut(s, kind)[idx];
            t.transitions.push(x);
            tidy_transitions(t);
        }
        Ok(out)
    }

    /// Copy clips and paste the copies with the first one at `at`.
    pub fn duplicate_items(&mut self, seq: SequenceId, items: &[ItemId], at: Time, mode: PlaceMode) -> EditResult<Vec<ItemId>> {
        let clip = self.copy_items(seq, items)?;
        self.paste_items(seq, &clip, at, mode)
    }

    /// Enable or disable clips (disabled clips are neither seen nor heard).
    pub fn set_items_enabled(&mut self, seq: SequenceId, items: &[ItemId], on: bool) -> EditResult<()> {
        for id in items {
            self.item_edit(seq, *id)?.enabled = on;
        }
        Ok(())
    }

    pub fn rename_item(&mut self, seq: SequenceId, item: ItemId, name: &str) -> EditResult<()> {
        self.item_edit(seq, item)?.name = name.to_string();
        Ok(())
    }

    pub fn set_items_label(&mut self, seq: SequenceId, items: &[ItemId], label: Label) -> EditResult<()> {
        for id in items {
            self.item_edit(seq, *id)?.label = label;
        }
        Ok(())
    }

    /// Group clips so they select and move together. Grouping clips that are already in groups
    /// makes one group of all of them.
    pub fn group_items(&mut self, seq: SequenceId, items: &[ItemId]) -> EditResult<GroupId> {
        let all = self.expand_grouped(seq, items);
        if all.len() < 2 {
            return Err(invalid("a group needs at least two clips"));
        }
        let g: GroupId = self.alloc();
        for id in &all {
            self.item_edit(seq, *id)?.group = Some(g);
        }
        Ok(g)
    }

    /// Dissolve the groups these clips are in.
    pub fn ungroup_items(&mut self, seq: SequenceId, items: &[ItemId]) -> EditResult<()> {
        for id in self.expand_grouped(seq, items) {
            self.item_edit(seq, id)?.group = None;
        }
        Ok(())
    }

    /// The clips plus every clip sharing a group with one of them.
    pub fn expand_grouped(&self, seq: SequenceId, ids: &[ItemId]) -> Vec<ItemId> {
        let Some(s) = self.sequence(seq) else { return ids.to_vec() };
        let groups: Vec<GroupId> = ids.iter().filter_map(|id| s.item(*id).and_then(|i| i.group)).collect();
        let mut out = ids.to_vec();
        for it in s.items() {
            if it.group.map(|g| groups.contains(&g)).unwrap_or(false) && !out.contains(&it.id) {
                out.push(it.id);
            }
        }
        out
    }

    /// Everything that moves with a selection: linked clips and grouped clips, all the way out.
    pub fn expand_selection(&self, seq: SequenceId, ids: &[ItemId]) -> Vec<ItemId> {
        let mut cur = ids.to_vec();
        loop {
            let next = self.expand_grouped(seq, &self.expand_linked(seq, &cur));
            if next.len() == cur.len() {
                return next;
            }
            cur = next;
        }
    }

    /// A marker on a clip, at clip-local time `local`.
    pub fn add_item_marker(&mut self, seq: SequenceId, item: ItemId, local: Time, name: &str, kind: MarkerKind, color: Label) -> EditResult<MarkerId> {
        let id: MarkerId = self.alloc();
        let it = self.item_edit(seq, item)?;
        if local < Time::ZERO || local > it.duration {
            return Err(invalid("the marker has to be inside the clip"));
        }
        it.markers.push(Marker { id, time: local, duration: Time::ZERO, name: name.to_string(), note: String::new(), color, kind });
        it.markers.sort_by_key(|m| m.time);
        Ok(id)
    }

    pub fn update_item_marker(&mut self, seq: SequenceId, item: ItemId, marker: MarkerId, f: impl FnOnce(&mut Marker)) -> EditResult<()> {
        let it = self.item_edit(seq, item)?;
        let m = it.markers.iter_mut().find(|m| m.id == marker).ok_or_else(|| not_found(marker))?;
        f(m);
        m.id = marker;
        it.markers.sort_by_key(|m| m.time);
        Ok(())
    }

    pub fn remove_item_marker(&mut self, seq: SequenceId, item: ItemId, marker: MarkerId) -> EditResult<()> {
        let it = self.item_edit(seq, item)?;
        let n = it.markers.len();
        it.markers.retain(|m| m.id != marker);
        if n == it.markers.len() { Err(not_found(marker)) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{resolve_frame, LayerSource};
    use crate::testutil::*;
    use crate::TimeRange;

    #[test]
    fn synthetic_items() {
        let (mut p, seq, _) = project();
        let (v, a) = tracks(&p, seq);
        let t = p.add_text(seq, v[1], secs(0.0), secs(3.0), "GAME DAY").unwrap();
        let m = p.add_color_matte(seq, v[0], secs(0.0), secs(5.0), Rgba::rgb(1.0, 0.0, 0.0)).unwrap();
        let adj = p.add_adjustment_layer(seq, v[1], secs(3.0), secs(2.0)).unwrap();
        let sh = p.add_shape(seq, v[1], secs(5.0), secs(1.0), Shape { kind: ShapeKind::Ellipse, rect: [0.4, 0.4, 0.2, 0.2], fill: Some(Rgba::WHITE), stroke: None }).unwrap();
        assert!(p.add_text(seq, a[0], secs(0.0), secs(1.0), "no").is_err(), "titles don't go on audio tracks");
        assert!(p.add_generator(seq, v[0], secs(6.0), secs(1.0), "razor.blur.gaussian").is_err());
        let g = resolve_frame(&p, seq, secs(1.0)).unwrap();
        assert!(matches!(&g.layers[0].source, LayerSource::Generator { effect } if effect.color("color") == Rgba::rgb(1.0, 0.0, 0.0)));
        assert!(matches!(&g.layers[1].source, LayerSource::Title { title, .. } if title.text == "GAME DAY"));
        p.update_title(seq, t, |x| x.text = "FINAL".into()).unwrap();
        p.save_title_style("Big", TextStyle { size: 200.0, ..TextStyle::default() });
        p.apply_title_style(seq, &[t], "Big").unwrap();
        let it = p.sequence(seq).unwrap().item(t).unwrap();
        assert!(matches!(&it.kind, ItemKind::Title(x) if x.text == "FINAL" && x.style.size == 200.0));
        assert!(p.update_title(seq, m, |_| {}).is_err());
        let _ = (adj, sh);
        assert_valid(&p);
    }

    #[test]
    fn copy_paste_duplicate_keeps_links() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let ids = p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(2.0))), secs(1.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let ids2 = p.add_clip(seq, m, Some(TimeRange::new(secs(5.0), secs(7.0))), secs(3.0), Some(v[0]), None, PlaceMode::Overwrite).unwrap();
        p.add_transition(seq, v[0], secs(3.0), "razor.transition.cross_dissolve", secs(0.5), TransitionAlign::Center).unwrap();
        let copies = p.duplicate_items(seq, &[ids[0], ids[1], ids2[0]], secs(10.0), PlaceMode::Overwrite).unwrap();
        assert_eq!(copies.len(), 3);
        let s = p.sequence(seq).unwrap();
        let (cv, ca) = (s.item(copies[0]).unwrap(), s.item(copies[1]).unwrap());
        assert_eq!(cv.start, secs(10.0));
        assert!(cv.link.is_some() && cv.link == ca.link && cv.link != s.item(ids[0]).unwrap().link);
        assert!(s.video_tracks[0].transitions.iter().any(|x| x.at == secs(12.0)));
        // Insert paste pushes everything after it.
        let clip = p.copy_items(seq, &[ids2[0]]).unwrap();
        p.paste_items(seq, &clip, secs(1.0), PlaceMode::Insert).unwrap();
        assert_eq!(layout(&p, seq, v[0]), vec![(1.0, 2.0), (3.0, 2.0), (5.0, 2.0), (12.0, 2.0), (14.0, 2.0)]);
        // Paste onto a track index the sequence doesn't have yet adds it.
        let mut clip = p.copy_items(seq, &[ids2[0]]).unwrap();
        clip.items[0].1 = 3;
        p.paste_items(seq, &clip, secs(0.0), PlaceMode::Overwrite).unwrap();
        assert_eq!(p.sequence(seq).unwrap().video_tracks.len(), 4);
        assert_valid(&p);
    }

    #[test]
    fn groups_labels_markers() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        let c1 = p.add_clip(seq, m, Some(TimeRange::new(secs(0.0), secs(2.0))), secs(0.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let t = p.add_text(seq, v[1], secs(0.0), secs(2.0), "hi").unwrap();
        let g = p.group_items(seq, &[c1[0], t]).unwrap();
        assert_eq!(p.sequence(seq).unwrap().item(t).unwrap().group, Some(g));
        let mut sel = p.expand_selection(seq, &[t]);
        sel.sort();
        let mut want = vec![c1[0], c1[1], t];
        want.sort();
        assert_eq!(sel, want);
        p.ungroup_items(seq, &[t]).unwrap();
        assert_eq!(p.sequence(seq).unwrap().item(c1[0]).unwrap().group, None);
        assert!(p.group_items(seq, &[t]).is_err());
        p.set_items_label(seq, &[t], Label::Green).unwrap();
        p.set_items_enabled(seq, &[c1[0]], false).unwrap();
        p.rename_item(seq, t, "Lower third").unwrap();
        let k = p.add_item_marker(seq, t, secs(1.0), "beat", MarkerKind::Beat, Label::Red).unwrap();
        assert!(p.add_item_marker(seq, t, secs(5.0), "no", MarkerKind::Standard, Label::None).is_err());
        p.update_item_marker(seq, t, k, |mk| mk.note = "drop".into()).unwrap();
        let s = p.sequence(seq).unwrap();
        let it = s.item(t).unwrap();
        assert_eq!((it.label, it.name.as_str(), it.markers[0].note.as_str()), (Label::Green, "Lower third", "drop"));
        assert!(!s.item(c1[0]).unwrap().enabled);
        p.remove_item_marker(seq, t, k).unwrap();
        assert_valid(&p);
    }
}
