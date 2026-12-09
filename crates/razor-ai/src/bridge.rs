//! `Razor.exe mcp --port P --token T`: the process Claude Code starts as its MCP server. It
//! connects to the running app's `ToolServer`, proves it knows the token, then copies bytes
//! both ways (stdin to socket, socket to stdout) until either side closes. No parsing, so the
//! only latency it adds is one localhost hop.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

/// Parse `mcp --port P --token T` (with or without the leading `mcp`). The token may also come
/// from `RAZOR_MCP_TOKEN`.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Option<(u16, String)> {
    let mut port = None;
    let mut token = std::env::var("RAZOR_MCP_TOKEN").ok();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => port = it.next().and_then(|p| p.parse().ok()),
            "--token" => token = it.next(),
            s if s.starts_with("--port=") => port = s[7..].parse().ok(),
            s if s.starts_with("--token=") => token = Some(s[8..].to_string()),
            _ => {}
        }
    }
    Some((port?, token?))
}

/// For the app's `main`: when the first argument is `mcp`, run the bridge and return the exit
/// code; otherwise `None` and the app starts normally.
pub fn main_if_mcp() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("mcp") {
        return None;
    }
    Some(match parse_args(args) {
        Some((port, token)) => match run_stdio_bridge(port, &token) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("razor mcp bridge: {e}");
                1
            }
        },
        None => {
            eprintln!("usage: Razor.exe mcp --port <port> --token <token>");
            2
        }
    })
}

/// Connect to the app and relay stdio until Claude closes stdin or the app closes the socket.
pub fn run_stdio_bridge(port: u16, token: &str) -> anyhow::Result<()> {
    let sock = connect(port, token)?;
    let mut up = sock.try_clone()?;
    let mut down = sock;

    // stdin -> app
    std::thread::Builder::new().name("mcp-stdin".into()).spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if up.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        // Claude closed stdin, so it wants nothing more from us. Tell the app, give output in
        // flight a moment, and go (rmcp on the app side may take seconds to wind down).
        let _ = up.shutdown(Shutdown::Write);
        // (The main thread flushes after every write and holds the stdout lock, so no flush
        // here.)
        std::thread::sleep(Duration::from_millis(200));
        std::process::exit(0);
    })?;

    // app -> stdout. Flush every chunk: Claude waits on whole lines.
    let mut stdout = std::io::stdout().lock();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match down.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                stdout.write_all(&buf[..n])?;
                stdout.flush()?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Open the socket and do the hello. Retries briefly in case the app is still starting.
pub(crate) fn connect(port: u16, token: &str) -> anyhow::Result<TcpStream> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut last = None;
    for _ in 0..20 {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
            Ok(s) => {
                s.set_nodelay(true)?;
                let mut s = s;
                s.write_all(format!("{}{token}\n", crate::host::HELLO).as_bytes())?;
                s.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut reply = [0u8; 3];
                s.read_exact(&mut reply)?;
                s.set_read_timeout(None)?;
                if &reply != b"OK\n" {
                    anyhow::bail!("Razor refused the connection (wrong token)");
                }
                return Ok(s);
            }
            Err(e) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    Err(anyhow::anyhow!("can't reach Razor on port {port}: {}", last.map(|e| e.to_string()).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn args() {
        let a = |v: &[&str]| super::parse_args(v.iter().map(|s| s.to_string()));
        assert_eq!(a(&["mcp", "--port", "4100", "--token", "abc"]), Some((4100, "abc".into())));
        assert_eq!(a(&["--port=5", "--token=x"]), Some((5, "x".into())));
        if std::env::var("RAZOR_MCP_TOKEN").is_err() {
            assert_eq!(a(&["--port", "5"]), None);
        }
    }
}
