//! Sequences, nesting, adjustment layers, frame holds and groups: the structure edits the
//! timeline UI makes with the sequence tabs, Nest / Break Apart, the bin's adjustment layers,
//! Add Frame Hold and Group. Each goes through the same razor-core op the UI calls.

use super::edit::{ids_of, item_ref, label, seq_for_items};
use super::*;

fn yes() -> bool {
    true
}

// ---------------------------------------------------------------- sequences ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListSequences {}

pub(crate) fn list_sequences(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let _: ListSequences = parse("list_sequences", args)?;
    let p = ctx.host.project();
    let seqs: Vec<J> = p
        .sequences
        .iter()
        .map(|s| {
            let st = &s.settings;
            let mut o = json!({
                "id": s.id.to_string(), "name": s.name, "width": st.width, "height": st.height, "fps": r3(st.rate.fps()),
                "duration": secs(s.duration()), "items": s.items().count(),
            });
            if p.active_sequence == Some(s.id) {
                o["active"] = json!(true);
            }
            let used = p.sequence_usage(s.id).len();
            if used > 0 {
                o["nested_uses"] = json!(used);
            }
            o
        })
        .collect();
    let mut out = json!({"sequences": seqs});
    if !p.adjustment_layers.is_empty() {
        out["adjustment_layers"] = J::Array(p.adjustment_layers.iter().map(|a| json!({"id": a.id.to_string(), "name": a.name, "duration": secs(a.duration)})).collect());
    }
    Ok(Reply::json(out))
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SeqAction {
    New,
    Rename,
    Switch,
    Duplicate,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SequenceArgs {
    /// new (empty, same settings as `sequence`), rename, switch (make active), duplicate.
    action: SeqAction,
    /// The sequence to act on (or copy settings from, for new). Default: active.
    #[serde(default)]
    sequence: Option<String>,
    /// Name for new, rename and duplicate.
    #[serde(default)]
    name: Option<String>,
    /// new and duplicate: make the result active. Default true.
    #[serde(default = "yes")]
    activate: bool,
}

pub(crate) fn sequence(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: SequenceArgs = parse("sequence", args)?;
    let name = a.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
    if a.action == SeqAction::Rename && name.is_none() {
        return Err("rename needs a name".into());
    }
    if name.as_ref().map(|n| n.chars().count() > 120).unwrap_or(false) {
        return Err("name is too long (120 characters at most)".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        match a.action {
            SeqAction::New | SeqAction::Duplicate => {
                let new = if a.action == SeqAction::New {
                    p.new_sequence(name.as_deref(), Some(seq)).map_err(e2s)?
                } else {
                    p.duplicate_sequence(seq, name.as_deref()).map_err(e2s)?
                };
                if a.activate {
                    p.set_active_sequence(new).map_err(e2s)?;
                }
                let n = p.seq(new).map_err(e2s)?.name.clone();
                let what = if a.action == SeqAction::New { "new sequence" } else { "duplicated into" };
                Ok(Done::new(new, format!("{what} {n} ({new})")).with("new", json!(new.to_string())).with("active", json!(p.active_sequence == Some(new))))
            }
            SeqAction::Rename => {
                let n = name.clone().unwrap();
                p.rename_sequence(seq, &n).map_err(e2s)?;
                Ok(Done::new(seq, format!("renamed {seq} to {n}")))
            }
            SeqAction::Switch => {
                p.set_active_sequence(seq).map_err(e2s)?;
                let n = p.seq(seq).map_err(e2s)?.name.clone();
                Ok(Done::new(seq, format!("switched to {n}")).with("active", json!(seq.to_string())))
            }
        }
    }))
}

// ---------------------------------------------------------------- nest ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Nest {
    /// Items to nest (linked items come along).
    items: Vec<String>,
    /// Name of the new sequence. Default "Nested Sequence N".
    #[serde(default)]
    name: Option<String>,
}

pub(crate) fn nest(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Nest = parse("nest", args)?;
    if a.items.is_empty() {
        return Err("give the items to nest".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let ids = ids_of(&a.items)?;
        let seq = seq_for_items(p, &ids)?;
        let name = match a.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => n.to_string(),
            None => p.next_sequence_name("Nested Sequence"),
        };
        let r = p.nest_items(seq, &ids, &name).map_err(e2s)?;
        Ok(Done::new(seq, format!("nested {} item(s) into {name} ({})", ids.len(), r.sequence))
            .touch(r.items.clone())
            .with("new_sequence", json!(r.sequence.to_string()))
            .with("new", json!(r.items.iter().map(|i| i.to_string()).collect::<Vec<_>>())))
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Unnest {
    /// A nested clip (its linked nested clips break apart too).
    item: String,
}

pub(crate) fn unnest(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Unnest = parse("unnest", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        if !matches!(item_ref(p, seq, id)?.kind, ItemKind::Nested { .. }) {
            return Err(format!("{id} is not a nested clip"));
        }
        let new = p.unnest(seq, id).map_err(e2s)?;
        Ok(Done::new(seq, format!("broke {id} apart into {} item(s)", new.len())).touch(new.clone()).with("new", json!(new.iter().map(|i| i.to_string()).collect::<Vec<_>>())))
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddSequenceClip {
    /// The sequence to place (s4) as a nested clip, all of it.
    inner: String,
    /// Timeline seconds.
    at: f64,
    /// Default "V1".
    #[serde(default)]
    video_track: Option<String>,
    /// Default "A1".
    #[serde(default)]
    audio_track: Option<String>,
    /// Insert instead of overwrite.
    #[serde(default)]
    insert: bool,
    /// Where it goes. Default: active.
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn add_sequence_clip(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddSequenceClip = parse("add_sequence_clip", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let inner = seq_of(p, Some(&a.inner))?;
        if p.seq(inner).map_err(e2s)?.items().next().is_none() {
            return Err(format!("{inner} is empty"));
        }
        let t = at(p, seq, a.at)?;
        let v = track_ref(p, seq, a.video_track.as_deref().unwrap_or("V1"), true)?;
        let au = track_ref(p, seq, a.audio_track.as_deref().unwrap_or("A1"), true)?;
        let mode = if a.insert { PlaceMode::Insert } else { PlaceMode::Overwrite };
        let ids = p.place_sequence(seq, inner, Some(v), Some(au), t, mode).map_err(e2s)?;
        Ok(Done::new(seq, format!("placed {inner} at {:.2}s", t.secs())).touch(ids.clone()).with("new", json!(ids.iter().map(|i| i.to_string()).collect::<Vec<_>>())))
    }))
}

// ---------------------------------------------------------------- adjustment layers ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddAdjustment {
    /// Timeline start, seconds.
    start: f64,
    /// Seconds. Default 5 (or the bin layer's length).
    #[serde(default)]
    duration: Option<f64>,
    /// Video track. Default: lowest free track above V1.
    #[serde(default)]
    track: Option<String>,
    /// Reuse this bin adjustment layer (id from list_sequences); default makes a new one.
    #[serde(default)]
    layer: Option<String>,
    /// Name for a new bin layer.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn add_adjustment_layer(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddAdjustment = parse("add_adjustment_layer", args)?;
    if a.layer.is_some() && a.name.is_some() {
        return Err("give layer (reuse) or name (new), not both".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let start = at(p, seq, a.start)?;
        let def = match &a.layer {
            Some(l) => {
                let id: BinItemId = l.trim().parse().map_err(|_| format!("bad layer id {l:?}"))?;
                p.adjustment_layer_def(id).ok_or_else(|| format!("no adjustment layer {l} in the bin (list_sequences shows them)"))?;
                id
            }
            None => {
                let d = length(p, seq, a.duration.unwrap_or(5.0))?;
                p.new_adjustment_layer(a.name.as_deref(), d).map_err(e2s)?
            }
        };
        let dur = match a.duration {
            Some(d) => length(p, seq, d)?,
            None => p.adjustment_layer_def(def).unwrap().duration,
        };
        let track = match &a.track {
            Some(t) => track_ref(p, seq, t, true)?,
            None => super::text::free_video_track(p, seq, TimeRange::at(start, dur))?,
        };
        if p.seq(seq).map_err(e2s)?.track(track).map(|t| t.kind) != Some(TrackKind::Video) {
            return Err("adjustment layers go on video tracks".into());
        }
        let id = p.place_adjustment_layer(seq, def, track, start).map_err(e2s)?;
        if p.seq(seq).map_err(e2s)?.item(id).unwrap().duration != dur {
            p.trim(seq, id, Edge::Tail, dur - p.seq(seq).map_err(e2s)?.item(id).unwrap().duration, TrimMode::Normal).map_err(e2s)?;
        }
        Ok(Done::new(seq, format!("adjustment layer at {:.2}s", start.secs())).touch([id]).with("new", json!(id.to_string())).with("layer", json!(def.to_string())).with("note", json!("add effects to it with add_effect; they apply to every track below")))
    }))
}

// ---------------------------------------------------------------- frame holds ----

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HoldMode {
    Add,
    InsertSegment,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FrameHold {
    /// Video item.
    item: String,
    /// Timeline seconds of the frame (inside the item).
    at: f64,
    /// add (default): rest of the clip holds that frame. insert_segment: a 2 s hold goes in, later material moves right.
    #[serde(default)]
    mode: Option<HoldMode>,
}

pub(crate) fn frame_hold(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: FrameHold = parse("frame_hold", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let t = at(p, seq, a.at)?;
        let it = item_ref(p, seq, id)?;
        if t < it.start || t >= it.end() {
            return Err(format!("{:.3}s is not inside {id} ({:.3}s to {:.3}s)", a.at, it.start.secs(), it.end().secs()));
        }
        let mode = a.mode.unwrap_or(HoldMode::Add);
        let new = match mode {
            HoldMode::Add => p.add_frame_hold(seq, id, t),
            HoldMode::InsertSegment => p.insert_frame_hold_segment(seq, id, t),
        }
        .map_err(e2s)?;
        let what = if mode == HoldMode::Add { "frame hold" } else { "hold segment" };
        Ok(Done::new(seq, format!("{what} on {id} at {:.2}s", t.secs())).touch([new]).with("hold", json!(new.to_string())))
    }))
}

// ---------------------------------------------------------------- groups ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Group {
    /// Items (two or more to group).
    items: Vec<String>,
    /// Dissolve the groups these items are in instead.
    #[serde(default)]
    ungroup: bool,
}

pub(crate) fn group(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Group = parse("group", args)?;
    if a.items.is_empty() {
        return Err("give the items".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let ids = ids_of(&a.items)?;
        let seq = seq_for_items(p, &ids)?;
        let all = p.expand_grouped(seq, &ids);
        if a.ungroup {
            if !all.iter().any(|i| p.sequence(seq).and_then(|s| s.item(*i)).and_then(|x| x.group).is_some()) {
                return Err("none of those items is in a group".into());
            }
            p.ungroup_items(seq, &ids).map_err(e2s)?;
            return Ok(Done::new(seq, format!("ungrouped {} item(s)", all.len())).touch(all));
        }
        let g = p.group_items(seq, &ids).map_err(e2s)?;
        let all = p.expand_grouped(seq, &ids);
        Ok(Done::new(seq, format!("grouped {} item(s)", all.len())).touch(all).with("group", json!(g.to_string())))
    }))
}

// ---------------------------------------------------------------- markers ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditMarker {
    /// Marker id (k4) from get_project or get_item.
    marker: String,
    /// For a clip marker: the item it is on.
    #[serde(default)]
    item: Option<String>,
    /// Remove the marker.
    #[serde(default)]
    delete: bool,
    /// New timeline time, seconds.
    #[serde(default)]
    at: Option<f64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    note: Option<String>,
    /// standard, chapter, todo or beat.
    #[serde(default)]
    kind: Option<super::edit::MarkerKindArg>,
    /// red, orange, yellow, green, cyan, blue, purple, pink, gray or none.
    #[serde(default)]
    color: Option<String>,
    /// Range length, seconds (0 = point).
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn edit_marker(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: EditMarker = parse("edit_marker", args)?;
    let mid: MarkerId = a.marker.trim().parse().map_err(|_| format!("bad marker id {:?} (markers look like k4)", a.marker))?;
    let col = match a.color.as_deref().map(str::trim) {
        Some("none") | Some("") => Some(Label::None),
        Some(c) => Some(label(c)?),
        None => None,
    };
    if !a.delete && a.at.is_none() && a.name.is_none() && a.note.is_none() && a.kind.is_none() && col.is_none() && a.duration.is_none() {
        return Err("nothing to change: give delete or a field".into());
    }
    if let Some(d) = a.duration {
        if !(d >= 0.0) || !d.is_finite() {
            return Err("duration must be 0 or more seconds".into());
        }
    }
    Ok(Box::new(move |p: &mut Project| {
        let kind = a.kind.map(|k| k.core());
        if let Some(i) = &a.item {
            let id = parse_item(i)?;
            let seq = seq_with_item(p, a.sequence.as_deref(), id)?;
            let it = item_ref(p, seq, id)?.clone();
            if !it.markers.iter().any(|m| m.id == mid) {
                return Err(format!("{id} has no marker {mid} (get_item lists them)"));
            }
            if a.delete {
                p.remove_item_marker(seq, id, mid).map_err(e2s)?;
                return Ok(Done::new(seq, format!("removed marker {mid} from {id}")).touch([id]));
            }
            let local = match a.at {
                Some(t) => {
                    let tl = at(p, seq, t)?;
                    if tl < it.start || tl >= it.end() {
                        return Err(format!("{t:.3}s is outside {id}"));
                    }
                    Some(tl - it.start)
                }
                None => None,
            };
            let dur = match a.duration {
                Some(d) if d > 0.0 => Some(length(p, seq, d)?),
                Some(_) => Some(Time::ZERO),
                None => None,
            };
            p.update_item_marker(seq, id, mid, |m| apply_marker(m, local, &a.name, &a.note, kind, col, dur)).map_err(e2s)?;
            return Ok(Done::new(seq, format!("edited marker {mid} on {id}")).touch([id]));
        }
        let seq = match &a.sequence {
            Some(_) => seq_of(p, a.sequence.as_deref())?,
            None => p.sequences.iter().find(|s| s.markers.iter().any(|m| m.id == mid)).map(|s| s.id).ok_or_else(|| format!("no sequence marker {mid}; for a clip marker give item"))?,
        };
        if !p.seq(seq).map_err(e2s)?.markers.iter().any(|m| m.id == mid) {
            return Err(format!("no marker {mid} in {seq}"));
        }
        if a.delete {
            p.remove_marker(seq, mid).map_err(e2s)?;
            return Ok(Done::new(seq, format!("removed marker {mid}")));
        }
        let t = a.at.map(|x| at(p, seq, x)).transpose()?;
        let dur = match a.duration {
            Some(d) if d > 0.0 => Some(length(p, seq, d)?),
            Some(_) => Some(Time::ZERO),
            None => None,
        };
        p.update_marker(seq, mid, |m| apply_marker(m, t, &a.name, &a.note, kind, col, dur)).map_err(e2s)?;
        Ok(Done::new(seq, format!("edited marker {mid}")))
    }))
}

fn apply_marker(m: &mut Marker, t: Option<Time>, name: &Option<String>, note: &Option<String>, kind: Option<MarkerKind>, col: Option<Label>, dur: Option<Time>) {
    if let Some(t) = t {
        m.time = t;
    }
    if let Some(n) = name {
        m.name = n.clone();
    }
    if let Some(n) = note {
        m.note = n.clone();
    }
    if let Some(k) = kind {
        m.kind = k;
    }
    if let Some(c) = col {
        m.color = c;
    }
    if let Some(d) = dur {
        m.duration = d;
    }
}
