//! `RAZOR_SHOT_DO` steps for this module (`gap:<step>`), so each feature can be walked without
//! a mouse. Returns a step to run again next frame while something is still working.
//!
//! - `revert` (open File > Revert To...), `revert-pick:<row>`, `revert-view`, `revert-restore`,
//!   `revert-back`
//! - `ws-save:<name>`, `ws:<name>`, `ws-delete:<name>`, `ws-reset`
//! - `compare:off|wipe|side`, `wipe:<0..1>`, `grade:<V1@secs>` (adds Black & White)
//! - `duck`, `duck-music:<A2,...>`, `duck-dialogue:<A1,...>`, `duck-amount:<dB>`, `duck-run`
//!   (waits until done)
//! - `record`, `record-arm:<A2>`, `record-start`, `record-wait:<secs>`, `record-stop`
//! - `menu:<File|Window|Audio...>` opens a menu (for a screenshot of it)

use super::*;
use razor_core::{Time, TrackId};

fn audio_tracks(app: &RazorApp, list: &str) -> Vec<TrackId> {
    let s = app.cx.sequence();
    list.split(',').filter_map(|a| a.trim().strip_prefix('A')?.parse::<usize>().ok()).filter_map(|n| s.audio_tracks.get(n.checked_sub(1)?).map(|t| t.id)).collect()
}

pub fn run(app: &mut RazorApp, step: &str, ctx: &egui::Context) -> Option<String> {
    let (verb, arg) = step.split_once(':').unwrap_or((step, ""));
    match verb {
        "revert" => menu(app, ctx, Cmd::RevertTo),
        "revert-pick" => app.gaps.versions.selected = arg.parse().ok(),
        "revert-view" | "revert-restore" => {
            if app.gaps.versions.loading.is_some() {
                versions::frame(app, ctx);
                return Some(format!("gap:{step}"));
            }
            let row = app.gaps.versions.selected.and_then(|i| app.gaps.versions.rows.get(i)).cloned();
            match row {
                Some(r) => {
                    eprintln!("script: version {} {} \"{}\"", r.kind.label(), r.info.path.display(), r.summary);
                    app.gaps.versions.open = false;
                    if verb == "revert-view" { versions::view(app, r) } else { versions::restore(app, &r) }
                }
                None => eprintln!("script: no version picked ({} rows)", app.gaps.versions.rows.len()),
            }
        }
        "revert-back" => versions::back(app),
        "ws-save" => {
            workspaces::save_as(app, arg);
        }
        "ws" => workspaces::switch(app, arg),
        "ws-delete" => workspaces::delete(app, arg),
        "ws-reset" => workspaces::reset(app),
        "compare" => {
            app.set_page(crate::shell::pages::Page::Color);
            app.cx.compare.mode = match arg {
                "wipe" => compare::Mode::Wipe,
                "side" => compare::Mode::Side,
                _ => compare::Mode::Off,
            };
        }
        "wipe" => app.cx.compare.wipe = arg.parse().unwrap_or(0.5),
        "grade" => {
            let Some((tr, t)) = arg.split_once('@') else { return None };
            let t = Time::from_secs(t.parse().unwrap_or(0.0));
            let s = app.cx.sequence();
            let n: usize = tr.get(1..).and_then(|n| n.parse().ok()).unwrap_or(1);
            let item = s.video_tracks.get(n.saturating_sub(1)).and_then(|tr| tr.item_at(t).map(|i| tr.items[i].id));
            let seq = app.cx.seq;
            match item {
                Some(i) => {
                    app.cx.edit("Add Black & White", |p| p.add_effect(seq, i, "razor.color.bw", None).map(|_| ()));
                }
                None => eprintln!("script: no video clip at {arg}"),
            }
        }
        "duck" => menu(app, ctx, Cmd::AutoDuck),
        "duck-music" => app.gaps.duck.music = audio_tracks(app, arg).into_iter().collect(),
        "duck-dialogue" => app.gaps.duck.dialogue = audio_tracks(app, arg).into_iter().collect(),
        "duck-amount" => app.gaps.duck.amount_db = arg.parse().unwrap_or(-12.0),
        "duck-run" => {
            duck::start(app, ctx);
            return Some("gap:duck-wait".into());
        }
        "duck-wait" => {
            if app.gaps.duck.running.is_some() {
                duck::frame(app, ctx);
                return Some("gap:duck-wait".into());
            }
            eprintln!("script: auto duck: {}", app.gaps.duck.last.clone().unwrap_or_default());
        }
        "record" => menu(app, ctx, Cmd::RecordVoiceover),
        "record-arm" => app.gaps.record.armed = audio_tracks(app, arg).first().copied(),
        "record-start" => record::start(app),
        "record-wait" => {
            // Hold for this long after recording (count-in included) began.
            let until = arg.parse::<f64>().unwrap_or(1.0);
            let st = app.gaps.record.take.as_ref().map(|t| t.play_at.elapsed().as_secs_f64());
            if st.map(|e| e < until).unwrap_or(false) {
                return Some(format!("gap:{step}"));
            }
        }
        "record-stop" => record::stop(app, true),
        "menu" => crate::shell::menus::request_open(ctx, arg),
        _ => eprintln!("script: unknown gap step {step}"),
    }
    None
}

