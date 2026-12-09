//! `RAZOR_SHOT_DO` steps for this module (`item:<step>`), so each menu item can be walked
//! without a mouse. Returns a step to run again next frame while something is still working.
//!
//! - `rename:<name>`: type `<name>` into the open Rename dialog and press Rename
//! - `channels:<stereo|left|right|mono|swap|dual>`: pick that in the open Audio Channels
//!   dialog and press OK
//! - `normalize:peak|lufs:<target>[:together]`: set the open Normalize dialog and run it
//!   (waits until the clip gain is set)
//! - `still:png|jpg[:<folder>][:import]`: set the open Export Frame dialog and export (waits
//!   until the file is written)
//! - `prefs:<key>=<value>,...`: change the open Preferences dialog (autosave, versions, still,
//!   cache, proxies, helper, host, width, height, res, device) and press OK
//! - `bar`: print the render bar (and the engine's heavy and rendered ranges)
//! - `autocap[:social]`: press Create Captions in the open Auto Captions dialog (doesn't wait)
//! - `autocap-wait:<frames>`: wait up to that many frames for it to finish, then print the result
//! - `transcript:<file.json>`: a finished transcript for the first media item (what the
//!   helper's job leaves behind)
//! - `aitool:<tool>:<json args>`: call an Ask AI tool through razor-ai's real tool server (as
//!   Claude would) and print the reply; waits for it
//! - `rename-target:clip|marker|media|sequence|track:<n>`: pick the dialog's target (track n
//!   counts V1 up, then A1 up, from 1)

use super::*;

pub fn run(app: &mut RazorApp, step: &str, ctx: &egui::Context) -> Option<String> {
    let (verb, arg) = step.split_once(':').unwrap_or((step, ""));
    match verb {
        "rename" => match app.items.rename.open.clone() {
            Some((t, _)) => {
                if rename::apply(app, t, arg) {
                    app.items.rename.open = None;
                }
            }
            None => eprintln!("script: the Rename dialog isn't open"),
        },
        "channels" => {
            if app.items.channels.open.is_none() {
                eprintln!("script: the Audio Channels dialog isn't open");
            } else if channels::apply(app, arg) {
                app.items.channels.open = None;
            }
        }
        "normalize" => {
            if app.items.normalize.running.is_some() {
                normalize::frame(app, ctx);
                return Some(format!("item:{step}"));
            }
            let mut it = arg.split(':');
            let st = &mut app.items.normalize;
            match (it.next(), it.next().and_then(|v| v.parse::<f64>().ok())) {
                (Some("peak"), Some(v)) => {
                    st.mode = normalize::Mode::Peak;
                    st.peak_db = v;
                }
                (Some("lufs"), Some(v)) => {
                    st.mode = normalize::Mode::Loudness;
                    st.lufs = v;
                }
                _ => {
                    eprintln!("script: normalize:{arg}?");
                    return None;
                }
            }
            st.together = it.next() == Some("together");
            normalize::start(app, ctx);
            return Some("item:normalize-wait".into());
        }
        "normalize-wait" => {
            if app.items.normalize.running.is_some() {
                normalize::frame(app, ctx);
                return Some("item:normalize-wait".into());
            }
            eprintln!("script: normalize: {}", app.items.normalize.last.clone().unwrap_or_default());
        }
        "still" => {
            let mut it = arg.split(':');
            let st = &mut app.items.still;
            st.format = if it.next() == Some("jpg") { still::Format::Jpeg } else { still::Format::Png };
            for x in it {
                if x == "import" {
                    st.import = true;
                } else if !x.is_empty() {
                    st.folder = x.to_string();
                }
            }
            still::start(app, ctx);
            return Some("item:still-wait".into());
        }
        "still-wait" => {
            if app.items.still.running.is_some() {
                still::frame(app, ctx);
                return Some("item:still-wait".into());
            }
            eprintln!("script: still: {}", app.items.still.last.clone().unwrap_or_default());
        }
        "prefs" => {
            let Some(mut d) = app.items.prefs.open.take() else {
                eprintln!("script: the Preferences dialog isn't open");
                return None;
            };
            for kv in arg.split(',') {
                let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
                let f = v.parse::<f64>().unwrap_or(0.0);
                match k {
                    "autosave" => d.app.autosave_minutes = f,
                    "versions" => d.app.autosave_versions = f as usize,
                    "still" => d.still_secs = f,
                    "cache" => d.project.cache_dir = v.into(),
                    "proxies" => d.project.proxy_mode = if v == "off" { razor_core::ProxyMode::Off } else { razor_core::ProxyMode::Auto },
                    "helper" => d.app.helper_enabled = v == "on",
                    "host" => d.app.helper_host = v.into(),
                    "width" => d.project.default_sequence.width = f as u32,
                    "height" => d.project.default_sequence.height = f as u32,
                    "res" => d.app.playback_resolution = v.into(),
                    "device" => d.app.audio_device = v.into(),
                    _ => eprintln!("script: prefs: unknown {k}"),
                }
            }
            let msg = prefs::apply(app, d);
            eprintln!("script: prefs: {msg}");
        }
        "bar" => {
            let f = |v: &[razor_core::TimeRange]| v.iter().map(|r| format!("{:.2}..{:.2}", r.start.secs(), r.end.secs())).collect::<Vec<_>>().join(" ");
            if let Some(w) = &app.wire {
                eprintln!("script: heavy [{}] rendered [{}] progress {:?} preview frames played {}", f(&w.rt.program().heavy_ranges()), f(&w.rt.program().rendered_ranges()), w.rt.program().stats().preview_progress, w.rt.program().stats().preview_frames);
            }
            let bar: Vec<String> = app.timeline.render_bar.iter().map(|(r, c)| format!("{:.2}..{:.2} {}", r.start.secs(), r.end.secs(), if *c == crate::theme::OK { "green" } else if *c == crate::theme::DANGER { "red" } else { "yellow" })).collect();
            eprintln!("script: render bar [{}]", bar.join(", "));
        }
        "autocap" => {
            if arg == "social" {
                app.items.autocap.style = autocap::Style::Social;
            }
            if app.items.autocap.waiting.is_none() {
                autocap::start(app);
            }
            if let Some(m) = autocap::step(app) {
                app.items.autocap.last = Some(m);
            }
            eprintln!("script: autocap: {} | helper: {}", app.items.autocap.last.clone().unwrap_or_default(), autocap::helper_problem(app).unwrap_or_else(|| "answers".into()));
        }
        "autocap-wait" => {
            let n: i64 = arg.parse().unwrap_or(0);
            if app.items.autocap.waiting.is_some() && n > 0 {
                autocap::frame(app, ctx);
                return Some(format!("item:autocap-wait:{}", n - 1));
            }
            eprintln!("script: autocap: {} | helper: {}", app.items.autocap.last.clone().unwrap_or_default(), autocap::helper_problem(app).unwrap_or_else(|| "answers".into()));
        }
        "transcript" => {
            if let Some(m) = app.cx.project.media.first_mut() {
                m.analysis.insert(razor_core::AnalysisKind::Transcript, razor_core::AnalysisEntry { path: arg.to_string(), status: razor_core::JobStatus::Done, error: None });
                app.cx.project.revision += 1;
                eprintln!("script: transcript {arg} on {}", m.name);
            }
        }
        "aitool" => {
            let Some(tools) = app.wire.as_ref().and_then(|w| w.tools.clone()) else {
                eprintln!("script: Ask AI isn't connected");
                return None;
            };
            let (name, json) = arg.split_once(':').unwrap_or((arg, "{}"));
            let args: serde_json::Value = serde_json::from_str(json).unwrap_or_else(|e| {
                eprintln!("script: aitool args: {e}");
                serde_json::json!({})
            });
            let name = name.to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let r = match tools.call(&name, args) {
                    Ok(r) => format!("{name} ok: {}", r.text_content()),
                    Err(e) => format!("{name} failed: {e}"),
                };
                let _ = tx.send(r);
            });
            app.items.ai_call = Some(rx);
            return Some("item:aitool-wait".into());
        }
        "aitool-wait" => {
            let Some(rx) = &app.items.ai_call else { return None };
            match rx.try_recv() {
                Ok(r) => {
                    eprintln!("script: {r}");
                    app.items.ai_call = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return Some("item:aitool-wait".into()),
                Err(_) => app.items.ai_call = None,
            }
        }
        "rename-target" => {
            let s = app.cx.sequence();
            let t = match arg.split_once(':').map(|x| x.0).unwrap_or(arg) {
                "clip" => app.cx.selection.items.first().map(|i| rename::Target::Clip(*i)),
                "marker" => app.cx.selection.marker.or(s.markers.first().map(|m| m.id)).map(rename::Target::Marker),
                "media" => app.cx.selection.media.first().or(app.cx.project.media.first().map(|m| &m.id)).map(|m| rename::Target::Media(*m)),
                "sequence" => Some(rename::Target::Sequence(app.cx.seq)),
                "track" => {
                    let n: usize = arg.split_once(':').and_then(|x| x.1.parse().ok()).unwrap_or(1);
                    s.tracks().nth(n.saturating_sub(1)).map(|t| rename::Target::Track(t.id))
                }
                _ => None,
            };
            match (t, app.items.rename.open.as_mut()) {
                (Some(t), Some(o)) => *o = (t, rename::name_of(&app.cx.project, app.cx.seq, t).unwrap_or_default()),
                _ => eprintln!("script: rename-target {arg}: no such target or no dialog"),
            }
        }
        _ => eprintln!("script: unknown item step {step}"),
    }
    None
}
