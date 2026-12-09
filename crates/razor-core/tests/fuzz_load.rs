//! Fuzz the robust loader with damaged project files: cut off at every point, bits flipped,
//! bytes dropped, doubled or zeroed, and hand-mangled JSON (wrong types, nulls, huge and
//! negative numbers, missing keys, shuffled lists). For every input:
//! - loading never panics
//! - a project that loads passes `validate` (repair left nothing unfixed)
//! - it saves and loads back strictly to the same project, and a second robust load has
//!   nothing left to repair or drop
//! - the frame graph and audio graph resolve at a few times without panicking
//!
//! `RAZOR_FUZZ_ITERS` scales the random rounds (default 400 per kind). A failure prints the
//! seed and kind so it can be replayed.

mod common;

use common::*;
use razor_core::*;
use serde_json::{json, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};

fn iters() -> u64 {
    std::env::var("RAZOR_FUZZ_ITERS").ok().and_then(|s| s.parse().ok()).unwrap_or(400)
}

/// Load, then check everything the module docs promise. Returns whether it loaded.
fn check(bytes: &[u8], what: &str) -> bool {
    let r = catch_unwind(AssertUnwindSafe(|| Project::load_robust_bytes(bytes, &LoadOptions::default())));
    let loaded = match r {
        Err(_) => panic!("load panicked on {what}"),
        Ok(Err(_)) => return false,
        Ok(Ok(x)) => x,
    };
    let (p, rep) = loaded;
    let r = catch_unwind(AssertUnwindSafe(|| {
        if let Err(e) = p.validate() {
            panic!("{what}: loaded but invalid:\n{}\nrepairs:\n{}\nunfixed:\n{}", e.join("\n"), rep.repaired.join("\n"), rep.unfixed.join("\n"));
        }
        assert!(rep.unfixed.is_empty(), "{what}: {:?}", rep.unfixed);
        let json = p.to_json();
        let strict = Project::from_json(&json).unwrap_or_else(|e| panic!("{what}: saved file doesn't load strictly: {e}"));
        assert_eq!(strict, p, "{what}: round trip changed the project");
        let (again, rep2) = Project::load_robust(&json, &LoadOptions::default()).unwrap();
        assert_eq!(again, p, "{what}");
        assert!(rep2.repaired.is_empty() && rep2.dropped.is_empty() && rep2.truncated.is_none(), "{what}: second load still found {:?}", rep2.lines());
        for s in &p.sequences {
            let end = s.duration();
            for t in [Time::ZERO, Time(end.0 / 3), Time(end.0 / 2), end - Time(1)] {
                let _ = resolve_frame(&p, s.id, t);
            }
            let _ = resolve_audio(&p, s.id, TimeRange::new(Time::ZERO, Time::from_secs(1.0).min(end.max(Time(1)))));
        }
    }));
    if let Err(e) = r {
        if let Some(s) = e.downcast_ref::<String>() {
            panic!("{s}");
        }
        panic!("check panicked on {what}");
    }
    true
}

fn base() -> String {
    fixture("project-v1-full.razorproj")
}

#[test]
fn cut_off_anywhere() {
    let text = base();
    let b = text.as_bytes();
    let mut loaded = 0;
    // Every byte near the start and end, then every 7th byte through the middle.
    let mut cuts: Vec<usize> = (0..600.min(b.len())).collect();
    cuts.extend((600..b.len()).step_by(7));
    cuts.extend(b.len().saturating_sub(600)..b.len());
    for n in cuts {
        if check(&b[..n], &format!("cut at {n}")) {
            loaded += 1;
        }
    }
    // Once the file is past its opening fields, every cut opens something.
    assert!(loaded > b.len() / 7, "{loaded}");
}

#[test]
fn bit_flips() {
    let text = base();
    let mut loaded = 0;
    for seed in 0..iters() {
        let mut r = Lcg(seed * 7919 + 1);
        let mut b = text.as_bytes().to_vec();
        for _ in 0..1 + r.below(8) {
            let i = r.below(b.len() as u64) as usize;
            b[i] ^= 1 << r.below(8);
        }
        loaded += check(&b, &format!("bit flips, seed {seed}")) as u64;
    }
    assert!(loaded > iters() / 2, "only {loaded} of {} opened", iters());
}

#[test]
fn byte_damage() {
    let text = base();
    for seed in 0..iters() {
        let mut r = Lcg(seed * 104_729 + 3);
        let mut b = text.as_bytes().to_vec();
        for _ in 0..1 + r.below(4) {
            let len = b.len() as u64;
            let i = r.below(len) as usize;
            let n = (1 + r.below(64)) as usize;
            let j = (i + n).min(b.len());
            match r.below(5) {
                0 => {
                    b.drain(i..j);
                }
                1 => {
                    let chunk = b[i..j].to_vec();
                    b.splice(i..i, chunk);
                }
                2 => b[i..j].iter_mut().for_each(|x| *x = 0),
                3 => b[i..j].iter_mut().for_each(|x| *x = r.below(256) as u8),
                _ => {
                    // A sector of another file.
                    let junk: Vec<u8> = (0..512).map(|_| r.below(256) as u8).collect();
                    b.splice(i..j, junk);
                }
            }
        }
        check(&b, &format!("byte damage, seed {seed}"));
    }
}

/// Every path to a value in the JSON.
fn paths(v: &Value, here: &mut Vec<Value>, out: &mut Vec<Vec<Value>>) {
    out.push(here.clone());
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                here.push(json!(k));
                paths(x, here, out);
                here.pop();
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                here.push(json!(i));
                paths(x, here, out);
                here.pop();
            }
        }
        _ => {}
    }
}

fn at<'a>(v: &'a mut Value, path: &[Value]) -> &'a mut Value {
    let mut v = v;
    for p in path {
        v = match p {
            Value::String(k) => &mut v[k.as_str()],
            Value::Number(i) => &mut v[i.as_u64().unwrap() as usize],
            _ => unreachable!(),
        };
    }
    v
}

#[test]
fn hand_mangled_json() {
    let original: Value = serde_json::from_str(&base()).unwrap();
    let mut all = Vec::new();
    paths(&original, &mut Vec::new(), &mut all);
    let replacements = [
        json!(null),
        json!(-1),
        json!(0),
        json!(1),
        json!(i64::MAX),
        json!(i64::MIN),
        json!(u64::MAX),
        json!(1e300),
        json!(-1e300),
        json!(0.5),
        json!(""),
        json!("x"),
        json!([]),
        json!({}),
        json!(true),
        json!([1, 2, 3]),
        json!({"type": "unknown"}),
    ];
    let mut loaded = 0;
    for seed in 0..iters() * 2 {
        let mut r = Lcg(seed * 31_337 + 5);
        let mut v = original.clone();
        for _ in 0..1 + r.below(5) {
            let path = &all[r.below(all.len() as u64) as usize];
            if path.is_empty() {
                continue;
            }
            let (last, parent_path) = path.split_last().unwrap();
            // The path may no longer exist after an earlier change in this round.
            let parent = {
                let mut cur = &v;
                let mut ok = true;
                for p in parent_path {
                    let next = match p {
                        Value::String(k) => cur.get(k.as_str()),
                        Value::Number(i) => cur.get(i.as_u64().unwrap() as usize),
                        _ => None,
                    };
                    match next {
                        Some(n) => cur = n,
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                ok && (cur.is_object() || cur.is_array())
            };
            if !parent {
                continue;
            }
            let parent = at(&mut v, parent_path);
            match (r.below(4), parent, last) {
                // Remove the key or element.
                (0, Value::Object(o), Value::String(k)) => {
                    o.remove(k);
                }
                (0, Value::Array(a), Value::Number(i)) => {
                    let i = i.as_u64().unwrap() as usize;
                    if i < a.len() {
                        a.remove(i);
                    }
                }
                // Swap two elements of a list.
                (1, Value::Array(a), _) if a.len() > 1 => {
                    let i = r.below(a.len() as u64) as usize;
                    let j = r.below(a.len() as u64) as usize;
                    a.swap(i, j);
                }
                // Copy an element (same ids twice).
                (2, Value::Array(a), Value::Number(i)) => {
                    let i = i.as_u64().unwrap() as usize;
                    if i < a.len() {
                        let x = a[i].clone();
                        a.push(x);
                    }
                }
                // Replace with something of the wrong type or a silly number.
                (_, Value::Object(o), Value::String(k)) => {
                    if o.contains_key(k) {
                        o[k] = replacements[r.below(replacements.len() as u64) as usize].clone();
                    }
                }
                (_, Value::Array(a), Value::Number(i)) => {
                    let i = i.as_u64().unwrap() as usize;
                    if i < a.len() {
                        a[i] = replacements[r.below(replacements.len() as u64) as usize].clone();
                    }
                }
                _ => {}
            }
        }
        loaded += check(v.to_string().as_bytes(), &format!("mangled JSON, seed {seed}")) as u64;
    }
    assert!(loaded > iters(), "only {loaded} of {} opened", iters() * 2);
}

#[test]
fn hand_written_oddities() {
    let p = rich();
    let good = p.to_json();
    let cases: Vec<(String, bool)> = vec![
        (String::new(), false),
        ("null".into(), false),
        ("[]".into(), false),
        ("{}".into(), false),
        ("\"project\"".into(), false),
        ("{\"version\": 1}".into(), true),
        ("{\"sequences\": []}".into(), true),
        ("{\"version\": \"one\", \"sequences\": 5, \"media\": {\"a\": 1}}".into(), true),
        (format!("{good}{good}"), true),
        (format!("{good}\n\0\0\0\0"), true),
        (good.replace(':', ": "), true),
        (good.replace("\"next_id\"", "\"next_id_old\""), true),
        ("[".repeat(10_000), false),
        ("{\"a\":".repeat(10_000), false),
        (format!("{{\"version\":1,\"sequences\":{}{}", "[".repeat(5000), "]".repeat(5000)), true),
    ];
    for (i, (text, should_open)) in cases.iter().enumerate() {
        let opened = check(text.as_bytes(), &format!("oddity {i}"));
        assert_eq!(opened, *should_open, "oddity {i}: {}", &text[..text.len().min(80)]);
    }
    // Not UTF-8 inside a name: the name keeps the rest of its characters.
    let mut b = good.clone().into_bytes();
    let at = good.find("Mustangs").unwrap();
    b[at + 1] = 0xff;
    let (q, rep) = Project::load_robust_bytes(&b, &LoadOptions::default()).unwrap();
    assert_eq!(q.name, "M\u{fffd}stangs Reel");
    assert!(rep.notes.iter().any(|n| n.contains("damaged character")));
}
