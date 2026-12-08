//! `razor-cli demo <out.razor>`: a small vertical project the fallback renderer can draw
//! completely, for smoke tests on the helper (deploy.sh renders it after every install).
//!
//! 1080x1920 at 30 fps, background #14213d.
//! - V1: red #d62828 Color Matte, 0 to 6 s.
//! - V2: yellow #fcbe48 Color Matte at 50% opacity, 2 to 4 s.
//!
//! So t=1 is red, t=3 is (233, 115, 56), t=7 is the background.

use razor_core::ops::PlaceMode;
use razor_core::{Item, ItemKind, Project, Rgba, SequenceId, Time, TrackId, Value};

pub const BACKGROUND: &str = "#14213d";
pub const RED: &str = "#d62828";
pub const YELLOW: &str = "#fcbe48";

/// A Color Matte item with the default intrinsic effects.
pub fn matte(p: &Project, start: Time, duration: Time, color: Rgba, opacity_pct: f64) -> Item {
    let mut generator = p.new_effect("razor.gen.solid").expect("razor.gen.solid is registered");
    if let Some(c) = generator.params.get_mut("color") {
        c.value = Value::Color(color);
    }
    let mut effects = p.intrinsic_effects(true, false);
    for e in &mut effects {
        if e.kind == "razor.opacity" {
            if let Some(o) = e.params.get_mut("opacity") {
                o.value = Value::Float(opacity_pct);
            }
        }
    }
    Item {
        id: p.alloc(),
        name: "Color Matte".into(),
        start,
        duration,
        kind: ItemKind::Generator(generator),
        effects,
        enabled: true,
        link: None,
        group: None,
        label: Default::default(),
        markers: Vec::new(),
    }
}

fn place(p: &mut Project, s: SequenceId, t: TrackId, item: Item) {
    p.place_item(s, t, item, PlaceMode::Overwrite).expect("demo items fit their tracks");
}

pub fn demo_project() -> Project {
    let mut p = Project::new("Razor CLI Demo");
    let s = p.active_sequence.expect("new projects have a sequence");
    let (v1, v2) = {
        let seq = p.seq_mut(s).expect("active sequence exists");
        seq.settings.width = 1080;
        seq.settings.height = 1920;
        seq.settings.background = Rgba::hex(BACKGROUND).unwrap();
        (seq.video_tracks[0].id, seq.video_tracks[1].id)
    };
    let red = matte(&p, Time::ZERO, Time::from_secs(6.0), Rgba::hex(RED).unwrap(), 100.0);
    place(&mut p, s, v1, red);
    let yellow = matte(&p, Time::from_secs(2.0), Time::from_secs(2.0), Rgba::hex(YELLOW).unwrap(), 50.0);
    place(&mut p, s, v2, yellow);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_json() {
        let p = demo_project();
        let q = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(p, q);
        let s = q.active().unwrap();
        assert_eq!(s.duration(), Time::from_secs(6.0));
        assert_eq!(s.video_tracks[1].items.len(), 1);
    }
}
