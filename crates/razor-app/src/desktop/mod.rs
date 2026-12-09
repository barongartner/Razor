//! Razor as a Windows program: the command line (`launch`), one Razor at a time (`instance`),
//! the .razorproj file type (`assoc`), recent projects on the taskbar jump list (`jumplist`)
//! and startup timing (`startup`).
//!
//! The deciding logic is portable and tested on Linux; the Windows calls are in `win.rs`
//! (cfg(windows)), with no-op stand-ins elsewhere.

pub mod assoc;
pub mod hook;
pub mod instance;
pub mod jumplist;
pub mod launch;
pub mod startup;
#[cfg(windows)]
mod win;

use std::path::Path;
use std::time::Duration;

/// Let process `pid` take the foreground (Windows lets only the foreground process grant it).
pub fn allow_foreground(_pid: u32) {
    #[cfg(windows)]
    win::allow_foreground(_pid);
}

/// Restore and raise process `pid`'s window. False when there's none or it's not Windows.
pub fn bring_to_front(_pid: u32) -> bool {
    #[cfg(windows)]
    return win::bring_to_front(_pid);
    #[cfg(not(windows))]
    false
}

/// How old this process is (None where the OS can't say).
pub fn process_age() -> Option<Duration> {
    #[cfg(windows)]
    return win::process_age();
    #[cfg(target_os = "linux")]
    return linux_process_age();
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

/// From /proc: the process start (in clock ticks after boot) against the uptime. 10 ms steps.
#[cfg(target_os = "linux")]
fn linux_process_age() -> Option<Duration> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // The command name may hold spaces; the fields after its closing paren are fixed.
    let rest = &stat[stat.rfind(')')? + 2..];
    let start_ticks: f64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    let uptime: f64 = std::fs::read_to_string("/proc/uptime").ok()?.split_whitespace().next()?.parse().ok()?;
    // USER_HZ is 100 on every Linux Razor runs on.
    let age = uptime - start_ticks / 100.0;
    (age >= 0.0).then(|| Duration::from_secs_f64(age))
}

/// Point .razorproj at `exe` (HKCU) when it doesn't already. Returns how many values changed.
pub fn register_file_type(_exe: &Path) -> Result<usize, String> {
    #[cfg(windows)]
    return win::register(_exe);
    #[cfg(not(windows))]
    Err("file types are only registered on Windows".into())
}

/// Remove the association if it runs `exe`. True when something was removed.
pub fn unregister_file_type(_exe: &Path) -> Result<bool, String> {
    #[cfg(windows)]
    return win::unregister(_exe);
    #[cfg(not(windows))]
    Ok(false)
}

/// Replace the jump list's recent projects.
pub fn set_jump_list(_items: &[jumplist::Item]) -> Result<(), String> {
    #[cfg(windows)]
    return win::set_jump_list(_items);
    #[cfg(not(windows))]
    Ok(())
}

/// Register (or remove) the file type on a background thread, per the Preferences switch.
pub fn apply_file_type(enabled: bool, shot: bool) {
    let Ok(exe) = std::env::current_exe() else { return };
    let env_off = std::env::var_os("RAZOR_NO_ASSOC").is_some_and(|v| !v.is_empty() && v != "0");
    let _ = std::thread::Builder::new().name("razor-filetype".into()).spawn(move || {
        if !enabled {
            if cfg!(windows) && !shot && !assoc::is_dev_build(&exe) {
                match unregister_file_type(&exe) {
                    Ok(true) => eprintln!("Razor: .{} files no longer open in this Razor", razor_core::PROJECT_EXT),
                    Ok(false) => {}
                    Err(e) => eprintln!("Razor: couldn't remove the file type: {e}"),
                }
            }
            return;
        }
        if let Err(why) = assoc::should_register(enabled, &exe, shot, env_off) {
            if cfg!(windows) {
                eprintln!("Razor: not registering .{} ({why})", razor_core::PROJECT_EXT);
            }
            return;
        }
        match register_file_type(&exe) {
            Ok(0) => {}
            Ok(n) => eprintln!("Razor: .{} files now open in {} ({n} registry values)", razor_core::PROJECT_EXT, exe.display()),
            Err(e) => eprintln!("Razor: couldn't register .{}: {e}", razor_core::PROJECT_EXT),
        }
    });
}
