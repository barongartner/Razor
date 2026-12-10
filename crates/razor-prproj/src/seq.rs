//! Sequences, tracks, clips, transitions, links, markers and captions.
//!
//! `Sequence/TrackGroups/TrackGroup/Second` -> `VideoTrackGroup` (frame size in `FrameRect`,
//! ticks per frame in `TrackGroup/FrameRate`), `AudioTrackGroup` (ticks per sample) and
//! `DataTrackGroup` (captions). Each group lists its tracks; a track lists its clips under
//! `ClipTrack/ClipItems/TrackItems` and its transitions under `ClipTrack/TransitionItems`.
//! A clip (`VideoClipTrackItem`) has its timeline `Start`/`End` and points through `SubClip` at
//! a `VideoClip` copy holding the source `InPoint`/`OutPoint`, `PlaybackSpeed`, `PlayBackwards`
//! and `TimeRemapping`. Source in and out count from the file's start timecode; the source span
//! is `OutPoint - InPoint`, the timeline span that divided by the speed.

use crate::fx::{self, Comp, Timing};
use crate::graph::Graph;
use crate::labels::{self, ItemType};
use crate::project::{prop, is_true, ticks_of, frame_rect, Ctx, Source, Synthetic};
use crate::ticks::{rate_from_ticks, sample_rate_from_ticks, ticks_to_time, Clock, TICKS_PER_SECOND};
use crate::values;
use crate::xml::El;
use razor_core::*;
use std::collections::{HashMap, HashSet};

struct SeqCtx {
    name: String,
    clock: Clock,
    height: u32,
}

/// One clip as read, before it lands on a track.
struct Placed<'a> {
    item: Item,
    key: Option<&'a str>,
    master: Option<&'a str>,
}

const VIDEO_TYPE: &str = "228cda18-3625-4d2d-951e-348879e4ed93";
const AUDIO_TYPE: &str = "80b8e3d5-6dca-4195-aefb-cb5f407ab009";

pub fn build_all(c: &mut Ctx) {
    // Sequences nobody's bin points at (multicam and merged-clip sources) still get built, so
    // nested clips can point at them.
    let all: Vec<El> = c.g.all("Sequence").collect();
    for s in all {
        c.queue_sequence(s);
    }
    let any_links = c.g.all("Link").next().is_some();
    let mut i = 0;
    while i < c.seq_order.len() {
        let s = c.seq_order[i];
        build(c, s, any_links);
        i += 1;
    }
    // Keep Premiere's bin order for the sequence list.
    let order: Vec<SequenceId> = c.seq_order.iter().filter_map(|s| Graph::key(*s).and_then(|k| c.seq_by_key.get(k)).copied()).collect();
    c.p.sequences.sort_by_key(|s| order.iter().position(|x| *x == s.id).unwrap_or(usize::MAX));
}

fn build<'a>(c: &mut Ctx<'a>, s: El<'a>, any_links: bool) {
    let Some(id) = Graph::key(s).and_then(|k| c.seq_by_key.get(k)).copied() else { return };
    let name = s.child_text("Name").unwrap_or("Sequence").to_string();
    let groups: Vec<(String, El<'a>)> = s
        .path("TrackGroups")
        .map(|tg| tg.children_named("TrackGroup").filter_map(|g| Some((g.child_text("First").unwrap_or("").to_string(), c.g.deref(g.child("Second")?)?))).collect())
        .unwrap_or_default();
    let vg = groups.iter().find(|(t, e)| t == VIDEO_TYPE || e.name() == "VideoTrackGroup").map(|x| x.1);
    let ag = groups.iter().find(|(t, e)| t == AUDIO_TYPE || e.name() == "AudioTrackGroup").map(|x| x.1);
    let dg = groups.iter().find(|(_, e)| e.name() == "DataTrackGroup").map(|x| x.1);

    let mut settings = SequenceSettings::default();
    if let Some(v) = vg {
        if let Some((w, h)) = frame_rect(v.child_text("FrameRect")) {
            settings.width = w;
            settings.height = h;
        }
        if let Some(tpf) = ticks_of(v.path("TrackGroup/FrameRate")) {
            match rate_from_ticks(tpf) {
                Some(r) => {
                    let exact = TICKS_PER_SECOND as f64 / tpf as f64;
                    if (r.fps() - exact).abs() > 1e-6 {
                        c.r.info("sequence", &name, format!("frame rate {exact:.4} snapped to {:.3}", r.fps()));
                    }
                    settings.rate = r;
                }
                None => c.r.warn("sequence", &name, "frame rate unreadable; using 30"),
            }
        }
        if let Some(par) = v.child_text("PixelAspectRatio") {
            let p: Vec<f64> = par.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            if p.len() == 2 && p[1] != 0.0 && (p[0] / p[1] - 1.0).abs() > 1e-6 {
                c.r.warn("sequence", &name, format!("non-square pixels ({par}) aren't supported; imported as square"));
            }
        }
    }
    if let Some(a) = ag {
        if let Some(sr) = ticks_of(a.path("TrackGroup/FrameRate")).and_then(sample_rate_from_ticks) {
            settings.sample_rate = sr;
        }
        if let Some(n) = a.child_text("NumAdaptiveChannels").and_then(|s| s.parse::<u16>().ok()).filter(|n| *n > 0) {
            settings.channels = n;
        }
    }
    let sc = SeqCtx { name: name.clone(), clock: Clock::new(settings.rate), height: settings.height.max(1) };
    if is_true(prop(s, "BE.Sequence.IsMergedClip")) {
        c.r.info("merged_clip", &name, "merged clip imported as a nested sequence");
    }

    let mut video_tracks = Vec::new();
    let mut audio_tracks = Vec::new();
    let mut keys: HashMap<&'a str, (ItemId, TrackKind, usize)> = HashMap::new();
    let mut masters: Vec<(ItemId, TrackKind, usize, Option<&'a str>, Time, Time)> = Vec::new();
    for (kind, group) in [(TrackKind::Video, vg), (TrackKind::Audio, ag)] {
        let Some(group) = group else { continue };
        let tracks: Vec<El<'a>> = group.path("TrackGroup/Tracks").map(|t| t.children_named("Track").filter_map(|x| c.g.deref(x)).collect()).unwrap_or_default();
        for (ti, tel) in tracks.into_iter().enumerate() {
            let list = if kind == TrackKind::Video { &mut video_tracks } else { &mut audio_tracks };
            let (track, placed) = build_track(c, &sc, kind, ti, tel);
            let idx = list.len();
            for p in &placed {
                if let Some(k) = p.key {
                    keys.insert(k, (p.item.id, kind, idx));
                }
                masters.push((p.item.id, kind, idx, p.master, p.item.start, p.item.end()));
            }
            list.push(track);
        }
    }
    if video_tracks.is_empty() && audio_tracks.is_empty() {
        c.r.info("sequence", &name, "sequence has no tracks; added V1 and A1");
    }
    if video_tracks.is_empty() {
        video_tracks.push(Track::new(c.p.alloc(), TrackKind::Video, "V1"));
    }
    if audio_tracks.is_empty() {
        audio_tracks.push(Track::new(c.p.alloc(), TrackKind::Audio, "A1"));
    }

    // Links.
    let mut link_of: HashMap<ItemId, LinkId> = HashMap::new();
    let links: Vec<El<'a>> = s
        .path("PersistentGroupContainer/LinkContainer/Links")
        .map(|l| l.children_named("Link").filter_map(|x| c.g.deref(x)).collect())
        .unwrap_or_default();
    for link in links {
        let members: Vec<(ItemId, TrackKind, usize)> = link
            .path("TrackItemGroup/TrackItems")
            .map(|t| t.children_named("TrackItem").filter_map(|x| Graph::ref_key(x)).filter_map(|k| keys.get(k).copied()).collect())
            .unwrap_or_default();
        let mut uniq: Vec<(ItemId, TrackKind, usize)> = Vec::new();
        for m in members {
            if uniq.iter().any(|u| u.1 == m.1 && u.2 == m.2) {
                c.r.info("link", &name, "a link had two clips on one track; kept the first");
                continue;
            }
            uniq.push(m);
        }
        if uniq.len() >= 2 {
            let l: LinkId = c.p.alloc();
            for (it, _, _) in uniq {
                link_of.insert(it, l);
            }
            c.r.counts.links += 1;
        }
    }
    if !any_links {
        // Premiere 2024 and older don't save links: pair each video clip with the audio clips
        // of the same file that start and end with it, like Premiere does on drop.
        let mut inferred = 0;
        let mut used: HashSet<ItemId> = HashSet::new();
        for v in masters.iter().filter(|m| m.1 == TrackKind::Video && m.3.is_some()) {
            let partners: Vec<ItemId> = masters
                .iter()
                .filter(|a| a.1 == TrackKind::Audio && a.3 == v.3 && a.4 == v.4 && a.5 == v.5 && !used.contains(&a.0))
                .fold(Vec::new(), |mut acc: Vec<(ItemId, usize)>, a| {
                    if !acc.iter().any(|x| x.1 == a.2) {
                        acc.push((a.0, a.2));
                    }
                    acc
                })
                .into_iter()
                .map(|x| x.0)
                .collect();
            if partners.is_empty() {
                continue;
            }
            let l: LinkId = c.p.alloc();
            link_of.insert(v.0, l);
            for a in partners {
                used.insert(a);
                link_of.insert(a, l);
            }
            inferred += 1;
        }
        if inferred > 0 {
            c.r.counts.links += inferred;
            c.r.info("link", &name, format!("this Premiere version doesn't save links; linked {inferred} video clips to their audio by matching file and position"));
        }
    }
    for t in video_tracks.iter_mut().chain(audio_tracks.iter_mut()) {
        for it in &mut t.items {
            it.link = link_of.get(&it.id).copied();
        }
    }

    // Markers.
    let (_, pm) = crate::markers::of_owner(&c.g, s);
    let mut markers = Vec::new();
    for m in pm {
        let id: MarkerId = c.p.alloc();
        markers.push(Marker { id, time: sc.clock.time(m.start).max(Time::ZERO), duration: ticks_to_time(m.duration), name: m.name.clone(), note: m.note(), color: m.color, kind: m.razor_kind() });
    }
    markers.sort_by_key(|m| m.time);
    c.r.counts.markers += markers.len();

    let captions = dg.map(|d| build_captions(c, &sc, d)).unwrap_or_default();

    // In and out marks (never-set marks are negative).
    let mark = |k: &str| prop(s, k).and_then(|v| v.parse::<i64>().ok()).filter(|t| *t >= 0).map(|t| sc.clock.time(t));
    let (mut mark_in, mut mark_out) = (mark("MZ.InPoint"), mark("MZ.OutPoint"));
    if let (Some(i), Some(o)) = (mark_in, mark_out) {
        if o < i {
            mark_in = None;
            mark_out = None;
        }
    }

    c.r.counts.sequences += 1;
    c.r.counts.tracks += video_tracks.len() + audio_tracks.len();
    c.p.sequences.push(Sequence {
        id,
        name,
        settings,
        video_tracks,
        audio_tracks,
        markers,
        captions,
        mark_in,
        mark_out,
        master_effects: Vec::new(),
        master_volume_db: 0.0,
        auditions: Default::default(),
        item_roles: Default::default(),
        track_folders: Default::default(),
        shape_from_first_clip: false,
    });
}

fn build_track<'a>(c: &mut Ctx<'a>, sc: &SeqCtx, kind: TrackKind, index: usize, tel: El<'a>) -> (Track, Vec<Placed<'a>>) {
    let inner = tel.path("ClipTrack/Track");
    let default_name = format!("{}{}", if kind == TrackKind::Video { "V" } else { "A" }, index + 1);
    let name = inner.and_then(|t| prop(t, "MZ.TrackName")).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or(default_name);
    let mut t = Track::new(c.p.alloc(), kind, &name);
    let ctx = format!("{} / {}", sc.name, name);
    if let Some(inner) = inner {
        t.locked = is_true(inner.child_text("IsLocked"));
        let muted = is_true(inner.child_text("IsMuted"));
        if kind == TrackKind::Video { t.hidden = muted } else { t.muted = muted }
        if let Some(sl) = inner.child_text("IsSyncLocked") {
            t.sync_lock = is_true(Some(sl));
        }
        t.target = prop(inner, "MZ.TrackTargeted").map(|v| v == "1").unwrap_or(false);
    }
    if kind == TrackKind::Audio {
        if let Some(at) = tel.child("AudioTrack") {
            t.solo = at.child_text("Solo").map(|v| v != "0" && v != "false").unwrap_or(false);
            for comp in fx::chain(&c.g, at.path("ComponentOwner/Components")) {
                for p in &comp.params {
                    if p.name == "Volume" && (p.animated() || p.base().is_some()) {
                        c.r.warn("track_audio", &ctx, "track volume isn't imported (set it again in Razor's mixer)");
                    }
                }
            }
            if let Some(pan) = c.g.follow(at, "Panner") {
                let comp = fx::read_comp(&c.g, pan);
                if comp.params.iter().any(|p| p.animated() || p.base().and_then(|v| v.num()).map(|v| (v - 0.5).abs() > 1e-6).unwrap_or(false)) {
                    c.r.warn("track_audio", &ctx, "track pan isn't imported");
                }
            }
        }
    }

    // Clips.
    let refs: Vec<El<'a>> = tel.path("ClipTrack/ClipItems/TrackItems").map(|l| l.children_named("TrackItem").filter_map(|x| c.g.deref(x)).collect()).unwrap_or_default();
    let mut placed: Vec<Placed<'a>> = Vec::new();
    for el in refs {
        if let Some(p) = build_item(c, sc, kind, &ctx, el) {
            placed.push(p);
        }
    }
    placed.sort_by_key(|p| p.item.start);
    let mut kept: Vec<Placed<'a>> = Vec::new();
    for p in placed {
        if let Some(prev) = kept.last() {
            if p.item.start < prev.item.end() {
                c.r.warn("overlap", format!("{ctx} / {}", p.item.name), "clip overlaps the one before it on the same track; left out");
                continue;
            }
        }
        kept.push(p);
    }
    t.items = kept.iter().map(|p| p.item.clone()).collect();
    c.r.counts.items += t.items.len();

    // Transitions.
    let xrefs: Vec<El<'a>> = tel.path("ClipTrack/TransitionItems/TrackItems").map(|l| l.children_named("TrackItem").filter_map(|x| c.g.deref(x)).collect()).unwrap_or_default();
    for x in xrefs {
        if let Some(tr) = build_transition(c, sc, kind, &ctx, &t, x) {
            if t.transitions.iter().any(|o| o.at == tr.at) {
                c.r.info("transition", &ctx, "two transitions on one edit; kept the first");
                continue;
            }
            t.transitions.push(tr);
            c.r.counts.transitions += 1;
        }
    }
    t.transitions.sort_by_key(|x| x.at);
    (t, kept)
}

fn item_type_of(c: &Ctx, it: &Item) -> ItemType {
    match &it.kind {
        ItemKind::Media { media, stream, .. } => match (c.p.media(*media).map(|m| m.info.kind), stream) {
            (Some(MediaKind::Image), _) => ItemType::Still,
            (_, Stream::Audio { .. }) => ItemType::Audio,
            _ => ItemType::Video,
        },
        ItemKind::Nested { .. } => ItemType::Sequence,
        _ => ItemType::Other,
    }
}

fn build_item<'a>(c: &mut Ctx<'a>, sc: &SeqCtx, kind: TrackKind, track_ctx: &str, el: El<'a>) -> Option<Placed<'a>> {
    let cti = el.child("ClipTrackItem")?;
    let start_t = ticks_of(cti.path("TrackItem/Start")).unwrap_or(0);
    let end_t = ticks_of(cti.path("TrackItem/End")).unwrap_or(start_t);
    let subclip = c.g.follow(cti, "SubClip");
    let clip_obj = subclip.and_then(|s| c.g.follow(s, "Clip"));
    let core = clip_obj.and_then(|o| o.child("Clip"));
    let master = subclip.and_then(|s| c.g.follow(s, "MasterClip"));
    let name = subclip.and_then(|s| s.child_text("Name")).or_else(|| master.and_then(|m| m.child_text("Name"))).unwrap_or("Clip").to_string();
    let ctx = format!("{track_ctx} / {name}");
    let start = sc.clock.time(start_t).max(Time::ZERO);
    let end = sc.clock.time(end_t);
    if end <= start {
        c.r.warn("clip", &ctx, "clip has no length on the timeline; left out");
        return None;
    }
    let duration = end - start;
    let (Some(clip_obj), Some(core)) = (clip_obj, core) else {
        c.r.warn("clip", &ctx, "clip has no source; left out");
        return None;
    };
    let comps = fx::chain(&c.g, cti.path("ComponentOwner/Components"));
    let clip_masks = fx::chain(&c.g, el.child("SelectionComponents"));
    if !clip_masks.is_empty() {
        c.r.warn("mask", &ctx, format!("{} mask(s) on the clip aren't imported", clip_masks.len()));
    }
    if let Some(tag) = cti.child("TrackItem").and_then(|t| prop(t, "ESP.Tag")) {
        c.r.info("audio", &ctx, format!("Essential Sound tag '{tag}' isn't imported (its effects come across if Premiere applied any)"));
    }
    let in_t = ticks_of(core.child("InPoint")).unwrap_or(0);
    let out_t = ticks_of(core.child("OutPoint"));
    let raw_speed = core.child_text("PlaybackSpeed").and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(1.0);
    let reverse = is_true(core.child_text("PlayBackwards")) || raw_speed < 0.0;
    let rate = raw_speed.abs();
    let blend = match clip_obj.child_text("TimeInterpolationType").and_then(|s| s.parse::<u32>().ok()) {
        Some(1) => FrameBlend::Blend,
        Some(2) => FrameBlend::OpticalFlow,
        _ => FrameBlend::Nearest,
    };
    let is_adjustment = master.map(|m| is_true(m.child_text("IsAdjustmentLayer"))).unwrap_or(false);
    let source = if is_adjustment { Source::Missing } else { c.source_of(clip_obj) };
    let fit_to_frame = [Some(clip_obj), master.and_then(|m| c.master_clips(m).into_iter().next())]
        .into_iter()
        .flatten()
        .any(|o| o.child_text("ScaleToFramePolicy") == Some("1"));

    let mut speed = Speed { rate: if rate > 0.0 { rate } else { 1.0 }, reverse, remap: Vec::new(), frame_blend: blend, maintain_pitch: true };
    if rate == 0.0 {
        speed.rate = 0.0;
    }
    if let Some(remap) = c.g.follow(core, "TimeRemapping").and_then(|t| c.g.follow(t, "Keyframes")) {
        let keys = values::parse_keys(remap.child_text("Keyframes").unwrap_or(""));
        if keys.len() >= 2 {
            let secs = |t: i64| t as f64 / TICKS_PER_SECOND as f64;
            for (i, k) in keys.iter().enumerate() {
                let Some(v) = k.value.num() else { continue };
                let interp = match k.interp {
                    4 => Interp::Hold,
                    7 | 8 => Interp::EaseInOut,
                    _ => values::interp_for(&keys, i, secs),
                };
                let t = ticks_to_time(k.ticks);
                if speed.remap.last().map(|l: &RemapKey| l.t >= t).unwrap_or(false) {
                    continue;
                }
                speed.remap.push(RemapKey { t, source: Time::from_secs(v), interp });
            }
            speed.rate = 1.0;
            speed.reverse = false;
            c.r.counts.speed_changes += 1;
        }
    }

    let item_kind: ItemKind;
    let mut title_comps: Vec<&Comp> = Vec::new();
    let mut ty_still = false;
    match source {
        _ if is_adjustment => {
            if kind != TrackKind::Video {
                c.r.warn("clip", &ctx, "adjustment layer on an audio track; left out");
                return None;
            }
            item_kind = ItemKind::Adjustment;
            c.r.counts.adjustment_layers += 1;
        }
        Source::Media(m) => {
            let mi = c.p.media(m)?;
            let still = mi.info.kind == MediaKind::Image;
            ty_still = still;
            let stream = match kind {
                TrackKind::Video => {
                    if mi.info.video.is_none() {
                        c.r.warn("clip", &ctx, "video clip of a file with no picture; left out");
                        return None;
                    }
                    Stream::Video
                }
                TrackKind::Audio => match mi.info.audio.first() {
                    Some(a) => Stream::Audio { index: a.stream_index },
                    None => {
                        c.r.warn("clip", &ctx, "audio clip of a file with no sound; left out");
                        return None;
                    }
                },
            };
            let mut source_in = if still || !speed.remap.is_empty() { Time::ZERO } else { ticks_to_time(in_t - crate::project::MEDIA_ZERO) };
            if source_in < Time::ZERO {
                c.r.warn("clip", &ctx, "source in point was before the file starts; moved to the start");
                source_in = Time::ZERO;
            }
            check_span(c, &ctx, in_t, out_t, duration, &speed, still);
            if !speed.is_normal() && speed.remap.is_empty() {
                c.r.counts.speed_changes += 1;
            }
            item_kind = ItemKind::Media { media: m, source_in, speed: speed.clone(), stream };
        }
        Source::Sequence(s) => {
            c.queue_sequence(s);
            let seq = Graph::key(s).and_then(|k| c.seq_by_key.get(k)).copied()?;
            if master.map(|m| is_true(prop(m, "Source.Monitor.Multicam.Enabled"))).unwrap_or(false) {
                c.r.warn("multicam", &ctx, "multicam clip imported as a nested sequence of every angle; the angle Premiere showed isn't kept");
            }
            let source_in = if speed.remap.is_empty() { ticks_to_time(in_t).max(Time::ZERO) } else { Time::ZERO };
            check_span(c, &ctx, in_t, out_t, duration, &speed, false);
            if !speed.is_normal() && speed.remap.is_empty() {
                c.r.counts.speed_changes += 1;
            }
            item_kind = ItemKind::Nested { sequence: seq, source_in, speed: speed.clone() };
            c.r.counts.nested += 1;
        }
        Source::Synthetic(syn, media) => {
            if kind != TrackKind::Video {
                c.r.warn("generator", &ctx, format!("generated audio ({}) isn't imported", syn_name(syn)));
                return None;
            }
            match syn {
                Synthetic::Graphic => {
                    title_comps = comps.iter().filter(|x| x.match_name == "AE.ADBE Text").collect();
                    if title_comps.is_empty() {
                        c.r.warn("graphic", &ctx, "graphic with no text layer (shapes or a template) isn't imported");
                        return None;
                    }
                    item_kind = ItemKind::Adjustment; // replaced below
                }
                Synthetic::BlackVideo | Synthetic::ColorMatte | Synthetic::TransparentVideo => {
                    let color = match syn {
                        Synthetic::BlackVideo => Rgba::BLACK,
                        Synthetic::TransparentVideo => Rgba::TRANSPARENT,
                        _ => matte_color(&c.g, media).unwrap_or_else(|| {
                            c.r.warn("generator", &ctx, "color matte's color couldn't be read; set to black");
                            Rgba::BLACK
                        }),
                    };
                    let Some(mut g) = c.p.new_effect("razor.gen.solid") else {
                        c.r.warn("generator", &ctx, "Razor has no solid color generator registered");
                        return None;
                    };
                    g.params.insert("color".into(), Param::new(Value::Color(color)));
                    item_kind = ItemKind::Generator(g);
                    c.r.counts.generators += 1;
                }
                other => {
                    c.r.warn("generator", &ctx, format!("{} isn't imported", syn_name(other)));
                    return None;
                }
            }
        }
        Source::Data(_) => {
            c.r.warn("clip", &ctx, "clip of a caption or data file isn't imported");
            return None;
        }
        Source::Missing => {
            c.r.warn("clip", &ctx, "clip's source is missing from the project file; left out");
            return None;
        }
    }

    let mut item = Item {
        id: c.p.alloc(),
        name: name.clone(),
        start,
        duration,
        kind: item_kind,
        effects: Vec::new(),
        enabled: !is_true(cti.child_text("IsMuted")),
        link: None,
        group: None,
        label: Label::None,
        markers: Vec::new(),
    };
    let tm = Timing { speed: if speed.remap.is_empty() && speed.rate > 0.0 { speed.rate } else { 1.0 } };
    let mut keyed = 0;
    match kind {
        TrackKind::Video => {
            item.effects = c.p.intrinsic_effects(true, false);
            if let Some(t) = item.effect_mut("razor.transform") {
                // Premiere sizes media at its own pixel size unless "Scale to Frame Size" is on.
                let fit = if fit_to_frame { "fit" } else { "none" };
                t.params.insert("fit".into(), Param::new(Value::Choice(fit.into())));
            }
            if !title_comps.is_empty() {
                let title = build_title(c, sc, &ctx, &title_comps, &mut item);
                match title {
                    Some(t) => {
                        item.kind = ItemKind::Title(t);
                        c.r.counts.titles += 1;
                    }
                    None => return None,
                }
            }
            fx::apply_video(&c.p, &mut item, &comps, &tm, &mut c.r, &ctx, &mut keyed);
        }
        TrackKind::Audio => {
            item.effects = c.p.intrinsic_effects(false, true);
            fx::apply_audio(&mut item, &comps, &tm, &mut c.r, &ctx, &mut keyed);
        }
    }
    c.r.counts.keyframed_params += keyed;
    if keyed > 0 && (tm.speed - 1.0).abs() > 1e-9 {
        c.r.info("keyframes", &ctx, "keyframes on a speed-changed clip were placed by clip time; check their timing");
    }

    // Label: on the clip copy, compared with Premiere's default for the kind.
    let mut ty = item_type_of(c, &item);
    if ty_still {
        ty = ItemType::Still;
    }
    item.label = labels::label_for(prop(core, "asl.clip.label.name"), ty);

    // Clip markers (they live on the source, so they show on every use of it).
    let (_, pm) = crate::markers::of_owner(&c.g, core);
    if !pm.is_empty() {
        let span_end = out_t.unwrap_or(i64::MAX);
        for m in pm {
            if m.start < in_t || m.start >= span_end {
                continue;
            }
            let local = Timing { speed: tm.speed }.local(m.start - in_t);
            let local = if speed.reverse { duration - local } else { local };
            if local < Time::ZERO || local >= duration {
                continue;
            }
            let id: MarkerId = c.p.alloc();
            item.markers.push(Marker { id, time: local, duration: ticks_to_time(m.duration), name: m.name.clone(), note: m.note(), color: m.color, kind: m.razor_kind() });
            c.r.counts.markers += 1;
        }
        item.markers.sort_by_key(|m| m.time);
    }

    Some(Placed { item, key: Graph::key(el), master: master.and_then(Graph::key) })
}

/// Source span should equal timeline span times speed; say so when Premiere's numbers disagree.
fn check_span(c: &mut Ctx, ctx: &str, in_t: i64, out_t: Option<i64>, duration: Time, speed: &Speed, still: bool) {
    if still || !speed.remap.is_empty() || speed.rate == 0.0 {
        return;
    }
    let Some(out_t) = out_t else { return };
    let src = ticks_to_time(out_t - in_t);
    let expect = duration.scale(speed.rate);
    let tol = Time::from_millis(50).max(Time(expect.0 / 100));
    if (src - expect).abs() > tol {
        c.r.info("clip_span", ctx, format!("source range {:.3}s doesn't match {:.3}s on the timeline at {}x; kept the timeline length", src.secs(), duration.secs(), speed.rate));
    }
}

fn syn_name(s: Synthetic) -> String {
    match s {
        Synthetic::BlackVideo => "Black Video".into(),
        Synthetic::ColorMatte => "Color Matte".into(),
        Synthetic::BarsAndTone => "Bars and Tone".into(),
        Synthetic::TransparentVideo => "Transparent Video".into(),
        Synthetic::CountingLeader => "Universal Counting Leader".into(),
        Synthetic::Graphic => "Graphic".into(),
        Synthetic::Caption => "caption clip".into(),
        Synthetic::Other(code) => format!("generated media '{}'", Synthetic::fourcc(code)),
    }
}

/// Color Matte stores its color in `ImporterPrefs`: four bytes, blue, green, red, alpha.
fn matte_color<'a>(g: &Graph<'a>, media: El<'a>) -> Option<Rgba> {
    let b = g.blob(media.child("ImporterPrefs")?)?;
    if b.len() < 4 {
        return None;
    }
    Some(Rgba::rgb(b[2] as f32 / 255.0, b[1] as f32 / 255.0, b[0] as f32 / 255.0))
}

/// A graphic's text layers become one Razor title. Several layers are joined line by line.
fn build_title(c: &mut Ctx, sc: &SeqCtx, ctx: &str, comps: &[&Comp], item: &mut Item) -> Option<Title> {
    let mut texts = Vec::new();
    let mut first: Option<(crate::text::TextData, &Comp)> = None;
    for comp in comps {
        let src = comp.by_id(1).or_else(|| comp.by_name("Source Text"));
        match src.and_then(|p| p.blob.as_ref()).and_then(|b| crate::text::decode(b)) {
            Some(td) => {
                texts.push(td.text.clone());
                if first.is_none() {
                    first = Some((td, comp));
                }
            }
            None => {
                let label = if comp.instance.is_empty() { "a text layer".to_string() } else { format!("text layer '{}'", comp.instance) };
                c.r.warn("title", ctx, format!("{label}'s text couldn't be read"));
            }
        }
    }
    let Some((td, comp)) = first else {
        c.r.warn("title", ctx, "graphic's text couldn't be read; left out");
        return None;
    };
    if texts.len() > 1 {
        c.r.info("title", ctx, format!("{} text layers joined into one title", texts.len()));
    }
    let scale = comp.by_id(4).or_else(|| comp.by_name("Scale")).and_then(|p| p.base()).and_then(|v| v.num()).unwrap_or(100.0) / 100.0;
    let position = comp.by_id(3).or_else(|| comp.by_name("Position")).and_then(|p| p.base()).and_then(|v| v.point()).unwrap_or([0.5, 0.5]);
    let px_to_razor = 1080.0 / sc.height as f64;
    let (font, weight, italic) = font_parts(td.font.as_deref().unwrap_or("Arial"));
    let color = td.fill.map(|f| Rgba::rgb(f[0] as f32 / 255.0, f[1] as f32 / 255.0, f[2] as f32 / 255.0)).unwrap_or(Rgba::WHITE);
    let style = TextStyle {
        font,
        size: td.size * scale * px_to_razor,
        weight,
        italic,
        color,
        stroke: td.stroke.map(|(rgb, w)| (Rgba::rgb(rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0), w * px_to_razor)),
        // Premiere's shadow angle counts clockwise from straight up (135 is down and right).
        shadow: td.shadow.map(|(rgb, dist, angle, blur)| {
            let a = angle.to_radians();
            Shadow {
                color: Rgba::rgb(rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0),
                offset: [dist * a.sin() * px_to_razor, -dist * a.cos() * px_to_razor],
                blur: blur * px_to_razor,
            }
        }),
        background: None,
        tracking: 0.0,
        line_height: 1.0,
        align: match td.align {
            Some(1) => Align::Right,
            Some(2) => Align::Center,
            _ => Align::Left,
        },
        uppercase: false,
    };
    // The text layer's own opacity folds into the clip's when the clip's is untouched.
    if let Some(o) = comp.by_id(8).or_else(|| comp.by_name("Opacity")).and_then(|p| p.base()).and_then(|v| v.num()) {
        if (o - 100.0).abs() > 1e-6 {
            if let Some(op) = item.effect_mut("razor.opacity") {
                op.params.insert("opacity".into(), Param::new(Value::Float(o)));
            }
        }
    }
    let animated = comp.params.iter().any(|p| p.animated());
    if animated {
        c.r.warn("title", ctx, "text layer animation (keyframes inside the graphic) isn't imported");
    }
    Some(Title { text: texts.join("\n"), style, position, max_width: 1.0, anim_in: TextAnim::None, anim_out: TextAnim::None, anim_duration: Time::from_millis(400) })
}

/// `SFProDisplay-Bold` -> ("SF Pro Display", 700, false). Family names are split at case
/// changes, which is what most PostScript names need.
pub fn font_parts(ps: &str) -> (String, u16, bool) {
    let (fam, style) = ps.split_once('-').unwrap_or((ps, ""));
    let s = style.to_ascii_lowercase();
    let weight = if s.contains("thin") || s.contains("hairline") {
        100
    } else if s.contains("extralight") || s.contains("ultralight") {
        200
    } else if s.contains("light") {
        300
    } else if s.contains("semibold") || s.contains("demibold") {
        600
    } else if s.contains("extrabold") || s.contains("ultrabold") {
        800
    } else if s.contains("black") || s.contains("heavy") {
        900
    } else if s.contains("bold") {
        700
    } else if s.contains("medium") {
        500
    } else {
        400
    };
    let italic = s.contains("italic") || s.contains("oblique");
    let mut out = String::new();
    let ch: Vec<char> = fam.chars().collect();
    for (i, &c) in ch.iter().enumerate() {
        if i > 0 && c.is_uppercase() {
            let prev = ch[i - 1];
            let next_lower = ch.get(i + 1).map(|n| n.is_lowercase()).unwrap_or(false);
            if prev.is_lowercase() || (prev.is_uppercase() && next_lower) {
                out.push(' ');
            }
        }
        out.push(c);
    }
    let out = if fam.contains(' ') { fam.to_string() } else { out };
    (out, weight, italic)
}

fn build_transition<'a>(c: &mut Ctx<'a>, sc: &SeqCtx, kind: TrackKind, ctx: &str, t: &Track, x: El<'a>) -> Option<Transition> {
    let tti = x.child("TransitionTrackItem")?;
    let start_t = ticks_of(tti.path("TrackItem/Start")).unwrap_or(0);
    let end_t = ticks_of(tti.path("TrackItem/End")).unwrap_or(start_t);
    let align_t = ticks_of(tti.child("Alignment")).unwrap_or(0);
    let mname = tti.child_text("MatchName").unwrap_or("");
    let display = tti.child_text("DisplayName").unwrap_or(mname).to_string();
    let incoming = tti.child_text("HasIncomingClip").map(|v| v == "true").unwrap_or(true);
    let outgoing = tti.child_text("HasOutgoingClip").map(|v| v == "true").unwrap_or(true);
    let duration = sc.clock.time(end_t) - sc.clock.time(start_t);
    if duration <= Time::ZERO {
        c.r.warn("transition", ctx, format!("'{display}' has no length; left out"));
        return None;
    }
    let cut = sc.clock.time(start_t + align_t);
    // Land exactly on the nearest clip edge.
    let frame = sc.clock.frame();
    let edges: Vec<Time> = t.items.iter().flat_map(|i| [i.start, i.end()]).collect();
    let at = edges.iter().copied().min_by_key(|e| (*e - cut).abs())?;
    if (at - cut).abs() > frame {
        c.r.warn("transition", ctx, format!("'{display}' at {:.3}s isn't on a clip edge; left out", cut.secs()));
        return None;
    }
    let align = if !outgoing {
        TransitionAlign::StartAtCut
    } else if !incoming {
        TransitionAlign::EndAtCut
    } else if align_t <= 0 {
        TransitionAlign::StartAtCut
    } else if align_t >= end_t - start_t {
        TransitionAlign::EndAtCut
    } else {
        let before = ticks_to_time(align_t);
        if (before - Time(duration.0 / 2)).abs() > frame {
            c.r.info("transition", ctx, format!("'{display}' sat {:.2}s before the cut and {:.2}s after; centered on the cut", before.secs(), (duration - before).secs()));
        }
        TransitionAlign::Center
    };
    let kind_id = transition_kind(c, kind, mname, &display, ctx);
    Some(Transition { id: c.p.alloc(), kind: kind_id, at, duration, align, params: Default::default() })
}

/// Premiere transition to a Razor transition id. Uses the dip ids when the registry has them.
fn transition_kind(c: &mut Ctx, kind: TrackKind, mname: &str, display: &str, ctx: &str) -> String {
    let have = |id: &str| registry::get(id).is_some();
    if kind == TrackKind::Audio {
        if mname != "Constant Power" {
            c.r.info("transition", ctx, format!("audio transition '{display}' imported as Constant Power"));
        }
        return "razor.transition.audio_crossfade".into();
    }
    let dissolve = "razor.transition.cross_dissolve".to_string();
    // Match names changed over the years (`AE.ADBE Cross Dissolve New`, then
    // `AE.AE_Impact_Dissolve` in 2026), so the display name counts too.
    let m = format!("{} | {}", mname, display).to_ascii_lowercase().replace('_', " ");
    if m.contains("cross dissolve") || m.contains("impact dissolve") {
        return dissolve;
    }
    for (needle, id) in [("dip to black", "razor.transition.dip_to_black"), ("dip to white", "razor.transition.dip_to_white")] {
        if m.contains(needle) {
            if have(id) {
                return id.into();
            }
            c.r.warn("transition", ctx, format!("'{display}' imported as Cross Dissolve (Razor has no {id} yet)"));
            return dissolve;
        }
    }
    let similar = m.contains("dissolve") || m.contains("fade");
    if similar {
        c.r.info("transition", ctx, format!("'{display}' imported as Cross Dissolve"));
    } else {
        c.r.warn("transition", ctx, format!("'{display}' has no Razor match; imported as Cross Dissolve"));
    }
    dissolve
}

fn build_captions<'a>(c: &mut Ctx<'a>, sc: &SeqCtx, group: El<'a>) -> Vec<CaptionTrack> {
    let mut out = Vec::new();
    let tracks: Vec<El<'a>> = group.path("TrackGroup/Tracks").map(|t| t.children_named("Track").filter_map(|x| c.g.deref(x)).collect()).unwrap_or_default();
    for (i, tel) in tracks.into_iter().enumerate() {
        if tel.name() != "CaptionDataClipTrack" {
            c.r.warn("data_track", &sc.name, format!("data track '{}' isn't imported", tel.name()));
            continue;
        }
        let base = tel.child("DataClipTrack").unwrap_or(tel);
        let name = base.path("ClipTrack/Track").and_then(|t| prop(t, "MZ.TrackName")).map(str::to_string).unwrap_or_else(|| format!("Subtitles {}", i + 1));
        let refs: Vec<El<'a>> = base.path("ClipTrack/ClipItems/TrackItems").map(|l| l.children_named("TrackItem").filter_map(|x| c.g.deref(x)).collect()).unwrap_or_default();
        let mut cues: Vec<Cue> = Vec::new();
        for it in refs {
            let cti = it.path("DataClipTrackItem/ClipTrackItem").or_else(|| it.child("ClipTrackItem"));
            let Some(cti) = cti else { continue };
            let s = sc.clock.time(ticks_of(cti.path("TrackItem/Start")).unwrap_or(0)).max(Time::ZERO);
            let e = sc.clock.time(ticks_of(cti.path("TrackItem/End")).unwrap_or(0));
            let text: Vec<String> = it
                .child("BlockVector")
                .map(|bv| bv.children_named("BlockVectorItem").filter_map(|b| c.g.deref(b)).filter_map(|b| b.child("FormattedTextData").and_then(|f| c.g.blob(f))).filter_map(|p| crate::text::decode(&p)).map(|t| t.text).collect())
                .unwrap_or_default();
            if e <= s || text.is_empty() {
                c.r.warn("caption", format!("{} / {name}", sc.name), "a caption with no text or length was left out");
                continue;
            }
            cues.push(Cue { id: c.p.alloc(), start: s, end: e, text: text.join("\n"), words: Vec::new() });
        }
        cues.sort_by_key(|q| q.start);
        for i in 1..cues.len() {
            if cues[i].start < cues[i - 1].end {
                let s = cues[i].start;
                cues[i - 1].end = s;
            }
        }
        cues.retain(|q| q.end > q.start);
        c.r.counts.captions += cues.len();
        out.push(CaptionTrack {
            id: c.p.alloc(),
            name,
            language: "en".into(),
            style: TextStyle { size: 54.0, weight: 600, ..TextStyle::default() },
            look: CaptionLook::Subtitle,
            highlight: None,
            position: [0.5, 0.88],
            cues,
            burn_in: true,
            enabled: true,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_names() {
        assert_eq!(font_parts("SFProDisplay-Bold"), ("SF Pro Display".into(), 700, false));
        assert_eq!(font_parts("Montserrat-SemiBoldItalic"), ("Montserrat".into(), 600, true));
        assert_eq!(font_parts("Arial"), ("Arial".into(), 400, false));
        assert_eq!(font_parts("Source Sans Pro"), ("Source Sans Pro".into(), 400, false));
    }
}
