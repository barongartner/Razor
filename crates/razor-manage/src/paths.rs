//! Path strings the way the project stores them (Windows paths, any slash direction, any case):
//! comparing, testing "is inside", moving a whole tree to a new root, and picking file names
//! that don't collide.

use razor_core::Project;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Comparison key: forward slashes, lower case, no trailing slash, no `.` components.
pub fn key(p: &str) -> String {
    let s = p.replace('\\', "/").to_lowercase();
    let mut parts: Vec<&str> = Vec::new();
    for (i, c) in s.split('/').enumerate() {
        if c == "." || (c.is_empty() && i > 0) {
            continue;
        }
        parts.push(c);
    }
    let mut out = parts.join("/");
    if s.starts_with("//") {
        out = format!("/{out}");
    }
    out
}

pub fn same(a: &str, b: &str) -> bool {
    key(a) == key(b)
}

/// True when `path` is `root` or inside it (whole components only, ignoring case and slashes).
pub fn is_under(path: &str, root: &str) -> bool {
    let (p, r) = (key(path), key(root));
    if r.is_empty() {
        return false;
    }
    p == r || (p.starts_with(&r) && (p.as_bytes().get(r.len()) == Some(&b'/') || r.ends_with('/')))
}

/// True for a path with a `..` component (never trusted for deletes or archive entries).
pub fn has_parent_ref(p: &str) -> bool {
    p.replace('\\', "/").split('/').any(|c| c == "..")
}

/// The separator a root uses (backslash for Windows-looking roots).
fn sep_of(root: &str) -> char {
    if root.contains('\\') || (root.len() >= 2 && root.as_bytes()[1] == b':' && !root.contains('/')) { '\\' } else { '/' }
}

/// `path` moved from under `old_root` to under `new_root`, keeping the rest of it, written with
/// `new_root`'s separator. None when `path` isn't under `old_root`.
pub fn rebase(path: &str, old_root: &str, new_root: &str) -> Option<String> {
    if !is_under(path, old_root) {
        return None;
    }
    let old_n = old_root.replace('\\', "/");
    let old_n = old_n.trim_end_matches('/');
    let p = path.replace('\\', "/");
    // Same component count, so cut by components rather than bytes (case changes can alter
    // byte lengths for non-ASCII names).
    let skip = old_n.split('/').filter(|c| !c.is_empty() && *c != ".").count();
    let rest: Vec<&str> = p.split('/').filter(|c| !c.is_empty() && *c != ".").skip(skip).collect();
    let sep = sep_of(new_root);
    let base = new_root.trim_end_matches(['\\', '/']);
    if rest.is_empty() {
        return Some(base.to_string());
    }
    Some(format!("{base}{sep}{}", rest.join(&sep.to_string())))
}

/// Rewrite every path in the project under `old_root` to sit under `new_root`. Returns how many
/// paths changed. Media found on disk afterwards are marked online.
pub fn rebase_project(p: &mut Project, old_root: &str, new_root: &str) -> usize {
    let mut n = 0;
    p.visit_paths_mut(|_, s| {
        if let Some(r) = rebase(s, old_root, new_root) {
            *s = r;
            n += 1;
        }
    });
    for m in &mut p.media {
        if m.offline && Path::new(&m.path).exists() {
            m.offline = false;
        }
    }
    n
}

/// Rewrite paths through an exact old to new map (compared by `key`). Returns how many changed.
pub fn map_project(p: &mut Project, map: &HashMap<String, String>) -> usize {
    let mut n = 0;
    p.visit_paths_mut(|_, s| {
        if let Some(r) = map.get(&key(s)) {
            if r != s {
                *s = r.clone();
                n += 1;
            }
        }
    });
    n
}

pub fn file_name(p: &str) -> &str {
    p.rsplit(['\\', '/']).next().unwrap_or(p)
}

/// (stem, extension without the dot). "clip.tar.gz" gives ("clip.tar", "gz").
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

/// A name Windows accepts: reserved characters become spaces, no trailing dots or spaces,
/// never empty, never a reserved device name.
pub fn safe_name(name: &str) -> String {
    let mut s: String = name.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { ' ' } else { c }).collect();
    while s.ends_with(['.', ' ']) {
        s.pop();
    }
    let s = s.trim_start().to_string();
    let upper = s.to_uppercase();
    let stem = upper.split('.').next().unwrap_or("");
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    if s.is_empty() {
        "Untitled".into()
    } else if reserved.contains(&stem) {
        format!("{s} File")
    } else {
        s
    }
}

/// Hands out file names inside one folder without collisions (ignoring case): "Clip.mov",
/// then "Clip 2.mov", "Clip 3.mov".
#[derive(Default, Debug)]
pub struct Names {
    taken: HashSet<String>,
}

impl Names {
    pub fn new() -> Names {
        Names::default()
    }
    /// Also avoid names already in `dir` on disk.
    pub fn with_dir(dir: &Path) -> Names {
        let mut n = Names::new();
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                n.taken.insert(e.file_name().to_string_lossy().to_lowercase());
            }
        }
        n
    }
    pub fn reserve(&mut self, name: &str) {
        self.taken.insert(name.to_lowercase());
    }
    pub fn take(&mut self, stem: &str, ext: &str) -> String {
        let stem = safe_name(stem);
        let dot = if ext.is_empty() { String::new() } else { format!(".{ext}") };
        let mut name = format!("{stem}{dot}");
        let mut n = 2;
        while self.taken.contains(&name.to_lowercase()) {
            name = format!("{stem} {n}{dot}");
            n += 1;
        }
        self.taken.insert(name.to_lowercase());
        name
    }
}

/// `dir` joined with `name`, as a string with the platform's separator.
pub fn join(dir: &Path, name: &str) -> String {
    dir.join(name).to_string_lossy().into_owned()
}

/// Absolute version of a folder the user picked (relative paths are taken from the current
/// directory). Doesn't touch the disk otherwise.
pub fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(p)).unwrap_or_else(|_| p.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_under() {
        assert_eq!(key(r"C:\Users\Baron\.\Videos\"), "c:/users/baron/videos");
        assert!(same(r"C:\a\B.mov", "c:/A/b.MOV"));
        assert!(is_under(r"F:\Space\Razor\Cache\Render Previews\1.mov", r"f:/space/razor/cache"));
        assert!(is_under(r"F:\Space\Razor\Cache", r"F:\Space\Razor\Cache\"));
        assert!(!is_under(r"F:\Space\Razor\Cache2\x", r"F:\Space\Razor\Cache"));
        assert!(!is_under(r"F:\x", ""));
        assert!(has_parent_ref(r"F:\Cache\..\Music\a.mp3"));
        assert!(!has_parent_ref(r"F:\Cache\a..b.mp3"));
    }

    #[test]
    fn rebase_keeps_the_tail() {
        assert_eq!(rebase(r"D:\Old Bundle\Media\Clip 1.mov", r"d:/old bundle", r"F:\Restored").as_deref(), Some(r"F:\Restored\Media\Clip 1.mov"));
        assert_eq!(rebase("/home/b/x/Media/a.mov", "/home/b/x", "/srv/y/").as_deref(), Some("/srv/y/Media/a.mov"));
        assert_eq!(rebase(r"D:\Old Bundle", r"D:\Old Bundle\", r"E:\N").as_deref(), Some(r"E:\N"));
        assert_eq!(rebase(r"D:\Old Bundle2\a.mov", r"D:\Old Bundle", r"E:\N"), None);
        // Non-ASCII names whose case change alters byte length survive.
        assert_eq!(rebase(r"D:\ÉQUIPE\İ\a.mov", r"d:\équipe", r"E:\N").as_deref(), Some(r"E:\N\İ\a.mov"));
    }

    #[test]
    fn names_never_collide() {
        let mut n = Names::new();
        assert_eq!(n.take("IMG_0420", "MOV"), "IMG_0420.MOV");
        assert_eq!(n.take("img_0420", "mov"), "img_0420 2.mov");
        assert_eq!(n.take("IMG_0420", "MOV"), "IMG_0420 3.MOV");
        assert_eq!(n.take("a:b?", "cube"), "a b.cube");
        assert_eq!(n.take("CON", "mp4"), "CON File.mp4");
        assert_eq!(n.take("...", ""), "Untitled");
        assert_eq!(split_ext("Clip 1.final.mov"), ("Clip 1.final", "mov"));
        assert_eq!(split_ext(".hidden"), (".hidden", ""));
    }
}
