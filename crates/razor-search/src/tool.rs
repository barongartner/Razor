//! The `search_footage` Ask AI tool. razor-ai registers it with its MCP server: the name,
//! description and JSON schema are here so the tool means the same thing everywhere, and
//! [`run`] does the work and returns plain JSON for Claude.

use crate::encoder::TextEncoder;
use crate::index::Index;
use crate::rank::SearchOpts;
use crate::tags::all_labels;
use anyhow::Result;
use serde_json::{Value, json};

pub const NAME: &str = "search_footage";

pub const DESCRIPTION: &str = "Find footage in the project's media by what's on screen (\"goalie save\", \"crowd\", \"sunset\", \
\"close-up of a phone\") and by what's said in it. Returns the best matching media and time ranges (source time, seconds), \
each with a score from 0 to 1, why it matched (visual, said or both), what's said there, and shot tags of the best frame. \
Use a short visual description for what's on screen; quote words to find a line of dialogue.";

/// JSON schema of the tool's arguments.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {"type": "string", "description": "What to look for, e.g. \"goalie making a save\" or \"we won the game\"."},
            "limit": {"type": "integer", "minimum": 1, "maximum": 50, "default": 10, "description": "Max results."},
            "match": {"type": "string", "enum": ["any", "visual", "said"], "default": "any",
                      "description": "Only on-screen matches, only spoken matches, or both."},
            "tags": {"type": "array", "items": {"type": "string", "enum": all_labels()},
                     "description": "Only results whose best frame has all these shot tags."}
        },
        "required": ["query"]
    })
}

/// Run the tool. `enc` embeds queries that aren't cached yet (the helper's query server).
pub fn run(index: &mut Index, enc: Option<&mut dyn TextEncoder>, args: &Value) -> Result<Value> {
    let query = args.get("query").and_then(|q| q.as_str()).unwrap_or("").trim().to_string();
    if query.is_empty() {
        anyhow::bail!("query is empty");
    }
    // Quotes mean "find this line": search transcripts only.
    let quoted = query.len() > 2 && query.starts_with('"') && query.ends_with('"');
    let text = query.trim_matches('"').to_string();
    let mode = args.get("match").and_then(|m| m.as_str()).unwrap_or(if quoted { "said" } else { "any" });
    let opts = SearchOpts {
        k: args.get("limit").and_then(|l| l.as_u64()).unwrap_or(10).clamp(1, 50) as usize,
        visual: mode != "said",
        said: mode != "visual",
        require_tags: args
            .get("tags")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default(),
        ..SearchOpts::default()
    };
    let hits = index.query(enc, &text, &opts)?;
    let indexed = index.entries().iter().filter(|e| e.emb.is_some()).count();
    let with_words = index.entries().iter().filter(|e| !e.words.is_empty()).count();
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    Ok(json!({
        "query": text,
        "results": hits.iter().map(|h| json!({
            "media": h.media.to_string(),
            "name": h.name,
            "start": r3(h.range.start.secs()),
            "end": r3(h.range.end.secs()),
            "best": r3(h.best.secs()),
            "score": r3(h.score as f64),
            "why": h.why.as_str(),
            "said": h.text,
            "tags": h.tags,
        })).collect::<Vec<_>>(),
        "searched": {"media": index.entries().len(), "visually_indexed": indexed, "with_transcript": with_words},
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_lists_tags_and_requires_query() {
        let s = schema();
        assert_eq!(s["required"][0], "query");
        assert!(s["properties"]["tags"]["items"]["enum"].as_array().unwrap().iter().any(|t| t == "close_up"));
    }

    #[test]
    fn empty_query_is_an_error() {
        let dir = std::env::temp_dir().join(format!("razor-search-tool-{}", std::process::id()));
        let mut ix = Index::new(&dir, "toy");
        assert!(run(&mut ix, None, &json!({"query": "  "})).is_err());
        let r = run(&mut ix, None, &json!({"query": "\"hello there\""})).unwrap();
        assert_eq!(r["query"], "hello there");
        assert_eq!(r["results"].as_array().unwrap().len(), 0);
    }
}
