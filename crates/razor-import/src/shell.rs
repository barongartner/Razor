//! Phones and cameras over USB through the Windows Shell, in process (no PowerShell, no helper
//! processes left behind).
//!
//! An iPhone that's unlocked and trusted shows up under This PC as "Apple iPhone", a Windows
//! Portable Device with no drive letter. `list_devices` finds those (anything under This PC
//! that isn't a file system folder and has a device path). `ShellDevice` walks one with
//! `IShellItem` / `IEnumShellItems`, reads each file as an `IStream` (`BHID_Stream`, read only),
//! and falls back to the Windows copy engine (`IFileOperation`, the synchronous version of
//! what `Folder.CopyHere` does) for a device that won't hand out streams.
//!
//! Nothing here writes to a device: the only calls are enumerate, read properties, open a read
//! stream, and copy *from* it to a folder on this PC.
//!
//! `ShellDevice` initializes COM on the thread that makes it and must stay on that thread.

use crate::date::filetime_to_local;
use crate::device::{is_apple_name, DeviceSource, Node};
use crate::hash::Cancelled;
use crate::CancelToken;
use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::marker::PhantomData;
use std::path::Path;
use std::time::Duration;
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Storage::EnhancedStorage::{PKEY_DateCreated, PKEY_DateModified, PKEY_FileName, PKEY_Size};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IStream, CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_STREAM};
use windows::Win32::UI::Shell::{
    FileOperation, IEnumShellItems, IFileOperation, IShellItem, IShellItem2, SHCreateItemFromParsingName, SHGetKnownFolderItem, BHID_EnumItems, BHID_Stream,
    FOF_NO_UI, FOLDERID_ComputerFolder, KF_FLAG_DEFAULT, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
};

/// COM for the current thread, undone on drop. Not Send: COM init is per thread.
struct Com {
    uninit: bool,
    _thread: PhantomData<*const ()>,
}

impl Com {
    fn init() -> Com {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        // RPC_E_CHANGED_MODE: the thread is already in another apartment; use it as it is.
        Com { uninit: hr.is_ok(), _thread: PhantomData }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

fn take(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

fn item<T: Interface>(id: &str) -> anyhow::Result<T> {
    let h = HSTRING::from(id);
    unsafe { SHCreateItemFromParsingName(PCWSTR(h.as_ptr()), None) }.with_context(|| format!("can't find {id} (unplugged or locked?)"))
}

fn kids(it: &IShellItem) -> anyhow::Result<Vec<IShellItem2>> {
    let e: IEnumShellItems = unsafe { it.BindToHandler(None, &BHID_EnumItems) }?;
    let mut out = Vec::new();
    loop {
        let mut buf: [Option<IShellItem>; 32] = std::array::from_fn(|_| None);
        let mut n = 0u32;
        unsafe { e.Next(&mut buf, Some(&mut n as *mut u32)) }?;
        if n == 0 {
            break;
        }
        for x in buf.into_iter().take(n as usize).flatten() {
            out.push(x.cast::<IShellItem2>()?);
        }
    }
    Ok(out)
}

fn filetime(it: &IShellItem2, key: &PROPERTYKEY) -> Option<crate::date::LocalDateTime> {
    let f = unsafe { it.GetFileTime(key) }.ok()?;
    filetime_to_local((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64)
}

fn node(it: &IShellItem2) -> anyhow::Result<Node> {
    let id = take(unsafe { it.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) }?);
    let disp = unsafe { it.GetDisplayName(SIGDN_NORMALDISPLAY) }.map(take).unwrap_or_default();
    let attrs = unsafe { it.GetAttributes(SFGAO_FOLDER | SFGAO_STREAM) }?;
    let is_folder = (attrs & SFGAO_FOLDER).0 != 0 && (attrs & SFGAO_STREAM).0 == 0;
    // Files: System.FileName keeps the extension even when Explorer hides extensions.
    let fname = if is_folder { String::new() } else { unsafe { it.GetString(&PKEY_FileName) }.map(take).unwrap_or_default() };
    let name = if fname.contains('.') || (!fname.is_empty() && !disp.contains('.')) { fname } else { disp };
    let size = if is_folder { None } else { unsafe { it.GetUInt64(&PKEY_Size) }.ok().filter(|s| *s > 0) };
    // A copied file's created date is when it was copied; the earlier of the two is the real one.
    let date = if is_folder {
        None
    } else {
        match (filetime(it, &PKEY_DateCreated), filetime(it, &PKEY_DateModified)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    };
    Ok(Node { id, name, is_folder, size, date })
}

/// A phone or camera under This PC.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceSummary {
    /// "Apple iPhone".
    pub name: String,
    /// Shell parsing name; hand it to `ShellDevice::open`.
    pub id: String,
    pub apple: bool,
    /// Top-level storages ("Internal Storage"). Empty for a locked or untrusted iPhone.
    pub storages: Vec<String>,
}

/// Every portable device (phones, cameras, media players) plugged in right now. Reads only.
pub fn list_devices() -> anyhow::Result<Vec<DeviceSummary>> {
    let _com = Com::init();
    let pc: IShellItem = unsafe { SHGetKnownFolderItem(&FOLDERID_ComputerFolder, KF_FLAG_DEFAULT, None) }.context("opening This PC")?;
    let mut out = Vec::new();
    for k in kids(&pc)? {
        let Ok(attrs) = (unsafe { k.GetAttributes(SFGAO_FILESYSTEM | SFGAO_FOLDER) }) else { continue };
        if (attrs & SFGAO_FILESYSTEM).0 != 0 || (attrs & SFGAO_FOLDER).0 == 0 {
            continue;
        }
        let Ok(id) = (unsafe { k.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) }).map(take) else { continue };
        if !id.contains(r"\\?\") {
            continue; // not a device (Network, Control Panel and the like)
        }
        let name = take(unsafe { k.GetDisplayName(SIGDN_NORMALDISPLAY) }?);
        let storages = kids(&k.cast()?)
            .map(|v| v.iter().filter_map(|s| node(s).ok()).filter(|n| n.is_folder).map(|n| n.name).collect())
            .unwrap_or_default();
        let apple = is_apple_name(&name) || id.to_ascii_lowercase().contains("vid_05ac");
        out.push(DeviceSummary { name, id, apple, storages });
    }
    Ok(out)
}

/// One device (or any Shell folder) as a `DeviceSource`.
pub struct ShellDevice {
    name: String,
    root: String,
    apple: bool,
    _com: Com,
}

impl ShellDevice {
    /// Open by Shell parsing name (`DeviceSummary::id`), or a folder path.
    pub fn open(id: &str) -> anyhow::Result<ShellDevice> {
        let com = Com::init();
        let it: IShellItem2 = item(id)?;
        let n = node(&it)?;
        let name = take(unsafe { it.GetDisplayName(SIGDN_NORMALDISPLAY) }?);
        let name = if name.is_empty() { n.name } else { name };
        let apple = is_apple_name(&name) || id.to_ascii_lowercase().contains("vid_05ac");
        Ok(ShellDevice { name, root: n.id, apple, _com: com })
    }

    /// The first device whose name contains `name` (any case), e.g. "iPhone".
    pub fn find(name: &str) -> anyhow::Result<ShellDevice> {
        let want = name.to_lowercase();
        let devs = list_devices()?;
        let Some(d) = devs.iter().find(|d| d.name.to_lowercase().contains(&want)) else {
            let seen: Vec<&str> = devs.iter().map(|d| d.name.as_str()).collect();
            bail!("no device called {name} under This PC (plugged in: {}). Unlock it and tap Trust.", if seen.is_empty() { "none".to_string() } else { seen.join(", ") });
        };
        ShellDevice::open(&d.id)
    }

    /// Call it something else in folder names and the manifest.
    pub fn named(mut self, name: &str) -> ShellDevice {
        self.name = name.to_string();
        self
    }
}

struct StreamReader(IStream);

impl Read for StreamReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut got = 0u32;
        let want = buf.len().min(u32::MAX as usize) as u32;
        let hr = unsafe { self.0.Read(buf.as_mut_ptr() as *mut _, want, Some(&mut got as *mut u32)) };
        // S_FALSE (fewer bytes than asked) is the end of the file, not an error.
        hr.ok().map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(got as usize)
    }
}

impl DeviceSource for ShellDevice {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_apple(&self) -> bool {
        self.apple
    }

    fn root(&self) -> anyhow::Result<Node> {
        let it: IShellItem2 = item(&self.root)?;
        let mut n = node(&it)?;
        n.name = self.name.clone();
        n.is_folder = true;
        Ok(n)
    }

    fn children(&self, folder: &Node) -> anyhow::Result<Vec<Node>> {
        let it: IShellItem = item(&folder.id)?;
        // An entry whose properties can't be read is left out rather than failing the folder.
        Ok(kids(&it)?.iter().filter_map(|k| node(k).ok()).collect())
    }

    fn open(&self, file: &Node) -> anyhow::Result<Box<dyn Read + '_>> {
        let it: IShellItem = item(&file.id)?;
        let s: IStream = unsafe { it.BindToHandler(None, &BHID_Stream) }.with_context(|| format!("{} won't open {} as a stream", self.name, file.name))?;
        Ok(Box::new(StreamReader(s)))
    }

    /// The Windows copy engine on its own thread. Progress comes from watching the file grow;
    /// cancel takes effect when that file is done (the engine can't be stopped from outside).
    fn copy_to(&self, file: &Node, dest: &Path, progress: &mut dyn FnMut(u64), cancel: &CancelToken) -> anyhow::Result<()> {
        let src = file.id.clone();
        let dir = dest.parent().context("no destination folder")?.to_string_lossy().into_owned();
        let name = dest.file_name().context("no destination name")?.to_string_lossy().into_owned();
        let job = std::thread::spawn(move || -> anyhow::Result<()> {
            let _com = Com::init();
            let from: IShellItem = item(&src)?;
            let to: IShellItem = item(&dir)?;
            let h = HSTRING::from(name.as_str());
            unsafe {
                let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
                op.SetOperationFlags(FOF_NO_UI)?;
                op.CopyItem(&from, &to, PCWSTR(h.as_ptr()), None)?;
                op.PerformOperations()?;
                if op.GetAnyOperationsAborted()?.as_bool() {
                    bail!("Windows stopped the copy");
                }
            }
            Ok(())
        });
        while !job.is_finished() {
            std::thread::sleep(Duration::from_millis(250));
            if let Ok(m) = std::fs::metadata(dest) {
                progress(m.len());
            }
        }
        job.join().map_err(|_| anyhow::anyhow!("the copy thread crashed"))??;
        if cancel.is_cancelled() {
            let _ = std::fs::remove_file(dest);
            return Err(Cancelled.into());
        }
        let len = std::fs::metadata(dest).with_context(|| format!("the copy engine finished without writing {}", dest.display()))?.len();
        progress(len);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::scan;
    use crate::folder::FolderDevice;
    use crate::testutil::*;

    #[test]
    fn shell_walks_a_fake_iphone_like_the_folder_source() {
        let dir = scratch("shell");
        let root = fake_iphone(&dir);
        let shell = ShellDevice::open(&root.to_string_lossy()).unwrap();
        assert_eq!(shell.name(), "Apple iPhone");
        assert!(shell.is_apple());
        let a = scan(&shell).unwrap();
        let b = scan(&FolderDevice::new(&root, "Apple iPhone")).unwrap();
        let key = |l: &crate::device::DeviceListing| -> Vec<(String, crate::device::ItemKind, Option<u64>, bool, Option<String>)> {
            l.items.iter().map(|i| (i.path.clone(), i.kind, i.node.size, i.live_photo, i.node.date.map(|d| d.to_string()))).collect()
        };
        assert_eq!(key(&a), key(&b));
        assert_eq!(a.storages, ["Internal Storage"]);
        assert_eq!(a.folders.len(), 3);

        // Streams read the same bytes as the file.
        let it = a.item(r"Internal Storage\202612_a\IMG_0001.MOV").unwrap();
        let mut got = Vec::new();
        shell.open(&it.node).unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got, std::fs::read(&it.node.id).unwrap_or_else(|_| std::fs::read(root.join(r"Internal Storage\202612_a\IMG_0001.MOV")).unwrap()));

        // And the copy engine fallback lands the same bytes under the name asked for.
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let dest = out.join("IMG_0001.MOV.razor-part");
        let mut last = 0;
        shell.copy_to(&it.node, &dest, &mut |n| last = n, &CancelToken::new()).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), got);
        assert_eq!(last, got.len() as u64);
        // The source is untouched.
        assert!(root.join(r"Internal Storage\202612_a\IMG_0001.MOV").exists());
    }

    #[test]
    fn lists_devices_without_touching_them() {
        // Whatever is plugged in: drives and folders never show up, only portable devices.
        let devs = list_devices().unwrap();
        for d in &devs {
            assert!(d.id.contains(r"\\?\"), "{d:?}");
            eprintln!("device: {} apple={} storages={:?}", d.name, d.apple, d.storages);
        }
    }
}
