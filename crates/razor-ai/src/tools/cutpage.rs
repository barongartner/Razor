//! Source edits (append, replace) and the Cut page's quick edits (smart insert, ripple
//! overwrite, place on top, close up, swap), on the same razor-core ops the source monitor and
//! the Cut page call. The source is a bin media file or a whole sequence, with optional marks
//! in source seconds, exactly what the source monitor hands those ops.

use super::edit::{item_ref, seq_for_items};
use super::*;
use razor_core::ops::{EditSource, SourceMarks};

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SourceMode {
    Append,
    Replace,
    SmartInsert,
    RippleOverwrite,
    PlaceOnTop,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceEdit {
    /// append: after the last clip. replace: swap the footage under `item`, keeping its timing and effects. smart_insert: insert at the cut nearest `at`. ripple_overwrite: the clip under `at` becomes the source, later material moves to fit. place_on_top: at `at` on the first free track above.
    mode: SourceMode,
    /// Bin media id (m3).
    #[serde(default)]
    media: Option<String>,
    /// Or a whole sequence (s4) as a nested clip.
    #[serde(default)]
    source_sequence: Option<String>,
    /// Source in point, seconds into the media. Default its start.
    #[serde(default)]
    source_start: Option<f64>,
    /// Source out point. Default its end.
    #[serde(default)]
    source_end: Option<f64>,
    /// Timeline seconds (the playhead) for smart_insert, ripple_overwrite, place_on_top.
    #[serde(default)]
    at: Option<f64>,
    /// replace: the clip to replace.
    #[serde(default)]
    item: Option<String>,
    /// Use the picture. Default true.
    #[serde(default)]
    video: Option<bool>,
    /// Use the sound. Default true.
    #[serde(default)]
    audio: Option<bool>,
    #[serde(default)]
    sequence: Option<String>,
}

/// Source marks for a media file or sequence, snapped to its frames and checked against it.
fn marks(p: &Project, seq: SequenceId, media: &Option<String>, inner: &Option<String>, sin: Option<f64>, sout: Option<f64>, video: bool, audio: bool) -> Result<SourceMarks, String> {
    let (source, rate, len) = match (media, inner) {
        (Some(m), None) => {
            let id = parse_media(p, m)?;
            let mi = p.media(id).unwrap();
            if !video && !audio {
                return Err("video and audio are both off".into());
            }
            if video && !audio && !mi.info.has_video() {
                return Err(format!("{m} has no picture"));
            }
            if audio && !video && !mi.info.has_audio() {
                return Err(format!("{m} has no sound"));
            }
            let r = mi.info.video.as_ref().filter(|_| mi.info.kind == MediaKind::Video).map(|v| v.rate).unwrap_or_else(|| rate_of(p, seq));
            (EditSource::Media(id), r, mi.info.duration)
        }
        (None, Some(s)) => {
            let id = seq_of(p, Some(s))?;
            if id == seq {
                return Err("a sequence can't be cut into itself".into());
            }
            let q = p.seq(id).map_err(e2s)?;
            (EditSource::Sequence(id), q.settings.rate, q.duration())
        }
        _ => return Err("give media or source_sequence (one of them)".into()),
    };
    let snap = |x: f64, what: &str| -> Result<Time, String> {
        if !x.is_finite() || x < 0.0 {
            return Err(format!("{what} must be 0 or more seconds"));
        }
        let t = Time::from_secs(x).round_frame(rate);
        if len < Time::MAX && t > len {
            return Err(format!("{what} {x:.3}s is past the end of the source ({:.3}s)", len.secs()));
        }
        Ok(t)
    };
    let mi = sin.map(|x| snap(x, "source_start")).transpose()?;
    let mo = sout.map(|x| snap(x, "source_end")).transpose()?;
    if let (Some(a), Some(b)) = (mi, mo) {
        if b <= a {
            return Err("source_end must be after source_start".into());
        }
    }
    let mut m = SourceMarks::new(source).marks(mi, mo);
    m.video = video;
    m.audio = audio;
    Ok(m)
}

pub(crate) fn source_edit(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: SourceEdit = parse("source_edit", args)?;
    let needs_at = matches!(a.mode, SourceMode::SmartInsert | SourceMode::RippleOverwrite | SourceMode::PlaceOnTop);
    if needs_at && a.at.is_none() {
        return Err("this mode needs at (timeline seconds)".into());
    }
    if a.mode == SourceMode::Replace && a.item.is_none() {
        return Err("replace needs item".into());
    }
    if a.mode != SourceMode::Replace && a.item.is_some() {
        return Err("item is only for replace".into());
    }
    Ok(Box::new(move |p: &mut Project| {
        let seq = match &a.item {
            Some(i) => seq_with_item(p, a.sequence.as_deref(), parse_item(i)?)?,
            None => seq_of(p, a.sequence.as_deref())?,
        };
        let src = marks(p, seq, &a.media, &a.source_sequence, a.source_start, a.source_end, a.video.unwrap_or(true), a.audio.unwrap_or(true))?;
        let playhead = a.at.map(|x| at(p, seq, x)).transpose()?.unwrap_or(Time::ZERO);
        let (ids, what): (Vec<ItemId>, String) = match a.mode {
            SourceMode::Append => {
                let ids = p.append_edit(seq, &src).map_err(e2s)?;
                (ids, "appended".into())
            }
            SourceMode::Replace => {
                let id = parse_item(a.item.as_deref().unwrap())?;
                let ids = p.replace_edit(seq, id, &src, true).map_err(e2s)?;
                (ids, format!("replaced {id}"))
            }
            SourceMode::SmartInsert => (p.smart_insert_edit(seq, &src, playhead).map_err(e2s)?.items, "smart insert".into()),
            SourceMode::RippleOverwrite => (p.ripple_overwrite_edit(seq, &src, playhead).map_err(e2s)?.items, "ripple overwrite".into()),
            SourceMode::PlaceOnTop => (p.place_on_top_edit(seq, &src, playhead).map_err(e2s)?.items, "placed on top".into()),
        };
        let s = p.seq(seq).map_err(e2s)?;
        let live: Vec<ItemId> = ids.iter().copied().filter(|i| s.item(*i).is_some()).collect();
        let range = live.iter().filter_map(|i| s.item(*i)).map(|i| (i.start, i.end())).fold(None, |acc: Option<(Time, Time)>, (x, y)| Some(acc.map(|(a, b)| (a.min(x), b.max(y))).unwrap_or((x, y))));
        let mut d = Done::new(seq, match range {
            Some((x, y)) => format!("{what} at {:.2}s to {:.2}s", x.secs(), y.secs()),
            None => what,
        })
        .touch(live.clone())
        .with("new", json!(live.iter().map(|i| i.to_string()).collect::<Vec<_>>()));
        if let Some((_, y)) = range {
            d = d.with("playhead_after", json!(secs(y)));
        }
        Ok(d)
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloseUp {
    /// Timeline seconds over the shot to punch in on.
    at: f64,
    /// End of the close up, seconds. Default: the end of the shot.
    #[serde(default)]
    end: Option<f64>,
    /// Scale in percent. Default 150.
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn close_up(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: CloseUp = parse("close_up", args)?;
    let scale = a.scale.unwrap_or(150.0);
    if !(scale > 100.0 && scale <= 1000.0) {
        return Err("scale must be above 100 and at most 1000 (percent)".into());
    }
    if let Some(e) = a.end {
        if e <= a.at {
            return Err("end must be after at".into());
        }
    }
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let t = at(p, seq, a.at)?;
        let range = a.end.map(|e| at(p, seq, e).map(|e| TimeRange::new(t, e))).transpose()?;
        let id = p.close_up(seq, t, range, scale).map_err(e2s)?;
        Ok(Done::new(seq, format!("close up at {:.2}s, {}%", t.secs(), r3(scale))).touch([id]).with("new", json!(id.to_string())))
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Swap {
    /// Two clips on the same track (linked sound comes along).
    items: [String; 2],
}

pub(crate) fn swap_clips(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Swap = parse("swap_clips", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let x = parse_item(&a.items[0])?;
        let y = parse_item(&a.items[1])?;
        let seq = seq_for_items(p, &[x, y])?;
        item_ref(p, seq, x)?;
        let (na, nb) = p.swap_items(seq, x, y).map_err(e2s)?;
        let mut all = na.clone();
        all.extend(nb.iter().copied());
        Ok(Done::new(seq, format!("swapped {x} and {y}")).touch(all).with("new_ids", json!({x.to_string(): na.iter().map(|i| i.to_string()).collect::<Vec<_>>(), y.to_string(): nb.iter().map(|i| i.to_string()).collect::<Vec<_>>()})))
    }))
}
