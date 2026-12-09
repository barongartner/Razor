//! Motion graphics templates on the timeline: drop one in with field values, read an instance
//! back, change its fields later, and lay every instance out again after a canvas change.
//!
//! An instance is a group of items (one per visible layer, each on its own video track where
//! layers overlap in time), so it selects and moves as one. Every item carries a
//! `TemplateTag` in its transform's `template` param: the template id, its layer and the
//! instance's field values. The tag travels with the item through split, copy, paste, nest and
//! sequence copies, and copies get their own group, so a pasted lower third is its own
//! instance. The template definition is stored in `Project::templates`, so instances keep
//! working when the library changes or the file moves to another PC.
//!
//! The template owns its items' content, layout and animation: a field edit lays the graphic
//! out again (a longer name grows its plate) and rewrites those. Move or size a whole instance
//! with the reserved `_offset` ("dx,dy" design units) and `_scale` (percent) fields; trim and
//! move it on the timeline like any group.

use super::common::*;
use super::timeline::{locate, PlaceMode, MIN_DURATION};
use crate::ids::*;
use crate::media::Label;
use crate::project::Project;
use crate::registry;
use crate::sequence::*;
use crate::template::*;
use crate::time::{Rate, Time};
use crate::value::{Param, Value};
use crate::{EditError, EditResult};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Field values by field id.
pub type Fields = BTreeMap<String, String>;

/// What `add_template` made.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedTemplate {
    pub group: GroupId,
    /// (layer id, item), bottom layer first.
    pub items: Vec<(String, ItemId)>,
}

/// A template instance found on the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct TemplateInstance {
    pub template: String,
    pub group: Option<GroupId>,
    /// Every field's current value.
    pub fields: Fields,
    /// (layer id, item), bottom track first. A split layer has several items.
    pub items: Vec<(String, ItemId)>,
    pub start: Time,
    pub end: Time,
}

/// Transform params a template sets (and resets on every update).
const OWNED: &[&str] = &["fit", "position", "anchor", "scale", "scale_x", "scale_y", "rotation", "crop_left", "crop_top", "crop_right", "crop_bottom"];

fn same_path(a: &str, b: &str) -> bool {
    let n = |s: &str| s.trim().replace('/', "\\").to_lowercase();
    n(a) == n(b)
}

/// The template tag on an item, if it's part of an instance.
pub fn template_tag(it: &Item) -> Option<TemplateTag> {
    it.effect("razor.transform")?.params.get(TAG_PARAM).and_then(TemplateTag::from_param)
}

fn overlaps(a: (Time, Time), b: (Time, Time)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Template-relative layer timing snapped to frames of the timeline (so items and keys agree).
fn snapped_span(t: &Template, id: &str, at: Time, dur: Time, rate: Rate) -> Option<(Time, Time)> {
    let l = t.layer(id)?;
    let len = dur.secs();
    let a = l.t_in.resolve(len).clamp(0.0, len);
    let b = l.t_out.resolve(len).clamp(0.0, len);
    if b - a < 0.04 {
        return None;
    }
    let a = (at + Time::from_secs(a)).round_frame(rate);
    let b = (at + Time::from_secs(b)).round_frame(rate).max(a + MIN_DURATION);
    Some((a - at, b - a))
}

/// Write a resolved layer's transform, opacity and tag onto an item's intrinsic effects.
fn apply_layer(effects: &mut [EffectInstance], l: &ResolvedLayer, tag: &TemplateTag) {
    if let Some(tr) = effects.iter_mut().find(|e| e.kind == "razor.transform") {
        if let Some(d) = registry::get("razor.transform") {
            for name in OWNED {
                if let Some(pd) = d.param_desc(name) {
                    tr.params.insert(name.to_string(), Param::new(pd.default.clone()));
                }
            }
        }
        for (k, p) in &l.transform {
            tr.params.insert(k.clone(), p.clone());
        }
        tr.params.insert(TAG_PARAM.to_string(), tag.to_param());
    }
    if let Some(op) = effects.iter_mut().find(|e| e.kind == "razor.opacity") {
        op.params.insert("opacity".into(), l.opacity.clone());
        op.params.insert("blend".into(), Param::new(Value::Choice(l.blend.clone().unwrap_or_else(|| "normal".into()))));
    }
}

fn shift_layer_keys(l: &mut ResolvedLayer, d: Time) {
    if d == Time::ZERO {
        return;
    }
    for p in l.transform.values_mut() {
        p.shift_keys(d);
    }
    l.opacity.shift_keys(d);
}

impl Project {
    /// Keep a template definition in the project (replacing one with the same id).
    pub fn store_template(&mut self, t: &Template) {
        match self.templates.iter_mut().find(|x| x.id == t.id) {
            Some(x) => *x = t.clone(),
            None => self.templates.push(t.clone()),
        }
    }

    pub fn template_def(&self, id: &str) -> Option<&Template> {
        self.templates.iter().find(|t| t.id == id)
    }

    /// Media in the bin for an image path (template logos), with its upright pixel size.
    pub fn image_media(&self, path: &str) -> Option<(MediaId, [u32; 2])> {
        let m = self.media.iter().find(|m| same_path(&m.path, path))?;
        let (w, h) = m.info.display_size()?;
        Some((m.id, [w, h]))
    }

    fn image_lookup(&self) -> impl Fn(&str) -> Option<(MediaId, [u32; 2])> + '_ {
        move |p: &str| self.image_media(p)
    }

    /// Put a template on the timeline at `at` for `duration` (default: the template's own).
    /// `fields` overrides defaults by field id (`_scale` and `_offset` too). Layers go on video
    /// tracks from `base_track` up (default: just above anything already there at that time),
    /// adding tracks as needed; layers that don't overlap in time share a track. Image fields
    /// need their file in the bin first (`import_media`), or their layers are left out.
    #[allow(clippy::too_many_arguments)]
    pub fn add_template(
        &mut self,
        seq: SequenceId,
        t: &Template,
        at: Time,
        duration: Option<Time>,
        fields: &Fields,
        base_track: Option<usize>,
        measure: &dyn TextMeasure,
    ) -> EditResult<PlacedTemplate> {
        check(t).map_err(|e| invalid(e.join("; ")))?;
        for k in fields.keys() {
            if t.field(k).is_none() && k != FIELD_SCALE && k != FIELD_OFFSET {
                let known: Vec<&str> = t.fields.iter().map(|f| f.id.as_str()).collect();
                return Err(invalid(format!("{} has no field {k} (fields: {})", t.name, known.join(", "))));
            }
        }
        if at < Time::ZERO {
            return Err(invalid("a template can't start before zero"));
        }
        let s = self.seq(seq)?;
        let rate = s.settings.rate;
        let (w, h) = (s.settings.width, s.settings.height);
        let dur = duration.unwrap_or_else(|| t.default_duration());
        let dur = ((at + dur).round_frame(rate) - at.round_frame(rate)).max(MIN_DURATION);
        let at = at.round_frame(rate);
        if dur < t.min_len().floor_frame(rate) {
            return Err(invalid(format!("{} needs at least {:.1} s", t.name, t.min_len().secs())));
        }
        let images = self.image_lookup();
        let span = |id: &str| snapped_span(t, id, at, dur, rate);
        let cx = ResolveCtx { width: w, height: h, duration: dur, measure, image: &images, span: &span };
        let r = t.resolve(fields, &cx).map_err(invalid)?;
        drop(images);
        if r.layers.is_empty() {
            return Err(invalid(format!("{} has nothing to show with these fields", t.name)));
        }
        let ranges: Vec<(Time, Time)> = r.layers.iter().map(|l| (at + l.start, at + l.start + l.duration)).collect();
        // Lanes: a layer sits above every earlier layer it overlaps.
        let mut lanes = vec![0usize; ranges.len()];
        for i in 0..ranges.len() {
            lanes[i] = (0..i).filter(|&j| overlaps(ranges[i], ranges[j])).map(|j| lanes[j] + 1).max().unwrap_or(0);
        }
        let n_lanes = lanes.iter().max().unwrap() + 1;
        let whole = (at, at + dur);
        let s = self.seq(seq)?;
        let mut base = match base_track {
            Some(b) => b.min(s.video_tracks.len()),
            None => s.video_tracks.iter().rposition(|tr| tr.items.iter().any(|i| overlaps((i.start, i.end()), whole))).map(|i| i + 1).unwrap_or(0),
        };
        if let Some(p) = (base..base + n_lanes).filter_map(|i| s.video_tracks.get(i).map(|tr| (i, tr))).filter(|(_, tr)| tr.locked).map(|(i, _)| i).last() {
            if base_track.is_some() {
                return Err(EditError::Locked);
            }
            base = p + 1;
        }
        while self.seq(seq)?.video_tracks.len() < base + n_lanes {
            self.add_track(seq, TrackKind::Video, None)?;
        }
        self.store_template(t);
        let group: GroupId = self.alloc();
        let mut out = Vec::new();
        for (i, l) in r.layers.iter().enumerate() {
            let tag = TemplateTag { template: t.id.clone(), layer: l.id.clone(), offset: l.start.secs(), fields: r.fields.clone() };
            let item = self.template_item(l, ranges[i].0, ranges[i].1 - ranges[i].0, Some(group), &tag);
            let track = self.seq(seq)?.video_tracks[base + lanes[i]].id;
            let id = self.place_item(seq, track, item, PlaceMode::Overwrite)?;
            out.push((l.id.clone(), id));
        }
        Ok(PlacedTemplate { group, items: out })
    }

    fn template_kind(&self, c: &Content) -> ItemKind {
        match c {
            Content::Title(t) => ItemKind::Title(t.clone()),
            Content::Shape(s) => ItemKind::Shape(s.clone()),
            Content::Generator { kind, params } => {
                let mut e = registry::get(kind).map(|d| d.instantiate(self.alloc())).unwrap_or_else(|| EffectInstance {
                    id: self.alloc(),
                    kind: kind.clone(),
                    enabled: true,
                    params: BTreeMap::new(),
                    mask: None,
                });
                for (k, v) in params {
                    e.params.insert(k.clone(), Param::new(v.clone()));
                }
                ItemKind::Generator(e)
            }
            Content::Adjustment => ItemKind::Adjustment,
            Content::Image { media } => ItemKind::Media { media: *media, source_in: Time::ZERO, speed: Speed::default(), stream: Stream::Video },
        }
    }

    fn template_item(&self, l: &ResolvedLayer, start: Time, duration: Time, group: Option<GroupId>, tag: &TemplateTag) -> Item {
        let mut effects = self.intrinsic_effects(true, false);
        apply_layer(&mut effects, l, tag);
        for fx in &l.effects {
            let Some(d) = registry::get(&fx.kind) else { continue };
            let mut e = d.instantiate(self.alloc());
            for (k, v) in &fx.params {
                if let Some(v) = d.param_desc(k).and_then(|pd| json_value(v, &pd.default, &tag.fields)) {
                    e.params.insert(k.clone(), Param::new(v));
                }
            }
            effects.push(e);
        }
        Item {
            id: self.alloc(),
            name: l.name.clone(),
            start,
            duration,
            kind: self.template_kind(&l.content),
            effects,
            enabled: true,
            link: None,
            group,
            label: Label::None,
            markers: Vec::new(),
        }
    }

    /// The instance `item` belongs to.
    pub fn template_instance(&self, seq: SequenceId, item: ItemId) -> Option<TemplateInstance> {
        let s = self.sequence(seq)?;
        let it = s.item(item)?;
        let tag = template_tag(it)?;
        let mut found: Vec<(usize, Time, String, ItemId, f64)> = Vec::new();
        for (ti, tr) in s.video_tracks.iter().enumerate() {
            for x in &tr.items {
                let member = match it.group {
                    Some(g) => x.group == Some(g),
                    None => x.id == it.id,
                };
                if !member {
                    continue;
                }
                if let Some(tg) = template_tag(x) {
                    if tg.template == tag.template {
                        found.push((ti, x.start, tg.layer, x.id, tg.offset));
                    }
                }
            }
        }
        found.sort_by_key(|f| (f.0, f.1));
        let start = found
            .iter()
            .map(|f| {
                let x = s.item(f.3).unwrap();
                (x.start - Time::from_secs(f.4)).max(Time::ZERO)
            })
            .min()?;
        let end = found.iter().map(|f| s.item(f.3).unwrap().end()).max()?;
        Some(TemplateInstance {
            template: tag.template,
            group: it.group,
            fields: tag.fields,
            items: found.into_iter().map(|f| (f.2, f.3)).collect(),
            start,
            end,
        })
    }

    /// Every template instance in a sequence, in timeline order.
    pub fn template_instances(&self, seq: SequenceId) -> Vec<TemplateInstance> {
        let Some(s) = self.sequence(seq) else { return Vec::new() };
        let mut seen: HashSet<ItemId> = HashSet::new();
        let mut out = Vec::new();
        for tr in &s.video_tracks {
            for it in &tr.items {
                if seen.contains(&it.id) || template_tag(it).is_none() {
                    continue;
                }
                if let Some(inst) = self.template_instance(seq, it.id) {
                    seen.extend(inst.items.iter().map(|(_, id)| *id));
                    out.push(inst);
                }
            }
        }
        out.sort_by_key(|i| i.start);
        out
    }

    /// Change field values of the instance `item` belongs to (only the fields named; `_scale`
    /// and `_offset` too) and lay it out again for the sequence's canvas. Layers that a field
    /// now hides are removed and layers it now shows are added.
    pub fn update_template(&mut self, seq: SequenceId, item: ItemId, changes: &Fields, measure: &dyn TextMeasure) -> EditResult<()> {
        let inst = self.template_instance(seq, item).ok_or_else(|| invalid("that clip isn't part of a template"))?;
        let t = self.template_def(&inst.template).cloned().ok_or_else(|| not_found(format!("template {}", inst.template)))?;
        for k in changes.keys() {
            if t.field(k).is_none() && k != FIELD_SCALE && k != FIELD_OFFSET {
                return Err(invalid(format!("{} has no field {k}", t.name)));
            }
        }
        let mut vals = inst.fields.clone();
        vals.extend(changes.iter().map(|(k, v)| (k.clone(), v.clone())));
        let s = self.seq(seq)?;
        let rate = s.settings.rate;
        let (w, h) = (s.settings.width, s.settings.height);
        let dur = (inst.end - inst.start).max(MIN_DURATION);
        // Pieces of each layer on the timeline (a split layer has several).
        let mut pieces: BTreeMap<String, Vec<(ItemId, Time, Time)>> = BTreeMap::new();
        for (layer, id) in &inst.items {
            let it = s.item(*id).ok_or_else(|| not_found(id))?;
            pieces.entry(layer.clone()).or_default().push((*id, it.start, it.end()));
        }
        let spans: HashMap<String, (Time, Time)> = pieces
            .iter()
            .map(|(k, v)| {
                let a = v.iter().map(|p| p.1).min().unwrap();
                let b = v.iter().map(|p| p.2).max().unwrap();
                (k.clone(), (a - inst.start, b - a))
            })
            .collect();
        let images = self.image_lookup();
        let span = |id: &str| spans.get(id).copied().or_else(|| snapped_span(&t, id, inst.start, dur, rate));
        let cx = ResolveCtx { width: w, height: h, duration: dur, measure, image: &images, span: &span };
        let r = t.resolve(&vals, &cx).map_err(invalid)?;
        drop(images);
        let group = match inst.group {
            Some(g) => g,
            None => {
                let g: GroupId = self.alloc();
                for (_, id) in &inst.items {
                    self.update_item(seq, *id, |it| it.group = Some(g))?;
                }
                g
            }
        };
        let present: HashSet<&str> = r.layers.iter().map(|l| l.id.as_str()).collect();
        let gone: Vec<ItemId> = inst.items.iter().filter(|(l, _)| !present.contains(l.as_str())).map(|(_, id)| *id).collect();
        // Patch what's there.
        for l in &r.layers {
            let Some(ps) = pieces.get(&l.id) else { continue };
            let layer_start = inst.start + l.start;
            for (id, st, _) in ps {
                let mut lp = l.clone();
                shift_layer_keys(&mut lp, layer_start - *st);
                let tag = TemplateTag { template: t.id.clone(), layer: l.id.clone(), offset: (*st - inst.start).secs(), fields: r.fields.clone() };
                let cur_kind = self.seq(seq)?.item(*id).map(|i| i.kind.clone()).ok_or_else(|| not_found(id))?;
                let kind = match (&lp.content, cur_kind) {
                    // Keep the generator's effect id; only its values change.
                    (Content::Generator { kind, params }, ItemKind::Generator(mut e)) if &e.kind == kind => {
                        for (k, v) in params {
                            e.params.insert(k.clone(), Param::new(v.clone()));
                        }
                        ItemKind::Generator(e)
                    }
                    (c, _) => self.template_kind(c),
                };
                self.update_item(seq, *id, |it| {
                    it.kind = kind;
                    apply_layer(&mut it.effects, &lp, &tag);
                })?;
            }
        }
        // Add layers a field now shows, keeping the stack order.
        for (i, l) in r.layers.iter().enumerate() {
            if pieces.contains_key(&l.id) {
                continue;
            }
            let range = (inst.start + l.start, inst.start + l.start + l.duration);
            let s = self.seq(seq)?;
            let track_of = |lid: &str| -> Vec<(usize, Time, Time)> {
                s.video_tracks
                    .iter()
                    .enumerate()
                    .flat_map(|(ti, tr)| tr.items.iter().map(move |x| (ti, x)))
                    .filter(|(_, x)| x.group == Some(group) && template_tag(x).map(|tg| tg.layer == lid).unwrap_or(false))
                    .map(|(ti, x)| (ti, x.start, x.end()))
                    .collect()
            };
            let below = r.layers[..i].iter().flat_map(|b| track_of(&b.id)).filter(|p| overlaps((p.1, p.2), range)).map(|p| p.0).max();
            let above = r.layers[i + 1..].iter().flat_map(|b| track_of(&b.id)).filter(|p| overlaps((p.1, p.2), range)).map(|p| p.0).min();
            let lowest = inst.items.iter().filter_map(|(_, id)| locate(s, *id)).map(|(_, ti, _)| ti).min().unwrap_or(0);
            let want = below.map(|b| b + 1).unwrap_or(lowest);
            let free = |ti: usize| {
                s.video_tracks.get(ti).map(|tr| !tr.locked && !tr.items.iter().any(|x| overlaps((x.start, x.end()), range))).unwrap_or(false)
            };
            let fits = above.map(|a| want < a).unwrap_or(true) && free(want);
            let track = if fits {
                s.video_tracks[want].id
            } else {
                self.add_track(seq, TrackKind::Video, Some(want))?
            };
            let tag = TemplateTag { template: t.id.clone(), layer: l.id.clone(), offset: l.start.secs(), fields: r.fields.clone() };
            let item = self.template_item(l, range.0, range.1 - range.0, Some(group), &tag);
            self.place_item(seq, track, item, PlaceMode::Overwrite)?;
        }
        if !gone.is_empty() {
            self.remove_items(seq, &gone, false)?;
        }
        Ok(())
    }

    /// Lay every template instance in a sequence out again for its current canvas (after
    /// `set_canvas`, or in a copy of a sequence made for another shape). Returns how many were
    /// laid out; instances whose definition isn't in the project are left alone.
    pub fn relayout_templates(&mut self, seq: SequenceId, measure: &dyn TextMeasure) -> EditResult<usize> {
        let mut n = 0;
        for inst in self.template_instances(seq) {
            if self.template_def(&inst.template).is_none() {
                continue;
            }
            if let Some((_, id)) = inst.items.first() {
                self.update_template(seq, *id, &Fields::new(), measure)?;
                n += 1;
            }
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{resolve_frame, LayerSource};
    use crate::testutil::*;
    use crate::History;

    fn lower_third() -> Template {
        Template::from_json(
            r##"{
            "id": "test-lt", "name": "Test Lower Third", "duration": 5, "min_duration": 2,
            "fields": [
                {"id": "name", "label": "Name", "type": "text", "default": "Baron Gartner"},
                {"id": "role", "label": "Role", "type": "text", "default": "Forward"},
                {"id": "accent", "label": "Accent", "type": "color", "default": "#F2A93B"},
                {"id": "logo", "label": "Logo", "type": "image", "default": ""}
            ],
            "layers": [
                {"id": "blur", "type": "adjustment", "effects": [{"kind": "razor.blur.gaussian", "params": {"radius": 20}}], "out": 1.0},
                {"id": "dim", "type": "generator", "color": "#000000", "opacity": 30},
                {"id": "plate", "type": "shape", "shape": {"kind": "rect", "radius": 6, "fill": "{accent}"},
                 "layout": {"rel": "name", "size": ["100%+48", "100%+32"]}, "enter": "wipe_right", "exit": "fade"},
                {"id": "name", "type": "title", "text": "{name}", "in": 0.2, "out": "end-0.2",
                 "style": {"size": 64, "color": "#101010"}, "layout": {"anchor": "bottom_left", "at": [24, -60]}, "exit": "fade"},
                {"id": "role", "type": "title", "text": "{role}", "in": 0.4,
                 "style": {"size": 32}, "layout": {"rel": "plate", "anchor": "bottom_left", "origin": [0, 0], "at": [0, 12]}},
                {"id": "logo", "type": "image", "image": "{logo}", "when": "logo",
                 "layout": {"rel": "plate", "anchor": "left", "origin": [1, 0.5], "at": [-16, 0], "size": [80, 80]}}
            ]}"##,
        )
        .unwrap()
    }

    fn fields(kv: &[(&str, &str)]) -> Fields {
        kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn adds_grouped_layers_on_free_tracks() {
        let (mut p, seq, m) = project();
        let (v, a) = tracks(&p, seq);
        p.add_clip(seq, m, None, secs(0.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let t = lower_third();
        let placed = p.add_template(seq, &t, secs(2.0), None, &Fields::new(), None, &EstimateMeasure).unwrap();
        // No logo in the bin: five layers.
        assert_eq!(placed.items.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), vec!["blur", "dim", "plate", "name", "role"]);
        let s = p.sequence(seq).unwrap();
        // Footage on V1, so the template starts on V2, one track per overlapping layer.
        let track_ix = |id: ItemId| locate(s, id).unwrap().1;
        assert_eq!(placed.items.iter().map(|x| track_ix(x.1)).collect::<Vec<_>>(), vec![1, 2, 3, 4, 5]);
        for (_, id) in &placed.items {
            assert_eq!(s.item(*id).unwrap().group, Some(placed.group));
        }
        let name = s.item(placed.items[3].1).unwrap();
        assert_eq!(name.start, secs(2.2));
        assert_eq!(name.end(), secs(6.8));
        let inst = p.template_instance(seq, placed.items[3].1).unwrap();
        assert_eq!(inst.template, "test-lt");
        assert_eq!(inst.start, secs(2.0));
        assert_eq!(inst.end, secs(7.0));
        assert_eq!(inst.fields["name"], "Baron Gartner");
        assert_eq!(p.template_instances(seq).len(), 1);
        // The frame graph draws them, the plate under the name.
        let g = resolve_frame(&p, seq, secs(4.0)).unwrap();
        let kinds: Vec<&str> = g
            .layers
            .iter()
            .map(|l| match &l.source {
                LayerSource::Media { .. } => "media",
                LayerSource::Generator { .. } => "gen",
                LayerSource::Shape { .. } => "shape",
                LayerSource::Title { .. } => "title",
                _ => "other",
            })
            .collect();
        // The blur ended at 3 s.
        assert_eq!(kinds, vec!["media", "gen", "shape", "title", "title"]);
        assert_eq!(p.template_def("test-lt"), Some(&t));
        assert_valid(&p);
        // Unknown fields and too-short lengths are refused.
        assert!(p.add_template(seq, &t, secs(0.0), None, &fields(&[("nmae", "x")]), None, &EstimateMeasure).is_err());
        assert!(p.add_template(seq, &t, secs(0.0), Some(secs(1.0)), &Fields::new(), None, &EstimateMeasure).is_err());
    }

    #[test]
    fn field_edits_round_trip() {
        let (mut p, seq, _) = project();
        let t = lower_third();
        let placed = p.add_template(seq, &t, secs(1.0), None, &Fields::new(), None, &EstimateMeasure).unwrap();
        let before = p.clone();
        let id = placed.items[3].1;
        let mut h = History::default();
        h.begin("edit", &p);
        p.update_template(seq, id, &fields(&[("name", "Ibi Dasouki The Longer Name"), ("accent", "#E25A28")]), &EstimateMeasure).unwrap();
        h.commit(&mut p);
        let s = p.sequence(seq).unwrap();
        let ItemKind::Title(tt) = &s.item(id).unwrap().kind else { panic!() };
        assert_eq!(tt.text, "Ibi Dasouki The Longer Name");
        let ItemKind::Shape(sh) = &s.item(placed.items[2].1).unwrap().kind else { panic!() };
        let ItemKind::Shape(old) = &before.sequence(seq).unwrap().item(placed.items[2].1).unwrap().kind else { panic!() };
        assert!(sh.rect[2] > old.rect[2], "the plate grew with the name");
        assert_eq!(sh.fill.unwrap().to_hex(), "#e25a28");
        assert_eq!(p.template_instance(seq, id).unwrap().fields["accent"], "#E25A28");
        assert_valid(&p);
        // Back to the old values gives the same items.
        p.update_template(seq, id, &fields(&[("name", "Baron Gartner"), ("accent", "#F2A93B")]), &EstimateMeasure).unwrap();
        assert_eq!(p.sequence(seq), before.sequence(seq));
        // Undo takes the first edit back too.
        let mut p2 = p.clone();
        h.undo(&mut p2);
        assert_eq!(p2.sequence(seq), before.sequence(seq));
    }

    #[test]
    fn fields_hide_and_show_layers() {
        let (mut p, seq, _) = project();
        add_media(&mut p, "logo", f64::INFINITY, true, 0);
        let logo_path = p.media.last().unwrap().path.clone();
        p.media.last_mut().unwrap().info.kind = crate::MediaKind::Image;
        let t = lower_third();
        let placed = p.add_template(seq, &t, secs(0.0), None, &Fields::new(), None, &EstimateMeasure).unwrap();
        let id = placed.items[3].1;
        p.update_template(seq, id, &fields(&[("role", "")]), &EstimateMeasure).unwrap();
        let inst = p.template_instance(seq, id).unwrap();
        assert!(!inst.items.iter().any(|x| x.0 == "role"));
        p.update_template(seq, id, &fields(&[("role", "Captain"), ("logo", &logo_path)]), &EstimateMeasure).unwrap();
        let inst = p.template_instance(seq, id).unwrap();
        let layers: Vec<&str> = inst.items.iter().map(|x| x.0.as_str()).collect();
        assert!(layers.contains(&"role") && layers.contains(&"logo"), "{layers:?}");
        // The logo sits left of the plate and is a picture clip of the image.
        let s = p.sequence(seq).unwrap();
        let logo = s.item(inst.items.iter().find(|x| x.0 == "logo").unwrap().1).unwrap();
        assert!(matches!(logo.kind, ItemKind::Media { stream: Stream::Video, .. }));
        // Stack order: role above the plate.
        let ti = |l: &str| locate(s, inst.items.iter().find(|x| x.0 == l).unwrap().1).unwrap().1;
        assert!(ti("role") > ti("plate") && ti("name") > ti("plate"));
        assert_valid(&p);
    }

    #[test]
    fn split_and_pasted_copies() {
        let (mut p, seq, _) = project();
        let t = lower_third();
        let placed = p.add_template(seq, &t, secs(0.0), None, &Fields::new(), None, &EstimateMeasure).unwrap();
        let name = placed.items[3].1;
        let right = p.split_items(seq, &[name], secs(3.0)).unwrap();
        assert_eq!(right.len(), 1);
        p.update_template(seq, name, &fields(&[("name", "Split Name")]), &EstimateMeasure).unwrap();
        let s = p.sequence(seq).unwrap();
        for id in [name, right[0]] {
            let ItemKind::Title(tt) = &s.item(id).unwrap().kind else { panic!() };
            assert_eq!(tt.text, "Split Name");
        }
        // The right piece holds the end state and fades out at its end, not at the cut.
        let op = |id: ItemId| s.item(id).unwrap().effect("razor.opacity").unwrap().params["opacity"].clone();
        let r = op(right[0]);
        assert_eq!(r.eval(secs(0.0)).f(), 100.0);
        assert!(r.eval(s.item(right[0]).unwrap().duration).f() < 1.0);
        // A pasted copy is its own instance.
        let ids: Vec<ItemId> = p.template_instance(seq, name).unwrap().items.iter().map(|x| x.1).collect();
        let copies = p.duplicate_items(seq, &ids, secs(10.0), PlaceMode::Overwrite).unwrap();
        p.update_template(seq, copies[0], &fields(&[("name", "Copy")]), &EstimateMeasure).unwrap();
        let s = p.sequence(seq).unwrap();
        let ItemKind::Title(tt) = &s.item(name).unwrap().kind else { panic!() };
        assert_eq!(tt.text, "Split Name");
        assert_eq!(p.template_instances(seq).len(), 2);
        assert_valid(&p);
    }

    #[test]
    fn relayout_after_canvas_change() {
        let (mut p, seq, _) = project();
        let t = lower_third();
        let placed = p.add_template(seq, &t, secs(0.0), None, &fields(&[("_scale", "120"), ("_offset", "0,-40")]), None, &EstimateMeasure).unwrap();
        let id = placed.items[3].1;
        let pos = |p: &Project| match &p.sequence(seq).unwrap().item(id).unwrap().kind {
            ItemKind::Title(t) => (t.position, t.style.size),
            _ => panic!(),
        };
        let (v_pos, v_size) = pos(&p);
        assert_eq!(v_size, 64.0 * 1.2);
        p.set_canvas(seq, crate::ops::Canvas::Wide).unwrap();
        assert_eq!(p.relayout_templates(seq, &EstimateMeasure).unwrap(), 1);
        let (w_pos, w_size) = pos(&p);
        assert_eq!(w_size, v_size);
        assert!(w_pos[0] < v_pos[0] && w_pos[1] > v_pos[1], "{v_pos:?} -> {w_pos:?}");
        assert_valid(&p);
        // Project files keep the template.
        let back = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(back.templates, p.templates);
    }
}
