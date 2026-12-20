//! Files a cloud provider keeps on disk as placeholders (iCloud for Windows' iCloud Photos
//! folder, OneDrive's online-only files): listed like any other file, downloaded when something
//! reads them.
//!
//! iCloud for Windows often misses Windows' deadline on the first read of a big clip. The read
//! fails with error 426 ("The cloud operation was not completed before the time-out period
//! expired"), FFmpeg reports that as "Invalid argument", and the next try gets the file. So
//! whatever opens a cloud-only file downloads it here first, trying again when the provider
//! times out or isn't running yet.

use crate::hash::Cancelled;
use crate::CancelToken;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// ERROR_CLOUD_FILE_REQUEST_TIMEOUT: the provider didn't answer in time (Windows waits 60 s; on
/// Baron's laptop iCloud sometimes needs that long the first time, then 3 s on the next try).
const REQUEST_TIMEOUT: i32 = 426;
/// ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING: iCloud is still starting up.
const PROVIDER_NOT_RUNNING: i32 = 362;
/// ERROR_CLOUD_FILE_INSUFFICIENT_RESOURCES, _NETWORK_UNAVAILABLE, _UNSUCCESSFUL and
/// _REQUEST_ABORTED: iCloud for Windows gives these for a moment, with the PC online, and the
/// next try works.
const PASSING: [i32; 4] = [387, 388, 389, 393];

/// The pause before each retry: four tries in all, 12 seconds of waiting.
const WAITS: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(8)];

/// True when the file's data lives only in the cloud, so reading it starts a download.
#[cfg(windows)]
pub fn is_cloud_only(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x40000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x400000;
    std::fs::metadata(path).map(|m| m.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0).unwrap_or(false)
}

#[cfg(not(windows))]
pub fn is_cloud_only(_path: &Path) -> bool {
    false
}

/// Give a downloaded file back to the cloud, like Explorer's "Free up space": mark it unpinned,
/// wait (at most `wait`) for the provider to make it cloud-only again, then clear the mark so
/// the file is as it was before anything opened it. True when it's cloud-only again. iCloud for
/// Windows does it in well under a second; a file someone has open stays where it is.
#[cfg(windows)]
pub fn release(path: &Path, wait: Duration) -> bool {
    use std::os::windows::process::CommandExt;
    // attrib.exe sets FILE_ATTRIBUTE_UNPINNED, which is what cloud providers listen for.
    let attrib = |flags: &[&str]| {
        std::process::Command::new("attrib")
            .args(flags)
            .arg(path)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW: no console flashing up from the GUI.
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    if !attrib(&["+U", "-P"]) {
        return false;
    }
    let until = std::time::Instant::now() + wait;
    let mut back = is_cloud_only(path);
    while !back && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(150));
        back = is_cloud_only(path);
    }
    attrib(&["-U"]);
    back
}

#[cfg(not(windows))]
pub fn release(_path: &Path, _wait: Duration) -> bool {
    false
}

/// An error worth another try: the provider timed out or isn't up yet.
pub fn retryable(e: &std::io::Error) -> bool {
    e.raw_os_error().is_some_and(|c| c == REQUEST_TIMEOUT || c == PROVIDER_NOT_RUNNING || PASSING.contains(&c))
}

/// Make sure `path` is on this PC. A cloud-only file is read through once so the provider
/// downloads all of it, with retries when it times out. A file that's already here (or isn't a
/// file at all, like a phone's shell item) returns at once. `on_bytes` gets the bytes read so
/// far in the current try.
pub fn download(path: &Path, cancel: &CancelToken, on_bytes: &mut dyn FnMut(u64)) -> anyhow::Result<()> {
    download_with(path, cancel, on_bytes, WAITS.len())
}

/// [`download`] with at most `retries` retries. Each try can take Windows' whole 60 s
/// deadline when iCloud stalls, so background work tries less than a person waiting does.
pub fn download_with(path: &Path, cancel: &CancelToken, on_bytes: &mut dyn FnMut(u64), retries: usize) -> anyhow::Result<()> {
    if !is_cloud_only(path) {
        return Ok(());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    with_retries(&WAITS[..retries.min(WAITS.len())], cancel, &mut std::thread::sleep, || read_through(path, cancel, on_bytes))
        .map_err(|e| if crate::hash::is_cancelled(&e) { e } else { e.context(format!("{name} didn't download from the cloud")) })
}

/// Read the whole file and throw the bytes away: the provider downloads it as it's read.
/// Stops early, with Ok, when cancelled (the caller checks the token).
fn read_through(path: &Path, cancel: &CancelToken, on_bytes: &mut dyn FnMut(u64)) -> std::io::Result<()> {
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Ok(());
        }
        match f.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                total += n as u64;
                on_bytes(total);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Run `attempt`, again after each pause in `waits` while it fails with a retryable error.
fn with_retries(waits: &[Duration], cancel: &CancelToken, sleep: &mut dyn FnMut(Duration), mut attempt: impl FnMut() -> std::io::Result<()>) -> anyhow::Result<()> {
    let mut tries = 0;
    loop {
        let r = attempt();
        if cancel.is_cancelled() {
            return Err(Cancelled.into());
        }
        match r {
            Ok(()) => return Ok(()),
            Err(e) if retryable(&e) && tries < waits.len() => {
                sleep(waits[tries]);
                tries += 1;
            }
            Err(e) if retryable(&e) => return Err(anyhow::Error::new(e).context(format!("gave up after {} tries", tries + 1))),
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    const W: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(8)];

    #[test]
    fn a_timeout_is_tried_again_until_it_works() {
        let mut slept = vec![];
        let mut calls = 0;
        let r = with_retries(&W, &CancelToken::new(), &mut |d| slept.push(d), || {
            calls += 1;
            if calls < 3 { Err(Error::from_raw_os_error(REQUEST_TIMEOUT)) } else { Ok(()) }
        });
        assert!(r.is_ok());
        assert_eq!(calls, 3);
        assert_eq!(slept, W[..2]);
    }

    #[test]
    fn it_gives_up_once_the_waits_run_out() {
        let mut slept = vec![];
        let mut calls = 0;
        let r = with_retries(&W, &CancelToken::new(), &mut |d| slept.push(d), || {
            calls += 1;
            Err(Error::from_raw_os_error(PROVIDER_NOT_RUNNING))
        });
        let e = r.unwrap_err();
        assert_eq!(calls, 4);
        assert_eq!(slept, W);
        assert!(format!("{e:#}").contains("gave up after 4 tries"), "{e:#}");
    }

    #[test]
    fn passing_icloud_errors_are_retried_and_access_denied_is_not() {
        assert!(retryable(&Error::from_raw_os_error(388)), "network unavailable, with the PC online");
        assert!(retryable(&Error::from_raw_os_error(426)));
        assert!(!retryable(&Error::from_raw_os_error(395)), "access denied won't change");
        assert!(!retryable(&Error::from_raw_os_error(398)), "cancelled by the user");
    }

    #[test]
    fn other_errors_fail_at_once() {
        let mut slept = vec![];
        let mut calls = 0;
        let r = with_retries(&W, &CancelToken::new(), &mut |d| slept.push(d), || {
            calls += 1;
            Err(Error::from(ErrorKind::NotFound))
        });
        assert!(r.is_err());
        assert_eq!(calls, 1);
        assert!(slept.is_empty());
    }

    #[test]
    fn cancelling_stops_the_retries() {
        let cancel = CancelToken::new();
        let mut calls = 0;
        let r = with_retries(&W, &cancel, &mut |_| {}, || {
            calls += 1;
            cancel.cancel();
            Err(Error::from_raw_os_error(REQUEST_TIMEOUT))
        });
        assert!(crate::hash::is_cancelled(&r.unwrap_err()));
        assert_eq!(calls, 1);
    }

    #[test]
    fn files_already_here_are_left_alone() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        assert!(!is_cloud_only(&here));
        let mut read = 0;
        download(&here, &CancelToken::new(), &mut |n| read = n).unwrap();
        assert_eq!(read, 0, "a local file isn't read");
        // A phone's shell item isn't a path at all.
        download(Path::new("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\\phone"), &CancelToken::new(), &mut |_| {}).unwrap();
    }

    /// Downloads a real cloud-only file: `RAZOR_CLOUD_DOWNLOAD=<a file Explorer shows with the
    /// cloud icon> cargo test -p razor-import cloud -- --ignored`. The file stays downloaded.
    #[test]
    #[ignore]
    fn downloads_a_cloud_only_file() {
        let Some(f) = std::env::var_os("RAZOR_CLOUD_DOWNLOAD").map(std::path::PathBuf::from) else { return };
        assert!(is_cloud_only(&f), "{} is already downloaded", f.display());
        let size = std::fs::metadata(&f).unwrap().len();
        let mut read = 0;
        download(&f, &CancelToken::new(), &mut |n| read = n).unwrap();
        assert_eq!(read, size);
        assert!(!is_cloud_only(&f), "still cloud-only after the download");
    }
}
