//! The app side of Ask AI: the `EditorHost` trait Razor implements, and `ToolServer`, which
//! accepts the stdio bridge's TCP connection and serves the MCP tools against the host.
//!
//! Flow: Razor starts a `ToolServer` (localhost, random port, random token). The runner points
//! Claude Code at `Razor.exe mcp --port P --token T`; that process is a byte pipe between
//! Claude's stdio and this socket (see `bridge`). The MCP protocol itself is spoken here, in the
//! app, so tool calls run against the live project with no copying or polling.

use crate::tools::{self, Block, Ctx};
use razor_core::*;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ListToolsResult, PaginatedRequestParams,
    ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::Value as J;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A rendered frame for the `look` tool.
#[derive(Clone, Debug)]
pub struct RenderedFrame {
    /// Sequence time it shows.
    pub time: Time,
    /// "image/jpeg" or "image/png".
    pub mime: String,
    pub data: Vec<u8>,
}

/// What an AI edit did, for the panel (summary, items to light up) and for Claude (result).
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    /// One line, e.g. "ripple deleted 3 ranges (4.27 s)".
    pub summary: String,
    pub touched: Vec<ItemId>,
    /// Compact JSON sent back to Claude.
    pub result: J,
}

/// An edit to run on the live project. It restores the project itself when it fails, so a
/// host may simply call it.
pub type EditFn = Box<dyn FnOnce(&mut Project) -> Result<Applied, String> + Send>;

/// Export settings from `queue_export`, already checked for shape and ranges by razor-ai.
/// Names are razor-export's: containers mp4, mov, mkv, webm, gif, png, wav, mp3, m4a, flac;
/// video codecs h264, h265, prores, dnxhr, vp9, av1, gif, png; audio codecs aac, mp3, opus,
/// pcm16, pcm24, flac. The host starts from `preset` (or its default H.264 preset), applies
/// each field that is set, validates the result with razor-export and queues it.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ExportSpec {
    pub sequence: SequenceId,
    /// None: the whole sequence.
    pub range: Option<TimeRange>,
    pub preset: Option<String>,
    /// None: the export folder with the sequence name.
    pub output: Option<PathBuf>,
    pub container: Option<String>,
    pub video_codec: Option<String>,
    /// Exact output size (both set), or None for the sequence size.
    pub size: Option<(u32, u32)>,
    /// letterbox, fill or stretch, for an exact size of another shape.
    pub fit: Option<String>,
    pub fps: Option<f64>,
    pub crf: Option<f64>,
    pub video_kbps: Option<u32>,
    /// "none" drops the sound.
    pub audio_codec: Option<String>,
    pub audio_kbps: Option<u32>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    /// Normalize the mix to this integrated loudness.
    pub loudness_lufs: Option<f64>,
    /// Render on this PC instead of the render helper (only when the person asked for it).
    pub local: bool,
    /// Some(true) burns every caption track in, Some(false) none, None keeps each track's own.
    pub burn_in_captions: Option<bool>,
    /// Write an SRT beside the file.
    pub caption_sidecar: bool,
}

/// A queued export.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct QueuedExport {
    pub job: u64,
    pub output: PathBuf,
    /// One line: "H.265 1280x720 30 fps CRF 26, AAC 320k, MKV".
    pub summary: String,
    pub warnings: Vec<String>,
}

/// What Razor gives the AI tools. Methods are called from the tool server's worker threads,
/// never from the UI thread, and may block.
pub trait EditorHost: Send + Sync + 'static {
    /// The current project. Cheap: the app keeps an `Arc` snapshot it refreshes on change.
    fn project(&self) -> Arc<Project>;

    /// Run `edit` on the live project. The app opened one History transaction when the AI
    /// message started (`History::begin`), so every edit of the message joins it; it commits
    /// on `AiEvent::Done` and aborts on `Stopped` or `Error`. Return what `edit` returns. Use
    /// `Applied::touched` to light up items and `summary` for the change list.
    fn apply(&self, label: &str, edit: EditFn) -> Result<Applied, String>;

    /// Render sequence frames at `times`, `width` pixels wide (height follows the canvas), as
    /// JPEG or PNG. Same compositor as the viewer.
    fn render_frames(&self, seq: SequenceId, times: &[Time], width: u32) -> Result<Vec<RenderedFrame>, String>;

    /// File holding a finished analysis result. Default: `MediaItem::analysis` entries marked
    /// done, relative paths resolved against the project cache dir.
    fn analysis_path(&self, project: &Project, media: MediaId, kind: AnalysisKind) -> Option<PathBuf> {
        let p = PathBuf::from(project.media(media)?.analysis_done(kind)?);
        Some(if p.is_absolute() { p } else { Path::new(&project.settings.cache_dir).join(p) })
    }

    /// Helper-backed jobs (voiceover, footage search, AI masks, reframe detection, AI audio).
    /// Default: the crates' real job APIs on the render helper.
    fn services(&self) -> Arc<dyn crate::services::Services> {
        crate::services::helper()
    }

    /// Frames for auto_color and match_color (clips drawn alone, media frames) of `project`.
    /// None means the host can't decode pictures, and the color tools say so.
    fn color_frames(&self, _project: Arc<Project>) -> Option<Box<dyn razor_color::auto::FrameSource + Send>> {
        None
    }

    /// Source audio for measuring the mix (normalize_loudness): the engine's decoder for
    /// `project`. None means the host can't decode audio, and loudness tools say so.
    fn audio_provider(&self, _project: Arc<Project>) -> Option<Arc<dyn razor_audio::AudioProvider>> {
        None
    }

    /// Queue a render with these settings on the app's export queue (the Export page's
    /// queue). Validation errors come back as plain messages for Claude.
    fn queue_export(&self, _spec: ExportSpec) -> Result<QueuedExport, String> {
        Err("the export queue isn't connected in this editor".into())
    }

    /// The export presets ({id, name, group, summary}) and the queue's jobs ({id, name,
    /// output, state, summary}) as JSON, for Claude to read.
    fn export_queue(&self) -> Result<serde_json::Value, String> {
        Err("the export queue isn't connected in this editor".into())
    }
}

/// Lets Stop cut off AI edits cleanly: `close` waits for an edit in progress to finish and
/// refuses new ones until `open`. Starts open.
#[derive(Clone, Default)]
pub struct EditGate(Arc<RwLock<bool>>);

impl EditGate {
    pub fn open(&self) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = false;
    }
    /// Blocks until no edit is running.
    pub fn close(&self) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = true;
    }
    pub fn is_open(&self) -> bool {
        !*self.0.read().unwrap_or_else(|e| e.into_inner())
    }
    pub(crate) fn run<R>(&self, f: impl FnOnce() -> R) -> Result<R, String> {
        let closed = self.0.read().unwrap_or_else(|e| e.into_inner());
        if *closed {
            return Err("stopped: the user pressed Stop, this edit was not applied".into());
        }
        Ok(f())
    }
}

/// First line the bridge sends: `RAZOR-MCP 1 <token>\n`. The app answers `OK\n`.
pub(crate) const HELLO: &str = "RAZOR-MCP 1 ";

const INSTRUCTIONS: &str = "Razor video editor. Times are seconds on the sequence timeline (fields named source_* are seconds into the media file). Ids: items c12, media m3, tracks V1/A1 or t5, effects e7. Read with get_project before editing.";

/// MCP tool server inside the app.
pub struct ToolServer {
    port: u16,
    token: String,
    gate: EditGate,
    ctx: Arc<Ctx>,
    connections: Arc<AtomicUsize>,
    rt: Option<tokio::runtime::Runtime>,
}

impl ToolServer {
    /// Bind 127.0.0.1 on a free port and start serving on a small runtime of its own.
    pub fn start(host: Arc<dyn EditorHost>) -> std::io::Result<ToolServer> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(8)
            .thread_name("razor-ai")
            .enable_all()
            .build()?;
        let listener = rt.block_on(TcpListener::bind(("127.0.0.1", 0)))?;
        let port = listener.local_addr()?.port();
        let token = new_token();
        let gate = EditGate::default();
        let ctx = Arc::new(Ctx::new(host, gate.clone()));
        let connections = Arc::new(AtomicUsize::new(0));
        rt.spawn(accept_loop(listener, token.clone(), ctx.clone(), connections.clone()));
        Ok(ToolServer { port, token, gate, ctx, connections, rt: Some(rt) })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn token(&self) -> &str {
        &self.token
    }
    pub fn gate(&self) -> EditGate {
        self.gate.clone()
    }
    /// Bridges connected right now.
    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::Relaxed)
    }
    /// Call a tool directly, without MCP (tests, scripting).
    pub fn call(&self, name: &str, args: J) -> Result<tools::Reply, String> {
        tools::call(&self.ctx, name, args)
    }

    /// `--mcp-config` JSON for Claude Code: one stdio server named `razor` that runs
    /// `<exe> <args...> --port P --token T` (for Razor.exe, `args` is `["mcp"]`).
    pub fn mcp_config(&self, exe: &Path, args: &[String]) -> J {
        let mut a: Vec<J> = args.iter().map(|s| J::String(s.clone())).collect();
        a.extend(["--port".into(), J::String(self.port.to_string()), "--token".into(), J::String(self.token.clone())]);
        serde_json::json!({"mcpServers": {"razor": {"type": "stdio", "command": exe.to_string_lossy(), "args": a}}})
    }
}

impl Drop for ToolServer {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

/// 128 random bits from the OS-seeded hasher keys, hex encoded.
pub(crate) fn new_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::with_capacity(32);
    for i in 0..2u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        h.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn accept_loop(listener: TcpListener, token: String, ctx: Arc<Ctx>, connections: Arc<AtomicUsize>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let (token, ctx, connections) = (token.clone(), ctx.clone(), connections.clone());
        tokio::spawn(async move {
            connections.fetch_add(1, Ordering::Relaxed);
            let _ = serve_connection(stream, &token, ctx).await;
            connections.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

async fn serve_connection(stream: TcpStream, token: &str, ctx: Arc<Ctx>) -> anyhow::Result<()> {
    stream.set_nodelay(true)?;
    let (mut rd, mut wr) = stream.into_split();
    // Read the hello byte by byte so nothing after the newline is swallowed.
    let mut line = Vec::with_capacity(64);
    let read_hello = async {
        let mut b = [0u8; 1];
        loop {
            if rd.read(&mut b).await? == 0 {
                anyhow::bail!("closed before hello");
            }
            if b[0] == b'\n' {
                return Ok(());
            }
            line.push(b[0]);
            if line.len() > 256 {
                anyhow::bail!("hello too long");
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), read_hello).await??;
    let expected = format!("{HELLO}{token}");
    let got = String::from_utf8_lossy(&line);
    if !same(got.trim_end_matches('\r').as_bytes(), expected.as_bytes()) {
        wr.write_all(b"NO\n").await?;
        anyhow::bail!("bad token");
    }
    wr.write_all(b"OK\n").await?;
    let server = RazorMcp { ctx }.serve((rd, wr)).await?;
    server.waiting().await?;
    Ok(())
}

#[derive(Clone)]
struct RazorMcp {
    ctx: Arc<Ctx>,
}

impl ServerHandler for RazorMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("razor", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(&self, _request: Option<PaginatedRequestParams>, _context: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools::mcp_tools()))
    }

    async fn call_tool(&self, request: CallToolRequestParams, _context: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        let ctx = self.ctx.clone();
        let name = request.name.to_string();
        let args = J::Object(request.arguments.unwrap_or_default());
        // Tools read files, render frames and wait on the project lock: keep them off the
        // async workers.
        let out = tokio::task::spawn_blocking(move || tools::call(&ctx, &name, args))
            .await
            .unwrap_or_else(|e| Err(format!("tool crashed: {e}")));
        Ok(match out {
            Ok(reply) => CallToolResult::success(to_blocks(reply)).into(),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e)]).into(),
        })
    }
}

fn to_blocks(r: tools::Reply) -> Vec<ContentBlock> {
    use base64::Engine;
    r.blocks
        .into_iter()
        .map(|b| match b {
            Block::Text(t) => ContentBlock::text(t),
            Block::Image { mime, data } => ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(&data), mime),
        })
        .collect()
}
