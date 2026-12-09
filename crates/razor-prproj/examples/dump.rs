//! Debug tool: print a .prproj object and everything it references, to a depth.
//!
//! `cargo run -p razor-prproj --example dump -- <file.prproj> <object id or uid | Kind> [depth]`
//! With a kind name (e.g. `Sequence`) it dumps every top-level object of that kind.
//! With `--kinds` it counts top-level objects by kind.

use razor_prproj::graph::Graph;
use razor_prproj::xml::{Doc, El, read_maybe_gzip};
use std::collections::HashSet;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let text = read_maybe_gzip(std::path::Path::new(&args[1])).expect("read");
    let doc = Doc::parse(&text).expect("parse");
    let g = Graph::new(&doc);
    let what = args.get(2).map(String::as_str).unwrap_or("--kinds");
    let depth: i32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2);
    if what == "--kinds" {
        let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
        for c in g.root.children() {
            *counts.entry(c.name()).or_default() += 1;
        }
        for (k, v) in counts {
            println!("{v:6} {k}");
        }
        return;
    }
    if what == "--grep" {
        // Print the path of every element whose name or text contains the needle.
        let needle = args[3].as_str();
        for c in g.root.children() {
            for d in c.descendants() {
                if d.name().contains(needle) || d.text().contains(needle) {
                    let t: String = d.text().chars().take(200).collect();
                    println!("{} {} > {}: {}", c.name(), Graph::key(c).unwrap_or("?"), d.name(), t);
                }
            }
        }
        return;
    }
    let mut seen = HashSet::new();
    let targets: Vec<El> = match g.by_id(what).or_else(|| g.by_uid(what)) {
        Some(e) => vec![e],
        None => g.all(what).collect(),
    };
    for t in targets {
        dump(&g, t, depth, "", &mut seen);
    }
}

fn dump<'a>(g: &Graph<'a>, e: El<'a>, depth: i32, ind: &str, seen: &mut HashSet<u32>) {
    if !seen.insert(e.index()) {
        println!("{ind}(again) {} {}", e.name(), Graph::key(e).unwrap_or(""));
        return;
    }
    println!("{ind}### {} {} {}", e.name(), Graph::key(e).unwrap_or(""), e.attr("ClassID").unwrap_or(""));
    body(g, e, depth, &format!("{ind}  "), seen);
}

fn body<'a>(g: &Graph<'a>, e: El<'a>, depth: i32, ind: &str, seen: &mut HashSet<u32>) {
    for c in e.children() {
        let attrs: Vec<String> = c.attrs().filter(|(k, _)| *k != "Version").map(|(k, v)| format!("{k}={v}")).collect();
        let mut t: String = c.text().chars().take(300).collect();
        if c.text().chars().count() > 300 {
            t.push_str("...");
        }
        println!("{ind}{}{}{}", c.name(), if attrs.is_empty() { String::new() } else { format!(" [{}]", attrs.join(" ")) }, if t.is_empty() { String::new() } else { format!(": {t}") });
        if c.name() != "Node" || std::env::var("DUMP_NODE").is_ok() {
            body(g, c, depth, &format!("{ind}  "), seen);
        }
        if depth > 0 {
            if let Some(r) = g.deref(c) {
                dump(g, r, depth - 1, &format!("{ind}    "), seen);
            }
        }
    }
}
