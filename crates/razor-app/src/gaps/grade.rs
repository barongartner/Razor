//! Auto Color and Match Color (QA: "+ Auto Color" and "+ Match Color" did nothing). The Color
//! page and the Color menu build a job here; the `Grader` hook (wire/grade.rs) measures it on
//! a worker; `frame` writes the finished plans into each clip's Basic Correction (and, for a
//! match that needs it, a Match Color effect after it) as one undo step.

use crate::app::RazorApp;
use crate::ctx::AppCtx;
use crate::panels::hooks::{GradeDone, GradeJob, GradeKind};
use razor_color::auto::{self, Reference};
use razor_core::*;
use std::sync::Arc;

/// Clips a grade acts on: the selected video clips that can be measured, else the clip the
/// Color page grades.
pub fn targets(cx: &AppCtx) -> Vec<ItemId> {
    let s = cx.sequence();
    let mut v: Vec<ItemId> = cx.selection.items.iter().copied().filter(|i| auto::gradable(&cx.project, cx.seq, *i).is_ok()).collect();
    v.sort_by_key(|i| s.item(*i).map(|it| it.start).unwrap_or(Time::ZERO));
    if v.is_empty() {
        v.extend(crate::panels::color::graded_item(s, cx).map(|i| i.id).filter(|i| auto::gradable(&cx.project, cx.seq, *i).is_ok()));
    }
    v
}

fn start(cx: &mut AppCtx, kind: GradeKind) -> bool {
    let job = GradeJob { project: Arc::new(cx.project.clone()), seq: cx.seq, kind };
    let Some(g) = cx.panels.hooks.grader.as_ref() else {
        cx.status("Auto Color needs the GPU (not connected)");
        return false;
    };
    if !g.start(job) {
        cx.status("Still measuring the last grade");
        return false;
    }
    true
}

/// Auto Color on the selected clips (or the graded clip).
pub fn auto_color(cx: &mut AppCtx) -> bool {
    let items = targets(cx);
    if items.is_empty() {
        cx.status("Auto Color: select a video clip (or park the playhead over one)");
        return false;
    }
    let playhead = cx.playhead;
    start(cx, GradeKind::Auto { items, playhead })
}

/// Match the selected clips (or the graded clip) to `reference`.
pub fn match_color(cx: &mut AppCtx, reference: Reference) -> bool {
    let mut items = targets(cx);
    if let Reference::Item { item, .. } = reference {
        items.retain(|i| *i != item);
    }
    if items.is_empty() {
        cx.status("Match Color: select the clips to match (not the reference itself)");
        return false;
    }
    start(cx, GradeKind::Match { items, reference, all: false })
}

/// "Match all clips to this one": the graded clip is the reference for every other clip.
pub fn match_all(cx: &mut AppCtx) -> bool {
    let Some(hero) = crate::panels::color::graded_item(cx.sequence(), cx).map(|i| i.id) else {
        cx.status("Match All: select the clip everything should look like");
        return false;
    };
    let items = auto::match_all_targets(&cx.project, cx.seq, hero);
    if items.is_empty() {
        cx.status("Match All: no other video clips to match");
        return false;
    }
    start(cx, GradeKind::Match { items, reference: Reference::Item { item: hero, at: None }, all: true })
}

/// Write a finished job as one undo step. Returns the full note (values, notes, skips) for
/// the Color panel; the status bar gets a short line.
pub fn apply(cx: &mut AppCtx, done: GradeDone) -> String {
    let n = done.plans.len();
    let mut msg = if n == 0 {
        format!("{}: nothing graded", done.label)
    } else {
        let plans = done.plans.clone();
        let (seq, is_match) = (done.seq, done.is_match);
        match cx.edit(&done.label, |p| auto::apply_plans(p, seq, &plans, is_match)) {
            Some(()) => {
                cx.highlight = plans.iter().map(|p| p.item).collect();
                if n == 1 {
                    let notes = if done.plans[0].notes.is_empty() { String::new() } else { format!(" ({})", done.plans[0].notes.join("; ")) };
                    format!("{}: {}{notes}. Ctrl+Z undoes it", done.label, done.plans[0].summary())
                } else {
                    format!("{}: graded {n} clips in one step (Ctrl+Z undoes it)", done.label)
                }
            }
            None => format!("{}: the timeline changed while measuring; try again", done.label),
        }
    };
    if let Some((it, why)) = done.failed.first() {
        msg += &format!(". Skipped {} clip{} ({it}: {why})", done.failed.len(), if done.failed.len() == 1 { "" } else { "s" });
    }
    msg
}

/// The status bar's short version of a job's result.
fn short(done: &GradeDone) -> String {
    let n = done.plans.len();
    let mut s = match n {
        0 => format!("{}: nothing graded", done.label),
        1 => format!("{}: Basic Correction set on 1 clip (Ctrl+Z undoes it)", done.label),
        _ => format!("{}: Basic Correction set on {n} clips (Ctrl+Z undoes it)", done.label),
    };
    if !done.failed.is_empty() {
        s += &format!(", {} skipped", done.failed.len());
    }
    s
}

pub fn frame(app: &mut RazorApp) {
    let done = app.cx.panels.hooks.grader.as_ref().and_then(|g| g.poll());
    if let Some(done) = done {
        let line = short(&done);
        let msg = apply(&mut app.cx, done);
        eprintln!("Razor: {msg}");
        let failed = msg.contains("the timeline changed");
        app.cx.panels.grade_note = Some(msg.clone());
        app.status.set(if failed { msg } else { line });
    }
}
