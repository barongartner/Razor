//! Track folders and track groups (Fairlight folder tracks and link groups).
//!
//! - A folder holds tracks and other folders, collapses in the track list, and its mute, solo
//!   and lock switches act on everything inside it.
//! - A group is a flat set of tracks whose mute, solo and lock switches move together: flip one
//!   with `set_track_flag` and the rest follow.
//!
//! A track sits in at most one folder and at most one group. The switches are written through
//! to the tracks themselves, so the renderer and the audio engine read plain `Track` flags and
//! never need to know about folders.

use super::common::*;
use crate::ids::*;
use crate::project::{IdCounter, Project};
use crate::sequence::*;
use crate::validate::Check;
use crate::EditResult;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackFolderKind {
    /// Nests, collapses, and passes its switches down to everything inside.
    #[default]
    Folder,
    /// Flat; its members share their switches.
    Group,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackFlag {
    Mute,
    Solo,
    Lock,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackFolder {
    pub id: FolderId,
    pub name: String,
    #[serde(default)]
    pub kind: TrackFolderKind,
    /// Tracks directly inside (video or audio, any mix).
    pub tracks: Vec<TrackId>,
    /// Folders only: the folder this one sits in.
    #[serde(default)]
    pub parent: Option<FolderId>,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub locked: bool,
}

/// A row of the track list: a folder header or a track, with its nesting depth.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum TrackRow {
    Folder { id: FolderId, depth: usize },
    Track { id: TrackId, depth: usize },
}

fn set_flag(t: &mut Track, flag: TrackFlag, on: bool) {
    match flag {
        TrackFlag::Mute => t.muted = on,
        TrackFlag::Solo => t.solo = on,
        TrackFlag::Lock => t.locked = on,
    }
}

impl TrackFolder {
    fn set_flag(&mut self, flag: TrackFlag, on: bool) {
        match flag {
            TrackFlag::Mute => self.muted = on,
            TrackFlag::Solo => self.solo = on,
            TrackFlag::Lock => self.locked = on,
        }
    }
}

impl Sequence {
    pub fn track_folder(&self, id: FolderId) -> Option<&TrackFolder> {
        self.track_folders.iter().find(|f| f.id == id)
    }

    /// The folder (not group) a track sits directly in.
    pub fn folder_of_track(&self, track: TrackId) -> Option<FolderId> {
        self.track_folders.iter().find(|f| f.kind == TrackFolderKind::Folder && f.tracks.contains(&track)).map(|f| f.id)
    }

    /// The group a track belongs to.
    pub fn group_of_track(&self, track: TrackId) -> Option<FolderId> {
        self.track_folders.iter().find(|f| f.kind == TrackFolderKind::Group && f.tracks.contains(&track)).map(|f| f.id)
    }

    /// Folders inside `id`, at any depth (not `id` itself).
    fn subfolders(&self, id: FolderId) -> Vec<FolderId> {
        let mut out = Vec::new();
        let mut stack = vec![id];
        while let Some(f) = stack.pop() {
            for c in self.track_folders.iter().filter(|c| c.parent == Some(f)) {
                if c.id != id && !out.contains(&c.id) {
                    out.push(c.id);
                    stack.push(c.id);
                }
            }
        }
        out
    }

    /// Every track inside a folder or group (folders: at any depth), in track-list order.
    pub fn folder_tracks(&self, id: FolderId) -> Vec<TrackId> {
        let mut set: Vec<FolderId> = vec![id];
        if self.track_folder(id).map(|f| f.kind == TrackFolderKind::Folder).unwrap_or(false) {
            set.extend(self.subfolders(id));
        }
        let inside: Vec<TrackId> = self.track_folders.iter().filter(|f| set.contains(&f.id)).flat_map(|f| f.tracks.iter().copied()).collect();
        self.tracks().map(|t| t.id).filter(|t| inside.contains(t)).collect()
    }

    /// True when a folder holding the track (at any depth) is collapsed.
    pub fn track_hidden_by_folder(&self, track: TrackId) -> bool {
        let mut cur = self.folder_of_track(track);
        let mut steps = 0;
        while let Some(f) = cur.and_then(|id| self.track_folder(id)) {
            if f.collapsed {
                return true;
            }
            steps += 1;
            if steps > self.track_folders.len() {
                break;
            }
            cur = f.parent;
        }
        false
    }

    /// Folder chain from the outermost folder down to the one holding `track`.
    fn folder_chain(&self, track: TrackId) -> Vec<FolderId> {
        let mut chain = Vec::new();
        let mut cur = self.folder_of_track(track);
        while let Some(id) = cur {
            if chain.contains(&id) {
                break;
            }
            chain.push(id);
            cur = self.track_folder(id).and_then(|f| f.parent);
        }
        chain.reverse();
        chain
    }

    /// The track list as the UI draws it: video tracks top (highest) down, then audio tracks,
    /// with a header row where each folder starts and nothing inside a collapsed folder.
    /// Top-level folders holding no tracks come last.
    pub fn track_rows(&self) -> Vec<TrackRow> {
        let order: Vec<TrackId> = self.video_tracks.iter().rev().chain(self.audio_tracks.iter()).map(|t| t.id).collect();
        let mut out = Vec::new();
        let mut shown: Vec<FolderId> = Vec::new();
        let mut seen: Vec<FolderId> = Vec::new();
        for t in order {
            let chain = self.folder_chain(t);
            seen.extend(chain.iter().copied());
            let mut hidden = false;
            for (depth, f) in chain.iter().enumerate() {
                if !shown.contains(f) {
                    shown.push(*f);
                    out.push(TrackRow::Folder { id: *f, depth });
                }
                if self.track_folder(*f).map(|x| x.collapsed).unwrap_or(false) {
                    hidden = true;
                    break;
                }
            }
            if !hidden {
                out.push(TrackRow::Track { id: t, depth: chain.len() });
            }
        }
        // Empty folders (no tracks at any depth) have no place in the order: they go last.
        for f in self.track_folders.iter().filter(|f| f.kind == TrackFolderKind::Folder && !seen.contains(&f.id) && f.parent.is_none()) {
            out.push(TrackRow::Folder { id: f.id, depth: 0 });
        }
        out
    }
}

impl Project {
    fn folder_mut(&mut self, seq: SequenceId, id: FolderId) -> EditResult<&mut TrackFolder> {
        self.seq_mut(seq)?.track_folders.iter_mut().find(|f| f.id == id).ok_or_else(|| not_found(id))
    }

    fn check_parent(&self, seq: SequenceId, folder: Option<FolderId>, parent: Option<FolderId>) -> EditResult<()> {
        let Some(p) = parent else { return Ok(()) };
        let s = self.seq(seq)?;
        let pf = s.track_folder(p).ok_or_else(|| not_found(p))?;
        if pf.kind != TrackFolderKind::Folder {
            return Err(invalid("only a folder can hold another folder"));
        }
        if let Some(f) = folder {
            if f == p || s.subfolders(f).contains(&p) {
                return Err(invalid("a folder can't go inside itself"));
            }
        }
        Ok(())
    }

    /// Make a folder or group holding `tracks`. Tracks already in another container of the same
    /// kind move into this one. Groups can't nest (`parent` must be None for a group).
    pub fn add_track_folder(&mut self, seq: SequenceId, name: &str, kind: TrackFolderKind, tracks: &[TrackId], parent: Option<FolderId>) -> EditResult<FolderId> {
        if kind == TrackFolderKind::Group && parent.is_some() {
            return Err(invalid("groups don't go inside folders"));
        }
        self.check_parent(seq, None, parent)?;
        let id: FolderId = self.alloc();
        let name = if name.trim().is_empty() { if kind == TrackFolderKind::Group { "Group" } else { "Folder" } } else { name.trim() };
        self.seq_mut(seq)?.track_folders.push(TrackFolder {
            id,
            name: name.to_string(),
            kind,
            tracks: Vec::new(),
            parent,
            collapsed: false,
            muted: false,
            solo: false,
            locked: false,
        });
        self.add_tracks_to_folder(seq, id, tracks)?;
        Ok(id)
    }

    /// Put tracks in a folder or group, taking them out of any other of the same kind.
    pub fn add_tracks_to_folder(&mut self, seq: SequenceId, folder: FolderId, tracks: &[TrackId]) -> EditResult<()> {
        let s = self.seq(seq)?;
        let kind = s.track_folder(folder).ok_or_else(|| not_found(folder))?.kind;
        for t in tracks {
            s.track(*t).ok_or_else(|| not_found(t))?;
        }
        let s = self.seq_mut(seq)?;
        for f in s.track_folders.iter_mut().filter(|f| f.kind == kind && f.id != folder) {
            f.tracks.retain(|t| !tracks.contains(t));
        }
        let f = s.track_folders.iter_mut().find(|f| f.id == folder).unwrap();
        for t in tracks {
            if !f.tracks.contains(t) {
                f.tracks.push(*t);
            }
        }
        Ok(())
    }

    pub fn remove_tracks_from_folder(&mut self, seq: SequenceId, folder: FolderId, tracks: &[TrackId]) -> EditResult<()> {
        self.folder_mut(seq, folder)?.tracks.retain(|t| !tracks.contains(t));
        Ok(())
    }

    /// Delete a folder or group (its tracks stay). Folders inside move up to its parent, and so
    /// do its tracks.
    pub fn remove_track_folder(&mut self, seq: SequenceId, folder: FolderId) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        let f = s.track_folders.iter().find(|f| f.id == folder).cloned().ok_or_else(|| not_found(folder))?;
        s.track_folders.retain(|x| x.id != folder);
        for c in s.track_folders.iter_mut().filter(|c| c.parent == Some(folder)) {
            c.parent = f.parent;
        }
        if let Some(p) = f.parent.and_then(|p| s.track_folders.iter_mut().find(|x| x.id == p)) {
            p.tracks.extend(f.tracks);
        }
        Ok(())
    }

    pub fn rename_track_folder(&mut self, seq: SequenceId, folder: FolderId, name: &str) -> EditResult<()> {
        if name.trim().is_empty() {
            return Err(invalid("a folder needs a name"));
        }
        self.folder_mut(seq, folder)?.name = name.trim().to_string();
        Ok(())
    }

    pub fn set_track_folder_collapsed(&mut self, seq: SequenceId, folder: FolderId, collapsed: bool) -> EditResult<()> {
        self.folder_mut(seq, folder)?.collapsed = collapsed;
        Ok(())
    }

    /// Move a folder inside another (or to the top with None).
    pub fn set_track_folder_parent(&mut self, seq: SequenceId, folder: FolderId, parent: Option<FolderId>) -> EditResult<()> {
        let kind = self.seq(seq)?.track_folder(folder).ok_or_else(|| not_found(folder))?.kind;
        if kind == TrackFolderKind::Group && parent.is_some() {
            return Err(invalid("groups don't go inside folders"));
        }
        self.check_parent(seq, Some(folder), parent)?;
        self.folder_mut(seq, folder)?.parent = parent;
        Ok(())
    }

    /// Flip a folder's or group's mute, solo or lock: the switch lands on every track inside
    /// (and on folders inside a folder). Returns the tracks changed.
    pub fn set_folder_flag(&mut self, seq: SequenceId, folder: FolderId, flag: TrackFlag, on: bool) -> EditResult<Vec<TrackId>> {
        let s = self.seq(seq)?;
        let f = s.track_folder(folder).ok_or_else(|| not_found(folder))?;
        let mut folders = vec![folder];
        if f.kind == TrackFolderKind::Folder {
            folders.extend(s.subfolders(folder));
        }
        let tracks = s.folder_tracks(folder);
        let s = self.seq_mut(seq)?;
        for f in s.track_folders.iter_mut().filter(|f| folders.contains(&f.id)) {
            f.set_flag(flag, on);
        }
        for t in s.tracks_mut().filter(|t| tracks.contains(&t.id)) {
            set_flag(t, flag, on);
        }
        Ok(tracks)
    }

    /// Flip one track's mute, solo or lock; the other tracks of its group follow. Returns every
    /// track changed (just this one when it's in no group).
    pub fn set_track_flag(&mut self, seq: SequenceId, track: TrackId, flag: TrackFlag, on: bool) -> EditResult<Vec<TrackId>> {
        let s = self.seq(seq)?;
        s.track(track).ok_or_else(|| not_found(track))?;
        let tracks = match s.group_of_track(track) {
            Some(g) => s.folder_tracks(g),
            None => vec![track],
        };
        let s = self.seq_mut(seq)?;
        for t in s.tracks_mut().filter(|t| tracks.contains(&t.id)) {
            set_flag(t, flag, on);
        }
        Ok(tracks)
    }

    pub(crate) fn validate_track_folders(&self, s: &Sequence, c: &mut Check) {
        let mut in_folder: HashMap<TrackId, FolderId> = HashMap::new();
        let mut in_group: HashMap<TrackId, FolderId> = HashMap::new();
        for f in &s.track_folders {
            let fname = format!("sequence {} folder {} ({})", s.name, f.id, f.name);
            c.id("folder", f.id.0, &fname);
            for t in &f.tracks {
                if s.track(*t).is_none() {
                    c.err(format!("{fname}: missing track {t}"));
                }
                let map = if f.kind == TrackFolderKind::Group { &mut in_group } else { &mut in_folder };
                if let Some(o) = map.insert(*t, f.id) {
                    c.err(format!("{fname}: track {t} is also in {o}"));
                }
            }
            if let Some(p) = f.parent {
                if f.kind == TrackFolderKind::Group {
                    c.err(format!("{fname}: a group can't sit in a folder"));
                }
                match s.track_folder(p) {
                    None => c.err(format!("{fname}: missing parent {p}")),
                    Some(pf) if pf.kind != TrackFolderKind::Folder => c.err(format!("{fname}: parent {p} is a group")),
                    _ => {}
                }
                let mut cur = Some(p);
                let mut steps = 0;
                while let Some(x) = cur {
                    steps += 1;
                    if x == f.id || steps > s.track_folders.len() {
                        c.err(format!("{fname}: folder is inside itself"));
                        break;
                    }
                    cur = s.track_folder(x).and_then(|x| x.parent);
                }
            }
        }
    }
}

/// Folders for a copy of a sequence: fresh ids, pointing at the copy's tracks.
pub(crate) fn copy_folders(folders: &[TrackFolder], tracks: &HashMap<TrackId, TrackId>, ids: &IdCounter) -> Vec<TrackFolder> {
    let map: HashMap<FolderId, FolderId> = folders.iter().map(|f| (f.id, ids.next())).collect();
    folders
        .iter()
        .map(|f| TrackFolder {
            id: map[&f.id],
            tracks: f.tracks.iter().filter_map(|t| tracks.get(t).copied()).collect(),
            parent: f.parent.and_then(|p| map.get(&p).copied()),
            ..f.clone()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    /// V1 V2 A1 A2 plus A3 A4.
    fn setup() -> (Project, SequenceId, Vec<TrackId>, Vec<TrackId>) {
        let (mut p, seq, _) = project();
        p.add_track(seq, TrackKind::Audio, None).unwrap();
        p.add_track(seq, TrackKind::Audio, None).unwrap();
        let (v, a) = tracks(&p, seq);
        (p, seq, v, a)
    }

    fn flags(p: &Project, seq: SequenceId, t: TrackId) -> (bool, bool, bool) {
        let t = p.seq(seq).unwrap().track(t).unwrap();
        (t.muted, t.solo, t.locked)
    }

    #[test]
    fn folders_nest_collapse_and_pass_switches_down() {
        let (mut p, seq, v, a) = setup();
        let dx = p.add_track_folder(seq, "Dialogue", TrackFolderKind::Folder, &[a[0], a[1]], None).unwrap();
        let fx = p.add_track_folder(seq, "FX", TrackFolderKind::Folder, &[a[2]], Some(dx)).unwrap();
        assert_valid(&p);
        let s = p.seq(seq).unwrap();
        assert_eq!(s.folder_tracks(dx), vec![a[0], a[1], a[2]]);
        assert_eq!(s.folder_of_track(a[2]), Some(fx));
        let changed = p.set_folder_flag(seq, dx, TrackFlag::Mute, true).unwrap();
        assert_eq!(changed.len(), 3);
        assert_eq!(flags(&p, seq, a[2]), (true, false, false));
        assert_eq!(flags(&p, seq, a[3]), (false, false, false));
        assert!(p.seq(seq).unwrap().track_folder(fx).unwrap().muted);
        p.set_folder_flag(seq, fx, TrackFlag::Lock, true).unwrap();
        assert_eq!(flags(&p, seq, a[2]), (true, false, true));
        assert_eq!(flags(&p, seq, a[0]), (true, false, false));
        // Track list rows: V2 V1, then the folder header, A1 A2, the inner header, A3, then A4.
        let rows = p.seq(seq).unwrap().track_rows();
        assert_eq!(
            rows,
            vec![
                TrackRow::Track { id: v[1], depth: 0 },
                TrackRow::Track { id: v[0], depth: 0 },
                TrackRow::Folder { id: dx, depth: 0 },
                TrackRow::Track { id: a[0], depth: 1 },
                TrackRow::Track { id: a[1], depth: 1 },
                TrackRow::Folder { id: fx, depth: 1 },
                TrackRow::Track { id: a[2], depth: 2 },
                TrackRow::Track { id: a[3], depth: 0 },
            ]
        );
        p.set_track_folder_collapsed(seq, dx, true).unwrap();
        let s = p.seq(seq).unwrap();
        assert!(s.track_hidden_by_folder(a[2]));
        assert!(!s.track_hidden_by_folder(a[3]));
        assert_eq!(s.track_rows().len(), 4);
        // No loops.
        assert!(p.set_track_folder_parent(seq, dx, Some(fx)).is_err());
        assert_valid(&p);
    }

    #[test]
    fn groups_share_switches() {
        let (mut p, seq, v, a) = setup();
        let g = p.add_track_folder(seq, "Cams", TrackFolderKind::Group, &[v[0], a[0]], None).unwrap();
        let changed = p.set_track_flag(seq, a[0], TrackFlag::Solo, true).unwrap();
        assert_eq!(changed, vec![v[0], a[0]]);
        assert_eq!(flags(&p, seq, v[0]), (false, true, false));
        assert_eq!(p.set_track_flag(seq, a[1], TrackFlag::Mute, true).unwrap(), vec![a[1]]);
        // A track can be in a folder and a group at once, but in one group only.
        let f = p.add_track_folder(seq, "All audio", TrackFolderKind::Folder, &[a[0], a[1]], None).unwrap();
        let g2 = p.add_track_folder(seq, "Other", TrackFolderKind::Group, &[a[0]], None).unwrap();
        let s = p.seq(seq).unwrap();
        assert_eq!(s.group_of_track(a[0]), Some(g2));
        assert_eq!(s.folder_of_track(a[0]), Some(f));
        assert_eq!(s.folder_tracks(g), vec![v[0]]);
        assert!(p.add_track_folder(seq, "x", TrackFolderKind::Group, &[], Some(f)).is_err());
        assert!(p.add_track_folder(seq, "x", TrackFolderKind::Folder, &[], Some(g)).is_err());
        assert_valid(&p);
    }

    #[test]
    fn remove_rename_and_housekeeping() {
        let (mut p, seq, _, a) = setup();
        let outer = p.add_track_folder(seq, "Outer", TrackFolderKind::Folder, &[a[0]], None).unwrap();
        let inner = p.add_track_folder(seq, "Inner", TrackFolderKind::Folder, &[a[1]], Some(outer)).unwrap();
        let deep = p.add_track_folder(seq, "Deep", TrackFolderKind::Folder, &[a[2]], Some(inner)).unwrap();
        p.rename_track_folder(seq, inner, "Middle").unwrap();
        assert!(p.rename_track_folder(seq, inner, " ").is_err());
        p.remove_track_folder(seq, inner).unwrap();
        assert_valid(&p);
        let s = p.seq(seq).unwrap();
        assert_eq!(s.track_folder(deep).unwrap().parent, Some(outer));
        assert_eq!(s.folder_tracks(outer), vec![a[0], a[1], a[2]]);
        // Deleting a track takes it out of its folder.
        p.remove_track(seq, a[1]).unwrap();
        assert_valid(&p);
        assert_eq!(p.seq(seq).unwrap().track_folder(outer).unwrap().tracks, vec![a[0]]);
        p.remove_tracks_from_folder(seq, outer, &[a[0]]).unwrap();
        assert!(p.seq(seq).unwrap().track_folder(outer).unwrap().tracks.is_empty());
        // Copies of the sequence get their own folders.
        p.add_tracks_to_folder(seq, outer, &[a[0]]).unwrap();
        let copy = p.duplicate_sequence(seq, None).unwrap();
        assert_valid(&p);
        let c = p.seq(copy).unwrap();
        let ca = c.audio_tracks[0].id;
        let cf = c.folder_of_track(ca).unwrap();
        assert_ne!(cf, outer);
        assert_eq!(c.track_folders.len(), 2);
        let j = p.to_json();
        assert_eq!(Project::from_json(&j).unwrap(), p);
    }

    #[test]
    fn validate_catches_bad_folders() {
        let (mut p, seq, _, a) = setup();
        let f = p.add_track_folder(seq, "F", TrackFolderKind::Folder, &[a[0]], None).unwrap();
        let mut bad = p.clone();
        bad.seq_mut(seq).unwrap().track_folders[0].tracks.push(TrackId(9999));
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("missing track")));
        let mut bad = p.clone();
        bad.seq_mut(seq).unwrap().track_folders[0].parent = Some(f);
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("inside itself")));
        let mut bad = p.clone();
        let mut dup = bad.seq(seq).unwrap().track_folders[0].clone();
        dup.id = bad.alloc();
        bad.seq_mut(seq).unwrap().track_folders.push(dup);
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("also in")));
    }
}
