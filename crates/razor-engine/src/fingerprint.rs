//! Which file each media item plays from (original or proxy), the decode needs of a frame, and
//! content fingerprints. A fingerprint hashes everything that decides a frame's pixels: the
//! resolved `FrameGraph` plus the file each layer reads. Cache entries and render previews keep
//! the fingerprint they were made from, so an edit only invalidates frames it actually changed
//! (and undo makes old frames valid again).

use razor_core::*;
use std::collections::HashMap;
use std::sync::Arc;

/// The file a media item plays from right now.
#[derive(Clone, Debug, PartialEq)]
pub struct FileChoice {
    pub path: Arc<str>,
    pub proxy: bool,
    /// Size of the original on disk (a re-exported file with the same name changes it).
    pub file_size: u64,
    pub still: bool,
    /// One source frame, for frame blending. None for stills and audio-only files.
    pub frame_dur: Option<Time>,
    /// Upright picture size of the original.
    pub display_size: (u32, u32),
}

/// Original or proxy, per the project's `ProxyMode` and the proxy's status:
/// - `Auto` plays a proxy whose job is `Done`, otherwise the original.
/// - `Off` plays the original, except when the original is offline and a finished proxy exists
///   (a proxy beats the offline slate).
/// - `None` when there's nothing to read.
pub fn choose_file(project: &Project, media: &MediaItem) -> Option<FileChoice> {
    let proxy = media.proxy.as_ref().filter(|p| p.status == JobStatus::Done && !p.path.is_empty());
    let use_proxy = match (project.settings.proxy_mode, proxy) {
        (_, None) => false,
        (ProxyMode::Auto, Some(_)) => true,
        (ProxyMode::Off, Some(_)) => media.offline,
    };
    if !use_proxy && media.offline {
        return None;
    }
    let path: &str = if use_proxy { &proxy.unwrap().path } else { &media.path };
    let v = media.info.video.as_ref();
    Some(FileChoice {
        path: Arc::from(path),
        proxy: use_proxy,
        file_size: media.info.file_size,
        still: media.info.kind == MediaKind::Image,
        frame_dur: v.filter(|_| media.info.kind == MediaKind::Video).map(|v| v.rate.frame_duration()),
        display_size: media.info.display_size().unwrap_or((1920, 1080)),
    })
}

/// File choices for every media item at one revision. Rebuilding keeps the previous `Arc<str>`
/// when a path didn't change, so decoders keyed on the pointer keep their state.
#[derive(Default)]
pub(crate) struct Files {
    map: HashMap<MediaId, Option<FileChoice>>,
}

impl Files {
    pub fn rebuild(&mut self, project: &Project) {
        let mut next = HashMap::with_capacity(project.media.len());
        for m in &project.media {
            let mut c = choose_file(project, m);
            if let (Some(c), Some(Some(old))) = (c.as_mut(), self.map.get(&m.id)) {
                if *old.path == *c.path {
                    c.path = old.path.clone();
                }
            }
            next.insert(m.id, c);
        }
        self.map = next;
    }
    pub fn get(&self, id: MediaId) -> Option<&FileChoice> {
        self.map.get(&id).and_then(|c| c.as_ref())
    }
}

/// FNV-1a, fed straight from serde so hashing a graph allocates nothing.
pub(crate) struct Fnv(pub u64);

impl Fnv {
    pub fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
    pub fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= x as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    pub fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
}

impl std::io::Write for Fnv {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.bytes(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One decoded frame a render needs.
#[derive(Clone, Debug)]
pub(crate) struct NeedSpec {
    pub media: Option<MediaId>,
    /// Key in the `FrameSet` (the graph's time for this layer).
    pub time: Time,
    /// What to ask the decoder for.
    pub req_time: Time,
    /// None: offline, nothing to decode.
    pub path: Option<Arc<str>>,
    /// The neighbour frame for `FrameBlend::Blend`.
    pub next: bool,
}

fn visit(l: &Layer, f: &mut impl FnMut(MediaId, Time, FrameBlend)) {
    match &l.source {
        LayerSource::Media { media, time, blend, .. } => f(*media, *time, *blend),
        LayerSource::Nested { graph } => {
            for x in &graph.layers {
                visit(x, f);
            }
        }
        LayerSource::Transition { from, to, .. } => {
            if let Some(x) = from {
                visit(x, f);
            }
            if let Some(x) = to {
                visit(x, f);
            }
        }
        _ => {}
    }
}

/// Every media frame in `graph` (nested graphs and transition sides included).
pub(crate) fn for_each_media(graph: &FrameGraph, mut f: impl FnMut(MediaId, Time, FrameBlend)) {
    for l in &graph.layers {
        visit(l, &mut f);
    }
}

/// Fill `out` with the decode needs of `graph` and return its fingerprint.
pub(crate) fn graph_needs(graph: &FrameGraph, files: &Files, out: &mut Vec<NeedSpec>) -> u64 {
    out.clear();
    let mut h = Fnv::new();
    serde_json::to_writer(&mut h, graph).expect("frame graph serializes");
    for_each_media(graph, |media, time, blend| {
        if out.iter().any(|n| n.media == Some(media) && n.time == time && !n.next) {
            return;
        }
        let file = files.get(media);
        h.u64(media.0);
        h.u64(time.0 as u64);
        match file {
            Some(c) => {
                h.bytes(c.path.as_bytes());
                h.u64(c.file_size);
                h.u64(c.proxy as u64);
            }
            None => h.u64(u64::MAX),
        }
        let req_time = if file.is_some_and(|c| c.still) { Time::ZERO } else { time };
        out.push(NeedSpec { media: Some(media), time, req_time, path: file.map(|c| c.path.clone()), next: false });
        if blend == FrameBlend::Blend {
            if let Some(c) = file.filter(|c| !c.still) {
                if let Some(d) = c.frame_dur {
                    out.push(NeedSpec {
                        media: Some(media),
                        time,
                        req_time: time + d,
                        path: Some(c.path.clone()),
                        next: true,
                    });
                }
            }
        }
    });
    h.0
}

/// One media frame a sequence frame needs, for code that renders frames outside the engine
/// (export, the Ask AI `look` tool) and wants exactly what playback draws.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaNeed {
    pub media: MediaId,
    /// The `LayerSource::Media` time: the key for `FrameSet::entry`.
    pub time: Time,
    /// None when the media is offline with no finished proxy (draw the slate).
    pub file: Option<FileChoice>,
    /// Source time to decode (0 for stills, the next frame for a blend neighbour).
    pub decode_time: Time,
    /// The `FrameBlend::Blend` neighbour (goes in `FrameEntry::next`).
    pub next: bool,
}

/// Every media frame `graph` draws, with the file playback would read for it.
pub fn media_needs(project: &Project, graph: &FrameGraph) -> Vec<MediaNeed> {
    let mut files = Files::default();
    files.rebuild(project);
    let mut specs = Vec::new();
    graph_needs(graph, &files, &mut specs);
    specs
        .into_iter()
        .map(|n| {
            let media = n.media.expect("graph needs name their media");
            MediaNeed { media, time: n.time, file: files.get(media).cloned(), decode_time: n.req_time, next: n.next }
        })
        .collect()
}

/// Fingerprint of a source-monitor frame.
pub(crate) fn source_fingerprint(media: MediaId, file: Option<&FileChoice>, frame: i64) -> u64 {
    let mut h = Fnv::new();
    h.u64(media.0);
    h.u64(frame as u64);
    match file {
        Some(c) => {
            h.bytes(c.path.as_bytes());
            h.u64(c.file_size);
        }
        None => h.u64(u64::MAX),
    }
    h.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::test_project;

    #[test]
    fn proxy_choice_follows_mode_and_status() {
        let (mut p, media, _) = test_project(1);
        let m = media[0];
        p.media_mut(m).unwrap().proxy =
            Some(Proxy { path: r"F:\Proxies\a.mp4".into(), width: 540, height: 960, status: JobStatus::Running });
        let pick = |p: &Project| choose_file(p, p.media(m).unwrap()).map(|c| (c.path.to_string(), c.proxy));
        assert_eq!(pick(&p).unwrap().1, false);
        p.media_mut(m).unwrap().proxy.as_mut().unwrap().status = JobStatus::Done;
        assert_eq!(pick(&p).unwrap(), (r"F:\Proxies\a.mp4".to_string(), true));
        p.settings.proxy_mode = ProxyMode::Off;
        assert_eq!(pick(&p).unwrap().1, false);
        p.media_mut(m).unwrap().offline = true;
        assert_eq!(pick(&p).unwrap().1, true);
        p.media_mut(m).unwrap().proxy = None;
        assert_eq!(pick(&p), None);
    }

    #[test]
    fn media_needs_match_playback() {
        let (mut p, media, seq) = test_project(2);
        p.media_mut(media[1]).unwrap().offline = true;
        let g = resolve_frame(&p, seq, Time::from_secs(2.5)).unwrap();
        let n = media_needs(&p, &g);
        assert_eq!(n.len(), 1);
        assert_eq!((n[0].media, n[0].time, n[0].decode_time, n[0].file.clone()), (media[1], Time::from_secs(0.5), Time::from_secs(0.5), None));
    }

    #[test]
    fn fingerprint_sees_content_not_revision() {
        let (mut p, media, seq) = test_project(2);
        let mut files = Files::default();
        files.rebuild(&p);
        let mut needs = Vec::new();
        let t = Time::from_secs(1.0);
        let g = resolve_frame(&p, seq, t).unwrap();
        let a = graph_needs(&g, &files, &mut needs);
        assert_eq!(needs.len(), 1);
        assert_eq!(needs[0].media, Some(media[0]));
        p.revision += 5;
        let g = resolve_frame(&p, seq, t).unwrap();
        assert_eq!(graph_needs(&g, &files, &mut needs), a);
        // Proxy finishing changes the file, so the fingerprint.
        p.media_mut(media[0]).unwrap().proxy =
            Some(Proxy { path: "proxy.mp4".into(), width: 540, height: 960, status: JobStatus::Done });
        files.rebuild(&p);
        assert_ne!(graph_needs(&g, &files, &mut needs), a);
        assert_eq!(&*needs[0].path.clone().unwrap(), "proxy.mp4");
    }
}
