//! Open .prproj files and print what came across.
//!
//! `cargo run -p razor-prproj --example import -- [--timeline] [--json out.razorproj] <file.prproj>...`

use razor_core::*;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let timeline = take_flag(&mut args, "--timeline");
    let json = take_value(&mut args, "--json");
    for a in &args {
        match razor_prproj::import(a) {
            Ok((p, r)) => {
                print!("{}", r.summary());
                println!("validate: {}", match p.validate() { Ok(()) => "ok".to_string(), Err(e) => e.join("; ") });
                if timeline {
                    print_timeline(&p);
                }
                if let Some(out) = &json {
                    std::fs::write(out, p.to_json()).expect("write json");
                }
            }
            Err(e) => println!("{a}: {e:#}"),
        }
        println!();
    }
}

fn take_flag(args: &mut Vec<String>, f: &str) -> bool {
    let n = args.len();
    args.retain(|a| a != f);
    n != args.len()
}

fn take_value(args: &mut Vec<String>, f: &str) -> Option<String> {
    let i = args.iter().position(|a| a == f)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn print_timeline(p: &Project) {
    for m in &p.media {
        println!("  media {} '{}' {:?} {:.3}s{} {}", m.id, m.name, m.info.kind, if m.info.duration == Time::MAX { f64::INFINITY } else { m.info.duration.secs() }, if m.offline { " OFFLINE" } else { "" }, m.path);
    }
    for s in &p.sequences {
        let st = &s.settings;
        println!("  sequence {} '{}' {}x{} {}/{} {} Hz, {} markers{}", s.id, s.name, st.width, st.height, st.rate.num, st.rate.den, st.sample_rate, s.markers.len(), if p.active_sequence == Some(s.id) { " (active)" } else { "" });
        for t in s.tracks() {
            println!("    {} {}{}{}", t.name, if t.locked { "locked " } else { "" }, if t.muted { "muted " } else { "" }, if t.hidden { "hidden" } else { "" });
            for it in &t.items {
                let sp = |s: &Speed| {
                    format!(
                        "speed {}{}{}{}",
                        s.rate,
                        if s.reverse { " reversed" } else { "" },
                        if s.remap.is_empty() { String::new() } else { format!(" remap {} keys", s.remap.len()) },
                        if s.frame_blend != FrameBlend::Nearest { format!(" {:?}", s.frame_blend) } else { String::new() }
                    )
                };
                let kind = match &it.kind {
                    ItemKind::Media { media, source_in, speed, .. } => format!("media {} in {:.3}s {}", media, source_in.secs(), sp(speed)),
                    ItemKind::Nested { sequence, source_in, speed } => format!("nested {} in {:.3}s {}", sequence, source_in.secs(), sp(speed)),
                    ItemKind::Title(t) => format!("title {:?} {} {:.0}px", t.text, t.style.font, t.style.size),
                    ItemKind::Generator(g) => format!("generator {}", g.kind),
                    ItemKind::Adjustment => "adjustment".to_string(),
                    other => format!("{other:?}"),
                };
                let tr = it.effect("razor.transform").map(|e| {
                    let pos = e.get("position", Time::ZERO).map(|v| v.as_vec2()).unwrap_or([0.5, 0.5]);
                    let sc = e.get("scale", Time::ZERO).map(|v| v.f()).unwrap_or(100.0);
                    format!(" pos {:.3},{:.3} scale {:.1}", pos[0], pos[1], sc)
                });
                let vol = it.effect("razor.volume").map(|e| format!(" vol {:.1}dB", e.get("level", Time::ZERO).map(|v| v.f()).unwrap_or(0.0)));
                let op = it.effect("razor.opacity").map(|e| {
                    let o = e.get("opacity", Time::ZERO).map(|v| v.f()).unwrap_or(100.0);
                    let b = e.get("blend", Time::ZERO).map(|v| v.as_str().to_string()).unwrap_or_default();
                    if o != 100.0 || b != "normal" { format!(" opacity {o:.0} {b}") } else { String::new() }
                });
                let keys: usize = it.effects.iter().flat_map(|e| e.params.values()).filter(|p| p.animated()).count();
                let fx: Vec<&str> = it.effects.iter().filter(|e| !e.kind.starts_with("razor.transform") && !["razor.opacity", "razor.volume", "razor.pan"].contains(&e.kind.as_str())).map(|e| e.kind.as_str()).collect();
                println!(
                    "      {} '{}' {:.3}s +{:.3}s {}{}{}{}{}{}{}{}{}{}",
                    it.id,
                    it.name,
                    it.start.secs(),
                    it.duration.secs(),
                    kind,
                    tr.unwrap_or_default(),
                    vol.unwrap_or_default(),
                    op.unwrap_or_default(),
                    if keys > 0 { format!(" {keys} keyframed") } else { String::new() },
                    if fx.is_empty() { String::new() } else { format!(" fx {fx:?}") },
                    if it.label != Label::None { format!(" label {:?}", it.label) } else { String::new() },
                    if it.markers.is_empty() { String::new() } else { format!(" {} markers", it.markers.len()) },
                    it.link.map(|l| format!(" link {l}")).unwrap_or_default(),
                    if it.enabled { "" } else { " DISABLED" }
                );
            }
            for x in &t.transitions {
                println!("      transition {} at {:.3}s {:.3}s {:?}", x.kind, x.at.secs(), x.duration.secs(), x.align);
            }
        }
    }
}
