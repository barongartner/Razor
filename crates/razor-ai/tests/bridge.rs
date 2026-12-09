//! The real transport: the razor-mcp bridge binary on stdio, relaying MCP JSON-RPC over TCP to
//! a ToolServer running against the fake host.

mod common;

use common::*;
use razor_ai::ToolServer;
use serde_json::{json, Value as J};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

struct Client {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Client {
    fn start(port: u16, token: &str) -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_razor-mcp"))
            .args(["mcp", "--port", &port.to_string(), "--token", token])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Client { child, stdin, out, next: 1 }
    }
    fn send(&mut self, v: J) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }
    fn request(&mut self, method: &str, params: J) -> J {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(self.out.read_line(&mut line).unwrap() > 0, "bridge closed stdout");
            let v: J = serde_json::from_str(&line).unwrap();
            if v.get("id") == Some(&json!(id)) {
                return v;
            }
        }
    }
    fn tool(&mut self, name: &str, args: J) -> J {
        self.request("tools/call", json!({"name": name, "arguments": args}))
    }
}

fn text(r: &J) -> String {
    r["result"]["content"][0]["text"].as_str().unwrap_or("").to_string()
}

#[test]
fn bridge_round_trip() {
    let f = fixture("bridge");
    let server = ToolServer::start(f.host.clone()).unwrap();
    let mut c = Client::start(server.port(), server.token());

    let init = c.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "razor", "{init}");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let list = c.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), razor_ai::tools::TOOLS.len());
    assert!(tools.iter().any(|t| t["name"] == "ripple_delete" && t["inputSchema"]["properties"]["ranges"].is_object()));
    let schema_bytes = serde_json::to_string(&list["result"]["tools"]).unwrap().len();

    let p: J = serde_json::from_str(&text(&c.tool("get_project", json!({})))).unwrap();
    assert_eq!(p["sequence"]["duration"], 32.0);

    // An edit goes through the host and comes back as a compact result.
    let r = c.tool("split", json!({"at": 10.0}));
    assert_eq!(r["result"]["isError"], false, "{r}");
    let r: J = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(r["right_pieces"].as_array().unwrap().len(), 2);
    assert_eq!(f.host.applied.lock().unwrap().len(), 1);

    // Tool errors reach Claude as isError results with the message.
    let bad = c.tool("trim", json!({"item": "c4040", "edge": "head", "by": 1}));
    assert_eq!(bad["result"]["isError"], true);
    assert!(text(&bad).contains("no item"));

    // look returns image content over the wire.
    let look = c.tool("look", json!({"times": [1.0], "width": 128}));
    let img = &look["result"]["content"][1];
    assert_eq!(img["type"], "image");
    assert_eq!(img["mimeType"], "image/png");

    // Latency: small read calls through bridge + TCP + rmcp.
    let n = 50;
    let t0 = Instant::now();
    for _ in 0..n {
        c.tool("list_effects", json!({"kind": "transition"}));
    }
    let per = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
    println!("round trip per tool call: {per:.2} ms; tools/list is {schema_bytes} bytes");
    assert!(per < 50.0, "tool calls should take milliseconds, took {per:.1} ms");
    assert_eq!(server.connections(), 1);

    // Claude closing stdin ends the bridge cleanly.
    drop(c.stdin);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = c.child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < deadline, "bridge did not exit after stdin closed");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn wrong_token_is_refused() {
    let f = fixture("token");
    let server = ToolServer::start(f.host.clone()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_razor-mcp"))
        .args(["--port", &server.port().to_string(), "--token", "not-the-token"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("refused"), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(f.host.applied.lock().unwrap().len(), 0);
}
