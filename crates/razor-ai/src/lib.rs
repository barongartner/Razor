//! Ask AI: Claude edits the timeline through MCP tools, running on Baron's Max login through
//! the local Claude Code CLI (no API key, no per-token billing).
//!
//! How the app wires it up:
//!
//! 1. `host::ToolServer::start(host)` with the app's `EditorHost` (project snapshot, apply an
//!    edit inside the open History transaction, render frames for `look`).
//! 2. `runner::Runner::new(RunnerConfig { mcp_config: server.mcp_config(exe, &["mcp".into()]),
//!    gate: Some(server.gate()), .. })`.
//! 3. In `main`, before any UI: `if let Some(code) = razor_ai::bridge::main_if_mcp() {
//!    std::process::exit(code) }`. Claude Code starts `Razor.exe mcp --port P --token T` as its
//!    MCP server and that process relays stdio to the running app.
//! 4. On send: `History::begin("Ask AI: ...")`, `runner.send(text, Some(context))`. On
//!    `AiEvent::Done` commit; on `Stopped` or `Error` abort. Each message is one undo step.

pub mod analysis;
pub mod bridge;
pub mod host;
pub mod runner;
pub mod services;
pub mod tools;

pub use host::{Applied, EditFn, EditGate, EditorHost, ExportSpec, QueuedExport, RenderedFrame, ToolServer};
pub use runner::{AiEvent, Isolation, Runner, RunnerConfig, TurnStats};
pub use services::{HelperServices, Services};

/// The editor Claude's system prompt.
pub const SYSTEM_PROMPT: &str = include_str!("prompt.md");
