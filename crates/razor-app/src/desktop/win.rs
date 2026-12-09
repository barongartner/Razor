//! The Windows calls behind `desktop`: the HKCU file association, Explorer's change notice, the
//! jump list (ICustomDestinationList), bringing the running Razor forward, and the process
//! start time. Everything that decides what to do lives in the portable modules.

use super::assoc::{self, Icon, Value};
use super::jumplist::Item;
use std::path::Path;
use std::time::Duration;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, FILETIME, HWND, LPARAM, PROPERTYKEY};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW};
use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible, RT_GROUP_ICON, SW_RESTORE, SetForegroundWindow, ShowWindow,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};

const CLASSES: &str = r"Software\Classes";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn full_key(key: &str) -> HSTRING {
    HSTRING::from(format!("{CLASSES}\\{key}"))
}

/// A REG_SZ under HKCU\Software\Classes, None when the key or value is missing.
pub fn read(key: &str, name: &str) -> Option<String> {
    let (k, n) = (full_key(key), HSTRING::from(name));
    let mut buf = vec![0u16; 1024];
    let mut bytes = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, &k, &n, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut bytes)) };
    if r.is_err() {
        return None;
    }
    let len = (bytes as usize / 2).saturating_sub(1).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn write(v: &Value) -> Result<(), String> {
    let (k, n) = (full_key(&v.key), HSTRING::from(v.name.as_str()));
    let data = wide(&v.data);
    let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &k, &n, REG_SZ.0, Some(data.as_ptr().cast()), (data.len() * 2) as u32) };
    if r.is_err() { Err(format!("HKCU\\{CLASSES}\\{} {:?}: {:?}", v.key, v.name, r)) } else { Ok(()) }
}

/// Does Razor.exe carry icon resource 2 (the project icon build.rs embeds)?
fn exe_has_doc_icon() -> bool {
    let h = unsafe { windows::Win32::System::LibraryLoader::FindResourceW(None, PCWSTR(2usize as *const u16), RT_GROUP_ICON) };
    !h.is_invalid()
}

/// The project icon: the exe's own resource, else a .ico next to the exe (the portable
/// folder's assets\app\razor-project.ico or razor-project.ico beside it).
pub fn doc_icon(exe: &Path) -> Icon {
    if exe_has_doc_icon() {
        return Icon::Resource;
    }
    let dir = exe.parent().unwrap_or(Path::new("."));
    [dir.join("razor-project.ico"), dir.join("assets").join("app").join("razor-project.ico")].into_iter().find(|p| p.is_file()).map(Icon::File).unwrap_or(Icon::None)
}

/// Point .razorproj at `exe` when it doesn't already. Returns how many values were written.
pub fn register(exe: &Path) -> Result<usize, String> {
    let want = assoc::wanted(exe, &doc_icon(exe));
    let todo = assoc::changes(&want, read);
    for v in &todo {
        write(v)?;
    }
    if !todo.is_empty() {
        notify();
    }
    Ok(todo.len())
}

/// Remove the association, but only when it runs this exe (a Razor elsewhere keeps its own).
pub fn unregister(exe: &Path) -> Result<bool, String> {
    let cmd = read(&format!("{}\\shell\\open\\command", assoc::PROG_ID), "");
    if !assoc::points_at(cmd.as_deref(), exe) {
        return Ok(false);
    }
    let ext = format!(".{}", razor_core::PROJECT_EXT);
    unsafe {
        let r = RegDeleteTreeW(HKEY_CURRENT_USER, &full_key(assoc::PROG_ID));
        if r.is_err() && r != ERROR_FILE_NOT_FOUND {
            return Err(format!("deleting {}: {r:?}", assoc::PROG_ID));
        }
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &full_key(&format!("{ext}\\OpenWithProgids")), &HSTRING::from(assoc::PROG_ID));
        if read(&ext, "").as_deref() == Some(assoc::PROG_ID) {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &full_key(&ext), &HSTRING::new());
        }
    }
    notify();
    Ok(true)
}

/// Tell Explorer that file associations changed (new icons and open commands show at once).
fn notify() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Let process `pid` take the foreground (only the foreground process may grant it).
pub fn allow_foreground(pid: u32) {
    let _ = unsafe { AllowSetForegroundWindow(pid) };
}

/// Restore and raise process `pid`'s main window (called by the launch that has the foreground).
pub fn bring_to_front(pid: u32) -> bool {
    struct Find {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let f = unsafe { &mut *(lp.0 as *mut Find) };
        let mut owner_pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner_pid)) };
        let top = unsafe { GetWindow(hwnd, GW_OWNER) }.map(|o| o.is_invalid()).unwrap_or(true);
        if owner_pid == f.pid && top && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            f.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut f = Find { pid, found: None };
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize)) };
    let Some(hwnd) = f.found else { return false };
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd).as_bool()
    }
}

fn filetime_100ns(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// How long ago this process was created (counts the DLL loading before `main`).
pub fn process_age() -> Option<Duration> {
    use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    let now = unsafe { GetSystemTimeAsFileTime() };
    let d = filetime_100ns(now).checked_sub(filetime_100ns(created))?;
    Some(Duration::from_nanos(d * 100))
}

/// PKEY_Title as a VT_LPWSTR. The string stays owned by `_buf`; SetValue copies it.
struct Title {
    _buf: Vec<u16>,
    pv: PROPVARIANT,
}

fn title(s: &str) -> Title {
    use windows::Win32::System::Variant::VT_LPWSTR;
    let mut buf = wide(s);
    let pv = PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 { vt: VT_LPWSTR, wReserved1: 0, wReserved2: 0, wReserved3: 0, Anonymous: PROPVARIANT_0_0_0 { pwszVal: PWSTR(buf.as_mut_ptr()) } }),
        },
    };
    Title { _buf: buf, pv }
}

/// Arguments of the links the user removed from the jump list (they may not be added back).
fn removed_args(removed: &IObjectArray) -> Vec<String> {
    let mut out = Vec::new();
    let n = unsafe { removed.GetCount() }.unwrap_or(0);
    for i in 0..n {
        if let Ok(link) = unsafe { removed.GetAt::<IShellLinkW>(i) } {
            let mut buf = vec![0u16; 2048];
            if unsafe { link.GetArguments(&mut buf) }.is_ok() {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                out.push(String::from_utf16_lossy(&buf[..len]));
            }
        }
    }
    out
}

/// Replace the jump list's "Recent projects" category. Runs COM on the calling thread.
pub fn set_jump_list(items: &[Item]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_w = HSTRING::from(exe.as_os_str());
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = (|| -> windows::core::Result<()> {
            let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
            let mut slots = 0u32;
            let removed: IObjectArray = list.BeginList(&mut slots)?;
            let skip = removed_args(&removed);
            let coll: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
            let mut added = 0;
            for it in items.iter().filter(|it| !skip.contains(&it.args)).take(slots.max(1) as usize) {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                link.SetPath(&exe_w)?;
                link.SetArguments(&HSTRING::from(it.args.as_str()))?;
                link.SetDescription(&HSTRING::from(it.path.display().to_string()))?;
                link.SetIconLocation(&exe_w, 1)?;
                let store: IPropertyStore = link.cast()?;
                let t = title(&it.title);
                store.SetValue(&windows::Win32::Storage::EnhancedStorage::PKEY_Title as *const PROPERTYKEY, &t.pv)?;
                store.Commit()?;
                coll.AddObject(&link)?;
                added += 1;
            }
            if added > 0 {
                let arr: IObjectArray = coll.cast()?;
                list.AppendCategory(&HSTRING::from("Recent projects"), &arr)?;
            }
            list.CommitList()
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        r.map_err(|e| e.to_string())
    }
}
