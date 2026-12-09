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
