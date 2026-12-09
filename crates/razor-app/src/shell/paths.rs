//! Where Razor keeps its files. Everything lives under F:\Space\Razor (C: is full); on a machine
//! without that folder it falls back to the per-user data folder.

use std::path::PathBuf;

pub fn root() -> PathBuf {
    let f = PathBuf::from(r"F:\Space\Razor");
    if f.is_dir() {
        return f;
    }
    directories::ProjectDirs::from("", "", "Razor").map(|d| d.data_dir().to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
}

pub fn autosave_dir() -> PathBuf {
    root().join("Autosave")
}

pub fn settings_dir() -> PathBuf {
    root().join("Settings")
}

pub fn settings_file() -> PathBuf {
    settings_dir().join("Settings.json")
}

pub fn projects_dir() -> PathBuf {
    root().join("Projects")
}
