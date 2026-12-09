//! `resolve_frame_into`: the frame graph written into a `FrameGraph` the caller keeps between
//! frames. Layers, effect parameter maps, titles, shapes and caption text already in it are
//! updated in place, so playback and scrubbing allocate almost nothing per frame. The result
//! is always exactly what `resolve_frame` returns (tests/perf_equiv.rs checks that on random
//! projects).

use super::*;

impl FrameGraph {
    /// An empty graph to pass to `resolve_frame_into`.
    pub fn empty() -> FrameGraph {
        FrameGraph {
            width: 0,
            height: 0,
            rate: Rate::FPS_30,
            time: Time::ZERO,
            background: Rgba::BLACK,
            layers: Vec::new(),
            captions: Vec::new(),
        }
    }
}

/// Same as `resolve_frame`, but writes into `out`, reusing what it already holds. Returns
/// false (and leaves `out` unspecified) when the sequence doesn't exist.
pub fn resolve_frame_into(p: &Project, seq: SequenceId, t: Time, out: &mut FrameGraph) -> bool {
    fill_graph(p, seq, t, 0, out)
}

fn fill_graph(p: &Project, seq: SequenceId, t: Time, depth: u32, out: &mut FrameGraph) -> bool {
    let Some(s) = p.sequence(seq) else { return false };
    let frame = s.settings.rate.frame_duration();
    let mut n = 0;
    for track in &s.video_tracks {
        if track.hidden {
            continue;
        }
        let done = match pick(track, t) {
            Pick::Nothing => false,
            Pick::Item(item) => with_slot(&mut out.layers, n, |slot| fill_layer(p, slot, item, track.id, t, frame, depth)),
            Pick::Transition { x, range: r, from, to, main } => with_slot(&mut out.layers, n, |slot| {
                let progress = ((t - r.start).0 as f64 / r.duration().0.max(1) as f64).clamp(0.0, 1.0);
                if !matches!(slot.source, LayerSource::Transition { .. }) {
                    slot.source = LayerSource::Transition { kind: String::new(), progress, params: BTreeMap::new(), from: None, to: None };
                }
                let LayerSource::Transition { kind, progress: pr, params, from: fl, to: tl } = &mut slot.source else { unreachable!() };
                set_string(kind, &x.kind);
                *pr = progress;
                fill_params(params, &x.params, t - r.start);
                fill_side(p, fl, from, track.id, t, frame, depth);
                fill_side(p, tl, to, track.id, t, frame, depth);
                slot.item = main.id;
                slot.track = track.id;
                slot.local = t - main.start;
                slot.duration = main.duration;
                slot.effects.clear();
                true
            }),
        };
        if done {
            n += 1;
        }
    }
    out.layers.truncate(n);

    let mut n = 0;
    for c in &s.captions {
        if !c.enabled || !c.burn_in {
            continue;
        }
        let Some(q) = cue_at(c, t) else { continue };
        let progress = (t - q.start).0 as f64 / (q.end - q.start).0.max(1) as f64;
        if n == out.captions.len() {
            out.captions.push(CaptionDraw {
                track: c.id,
                style: c.style.clone(),
                look: c.look,
                highlight: c.highlight,
                position: c.position,
                text: q.text.clone(),
                words: q.words.iter().map(|w| (w.text.clone(), w.start <= t)).collect(),
                progress,
                current_word_age: q.words.iter().rev().find(|w| w.start <= t).map(|w| t - w.start),
            });
        } else {
            let d = &mut out.captions[n];
            d.track = c.id;
            if d.style != c.style {
                d.style = c.style.clone();
            }
            d.look = c.look;
            d.highlight = c.highlight;
            d.position = c.position;
            d.current_word_age = q.words.iter().rev().find(|w| w.start <= t).map(|w| t - w.start);
            set_string(&mut d.text, &q.text);
            d.words.truncate(q.words.len());
            for (i, w) in q.words.iter().enumerate() {
                match d.words.get_mut(i) {
                    Some((text, spoken)) => {
                        set_string(text, &w.text);
                        *spoken = w.start <= t;
                    }
                    None => d.words.push((w.text.clone(), w.start <= t)),
                }
            }
            d.progress = progress;
        }
        n += 1;
    }
    out.captions.truncate(n);

    out.width = s.settings.width;
    out.height = s.settings.height;
    out.rate = s.settings.rate;
    out.time = t;
    out.background = s.settings.background;
    true
}

/// Run `f` on layer slot `n`, making one if needed. Returns whether `f` filled it.
fn with_slot(layers: &mut Vec<Layer>, n: usize, f: impl FnOnce(&mut Layer) -> bool) -> bool {
    if n == layers.len() {
        layers.push(Layer {
            item: ItemId(0),
            track: TrackId(0),
            local: Time::ZERO,
            duration: Time::ZERO,
            source: LayerSource::Adjustment,
            effects: Vec::new(),
        });
    }
    f(&mut layers[n])
}

fn fill_side(p: &Project, side: &mut Option<Box<Layer>>, item: Option<&Item>, track: TrackId, t: Time, frame: Time, depth: u32) {
    let Some(item) = item else {
        *side = None;
        return;
    };
    let mut slot = side.take().unwrap_or_else(|| {
        Box::new(Layer { item: item.id, track, local: Time::ZERO, duration: Time::ZERO, source: LayerSource::Adjustment, effects: Vec::new() })
    });
    if fill_layer(p, &mut slot, item, track, t, frame, depth) {
        *side = Some(slot);
    }
}

/// `layer_for` writing into `slot`. False when the item shows nothing (`slot` is then
/// half-written and must not be used).
fn fill_layer(p: &Project, slot: &mut Layer, item: &Item, track: TrackId, t: Time, frame: Time, depth: u32) -> bool {
    let local = t - item.start;
    match &item.kind {
        ItemKind::Media { media, speed, .. } => {
            let Some(time) = item.frame_source_time(local, frame) else { return false };
            slot.source = LayerSource::Media {
                media: *media,
                time: time.max(Time::ZERO),
                blend: speed.frame_blend,
                rate: if speed.remap.is_empty() { speed.rate } else { 1.0 },
            };
        }
        ItemKind::Nested { sequence, .. } => {
            if depth >= MAX_NEST_DEPTH {
                return false;
            }
            let Some(st) = item.frame_source_time(local, frame) else { return false };
            if !matches!(slot.source, LayerSource::Nested { .. }) {
                slot.source = LayerSource::Nested { graph: Box::new(FrameGraph::empty()) };
            }
            let LayerSource::Nested { graph } = &mut slot.source else { unreachable!() };
            if !fill_graph(p, *sequence, st, depth + 1, graph) {
                return false;
            }
        }
        ItemKind::Multicam { multicam, source_in, angle, .. } => {
            let Some(mc) = p.multicam(*multicam) else { return false };
            let Some(a) = mc.angles.get(*angle as usize) else { return false };
            let time = *source_in + local + a.offset;
            let len = p.media(a.media).map(|m| m.info.duration).unwrap_or(Time::MAX);
            if time < Time::ZERO || time >= len {
                return false;
            }
            slot.source = LayerSource::Media { media: a.media, time, blend: FrameBlend::Nearest, rate: 1.0 };
        }
        ItemKind::Title(title) => match &mut slot.source {
            LayerSource::Title { title: have, local: l, duration } => {
                if have != title {
                    *have = title.clone();
                }
                *l = local;
                *duration = item.duration;
            }
            other => *other = LayerSource::Title { title: title.clone(), local, duration: item.duration },
        },
        ItemKind::Shape(shape) => match &mut slot.source {
            LayerSource::Shape { shape: have } => {
                if have != shape {
                    *have = shape.clone();
                }
            }
            other => *other = LayerSource::Shape { shape: shape.clone() },
        },
        ItemKind::Generator(e) => match &mut slot.source {
            LayerSource::Generator { effect } => fill_effect(effect, e, local),
            other => *other = LayerSource::Generator { effect: resolve_effect(e, local) },
        },
        ItemKind::Adjustment => slot.source = LayerSource::Adjustment,
    }
    slot.item = item.id;
    slot.track = track;
    slot.local = local;
    slot.duration = item.duration;
    let mut n = 0;
    for e in item.effects.iter().filter(|e| e.enabled) {
        match slot.effects.get_mut(n) {
            Some(r) => fill_effect(r, e, local),
            None => slot.effects.push(resolve_effect(e, local)),
        }
        n += 1;
    }
    slot.effects.truncate(n);
    true
}

/// `resolve_effect` writing into `r`.
fn fill_effect(r: &mut ResolvedEffect, e: &EffectInstance, local: Time) {
    r.id = e.id;
    set_string(&mut r.kind, &e.kind);
    fill_params(&mut r.params, &e.params, local);
    r.mask = e.mask.as_ref().map(|m| resolve_mask(m, local));
}

/// Evaluate `params` at `local` into `out`. When the names match what `out` already holds
/// (the same effect as last frame), values are updated in place without touching the keys.
fn fill_params(out: &mut BTreeMap<String, Value>, params: &BTreeMap<String, Param>, local: Time) {
    if out.len() == params.len() && out.keys().eq(params.keys()) {
        for (v, p) in out.values_mut().zip(params.values()) {
            if p.keys.is_empty() {
                if *v != p.value {
                    *v = p.value.clone();
                }
            } else {
                *v = p.eval(local);
            }
        }
    } else {
        *out = params.iter().map(|(k, p)| (k.clone(), p.eval(local))).collect();
    }
}

fn set_string(s: &mut String, v: &str) {
    if s != v {
        s.clear();
        s.push_str(v);
    }
}
