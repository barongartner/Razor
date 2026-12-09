//! The .razorproj file type, registered per user under HKCU\Software\Classes (no admin):
//!
//! ```text
//! .razorproj                         (default) = Razor.Project
//! .razorproj\OpenWithProgids         Razor.Project = ""
//! Razor.Project                      (default) = Razor Project, FriendlyTypeName = Razor Project
//! Razor.Project\DefaultIcon          (default) = "<exe>",-2   (icon resource 2, see build.rs)
//! Razor.Project\shell\open\command   (default) = "<exe>" "%1"
//! ```
//!
//! Razor writes these at startup only when one is missing or names another exe, then tells
//! Explorer (SHChangeNotify). Edit > Preferences turns it off, which also removes the keys
//! when they point at this exe. The plan here is plain data so it's tested on Linux; the
//! registry calls are in `win.rs`.

use std::path::{Path, PathBuf};

pub const PROG_ID: &str = "Razor.Project";
pub const TYPE_NAME: &str = "Razor Project";

/// One registry value under HKCU\Software\Classes. `name` "" is the key's default value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Value {
    pub key: String,
    pub name: String,
    pub data: String,
}

fn v(key: &str, name: &str, data: &str) -> Value {
    Value { key: key.into(), name: name.into(), data: data.into() }
}

/// Where the project icon comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Icon resource 2 in the exe (build.rs embeds it).
    Resource,
    /// A .ico file (next to the exe, when the exe has no resources).
    File(PathBuf),
    None,
}

/// Every value the association needs for `exe`.
pub fn wanted(exe: &Path, icon: &Icon) -> Vec<Value> {
    let ext = format!(".{}", razor_core::PROJECT_EXT);
    let exe = exe.display().to_string();
    let mut out = vec![
        v(&ext, "", PROG_ID),
        v(&format!("{ext}\\OpenWithProgids"), PROG_ID, ""),
        v(PROG_ID, "", TYPE_NAME),
        v(PROG_ID, "FriendlyTypeName", TYPE_NAME),
        v(&format!("{PROG_ID}\\shell\\open\\command"), "", &format!("\"{exe}\" \"%1\"")),
    ];
    match icon {
        Icon::Resource => out.push(v(&format!("{PROG_ID}\\DefaultIcon"), "", &format!("\"{exe}\",-2"))),
        Icon::File(p) => out.push(v(&format!("{PROG_ID}\\DefaultIcon"), "", &p.display().to_string())),
        Icon::None => {}
    }
    out
}

/// The values that differ from what's there now (`read` returns the current data, None when
/// missing). Empty when the association already points at this exe.
pub fn changes(wanted: &[Value], read: impl Fn(&str, &str) -> Option<String>) -> Vec<Value> {
    wanted.iter().filter(|w| read(&w.key, &w.name).as_deref() != Some(w.data.as_str())).cloned().collect()
}

/// The exe the registered open command runs, if any (`"C:\x\Razor.exe" "%1"` gives `C:\x\Razor.exe`).
pub fn command_exe(command: &str) -> Option<PathBuf> {
    let c = command.trim();
    let exe = match c.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => c.split_whitespace().next()?,
    };
    (!exe.is_empty()).then(|| PathBuf::from(exe))
}

/// True when the registered command runs `exe` (paths compare without case, as on Windows).
pub fn points_at(command: Option<&str>, exe: &Path) -> bool {
    command.and_then(command_exe).is_some_and(|c| c.to_string_lossy().eq_ignore_ascii_case(&exe.to_string_lossy()))
}

/// A cargo build output (target\release\Razor.exe and the like) must not take over the file
/// type from the Razor Baron uses: cargo puts CACHEDIR.TAG at the top of every target folder.
pub fn is_dev_build(exe: &Path) -> bool {
    exe.ancestors().skip(1).take(4).any(|d| d.join("CACHEDIR.TAG").is_file() || d.join(".rustc_info.json").is_file())
}

/// Should this run touch the registry at all?
pub fn should_register(enabled: bool, exe: &Path, shot: bool, env_off: bool) -> Result<(), &'static str> {
    if !enabled {
        return Err("turned off in Preferences");
    }
    if shot {
        return Err("screenshot run");
    }
    if env_off {
        return Err("RAZOR_NO_ASSOC is set");
    }
    if is_dev_build(exe) {
        return Err("a cargo build, not an installed Razor");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const EXE: &str = r"F:\Space\Razor\Release\Razor.exe";

    #[test]
    fn a_fresh_machine_gets_every_value() {
        let w = wanted(Path::new(EXE), &Icon::Resource);
        assert_eq!(changes(&w, |_, _| None), w);
        let cmd = w.iter().find(|x| x.key.ends_with("command")).unwrap();
        assert_eq!(cmd.data, format!("\"{EXE}\" \"%1\""));
        let icon = w.iter().find(|x| x.key.ends_with("DefaultIcon")).unwrap();
        assert_eq!(icon.data, format!("\"{EXE}\",-2"));
        assert!(w.iter().any(|x| x.key == ".razorproj" && x.data == PROG_ID));
    }

    #[test]
    fn nothing_changes_when_it_already_points_here() {
        let w = wanted(Path::new(EXE), &Icon::Resource);
        let reg: HashMap<(String, String), String> = w.iter().map(|x| ((x.key.clone(), x.name.clone()), x.data.clone())).collect();
        assert!(changes(&w, |k, n| reg.get(&(k.to_string(), n.to_string())).cloned()).is_empty());
        // Another exe: the command and the icon move over, the shared values stay.
        let other = wanted(Path::new(r"D:\Old\Razor.exe"), &Icon::Resource);
        let c = changes(&other, |k, n| reg.get(&(k.to_string(), n.to_string())).cloned());
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn an_icon_file_or_none() {
        let w = wanted(Path::new(EXE), &Icon::File(PathBuf::from(r"F:\R\razor-project.ico")));
        assert!(w.iter().any(|x| x.key.ends_with("DefaultIcon") && x.data == r"F:\R\razor-project.ico"));
        assert!(!wanted(Path::new(EXE), &Icon::None).iter().any(|x| x.key.ends_with("DefaultIcon")));
    }

    #[test]
    fn reading_the_exe_back_from_a_command() {
        assert_eq!(command_exe(r#""C:\a b\Razor.exe" "%1""#), Some(PathBuf::from(r"C:\a b\Razor.exe")));
        assert_eq!(command_exe(r"C:\x\Razor.exe %1"), Some(PathBuf::from(r"C:\x\Razor.exe")));
        assert_eq!(command_exe("  "), None);
        assert!(points_at(Some(r#""f:\space\razor\release\razor.EXE" "%1""#), Path::new(EXE)));
        assert!(!points_at(Some(r#""D:\Razor.exe" "%1""#), Path::new(EXE)));
        assert!(!points_at(None, Path::new(EXE)));
    }

    #[test]
    fn cargo_builds_and_shots_stay_out_of_the_registry() {
        let d = std::env::temp_dir().join(format!("razor-assoc-{}", std::process::id()));
        let exe_dir = d.join("x86_64-pc-windows-gnu").join("release");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::write(d.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55").unwrap();
        let exe = exe_dir.join("Razor.exe");
        assert!(is_dev_build(&exe));
        assert!(should_register(true, &exe, false, false).is_err());
        assert!(!is_dev_build(Path::new("/nowhere/Release/Razor.exe")));
        assert!(should_register(true, Path::new("/nowhere/Release/Razor.exe"), false, false).is_ok());
        assert!(should_register(false, Path::new("/nowhere/Razor.exe"), false, false).is_err());
        assert!(should_register(true, Path::new("/nowhere/Razor.exe"), true, false).is_err());
        assert!(should_register(true, Path::new("/nowhere/Razor.exe"), false, true).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
