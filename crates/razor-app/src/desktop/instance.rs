//! One Razor at a time. The first Razor holds an exclusive lock on `Settings/Instance.lock` and
//! listens on a localhost port written to `Settings/Instance.json` (with its pid and a random
//! token). A second launch can't take the lock, so it sends its files to that port and exits; the
//! running Razor comes to the front and opens or imports them.
//!
//! The files live under Razor's root (F:\Space\Razor, or `RAZOR_ROOT`), so they're per user, and
//! a test run with its own `RAZOR_ROOT` is its own instance. If anything fails (no lock support,
//! the running Razor doesn't answer) the new launch just runs as a separate Razor: a second
//! window is better than a lost file.

use super::launch::Launch;
use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const LOCK: &str = "Instance.lock";
const INFO: &str = "Instance.json";
/// The largest message a running Razor reads (thousands of paths).
const MAX_MSG: u64 = 4 << 20;

/// Where the running Razor listens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub pid: u32,
    pub port: u16,
    pub token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Msg {
    token: String,
    /// The sender's pid (logged).
    pid: u32,
    launch: Launch,
}

/// The running Razor's side: launches from other processes arrive on `rx`.
pub struct Instance {
    pub rx: Receiver<Launch>,
    waker: Arc<parking_lot::Mutex<Option<egui::Context>>>,
    pub info: Info,
    _lock: File,
}

impl Instance {
    /// The window to wake when a launch arrives (set once per app, again after a GPU restart).
    pub fn set_context(&self, ctx: &egui::Context) {
        *self.waker.lock() = Some(ctx.clone());
    }
}

pub enum Claim {
    /// This is the only Razor: it listens for later launches.
    Primary(Instance),
    /// Another Razor took the files.
    Forwarded { pid: u32 },
    /// No lock, or the running Razor didn't answer: run without single-instance handling.
    Alone(String),
}

fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    // RandomState is seeded from the OS per process: two of them give 128 unguessable bits.
    let mut out = String::new();
    for i in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i ^ std::process::id() as u64);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// Take the lock (and listen) or hand `launch` to the Razor that has it.
pub fn claim(dir: &Path, launch: &Launch) -> Claim {
    let _ = std::fs::create_dir_all(dir);
    let lock_path = dir.join(LOCK);
    let lock = match std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&lock_path) {
        Ok(f) => f,
        Err(e) => return Claim::Alone(format!("couldn't open {}: {e}", lock_path.display())),
    };
    match lock.try_lock() {
        Ok(()) => match listen(dir, lock) {
            Ok(i) => Claim::Primary(i),
            Err(e) => Claim::Alone(format!("couldn't listen for other launches: {e}")),
        },
        Err(std::fs::TryLockError::WouldBlock) => match forward(dir, launch, Duration::from_secs(5)) {
            Ok(pid) => Claim::Forwarded { pid },
            Err(e) => Claim::Alone(format!("another Razor holds the lock but didn't take the files: {e}")),
        },
        Err(std::fs::TryLockError::Error(e)) => Claim::Alone(format!("couldn't lock {}: {e}", lock_path.display())),
    }
}

fn listen(dir: &Path, lock: File) -> std::io::Result<Instance> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let info = Info { pid: std::process::id(), port: listener.local_addr()?.port(), token: random_token() };
    // Write then rename, so a reader never sees half a file.
    let tmp = dir.join("Instance.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&info).unwrap_or_default())?;
    std::fs::rename(&tmp, dir.join(INFO))?;
    let (tx, rx) = unbounded();
    let waker: Arc<parking_lot::Mutex<Option<egui::Context>>> = Arc::default();
    let (token, w2) = (info.token.clone(), waker.clone());
    std::thread::Builder::new().name("razor-instance".into()).spawn(move || serve(listener, token, tx, w2))?;
    Ok(Instance { rx, waker, info, _lock: lock })
}

fn serve(listener: TcpListener, token: String, tx: Sender<Launch>, waker: Arc<parking_lot::Mutex<Option<egui::Context>>>) {
    for conn in listener.incoming() {
        let Ok(mut s) = conn else { continue };
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
        let mut line = String::new();
        if BufReader::new((&s).take(MAX_MSG)).read_line(&mut line).is_err() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Msg>(line.trim()) else {
            let _ = s.write_all(b"bad\n");
            continue;
        };
        if msg.token != token {
            let _ = s.write_all(b"denied\n");
            continue;
        }
        eprintln!("Razor: launch from process {}: {:?}", msg.pid, msg.launch);
        if tx.send(msg.launch).is_err() {
            return;
        }
        if let Some(c) = waker.lock().as_ref() {
            c.request_repaint();
        }
        let _ = s.write_all(b"ok\n");
    }
}

/// Read the running Razor's `Instance.json`, waiting up to `wait` for it to appear (that Razor
/// may be starting right now).
pub fn read_info(dir: &Path, wait: Duration) -> std::io::Result<Info> {
    let path = dir.join(INFO);
    let until = std::time::Instant::now() + wait;
    loop {
        match std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice::<Info>(&b).map_err(|e| e.to_string())) {
            Ok(i) => return Ok(i),
            Err(e) if std::time::Instant::now() >= until => return Err(std::io::Error::other(format!("{}: {e}", path.display()))),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Send `launch` to the running Razor. Returns its pid once it said "ok".
pub fn forward(dir: &Path, launch: &Launch, wait: Duration) -> std::io::Result<u32> {
    let until = std::time::Instant::now() + wait;
    let mut last = std::io::Error::other("no attempt");
    // Retry: the lock holder may not have written its port yet, or wrote it a moment ago.
    while std::time::Instant::now() < until {
        match read_info(dir, Duration::from_millis(500)).and_then(|info| send(&info, launch)) {
            Ok(pid) => return Ok(pid),
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(last)
}

fn send(info: &Info, launch: &Launch) -> std::io::Result<u32> {
    // Let the running Razor take the foreground (Windows only lets the foreground process do it).
    super::allow_foreground(info.pid);
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, info.port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(1))?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    let msg = Msg { token: info.token.clone(), pid: std::process::id(), launch: launch.clone() };
    let mut line = serde_json::to_vec(&msg).map_err(std::io::Error::other)?;
    line.push(b'\n');
    s.write_all(&line)?;
    let mut reply = String::new();
    BufReader::new(&s).read_line(&mut reply)?;
    match reply.trim() {
        "ok" => Ok(info.pid),
        r => Err(std::io::Error::other(format!("the running Razor answered {r:?}"))),
    }
}

/// The settings folder the lock lives in.
pub fn dir() -> PathBuf {
    crate::shell::paths::settings_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("razor-instance-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn the_second_launch_hands_its_files_to_the_first() {
        let d = tmp("forward");
        let first = match claim(&d, &Launch::default()) {
            Claim::Primary(i) => i,
            _ => panic!("the first claim should be primary"),
        };
        assert_eq!(first.info.pid, std::process::id());
        let launch = Launch { project: Some(PathBuf::from("/x/Edit.razorproj")), imports: vec![PathBuf::from("/x/a.mov")] };
        // A second claim in the same folder can't lock (File locks are per handle).
        match claim(&d, &launch) {
            Claim::Forwarded { pid } => assert_eq!(pid, std::process::id()),
            Claim::Primary(_) => panic!("two primaries"),
            Claim::Alone(e) => panic!("not forwarded: {e}"),
        }
        assert_eq!(first.rx.recv_timeout(Duration::from_secs(2)).unwrap(), launch);
        drop(first);
        // Once the first Razor is gone the next launch is primary again.
        assert!(matches!(claim(&d, &Launch::default()), Claim::Primary(_)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_wrong_token_is_refused() {
        let d = tmp("token");
        let Claim::Primary(first) = claim(&d, &Launch::default()) else { panic!("not primary") };
        let mut bad = first.info.clone();
        bad.token = "nope".into();
        assert!(send(&bad, &Launch::default()).is_err());
        assert!(first.rx.try_recv().is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn tokens_differ() {
        assert_ne!(random_token(), random_token());
        assert_eq!(random_token().len(), 32);
    }
}
