//! What a command line asks for: `Razor.exe <file.razorproj>` opens that project, any other
//! path is imported into the open project. Explorer passes one file per launch ("%1"), and a
//! multi-file "Open with" or a drag onto the exe passes several.

use razor_core::PROJECT_EXT;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Files a launch hands to Razor. Paths are absolute once `resolve` ran, so a second instance
/// started in another folder can pass them on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    /// The project to open (the first `.razorproj` on the line; later ones are ignored).
    pub project: Option<PathBuf>,
    /// Media to import, in command line order.
    pub imports: Vec<PathBuf>,
}

/// Flags Razor reads itself; everything else starting with `-` is skipped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    /// `--new-instance`: run a separate Razor even if one is open.
    pub new_instance: bool,
}

pub fn is_project(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(PROJECT_EXT))
}

impl Launch {
    /// Read the arguments after the exe name.
    pub fn parse<S: AsRef<str>>(args: &[S]) -> (Launch, Flags) {
        let mut l = Launch::default();
        let mut f = Flags::default();
        for a in args {
            let a = a.as_ref();
            if a.is_empty() {
                continue;
            }
            if a.starts_with('-') {
                if a == "--new-instance" {
                    f.new_instance = true;
                }
                continue;
            }
            let p = PathBuf::from(a);
            if is_project(&p) {
                if l.project.is_none() {
                    l.project = Some(p);
                }
            } else {
                l.imports.push(p);
            }
        }
        (l, f)
    }

    pub fn is_empty(&self) -> bool {
        self.project.is_none() && self.imports.is_empty()
    }

    /// Make every path absolute against `cwd`.
    pub fn resolve(mut self, cwd: &Path) -> Launch {
        let abs = |p: PathBuf| if p.is_absolute() { p } else { cwd.join(p) };
        self.project = self.project.map(abs);
        self.imports = self.imports.into_iter().map(abs).collect();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_opens_and_media_imports() {
        let (l, f) = Launch::parse(&["clip.mov", "Edit.RAZORPROJ", "b.wav", "other.razorproj"]);
        assert_eq!(l.project, Some(PathBuf::from("Edit.RAZORPROJ")));
        assert_eq!(l.imports, vec![PathBuf::from("clip.mov"), PathBuf::from("b.wav")]);
        assert!(!f.new_instance);
    }

    #[test]
    fn flags_are_not_files() {
        let (l, f) = Launch::parse(&["--new-instance", "-x", ""]);
        assert!(l.is_empty());
        assert!(f.new_instance);
    }

    #[test]
    fn relative_paths_resolve_against_the_launch_folder() {
        let (l, _) = Launch::parse(&["a.razorproj", "sub/b.mov"]);
        let cwd = std::env::temp_dir();
        let r = l.resolve(&cwd);
        assert_eq!(r.project, Some(cwd.join("a.razorproj")));
        assert_eq!(r.imports, vec![cwd.join("sub/b.mov")]);
        let abs = cwd.join("c.mov");
        let (l, _) = Launch::parse(&[abs.to_str().unwrap()]);
        assert_eq!(l.resolve(Path::new("elsewhere")).imports, vec![abs]);
    }
}
