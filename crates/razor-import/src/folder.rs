//! A folder on disk as a device: an SD card or a camera that mounts as a drive, a folder of
//! footage someone handed over, and the fake iPhone tree the tests use. Read only.

use crate::date::system_time_to_local;
use crate::device::{DeviceSource, Node};
use anyhow::Context;
use std::io::Read;
use std::path::{Path, PathBuf};

pub struct FolderDevice {
    name: String,
    root: PathBuf,
    sizes: bool,
    dates: bool,
}

impl FolderDevice {
    /// `name` is what the device is called in folder names and the manifest ("Canon EOS R6").
    pub fn new(root: impl Into<PathBuf>, name: impl Into<String>) -> FolderDevice {
        FolderDevice { name: name.into(), root: root.into(), sizes: true, dates: true }
    }

    /// List no dates, like a device that only has month folders to go on.
    pub fn without_dates(mut self) -> FolderDevice {
        self.dates = false;
        self
    }

    /// Named after the folder (or "Drive E" for a drive root).
    pub fn at(root: impl Into<PathBuf>) -> FolderDevice {
        let root = root.into();
        let name = folder_label(&root);
        FolderDevice::new(root, name)
    }

    /// List every size as unknown, the way an iPhone does over USB.
    pub fn without_sizes(mut self) -> FolderDevice {
        self.sizes = false;
        self
    }

    pub fn root_path(&self) -> &Path {
        &self.root
    }
}

/// A folder's name, or `Drive E` for `E:\`.
pub fn folder_label(p: &Path) -> String {
    match p.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => {
            let s = p.to_string_lossy();
            let letter = s.chars().next().filter(|c| c.is_ascii_alphabetic()).map(|c| c.to_ascii_uppercase());
            letter.map(|c| format!("Drive {c}")).unwrap_or_else(|| "Folder".to_string())
        }
    }
}

impl DeviceSource for FolderDevice {
    fn name(&self) -> &str {
        &self.name
    }

    fn root(&self) -> anyhow::Result<Node> {
        anyhow::ensure!(self.root.is_dir(), "{} isn't a folder", self.root.display());
        Ok(Node { id: self.root.to_string_lossy().into_owned(), name: self.name.clone(), is_folder: true, size: None, date: None })
    }

    fn children(&self, folder: &Node) -> anyhow::Result<Vec<Node>> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(&folder.id).with_context(|| format!("listing {}", folder.id))? {
            let e = e?;
            let Ok(md) = e.metadata() else { continue };
            out.push(Node {
                id: e.path().to_string_lossy().into_owned(),
                name: e.file_name().to_string_lossy().into_owned(),
                is_folder: md.is_dir(),
                size: (self.sizes && md.is_file()).then_some(md.len()),
                date: if self.dates && md.is_file() { md.modified().ok().and_then(system_time_to_local) } else { None },
            });
        }
        Ok(out)
    }

    fn open(&self, file: &Node) -> anyhow::Result<Box<dyn Read + '_>> {
        Ok(Box::new(std::fs::File::open(&file.id).with_context(|| format!("opening {}", file.id))?))
    }
}
