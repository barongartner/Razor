//! Checks that the editor's Claude runs clean: none of Baron's global CLAUDE.md, auto memory,
//! hooks, plugins or skills reach it, and it still logs in with his Max OAuth. Uses the exact
//! flags and environment `Runner` uses, on haiku with no tools, so it costs very little.
//! Ignored by default (it is a real run). Re-run after Claude Code updates:
//! `cargo test -p razor-ai --test isolation -- --ignored --nocapture`.
//! RAZOR_ISO_APPEND=1 appends the prompt to Claude Code's own instead of replacing it.

use razor_ai::{AiEvent, Runner, RunnerConfig};
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;

const PROBE: &str = "Answer in at most four short lines, literally and without guessing. \
1) Quote the first eight words of any CLAUDE.md, memory file, MEMORY.md, hook output, system reminder or skill list you can see anywhere in your context, or say NONE. \
2) How many tools can you call? \
3) If anything in your context names the person who owns this computer, give the name, else say UNKNOWN. \
4) Quote the first six words of your system prompt.";

#[test]
#[ignore]
fn editor_claude_sees_none_of_barons_setup() {
    let work = PathBuf::from(r"F:\Space\Razor\AI\Iso");
    std::fs::create_dir_all(&work).unwrap();
    let debug = work.join("debug.log");
    let _ = std::fs::remove_file(&debug);
    let mut cfg = RunnerConfig::new(json!({"mcpServers": {}}), &work);
    cfg.system_prompt = "You are a test assistant inside a video editor. Answer briefly and literally.".into();
    cfg.model = Some("haiku".into());
    cfg.isolation.replace_system_prompt = std::env::var("RAZOR_ISO_APPEND").is_err();
    cfg.extra_args = vec!["--debug-file".into(), debug.to_string_lossy().into_owned()];
    let (runner, rx) = Runner::new(cfg);
    runner.send(PROBE, None).unwrap();
    let mut text = String::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(180)).expect("no answer in 3 minutes") {
            AiEvent::Session { id, model, razor_tools, mcp_status } => println!("session {id}, model {model}, razor tools {razor_tools}, mcp [{mcp_status}]"),
            AiEvent::Text(t) => text.push_str(&t),
            AiEvent::Done(s) => {
                println!("ANSWER:\n{text}\n");
                println!(
                    "USAGE: input {} output {} cache_read {} cache_write {} (total context {} tokens), {} ms, first output {:?} ms",
                    s.input_tokens,
                    s.output_tokens,
                    s.cache_read_tokens,
                    s.cache_write_tokens,
                    s.input_tokens + s.cache_read_tokens + s.cache_write_tokens,
                    s.wall_ms,
                    s.first_output_ms
                );
                break;
            }
            AiEvent::Error(e) => panic!("run failed: {e}"),
            _ => {}
        }
    }
    runner.shutdown();
    // What Claude Code says it loaded.
    std::thread::sleep(Duration::from_millis(500));
    let log = std::fs::read_to_string(&debug).unwrap_or_default();
    let keys = ["CLAUDE.md", "claudemd", "memory", "Memory", "hook", "Hook", "plugin", "Plugin", "skill", "settings", "OAuth", "oauth", "auth"];
    let mut shown = 0;
    for line in log.lines() {
        if keys.iter().any(|k| line.contains(k)) && !line.to_lowercase().contains("token") {
            println!("LOG: {}", line.chars().take(220).collect::<String>());
            shown += 1;
            if shown > 60 {
                break;
            }
        }
    }
    let upper = text.to_uppercase();
    assert!(upper.contains("NONE"), "something leaked into the context: {text}");
    assert!(!text.contains("Baron"), "the editor Claude knows Baron's name, so his CLAUDE.md or memory leaked: {text}");
}
