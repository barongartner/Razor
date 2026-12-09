//! Runs Claude Code (`claude -p`, stream-json in and out) on Baron's Max login and streams
//! what it does into a channel the Ask AI panel reads.
//!
//! One process per project conversation stays alive between messages (no startup cost on
//! follow-ups) and closes after `idle_timeout`; the next message resumes the same session with
//! `--resume`. Stop kills the whole process tree (the MCP bridge is a child of claude) after
//! closing the edit gate, then sends `AiEvent::Stopped` so the app aborts the transaction.
//!
//! Auth follows the Atlas bot recipe: every `ANTHROPIC_*`, `CLAUDE_*` and `CLAUDECODE*`
//! variable is dropped so no API key bills and no parent Claude Code session leaks in, then a
//! setup token is added back if a token file is configured. Without one, claude uses the
//! stored `claude auth login` OAuth session. Secrets are never logged.
//!
//! Isolation (see `Isolation`): Baron's global CLAUDE.md, auto memory, hooks, plugins and
//! skills must stay out of the editor's runs. `--setting-sources ""` skips user/project/local
//! settings (hooks, plugins, autoMemoryDirectory, remote control); the custom system prompt
//! replaces Claude Code's coding prompt; `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` turns memory off;
//! `--strict-mcp-config` and `--tools ""` leave only Razor's tools.
//!
//! Storage: Claude Code keeps each session's transcript, and the frames `look` returned, under
//! `%USERPROFILE%\.claude\projects\<work_dir with separators as dashes>` (on C:). That folder is
//! what `--resume` reads, so keep it while the project's AI conversation matters and delete it
//! when the user clears that conversation. Frames are small JPEGs if the host encodes JPEG.

use crate::host::EditGate;
use crate::tools::summarize_call;
use serde_json::{json, Value as J};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the panel shows, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum AiEvent {
    /// The CLI is up: session id (save it with the project for resume), model, and how many
    /// Razor tools it sees.
    Session { id: String, model: String, razor_tools: usize, mcp_status: String },
    /// Streaming text.
    TextDelta(String),
    /// A finished text block (replaces the deltas streamed for it).
    Text(String),
    ToolCall { id: String, name: String, summary: String },
    ToolResult { id: String, ok: bool, summary: String },
    /// The turn finished. Commit the History transaction.
    Done(TurnStats),
    /// The turn failed (usage limit, auth, crash). Abort the transaction.
    Error(String),
    /// Stop finished: the process tree is dead and no edit is in flight. Abort the transaction.
    Stopped,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TurnStats {
    pub session_id: String,
    pub result: String,
    /// Wall time from send to result, and to the first streamed text or tool call.
    pub wall_ms: u64,
    pub first_output_ms: Option<u64>,
    /// As the CLI reports them.
    pub duration_ms: u64,
    pub api_ms: u64,
    pub turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// API-price equivalent the CLI reports. On the Max plan nothing is billed per token.
    pub cost_usd: f64,
    pub tool_calls: u64,
}

/// How the editor's Claude is kept apart from Baron's own Claude Code setup.
#[derive(Clone, Debug, PartialEq)]
pub struct Isolation {
    /// `--setting-sources ""`: no user/project/local settings, so no hooks, plugins, memory dir
    /// or remote control from ~/.claude/settings.json.
    pub no_setting_sources: bool,
    /// Replace Claude Code's default system prompt (`--system-prompt-file`) instead of
    /// appending to it (`--append-system-prompt-file`).
    pub replace_system_prompt: bool,
    /// `--disable-slash-commands`: no skills list in the context.
    pub no_skills: bool,
    /// `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`.
    pub no_auto_memory: bool,
}

impl Default for Isolation {
    fn default() -> Self {
        Isolation { no_setting_sources: true, replace_system_prompt: true, no_skills: true, no_auto_memory: true }
    }
}

#[derive(Clone)]
pub struct RunnerConfig {
    /// claude.exe. Default: `default_claude_path()`.
    pub claude: PathBuf,
    /// `ToolServer::mcp_config(..)`.
    pub mcp_config: J,
    /// Scratch working directory (on F:). Config files for the run are written here. Keep it
    /// outside any folder with a CLAUDE.md.
    pub work_dir: PathBuf,
    pub system_prompt: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Session to resume on the first message (from the project file).
    pub resume: Option<String>,
    /// File with a `CLAUDE_CODE_OAUTH_TOKEN=...` line (a `claude setup-token` token). None:
    /// use the stored login.
    pub oauth_token_file: Option<PathBuf>,
    /// Close the idle process after this long; the next message resumes the session.
    pub idle_timeout: Duration,
    pub isolation: Isolation,
    /// The tool server's gate, so Stop can cut off edits before killing the process.
    pub gate: Option<EditGate>,
    pub extra_args: Vec<String>,
}

impl RunnerConfig {
    pub fn new(mcp_config: J, work_dir: impl Into<PathBuf>) -> RunnerConfig {
        RunnerConfig {
            claude: default_claude_path(),
            mcp_config,
            work_dir: work_dir.into(),
            system_prompt: crate::SYSTEM_PROMPT.to_string(),
            model: None,
            effort: None,
            resume: None,
            oauth_token_file: None,
            idle_timeout: Duration::from_secs(600),
            isolation: Isolation::default(),
            gate: None,
            extra_args: Vec::new(),
        }
    }
}

/// `%USERPROFILE%\.local\bin\claude.exe` when it exists, else `claude` from PATH.
pub fn default_claude_path() -> PathBuf {
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let p = Path::new(&home).join(".local").join("bin").join(if cfg!(windows) { "claude.exe" } else { "claude" });
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("claude")
}

struct Proc {
    pid: u32,
    stdin: Option<ChildStdin>,
    epoch: u64,
}

#[derive(Default)]
struct State {
    proc: Option<Proc>,
    session: Option<String>,
    busy: bool,
    epoch: u64,
    /// Generation that Stop killed, so its reader doesn't report a crash.
    stopped_epoch: u64,
    sent_at: Option<Instant>,
    first_output: Option<Instant>,
    /// The last turn was stopped or failed and its edits were rolled back: tell Claude.
    rolled_back: bool,
    tool_calls: u64,
    dones: u64,
    stderr_tail: String,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

pub struct Runner {
    cfg: RunnerConfig,
    tx: Sender<AiEvent>,
    st: Arc<Mutex<State>>,
    notify: Option<Notify>,
}

impl Runner {
    pub fn new(cfg: RunnerConfig) -> (Runner, Receiver<AiEvent>) {
        let (tx, rx) = channel();
        let st = State { session: cfg.resume.clone(), ..State::default() };
        (Runner { cfg, tx, st: Arc::new(Mutex::new(st)), notify: None }, rx)
    }

    /// Called after every event (e.g. `egui::Context::request_repaint`).
    pub fn set_notify(&mut self, f: impl Fn() + Send + Sync + 'static) {
        self.notify = Some(Arc::new(f));
    }

    pub fn busy(&self) -> bool {
        self.st.lock().unwrap().busy
    }
    pub fn session_id(&self) -> Option<String> {
        self.st.lock().unwrap().session.clone()
    }
    /// True while a claude process is alive (warm for the next message).
    pub fn warm(&self) -> bool {
        self.st.lock().unwrap().proc.is_some()
    }

    /// Send a message. `context` (playhead, selection) goes in front of it in a tag Claude can
    /// tell apart from the request. Never blocks on the model; spawning claude takes a few ms.
    pub fn send(&self, text: &str, context: Option<&str>) -> Result<(), String> {
        let mut st = self.st.lock().unwrap();
        if st.busy {
            return Err("Claude is still working on the last message".into());
        }
        if let Some(g) = &self.cfg.gate {
            g.open();
        }
        if st.proc.is_none() {
            let resume = st.session.clone();
            st.epoch += 1;
            let epoch = st.epoch;
            let proc = self.spawn(resume.as_deref(), epoch)?;
            st.proc = Some(proc);
        }
        let mut body = String::new();
        if std::mem::take(&mut st.rolled_back) {
            body.push_str("<note>Your previous reply was stopped or failed, and every edit it made was undone. Call get_project before editing.</note>\n\n");
        }
        if let Some(c) = context.filter(|c| !c.trim().is_empty()) {
            body.push_str(&format!("<editor_state>\n{}\n</editor_state>\n\n", c.trim()));
        }
        body.push_str(text);
        let line = json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": body}]}}).to_string();
        let proc = st.proc.as_mut().unwrap();
        let ok = proc.stdin.as_mut().map(|s| s.write_all(line.as_bytes()).and_then(|_| s.write_all(b"\n")).and_then(|_| s.flush()).is_ok()).unwrap_or(false);
        if !ok {
            st.proc = None;
            return Err("the claude process went away; send again to restart it".into());
        }
        st.busy = true;
        st.sent_at = Some(Instant::now());
        st.first_output = None;
        st.tool_calls = 0;
        Ok(())
    }

    /// Stop the current turn: close the edit gate (waits for an edit in progress), kill the
    /// process tree, then send `Stopped`. Returns at once; the work runs on a thread.
    pub fn stop(&self) {
        let st = self.st.clone();
        let tx = self.tx.clone();
        let gate = self.cfg.gate.clone();
        let notify = self.notify.clone();
        std::thread::spawn(move || {
            if let Some(g) = &gate {
                g.close();
            }
            let pid = {
                let mut s = st.lock().unwrap();
                s.stopped_epoch = s.epoch;
                if s.busy {
                    s.rolled_back = true;
                }
                s.busy = false;
                s.proc.take().map(|p| p.pid)
            };
            if let Some(pid) = pid {
                kill_tree(pid);
            }
            let _ = tx.send(AiEvent::Stopped);
            if let Some(n) = &notify {
                n();
            }
        });
    }

    /// Close the warm process (app exit, project switch). Mid-turn it is killed instead, so no
    /// edits land after the app stopped listening.
    pub fn shutdown(&self) {
        let mut st = self.st.lock().unwrap();
        st.stopped_epoch = st.epoch;
        if let Some(p) = st.proc.take() {
            if st.busy {
                kill_tree(p.pid);
            }
        }
        st.busy = false;
    }

    fn write_files(&self) -> Result<(PathBuf, PathBuf), String> {
        std::fs::create_dir_all(&self.cfg.work_dir).map_err(|e| format!("can't make {}: {e}", self.cfg.work_dir.display()))?;
        let mcp = self.cfg.work_dir.join("razor-mcp.json");
        std::fs::write(&mcp, serde_json::to_vec_pretty(&self.cfg.mcp_config).unwrap()).map_err(|e| e.to_string())?;
        let prompt = self.cfg.work_dir.join("razor-prompt.md");
        std::fs::write(&prompt, &self.cfg.system_prompt).map_err(|e| e.to_string())?;
        Ok((mcp, prompt))
    }

    /// The full argument list for a run (without the program).
    pub fn args(&self, mcp: &Path, prompt: &Path, resume: Option<&str>) -> Vec<String> {
        let iso = &self.cfg.isolation;
        let mut a: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--strict-mcp-config",
            "--tools",
            "",
            "--allowedTools",
            "mcp__razor__*",
            "--permission-mode",
            "dontAsk",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        a.push("--mcp-config".into());
        a.push(mcp.to_string_lossy().into_owned());
        a.push(if iso.replace_system_prompt { "--system-prompt-file" } else { "--append-system-prompt-file" }.into());
        a.push(prompt.to_string_lossy().into_owned());
        if iso.no_setting_sources {
            a.push("--setting-sources".into());
            a.push(String::new());
        }
        if iso.no_skills {
            a.push("--disable-slash-commands".into());
        }
        if let Some(r) = resume {
            a.push("--resume".into());
            a.push(r.into());
        }
        if let Some(m) = &self.cfg.model {
            a.push("--model".into());
            a.push(m.clone());
        }
        if let Some(e) = &self.cfg.effort {
            a.push("--effort".into());
            a.push(e.clone());
        }
        a.extend(self.cfg.extra_args.iter().cloned());
        a
    }

    /// The environment claude gets: scrubbed, plus the token and isolation switches.
    pub fn env(&self) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| {
                let u = k.to_ascii_uppercase();
                !(u.starts_with("ANTHROPIC_") || u.starts_with("CLAUDE_") || u.starts_with("CLAUDECODE") || u == "RAZOR_MCP_TOKEN")
            })
            .collect();
        if let Some(t) = self.cfg.oauth_token_file.as_deref().and_then(read_token) {
            env.push(("CLAUDE_CODE_OAUTH_TOKEN".into(), t));
        }
        if self.cfg.isolation.no_auto_memory {
            env.push(("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into()));
        }
        env.push(("DISABLE_AUTOUPDATER".into(), "1".into()));
        env
    }

    fn spawn(&self, resume: Option<&str>, epoch: u64) -> Result<Proc, String> {
        let (mcp, prompt) = self.write_files()?;
        let mut cmd = Command::new(&self.cfg.claude);
        cmd.args(self.args(&mcp, &prompt, resume))
            .current_dir(&self.cfg.work_dir)
            .env_clear()
            .envs(self.env())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child: Child = cmd.spawn().map_err(|e| format!("Can't start Claude ({}): {e}", self.cfg.claude.display()))?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();

        let st = self.st.clone();
        std::thread::Builder::new()
            .name("claude-stderr".into())
            .spawn(move || {
                let mut r = BufReader::new(stderr);
                let mut buf = [0u8; 4096];
                while let Ok(n) = r.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let mut s = st.lock().unwrap();
                    s.stderr_tail.push_str(&String::from_utf8_lossy(&buf[..n]));
                    let len = s.stderr_tail.len();
                    if len > 4000 {
                        let cut = s.stderr_tail.char_indices().find(|(i, _)| *i >= len - 4000).map(|(i, _)| i).unwrap_or(0);
                        s.stderr_tail.drain(..cut);
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        let st = self.st.clone();
        let tx = self.tx.clone();
        let notify = self.notify.clone();
        let idle = self.cfg.idle_timeout;
        std::thread::Builder::new()
            .name("claude-stdout".into())
            .spawn(move || {
                let mut parser = Parser::default();
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    for ev in parser.feed(&line) {
                        let ev = stamp(&st, ev);
                        let done = matches!(ev, AiEvent::Done(_) | AiEvent::Error(_));
                        let stale = st.lock().unwrap().stopped_epoch >= epoch;
                        if stale {
                            continue;
                        }
                        let _ = tx.send(ev);
                        if let Some(n) = &notify {
                            n();
                        }
                        if done {
                            schedule_idle_close(st.clone(), epoch, idle);
                        }
                    }
                }
                let _ = child.wait();
                let mut s = st.lock().unwrap();
                let ours = s.proc.as_ref().map(|p| p.epoch == epoch).unwrap_or(false);
                if ours {
                    s.proc = None;
                }
                if s.stopped_epoch < epoch && s.busy {
                    s.busy = false;
                    s.rolled_back = true;
                    let tail = s.stderr_tail.trim().to_string();
                    drop(s);
                    let msg = if tail.is_empty() { "Claude stopped before finishing".to_string() } else { format!("Claude stopped: {}", last_lines(&tail, 6)) };
                    let _ = tx.send(AiEvent::Error(msg));
                    if let Some(n) = &notify {
                        n();
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Proc { pid, stdin, epoch })
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Fill in timing and session bookkeeping as events pass through.
fn stamp(st: &Arc<Mutex<State>>, ev: AiEvent) -> AiEvent {
    let mut s = st.lock().unwrap();
    match ev {
        AiEvent::Session { ref id, .. } => {
            s.session = Some(id.clone());
            ev
        }
        AiEvent::TextDelta(_) | AiEvent::ToolCall { .. } | AiEvent::Text(_) => {
            if s.first_output.is_none() {
                s.first_output = Some(Instant::now());
            }
            if matches!(ev, AiEvent::ToolCall { .. }) {
                s.tool_calls += 1;
            }
            ev
        }
        AiEvent::Done(mut t) => {
            s.busy = false;
            s.dones += 1;
            if !t.session_id.is_empty() {
                s.session = Some(t.session_id.clone());
            }
            if let Some(at) = s.sent_at {
                t.wall_ms = at.elapsed().as_millis() as u64;
                t.first_output_ms = s.first_output.map(|f| f.duration_since(at).as_millis() as u64);
            }
            t.tool_calls = s.tool_calls;
            AiEvent::Done(t)
        }
        AiEvent::Error(e) => {
            s.busy = false;
            s.dones += 1;
            s.rolled_back = true;
            AiEvent::Error(e)
        }
        other => other,
    }
}

fn schedule_idle_close(st: Arc<Mutex<State>>, epoch: u64, idle: Duration) {
    let dones = st.lock().unwrap().dones;
    std::thread::spawn(move || {
        std::thread::sleep(idle);
        let mut s = st.lock().unwrap();
        if s.dones == dones && !s.busy && s.proc.as_ref().map(|p| p.epoch == epoch).unwrap_or(false) {
            // Closing stdin ends claude cleanly; the session stays resumable.
            s.stopped_epoch = epoch;
            s.proc = None;
        }
    });
}

fn last_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join(" | ")
}

/// `CLAUDE_CODE_OAUTH_TOKEN=...` from a .env-style file, or the whole file if it's just a token.
fn read_token(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("CLAUDE_CODE_OAUTH_TOKEN=") {
            let v = v.trim().trim_matches('"').trim_matches('\'');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    let t = text.trim();
    (t.starts_with("sk-ant-") && !t.contains(char::is_whitespace)).then(|| t.to_string())
}

/// Kill a process and all its children.
pub fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
}

/// stream-json lines to events.
#[derive(Default)]
pub struct Parser {
    /// Text streamed so far for the current block (deltas), to avoid re-sending it.
    streamed: bool,
}

fn text_of(content: &J) -> String {
    match content {
        J::String(s) => s.clone(),
        J::Array(a) => {
            let mut parts = Vec::new();
            let mut images = 0;
            for b in a {
                match b.get("type").and_then(|t| t.as_str()) {
                    Some("text") => parts.push(b.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string()),
                    Some("image") => images += 1,
                    _ => {}
                }
            }
            if images > 0 {
                parts.push(format!("[{images} image(s)]"));
            }
            parts.join(" ")
        }
        _ => String::new(),
    }
}

/// One line describing a tool result for the panel.
fn result_summary(text: &str) -> String {
    if let Ok(v) = serde_json::from_str::<J>(text) {
        if let Some(d) = v.get("did").and_then(|d| d.as_str()) {
            return d.to_string();
        }
    }
    let first = text.lines().next().unwrap_or("").trim();
    let mut s: String = first.chars().take(160).collect();
    if first.chars().count() > 160 {
        s.push_str("...");
    }
    s
}

impl Parser {
    pub fn feed(&mut self, line: &str) -> Vec<AiEvent> {
        let line = line.trim();
        if !line.starts_with('{') {
            return Vec::new();
        }
        let Ok(v) = serde_json::from_str::<J>(line) else { return Vec::new() };
        let mut out = Vec::new();
        match v.get("type").and_then(|t| t.as_str()) {
            Some("system") if v.get("subtype").and_then(|s| s.as_str()) == Some("init") => {
                let tools = v.get("tools").and_then(|t| t.as_array()).map(|a| a.iter().filter(|x| x.as_str().map(|s| s.starts_with("mcp__razor__")).unwrap_or(false)).count()).unwrap_or(0);
                let mcp_status = v
                    .get("mcp_servers")
                    .and_then(|m| m.as_array())
                    .map(|a| a.iter().map(|s| format!("{}: {}", s.get("name").and_then(|x| x.as_str()).unwrap_or("?"), s.get("status").and_then(|x| x.as_str()).unwrap_or("?"))).collect::<Vec<_>>().join(", "))
                    .unwrap_or_default();
                out.push(AiEvent::Session {
                    id: v.get("session_id").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                    model: v.get("model").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                    razor_tools: tools,
                    mcp_status,
                });
            }
            Some("stream_event") => {
                let e = &v["event"];
                if e.get("type").and_then(|t| t.as_str()) == Some("content_block_delta") && e["delta"].get("type").and_then(|t| t.as_str()) == Some("text_delta") {
                    if let Some(t) = e["delta"].get("text").and_then(|t| t.as_str()) {
                        self.streamed = true;
                        out.push(AiEvent::TextDelta(t.to_string()));
                    }
                }
            }
            Some("assistant") => {
                if v.get("parent_tool_use_id").map(|p| !p.is_null()).unwrap_or(false) {
                    return out;
                }
                for b in v["message"]["content"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
                    match b.get("type").and_then(|t| t.as_str()) {
                        Some("text") => {
                            let t = b.get("text").and_then(|t| t.as_str()).unwrap_or("");
                            if !t.is_empty() {
                                out.push(AiEvent::Text(t.to_string()));
                            }
                            self.streamed = false;
                        }
                        Some("tool_use") => {
                            let name = b.get("name").and_then(|t| t.as_str()).unwrap_or("").to_string();
                            let input = b.get("input").cloned().unwrap_or(J::Null);
                            out.push(AiEvent::ToolCall {
                                id: b.get("id").and_then(|t| t.as_str()).unwrap_or("").to_string(),
                                summary: summarize_call(&name, &input),
                                name: name.strip_prefix("mcp__razor__").unwrap_or(&name).to_string(),
                            });
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for b in v["message"]["content"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
                    if b.get("type").and_then(|t| t.as_str()) == Some("tool_result") {
                        let text = text_of(b.get("content").unwrap_or(&J::Null));
                        out.push(AiEvent::ToolResult {
                            id: b.get("tool_use_id").and_then(|t| t.as_str()).unwrap_or("").to_string(),
                            ok: !b.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false),
                            summary: result_summary(&text),
                        });
                    }
                }
            }
            Some("result") => {
                let u = &v["usage"];
                let n = |x: &J| x.as_u64().unwrap_or(0);
                let stats = TurnStats {
                    session_id: v.get("session_id").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                    result: v.get("result").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                    duration_ms: n(&v["duration_ms"]),
                    api_ms: n(&v["duration_api_ms"]),
                    turns: n(&v["num_turns"]),
                    input_tokens: n(&u["input_tokens"]),
                    output_tokens: n(&u["output_tokens"]),
                    cache_read_tokens: n(&u["cache_read_input_tokens"]),
                    cache_write_tokens: n(&u["cache_creation_input_tokens"]),
                    cost_usd: v["total_cost_usd"].as_f64().unwrap_or(0.0),
                    ..TurnStats::default()
                };
                if v.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false) {
                    let msg = if stats.result.is_empty() { v.get("subtype").and_then(|s| s.as_str()).unwrap_or("error").to_string() } else { stats.result.clone() };
                    out.push(AiEvent::Error(msg));
                } else {
                    out.push(AiEvent::Done(stats));
                }
            }
            _ => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stream_json() {
        let mut p = Parser::default();
        let init = r#"{"type":"system","subtype":"init","session_id":"abc","model":"claude-x","tools":["mcp__razor__split","mcp__razor__look","Read"],"mcp_servers":[{"name":"razor","status":"connected"}]}"#;
        assert_eq!(
            p.feed(init),
            vec![AiEvent::Session { id: "abc".into(), model: "claude-x".into(), razor_tools: 2, mcp_status: "razor: connected".into() }]
        );
        let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Cut"}}}"#;
        assert_eq!(p.feed(delta), vec![AiEvent::TextDelta("Cut".into())]);
        let asst = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Cutting."},{"type":"tool_use","id":"t1","name":"mcp__razor__split","input":{"at":4.5}}]}}"#;
        let ev = p.feed(asst);
        assert_eq!(ev[0], AiEvent::Text("Cutting.".into()));
        assert_eq!(ev[1], AiEvent::ToolCall { id: "t1".into(), name: "split".into(), summary: "split at 4.50s".into() });
        let res = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"{\"ok\":true,\"did\":\"split 2 item(s) at 4.50s\"}"}]}]}}"#;
        assert_eq!(p.feed(res), vec![AiEvent::ToolResult { id: "t1".into(), ok: true, summary: "split 2 item(s) at 4.50s".into() }]);
        let done = r#"{"type":"result","subtype":"success","is_error":false,"result":"Done.","session_id":"abc","duration_ms":900,"duration_api_ms":700,"num_turns":2,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":20,"cache_read_input_tokens":3000,"cache_creation_input_tokens":500}}"#;
        let AiEvent::Done(t) = &p.feed(done)[0] else { panic!() };
        assert_eq!((t.turns, t.input_tokens, t.output_tokens, t.cache_read_tokens), (2, 10, 20, 3000));
        let err = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"usage limit","session_id":"abc"}"#;
        assert_eq!(p.feed(err), vec![AiEvent::Error("usage limit".into())]);
        assert!(p.feed("not json").is_empty());
    }

    #[test]
    fn env_is_scrubbed() {
        // SAFETY: tests in this module don't read these variables concurrently.
        unsafe {
            std::env::set_var("ANTHROPIC_API_KEY", "nope");
            std::env::set_var("CLAUDE_CODE_ENTRYPOINT", "nope");
            std::env::set_var("CLAUDECODE", "1");
        }
        let (r, _rx) = Runner::new(RunnerConfig::new(json!({}), std::env::temp_dir()));
        let env = r.env();
        assert!(!env.iter().any(|(k, _)| k == "ANTHROPIC_API_KEY" || k == "CLAUDE_CODE_ENTRYPOINT" || k == "CLAUDECODE"));
        assert!(env.iter().any(|(k, v)| k == "CLAUDE_CODE_DISABLE_AUTO_MEMORY" && v == "1"));
        assert!(env.iter().any(|(k, _)| k == "PATH" || k == "Path"));
        let args = r.args(Path::new("m.json"), Path::new("p.md"), Some("sess"));
        let pos = args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(args[pos + 1], "");
        assert!(args.windows(2).any(|w| w[0] == "--resume" && w[1] == "sess"));
    }

    #[test]
    fn token_file() {
        let dir = std::env::temp_dir().join(format!("razor-ai-token-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(".env");
        std::fs::write(&f, "FOO=1\nCLAUDE_CODE_OAUTH_TOKEN=\"sk-ant-oat01-x\"\n").unwrap();
        assert_eq!(read_token(&f).as_deref(), Some("sk-ant-oat01-x"));
        std::fs::write(&f, "nothing here").unwrap();
        assert_eq!(read_token(&f), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
