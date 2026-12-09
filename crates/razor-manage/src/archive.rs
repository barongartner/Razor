//! Archive a project for backup, and restore it.
//!
//! An archive is a collected or consolidated project (see `consolidate`) in one folder:
//! `<Name>.razorproj`, `Media\`, `Proxies\`, `Assets\`, `Cache\`, plus `Razor Bundle.json`, which
//! names the project file, the folder the project's paths were written for, and every file
//! with its size. As a .zip, that folder is packed (stored, not compressed) and the staging
//! copy removed.
//!
//! Restoring unpacks (or copies) the bundle into a new folder and moves every path in the
//! project from the old folder to the new one, so it opens with nothing offline wherever it
//! lands. A folder bundle that was moved by hand is fixed in place the same way.

use crate::consolidate::{self, Options, Report};
use crate::ctl::{Ctl, IoContext, ManageError, Result, Stage, invalid};
use crate::ff::Tools;
use crate::fsops::{self, Meter};
use crate::helper::Helper;
use crate::paths;
use crate::zip::{self, ZipWriter};
use razor_core::{PROJECT_EXT, Project};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "Razor Bundle.json";
pub const FORMAT: &str = "razor-bundle";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BundleFile {
    /// Relative, forward slashes.
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    /// The project file, relative to the bundle.
    pub project: String,
    /// The folder every path in the project was written for.
    pub root: String,
    /// When it was made, "YYYY-MM-DD HH-MM-SS-mmm" UTC.
    pub created: String,
    /// "collect" or "consolidate".
    pub kind: String,
    pub files: Vec<BundleFile>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Zip,
    Folder,
}

#[derive(Clone, Debug)]
pub struct ArchiveOptions {
    /// The .zip to write, or the folder to make.
    pub target: PathBuf,
    pub format: Format,
    /// What goes in: `Options::collect` or `Options::consolidate` (its `dest` is ignored).
    pub content: Options,
}

#[derive(Clone, Debug, Serialize)]
pub struct ArchiveReport {
    pub target: PathBuf,
    pub bytes: u64,
    pub files: usize,
    pub copy: Report,
}

fn now_stamp() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    razor_core::versions::stamp(ms)
}

/// Every file under `root`, relative with forward slashes, sorted.
fn list_files(root: &Path) -> Vec<BundleFile> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(root.join(&rel)) else { continue };
        for e in rd.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
            let r = rel.join(e.file_name());
            if meta.is_dir() && !fsops::is_reparse(&meta) {
                stack.push(r);
            } else if meta.is_file() {
                let path = r.to_string_lossy().replace('\\', "/");
                if path != MANIFEST {
                    out.push(BundleFile { path, size: meta.len() });
                }
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn write_manifest(dir: &Path, m: &Manifest) -> Result<()> {
    let p = dir.join(MANIFEST);
    let tmp = dir.join(format!("{MANIFEST}.tmp"));
    std::fs::write(&tmp, serde_json::to_string_pretty(m).unwrap()).ctx(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &p).ctx(|| format!("writing {}", p.display()))
}

/// Make the archive. For a .zip the bundle is built next to it in "<name> Staging", packed,
/// and the staging folder removed (so the drive needs room for both for a moment).
pub fn archive(p: &Project, o: &ArchiveOptions, tools: &Tools, helper: Option<&Helper>, ctl: &mut Ctl) -> Result<ArchiveReport> {
    let target = paths::absolute(&o.target);
    if target.exists() {
        return Err(invalid(format!("{} already exists", target.display())));
    }
    let dir = match o.format {
        Format::Folder => target.clone(),
        Format::Zip => {
            let stem = target.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Archive".into());
            let d = target.with_file_name(format!("{stem} Staging"));
            if d.exists() {
                return Err(invalid(format!("{} already exists; remove it or pick another name", d.display())));
            }
            d
        }
    };
    let mut content = o.content.clone();
    content.dest = dir.clone();
    let plan = consolidate::plan(p, tools, &content, ctl)?;
    if o.format == Format::Zip {
        if let Some(f) = plan.free_bytes {
            if f < plan.estimated_bytes * 2 {
                return Err(invalid(format!("not enough space to build and pack the archive: about {} needed, {} free", fsops::human(plan.estimated_bytes * 2), fsops::human(f))));
            }
        }
    }
    let made_dir = !dir.exists();
    let report = match consolidate::execute(p, &plan, tools, helper, ctl) {
        Ok(r) => r,
        Err(e) => {
            if o.format == Format::Zip && made_dir {
                remove_staging(&dir);
            }
            return Err(e);
        }
    };
    let files = list_files(&dir);
    let manifest = Manifest {
        format: FORMAT.into(),
        version: 1,
        project: plan.project_file.file_name().unwrap().to_string_lossy().into_owned(),
        root: dir.to_string_lossy().into_owned(),
        created: now_stamp(),
        kind: if content.mode == consolidate::TrimMode::CopyWhole { "collect".into() } else { "consolidate".into() },
        files: files.clone(),
    };
    write_manifest(&dir, &manifest)?;
    if o.format == Format::Folder {
        let bytes = files.iter().map(|f| f.size).sum();
        return Ok(ArchiveReport { target, bytes, files: files.len(), copy: report });
    }
    let r = pack(&dir, &files, &target, ctl);
    remove_staging(&dir);
    let bytes = r?;
    Ok(ArchiveReport { target, bytes, files: files.len() + 1, copy: report })
}

/// Remove a staging folder this module built (only ones named "... Staging").
fn remove_staging(dir: &Path) {
    if dir.file_name().map(|n| n.to_string_lossy().ends_with(" Staging")).unwrap_or(false) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn pack(dir: &Path, files: &[BundleFile], target: &Path, ctl: &mut Ctl) -> Result<u64> {
    let part = fsops::part_path(target);
    let _ = std::fs::remove_file(&part);
    let total: u64 = files.iter().map(|f| f.size).sum();
    let mut meter = Meter::new(Stage::Pack, total, files.len());
    let r = (|| -> Result<()> {
        let mut w = ZipWriter::create(&part)?;
        for f in files {
            w.add_file(&f.path, &dir.join(&f.path), ctl, &mut meter)?;
            meter.report(ctl, &f.path, true);
        }
        let m = std::fs::read(dir.join(MANIFEST)).ctx(|| "reading the bundle manifest".into())?;
        w.add_bytes(MANIFEST, &m)?;
        w.finish()
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, target).ctx(|| format!("finishing {}", target.display()))?;
    Ok(std::fs::metadata(target).map(|m| m.len()).unwrap_or(0))
}

#[derive(Clone, Debug, Serialize)]
pub struct RestoreReport {
    pub project_file: PathBuf,
    pub files: usize,
    /// Paths moved from the old folder to the new one.
    pub paths_rebased: usize,
    /// Media still missing after the restore.
    pub missing: Vec<String>,
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    let p = dir.join(MANIFEST);
    let s = std::fs::read_to_string(&p).ctx(|| format!("reading {}", p.display()))?;
    let m: Manifest = serde_json::from_str(&s).map_err(|e| invalid(format!("{}: {e}", p.display())))?;
    if m.format != FORMAT {
        return Err(invalid(format!("{} isn't a Razor bundle", p.display())));
    }
    if zip::safe_rel(&m.project).is_none() {
        return Err(invalid("the bundle names an unsafe project path"));
    }
    Ok(m)
}

/// Point the bundle's project at where the bundle is now, and record that in the manifest.
fn rebase_bundle(dir: &Path, files: usize) -> Result<RestoreReport> {
    let mut m = read_manifest(dir)?;
    let pf = dir.join(zip::safe_rel(&m.project).unwrap());
    let mut proj = Project::load(&pf).ctx(|| format!("opening {}", pf.display()))?;
    let new_root = dir.to_string_lossy().into_owned();
    let n = paths::rebase_project(&mut proj, &m.root, &new_root);
    proj.save(&pf).ctx(|| format!("saving {}", pf.display()))?;
    m.root = new_root;
    write_manifest(dir, &m)?;
    let missing = proj.media.iter().filter(|x| !Path::new(&x.path).is_file()).map(|x| x.path.clone()).collect();
    Ok(RestoreReport { project_file: pf, files, paths_rebased: n, missing })
}

/// Restore a .zip archive or a folder bundle into `dest` (a new or empty folder). A folder
/// bundle restored onto itself (it was moved) is just repointed.
pub fn restore(src: &Path, dest: &Path, ctl: &mut Ctl) -> Result<RestoreReport> {
    let dest = paths::absolute(dest);
    let src = paths::absolute(src);
    if src.is_dir() && paths::same(&src.to_string_lossy(), &dest.to_string_lossy()) {
        let n = list_files(&src).len();
        return rebase_bundle(&src, n);
    }
    if dest.exists() && std::fs::read_dir(&dest).map(|mut r| r.next().is_some()).unwrap_or(true) {
        return Err(invalid(format!("{} isn't empty; restore into a new folder", dest.display())));
    }
    if src.is_dir() {
        let m = read_manifest(&src)?;
        let total = m.files.iter().map(|f| f.size).sum();
        let mut meter = Meter::new(Stage::Unpack, total, m.files.len());
        std::fs::create_dir_all(&dest).ctx(|| format!("making {}", dest.display()))?;
        for f in &m.files {
            let rel = zip::safe_rel(&f.path).ok_or_else(|| invalid(format!("unsafe path in the bundle: {}", f.path)))?;
            let from = src.join(&rel);
            let size = std::fs::metadata(&from).map(|x| x.len()).ok();
            if size != Some(f.size) {
                return Err(ManageError::Invalid(format!("{} is missing or changed in the bundle", f.path)));
            }
            fsops::copy_file(&from, &dest.join(&rel), ctl, &mut meter)?;
        }
        // The project's paths still name the folder the manifest records (wherever the bundle
        // sits now), so rebasing goes from there.
        write_manifest(&dest, &m)?;
        return rebase_bundle(&dest, m.files.len());
    }
    let total: u64 = zip::entries(&src)?.iter().map(|e| e.size).sum();
    let mut meter = Meter::new(Stage::Unpack, total, 0);
    std::fs::create_dir_all(&dest).ctx(|| format!("making {}", dest.display()))?;
    let written = zip::extract(&src, &dest, ctl, &mut meter)?;
    let m = read_manifest(&dest)?;
    for f in &m.files {
        let rel = zip::safe_rel(&f.path).ok_or_else(|| invalid(format!("unsafe path in the bundle: {}", f.path)))?;
        if std::fs::metadata(dest.join(rel)).map(|x| x.len()).ok() != Some(f.size) {
            return Err(invalid(format!("{} is missing from the archive", f.path)));
        }
    }
    rebase_bundle(&dest, written.len())
}

/// The project file inside a bundle folder.
pub fn project_in(dir: &Path) -> Option<PathBuf> {
    read_manifest(dir).ok().and_then(|m| zip::safe_rel(&m.project).map(|r| dir.join(r))).or_else(|| {
        std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().map(|e| e == PROJECT_EXT).unwrap_or(false))
    })
}
