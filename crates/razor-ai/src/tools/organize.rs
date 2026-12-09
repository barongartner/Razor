//! Track folders and groups. (Exports are `export.rs`, adjustment layers `structure.rs`.)

use super::*;
use razor_core::ops::{TrackFlag, TrackFolderKind};

// ---------------------------------------------------------------- track folders ----

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FolderAction {
    Create,
    Add,
    Remove,
    Rename,
    Collapse,
    Expand,
    Delete,
    Mute,
    Solo,
    Lock,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FolderKindArg {
    Folder,
    Group,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrackFolderArgs {
    action: FolderAction,
    /// Id (tf4) or name.
    #[serde(default)]
    folder: Option<String>,
    /// e.g. ["A1", "A2"].
    #[serde(default)]
    tracks: Vec<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<FolderKindArg>,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    on: Option<bool>,
    #[serde(default)]
    sequence: Option<String>,
}

fn folder_ref(s: &Sequence, r: &str) -> Result<FolderId, String> {
    let r = r.trim();
    s.track_folders.iter().find(|f| f.id.to_string() == r || f.name.eq_ignore_ascii_case(r)).map(|f| f.id).ok_or_else(|| format!("no track folder {r} (call list_track_folders)"))
}

fn tracks_of(p: &Project, seq: SequenceId, names: &[String]) -> Result<Vec<TrackId>, String> {
    let s = p.seq(seq).map_err(e2s)?;
    names.iter().map(|n| track_lookup(s, n).ok_or_else(|| format!("no track {n}"))).collect()
}

pub(crate) fn track_folder(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: TrackFolderArgs = parse("track_folder", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let tracks = tracks_of(p, seq, &a.tracks)?;
        let folder = || -> Result<FolderId, String> {
            let f = a.folder.as_deref().ok_or("give `folder` (id or name)")?;
            folder_ref(p.seq(seq).map_err(e2s)?, f)
        };
        let on = a.on.unwrap_or(true);
        let (id, what) = match a.action {
            FolderAction::Create => {
                let kind = match a.kind.unwrap_or(FolderKindArg::Folder) {
                    FolderKindArg::Folder => TrackFolderKind::Folder,
                    FolderKindArg::Group => TrackFolderKind::Group,
                };
                let parent = match a.parent.as_deref() {
                    Some(r) => Some(folder_ref(p.seq(seq).map_err(e2s)?, r)?),
                    None => None,
                };
                let name = a.name.clone().unwrap_or_else(|| if kind == TrackFolderKind::Group { "Group".into() } else { "Folder".into() });
                let id = p.add_track_folder(seq, &name, kind, &tracks, parent).map_err(e2s)?;
                (id, format!("{} \"{name}\" with {} tracks", if kind == TrackFolderKind::Group { "group" } else { "folder" }, tracks.len()))
            }
            FolderAction::Add => {
                let f = folder()?;
                p.add_tracks_to_folder(seq, f, &tracks).map_err(e2s)?;
                (f, format!("{} tracks added", tracks.len()))
            }
            FolderAction::Remove => {
                let f = folder()?;
                p.remove_tracks_from_folder(seq, f, &tracks).map_err(e2s)?;
                (f, format!("{} tracks taken out", tracks.len()))
            }
            FolderAction::Rename => {
                let f = folder()?;
                let n = a.name.clone().ok_or("give the new `name`")?;
                p.rename_track_folder(seq, f, &n).map_err(e2s)?;
                (f, format!("renamed to {n}"))
            }
            FolderAction::Collapse | FolderAction::Expand => {
                let f = folder()?;
                let c = a.action == FolderAction::Collapse;
                p.set_track_folder_collapsed(seq, f, c).map_err(e2s)?;
                (f, if c { "collapsed".into() } else { "expanded".into() })
            }
            FolderAction::Delete => {
                let f = folder()?;
                p.remove_track_folder(seq, f).map_err(e2s)?;
                (f, "removed (tracks kept)".into())
            }
            FolderAction::Mute | FolderAction::Solo | FolderAction::Lock => {
                let f = folder()?;
                let flag = match a.action {
                    FolderAction::Mute => TrackFlag::Mute,
                    FolderAction::Solo => TrackFlag::Solo,
                    _ => TrackFlag::Lock,
                };
                let n = p.set_folder_flag(seq, f, flag, on).map_err(e2s)?.len();
                (f, format!("{:?} {} on {n} tracks", flag, if on { "on" } else { "off" }).to_lowercase())
            }
        };
        Ok(Done::new(seq, format!("track folder {id}: {what}")).with("folder", json!(id.to_string())))
    }))
}

