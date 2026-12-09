//! Exports to the editor's queue, track folders and groups, and adjustment layers from the bin.

use super::*;
use razor_core::ops::{TrackFlag, TrackFolderKind};

// ---------------------------------------------------------------- export ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Export {
    /// Preset id (export_status).
    preset: String,
    /// Default: next to the project.
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    start: Option<f64>,
    #[serde(default)]
    end: Option<f64>,
    /// Render here, not on the helper.
    #[serde(default)]
    local: bool,
    #[serde(default)]
    sequence: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportStatus {}

pub(crate) fn export(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let a: Export = parse("export", args)?;
    let p = ctx.host.project();
    let seq = seq_of(&p, a.sequence.as_deref())?;
    let range = match (a.start, a.end) {
        (None, None) => None,
        (s, e) => {
            let st = at(&p, seq, s.unwrap_or(0.0))?;
            let en = match e {
                Some(e) => at(&p, seq, e)?,
                None => p.sequence(seq).map(|s| s.duration()).unwrap_or(Time::ZERO),
            };
            if en <= st {
                return Err("end must be after start".into());
            }
            Some(TimeRange::new(st, en))
        }
    };
    let call = crate::host::ExportCall { sequence: seq, preset: a.preset.trim().to_string(), output: a.output.map(std::path::PathBuf::from), range, local: a.local };
    Ok(Reply::json(ctx.host.queue_export(call)?))
}

pub(crate) fn export_status(ctx: &Ctx, args: J) -> Result<Reply, String> {
    let _: ExportStatus = parse("export_status", args)?;
    Ok(Reply::json(ctx.host.export_jobs()?))
}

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

// ---------------------------------------------------------------- adjustment layers ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddAdjustmentLayer {
    at: f64,
    /// Bin adjustment layer (id or name). Default: a new one.
    #[serde(default)]
    bin_item: Option<String>,
    /// Default: the bin item's length (new: 5 s).
    #[serde(default)]
    duration: Option<f64>,
    /// Default: the lowest free track above V1.
    #[serde(default)]
    track: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    sequence: Option<String>,
}

pub(crate) fn add_adjustment_layer(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: AddAdjustmentLayer = parse("add_adjustment_layer", args)?;
    Ok(Box::new(move |p: &mut Project| {
        let seq = seq_of(p, a.sequence.as_deref())?;
        let start = at(p, seq, a.at)?;
        let def = match a.bin_item.as_deref() {
            Some(r) => {
                let r = r.trim();
                p.adjustment_layers.iter().find(|x| x.id.to_string() == r || x.name.eq_ignore_ascii_case(r)).map(|x| x.id).ok_or_else(|| format!("no adjustment layer {r} in the bin (call list_adjustment_layers)"))?
            }
            None => {
                let d = match a.duration {
                    Some(d) => length(p, seq, d)?,
                    None => Time::from_secs(5.0),
                };
                p.new_adjustment_layer(a.name.as_deref(), d).map_err(e2s)?
            }
        };
        let len = match a.duration {
            Some(d) => length(p, seq, d)?,
            None => p.adjustment_layer_def(def).map(|x| x.duration).unwrap_or(Time::from_secs(5.0)),
        };
        let range = TimeRange::at(start, len);
        let track = match a.track.as_deref() {
            Some(t) => track_ref(p, seq, t, true)?,
            None => {
                let s = p.seq(seq).map_err(e2s)?;
                match s.video_tracks.iter().skip(1).find(|t| !t.locked && !t.items.iter().any(|i| i.range().overlaps(range))).map(|t| t.id) {
                    Some(t) => t,
                    None => p.add_track(seq, TrackKind::Video, None).map_err(e2s)?,
                }
            }
        };
        let id = p.place_adjustment_layer(seq, def, track, start).map_err(e2s)?;
        if let Some(it) = p.seq(seq).map_err(e2s)?.item(id) {
            if it.duration != len {
                let end = it.end();
                let want = start + len;
                p.trim(seq, id, ops::Edge::Tail, want - end, ops::TrimMode::Normal).map_err(e2s)?;
            }
        }
        let name = p.adjustment_layer_def(def).map(|x| x.name.clone()).unwrap_or_default();
        Ok(Done::new(seq, format!("adjustment layer \"{name}\" at {:.2}s", start.secs())).touch([id]).with("new", json!(id.to_string())).with("bin_item", json!(def.to_string())))
    }))
}
