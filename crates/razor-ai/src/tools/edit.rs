//! Timeline edit tools. Each maps onto razor-core ops; this layer resolves ids and track
//! names, converts seconds to frame-snapped `Time`, and carries linked items along the way the
//! timeline UI does.

use super::*;

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Overwrite,
    Insert,
}

impl Mode {
    fn core(self) -> PlaceMode {
        match self {
            Mode::Overwrite => PlaceMode::Overwrite,
            Mode::Insert => PlaceMode::Insert,
        }
    }
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EdgeArg {
    Head,
    Tail,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TrimArg {
    Normal,
    Ripple,
    Roll,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddClip {
    /// Media id from list_media, e.g. "m3".
    media: String,
    /// Timeline time (seconds) where the clip's first frame goes.
    at: f64,
    /// First second of the source to use. Default 0.
    #[serde(default)]
    source_start: Option<f64>,
    /// Source second to stop at. Default: end of the file (stills: 5 s after source_start).
    #[serde(default)]
    source_end: Option<f64>,
    /// Video track name or id. Default "V1". A name one past the last track (e.g. "V3") creates it.
    #[serde(default)]
    video_track: Option<String>,
    /// Audio track name or id. Default "A1"; extra audio streams go on the tracks below.
    #[serde(default)]
    audio_track: Option<String>,
    /// Include the picture. Default true.
    #[serde(default)]
    video: Option<bool>,
    /// Include the sound. Default true.
    #[serde(default)]
    audio: Option<bool>,
    /// overwrite (default) or insert.
    #[serde(default)]
    mode: Option<Mode>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Split {
    /// Timeline time to cut at, seconds.
    at: f64,
    /// Only these items (and, unless linked is false, their linked items).
    #[serde(default)]
    items: Option<Vec<String>>,
    /// Only these tracks (names or ids).
    #[serde(default)]
    tracks: Option<Vec<String>>,
    /// With items: also split linked items. Default true.
    #[serde(default = "yes")]
    linked: bool,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Trim {
    /// Item id.
    item: String,
    /// head (start) or tail (end).
    edge: EdgeArg,
    /// Timeline time where the edge should end up.
    #[serde(default)]
    to: Option<f64>,
    /// Seconds to move the edge; positive = later. Use instead of to.
    #[serde(default)]
    by: Option<f64>,
    /// normal (default), ripple or roll.
    #[serde(default)]
    mode: Option<TrimArg>,
    /// Trim linked items the same way. Default true.
    #[serde(default = "yes")]
    linked: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RippleDelete {
    /// Timeline ranges [start, end] in seconds to cut out, all in current timeline times.
    #[serde(default)]
    ranges: Option<Vec<[f64; 2]>>,
    /// Start of a single range (use with end).
    #[serde(default)]
    start: Option<f64>,
    /// End of a single range.
    #[serde(default)]
    end: Option<f64>,
    /// Delete these items instead and close the gap on their tracks.
    #[serde(default)]
    items: Option<Vec<String>>,
    /// Limit range cuts to these tracks. Default: every unlocked track (keeps sync).
    #[serde(default)]
    tracks: Option<Vec<String>>,
    /// With items: take linked items too. Default true.
    #[serde(default = "yes")]
    linked: bool,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delete {
    /// Item ids to remove.
    items: Vec<String>,
    /// Remove linked items too. Default true.
    #[serde(default = "yes")]
    linked: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Move {
    /// Item ids to move together.
    items: Vec<String>,
    /// New timeline start of the earliest item, seconds.
    #[serde(default)]
    to: Option<f64>,
    /// Shift in seconds, positive = later. Use instead of to.
    #[serde(default)]
    by: Option<f64>,
    /// Destination track (name or id) for the earliest item of that track's kind; the others
    /// keep their track offsets. Names past the last track create it.
    #[serde(default)]
    track: Option<String>,
    /// overwrite (default) or insert.
    #[serde(default)]
    mode: Option<Mode>,
    /// Move linked items too. Default true.
    #[serde(default = "yes")]
    linked: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Slip {
    item: String,
    /// Seconds to move the source in point; positive shows later source material.
    by: f64,
    #[serde(default = "yes")]
    linked: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Slide {
    item: String,
    /// Seconds to move the item; positive = later.
    by: f64,
    #[serde(default = "yes")]
    linked: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetSpeed {
    item: String,
    /// Speed factor: 1 normal, 2 double, 0.5 half. Above 0.
    rate: f64,
    /// Play backwards. Default false.
    #[serde(default)]
    reverse: bool,
    /// Move later items to fit the new length. Default true.
    #[serde(default = "yes")]
    ripple: bool,
    #[serde(default = "yes")]
    linked: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Freeze {
    /// The video item to freeze.
    item: String,
    /// Timeline time of the frame to hold.
    at: f64,
    /// How long to hold it, seconds.
    duration: f64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RateStretch {
    item: String,
    /// New length in seconds.
    duration: f64,
    #[serde(default = "yes")]
    linked: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) enum Preset {
    #[serde(rename = "9:16")]
    Vertical,
    #[serde(rename = "16:9")]
    Wide,
    #[serde(rename = "1:1")]
    Square,
    #[serde(rename = "4:5")]
    Portrait,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCanvas {
    /// Aspect preset: "9:16", "16:9", "1:1" or "4:5".
    #[serde(default)]
    preset: Option<Preset>,
    /// Width in pixels (even, 16 to 8192). Overrides the preset.
    #[serde(default)]
    width: Option<u32>,
    /// Height in pixels.
    #[serde(default)]
    height: Option<u32>,
    /// Frames per second, e.g. 30, 29.97, 60.
    #[serde(default)]
    fps: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Nest {
    /// Items to nest.
    items: Vec<String>,
    /// Name of the new sequence. Default "Nested N".
    #[serde(default)]
    name: Option<String>,
    /// Include linked items. Default true.
    #[serde(default = "yes")]
    linked: bool,
}

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MarkerKindArg {
    Standard,
    Chapter,
    Todo,
    Beat,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddMarker {
    /// Timeline time, seconds.
    at: f64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    note: Option<String>,
    /// standard (default), chapter, todo or beat.
    #[serde(default)]
    kind: Option<MarkerKindArg>,
    /// red, orange, yellow, green, cyan, blue, purple, pink or gray.
    #[serde(default)]
    color: Option<String>,
    /// Length for a range marker, seconds.
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

fn ids_of(list: &[String]) -> Result<Vec<ItemId>, String> {
    list.iter().map(|s| parse_item(s)).collect()
}

/// Other items sharing `id`'s link.
pub(crate) fn partners(p: &Project, seq: SequenceId, id: ItemId) -> Vec<ItemId> {
    p.expand_linked(seq, &[id]).into_iter().filter(|x| *x != id).collect()
}

/// The sequence holding the first id, checking every id is in it.
fn seq_for_items(p: &Project, ids: &[ItemId]) -> Result<SequenceId, String> {
    let first = *ids.first().ok_or("no items given")?;
    let sid = seq_with_item(p, None, first)?;
    let s = p.seq(sid).map_err(e2s)?;
    for id in ids {
        if s.item(*id).is_none() {
            return Err(format!("no item {id} in sequence {sid} (call get_project)"));
        }
    }
    Ok(sid)
}

fn item_ref<'a>(p: &'a Project, seq: SequenceId, id: ItemId) -> Result<&'a Item, String> {
    p.seq(seq).map_err(e2s)?.item(id).ok_or_else(|| format!("no item {id}"))
}

pub(crate) fn add_clip(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddClip = parse("add_clip", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let media = parse_media(p, &a.media)?;
        let m = p.media(media).unwrap().clone();
        let mrate = m.info.video.as_ref().filter(|_| m.info.kind == MediaKind::Video).map(|v| v.rate).unwrap_or_else(|| rate_of(p, seq));
        let snap = |s: f64| Time::from_secs(s.max(0.0)).round_frame(mrate);
        let still = m.info.duration >= Time::MAX;
        let range = match (a.source_start, a.source_end) {
            (None, None) => None,
            (s, e) => {
                let s = snap(s.unwrap_or(0.0));
                let mut e = match e {
                    Some(e) => snap(e),
                    None if still => s + p.default_still_duration(),
                    None => m.info.duration,
                };
                if !still {
                    e = e.min(m.info.duration);
                }
                if e <= s {
                    return Err(format!("source_end must be after source_start (media is {:.3}s long)", m.info.duration.secs()));
                }
                Some(TimeRange::new(s, e))
            }
        };
        let want_v = a.video.unwrap_or(true) && m.info.has_video();
        let want_a = a.audio.unwrap_or(true) && m.info.has_audio();
        if !want_v && !want_a {
            return Err("nothing to add: that media has no picture or sound of the kind asked for".into());
        }
        let vt = if want_v { Some(track_ref(p, seq, a.video_track.as_deref().unwrap_or("V1"), true)?) } else { None };
        let at_track = if want_a {
            let t = track_ref(p, seq, a.audio_track.as_deref().unwrap_or("A1"), true)?;
            // Room for every audio stream on the tracks below.
            let s = p.seq(seq).map_err(e2s)?;
            if let Some(i) = s.audio_tracks.iter().position(|x| x.id == t) {
                let need = i + m.info.audio.len();
                if need > s.audio_tracks.len() {
                    track_ref(p, seq, &format!("A{need}"), true)?;
                }
            }
            Some(t)
        } else {
            None
        };
        let start = at(p, seq, a.at)?;
        let ids = p.add_clip(seq, media, range, start, vt, at_track, a.mode.unwrap_or(Mode::Overwrite).core()).map_err(e2s)?;
        let new: Vec<J> = ids.iter().map(|i| json!(i.to_string())).collect();
        Ok(Done::new(seq, format!("added {} at {:.2}s", m.name, start.secs())).touch(ids).with("new", J::Array(new)))
    }))
}

pub(crate) fn split(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Split = parse("split", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let (seq, right) = if let Some(items) = &a.items {
            let ids = ids_of(items)?;
            let seq = seq_for_items(p, &ids)?;
            let ids = if a.linked { p.expand_linked(seq, &ids) } else { ids };
            let t = at(p, seq, a.at)?;
            (seq, p.split_items(seq, &ids, t).map_err(e2s)?)
        } else {
            let seq = seq_of(p, a.sequence.as_deref())?;
            let t = at(p, seq, a.at)?;
            let tracks: Vec<TrackId> = match &a.tracks {
                Some(list) => list.iter().map(|r| track_ref(p, seq, r, false)).collect::<Result<_, _>>()?,
                None => Vec::new(),
            };
            (seq, p.split_at(seq, &tracks, t).map_err(e2s)?)
        };
        if right.is_empty() {
            return Err(format!("nothing to split at {:.3}s: no item covers that time there (or it is exactly on a cut)", a.at));
        }
        let new: Vec<J> = right.iter().map(|i| json!(i.to_string())).collect();
        Ok(Done::new(seq, format!("split {} item(s) at {:.2}s", right.len(), a.at)).touch(right).with("right_pieces", J::Array(new)))
    }))
}

pub(crate) fn trim(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Trim = parse("trim", args)?;
    if a.to.is_none() == a.by.is_none() {
        return Err("give exactly one of to or by".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let it = item_ref(p, seq, id)?;
        let edge = if a.edge == EdgeArg::Head { Edge::Head } else { Edge::Tail };
        let pos = if edge == Edge::Head { it.start } else { it.end() };
        let want = match (a.to, a.by) {
            (Some(to), _) => at(p, seq, to)? - pos,
            (_, Some(by)) => delta(p, seq, by)?,
            _ => unreachable!(),
        };
        let mode = match a.mode.unwrap_or(TrimArg::Normal) {
            TrimArg::Normal => TrimMode::Normal,
            TrimArg::Ripple => TrimMode::Ripple,
            TrimArg::Roll => TrimMode::Roll,
        };
        let neighbour = {
            let s = p.seq(seq).map_err(e2s)?;
            let t = s.track_of(id).unwrap();
            let i = t.index_of(id).unwrap();
            match edge {
                Edge::Head => i.checked_sub(1).map(|j| t.items[j].id),
                Edge::Tail => t.items.get(i + 1).map(|n| n.id),
            }
        };
        let got = p.trim(seq, id, edge, want, mode).map_err(e2s)?;
        let mut touched = vec![id];
        if mode == TrimMode::Roll {
            touched.extend(neighbour);
        }
        if a.linked && got != Time::ZERO {
            for q in partners(p, seq, id) {
                let qi = item_ref(p, seq, q)?;
                let qpos = if edge == Edge::Head { qi.start } else { qi.end() };
                if qpos == pos {
                    p.trim(seq, q, edge, got, mode).map_err(e2s)?;
                    touched.push(q);
                }
            }
        }
        let side = if edge == Edge::Head { "head" } else { "tail" };
        let mut d = Done::new(seq, format!("trimmed {id} {side} by {:+.2}s", got.secs())).touch(touched).with("moved_by", json!(secs(got)));
        if got != want {
            d = d.with("note", json!(format!("asked for {:+.3}s; limited by the source media or a neighbouring item", want.secs())));
        }
        Ok(d)
    }))
}

pub(crate) fn ripple_delete(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: RippleDelete = parse("ripple_delete", args)?;
    let mut ranges: Vec<[f64; 2]> = a.ranges.clone().unwrap_or_default();
    match (a.start, a.end) {
        (Some(s), Some(e)) => ranges.push([s, e]),
        (None, None) => {}
        _ => return Err("give both start and end".into()),
    }
    if ranges.is_empty() == a.items.is_none() {
        return Err("give ranges (or start/end), or items, not both".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        if let Some(items) = &a.items {
            let ids = ids_of(items)?;
            let seq = seq_for_items(p, &ids)?;
            let ids = if a.linked { p.expand_linked(seq, &ids) } else { ids };
            let total: f64 = {
                let s = p.seq(seq).map_err(e2s)?;
                analysis_sum(ids.iter().filter_map(|i| s.item(*i)).map(|i| (i.start.secs(), i.end().secs())).collect())
            };
            p.remove_items(seq, &ids, true).map_err(e2s)?;
            return Ok(Done::new(seq, format!("ripple deleted {} item(s), {:.2}s", ids.len(), total)).touch(ids));
        }
        let seq = seq_of(p, a.sequence.as_deref())?;
        let mut rs: Vec<TimeRange> = Vec::with_capacity(ranges.len());
        for [s, e] in &ranges {
            if e <= s {
                return Err(format!("range [{s}, {e}] ends before it starts"));
            }
            let r = TimeRange::new(at(p, seq, *s)?, at(p, seq, *e)?);
            if !r.is_empty() {
                rs.push(r);
            }
        }
        rs.sort_by_key(|r| r.start);
        let mut merged: Vec<TimeRange> = Vec::with_capacity(rs.len());
        for r in rs {
            match merged.last_mut() {
                Some(m) if r.start <= m.end => m.end = m.end.max(r.end),
                _ => merged.push(r),
            }
        }
        if merged.is_empty() {
            return Err("every range rounds to zero frames".into());
        }
        let tracks: Vec<TrackId> = match &a.tracks {
            Some(list) => list.iter().map(|r| track_ref(p, seq, r, false)).collect::<Result<_, _>>()?,
            None => Vec::new(),
        };
        let before = p.seq(seq).map_err(e2s)?.duration();
        for r in merged.iter().rev() {
            p.ripple_delete_range(seq, *r, &tracks).map_err(e2s)?;
        }
        // Light up the items that now meet at each cut.
        let mut removed = Time::ZERO;
        let mut cuts = Vec::with_capacity(merged.len());
        for r in &merged {
            cuts.push(r.start - removed);
            removed += r.duration();
        }
        let s = p.seq(seq).map_err(e2s)?;
        let touched: Vec<ItemId> = s.items().filter(|i| cuts.iter().any(|c| i.start == *c || i.end() == *c)).map(|i| i.id).collect();
        let after = s.duration();
        Ok(Done::new(seq, format!("cut {} range(s), {:.2}s total", merged.len(), removed.secs()))
            .touch(touched)
            .with("removed_seconds", json!(secs(removed)))
            .with("cut_points_now", json!(cuts.iter().map(|c| secs(*c)).collect::<Vec<_>>()))
            .with("duration_before", json!(secs(before)))
            .with("duration_after", json!(secs(after))))
    }))
}

fn analysis_sum(r: Vec<(f64, f64)>) -> f64 {
    crate::analysis::merge_ranges(r, 0.0).iter().map(|(a, b)| b - a).sum()
}

pub(crate) fn delete(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Delete = parse("delete", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let ids = ids_of(&a.items)?;
        let seq = seq_for_items(p, &ids)?;
        let ids = if a.linked { p.expand_linked(seq, &ids) } else { ids };
        p.remove_items(seq, &ids, false).map_err(e2s)?;
        Ok(Done::new(seq, format!("deleted {} item(s), gap left", ids.len())).touch(ids))
    }))
}

pub(crate) fn move_items(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Move = parse("move", args)?;
    if a.to.is_some() && a.by.is_some() {
        return Err("give to or by, not both".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let ids = ids_of(&a.items)?;
        let seq = seq_for_items(p, &ids)?;
        let ids = if a.linked { p.expand_linked(seq, &ids) } else { ids };
        let mode = a.mode.unwrap_or(Mode::Overwrite);
        let (earliest, latest) = {
            let s = p.seq(seq).map_err(e2s)?;
            let its: Vec<&Item> = ids.iter().filter_map(|i| s.item(*i)).collect();
            (its.iter().map(|i| i.start).min().unwrap(), its.iter().map(|i| i.end()).max().unwrap())
        };
        let d = match (a.to, a.by) {
            (Some(to), _) => at(p, seq, to)? - earliest,
            (_, Some(by)) => delta(p, seq, by)?,
            _ => Time::ZERO,
        };
        if earliest + d < Time::ZERO {
            return Err(format!("that would move the earliest item before 0 (it starts at {:.3}s)", earliest.secs()));
        }
        // Track change: offset counted on the destination's kind of track.
        let mut groups: Vec<(Vec<ItemId>, i32)> = vec![(ids.clone(), 0)];
        if let Some(tr) = &a.track {
            let dest = track_ref(p, seq, tr, true)?;
            let s = p.seq(seq).map_err(e2s)?;
            let kind = s.track(dest).unwrap().kind;
            let list = if kind == TrackKind::Video { &s.video_tracks } else { &s.audio_tracks };
            let dest_i = list.iter().position(|t| t.id == dest).unwrap() as i32;
            let same: Vec<ItemId> = ids.iter().copied().filter(|i| s.track_of(*i).map(|t| t.kind == kind).unwrap_or(false)).collect();
            let other: Vec<ItemId> = ids.iter().copied().filter(|i| !same.contains(i)).collect();
            let first = same.iter().filter_map(|i| s.item(*i)).min_by_key(|i| i.start).ok_or_else(|| format!("none of those items is on a {kind:?} track"))?;
            let from_i = list.iter().position(|t| t.items.iter().any(|x| x.id == first.id)).unwrap() as i32;
            groups = vec![(same, dest_i - from_i), (other, 0)];
        }
        match mode {
            Mode::Overwrite => {
                for (g, td) in &groups {
                    if !g.is_empty() {
                        p.move_items(seq, g, d, *td, PlaceMode::Overwrite).map_err(e2s)?;
                    }
                }
            }
            Mode::Insert => {
                // Lift everything, open one gap at the destination on every track, then drop
                // the items in, so linked items shift the timeline once, not once each.
                let s = p.seq(seq).map_err(e2s)?;
                let mut moved: Vec<(TrackId, Item)> = Vec::new();
                for (g, td) in &groups {
                    for id in g {
                        let t = s.track_of(*id).unwrap();
                        let list = if t.kind == TrackKind::Video { &s.video_tracks } else { &s.audio_tracks };
                        let ti = list.iter().position(|x| x.id == t.id).unwrap() as i32 + td;
                        let dest = list.get(ti.max(0) as usize).filter(|_| ti >= 0).ok_or("no track there")?.id;
                        let mut it = s.item(*id).unwrap().clone();
                        it.start += d;
                        moved.push((dest, it));
                    }
                }
                p.remove_items(seq, &ids, false).map_err(e2s)?;
                p.insert_gap(seq, earliest + d, latest - earliest, &[]).map_err(e2s)?;
                moved.sort_by_key(|(_, i)| i.start);
                for (t, it) in moved {
                    p.place_item(seq, t, it, PlaceMode::Overwrite).map_err(e2s)?;
                }
            }
        }
        let summary = match (&a.track, d != Time::ZERO) {
            (Some(t), true) => format!("moved {} item(s) by {:+.2}s to {t}", ids.len(), d.secs()),
            (Some(t), false) => format!("moved {} item(s) to {t}", ids.len()),
            _ => format!("moved {} item(s) by {:+.2}s", ids.len(), d.secs()),
        };
        Ok(Done::new(seq, summary).touch(ids))
    }))
}

pub(crate) fn slip(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Slip = parse("slip", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let d = delta(p, seq, a.by)?;
        let got = p.slip(seq, id, d).map_err(e2s)?;
        let mut touched = vec![id];
        if a.linked {
            for q in partners(p, seq, id) {
                p.slip(seq, q, got).map_err(e2s)?;
                touched.push(q);
            }
        }
        let mut done = Done::new(seq, format!("slipped {id} by {:+.2}s", got.secs())).touch(touched).with("slipped_by", json!(secs(got)));
        if got != d {
            done = done.with("note", json!("limited by the start or end of the source media"));
        }
        Ok(done)
    }))
}

pub(crate) fn slide(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Slide = parse("slide", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let d = delta(p, seq, a.by)?;
        let got = p.slide(seq, id, d).map_err(e2s)?;
        let mut touched = vec![id];
        if a.linked && got != Time::ZERO {
            for q in partners(p, seq, id) {
                p.slide(seq, q, got).map_err(e2s)?;
                touched.push(q);
            }
        }
        let mut done = Done::new(seq, format!("slid {id} by {:+.2}s", got.secs())).touch(touched).with("slid_by", json!(secs(got)));
        if got != d {
            done = done.with("note", json!("limited by the neighbouring items or their source media"));
        }
        Ok(done)
    }))
}

pub(crate) fn set_speed(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: SetSpeed = parse("set_speed", args)?;
    if !(a.rate > 0.0) || a.rate > 100.0 {
        return Err("rate must be above 0 and at most 100 (use freeze_frame to hold a frame)".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let mut ids = vec![id];
        if a.linked {
            ids.extend(partners(p, seq, id));
        }
        for x in &ids {
            p.set_speed(seq, *x, a.rate, a.reverse, a.ripple).map_err(e2s)?;
        }
        Ok(Done::new(seq, format!("set {id} to {}x{}", r3(a.rate), if a.reverse { " reversed" } else { "" })).touch(ids))
    }))
}

pub(crate) fn freeze_frame(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Freeze = parse("freeze_frame", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let t = at(p, seq, a.at)?;
        let it = item_ref(p, seq, id)?;
        if t <= it.start || t >= it.end() {
            return Err(format!("{:.3}s is not inside {id} ({:.3}s to {:.3}s)", a.at, it.start.secs(), it.end().secs()));
        }
        let d = length(p, seq, a.duration)?;
        let new = p.freeze_frame(seq, id, t, d).map_err(e2s)?;
        Ok(Done::new(seq, format!("froze {id} at {:.2}s for {:.2}s", t.secs(), d.secs())).touch([new]).with("new", json!(new.to_string())))
    }))
}

pub(crate) fn rate_stretch(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: RateStretch = parse("rate_stretch", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let d = length(p, seq, a.duration)?;
        let mut ids = vec![id];
        if a.linked {
            ids.extend(partners(p, seq, id));
        }
        for x in &ids {
            p.rate_stretch(seq, *x, d).map_err(e2s)?;
        }
        let got = item_ref(p, seq, id)?.duration;
        let mut done = Done::new(seq, format!("stretched {id} to {:.2}s", got.secs())).touch(ids);
        if got != d {
            done = done.with("note", json!("limited by the next item on the track"));
        }
        Ok(done)
    }))
}

pub(crate) fn set_canvas(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: SetCanvas = parse("set_canvas", args)?;
    let (mut w, mut h) = match a.preset {
        Some(Preset::Vertical) => (Some(1080), Some(1920)),
        Some(Preset::Wide) => (Some(1920), Some(1080)),
        Some(Preset::Square) => (Some(1080), Some(1080)),
        Some(Preset::Portrait) => (Some(1080), Some(1350)),
        None => (None, None),
    };
    w = a.width.or(w);
    h = a.height.or(h);
    for v in [w, h].into_iter().flatten() {
        if !(16..=8192).contains(&v) || v % 2 != 0 {
            return Err("width and height must be even numbers from 16 to 8192".into());
        }
    }
    if let Some(f) = a.fps {
        if !(1.0..=240.0).contains(&f) {
            return Err("fps must be 1 to 240".into());
        }
    }
    if w.is_none() && h.is_none() && a.fps.is_none() {
        return Err("give a preset, width/height or fps".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        // TODO(core): switch to a set_sequence_settings op if razor-core adds one.
        let s = p.seq_mut(seq).map_err(e2s)?;
        if let Some(w) = w {
            s.settings.width = w;
        }
        if let Some(h) = h {
            s.settings.height = h;
        }
        if let Some(f) = a.fps {
            s.settings.rate = Rate::from_f64(f);
        }
        let st = s.settings.clone();
        Ok(Done::new(seq, format!("canvas {}x{} at {} fps", st.width, st.height, r3(st.rate.fps()))).with("canvas", json!({"width": st.width, "height": st.height, "fps": r3(st.rate.fps())})))
    }))
}

pub(crate) fn nest(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Nest = parse("nest", args)?;
    Ok(Box::new(move |p: &mut Project| {
        // TODO(core): use the nest op when razor-core's nesting work lands; this builds the
        // nested sequence from existing ops and model fields.
        let ids = ids_of(&a.items)?;
        let seq = seq_for_items(p, &ids)?;
        let ids = if a.linked { p.expand_linked(seq, &ids) } else { ids };
        let s = p.seq(seq).map_err(e2s)?.clone();
        let its: Vec<(bool, usize, Item)> = ids
            .iter()
            .map(|id| {
                let t = s.track_of(*id).unwrap();
                let video = t.kind == TrackKind::Video;
                let list = if video { &s.video_tracks } else { &s.audio_tracks };
                (video, list.iter().position(|x| x.id == t.id).unwrap(), s.item(*id).unwrap().clone())
            })
            .collect();
        let start = its.iter().map(|x| x.2.start).min().unwrap();
        let end = its.iter().map(|x| x.2.end()).max().unwrap();
        // Every item on the involved tracks inside [start, end) must be part of the nest, or
        // placing the nested clip would overwrite it.
        for (video, ti, _) in &its {
            let t = if *video { &s.video_tracks[*ti] } else { &s.audio_tracks[*ti] };
            if let Some(x) = t.items.iter().find(|x| x.start < end && x.end() > start && !ids.contains(&x.id)) {
                return Err(format!("{} on {} sits between the nested items; include it or move it first", x.id, t.name));
            }
        }
        let n = p.sequences.len() + 1;
        let name = a.name.clone().unwrap_or_else(|| format!("Nested {n}"));
        let new_seq = p.add_sequence(name.clone(), s.settings.clone());
        for (video, ti, it) in &its {
            let tid = track_ref(p, new_seq, &format!("{}{}", if *video { "V" } else { "A" }, ti + 1), true)?;
            let mut moved = it.clone();
            moved.start -= start;
            p.place_item(new_seq, tid, moved, PlaceMode::Overwrite).map_err(e2s)?;
        }
        p.remove_items(seq, &ids, false).map_err(e2s)?;
        let vt = its.iter().filter(|x| x.0).map(|x| x.1).min();
        let at_ = its.iter().filter(|x| !x.0).map(|x| x.1).min();
        let link: Option<LinkId> = (vt.is_some() && at_.is_some()).then(|| p.alloc());
        let mut new_items = Vec::new();
        for (video, ti) in [(true, vt), (false, at_)] {
            let Some(ti) = ti else { continue };
            let tid = {
                let s = p.seq(seq).map_err(e2s)?;
                if video { s.video_tracks[ti].id } else { s.audio_tracks[ti].id }
            };
            let item = Item {
                id: p.alloc(),
                name: name.clone(),
                start,
                duration: end - start,
                kind: ItemKind::Nested { sequence: new_seq, source_in: Time::ZERO, speed: Speed::default() },
                effects: p.intrinsic_effects(video, !video),
                enabled: true,
                link,
                group: None,
                label: Label::None,
                markers: Vec::new(),
            };
            new_items.push(p.place_item(seq, tid, item, PlaceMode::Overwrite).map_err(e2s)?);
        }
        Ok(Done::new(seq, format!("nested {} item(s) into {name} ({new_seq})", ids.len()))
            .touch(new_items.clone())
            .with("new_sequence", json!(new_seq.to_string()))
            .with("new", json!(new_items.iter().map(|i| i.to_string()).collect::<Vec<_>>())))
    }))
}

pub(crate) fn label(s: &str) -> Result<Label, String> {
    serde_json::from_value(json!(s.trim().to_ascii_lowercase())).map_err(|_| format!("bad color {s:?}: red, orange, yellow, green, cyan, blue, purple, pink or gray"))
}

pub(crate) fn add_marker(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddMarker = parse("add_marker", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let t = at(p, seq, a.at)?;
        let kind = match a.kind.unwrap_or(MarkerKindArg::Standard) {
            MarkerKindArg::Standard => MarkerKind::Standard,
            MarkerKindArg::Chapter => MarkerKind::Chapter,
            MarkerKindArg::Todo => MarkerKind::Todo,
            MarkerKindArg::Beat => MarkerKind::Beat,
        };
        let color = match &a.color {
            Some(c) => label(c)?,
            None => Label::None,
        };
        let id = p.add_marker(seq, t, a.name.as_deref().unwrap_or(""), kind, color).map_err(e2s)?;
        let dur = match a.duration {
            Some(d) => Some(length(p, seq, d)?),
            None => None,
        };
        if a.note.is_some() || dur.is_some() {
            let note = a.note.clone().unwrap_or_default();
            p.update_marker(seq, id, |m| {
                m.note = note;
                if let Some(d) = dur {
                    m.duration = d;
                }
            })
            .map_err(e2s)?;
        }
        Ok(Done::new(seq, format!("marker at {:.2}s", t.secs())).with("new", json!(id.to_string())))
    }))
}
