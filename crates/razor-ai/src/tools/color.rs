//! Auto Color and Match Color: measure clips (frames from the host, a few across each clip)
//! and write the solved Basic Correction, plus a Match Color effect when a match needs it.
//! razor-color does the measuring and solving; the edit is one step of the AI message.

use super::*;
use razor_color::auto::{self, Plan, Reference};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AutoColor {
    items: Vec<String>,
    /// Timeline secs to include.
    #[serde(default)]
    at: Option<f64>,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MatchColor {
    #[serde(default)]
    items: Vec<String>,
    /// Clip (c12) or media (m3) id.
    reference: String,
    /// Secs of one reference frame.
    #[serde(default)]
    reference_at: Option<f64>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    dry_run: bool,
}

fn plan_json(pl: &Plan) -> J {
    let b = &pl.basic;
    let look = |l: &auto::Look| json!({"black": r3(l.black as f64), "median": r3(l.median as f64), "white": r3(l.white as f64), "cast": r3(l.neutral_chroma as f64), "clipped": r3(l.clipped as f64)});
    let mut o = json!({
        "item": pl.item.to_string(),
        "basic": {"temperature": b.temperature, "tint": b.tint, "exposure": r3(b.exposure as f64), "contrast": b.contrast, "highlights": b.highlights, "shadows": b.shadows, "whites": b.whites, "blacks": b.blacks, "saturation": b.saturation},
        "before": look(&pl.before),
        "after": look(&pl.after),
    });
    if let Some(v) = &pl.residual {
        let amount = v.iter().find(|(k, _)| *k == "amount").map(|(_, v)| v.f()).unwrap_or(100.0);
        o["match_color_effect"] = json!(amount);
    }
    if !pl.notes.is_empty() {
        o["notes"] = json!(pl.notes);
    }
    o
}

fn finish_grade(label: &'static str, seq: SequenceId, plans: Vec<Plan>, failed: Vec<(ItemId, String)>, is_match: bool, dry_run: bool) -> Result<Prepared, String> {
    if plans.is_empty() {
        let why = failed.iter().map(|(i, e)| format!("{i}: {e}")).collect::<Vec<_>>().join("; ");
        return Err(format!("nothing to grade ({why})"));
    }
    let grades: Vec<J> = plans.iter().map(plan_json).collect();
    let skipped: Vec<J> = failed.iter().map(|(i, e)| json!({"item": i.to_string(), "why": e})).collect();
    if dry_run {
        let mut out = json!({"dry_run": true, "grades": grades});
        if !skipped.is_empty() {
            out["skipped"] = json!(skipped);
        }
        return Ok(Prepared::Reply(Reply::json(out)));
    }
    Ok(Prepared::Edit(Box::new(move |p: &mut Project| {
        auto::apply_plans(p, seq, &plans, is_match).map_err(e2s)?;
        let n = plans.len();
        let summary = if n == 1 { format!("{label} {}: {}", plans[0].item, plans[0].summary()) } else { format!("{label} on {n} clips") };
        let mut d = Done::new(seq, summary).touch(plans.iter().map(|pl| pl.item)).with("grades", json!(grades));
        if !skipped.is_empty() {
            d = d.with("skipped", json!(skipped));
        }
        Ok(d)
    })))
}

pub(crate) fn auto_color(ctx: &Ctx, args: J) -> Result<Prepared, String> {
    let a: AutoColor = parse("auto_color", args)?;
    if a.items.is_empty() {
        return Err("give the clips to grade in items".into());
    }
    let p = ctx.host.project();
    let ids = a.items.iter().map(|s| parse_item(s)).collect::<Result<Vec<_>, _>>()?;
    let seq = seq_with_item(&p, None, ids[0])?;
    let at = a.at.map(|s| at(&p, seq, s)).transpose()?;
    let mut src = ctx.host.color_frames(p.clone()).ok_or("this editor can't decode pictures here, so it can't measure color")?;
    let mut plans = Vec::new();
    let mut failed = Vec::new();
    for id in ids {
        match auto::plan_auto(&p, seq, id, at, &mut *src) {
            Ok(pl) => plans.push(pl),
            Err(e) => failed.push((id, e)),
        }
    }
    finish_grade("Auto Color", seq, plans, failed, false, a.dry_run)
}

pub(crate) fn match_color(ctx: &Ctx, args: J) -> Result<Prepared, String> {
    let a: MatchColor = parse("match_color", args)?;
    let p = ctx.host.project();
    let r = a.reference.trim();
    let (seq, reference) = if r.starts_with('m') {
        let media = parse_media(&p, r)?;
        let seq = match a.items.first() {
            Some(s) => seq_with_item(&p, None, parse_item(s)?)?,
            None => seq_of(&p, None)?,
        };
        (seq, Reference::Media { media, at: Time::from_secs(a.reference_at.unwrap_or(0.0).max(0.0)) })
    } else {
        let item = parse_item(r)?;
        let seq = seq_with_item(&p, None, item)?;
        let at = a.reference_at.map(|s| at(&p, seq, s)).transpose()?;
        (seq, Reference::Item { item, at })
    };
    let mut ids = a.items.iter().map(|s| parse_item(s)).collect::<Result<Vec<_>, _>>()?;
    if a.all {
        let hero = if let Reference::Item { item, .. } = reference { item } else { ItemId(0) };
        for it in auto::match_all_targets(&p, seq, hero) {
            if !ids.contains(&it) {
                ids.push(it);
            }
        }
    }
    if let Reference::Item { item, .. } = reference {
        ids.retain(|i| *i != item);
    }
    if ids.is_empty() {
        return Err("no clips to match: give items, or all = true".into());
    }
    let mut src = ctx.host.color_frames(p.clone()).ok_or("this editor can't decode pictures here, so it can't measure color")?;
    let pool = auto::reference_pool(&p, seq, &reference, &mut *src)?;
    let mut plans = Vec::new();
    let mut failed = Vec::new();
    for id in ids {
        match auto::plan_match(&p, seq, id, &pool, &mut *src) {
            Ok(pl) => plans.push(pl),
            Err(e) => failed.push((id, e)),
        }
    }
    finish_grade("Match Color", seq, plans, failed, true, a.dry_run)
}
