//! Unit tests on hand-written project fragments, one per mapping. `B` writes the smallest
//! Premiere object graph that has the shape Premiere 2024 to 2026 save (see the module docs).

use crate::report::Severity;
use crate::ticks::TICKS_PER_SECOND;
use razor_core::*;

const SEC: i64 = TICKS_PER_SECOND;
/// Ticks per frame at 29.97 and 23.976.
const F2997: i64 = 8_475_667_200;
const F23976: i64 = 10_594_584_000;
const F30: i64 = 8_467_200_000;
const VIDEO_GUID: &str = "228cda18-3625-4d2d-951e-348879e4ed93";
const AUDIO_GUID: &str = "80b8e3d5-6dca-4195-aefb-cb5f407ab009";

#[derive(Default)]
struct B {
    objs: Vec<String>,
    n: u32,
    root_items: Vec<String>,
    project_props: String,
}

/// A master clip in the bin: (master uid, video source id, audio source id).
struct Master {
    uid: String,
    vsrc: Option<String>,
    asrc: Option<String>,
}

impl B {
    fn new() -> B {
        B { n: 100, ..Default::default() }
    }
    fn id(&mut self) -> String {
        self.n += 1;
        self.n.to_string()
    }
    fn uid(&mut self) -> String {
        self.n += 1;
        format!("u-{}", self.n)
    }
    fn push(&mut self, s: String) {
        self.objs.push(s);
    }

    fn media(&mut self, path: &str, video: Option<(u32, u32, i64)>, audio: bool, dur: i64, still: bool) -> String {
        let uid = self.uid();
        let mut streams = String::new();
        if let Some((w, h, tpf)) = video {
            let vs = self.id();
            streams.push_str(&format!(r#"<VideoStream ObjectRef="{vs}"/>"#));
            let still_tag = if still { "<IsStill>true</IsStill>" } else { "" };
            self.push(format!(r#"<VideoStream ObjectID="{vs}" ClassID="v" Version="1"><FrameRate>{tpf}</FrameRate><Duration>{dur}</Duration><FrameRect>0,0,{w},{h}</FrameRect>{still_tag}</VideoStream>"#));
        }
        if audio {
            let a = self.id();
            streams.push_str(&format!(r#"<AudioStream ObjectRef="{a}"/>"#));
            self.push(format!(r#"<AudioStream ObjectID="{a}" ClassID="a" Version="1"><FrameRate>5292000</FrameRate><Duration>{dur}</Duration><AudioChannelLayout>[{{"channellabel":100}},{{"channellabel":101}}]</AudioChannelLayout></AudioStream>"#));
        }
        let title = path.rsplit('\\').next().unwrap();
        self.push(format!(
            r#"<Media ObjectUID="{uid}" ClassID="m" Version="30">{streams}<FilePath>{path}</FilePath><ImplementationID>1fa18bfa-255c-44b1-ad73-56bcd99fceaf</ImplementationID><Title>{title}</Title><ActualMediaFilePath>{path}</ActualMediaFilePath></Media>"#
        ));
        uid
    }

    /// Generated media (`code` is the four-letter code Premiere stores as the path).
    fn synthetic(&mut self, title: &str, code: u32, prefs: Option<&str>) -> String {
        let uid = self.uid();
        let vs = self.id();
        self.push(format!(r#"<VideoStream ObjectID="{vs}"><FrameRate>{F30}</FrameRate><Duration>10973491200000000</Duration><FrameRect>0,0,1920,1080</FrameRect><IsStill>true</IsStill></VideoStream>"#));
        let prefs = prefs.map(|p| format!(r#"<ImporterPrefs Encoding="base64" BinaryHash="h-{uid}">{p}</ImporterPrefs>"#)).unwrap_or_default();
        self.push(format!(
            r#"<Media ObjectUID="{uid}"><VideoStream ObjectRef="{vs}"/>{prefs}<FilePath>{code}</FilePath><ImplementationID>42008e7a-de6f-4270-96de-7e287abb9b4b</ImplementationID><Title>{title}</Title><Infinite>true</Infinite></Media>"#
        ));
        uid
    }

    fn source(&mut self, kind: &str, media: &str) -> String {
        let id = self.id();
        self.push(format!(r#"<{kind}MediaSource ObjectID="{id}"><MediaSource><Content></Content><Media ObjectURef="{media}"/></MediaSource></{kind}MediaSource>"#));
        id
    }

    /// A file in the bin (or inside `bin`), with its master clip.
    fn master(&mut self, name: &str, media: &str, video: bool, audio: bool, label: Option<u8>, markers: Option<String>, bin: Option<&mut Vec<String>>) -> Master {
        let muid = self.uid();
        let mut clips = String::new();
        let mk = markers.map(|m| format!(r#"<MarkerOwner><Markers ObjectRef="{m}"/></MarkerOwner>"#)).unwrap_or_default();
        let vsrc = video.then(|| self.source("Video", media));
        let asrc = audio.then(|| self.source("Audio", media));
        let mut i = 0;
        for (kind, src) in [("VideoClip", &vsrc), ("AudioClip", &asrc)] {
            if let Some(src) = src {
                let c = self.id();
                clips.push_str(&format!(r#"<Clip Index="{i}" ObjectRef="{c}"/>"#));
                self.push(format!(r#"<{kind} ObjectID="{c}"><Clip>{mk}<Source ObjectRef="{src}"/><ClipID>x</ClipID></Clip></{kind}>"#));
                i += 1;
            }
        }
        self.push(format!(r#"<MasterClip ObjectUID="{muid}"><Clips>{clips}</Clips><Name>{name}</Name></MasterClip>"#));
        let pi = self.uid();
        let lab = label.map(|l| format!("<Node><Properties><Column.PropertyText.Label>BE.Prefs.LabelColors.{l}</Column.PropertyText.Label></Properties></Node>")).unwrap_or_default();
        self.push(format!(r#"<ClipProjectItem ObjectUID="{pi}"><ProjectItem>{lab}<Name>{name}</Name></ProjectItem><MasterClip ObjectURef="{muid}"/></ClipProjectItem>"#));
        match bin {
            Some(b) => b.push(pi),
            None => self.root_items.push(pi),
        }
        Master { uid: muid, vsrc, asrc }
    }

    fn bin(&mut self, name: &str, items: &[String], into: Option<&mut Vec<String>>) -> String {
        let uid = self.uid();
        let list: String = items.iter().enumerate().map(|(i, x)| format!(r#"<Item Index="{i}" ObjectURef="{x}"/>"#)).collect();
        self.push(format!(r#"<BinProjectItem ObjectUID="{uid}"><ProjectItem><Name>{name}</Name></ProjectItem><ProjectItemContainer><Items>{list}</Items></ProjectItemContainer></BinProjectItem>"#));
        match into {
            Some(v) => v.push(uid.clone()),
            None => self.root_items.push(uid.clone()),
        }
        uid
    }

    /// A clip on a track. `core` goes inside the track copy's `Clip` (speed, labels).
    #[allow(clippy::too_many_arguments)]
    fn item(&mut self, audio: bool, start: i64, end: i64, master: &str, src: &str, inp: i64, out: i64, core: &str, chain: Option<String>, cti: &str) -> String {
        let (tag, clip) = if audio { ("AudioClipTrackItem", "AudioClip") } else { ("VideoClipTrackItem", "VideoClip") };
        let vc = self.id();
        self.push(format!(r#"<{clip} ObjectID="{vc}"><Clip>{core}<Source ObjectRef="{src}"/><InPoint>{inp}</InPoint><OutPoint>{out}</OutPoint></Clip></{clip}>"#));
        let sc = self.id();
        self.push(format!(r#"<SubClip ObjectID="{sc}"><Clip ObjectRef="{vc}"/><MasterClip ObjectURef="{master}"/><Name>clip</Name></SubClip>"#));
        let ti = self.id();
        let comps = chain.map(|c| format!(r#"<ComponentOwner><Components ObjectRef="{c}"/></ComponentOwner>"#)).unwrap_or_default();
        let start_el = if start == 0 { String::new() } else { format!("<Start>{start}</Start>") };
        self.push(format!(r#"<{tag} ObjectID="{ti}"><ClipTrackItem>{comps}<TrackItem>{start_el}<End>{end}</End></TrackItem><SubClip ObjectRef="{sc}"/>{cti}</ClipTrackItem></{tag}>"#));
        ti
    }

    fn param(&mut self, name: &str, pid: u32, value: &str, keys: Option<&str>) -> String {
        let id = self.id();
        let k = keys.map(|k| format!("<Keyframes>{k}</Keyframes><IsTimeVarying>true</IsTimeVarying>")).unwrap_or_default();
        self.push(format!(r#"<VideoComponentParam ObjectID="{id}"><Name>{name}</Name><ParameterID>{pid}</ParameterID><StartKeyframe>-91445760000000000,{value},0,0,0,0,0,0</StartKeyframe>{k}</VideoComponentParam>"#));
        id
    }

    fn blob_param(&mut self, name: &str, pid: u32, data: &[u8]) -> String {
        let id = self.id();
        let b = b64(data);
        self.push(format!(r#"<ArbVideoComponentParam ObjectID="{id}"><Name>{name}</Name><ParameterID>{pid}</ParameterID><StartKeyframeValue Encoding="base64" BinaryHash="bh-{id}">{b}</StartKeyframeValue></ArbVideoComponentParam>"#));
        id
    }

    fn component(&mut self, audio: bool, match_name: &str, display: &str, params: &[String]) -> String {
        let id = self.id();
        let ps: String = params.iter().enumerate().map(|(i, p)| format!(r#"<Param Index="{i}" ObjectRef="{p}"/>"#)).collect();
        if audio {
            self.push(format!(r#"<AudioFilterComponent ObjectID="{id}"><AudioComponent><Component><Params>{ps}</Params><DisplayName>{display}</DisplayName></Component></AudioComponent><FilterMatchName>{match_name}</FilterMatchName></AudioFilterComponent>"#));
        } else {
            self.push(format!(r#"<VideoFilterComponent ObjectID="{id}"><Component><Params>{ps}</Params><DisplayName>{display}</DisplayName></Component><MatchName>{match_name}</MatchName></VideoFilterComponent>"#));
        }
        id
    }

    fn chain(&mut self, audio: bool, comps: &[String]) -> String {
        let id = self.id();
        let cs: String = comps.iter().enumerate().map(|(i, c)| format!(r#"<Component Index="{i}" ObjectRef="{c}"/>"#)).collect();
        let tag = if audio { "AudioComponentChain" } else { "VideoComponentChain" };
        self.push(format!(r#"<{tag} ObjectID="{id}"><ComponentChain><Components>{cs}</Components></ComponentChain></{tag}>"#));
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn transition(&mut self, audio: bool, start: i64, end: i64, align: i64, match_name: &str, display: &str, incoming: bool, outgoing: bool) -> String {
        let id = self.id();
        let tag = if audio { "AudioTransitionTrackItem" } else { "VideoTransitionTrackItem" };
        self.push(format!(
            r#"<{tag} ObjectID="{id}"><TransitionTrackItem><TrackItem><Start>{start}</Start><End>{end}</End></TrackItem><Alignment>{align}</Alignment><DisplayName>{display}</DisplayName><MatchName>{match_name}</MatchName><HasOutgoingClip>{outgoing}</HasOutgoingClip><HasIncomingClip>{incoming}</HasIncomingClip></TransitionTrackItem></{tag}>"#
        ));
        id
    }

    fn track(&mut self, audio: bool, name: &str, items: &[String], transitions: &[String], flags: &str) -> String {
        let uid = self.uid();
        let it: String = items.iter().enumerate().map(|(i, x)| format!(r#"<TrackItem Index="{i}" ObjectRef="{x}"/>"#)).collect();
        let tr: String = transitions.iter().enumerate().map(|(i, x)| format!(r#"<TrackItem Index="{i}" ObjectRef="{x}"/>"#)).collect();
        let tag = if audio { "AudioClipTrack" } else { "VideoClipTrack" };
        self.push(format!(
            r#"<{tag} ObjectUID="{uid}"><ClipTrack><Track><Node><Properties><MZ.TrackName>{name}</MZ.TrackName></Properties></Node>{flags}</Track><ClipItems><TrackItems>{it}</TrackItems></ClipItems><TransitionItems><TrackItems>{tr}</TrackItems></TransitionItems></ClipTrack></{tag}>"#
        ));
        uid
    }

    fn markers(&mut self, blobs: &[String]) -> String {
        let id = self.id();
        let mut pairs = String::new();
        for (i, b) in blobs.iter().enumerate() {
            let m = self.id();
            self.push(format!(r#"<Marker ObjectID="{m}"><DVAMarker>{}</DVAMarker></Marker>"#, xml_escape(b)));
            pairs.push_str(&format!(r#"<Marker Index="{i}"><First>g{i}</First><Second ObjectRef="{m}"/></Marker>"#));
        }
        self.push(format!(r#"<Markers ObjectID="{id}"><Markers>{pairs}</Markers></Markers>"#));
        id
    }

    /// A sequence and its bin entry. `extra` goes inside the `Sequence` element.
    #[allow(clippy::too_many_arguments)]
    fn sequence(&mut self, name: &str, w: u32, h: u32, tpf: i64, video: &[String], audio: &[String], extra: &str) -> (String, Master) {
        let suid = self.uid();
        let vg = self.id();
        let ag = self.id();
        let vt: String = video.iter().enumerate().map(|(i, x)| format!(r#"<Track Index="{i}" ObjectURef="{x}"/>"#)).collect();
        let at: String = audio.iter().enumerate().map(|(i, x)| format!(r#"<Track Index="{i}" ObjectURef="{x}"/>"#)).collect();
        self.push(format!(r#"<VideoTrackGroup ObjectID="{vg}"><TrackGroup><Tracks>{vt}</Tracks><FrameRate>{tpf}</FrameRate></TrackGroup><FrameRect>0,0,{w},{h}</FrameRect><PixelAspectRatio>1,1</PixelAspectRatio></VideoTrackGroup>"#));
        self.push(format!(r#"<AudioTrackGroup ObjectID="{ag}"><TrackGroup><Tracks>{at}</Tracks><FrameRate>5760000</FrameRate></TrackGroup><NumAdaptiveChannels>2</NumAdaptiveChannels></AudioTrackGroup>"#));
        self.push(format!(
            r#"<Sequence ObjectUID="{suid}">{extra}<TrackGroups><TrackGroup Index="0"><First>{VIDEO_GUID}</First><Second ObjectRef="{vg}"/></TrackGroup><TrackGroup Index="1"><First>{AUDIO_GUID}</First><Second ObjectRef="{ag}"/></TrackGroup></TrackGroups><Name>{name}</Name></Sequence>"#
        ));
        // Bin entry: a master clip whose sources are the sequence.
        let vs = self.id();
        let asrc = self.id();
        self.push(format!(r#"<VideoSequenceSource ObjectID="{vs}"><SequenceSource><Sequence ObjectURef="{suid}"/></SequenceSource></VideoSequenceSource>"#));
        self.push(format!(r#"<AudioSequenceSource ObjectID="{asrc}"><SequenceSource><Sequence ObjectURef="{suid}"/></SequenceSource></AudioSequenceSource>"#));
        let vc = self.id();
        let ac = self.id();
        self.push(format!(r#"<VideoClip ObjectID="{vc}"><Clip><Source ObjectRef="{vs}"/></Clip></VideoClip>"#));
        self.push(format!(r#"<AudioClip ObjectID="{ac}"><Clip><Source ObjectRef="{asrc}"/></Clip></AudioClip>"#));
        let muid = self.uid();
        self.push(format!(r#"<MasterClip ObjectUID="{muid}"><Clips><Clip Index="0" ObjectRef="{vc}"/><Clip Index="1" ObjectRef="{ac}"/></Clips><Name>{name}</Name></MasterClip>"#));
        let pi = self.uid();
        self.push(format!(r#"<ClipProjectItem ObjectUID="{pi}"><ProjectItem><Name>{name}</Name></ProjectItem><MasterClip ObjectURef="{muid}"/></ClipProjectItem>"#));
        self.root_items.push(pi);
        (suid, Master { uid: muid, vsrc: Some(vs), asrc: Some(asrc) })
    }

    fn link(&mut self, items: &[&String]) -> String {
        let id = self.id();
        let it: String = items.iter().enumerate().map(|(i, x)| format!(r#"<TrackItem Index="{i}" ObjectRef="{x}"/>"#)).collect();
        self.push(format!(r#"<Link ObjectID="{id}"><TrackItemGroup><TrackItems>{it}</TrackItems></TrackItemGroup></Link>"#));
        format!(r#"<PersistentGroupContainer><LinkContainer><Links><Link Index="0" ObjectRef="{id}"/></Links></LinkContainer></PersistentGroupContainer>"#)
    }

    fn finish(self) -> String {
        let items: String = self.root_items.iter().enumerate().map(|(i, x)| format!(r#"<Item Index="{i}" ObjectURef="{x}"/>"#)).collect();
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" ?>
<PremiereData Version="3">
<Project ObjectRef="1"/>
<Project ObjectID="1" ClassID="62ad66dd-0dcd-42da-a660-6d8fbde94876" Version="42"><Node><Properties>{}</Properties></Node><RootProjectItem ObjectURef="root"/></Project>
<RootProjectItem ObjectUID="root"><ProjectItem><Name>Root Bin</Name></ProjectItem><ProjectItemContainer><Items>{items}</Items></ProjectItemContainer></RootProjectItem>
{}
</PremiereData>"#,
            self.project_props,
            self.objs.join("\n")
        )
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn b64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for ch in data.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= ch.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn import(xml: &str) -> (Project, crate::ImportReport) {
    let (p, r) = crate::import_xml(xml, None, false).expect("imports");
    if let Err(e) = p.validate() {
        panic!("invalid project:\n{}\n\nreport:\n{}", e.join("\n"), r.summary());
    }
    (p, r)
}

fn seq<'a>(p: &'a Project, name: &str) -> &'a Sequence {
    p.sequences.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no sequence {name}"))
}

fn has_warning(r: &crate::ImportReport, code: &str, needle: &str) -> bool {
    r.warnings.iter().any(|w| w.code == code && w.message.contains(needle))
}

/// One A/V file cut into a 29.97 sequence: the base most tests build on.
struct Basic {
    b: B,
    m: Master,
}

fn basic() -> Basic {
    let mut b = B::new();
    let media = b.media(r"C:\Footage\Game.mp4", Some((1920, 1080, F2997)), true, 600 * F2997, false);
    let m = b.master("Game.mp4", &media, true, true, None, None, None);
    Basic { b, m }
}

#[test]
fn media_bins_and_labels() {
    let mut b = B::new();
    let v = b.media(r"C:\Footage\Game.mp4", Some((3840, 2160, F2997)), true, 300 * F2997, false);
    let s = b.media(r"C:\Graphics\Logo.png", Some((512, 512, F30)), false, 10_973_491_200_000_000, true);
    let a = b.media(r"C:\Music\Song.wav", None, true, 180 * SEC, false);
    let mut inner = Vec::new();
    b.master("Game.mp4", &v, true, true, Some(6), None, Some(&mut inner));
    let sub = b.bin("Day 1", &inner, None);
    let _ = sub;
    let mut nested = Vec::new();
    b.master("Logo.png", &s, true, false, Some(3), None, Some(&mut nested)); // 3 is a still's default
    let mut outer = Vec::new();
    b.bin("Stills", &nested, Some(&mut outer));
    b.bin("Graphics", &outer, None);
    b.master("Song", &a, false, true, Some(7), None, None);
    let (p, r) = import(&b.finish());

    assert_eq!(p.bins.len(), 3);
    let day1 = p.bins.iter().find(|x| x.name == "Day 1").unwrap();
    let stills = p.bins.iter().find(|x| x.name == "Stills").unwrap();
    let graphics = p.bins.iter().find(|x| x.name == "Graphics").unwrap();
    assert_eq!(stills.parent, Some(graphics.id));
    assert_eq!(day1.parent, None);

    let game = p.media.iter().find(|m| m.name == "Game.mp4").unwrap();
    assert_eq!(game.path, r"C:\Footage\Game.mp4");
    assert_eq!(game.bin, Some(day1.id));
    assert_eq!(game.info.kind, MediaKind::Video);
    let vi = game.info.video.as_ref().unwrap();
    assert_eq!((vi.width, vi.height, vi.rate), (3840, 2160, Rate::FPS_29_97));
    assert_eq!(game.info.duration, Time::from_frames(300, Rate::FPS_29_97));
    assert_eq!(game.info.audio[0].channels, 2);
    assert_eq!(game.info.audio[0].sample_rate, 48_000);
    assert_eq!(game.label, Label::Red); // Rose
    let logo = p.media.iter().find(|m| m.name == "Logo.png").unwrap();
    assert_eq!(logo.info.kind, MediaKind::Image);
    assert_eq!(logo.info.duration, Time::MAX);
    assert_eq!(logo.bin, Some(stills.id));
    assert_eq!(logo.label, Label::None);
    let song = p.media.iter().find(|m| m.name == "Song").unwrap();
    assert_eq!(song.info.kind, MediaKind::Audio);
    assert_eq!(song.info.duration, Time::from_secs(180.0));
    assert_eq!(song.label, Label::Orange); // Mango
    assert_eq!(r.counts.media, 3);
    assert_eq!(r.counts.bins, 3);
}

#[test]
fn missing_media_is_offline_and_reported() {
    let mut b = B::new();
    let v = b.media(r"Z:\Nowhere\Gone 1.mp4", Some((1920, 1080, F30)), true, 10 * SEC, false);
    b.master("Gone 1.mp4", &v, true, true, None, None, None);
    let (p, r) = crate::import_xml(&b.finish(), None, true).unwrap();
    assert!(p.validate().is_ok());
    assert!(p.media[0].offline);
    assert_eq!(r.counts.media_offline, 1);
    assert!(has_warning(&r, "media_offline", "Gone 1.mp4"));
}

#[test]
fn sequence_settings_tracks_and_exact_times_at_29_97() {
    let Basic { mut b, m } = basic();
    let vs = m.vsrc.clone().unwrap();
    let asrc = m.asrc.clone().unwrap();
    // Frames 0 to 90 on the timeline, source frames 300 to 390; then 90 to 107 disabled.
    let v1 = b.item(false, 0, 90 * F2997, &m.uid, &vs, 300 * F2997, 390 * F2997, "", None, "");
    let v2 = b.item(false, 90 * F2997, 107 * F2997, &m.uid, &vs, 1001 * F2997, 1018 * F2997, "", None, "<IsMuted>true</IsMuted>");
    let a1 = b.item(true, 0, 90 * F2997, &m.uid, &asrc, 300 * F2997, 390 * F2997, "", None, "");
    let vt = b.track(false, "Camera", &[v1.clone(), v2], &[], "<IsLocked>true</IsLocked><IsSyncLocked>false</IsSyncLocked>");
    let vt2 = b.track(false, "Overlays", &[], &[], "<IsMuted>true</IsMuted>");
    let at = b.track(true, "Dialogue", &[a1.clone()], &[], "<IsMuted>true</IsMuted>");
    let link = b.link(&[&v1, &a1]);
    b.sequence("Main", 1920, 1080, F2997, &[vt, vt2], &[at], &link);
    let (p, r) = import(&b.finish());

    let s = seq(&p, "Main");
    assert_eq!(p.active_sequence, Some(s.id));
    assert_eq!((s.settings.width, s.settings.height, s.settings.rate), (1920, 1080, Rate::FPS_29_97));
    assert_eq!(s.settings.sample_rate, 44_100);
    assert_eq!(s.video_tracks.len(), 2);
    assert_eq!(s.audio_tracks.len(), 1);
    let cam = &s.video_tracks[0];
    assert_eq!(cam.name, "Camera");
    assert!(cam.locked && !cam.sync_lock);
    assert!(s.video_tracks[1].hidden);
    assert!(s.audio_tracks[0].muted);
    let it = &cam.items[0];
    assert_eq!(it.start, Time::ZERO);
    assert_eq!(it.duration, Time::from_frames(90, Rate::FPS_29_97));
    assert_eq!(it.source_in(), Some(Time::from_frames(300, Rate::FPS_29_97)));
    let second = &cam.items[1];
    assert_eq!(second.start, Time::from_frames(90, Rate::FPS_29_97));
    assert_eq!(second.end(), Time::from_frames(107, Rate::FPS_29_97));
    assert_eq!(second.source_in(), Some(Time::from_frames(1001, Rate::FPS_29_97)));
    assert!(!second.enabled);
    // Linked through the Link object.
    let audio = &s.audio_tracks[0].items[0];
    assert!(it.link.is_some());
    assert_eq!(it.link, audio.link);
    assert_eq!(second.link, None);
    assert!(matches!(audio.kind, ItemKind::Media { stream: Stream::Audio { index: 1 }, .. }));
    // Premiere's untouched intrinsics: native pixel size, full opacity, 0 dB.
    let t = it.effect("razor.transform").unwrap();
    assert_eq!(t.get("fit", Time::ZERO).unwrap().as_str(), "none");
    assert_eq!(it.effect("razor.opacity").unwrap().get("opacity", Time::ZERO).unwrap().f(), 100.0);
    assert_eq!(audio.effect("razor.volume").unwrap().get("level", Time::ZERO).unwrap().f(), 0.0);
    assert_eq!(r.counts.links, 1);
    assert_eq!(r.counts.items, 3);
}

#[test]
fn exact_times_at_23_976() {
    let mut b = B::new();
    let media = b.media(r"C:\Film\Reel.mov", Some((4096, 2160, F23976)), false, 100_000 * F23976, false);
    let m = b.master("Reel.mov", &media, true, false, None, None, None);
    let vs = m.vsrc.unwrap();
    let it = b.item(false, 24_000 * F23976, 24_001 * F23976, &m.uid, &vs, 1001 * F23976, 1002 * F23976, "", None, "");
    let vt = b.track(false, "V1", &[it], &[], "");
    b.sequence("Film", 4096, 2160, F23976, &[vt], &[], "");
    let (p, _) = import(&b.finish());
    let s = seq(&p, "Film");
    assert_eq!(s.settings.rate, Rate::FPS_23_976);
    let it = &s.video_tracks[0].items[0];
    assert_eq!(it.start, Time::from_frames(24_000, Rate::FPS_23_976));
    assert_eq!(it.start.0, 24_000 * 29_429_400);
    assert_eq!(it.duration, Time::from_frames(1, Rate::FPS_23_976));
    assert_eq!(it.source_in(), Some(Time::from_frames(1001, Rate::FPS_23_976)));
}

#[test]
fn inferred_links_when_premiere_saved_none() {
    let Basic { mut b, m } = basic();
    let (vs, asrc) = (m.vsrc.clone().unwrap(), m.asrc.clone().unwrap());
    let v = b.item(false, 0, 30 * F2997, &m.uid, &vs, 0, 30 * F2997, "", None, "");
    let a = b.item(true, 0, 30 * F2997, &m.uid, &asrc, 0, 30 * F2997, "", None, "");
    let a_off = b.item(true, 40 * F2997, 50 * F2997, &m.uid, &asrc, 0, 10 * F2997, "", None, "");
    let vt = b.track(false, "V1", &[v], &[], "");
    let at = b.track(true, "A1", &[a, a_off], &[], "");
    b.sequence("S", 1920, 1080, F2997, &[vt], &[at], "");
    let (p, r) = import(&b.finish());
    let s = seq(&p, "S");
    let v = &s.video_tracks[0].items[0];
    assert!(v.link.is_some());
    assert_eq!(s.audio_tracks[0].items[0].link, v.link);
    assert_eq!(s.audio_tracks[0].items[1].link, None);
    assert!(has_warning(&r, "link", "doesn't save links"));
}

#[test]
fn speed_reverse_and_frame_blend() {
    let Basic { mut b, m } = basic();
    let vs = m.vsrc.clone().unwrap();
    // 2x: 60 source frames in 30 timeline frames. Reversed half speed: 15 source frames in 30.
    let fast = b.item(false, 0, 30 * F2997, &m.uid, &vs, 100 * F2997, 160 * F2997, "<PlaybackSpeed>2.</PlaybackSpeed>", None, "");
    let slow = b.item(false, 30 * F2997, 60 * F2997, &m.uid, &vs, 200 * F2997, 215 * F2997, "<PlaybackSpeed>0.5</PlaybackSpeed><PlayBackwards>true</PlayBackwards>", None, "");
    let vt = b.track(false, "V1", &[fast, slow], &[], "");
    b.sequence("S", 1920, 1080, F2997, &[vt], &[], "");
    // Frame blending lives on the clip object beside its `Clip` (2 is optical flow).
    let xml = b.finish();
    let marker = format!("<OutPoint>{}</OutPoint></Clip></VideoClip>", 215 * F2997);
    let xml = xml.replacen(&marker, &format!("<OutPoint>{}</OutPoint></Clip><TimeInterpolationType>2</TimeInterpolationType></VideoClip>", 215 * F2997), 1);
    let (p, r) = import(&xml);
    let s = seq(&p, "S");
    let f = &s.video_tracks[0].items[0];
    let sp = f.speed().unwrap();
    assert_eq!((sp.rate, sp.reverse), (2.0, false));
    assert_eq!(f.source_span(), Time::from_frames(60, Rate::FPS_29_97));
    let sl = &s.video_tracks[0].items[1];
    let sp = sl.speed().unwrap();
    assert_eq!((sp.rate, sp.reverse), (0.5, true));
    assert_eq!(sp.frame_blend, FrameBlend::OpticalFlow);
    assert_eq!(sl.source_in(), Some(Time::from_frames(200, Rate::FPS_29_97)));
    // Reversed: the first frame shown is the last of the range.
    assert_eq!(sl.source_time(Time::ZERO), Some(Time::from_frames(215, Rate::FPS_29_97)));
    assert_eq!(r.counts.speed_changes, 2);
    assert!(!r.warnings.iter().any(|w| w.code == "clip_span"), "{}", r.summary());
}

#[test]
fn time_remapping_becomes_remap_keys() {
    let Basic { mut b, m } = basic();
    let vs = m.vsrc.clone().unwrap();
    let tp = b.id();
    b.push(format!(r#"<TimeComponentParam ObjectID="{tp}"><Keyframes>0,0.000000000000000000000000,6,0,0,0,0,0;{},2.000000000000000000000000,6,0,0,0,0,0;{},2.500000000000000000000000,6,0,0,0,0,0;</Keyframes></TimeComponentParam>"#, SEC, 3 * SEC));
    let tr = b.id();
    b.push(format!(r#"<TimeRemapping ObjectID="{tr}"><Keyframes ObjectRef="{tp}"/></TimeRemapping>"#));
    let it = b.item(false, 0, 3 * SEC, &m.uid, &vs, 0, 3 * SEC, &format!(r#"<TimeRemapping ObjectRef="{tr}"/>"#), None, "");
    let vt = b.track(false, "V1", &[it], &[], "");
    b.sequence("S", 1920, 1080, F30, &[vt], &[], "");
    let (p, _) = import(&b.finish());
    let it = &seq(&p, "S").video_tracks[0].items[0];
    let sp = it.speed().unwrap();
    assert_eq!(sp.remap.len(), 3);
    assert_eq!(sp.remap[1].t, Time::from_secs(1.0));
    assert_eq!(sp.remap[1].source, Time::from_secs(2.0));
    // 2x for the first second, then half speed.
    assert_eq!(it.source_time(Time::from_secs(0.5)), Some(Time::from_secs(1.0)));
    assert_eq!(it.source_time(Time::from_secs(2.0)), Some(Time::from_secs(2.25)));
}

#[test]
fn motion_opacity_and_keyframes() {
    let Basic { mut b, m } = basic();
    let vs = m.vsrc.clone().unwrap();
    let pos = b.param("Position", 1, "0.25:0.75", None);
    let scale = b.param("Scale", 2, "150.", Some(&format!("0,100.,0,0,0,0.16666666666666666,50,0.16666666666666666;{},150.,4,0,50,0.16666666666666666,0,0.33333333333333331;", SEC)));
    let width = b.param("Scale Width", 3, "100.", None);
    let uni = b.param("", 4, "true", None);
    let rot = b.param("Rotation", 5, "-12.5", None);
    let anchor = b.param("Anchor Point", 6, "0.5:1", None);
    let motion = b.component(false, "AE.ADBE Motion", "Motion", &[pos, scale, width, uni, rot, anchor]);
    let op = b.param("Opacity", 1, "40.", None);
    let api = b.param("Blend Mode", 2, "22", None);
    let gui = b.param("Blend Mode", 3, "10", None);
    let opacity = b.component(false, "AE.ADBE Opacity", "Opacity", &[op, api, gui]);
    let chain = b.chain(false, &[motion, opacity]);
    let it = b.item(false, 0, 60 * F2997, &m.uid, &vs, 0, 60 * F2997, "", Some(chain), "");
    let vt = b.track(false, "V1", &[it], &[], "");
    b.sequence("S", 1080, 1920, F2997, &[vt], &[], "");
    let (p, r) = import(&b.finish());
    let it = &seq(&p, "S").video_tracks[0].items[0];
    let t = it.effect("razor.transform").unwrap();
    assert_eq!(t.get("position", Time::ZERO).unwrap().as_vec2(), [0.25, 0.75]);
    assert_eq!(t.get("rotation", Time::ZERO).unwrap().f(), -12.5);
    assert_eq!(t.get("anchor", Time::ZERO).unwrap().as_vec2(), [0.5, 1.0]);
    let sc = t.param("scale").unwrap();
    assert_eq!(sc.keys.len(), 2);
    assert_eq!(sc.keys[0].t, Time::ZERO);
    assert_eq!(sc.keys[1].t, Time::from_secs(1.0));
    assert_eq!(sc.keys[0].interp, Interp::Linear);
    assert_eq!(sc.keys[1].interp, Interp::Hold);
    assert!((sc.eval(Time::from_secs(0.5)).f() - 125.0).abs() < 1e-9);
    let o = it.effect("razor.opacity").unwrap();
    assert_eq!(o.get("opacity", Time::ZERO).unwrap().f(), 40.0);
    assert_eq!(o.get("blend", Time::ZERO).unwrap().as_str(), "screen");
    assert_eq!(r.counts.keyframed_params, 1);
}

#[test]
fn non_uniform_scale_and_scale_to_frame() {
    let Basic { mut b, m } = basic();
    let vs = m.vsrc.clone().unwrap();
    let scale = b.param("Scale", 2, "80.", None);
    let width = b.param("Scale Width", 3, "120.", None);
    let uni = b.param("", 4, "false", None);
    let motion = b.component(false, "AE.ADBE Motion", "Motion", &[scale, width, uni]);
    let chain = b.chain(false, &[motion]);
    let it = b.item(false, 0, 30 * F2997, &m.uid, &vs, 0, 30 * F2997, "", Some(chain), "");
    let vt = b.track(false, "V1", &[it], &[], "");
    b.sequence("S", 1920, 1080, F2997, &[vt], &[], "");
    // Scale to Frame Size sits on the clip objects (the master's and the timeline copy).
    let xml = b.finish().replacen("</Clip></VideoClip>", "</Clip><ScaleToFramePolicy>1</ScaleToFramePolicy></VideoClip>", 2);
    let (p, _) = import(&xml);
    let it = &seq(&p, "S").video_tracks[0].items[0];
    let t = it.effect("razor.transform").unwrap();
    assert_eq!(t.get("scale", Time::ZERO).unwrap().f(), 100.0);
    assert_eq!(t.get("scale_x", Time::ZERO).unwrap().f(), 120.0);
    assert_eq!(t.get("scale_y", Time::ZERO).unwrap().f(), 80.0);
    assert_eq!(t.get("fit", Time::ZERO).unwrap().as_str(), "fit");
}

#[test]
fn volume_level_and_keyframes() {
    let Basic { mut b, m } = basic();
    let asrc = m.asrc.clone().unwrap();
    let bypass = b.param("Bypass", 1, "false", None);
    // 0.0889 is -6 dB; keys from 0 dB to -inf.
    let level = b.param("Level", 2, "0.0891250938", Some(&format!("0,0.177827941004,0,0,0,0.16666666666666666,0,0.16666666666666666;{},0.,0,0,0,0.16666666666666666,0,0.16666666666666666;", 2 * SEC)));
    let vol = b.component(true, "Internal Volume Stereo", "Volume", &[bypass, level]);
    let chain = b.chain(true, &[vol]);
    let it = b.item(true, 0, 90 * F2997, &m.uid, &asrc, 0, 90 * F2997, "", Some(chain), "");
    let static_level = b.param("Level", 2, "0.0891250938", None);
    let vol2 = b.component(true, "Internal Volume Stereo", "Volume", &[static_level]);
    let chain2 = b.chain(true, &[vol2]);
    let it2 = b.item(true, 90 * F2997, 120 * F2997, &m.uid, &asrc, 0, 30 * F2997, "", Some(chain2), "");
    let at = b.track(true, "A1", &[it, it2], &[], "");
    b.sequence("S", 1920, 1080, F2997, &[], &[at], "");
    let (p, _) = import(&b.finish());
    let items = &seq(&p, "S").audio_tracks[0].items;
    let lv = items[0].effect("razor.volume").unwrap().param("level").unwrap();
    assert_eq!(lv.keys.len(), 2);
    assert!(lv.keys[0].v.f().abs() < 1e-6);
    assert_eq!(lv.keys[1].v.f(), -96.0);
    assert_eq!(lv.keys[1].t, Time::from_secs(2.0));
    let lv2 = items[1].effect("razor.volume").unwrap().get("level", Time::ZERO).unwrap().f();
    assert!((lv2 + 6.0).abs() < 1e-6, "{lv2}");
}

#[test]
fn transitions_on_cuts_heads_and_tails() {
    let Basic { mut b, m } = basic();
    let (vs, asrc) = (m.vsrc.clone().unwrap(), m.asrc.clone().unwrap());
    let a = b.item(false, 0, 60 * F2997, &m.uid, &vs, 0, 60 * F2997, "", None, "");
    let c = b.item(false, 60 * F2997, 120 * F2997, &m.uid, &vs, 200 * F2997, 260 * F2997, "", None, "");
    // Head fade on the first clip, centered dissolve on the cut, dip to black at the tail.
    let head = b.transition(false, 0, 15 * F2997, 0, "AE.ADBE Cross Dissolve New", "Cross Dissolve", true, false);
    let cut = b.transition(false, 45 * F2997, 75 * F2997, 15 * F2997, "AE.ADBE Cross Dissolve New", "Cross Dissolve", true, true);
    // 1,011 stray ticks on the end, as Premiere writes at 29.97.
    let tail = b.transition(false, 100 * F2997 + 1011, 120 * F2997 + 1011, 20 * F2997, "AE.ADBE Dip To Black", "Dip to Black", false, true);
    let vt = b.track(false, "V1", &[a, c], &[head, cut, tail], "");
    let au = b.item(true, 0, 120 * F2997, &m.uid, &asrc, 0, 120 * F2997, "", None, "");
    let fade = b.transition(true, 100 * F2997, 120 * F2997, 20 * F2997, "Exponential Fade", "Exponential Fade", false, true);
    let at = b.track(true, "A1", &[au], &[fade], "");
    b.sequence("S", 1920, 1080, F2997, &[vt], &[at], "");
    let (p, r) = import(&b.finish());
    let s = seq(&p, "S");
    let x = &s.video_tracks[0].transitions;
    assert_eq!(x.len(), 3);
    let fr = |n: i64| Time::from_frames(n, Rate::FPS_29_97);
    assert_eq!((x[0].at, x[0].duration, x[0].align), (Time::ZERO, fr(15), TransitionAlign::StartAtCut));
    assert_eq!((x[1].at, x[1].duration, x[1].align), (fr(60), fr(30), TransitionAlign::Center));
    assert_eq!(x[1].kind, "razor.transition.cross_dissolve");
    assert_eq!((x[2].at, x[2].duration, x[2].align), (fr(120), fr(20), TransitionAlign::EndAtCut));
    if registry::get("razor.transition.dip_to_black").is_none() {
        assert_eq!(x[2].kind, "razor.transition.cross_dissolve");
        assert!(has_warning(&r, "transition", "Dip to Black"));
    }
    let ax = &s.audio_tracks[0].transitions[0];
    assert_eq!(ax.kind, "razor.transition.audio_crossfade");
    assert_eq!(ax.align, TransitionAlign::EndAtCut);
    assert!(has_warning(&r, "transition", "Exponential Fade"));
}

#[test]
fn off_center_transition_is_centered_and_reported() {
    let Basic { mut b, m } = basic();
    let vs = m.vsrc.clone().unwrap();
    let a = b.item(false, 0, 60 * F2997, &m.uid, &vs, 0, 60 * F2997, "", None, "");
    let c = b.item(false, 60 * F2997, 120 * F2997, &m.uid, &vs, 200 * F2997, 260 * F2997, "", None, "");
    let cut = b.transition(false, 50 * F2997, 80 * F2997, 10 * F2997, "AE.AE_Impact_Dissolve", "Cross Dissolve", true, true);
    let wipe = b.transition(false, 110 * F2997, 120 * F2997, 10 * F2997, "ADBE Band Wipe", "Band Wipe", false, true);
    let vt = b.track(false, "V1", &[a, c], &[cut, wipe], "");
    b.sequence("S", 1920, 1080, F2997, &[vt], &[], "");
    let (p, r) = import(&b.finish());
    let x = &seq(&p, "S").video_tracks[0].transitions;
    assert_eq!(x[0].at, Time::from_frames(60, Rate::FPS_29_97));
    assert_eq!(x[0].align, TransitionAlign::Center);
    assert_eq!(x[0].kind, "razor.transition.cross_dissolve");
    assert!(has_warning(&r, "transition", "centered on the cut"));
    assert!(r.warnings.iter().any(|w| w.code == "transition" && w.severity == Severity::Warning && w.message.contains("Band Wipe")));
}

#[test]
fn sequence_and_clip_markers() {
    let mut b = B::new();
    let media = b.media(r"C:\Music\Beat.wav", None, true, 60 * SEC, false);
    let clip_markers = b.markers(&[
        format!(r#"{{"DVAMarker":{{"mName":"drop","mStartTime":{{"ticks":{}}},"mType":"Comment","mCuePointList":[{{"mKey":"k","mValue":"{{\"color\":4294741314}}"}}]}}}}"#, 12 * SEC),
        format!(r#"{{"DVAMarker":{{"mName":"outro","mStartTime":{{"ticks":{}}},"mType":"Comment"}}}}"#, 50 * SEC),
    ]);
    let m = b.master("Beat.wav", &media, false, true, None, Some(clip_markers.clone()), None);
    let asrc = m.asrc.clone().unwrap();
    // Uses source 10 s to 30 s at timeline 5 s: the drop lands 2 s in, the outro is outside.
    // The timeline copy shares the master's marker collection, as Premiere writes it.
    let owner = format!(r#"<MarkerOwner><Markers ObjectRef="{clip_markers}"/></MarkerOwner>"#);
    let it = b.item(true, 5 * SEC, 25 * SEC, &m.uid, &asrc, 10 * SEC, 30 * SEC, &owner, None, "");
    let at = b.track(true, "Music", &[it], &[], "");
    let seq_markers = b.markers(&[
        format!(r#"{{"DVAMarker":{{"mName":"Chapter 2","mComment":"second half","mStartTime":{{"ticks":{}}},"mType":"Chapter"}}}}"#, 20 * SEC),
        format!(r#"{{"DVAMarker":{{"mName":"fix","mDuration":{{"ticks":{}}},"mStartTime":{{"ticks":{}}},"mType":"Comment","mCuePointList":[{{"mValue":"{{\"color\":4281049552}}"}}]}}}}"#, SEC, 3 * SEC),
    ]);
    let extra = format!(r#"<MarkerOwner><Markers ObjectRef="{seq_markers}"/></MarkerOwner>"#);
    b.sequence("S", 1920, 1080, F30, &[], &[at], &extra);
    // Copying a marker JSON blob with escaped quotes through XML must survive.
    let (p, r) = import(&b.finish());
    let s = seq(&p, "S");
    assert_eq!(s.markers.len(), 2);
    assert_eq!(s.markers[0].name, "fix");
    assert_eq!(s.markers[0].time, Time::from_secs(3.0));
    assert_eq!(s.markers[0].duration, Time::from_secs(1.0));
    assert_eq!(s.markers[0].color, Label::Yellow);
    assert_eq!(s.markers[1].kind, MarkerKind::Chapter);
    assert_eq!(s.markers[1].color, Label::Red);
    assert_eq!(s.markers[1].note, "second half");
    let media = &p.media[0];
    assert_eq!(media.markers.len(), 2);
    assert_eq!(media.markers[0].time, Time::from_secs(12.0));
    assert_eq!(media.markers[0].color, Label::Blue);
    let it = &s.audio_tracks[0].items[0];
    assert_eq!(it.markers.len(), 1);
    assert_eq!(it.markers[0].name, "drop");
    assert_eq!(it.markers[0].time, Time::from_secs(2.0));
    assert_eq!(r.counts.markers, 5);
}

#[test]
fn nested_sequences() {
    let Basic { mut b, m } = basic();
    let vs = m.vsrc.clone().unwrap();
    let inner_item = b.item(false, 0, 90 * F2997, &m.uid, &vs, 0, 90 * F2997, "", None, "");
    let ivt = b.track(false, "V1", &[inner_item], &[], "");
    let (_, inner) = b.sequence("Inner", 1920, 1080, F2997, &[ivt], &[], "");
    let isrc = inner.vsrc.clone().unwrap();
    let outer_item = b.item(false, 30 * F2997, 60 * F2997, &inner.uid, &isrc, 30 * F2997, 60 * F2997, "", None, "");
    let ovt = b.track(false, "V1", &[outer_item], &[], "");
    b.sequence("Outer", 1920, 1080, F2997, &[ovt], &[], "");
    let (p, r) = import(&b.finish());
    let inner = seq(&p, "Inner");
    let outer = seq(&p, "Outer");
    let it = &outer.video_tracks[0].items[0];
    match &it.kind {
        ItemKind::Nested { sequence, source_in, .. } => {
            assert_eq!(*sequence, inner.id);
            assert_eq!(*source_in, Time::from_frames(30, Rate::FPS_29_97));
        }
        k => panic!("{k:?}"),
    }
    assert!(p.contains_sequence(outer.id, inner.id));
    assert_eq!(r.counts.nested, 1);
    // Bin order is kept.
    assert_eq!(p.sequences[0].name, "Inner");
}

#[test]
fn adjustment_layer_with_blur() {
    let mut b = B::new();
    let media = b.synthetic("Adjustment Layer", 1094995532, None);
    let m = b.master("Adjustment Layer", &media, true, false, None, None, None);
    let xml_master_patch = format!(r#"<MasterClip ObjectUID="{}"><IsAdjustmentLayer>true</IsAdjustmentLayer>"#, m.uid);
    let vs = m.vsrc.clone().unwrap();
    let blur_amt = b.param("Blurriness", 1, "25.", None);
    let dims = b.param("Blur Dimensions", 2, "2", None);
    let blur = b.component(false, "AE.ADBE Gaussian Blur 2", "Gaussian Blur", &[blur_amt, dims]);
    let lum = b.component(false, "AE.ADBE Lumetri", "Lumetri Color", &[]);
    let odd = b.component(false, "AE.ADBE Turbulent Displace", "Turbulent Displace", &[]);
    let chain = b.chain(false, &[blur, lum, odd]);
    let it = b.item(false, 0, 2 * SEC, &m.uid, &vs, 0, 2 * SEC, "", Some(chain), "");
    let vt = b.track(false, "V2", &[it], &[], "");
    b.sequence("S", 1920, 1080, F30, &[vt], &[], "");
    let xml = b.finish().replace(&format!(r#"<MasterClip ObjectUID="{}">"#, m.uid), &xml_master_patch);
    let (p, r) = import(&xml);
    let it = &seq(&p, "S").video_tracks[0].items[0];
    assert!(matches!(it.kind, ItemKind::Adjustment));
    let blur = it.effect("razor.blur.gaussian").unwrap();
    assert_eq!(blur.get("radius", Time::ZERO).unwrap().f(), 25.0);
    assert_eq!(blur.get("direction", Time::ZERO).unwrap().as_str(), "horizontal");
    assert!(has_warning(&r, "effect", "Lumetri"));
    assert!(has_warning(&r, "effect", "Turbulent Displace"));
    assert_eq!(r.counts.adjustment_layers, 1);
    assert!(p.media.is_empty());
}

#[test]
fn graphics_become_titles() {
    let mut b = B::new();
    let media = b.synthetic("Graphic", 1196574294, None);
    let m = b.master("Graphic", &media, true, false, None, None, None);
    let vs = m.vsrc.clone().unwrap();
    let payload = crate::text::tests::payload("GAME DAY", "SFProDisplay-Heavy", 120.0, [255, 210, 0]);
    let src = b.blob_param("Source Text", 1, &payload);
    let pos = b.param("Position", 3, "0.5:0.2", None);
    let scale = b.param("Scale", 4, "50.", None);
    let text = b.component(false, "AE.ADBE Text", "Text", &[src, pos, scale]);
    let chain = b.chain(false, &[text]);
    let it = b.item(false, 0, 3 * SEC, &m.uid, &vs, 0, 3 * SEC, "", Some(chain), "");
    let vt = b.track(false, "Titles", &[it], &[], "");
    b.sequence("S", 1080, 1920, F30, &[vt], &[], "");
    let (p, r) = import(&b.finish());
    let it = &seq(&p, "S").video_tracks[0].items[0];
    let ItemKind::Title(t) = &it.kind else { panic!("{:?}", it.kind) };
    assert_eq!(t.text, "GAME DAY");
    assert_eq!(t.style.font, "SF Pro Display");
    assert_eq!(t.style.weight, 900);
    // 120 px at 50% in a 1920-high frame is 30 px at 1080.
    assert!((t.style.size - 120.0 * 0.5 * 1080.0 / 1920.0).abs() < 1e-9);
    assert_eq!(t.style.color.to_hex(), "#ffd200");
    assert_eq!(t.position, [0.5, 0.2]);
    assert_eq!(r.counts.titles, 1);
    assert!(p.media.is_empty(), "graphics aren't media");
}

#[test]
fn shared_blobs_resolve_by_hash() {
    // Premiere writes a payload once; later copies are empty with the same BinaryHash.
    let mut b = B::new();
    let media = b.synthetic("Graphic", 1196574294, None);
    let m = b.master("Graphic", &media, true, false, None, None, None);
    let vs = m.vsrc.clone().unwrap();
    let payload = crate::text::tests::payload("Twice", "Arial", 100.0, [255, 255, 255]);
    let first = b.blob_param("Source Text", 1, &payload);
    let hash = format!("bh-{first}");
    let second = b.id();
    b.push(format!(r#"<ArbVideoComponentParam ObjectID="{second}"><Name>Source Text</Name><ParameterID>1</ParameterID><StartKeyframeValue Encoding="base64" BinaryHash="{hash}"></StartKeyframeValue></ArbVideoComponentParam>"#));
    let t1 = b.component(false, "AE.ADBE Text", "Text", &[first]);
    let t2 = b.component(false, "AE.ADBE Text", "Text", &[second]);
    let c1 = b.chain(false, &[t1]);
    let c2 = b.chain(false, &[t2]);
    let i1 = b.item(false, 0, SEC, &m.uid, &vs, 0, SEC, "", Some(c1), "");
    let i2 = b.item(false, SEC, 2 * SEC, &m.uid, &vs, 0, SEC, "", Some(c2), "");
    let vt = b.track(false, "V1", &[i1, i2], &[], "");
    b.sequence("S", 1920, 1080, F30, &[vt], &[], "");
    let (p, _) = import(&b.finish());
    let items = &seq(&p, "S").video_tracks[0].items;
    assert_eq!(items.len(), 2);
    for it in items {
        let ItemKind::Title(t) = &it.kind else { panic!() };
        assert_eq!(t.text, "Twice");
    }
}

#[test]
fn color_mattes_and_unsupported_generators() {
    let mut b = B::new();
    // Blue, green, red, alpha bytes.
    let matte = b.synthetic("Color Matte", 1129270354, Some(&b64(&[0x20, 0x80, 0xff, 0xff])));
    let bars = b.synthetic("Bars and Tone", 1111577171, None);
    let mm = b.master("Color Matte", &matte, true, false, None, None, None);
    let mb = b.master("Bars and Tone", &bars, true, false, None, None, None);
    let (s1, s2) = (mm.vsrc.clone().unwrap(), mb.vsrc.clone().unwrap());
    let i1 = b.item(false, 0, SEC, &mm.uid, &s1, 0, SEC, "", None, "");
    let i2 = b.item(false, SEC, 2 * SEC, &mb.uid, &s2, 0, SEC, "", None, "");
    let vt = b.track(false, "V1", &[i1, i2], &[], "");
    b.sequence("S", 1920, 1080, F30, &[vt], &[], "");
    let (p, r) = import(&b.finish());
    let items = &seq(&p, "S").video_tracks[0].items;
    assert_eq!(items.len(), 1);
    let ItemKind::Generator(g) = &items[0].kind else { panic!() };
    assert_eq!(g.kind, "razor.gen.solid");
    assert_eq!(g.get("color", Time::ZERO).unwrap().as_color().to_hex(), "#ff8020");
    assert!(has_warning(&r, "generator", "Bars and Tone"));
    assert!(has_warning(&r, "bin", "generated media"));
}

#[test]
fn captions_come_across() {
    let mut b = B::new();
    let mut items = Vec::new();
    for (i, text) in ["First line", "Second line"].iter().enumerate() {
        let payload = crate::text::tests::payload(text, "Arial", 48.0, [255, 255, 255]);
        let block = b.id();
        b.push(format!(r#"<Block ObjectID="{block}"><FormattedTextData Encoding="base64" BinaryHash="cap-{block}">{}</FormattedTextData></Block>"#, b64(&payload)));
        let ti = b.id();
        let (s, e) = (i as i64 * 2 * SEC, (i as i64 * 2 + 2) * SEC);
        b.push(format!(r#"<CaptionDataClipTrackItem ObjectID="{ti}"><DataClipTrackItem><ClipTrackItem><TrackItem><Start>{s}</Start><End>{e}</End></TrackItem></ClipTrackItem></DataClipTrackItem><BlockVector><BlockVectorItem Index="0" ObjectRef="{block}"/></BlockVector></CaptionDataClipTrackItem>"#));
        items.push(ti);
    }
    let tu = b.uid();
    let it: String = items.iter().enumerate().map(|(i, x)| format!(r#"<TrackItem Index="{i}" ObjectRef="{x}"/>"#)).collect();
    b.push(format!(r#"<CaptionDataClipTrack ObjectUID="{tu}"><DataClipTrack><ClipTrack><Track><ID>1</ID></Track><ClipItems><TrackItems>{it}</TrackItems></ClipItems></ClipTrack></DataClipTrack></CaptionDataClipTrack>"#));
    let dg = b.id();
    b.push(format!(r#"<DataTrackGroup ObjectID="{dg}"><TrackGroup><Tracks><Track Index="0" ObjectURef="{tu}"/></Tracks><FrameRate>{F30}</FrameRate></TrackGroup></DataTrackGroup>"#));
    let (suid, _) = b.sequence("S", 1920, 1080, F30, &[], &[], "");
    let xml = b.finish().replace(
        &format!(r#"</TrackGroups><Name>S</Name></Sequence>"#),
        &format!(r#"<TrackGroup Index="2"><First>d8143ffe-eec4-4d2a-a909-d5f7bf094dc5</First><Second ObjectRef="{dg}"/></TrackGroup></TrackGroups><Name>S</Name></Sequence>"#),
    );
    let _ = suid;
    let (p, r) = import(&xml);
    let s = seq(&p, "S");
    assert_eq!(s.captions.len(), 1);
    let cues = &s.captions[0].cues;
    assert_eq!(cues.len(), 2);
    assert_eq!(cues[1].text, "Second line");
    assert_eq!((cues[1].start, cues[1].end), (Time::from_secs(2.0), Time::from_secs(4.0)));
    assert_eq!(r.counts.captions, 2);
}

#[test]
fn subclips() {
    let mut b = B::new();
    let media = b.media(r"C:\Footage\Long.mp4", Some((1920, 1080, F30)), true, 120 * SEC, false);
    b.master("Long.mp4", &media, true, true, None, None, None);
    // A subclip: its own master clip on the same file with boundaries on the source.
    let src = b.id();
    b.push(format!(r#"<VideoMediaSource ObjectID="{src}"><MediaSource><Content><StartBoundary>{}</StartBoundary><EndBoundary>{}</EndBoundary></Content><Media ObjectURef="{media}"/></MediaSource></VideoMediaSource>"#, 10 * SEC, 25 * SEC));
    let vc = b.id();
    b.push(format!(r#"<VideoClip ObjectID="{vc}"><Clip><Source ObjectRef="{src}"/></Clip></VideoClip>"#));
    let mu = b.uid();
    b.push(format!(r#"<MasterClip ObjectUID="{mu}"><Clips><Clip Index="0" ObjectRef="{vc}"/></Clips><Name>Best Bit</Name></MasterClip>"#));
    let pi = b.uid();
    b.push(format!(r#"<ClipProjectItem ObjectUID="{pi}"><ProjectItem><Name>Best Bit</Name></ProjectItem><MasterClip ObjectURef="{mu}"/></ClipProjectItem>"#));
    b.root_items.push(pi);
    let (p, r) = import(&b.finish());
    assert_eq!(p.media.len(), 1);
    assert_eq!(p.subclips.len(), 1);
    let sc = &p.subclips[0];
    assert_eq!(sc.name, "Best Bit");
    assert_eq!(sc.range, TimeRange::new(Time::from_secs(10.0), Time::from_secs(25.0)));
    assert_eq!(r.counts.subclips, 1);
}

#[test]
fn not_a_project_is_an_error() {
    assert!(crate::import_xml("<Other/>", None, false).is_err());
    assert!(crate::import_xml("not xml at all <", None, false).is_err());
}

#[test]
fn empty_project_gets_a_sequence() {
    let (p, r) = import(&B::new().finish());
    assert_eq!(p.sequences.len(), 1);
    assert!(p.active_sequence.is_some());
    assert!(has_warning(&r, "project", "no sequences"));
}

#[test]
fn report_groups_repeats() {
    let mut r = crate::ImportReport::default();
    r.warn("effect", "S / V1 / a", "effect 'Glow' isn't imported");
    r.warn("effect", "S / V1 / b", "effect 'Glow' isn't imported");
    r.info("transition", "S / V1", "centered");
    let g = r.grouped();
    assert_eq!(g[0].0, Severity::Warning);
    assert_eq!(g[0].3, 2);
    let s = r.summary();
    assert!(s.contains("Not imported: effect 'Glow' isn't imported (2 times)"), "{s}");
    assert!(s.contains("Changed: centered"));
}

#[test]
fn import_for_merges_into_an_existing_project() {
    let b = basic();
    let _ = &b.m;
    let xml = b.b.finish();
    let mut into = Project::new("Mine");
    let info = MediaInfo { kind: MediaKind::Image, duration: Time::MAX, video: None, audio: vec![], container: String::new(), creation_time: None, timecode: None, file_size: 0 };
    into.import_media("/x/mine.png", info, None).unwrap();
    let (p, _) = crate::import_xml_ids(&xml, None, false, into.ids().peek()).expect("imports");
    p.validate().unwrap();
    let before = into.media.len();
    let got = into.absorb_project(p, "Premiere: Basic").expect("merges");
    assert_eq!(into.media.len(), before + got.media.len());
    assert!(!got.media.is_empty());
    into.validate().unwrap();
}
