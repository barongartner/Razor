//! Is the render helper there? Every creative job (voiceover, reframe detection, AI masks,
//! Enhance Speech) runs on it, so the panels show its state next to their Generate buttons.
//! A background thread knocks on its SSH port every 30 s; the UI only reads the answer.

use parking_lot::Mutex;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperState {
    Checking,
    Up,
    Down,
}

struct State {
    host: String,
    state: HelperState,
    checked: Option<Instant>,
}

fn cell() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| {
        let host = std::env::var("RAZOR_HELPER_HOST").ok().filter(|h| !h.trim().is_empty()).unwrap_or_else(|| razor_voice::HelperConfig::detect().host);
        let _ = std::thread::Builder::new().name("razor-helper-ping".into()).spawn(ping_loop);
        Mutex::new(State { host, state: HelperState::Checking, checked: None })
    })
}

fn ping_loop() {
    loop {
        let host = status().0;
        let up = razor_core::helper::helper_enabled()
            && format!("{host}:22")
            .parse::<std::net::SocketAddr>()
            .ok()
            .map(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_millis(1500)).is_ok())
            .unwrap_or(false);
        {
            let mut s = cell().lock();
            s.state = if up { HelperState::Up } else { HelperState::Down };
            s.checked = Some(Instant::now());
        }
        std::thread::sleep(Duration::from_secs(30));
    }
}

/// The helper's address and whether it answered last time.
pub fn status() -> (String, HelperState) {
    let s = cell().lock();
    // Preferences' address wins, unless RAZOR_HELPER_HOST pinned one for this run.
    let host = match razor_core::helper::helper_host_override() {
        Some(h) if std::env::var_os("RAZOR_HELPER_HOST").is_none() => h,
        _ => s.host.clone(),
    };
    (host, s.state.clone())
}

/// Knock again now (after Preferences change the address or turn the helper back on).
pub fn recheck() {
    let _ = cell();
    let _ = std::thread::Builder::new().name("razor-helper-recheck".into()).spawn(|| {
        let host = status().0;
        let up = razor_core::helper::helper_enabled()
            && format!("{host}:22").parse::<std::net::SocketAddr>().ok().map(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_millis(1500)).is_ok()).unwrap_or(false);
        let mut s = cell().lock();
        s.state = if up { HelperState::Up } else { HelperState::Down };
        s.checked = Some(Instant::now());
    });
}

/// One line for a panel: "Render helper 10.0.0.9: online".
pub fn describe() -> (String, egui_color::Kind) {
    let (host, st) = status();
    match st {
        HelperState::Checking => (format!("Render helper {host}: checking"), egui_color::Kind::Info),
        HelperState::Up => (format!("Render helper {host}: online"), egui_color::Kind::Ok),
        HelperState::Down => (format!("Render helper {host}: not reachable"), egui_color::Kind::Warn),
    }
}

/// Status colors without pulling egui into this module's logic.
pub mod egui_color {
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub enum Kind {
        Info,
        Ok,
        Warn,
    }
}
