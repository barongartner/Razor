//! `speed_ramp`: the hype-edit speed ramp (Premiere's time remapping, Resolve's retime curve).
//! Presets for the usual moves, or exact points. Points are timeline seconds, so Claude can aim
//! the slowest moment at a beat or a hit it found with `find_beats` or `look`.

use super::edit::{item_ref, partners};
use razor_core::ops::RampPoint;
use super::*;

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Ease {
    Hold,
    Linear,
    EaseIn,
    EaseOut,
    Ease,
}

impl Ease {
    fn interp(self) -> Interp {
        match self {
            Ease::Hold => Interp::Hold,
            Ease::Linear => Interp::Linear,
            Ease::EaseIn => Interp::EaseIn,
            Ease::EaseOut => Interp::EaseOut,
            Ease::Ease => Interp::EaseInOut,
        }
    }
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Preset {
    Hit,
    Punch,
    SlowOut,
    SpeedUp,
}

#[derive(Deserialize, JsonSchema, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct RampPointArg {
    /// Timeline seconds.
    at: f64,
    /// Percent: 100 normal, 0 holds.
    speed: f64,
    #[serde(default)]
    ease: Option<Ease>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpeedRamp {
    item: String,
    #[serde(default)]
    preset: Option<Preset>,
    /// Timeline seconds of the moment (the hit, the drop).
    #[serde(default)]
    at: Option<f64>,
    /// Percent, default 25.
    #[serde(default)]
    slow: Option<f64>,
    /// Percent, default 250.
    #[serde(default)]
    fast: Option<f64>,
    /// Seconds per speed change, default 0.3.
    #[serde(default)]
    ramp: Option<f64>,
    /// Seconds slow, default 0.8.
    #[serde(default)]
    hold: Option<f64>,
    /// Exact ramp, in time order (instead of preset).
    #[serde(default)]
    points: Option<Vec<RampPointArg>>,
    /// Ramp the linked sound too. Default true.
    #[serde(default)]
    linked: Option<bool>,
}

/// Points (timeline seconds, percent, ease) for a preset around `at`.
pub(crate) fn preset_points(p: Preset, at: f64, slow: f64, fast: f64, ramp: f64, hold: f64) -> Vec<(f64, f64, Ease)> {
    match p {
        Preset::Hit => vec![(at - ramp, 100.0, Ease::Ease), (at, slow, Ease::Hold), (at + hold, slow, Ease::Ease), (at + hold + ramp, 100.0, Ease::Linear)],
        Preset::Punch => vec![(at - ramp, fast, Ease::Ease), (at, slow, Ease::Hold), (at + hold, slow, Ease::Ease), (at + hold + ramp, fast, Ease::Linear)],
        Preset::SlowOut => vec![(at - ramp, 100.0, Ease::Ease), (at, slow, Ease::Linear)],
        Preset::SpeedUp => vec![(at, slow, Ease::Ease), (at + ramp, 100.0, Ease::Linear)],
    }
}

pub(crate) fn speed_ramp(_ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: SpeedRamp = parse("speed_ramp", args)?;
    let pts: Vec<(f64, f64, Ease)> = match (&a.preset, &a.points) {
        (Some(pr), None) => {
            let at = a.at.ok_or("a preset needs at: the timeline time of the moment")?;
            let slow = a.slow.unwrap_or(25.0);
            let fast = a.fast.unwrap_or(250.0);
            let ramp = a.ramp.unwrap_or(0.3);
            let hold = a.hold.unwrap_or(0.8);
            if !(slow > 0.0 && slow < 100.0) {
                return Err("slow is a percent between 0 and 100".into());
            }
            if !(fast > 100.0 && fast <= 2000.0) {
                return Err("fast is a percent above 100 (at most 2000)".into());
            }
            if !(ramp > 0.0 && ramp <= 5.0) || !(hold > 0.0 && hold <= 30.0) {
                return Err("ramp is 0 to 5 seconds and hold 0 to 30".into());
            }
            preset_points(*pr, at, slow, fast, ramp, hold)
        }
        (None, Some(list)) if !list.is_empty() => list.iter().map(|x| (x.at, x.speed, x.ease.unwrap_or(Ease::Ease))).collect(),
        _ => return Err("give either preset (with at) or points".into()),
    };
    let label = match a.preset {
        Some(p) => format!("{p:?}").to_lowercase(),
        None => format!("{} points", pts.len()),
    };
    let linked = a.linked.unwrap_or(true);
    Ok(Box::new(move |p: &mut Project| {
        let id = parse_item(&a.item)?;
        let seq = seq_with_item(p, None, id)?;
        let it = item_ref(p, seq, id)?;
        if it.speed().is_none() {
            return Err(format!("{id} is not a media or nested clip, it has no speed"));
        }
        let start = it.start;
        let end = it.end().secs();
        let first = pts.first().map(|x| x.0).unwrap_or(0.0);
        if first >= end {
            return Err(format!("the ramp starts at {first:.3}s, after {id} ends ({end:.3}s)"));
        }
        let local: Vec<RampPoint> = pts.iter().map(|(t, s, e)| (Time::from_secs(*t) - start, *s, e.interp())).collect();
        let mut ids = vec![id];
        if linked {
            ids.extend(partners(p, seq, id));
        }
        for x in &ids {
            p.set_speed_ramp(seq, *x, &local).map_err(e2s)?;
        }
        let it = item_ref(p, seq, id)?;
        let mut msg = format!("ramped {id} ({label})");
        if (it.end().secs() - end).abs() > 1e-3 {
            msg.push_str(&format!(", now ends at {:.3}s (ran out of media)", it.end().secs()));
        }
        Ok(Done::new(seq, msg).touch(ids))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_dip_around_the_moment() {
        let h = preset_points(Preset::Hit, 5.0, 25.0, 250.0, 0.3, 0.8);
        let got: Vec<(f64, f64)> = h.iter().map(|x| ((x.0 * 1000.0).round() / 1000.0, x.1)).collect();
        assert_eq!(got, vec![(4.7, 100.0), (5.0, 25.0), (5.8, 25.0), (6.1, 100.0)]);
        let p = preset_points(Preset::Punch, 5.0, 20.0, 300.0, 0.3, 0.8);
        assert_eq!((p[0].1, p[1].1, p[3].1), (300.0, 20.0, 300.0));
        assert!(preset_points(Preset::SpeedUp, 2.0, 25.0, 250.0, 0.5, 1.0)[0].0 == 2.0);
    }
}
