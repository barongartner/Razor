//! Randomized edit test. Several seeds each run hundreds of random edits (split, every trim
//! mode, slip, slide, move, insert, overwrite, ripple delete, lift, extract, nest, unnest,
//! speed, ramps, reverse, freeze, text edits, scene splits, three-point edits, replace,
//! multicam, sync, paste, transitions, track locks and targets, auditions, keywords and rated
//! ranges, roles, track folders and groups, effect presets, compare and merge) on a project
//! with real-looking media. After every edit:
//! - the project passes `Project::validate`
//! - a failed edit left the project exactly as it was
//! - undo gives back exactly the project before the edit, and redo the one after
//! - every so often, the project survives a JSON round trip unchanged
//!
//! A failure prints the seed, step and op so it can be replayed.

use razor_core::ops::*;
use razor_core::*;

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn pick<T: Copy>(&mut self, v: &[T]) -> Option<T> {
        (!v.is_empty()).then(|| v[self.below(v.len() as u64) as usize])
    }
}

fn f(n: i64) -> Time {
    Time::from_frames(n, Rate::FPS_30)
}

fn info(len: Time, video: bool, audio: u32) -> MediaInfo {
    MediaInfo {
        kind: if video { MediaKind::Video } else { MediaKind::Audio },
        duration: len,
        video: video.then(|| VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, ..Default::default() }),
        audio: (0..audio).map(|i| AudioInfo { stream_index: i + 1, sample_rate: 48_000, channels: 2, codec: "aac".into() }).collect(),
        container: "mp4".into(),
        creation_time: None,
        timecode: None,
        file_size: 1,
    }
}

struct World {
    seq: SequenceId,
    media: Vec<MediaId>,
    video_media: Vec<MediaId>,
    audio_only: MediaId,
    multicam: MulticamId,
}

fn setup() -> (Project, World) {
    let mut p = Project::new("fuzz");
    let seq = p.active_sequence.unwrap();
    let cam = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\cam.mov", info(Time::from_secs(40.0), true, 1), None).unwrap();
    let cam2 = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\cam2.mp4", info(Time::from_secs(25.0), true, 2), None).unwrap();
    let music = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\music.mp3", info(Time::from_secs(90.0), false, 1), None).unwrap();
    let logo = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\logo.png", info(Time::MAX, true, 0), None).unwrap();
    p.add_track(seq, TrackKind::Video, None).unwrap();
    p.add_track(seq, TrackKind::Audio, None).unwrap();
    let mc = p.create_multicam("Game", vec![(cam, Time::ZERO), (cam2, Time::from_secs(3.0))]).unwrap();
    let s = p.sequence(seq).unwrap();
    let (v, a): (Vec<TrackId>, Vec<TrackId>) = (s.video_tracks.iter().map(|t| t.id).collect(), s.audio_tracks.iter().map(|t| t.id).collect());
    p.add_clip(seq, cam, Some(TimeRange::new(f(0), f(300))), f(0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, cam2, Some(TimeRange::new(f(30), f(200))), f(300), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, music, None, f(0), None, Some(a[2]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, logo, None, f(60), Some(v[1]), None, PlaceMode::Overwrite).unwrap();
    p.add_text(seq, v[2], f(15), f(45), "TITLE").unwrap();
    p.add_transition(seq, v[0], f(300), "razor.transition.cross_dissolve", f(10), TransitionAlign::Center).unwrap();
    let ct = p.add_caption_track(seq, "Auto", "en").unwrap();
    let words: Vec<Word> = (0..40).map(|i| Word { start: f(i * 20), end: f(i * 20 + 12), text: format!("word{i}") }).collect();
    let tw = p.timeline_words(seq, cam, &words);
    p.set_cues_from_words(seq, ct, &tw, &CueRules::social()).unwrap();
    p.add_marker(seq, f(200), "m", MarkerKind::Standard, Label::None).unwrap();
    if let Err(e) = p.validate() {
        panic!("setup invalid: {e:?}");
    }
    let w = World { seq, media: vec![cam, cam2, music, logo], video_media: vec![cam, cam2, logo], audio_only: music, multicam: mc };
    (p, w)
}

fn items(p: &Project, seq: SequenceId) -> Vec<ItemId> {
    p.sequence(seq).map(|s| s.items().map(|i| i.id).collect()).unwrap_or_default()
}

fn tracks(p: &Project, seq: SequenceId) -> (Vec<TrackId>, Vec<TrackId>) {
    let s = p.sequence(seq).unwrap();
    (s.video_tracks.iter().map(|t| t.id).collect(), s.audio_tracks.iter().map(|t| t.id).collect())
}

fn item_at_random_time(p: &Project, seq: SequenceId, id: ItemId, r: &mut Lcg) -> Time {
    let it = p.sequence(seq).unwrap().item(id).unwrap();
    let n = it.duration.frame(Rate::FPS_30).max(1);
    (it.start + f(r.range(0, n))).round_frame(Rate::FPS_30)
}

fn norm(p: &Project) -> Project {
    let mut c = p.clone();
    c.revision = 0;
    c
}

const OPS: &[&str] = &[
    "split_at", "split_items", "trim", "slip", "slide", "move", "add_clip", "remove", "ripple_range", "nest", "unnest", "set_speed",
    "rate_stretch", "freeze", "close_gaps", "transition", "three_point", "lift_extract", "ramp", "reverse", "remove_ranges", "scenes",
    "duplicate", "insert_gap", "replace", "multicam", "switch_angle", "flatten", "title", "sync", "remap", "track_flags", "fit_to_fill",
    "append", "link_group", "captions", "audition", "keywords", "roles", "folders", "preset", "merge",
];

fn run_op(p: &mut Project, w: &World, r: &mut Lcg, op: &str) -> EditResult<()> {
    let seq = w.seq;
    let (v, a) = tracks(p, seq);
    let all_tracks: Vec<TrackId> = v.iter().chain(a.iter()).copied().collect();
    let ids = items(p, seq);
    let any_item = |r: &mut Lcg| r.pick(&ids).ok_or(EditError::Invalid("empty".into()));
    let mode = |r: &mut Lcg| if r.chance(50) { PlaceMode::Insert } else { PlaceMode::Overwrite };
    let t = |r: &mut Lcg| f(r.range(0, 1200));
    match op {
        "split_at" => {
            let tr: Vec<TrackId> = if r.chance(50) { vec![] } else { all_tracks.iter().copied().filter(|_| r.chance(50)).collect() };
            let at = t(r);
            p.split_at(seq, &tr, at).map(|_| ())
        }
        "split_items" => {
            let id = any_item(r)?;
            let at = item_at_random_time(p, seq, id, r);
            let sel = if r.chance(50) { p.expand_linked(seq, &[id]) } else { vec![id] };
            p.split_items(seq, &sel, at).map(|_| ())
        }
        "trim" => {
            let id = any_item(r)?;
            let edge = if r.chance(50) { Edge::Head } else { Edge::Tail };
            let m = [TrimMode::Normal, TrimMode::Ripple, TrimMode::Roll][r.below(3) as usize];
            p.trim(seq, id, edge, f(r.range(-90, 90)), m).map(|_| ())
        }
        "slip" => {
            let id = any_item(r)?;
            p.slip(seq, id, f(r.range(-120, 120))).map(|_| ())
        }
        "slide" => {
            let id = any_item(r)?;
            p.slide(seq, id, f(r.range(-90, 90))).map(|_| ())
        }
        "move" => {
            let id = any_item(r)?;
            let sel = if r.chance(70) { p.expand_selection(seq, &[id]) } else { vec![id] };
            let td = [-1, 0, 0, 0, 1][r.below(5) as usize];
            p.move_items(seq, &sel, f(r.range(-150, 150)), td, mode(r))
        }
        "add_clip" => {
            let m = r.pick(&w.media).unwrap();
            let s = f(r.range(0, 600));
            let range = TimeRange::new(s, s + f(r.range(5, 240)));
            let vt = r.pick(&v).filter(|_| r.chance(80));
            let at_ = r.pick(&a).filter(|_| r.chance(80));
            let at = t(r);
            let md = mode(r);
            p.add_clip(seq, m, Some(range), at, vt, at_, md).map(|_| ())
        }
        "remove" => {
            let id = any_item(r)?;
            let sel = if r.chance(60) { p.expand_linked(seq, &[id]) } else { vec![id] };
            p.remove_items(seq, &sel, r.chance(60))
        }
        "ripple_range" => {
            let s = t(r);
            let tr: Vec<TrackId> = if r.chance(60) { vec![] } else { all_tracks.iter().copied().filter(|_| r.chance(60)).collect() };
            p.ripple_delete_range(seq, TimeRange::new(s, s + f(r.range(1, 120))), &tr)
        }
        "nest" => {
            let mut sel = Vec::new();
            for _ in 0..r.range(1, 3) {
                sel.push(any_item(r)?);
            }
            p.nest_items(seq, &sel, "Nest").map(|_| ())
        }
        "unnest" => {
            let nested: Vec<ItemId> = p.sequence(seq).unwrap().items().filter(|i| matches!(i.kind, ItemKind::Nested { .. })).map(|i| i.id).collect();
            let id = r.pick(&nested).ok_or(EditError::Invalid("no nest".into()))?;
            p.unnest(seq, id).map(|_| ())
        }
        "set_speed" => {
            let id = any_item(r)?;
            let rate = [0.25, 0.5, 1.0, 1.5, 2.0, 3.0][r.below(6) as usize];
            p.set_speed(seq, id, rate, r.chance(25), r.chance(50))
        }
        "rate_stretch" => {
            let id = any_item(r)?;
            p.rate_stretch(seq, id, f(r.range(1, 300)))
        }
        "freeze" => {
            let id = any_item(r)?;
            let at = item_at_random_time(p, seq, id, r);
            p.freeze_frame(seq, id, at, f(r.range(1, 60))).map(|_| ())
        }
        "close_gaps" => {
            let tr = r.pick(&all_tracks).unwrap();
            p.close_gaps(seq, tr)
        }
        "transition" => {
            let id = any_item(r)?;
            let s = p.sequence(seq).unwrap();
            let it = s.item(id).unwrap();
            let tr = s.track_of(id).unwrap();
            let at = if r.chance(50) { it.start } else { it.end() };
            let kind = if tr.kind == TrackKind::Video { "razor.transition.cross_dissolve" } else { "razor.transition.audio_crossfade" };
            let align = [TransitionAlign::Center, TransitionAlign::StartAtCut, TransitionAlign::EndAtCut][r.below(3) as usize];
            let tid = tr.id;
            p.add_transition(seq, tid, at, kind, f(r.range(1, 30)), align).map(|_| ())
        }
        "three_point" => {
            let m = r.pick(&w.media).unwrap();
            let si = r.chance(60).then(|| f(r.range(0, 400)));
            let so = r.chance(60).then(|| f(r.range(30, 700)));
            let qi = r.chance(50).then(|| t(r));
            let qo = r.chance(50).then(|| t(r));
            p.set_marks(seq, qi, qo).ok();
            let src = SourceMarks { source: EditSource::Media(m), mark_in: si, mark_out: so, video: r.chance(80), audio: r.chance(80) };
            let four = [FourPoint::IgnoreSourceOut, FourPoint::IgnoreSourceIn, FourPoint::IgnoreSequenceOut, FourPoint::IgnoreSequenceIn, FourPoint::FitToFill][r.below(5) as usize];
            let ph = t(r);
            let md = mode(r);
            p.three_point_edit(seq, &src, ph, md, four).map(|_| ())
        }
        "lift_extract" => {
            let s = t(r);
            p.set_marks(seq, Some(s), Some(s + f(r.range(1, 150))))?;
            (if r.chance(50) { p.lift(seq) } else { p.extract(seq) }).map(|_| ())
        }
        "ramp" => {
            let id = any_item(r)?;
            let dur = p.sequence(seq).unwrap().item(id).unwrap().duration;
            let n = r.range(1, 4);
            let mut pts = Vec::new();
            let mut tt = Time::ZERO;
            for _ in 0..n {
                let ease = [Interp::Hold, Interp::Linear, Interp::EaseInOut, Interp::EaseIn][r.below(4) as usize];
                pts.push((tt, [10.0, 50.0, 100.0, 200.0, 400.0][r.below(5) as usize], ease));
                tt += Time(dur.0 / (n + 1)).max(Time(1));
            }
            p.set_speed_ramp(seq, id, &pts)
        }
        "reverse" => {
            let id = any_item(r)?;
            p.reverse_item(seq, id)
        }
        "remove_ranges" => {
            let m = r.pick(&w.media).unwrap();
            let mut ranges = Vec::new();
            for _ in 0..r.range(1, 4) {
                let s = f(r.range(0, 700));
                ranges.push(TimeRange::new(s, s + f(r.range(3, 60))));
            }
            let scope = if r.chance(50) { RippleScope::Linked } else { RippleScope::SyncLocked };
            p.remove_ranges(seq, m, &ranges, f(r.range(0, 3)), scope).map(|_| ())
        }
        "scenes" => {
            let id = any_item(r)?;
            let cuts: Vec<Time> = (0..r.range(1, 5)).map(|_| f(r.range(0, 900))).collect();
            p.split_at_source_times(seq, id, &cuts, r.chance(70)).map(|_| ())
        }
        "duplicate" => {
            let id = any_item(r)?;
            let sel = p.expand_linked(seq, &[id]);
            let at = t(r);
            let md = mode(r);
            p.duplicate_items(seq, &sel, at, md).map(|_| ())
        }
        "insert_gap" => {
            let tr: Vec<TrackId> = if r.chance(50) { vec![] } else { all_tracks.iter().copied().filter(|_| r.chance(50)).collect() };
            let at = t(r);
            p.insert_gap(seq, at, f(r.range(1, 90)), &tr)
        }
        "replace" => {
            let id = any_item(r)?;
            let m = r.pick(&w.media).unwrap();
            let src = SourceMarks::new(EditSource::Media(m)).marks(r.chance(50).then(|| f(r.range(0, 300))), None);
            p.replace_edit(seq, id, &src, r.chance(60)).map(|_| ())
        }
        "multicam" => {
            let vt = r.pick(&v);
            let at_ = r.pick(&a).filter(|_| r.chance(70));
            let s = f(r.range(0, 500));
            let range = TimeRange::new(s, s + f(r.range(10, 300)));
            let at = t(r);
            let md = mode(r);
            p.add_multicam_clip(seq, w.multicam, Some(range), at, vt, at_, r.below(2) as u32, None, md).map(|_| ())
        }
        "switch_angle" => {
            let mcs: Vec<ItemId> = p.sequence(seq).unwrap().items().filter(|i| matches!(i.kind, ItemKind::Multicam { .. })).map(|i| i.id).collect();
            let id = r.pick(&mcs).ok_or(EditError::Invalid("no multicam".into()))?;
            let at = item_at_random_time(p, seq, id, r);
            p.switch_angle_at(seq, id, at, r.below(2) as u32, r.chance(50)).map(|_| ())
        }
        "flatten" => p.flatten_multicam(seq, &[]).map(|_| ()),
        "title" => {
            let tr = r.pick(&v).unwrap();
            let s = t(r);
            if r.chance(50) {
                p.add_text(seq, tr, s, f(r.range(5, 120)), "Hello").map(|_| ())
            } else {
                p.add_color_matte(seq, tr, s, f(r.range(5, 120)), Rgba::rgb(0.2, 0.4, 0.9)).map(|_| ())
            }
        }
        "sync" => {
            let vids: Vec<ItemId> = p
                .sequence(seq)
                .unwrap()
                .video_tracks
                .iter()
                .flat_map(|t| t.items.iter())
                .filter(|i| matches!(i.kind, ItemKind::Media { stream: Stream::Video, .. }))
                .map(|i| i.id)
                .collect();
            let id = r.pick(&vids).ok_or(EditError::Invalid("no video".into()))?;
            let off = f(r.range(-300, 300));
            if r.chance(50) {
                p.add_synced_audio(seq, id, w.audio_only, off, r.pick(&a), r.chance(50)).map(|_| ())
            } else {
                p.replace_audio(seq, id, w.audio_only, off).map(|_| ())
            }
        }
        "remap" => {
            let id = any_item(r)?;
            let at = item_at_random_time(p, seq, id, r);
            let local = at - p.sequence(seq).unwrap().item(id).unwrap().start;
            let k = p.add_remap_key(seq, id, local)?;
            if r.chance(60) {
                let seg = if k > 0 && r.chance(50) { k - 1 } else { k };
                p.set_remap_segment_speed(seq, id, seg, [25.0, 50.0, 200.0][r.below(3) as usize], r.chance(50))?;
            }
            Ok(())
        }
        "track_flags" => {
            let tr = r.pick(&all_tracks).unwrap();
            let (lock, target, sync) = (r.chance(15), r.chance(40), r.chance(85));
            p.update_track(seq, tr, |t| {
                t.locked = lock;
                t.target = target;
                t.sync_lock = sync;
            })
        }
        "fit_to_fill" => {
            let m = r.pick(&w.video_media).unwrap();
            let s = t(r);
            p.set_marks(seq, Some(s), Some(s + f(r.range(5, 120))))?;
            let si = f(r.range(0, 300));
            let src = SourceMarks::new(EditSource::Media(m)).marks(Some(si), Some(si + f(r.range(5, 200))));
            p.fit_to_fill_edit(seq, &src).map(|_| ())
        }
        "append" => {
            let m = r.pick(&w.media).unwrap();
            let si = f(r.range(0, 300));
            p.append_edit(seq, &SourceMarks::new(EditSource::Media(m)).marks(Some(si), Some(si + f(r.range(5, 60))))).map(|_| ())
        }
        "link_group" => {
            let x = any_item(r)?;
            let y = any_item(r)?;
            match r.below(3) {
                0 => p.link_items(seq, &[x, y]).map(|_| ()),
                1 => p.group_items(seq, &[x, y]).map(|_| ()),
                _ => p.paste_attributes(seq, x, &[y]),
            }
        }
        "captions" => {
            let s = p.sequence(seq).unwrap();
            let Some(ct) = s.captions.first().map(|c| c.id) else { return Err(EditError::Invalid("no captions".into())) };
            let cues: Vec<CueId> = s.captions[0].cues.iter().map(|q| q.id).collect();
            let q = r.pick(&cues).ok_or(EditError::Invalid("no cues".into()))?;
            match r.below(3) {
                0 => p.shift_cues(seq, ct, &[q], f(r.range(-30, 30))).map(|_| ()),
                1 => p.merge_cues(seq, ct, q).map(|_| ()),
                _ => {
                    let c = p.sequence(seq).unwrap().captions[0].cues.iter().find(|c| c.id == q).unwrap().clone();
                    p.split_cue(seq, ct, q, c.start + Time((c.end - c.start).0 / 2)).map(|_| ())
                }
            }
        }
        "audition" => {
            let id = any_item(r)?;
            match r.below(6) {
                0 => {
                    let m = r.pick(&w.media).unwrap();
                    let st = f(r.range(0, 300));
                    let range = r.chance(50).then(|| TimeRange::at(st, f(r.range(10, 200))));
                    p.add_audition_take_from_media(seq, id, m, range).map(|_| ())
                }
                1 => {
                    let other = any_item(r)?;
                    let remove = r.chance(50);
                    p.add_audition_take_from_item(seq, id, other, remove).map(|_| ())
                }
                2 => p.duplicate_audition_take(seq, id).map(|_| ()),
                3 => {
                    let takes = p.audition_takes(seq, id)?;
                    let tk = takes[r.below(takes.len() as u64) as usize].id;
                    if r.chance(30) { p.remove_audition_take(seq, id, tk) } else { p.switch_audition_take(seq, id, tk) }
                }
                4 => {
                    let fwd = r.chance(50);
                    p.cycle_audition_take(seq, id, fwd).map(|_| ())
                }
                _ => p.finalize_audition(seq, id),
            }
        }
        "keywords" => {
            let m = r.pick(&w.media).unwrap();
            let st = f(r.range(0, 900));
            let range = r.chance(70).then(|| TimeRange::at(st, f(r.range(1, 300))));
            let kw = ["Crowd", "goal", "Night", "fans"][r.below(4) as usize];
            match r.below(5) {
                0 | 1 => p.add_keyword(m, range, kw).map(|_| ()),
                2 => p.remove_keyword(m, range, kw).map(|_| ()),
                3 => {
                    let rating = [Rating::Favorite, Rating::Reject, Rating::None][r.below(3) as usize];
                    p.rate_range(m, range, rating).map(|_| ())
                }
                _ => {
                    let to = ["Crowd", "Fans", "Stadium"][r.below(3) as usize];
                    p.rename_keyword(kw, to)
                }
            }
        }
        "roles" => {
            let roles = [AudioRole::dialogue(), AudioRole::music().sub("Score"), AudioRole::effects(), AudioRole::custom("Foley").sub("Steps"), AudioRole::dialogue().sub("Host")];
            let role = r.chance(85).then(|| roles[r.below(roles.len() as u64) as usize].clone());
            match r.below(4) {
                0 => {
                    let tr = r.pick(&a).unwrap();
                    p.set_track_role(seq, tr, role)
                }
                1 | 2 => {
                    let id = any_item(r)?;
                    p.set_items_role(seq, &[id], role)
                }
                _ => {
                    let gone = roles[r.below(roles.len() as u64) as usize].clone();
                    p.remove_audio_role(&gone)
                }
            }
        }
        "folders" => {
            let s = p.sequence(seq).unwrap();
            let folders: Vec<FolderId> = s.track_folders.iter().map(|f| f.id).collect();
            match r.below(6) {
                0 | 1 => {
                    let pick: Vec<TrackId> = all_tracks.iter().copied().filter(|_| r.chance(40)).collect();
                    let group = r.chance(40);
                    let parent = if group { None } else { r.pick(&folders).filter(|_| r.chance(40)) };
                    let kind = if group { TrackFolderKind::Group } else { TrackFolderKind::Folder };
                    p.add_track_folder(seq, "F", kind, &pick, parent).map(|_| ())
                }
                2 => {
                    let fo = r.pick(&folders).ok_or(EditError::Invalid("no folders".into()))?;
                    let flag = [TrackFlag::Mute, TrackFlag::Solo, TrackFlag::Lock][r.below(3) as usize];
                    let on = r.chance(30);
                    p.set_folder_flag(seq, fo, flag, on).map(|_| ())
                }
                3 => {
                    let tr = r.pick(&all_tracks).unwrap();
                    let flag = [TrackFlag::Mute, TrackFlag::Solo, TrackFlag::Lock][r.below(3) as usize];
                    let on = r.chance(30);
                    p.set_track_flag(seq, tr, flag, on).map(|_| ())
                }
                4 => {
                    let fo = r.pick(&folders).ok_or(EditError::Invalid("no folders".into()))?;
                    let c = r.chance(50);
                    p.set_track_folder_collapsed(seq, fo, c)
                }
                _ => {
                    let fo = r.pick(&folders).ok_or(EditError::Invalid("no folders".into()))?;
                    p.remove_track_folder(seq, fo)
                }
            }
        }
        "preset" => {
            let id = any_item(r)?;
            let all = r.chance(80);
            let pr = p.save_effect_preset(seq, id, "Look", None, all)?;
            let s = p.sequence(seq).unwrap();
            let kind = s.track_of(id).unwrap().kind;
            let same: Vec<ItemId> = s.tracks().filter(|t| t.kind == kind).flat_map(|t| t.items.iter().map(|i| i.id)).collect();
            let targets: Vec<ItemId> = same.into_iter().filter(|_| r.chance(15)).collect();
            let mode = if r.chance(50) { PresetApply::Append } else { PresetApply::Replace };
            let fit = [KeyframeFit::AnchorIn, KeyframeFit::AnchorOut, KeyframeFit::Scale][r.below(3) as usize];
            p.apply_effect_preset(seq, &targets, pr, mode, fit).map(|_| ())
        }
        "merge" => {
            let b = p.duplicate_sequence(seq, Some("B"))?;
            let bids = items(p, b);
            for _ in 0..r.range(1, 3) {
                let Some(x) = r.pick(&bids) else { break };
                let Some(it) = p.sequence(b).unwrap().item(x).cloned() else { continue };
                let _ = match r.below(3) {
                    0 => p.remove_items(b, &[x], false),
                    1 => p.split_items(b, &[x], it.start + Time(it.duration.0 / 2)).map(|_| ()),
                    _ => p.rename_item(b, x, "changed"),
                };
            }
            let d = p.compare_sequences(seq, b)?;
            let pick: Vec<usize> = (0..d.changes.len()).filter(|_| r.chance(60)).collect();
            p.merge_sequence_changes(&d, &pick)?;
            p.remove_sequence(b)
        }
        other => panic!("unknown op {other}"),
    }
}

fn run_seed(seed: u64, steps: usize, tally: &mut std::collections::BTreeMap<&'static str, (usize, usize)>) -> (usize, usize) {
    let (mut p, w) = setup();
    let mut h = History::default();
    let mut r = Lcg(seed);
    let (mut ok, mut refused) = (0, 0);
    for step in 0..steps {
        // Keep the timeline from growing without bound: past 120 clips, mostly delete.
        let n = items(&p, w.seq).len();
        let op = if n > 120 && r.chance(70) { if r.chance(50) { "remove" } else { "ripple_range" } } else { OPS[r.below(OPS.len() as u64) as usize] };
        let before = p.clone();
        let res = h.apply(op, &mut p, |p| run_op(p, &w, &mut r, op));
        if let Err(errs) = p.validate() {
            panic!("seed {seed} step {step} op {op} ({res:?}) broke the project:\n{}", errs.join("\n"));
        }
        let changed = norm(&p) != norm(&before);
        let e = tally.entry(op).or_default();
        match &res {
            Ok(_) => {
                ok += 1;
                e.0 += 1;
            }
            Err(_) => {
                refused += 1;
                e.1 += 1;
                assert!(!changed, "seed {seed} step {step} op {op}: failed ({res:?}) but changed the project");
            }
        }
        if changed {
            let after = p.clone();
            assert!(h.undo(&mut p), "seed {seed} step {step} op {op}: nothing to undo");
            assert!(norm(&p) == norm(&before), "seed {seed} step {step} op {op}: undo didn't restore the project");
            assert!(h.redo(&mut p), "seed {seed} step {step} op {op}: nothing to redo");
            assert!(norm(&p) == norm(&after), "seed {seed} step {step} op {op}: redo didn't restore the edit");
        }
        if step % 50 == 0 {
            let json = p.to_json();
            let back = Project::from_json(&json).expect("project parses");
            if back != p {
                let again = back.to_json();
                let diff = json.lines().zip(again.lines()).enumerate().find(|(_, (a, b))| a != b);
                panic!("seed {seed} step {step}: JSON round trip changed the project; first difference: {diff:?}");
            }
        }
    }
    (ok, refused)
}

#[test]
fn random_edits_keep_the_project_valid() {
    let mut total = (0, 0);
    let mut tally = std::collections::BTreeMap::new();
    for seed in [1u64, 7, 42, 2026, 31337] {
        let (ok, refused) = run_seed(seed, 400, &mut tally);
        total.0 += ok;
        total.1 += refused;
    }
    eprintln!("fuzz: {} edits applied, {} refused", total.0, total.1);
    for (op, (ok, no)) in &tally {
        eprintln!("  {op:<14} {ok:>4} applied {no:>4} refused");
    }
    // The ops really ran: most succeed, and every kind of edit went through at least once.
    assert!(total.0 > 800, "only {} of 2000 edits went through", total.0);
    for op in OPS {
        assert!(tally.get(op).map(|t| t.0).unwrap_or(0) > 0, "{op} never went through");
    }
}
