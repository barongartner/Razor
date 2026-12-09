//! Missing, duplicate and relinked media.
//!
//! - `missing`: media whose file isn't there (or changed size since import).
//! - `duplicates`: the same file in the bin twice, by path or by content (a copy somewhere
//!   else). Merge each group with `Project::merge_media`.
//! - `search` and `apply`: batch relink by searching folders for missing files (Premiere's
//!   Link Media, Resolve's Relink Media), scored by name, size and matching parent folders,
//!   then relinked through `Project::relink_media`, which checks each new file is long enough
//!   and has the streams the edit uses.
//!
//! All of these only read the disk. Edits (`apply`, offline flags, merges) change the project
//! and belong in a `History` transaction.

use crate::ctl::{Ctl, Progress, Result, Stage};
use crate::ff::{self, Tools};
use crate::fsops;
use crate::paths;
use razor_core::*;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingWhy {
    NotFound,
    /// The file is there but its size changed since import (replaced or re-exported).
    SizeChanged,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Missing {
    pub media: MediaId,
    pub path: String,
    pub why: MissingWhy,
}

/// Media whose file is gone, or whose size changed (when the import recorded one).
pub fn missing(p: &Project) -> Vec<Missing> {
    let mut out = Vec::new();
    for m in &p.media {
        match std::fs::metadata(&m.path) {
            Ok(meta) if meta.is_file() => {
                if m.info.file_size > 0 && meta.len() != m.info.file_size {
                    out.push(Missing { media: m.id, path: m.path.clone(), why: MissingWhy::SizeChanged });
                }
            }
            _ => out.push(Missing { media: m.id, path: m.path.clone(), why: MissingWhy::NotFound }),
        }
    }
    out
}

/// Set every media's offline flag from what's on disk (missing files go offline, files that
/// came back come online). Returns the media whose flag changed. An edit: use a transaction.
pub fn refresh_offline(p: &mut Project) -> Vec<MediaId> {
    let gone: Vec<MediaId> = missing(p).into_iter().filter(|m| m.why == MissingWhy::NotFound).map(|m| m.media).collect();
    let mut changed = Vec::new();
    for m in &mut p.media {
        let off = gone.contains(&m.id);
        if m.offline != off {
            m.offline = off;
            changed.push(m.id);
        }
    }
    changed
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DupWhy {
    /// The same path (ignoring case and slash direction).
    SamePath,
    /// Different paths, byte for byte the same file.
    SameContent,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Duplicates {
    /// The one to keep: the most used, then the first imported.
    pub keep: MediaId,
    pub others: Vec<MediaId>,
    pub why: DupWhy,
}

/// Groups of media that are the same file. Content matches are confirmed byte for byte.
pub fn duplicates(p: &Project, ctl: &mut Ctl) -> Result<Vec<Duplicates>> {
    let uses = |id: MediaId| p.media_usage(id).len() + p.subclips.iter().filter(|s| s.media == id).count();
    let pick = |ids: &[MediaId]| -> (MediaId, Vec<MediaId>) {
        let keep = *ids.iter().max_by_key(|id| (uses(**id), std::cmp::Reverse(p.media.iter().position(|m| m.id == **id)))).unwrap();
        (keep, ids.iter().copied().filter(|i| *i != keep).collect())
    };
    let mut out = Vec::new();
    let mut by_path: HashMap<String, Vec<MediaId>> = HashMap::new();
    for m in &p.media {
        by_path.entry(paths::key(&m.path)).or_default().push(m.id);
    }
    let mut firsts: Vec<(MediaId, String)> = Vec::new();
    let mut groups: Vec<&Vec<MediaId>> = by_path.values().collect();
    groups.sort_by_key(|g| p.media.iter().position(|m| m.id == g[0]));
    for g in groups {
        if g.len() > 1 {
            let (keep, others) = pick(g);
            out.push(Duplicates { keep, others, why: DupWhy::SamePath });
        }
        firsts.push((g[0], p.media(g[0]).unwrap().path.clone()));
    }
    // Same size first (cheap), then the same sampled bytes, then every byte.
    let mut by_size: HashMap<u64, Vec<(MediaId, String)>> = HashMap::new();
    for (id, path) in firsts {
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.is_file() && meta.len() > 0 {
                by_size.entry(meta.len()).or_default().push((id, path));
            }
        }
    }
    let mut sizes: Vec<_> = by_size.into_iter().filter(|(_, v)| v.len() > 1).collect();
    sizes.sort_by_key(|(s, _)| *s);
    for (_, cands) in sizes {
        let mut left = cands;
        while left.len() > 1 {
            ctl.check()?;
            let (a_id, a) = left.remove(0);
            let mut same = vec![a_id];
            let mut rest = Vec::new();
            for (b_id, b) in left {
                if fsops::quick_same(Path::new(&a), Path::new(&b)).unwrap_or(false) && fsops::full_same(Path::new(&a), Path::new(&b), ctl)? {
                    same.push(b_id);
                } else {
                    rest.push((b_id, b));
                }
            }
            if same.len() > 1 {
                let (keep, others) = pick(&same);
                out.push(Duplicates { keep, others, why: DupWhy::SameContent });
            }
            left = rest;
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct SearchOptions {
    pub folders: Vec<PathBuf>,
    /// Also match the same name with another extension (a .mov replaced by an .mp4).
    pub any_extension: bool,
    /// Folders deeper than this under a search folder are skipped.
    pub max_depth: usize,
    /// Stop after looking at this many files.
    pub max_files: usize,
}

impl SearchOptions {
    pub fn new(folders: Vec<PathBuf>) -> SearchOptions {
        SearchOptions { folders, any_extension: false, max_depth: 16, max_files: 2_000_000 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Candidate {
    pub path: String,
    pub score: i32,
    pub size_matches: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Found {
    pub media: MediaId,
    pub old_path: String,
    /// Best first.
    pub candidates: Vec<Candidate>,
    /// The candidate to use: a clear winner, else None (the person picks).
    pub pick: Option<String>,
}

/// Folders to skip: hidden, system, and the recycle bin.
fn skip_dir(name: &str) -> bool {
    name.starts_with('.') || name.starts_with('$') || name.eq_ignore_ascii_case("System Volume Information") || name.eq_ignore_ascii_case("node_modules")
}

/// Every file under the folders, by lower-case name (and by stem for `any_extension`).
fn index(o: &SearchOptions, ctl: &mut Ctl) -> Result<HashMap<String, Vec<PathBuf>>> {
    let mut idx: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut seen = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = o.folders.iter().map(|f| (f.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        ctl.check()?;
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
            if fsops::is_reparse(&meta) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if meta.is_dir() {
                if depth < o.max_depth && !skip_dir(&name) {
                    stack.push((e.path(), depth + 1));
                }
            } else if meta.is_file() {
                seen += 1;
                let key = if o.any_extension { paths::split_ext(&name).0.to_lowercase() } else { name.to_lowercase() };
                idx.entry(key).or_default().push(e.path());
                if seen % 2000 == 0 {
                    ctl.report(Progress { stage: Stage::Scan, done: seen as u64, total: 0, files_done: seen, files_total: 0, file: dir.to_string_lossy().into_owned() }, false);
                }
                if seen >= o.max_files {
                    return Ok(idx);
                }
            }
        }
    }
    Ok(idx)
}

/// How many trailing parent folder names two paths share ("Game 3\Clips\a.mov" and
/// "E:\Backup\Game 3\Clips\a.mov" share 2).
fn shared_parents(a: &str, b: &str) -> i32 {
    let pa: Vec<String> = a.replace('\\', "/").to_lowercase().split('/').rev().skip(1).map(str::to_string).collect();
    let pb: Vec<String> = b.replace('\\', "/").to_lowercase().split('/').rev().skip(1).map(str::to_string).collect();
    pa.iter().zip(&pb).take_while(|(x, y)| x == y).count() as i32
}

/// Search folders for the files of `media` (default: every missing one).
pub fn search(p: &Project, media: Option<&[MediaId]>, o: &SearchOptions, ctl: &mut Ctl) -> Result<Vec<Found>> {
    let ids: Vec<MediaId> = match media {
        Some(m) => m.to_vec(),
        None => missing(p).into_iter().map(|m| m.media).collect(),
    };
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let idx = index(o, ctl)?;
    let mut out = Vec::new();
    for id in ids {
        let Some(m) = p.media(id) else { continue };
        let name = paths::file_name(&m.path);
        let key = if o.any_extension { paths::split_ext(name).0.to_lowercase() } else { name.to_lowercase() };
        let mut cands: Vec<Candidate> = Vec::new();
        for path in idx.get(&key).into_iter().flatten() {
            let ps = path.to_string_lossy().into_owned();
            if paths::same(&ps, &m.path) {
                continue;
            }
            let size = std::fs::metadata(path).map(|x| x.len()).unwrap_or(0);
            let size_matches = m.info.file_size > 0 && size == m.info.file_size;
            let exact_name = paths::file_name(&ps).eq_ignore_ascii_case(name);
            let score = 100 + if exact_name { 20 } else { 0 } + if size_matches { 50 } else if m.info.file_size > 0 { -40 } else { 0 } + 10 * shared_parents(&m.path, &ps).min(5);
            cands.push(Candidate { path: ps, score, size_matches });
        }
        cands.sort_by(|a, b| b.score.cmp(&a.score).then(a.path.cmp(&b.path)));
        let pick = match cands.as_slice() {
            [] => None,
            [only] if only.size_matches || m.info.file_size == 0 => Some(only.path.clone()),
            [a, b, ..] if a.score > b.score && (a.size_matches || m.info.file_size == 0) => Some(a.path.clone()),
            _ => None,
        };
        out.push(Found { media: id, old_path: m.path.clone(), candidates: cands, pick });
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Relinked {
    pub media: MediaId,
    pub path: String,
    /// None when it worked; otherwise why the file was refused.
    pub error: Option<String>,
}

/// Relink every `Found` with a pick (or `choices` for ones the person picked). Each new file is
/// probed so `relink_media` can check it fits the edit. An edit: run it in a transaction.
pub fn apply(p: &mut Project, found: &[Found], choices: &HashMap<MediaId, String>, tools: Option<&Tools>) -> Vec<Relinked> {
    let mut out = Vec::new();
    for f in found {
        let Some(path) = choices.get(&f.media).cloned().or_else(|| f.pick.clone()) else { continue };
        let info = match tools {
            Some(t) => match ff::probe(t, Path::new(&path)) {
                Ok(pr) => Some(pr.info),
                Err(e) => {
                    out.push(Relinked { media: f.media, path, error: Some(e.to_string()) });
                    continue;
                }
            },
            None => None,
        };
        let r = p.relink_media(f.media, &path, info);
        out.push(Relinked { media: f.media, path, error: r.err().map(|e| e.to_string()) });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::tests::scratch;
    use std::fs;

    fn media(p: &mut Project, path: &str, size: u64) -> MediaId {
        let info = MediaInfo { kind: MediaKind::Video, duration: Time::from_secs(10.0), video: Some(VideoInfo::default()), audio: vec![], container: "mov".into(), creation_time: None, timecode: None, file_size: size };
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: path.into(),
            name: paths::split_ext(paths::file_name(path)).0.into(),
            bin: None,
            info,
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        });
        id
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "relies on Windows case-insensitive paths (an upper-cased path is the same file)")]
    fn missing_duplicates_and_relink() {
        let d = scratch("relink");
        let s = |p: PathBuf| p.to_string_lossy().into_owned();
        fs::create_dir_all(d.join("Game 3").join("Clips")).unwrap();
        fs::create_dir_all(d.join("Backup").join("Game 3").join("Clips")).unwrap();
        fs::create_dir_all(d.join("Other")).unwrap();
        let a = d.join("Game 3").join("Clips").join("Goal.mov");
        fs::write(&a, vec![1u8; 5000]).unwrap();
        let copy = d.join("Other").join("Goal Copy.mov");
        fs::write(&copy, vec![1u8; 5000]).unwrap();
        let near = d.join("Other").join("Near.mov");
        fs::write(&near, vec![1u8; 4999].into_iter().chain([2u8]).collect::<Vec<_>>()).unwrap();
        // The moved file: same name in two places; the one with the same size and folders wins.
        fs::write(d.join("Backup").join("Game 3").join("Clips").join("Save.mov"), vec![3u8; 700]).unwrap();
        fs::write(d.join("Other").join("Save.mov"), vec![3u8; 10]).unwrap();

        let mut p = Project::new("t");
        let ma = media(&mut p, &s(a.clone()), 5000);
        let ma2 = media(&mut p, &s(a.clone()).to_uppercase(), 5000);
        let mc = media(&mut p, &s(copy.clone()), 5000);
        let mn = media(&mut p, &s(near.clone()), 5000);
        let gone = media(&mut p, &s(d.join("Game 3").join("Clips").join("Save.mov")), 700);
        let changed = media(&mut p, &s(near.clone()), 1234);

        let miss = missing(&p);
        assert_eq!(miss.iter().map(|m| (m.media, m.why)).collect::<Vec<_>>(), vec![(gone, MissingWhy::NotFound), (changed, MissingWhy::SizeChanged)]);
        assert_eq!(refresh_offline(&mut p), vec![gone]);
        assert!(p.media(gone).unwrap().offline);

        let dups = duplicates(&p, &mut Ctl::quiet()).unwrap();
        assert_eq!(dups.len(), 3, "{dups:?}");
        assert_eq!((dups[0].keep, dups[0].others.clone(), dups[0].why), (ma, vec![ma2], DupWhy::SamePath));
        assert_eq!((dups[1].keep, dups[1].others.clone(), dups[1].why), (mn, vec![changed], DupWhy::SamePath));
        assert_eq!((dups[2].keep, dups[2].others.clone(), dups[2].why), (ma, vec![mc], DupWhy::SameContent));

        let found = search(&p, None, &SearchOptions::new(vec![d.join("Backup"), d.join("Other")]), &mut Ctl::quiet()).unwrap();
        let f = found.iter().find(|f| f.media == gone).unwrap();
        assert_eq!(f.candidates.len(), 2);
        assert_eq!(f.pick.as_deref(), Some(s(d.join("Backup").join("Game 3").join("Clips").join("Save.mov")).as_str()));
        let r = apply(&mut p, &found, &HashMap::new(), None);
        assert!(r.iter().any(|x| x.media == gone && x.error.is_none()));
        assert!(!p.media(gone).unwrap().offline);
        assert!(p.media(gone).unwrap().path.contains("Backup"));
        assert_eq!(shared_parents(r"C:\x\Game 3\Clips\a.mov", r"E:\b\Game 3\Clips\a.mov"), 2);
    }
}
