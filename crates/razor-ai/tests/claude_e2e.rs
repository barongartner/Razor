//! A real Claude Code run on Baron's login: "Remove the silences." against the fake project.
//! Ignored by default because it counts against his plan. Run it with
//! `cargo test -p razor-ai --test claude_e2e -- --ignored --nocapture`.
//! RAZOR_E2E_MODEL picks the model (default sonnet); RAZOR_E2E_FOLLOWUP=1 also sends a second
//! message to the warm process.

mod common;

use common::*;
use razor_ai::{AiEvent, Runner, RunnerConfig, ToolServer, TurnStats};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

fn run_turn(rx: &Receiver<AiEvent>, label: &str) -> TurnStats {
    let t0 = Instant::now();
    loop {
        let ev = rx.recv_timeout(Duration::from_secs(300)).unwrap_or_else(|_| panic!("{label}: no event for 5 minutes"));
        let ms = t0.elapsed().as_millis();
        match ev {
            AiEvent::TextDelta(_) => {}
            AiEvent::Session { id, model, razor_tools, mcp_status } => println!("[{ms:>6} ms] session {id} model {model}, {razor_tools} razor tools ({mcp_status})"),
            AiEvent::Text(t) => println!("[{ms:>6} ms] text: {t}"),
            AiEvent::ToolCall { name, summary, .. } => println!("[{ms:>6} ms] tool {name}: {summary}"),
            AiEvent::ToolResult { ok, summary, .. } => println!("[{ms:>6} ms]   -> {}{summary}", if ok { "" } else { "ERROR " }),
            AiEvent::Done(s) => {
                println!("[{ms:>6} ms] done: {s:?}");
                return s;
            }
            AiEvent::Error(e) => panic!("{label}: {e}"),
            AiEvent::Stopped => panic!("{label}: stopped"),
        }
    }
}

#[test]
#[ignore]
fn claude_removes_the_silences() {
    let f = fixture("e2e");
    let server = ToolServer::start(f.host.clone()).unwrap();
    let work = PathBuf::from(r"F:\Space\Razor\AI\E2E");
    let mut cfg = RunnerConfig::new(server.mcp_config(Path::new(env!("CARGO_BIN_EXE_razor-mcp")), &[]), &work);
    cfg.gate = Some(server.gate());
    cfg.model = Some(std::env::var("RAZOR_E2E_MODEL").unwrap_or_else(|_| "sonnet".into()));
    let (runner, rx) = Runner::new(cfg);

    let before = f.host.duration();
    f.host.begin("Ask AI: Remove the silences.");
    runner.send("Remove the silences.", Some("playhead 0.00s, nothing selected")).unwrap();
    let stats = run_turn(&rx, "first message");
    assert!(f.host.commit(), "the run changed the project");
    let after = f.host.duration();
    println!("duration {before:.2}s -> {after:.2}s, {} edit call(s) applied", f.host.applied.lock().unwrap().len());
    // The fixture has about 6.7 s of dead air (4 pauses plus the tail).
    assert!(after < before - 4.0 && after > before - 9.0, "{before} -> {after}");
    println!(
        "TOKENS in {} out {} cache_read {} cache_write {}; turns {}; tools {}; first output {:?} ms; wall {} ms; api {} ms; cost-equivalent ${:.4}",
        stats.input_tokens, stats.output_tokens, stats.cache_read_tokens, stats.cache_write_tokens, stats.turns, stats.tool_calls, stats.first_output_ms, stats.wall_ms, stats.api_ms, stats.cost_usd
    );
    // One undo takes the whole message back.
    assert!(f.host.undo());
    assert!((f.host.duration() - before).abs() < 1e-6);

    if std::env::var("RAZOR_E2E_FOLLOWUP").is_ok() {
        assert!(runner.warm(), "process stays warm between messages");
        f.host.begin("Ask AI: title");
        runner.send("Put a title at the start that says Dead Air Gone.", None).unwrap();
        let s2 = run_turn(&rx, "follow-up");
        assert!(f.host.commit());
        println!("follow-up: first output {:?} ms, wall {} ms, tokens in {} out {} cache_read {}", s2.first_output_ms, s2.wall_ms, s2.input_tokens, s2.output_tokens, s2.cache_read_tokens);
    }
    runner.shutdown();
}

/// The fixture host plus an export queue that records what it was asked to queue.
struct QueueHost {
    inner: std::sync::Arc<FakeHost>,
    specs: std::sync::Mutex<Vec<razor_ai::ExportSpec>>,
}

impl razor_ai::EditorHost for QueueHost {
    fn project(&self) -> std::sync::Arc<razor_core::Project> {
        razor_ai::EditorHost::project(&*self.inner)
    }
    fn apply(&self, label: &str, edit: razor_ai::EditFn) -> Result<razor_ai::Applied, String> {
        razor_ai::EditorHost::apply(&*self.inner, label, edit)
    }
    fn render_frames(&self, seq: razor_core::SequenceId, times: &[razor_core::Time], width: u32) -> Result<Vec<razor_ai::RenderedFrame>, String> {
        razor_ai::EditorHost::render_frames(&*self.inner, seq, times, width)
    }
    fn queue_export(&self, spec: razor_ai::ExportSpec) -> Result<razor_ai::QueuedExport, String> {
        let mut v = self.specs.lock().unwrap();
        v.push(spec.clone());
        let out = spec.output.unwrap_or_else(|| "/exports/Sequence 1.mkv".into());
        Ok(razor_ai::QueuedExport { job: v.len() as u64, output: out, summary: format!("{:?} {:?} {:?} crf {:?}", spec.container, spec.video_codec, spec.size, spec.crf), warnings: vec![] })
    }
    fn export_queue(&self) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({"presets": [{"id": "youtube_1080p", "name": "YouTube 1080p"}, {"id": "prores_422_hq", "name": "ProRes 422 HQ master"}], "jobs": []}))
    }
}

/// Real Claude runs of prompts that need the gap tools (sequences, shapes, audio fades,
/// markers, frame holds, captions, export). Each prompt is one message and one undo step.
/// `cargo test -p razor-ai --test claude_e2e gap -- --ignored --nocapture`.
#[test]
#[ignore]
fn claude_uses_the_gap_tools() {
    let f = fixture("e2e-gaps");
    let host = std::sync::Arc::new(QueueHost { inner: f.host.clone(), specs: Default::default() });
    let server = ToolServer::start(host.clone()).unwrap();
    let work = std::env::temp_dir().join("razor-ai-e2e-gaps");
    std::fs::create_dir_all(&work).unwrap();
    let mut cfg = RunnerConfig::new(server.mcp_config(Path::new(env!("CARGO_BIN_EXE_razor-mcp")), &[]), &work);
    cfg.gate = Some(server.gate());
    cfg.model = Some(std::env::var("RAZOR_E2E_MODEL").unwrap_or_else(|_| "sonnet".into()));
    let (runner, rx) = Runner::new(cfg);
    let prompts = [
        "Make a new empty sequence called Teaser, then switch back to the main one.",
        "Add YouTube chapter markers at 0 s (Intro) and 20 s (Part 2), both green.",
        "Put a red box with rounded corners behind the bottom third for the first 3 seconds, and fade the second clip's sound out over 2 seconds.",
        "Freeze the frame at 6 seconds of the first clip for the rest of that clip.",
        "Make an empty caption track and type a caption 'Welcome back' from 0.5 to 2 seconds.",
        "Queue an export of the whole sequence as H.265 in MKV, 1280x720, CRF 24, AAC 192k.",
    ];
    for (i, text) in prompts.iter().enumerate() {
        println!("\n=== prompt {}: {text}", i + 1);
        let before = f.host.snapshot();
        f.host.begin(&format!("Ask AI: {text}"));
        runner.send(text, Some("playhead 0.00s, nothing selected")).unwrap();
        run_turn(&rx, text);
        let changed = f.host.commit();
        let p = f.host.snapshot();
        p.validate().unwrap_or_else(|e| panic!("{text}: invalid project {e:?}"));
        println!("project changed: {changed}");
        if changed {
            // One undo takes the message back; then redo it by keeping the edited project.
            assert!(f.host.undo());
            assert_eq!(f.host.snapshot().sequences, before.sequences, "{text}: one undo restores it");
            *f.host.project.lock().unwrap() = p;
        }
    }
    println!("\nexports queued: {:?}", host.specs.lock().unwrap());
    runner.shutdown();
}
