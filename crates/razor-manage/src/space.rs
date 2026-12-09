//! What a project takes on disk, and a safe "clean caches".
//!
//! The report splits the project's footprint into media (the originals), proxies, analysis
//! results, AI mattes and the cache folder (render previews, reframe results, mattes, leftover
//! temp files), and per media file.
//!
//! Cleaning deletes only Razor's own regenerable files, and only inside Razor's folders:
//! - render previews (`<cache>\Render Previews`), on by default,
//! - leftover `.part` and `.tmp` files from cancelled jobs, on by default,
//! - reframe results (`<cache>\reframe`), proxies and analysis results, when asked.
//!
//! It never deletes a media file or a file an effect uses (a LUT), even inside the cache,
//! never follows links or junctions, never touches anything outside the cache folder (and
//! Razor's proxies folder for proxies), and never deletes the folders themselves. Proxies and
//! analysis that were deleted are dropped from the project with `apply_clean`.

use crate::ctl::{Ctl, Progress, Result, Stage};
use crate::fsops;
use crate::paths;
use razor_core::ops::PathRole;
use razor_core::*;
use serde::Serialize;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

pub const RENDER_PREVIEWS: &str = "Render Previews";
pub const MATTES: &str = "Mattes";
pub const REFRAME: &str = "reframe";
/// Where Plan.md puts proxies.
pub const PROXIES_ROOT: &str = r"F:\Space\Razor\Proxies";

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Bucket {
    pub bytes: u64,
    pub files: u64,
}

impl Bucket {
    fn add(&mut self, (b, f): (u64, u64)) {
        self.bytes += b;
        self.files += f;
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MediaSpace {
    pub media: MediaId,
    pub name: String,
    pub media_bytes: u64,
    pub proxy_bytes: u64,
    pub analysis_bytes: u64,
    pub missing: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpaceReport {
    pub cache_dir: String,
    /// The original media files (each counted once).
    pub media: Bucket,
    pub missing_media: usize,
    /// Proxies, analysis results and mattes this project points at.
    pub proxies: Bucket,
    pub analysis: Bucket,
    pub mattes: Bucket,
    /// The cache folder, by kind (shared with other projects using the same folder).
    pub render_previews: Bucket,
    pub cache_mattes: Bucket,
    pub reframe: Bucket,
    pub temp: Bucket,
    pub other_cache: Bucket,
    pub per_media: Vec<MediaSpace>,
    /// Free space on the cache folder's drive.
    pub cache_free: Option<u64>,
}

impl SpaceReport {
    /// What `clean` with every option on would free, about.
    pub fn regenerable(&self) -> u64 {
        self.render_previews.bytes + self.reframe.bytes + self.temp.bytes + self.proxies.bytes + self.analysis.bytes
    }
    pub fn text(&self) -> String {
        let h = |b: &Bucket| format!("{} ({} files)", fsops::human(b.bytes), b.files);
        let mut s = format!("Media: {}{}\n", h(&self.media), if self.missing_media > 0 { format!(", {} missing", self.missing_media) } else { String::new() });
        s.push_str(&format!("Proxies: {}\nAnalysis: {}\nAI mattes: {}\n", h(&self.proxies), h(&self.analysis), h(&self.mattes)));
        s.push_str(&format!("Cache folder {}:\n  Render previews: {}\n  Mattes: {}\n  Reframe: {}\n  Leftover temp files: {}\n  Other: {}\n", self.cache_dir, h(&self.render_previews), h(&self.cache_mattes), h(&self.reframe), h(&self.temp), h(&self.other_cache)));
        s.push_str(&format!("Safe to clean (all regenerable): {}\n", fsops::human(self.regenerable())));
        s
    }
}

fn is_temp(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".part") || n.ends_with(".tmp")
}

/// Sizes of everything the project uses and the cache folder holds.
pub fn report(p: &Project) -> SpaceReport {
    let mut r = SpaceReport {
        cache_dir: p.settings.cache_dir.clone(),
        media: Bucket::default(),
        missing_media: 0,
        proxies: Bucket::default(),
        analysis: Bucket::default(),
        mattes: Bucket::default(),
        render_previews: Bucket::default(),
        cache_mattes: Bucket::default(),
        reframe: Bucket::default(),
        temp: Bucket::default(),
        other_cache: Bucket::default(),
        per_media: Vec::new(),
        cache_free: None,
    };
    let mut counted: HashSet<String> = HashSet::new();
    let mut once = |path: &str| counted.insert(paths::key(path));
    for m in &p.media {
        let mut ms = MediaSpace { media: m.id, name: m.name.clone(), media_bytes: 0, proxy_bytes: 0, analysis_bytes: 0, missing: false };
        match std::fs::metadata(&m.path) {
            Ok(x) if x.is_file() => {
                ms.media_bytes = x.len();
                if once(&m.path) {
                    r.media.add((x.len(), 1));
                }
            }
            _ => {
                ms.missing = true;
                r.missing_media += 1;
            }
        }
        if let Some(px) = &m.proxy {
            let s = fsops::size_of(Path::new(&px.path));
            ms.proxy_bytes = s.0;
            if once(&px.path) {
                r.proxies.add(s);
            }
        }
        for a in m.analysis.values() {
            let s = fsops::size_of(Path::new(&a.path));
            ms.analysis_bytes += s.0;
            if once(&a.path) {
                r.analysis.add(s);
            }
        }
        r.per_media.push(ms);
    }
    for (role, path) in p.file_paths() {
        if role == PathRole::Matte && once(&path) {
            r.mattes.add(fsops::size_of(Path::new(&path)));
        }
    }
    let cache = Path::new(&p.settings.cache_dir);
    if !p.settings.cache_dir.is_empty() && cache.is_dir() {
        r.cache_free = fsops::free_space(cache);
        if let Ok(rd) = std::fs::read_dir(cache) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let s = fsops::size_of(&e.path());
                if name.eq_ignore_ascii_case(RENDER_PREVIEWS) {
                    r.render_previews.add(s);
                } else if name.eq_ignore_ascii_case(MATTES) {
                    let temp = temp_under(&e.path());
                    r.temp.add(temp);
                    r.cache_mattes.add((s.0 - temp.0, s.1 - temp.1));
                } else if name.eq_ignore_ascii_case(REFRAME) {
                    r.reframe.add(s);
                } else if is_temp(&name) {
                    r.temp.add(s);
                } else {
                    r.other_cache.add(s);
                }
            }
        }
    }
    r
}

/// Size of `.part` and `.tmp` entries directly inside a folder.
fn temp_under(dir: &Path) -> (u64, u64) {
    let mut t = (0, 0);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if is_temp(&e.file_name().to_string_lossy()) {
                let s = fsops::size_of(&e.path());
                t.0 += s.0;
                t.1 += s.1;
            }
        }
    }
    t
}

#[derive(Clone, Debug, Serialize)]
pub struct CleanOptions {
    pub render_previews: bool,
    /// `.part` and `.tmp` leftovers in the cache folder and its Razor subfolders.
    pub temp_files: bool,
    pub reframe: bool,
    /// This project's proxies (only those inside the cache folder or Razor's proxies folder).
    pub proxies: bool,
    /// This project's analysis results (only those inside the cache folder).
    pub analysis: bool,
    /// Only report what would go.
    pub dry_run: bool,
    /// Other folders proxies may be deleted from.
    pub proxy_roots: Vec<String>,
}

impl Default for CleanOptions {
    fn default() -> Self {
        CleanOptions { render_previews: true, temp_files: true, reframe: false, proxies: false, analysis: false, dry_run: false, proxy_roots: vec![PROXIES_ROOT.into()] }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CleanReport {
    /// (path, bytes) deleted, or that would be with `dry_run`.
    pub deleted: Vec<(String, u64)>,
    pub freed: u64,
    /// (path, why) left alone.
    pub skipped: Vec<(String, String)>,
    pub proxies_dropped: Vec<MediaId>,
    pub analysis_dropped: Vec<(MediaId, AnalysisKind)>,
    pub dry_run: bool,
}

/// What may be deleted: only inside `roots`, never a protected path or the roots themselves.
struct Guard {
    roots: Vec<String>,
    protected: HashSet<String>,
}

impl Guard {
    fn why_not(&self, path: &str) -> Option<String> {
        if paths::has_parent_ref(path) {
            return Some("has a .. in it".into());
        }
        if self.protected.contains(&paths::key(path)) {
            return Some("a media file or effect file uses it".into());
        }
        if self.roots.iter().any(|r| paths::same(r, path)) {
            return Some("it's a cache folder itself".into());
        }
        if !self.roots.iter().any(|r| paths::is_under(path, r)) {
            return Some("outside Razor's cache folders".into());
        }
        match std::fs::symlink_metadata(path) {
            Ok(m) if fsops::is_reparse(&m) => Some("it's a link".into()),
            Ok(_) => None,
            Err(_) => Some("not there".into()),
        }
    }
}

/// A cache folder is only cleaned when it looks like one: at least three levels deep (never a
/// drive root or a top-level folder) and not holding any of the project's media.
fn cache_ok(p: &Project) -> std::result::Result<String, String> {
    let c = &p.settings.cache_dir;
    let depth = paths::key(c).split('/').filter(|x| !x.is_empty()).count();
    if c.is_empty() || depth < 3 {
        return Err(format!("cache folder {c:?} is too close to the top of the drive to clean safely"));
    }
    if let Some(m) = p.media.iter().find(|m| paths::is_under(&m.path, c)) {
        return Err(format!("{} sits inside the cache folder; only Razor's own subfolders get cleaned", m.name));
    }
    Ok(c.clone())
}

fn delete(path: &Path, g: &Guard, dry: bool, out: &mut CleanReport) -> bool {
    let ps = path.to_string_lossy().into_owned();
    if let Some(why) = g.why_not(&ps) {
        out.skipped.push((ps, why));
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
    if meta.is_dir() {
        let mut all = true;
        if let Ok(rd) = std::fs::read_dir(path) {
            for e in rd.flatten() {
                all &= delete(&e.path(), g, dry, out);
            }
        }
        if all && !dry {
            if let Err(e) = std::fs::remove_dir(path) {
                out.skipped.push((ps, e.to_string()));
                return false;
            }
        }
        return all;
    }
    let len = meta.len();
    if !dry {
        if let Err(e) = std::fs::remove_file(path) {
            out.skipped.push((ps, format!("couldn't delete: {e}")));
            return false;
        }
    }
    out.freed += len;
    out.deleted.push((ps, len));
    true
}

/// Everything inside `dir` (not `dir` itself).
fn delete_contents(dir: &Path, g: &Guard, dry: bool, out: &mut CleanReport) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            delete(&e.path(), g, dry, out);
        }
    }
}

/// Delete Razor's regenerable cache files. Then call `apply_clean` (in a transaction) so the
/// project forgets proxies and analysis that went.
pub fn clean(p: &Project, o: &CleanOptions, ctl: &mut Ctl) -> Result<CleanReport> {
    let mut out = CleanReport { dry_run: o.dry_run, ..Default::default() };
    let cache = match cache_ok(p) {
        Ok(c) => Some(c),
        Err(why) => {
            out.skipped.push((p.settings.cache_dir.clone(), why));
            None
        }
    };
    let mut protected: HashSet<String> = HashSet::new();
    for (role, path) in p.file_paths() {
        if matches!(role, PathRole::Media(_) | PathRole::EffectFile) {
            protected.insert(paths::key(&path));
        }
    }
    ctl.report(Progress { stage: Stage::Clean, done: 0, total: 1, files_done: 0, files_total: 0, file: p.settings.cache_dir.clone() }, true);
    if let Some(cache) = &cache {
        let g = Guard { roots: vec![cache.clone()], protected: protected.clone() };
        let root = PathBuf::from(cache);
        ctl.check()?;
        if o.render_previews {
            let d = root.join(RENDER_PREVIEWS);
            let g2 = Guard { roots: vec![d.to_string_lossy().into_owned()], protected: protected.clone() };
            delete_contents(&d, &g2, o.dry_run, &mut out);
        }
        if o.reframe {
            let d = root.join(REFRAME);
            let g2 = Guard { roots: vec![d.to_string_lossy().into_owned()], protected: protected.clone() };
            delete_contents(&d, &g2, o.dry_run, &mut out);
        }
        if o.temp_files {
            for dir in [root.clone(), root.join(MATTES), root.join(REFRAME), root.join("Analysis")] {
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    for e in rd.flatten() {
                        if is_temp(&e.file_name().to_string_lossy()) {
                            delete(&e.path(), &g, o.dry_run, &mut out);
                        }
                    }
                }
            }
        }
        if o.analysis {
            let mut gone: BTreeSet<(MediaId, AnalysisKind)> = BTreeSet::new();
            for m in &p.media {
                for (k, a) in &m.analysis {
                    if a.status == JobStatus::Running || a.status == JobStatus::Pending {
                        out.skipped.push((a.path.clone(), "still being made".into()));
                        continue;
                    }
                    let path = Path::new(&a.path);
                    if !path.exists() {
                        gone.insert((m.id, *k));
                        continue;
                    }
                    if delete(path, &g, o.dry_run, &mut out) {
                        gone.insert((m.id, *k));
                    }
                }
            }
            out.analysis_dropped = gone.into_iter().collect();
        }
    }
    if o.proxies {
        let mut roots: Vec<String> = o.proxy_roots.clone();
        roots.extend(cache.clone());
        let g = Guard { roots, protected };
        for m in &p.media {
            let Some(px) = &m.proxy else { continue };
            if px.status == JobStatus::Running || px.status == JobStatus::Pending {
                out.skipped.push((px.path.clone(), "still being made".into()));
                continue;
            }
            let path = Path::new(&px.path);
            if !path.exists() || delete(path, &g, o.dry_run, &mut out) {
                out.proxies_dropped.push(m.id);
            }
        }
    }
    Ok(out)
}

/// Forget the proxies and analysis results `clean` deleted. An edit: use a transaction.
pub fn apply_clean(p: &mut Project, r: &CleanReport) -> EditResult<()> {
    if r.dry_run {
        return Ok(());
    }
    let ids: Vec<MediaId> = r.proxies_dropped.iter().copied().filter(|id| p.media(*id).is_some()).collect();
    p.drop_proxies(&ids)?;
    for (m, k) in &r.analysis_dropped {
        if p.media(*m).is_some() {
            p.drop_analysis(&[*m], Some(&[*k]))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::tests::scratch;
    use std::fs;

    #[test]
    fn report_and_safe_clean() {
        let d = scratch("space");
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let cache = d.join("Project Cache");
        let media_dir = d.join("Footage");
        let proxies = d.join("Proxies");
        for dir in [cache.join(RENDER_PREVIEWS), cache.join(MATTES).join("m1"), cache.join(REFRAME), cache.join("Analysis"), media_dir.clone(), proxies.clone()] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(media_dir.join("Clip.mov"), vec![0u8; 1000]).unwrap();
        fs::write(cache.join(RENDER_PREVIEWS).join("Index.json"), b"{}").unwrap();
        fs::write(cache.join(RENDER_PREVIEWS).join("1.mov"), vec![0u8; 500]).unwrap();
        // A LUT someone keeps in the render previews folder: protected even there.
        fs::write(cache.join(RENDER_PREVIEWS).join("Look.cube"), b"LUT").unwrap();
        fs::write(cache.join(MATTES).join("m1").join("1.png"), vec![0u8; 50]).unwrap();
        fs::create_dir_all(cache.join(MATTES).join("m2.part")).unwrap();
        fs::write(cache.join(MATTES).join("m2.part").join("1.png"), vec![0u8; 20]).unwrap();
        fs::write(cache.join(REFRAME).join("k.json"), vec![0u8; 30]).unwrap();
        fs::write(cache.join("Analysis").join("t.json"), vec![0u8; 40]).unwrap();
        fs::write(cache.join("x.razorproj.tmp"), vec![0u8; 7]).unwrap();
        fs::write(proxies.join("Clip.mp4"), vec![0u8; 300]).unwrap();

        let mut p = Project::new("space");
        p.settings.cache_dir = s(&cache);
        let id: MediaId = p.alloc();
        let mut analysis = std::collections::BTreeMap::new();
        analysis.insert(AnalysisKind::Transcript, AnalysisEntry { path: s(&cache.join("Analysis").join("t.json")), status: JobStatus::Done, error: None });
        p.media.push(MediaItem {
            id,
            path: s(&media_dir.join("Clip.mov")),
            name: "Clip".into(),
            bin: None,
            info: MediaInfo { kind: MediaKind::Video, duration: Time::from_secs(1.0), video: None, audio: vec![], container: "mov".into(), creation_time: None, timecode: None, file_size: 1000 },
            proxy: Some(Proxy { path: s(&proxies.join("Clip.mp4")), width: 1, height: 1, status: JobStatus::Done }),
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis,
            offline: false,
            markers: vec![],
            audio_role: None,
        });
        let lut: EffectId = p.alloc();
        let mut params = std::collections::BTreeMap::new();
        params.insert("file".to_string(), Param::new(Value::Path(s(&cache.join(RENDER_PREVIEWS).join("Look.cube")))));
        p.sequences[0].master_effects.push(EffectInstance { id: lut, kind: "razor.color.lut".into(), enabled: true, params, mask: None });

        let r = report(&p);
        assert_eq!((r.media.bytes, r.proxies.bytes, r.analysis.bytes), (1000, 300, 40));
        assert_eq!((r.render_previews.bytes, r.cache_mattes.bytes, r.reframe.bytes, r.temp.bytes), (505, 50, 30, 27));
        assert_eq!(r.other_cache.bytes, 40);

        // Dry run deletes nothing.
        let dry = clean(&p, &CleanOptions { dry_run: true, ..Default::default() }, &mut Ctl::quiet()).unwrap();
        assert_eq!(dry.freed, 529);
        assert!(cache.join(RENDER_PREVIEWS).join("1.mov").exists());

        let mut o = CleanOptions { reframe: true, proxies: true, analysis: true, ..Default::default() };
        // Proxies only go from the folders allowed for them.
        o.proxy_roots = vec![];
        let c = clean(&p, &o, &mut Ctl::quiet()).unwrap();
        assert!(!cache.join(RENDER_PREVIEWS).join("1.mov").exists());
        assert!(cache.join(RENDER_PREVIEWS).join("Look.cube").exists(), "LUT kept");
        assert!(cache.join(RENDER_PREVIEWS).is_dir(), "folder itself kept");
        assert!(cache.join(MATTES).join("m1").join("1.png").exists(), "finished mattes kept");
        assert!(!cache.join(MATTES).join("m2.part").exists(), "half-made matte gone");
        assert!(!cache.join(REFRAME).join("k.json").exists());
        assert!(!cache.join("x.razorproj.tmp").exists());
        assert!(proxies.join("Clip.mp4").exists(), "proxy outside allowed roots kept");
        assert!(media_dir.join("Clip.mov").exists());
        assert!(c.skipped.iter().any(|(p, _)| p.ends_with("Clip.mp4")));
        assert_eq!(c.analysis_dropped, vec![(id, AnalysisKind::Transcript)]);
        assert!(c.proxies_dropped.is_empty());
        apply_clean(&mut p, &c).unwrap();
        assert!(p.media[0].analysis.is_empty() && p.media[0].proxy.is_some());

        let c2 = clean(&p, &CleanOptions { proxies: true, proxy_roots: vec![s(&proxies)], ..Default::default() }, &mut Ctl::quiet()).unwrap();
        assert!(!proxies.join("Clip.mp4").exists());
        assert_eq!(c2.proxies_dropped, vec![id]);

        // A cache folder holding the media is never cleaned wholesale.
        p.settings.cache_dir = s(&d);
        assert!(cache_ok(&p).is_err());
        p.settings.cache_dir = "F:\\".into();
        assert!(cache_ok(&p).is_err());
    }
}
