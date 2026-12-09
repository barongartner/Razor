//! Multicam: the angles of the multicam clip under the playhead (or the selected one) in a
//! grid. Click an angle, or press 1-9 with the pointer over the panel, to cut to it at the
//! playhead: the clip splits there and the right side switches angle.

use super::hooks::Picture;
use super::style;
use crate::ctx::AppCtx;
use crate::panel::Panel;
use eframe::egui::{self, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use razor_core::*;

#[derive(Default)]
pub struct MulticamPanel {}

/// The multicam item to switch: the selected one, else the top one under the playhead.
pub fn multicam_at<'a>(s: &'a Sequence, selected: &[ItemId], playhead: Time) -> Option<&'a Item> {
    let is_mc = |it: &&Item| matches!(it.kind, ItemKind::Multicam { .. });
    selected.iter().filter_map(|id| s.item(*id)).find(is_mc).or_else(|| s.video_tracks.iter().rev().filter_map(|t| t.item_at(playhead).map(|i| &t.items[i])).find(is_mc))
}

/// Cut to `angle` at `at`: split the clip there and switch the right side. At the clip's
/// first frame the whole clip switches. Returns the item now showing the angle.
pub fn cut_to_angle(p: &mut Project, seq: SequenceId, item: ItemId, at: Time, angle: u32) -> EditResult<ItemId> {
    let it = p.seq(seq)?.item(item).ok_or_else(|| EditError::NotFound(item.to_string()))?;
    let ItemKind::Multicam { multicam, angle: cur, .. } = it.kind else {
        return Err(EditError::Invalid("not a multicam clip".into()));
    };
    let n = p.multicam(multicam).map(|m| m.angles.len()).unwrap_or(0) as u32;
    if angle >= n {
        return Err(EditError::Invalid(format!("there's no angle {}", angle + 1)));
    }
    if !it.range().contains(at) {
        return Err(EditError::Invalid("the playhead isn't over this clip".into()));
    }
    if cur == angle {
        return Ok(item);
    }
    let target = if at == it.start { item } else { *p.split_items(seq, &[item], at)?.first().ok_or_else(|| EditError::Invalid("couldn't cut there".into()))? };
    p.update_item(seq, target, |it| {
        if let ItemKind::Multicam { angle: a, .. } = &mut it.kind {
            *a = angle;
        }
    })?;
    Ok(target)
}

impl Panel for MulticamPanel {
    fn title(&self) -> &str {
        "Multicam"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        let mut cut: Option<(ItemId, u32)> = None;
        {
            let s = cx.sequence();
            let Some(item) = multicam_at(s, &cx.selection.items, cx.playhead) else {
                style::empty_note(ui, "No multicam clip", "Park the playhead over a multicam clip (or select one) to switch angles here.");
                return;
            };
            let ItemKind::Multicam { multicam, angle: active, source_in, .. } = item.kind else { return };
            let Some(mc) = cx.project.multicam(multicam) else { return };
            let local = (cx.playhead - item.start).clamp(Time::ZERO, item.duration);
            let mc_time = source_in + local;
            style::toolbar(ui, |ui| {
                ui.label(egui::RichText::new(&mc.name).font(style::small()).strong());
                ui.label(egui::RichText::new(format!("{} angles  -  {}", mc.angles.len(), mc_time.timecode(s.settings.rate))).font(style::small()).color(style::dim(ui)));
            });
            let n = mc.angles.len().max(1);
            let cols = (n as f32).sqrt().ceil() as usize;
            let rows = n.div_ceil(cols);
            let area = ui.available_rect_before_wrap();
            let gap = 4.0;
            let tw = (area.width() - gap * (cols as f32 - 1.0)) / cols as f32;
            let th = (area.height() - gap * (rows as f32 - 1.0)) / rows as f32;
            ui.allocate_rect(area, Sense::hover());
            let frames = cx.panels.hooks.frames.as_ref();
            for (i, a) in mc.angles.iter().enumerate() {
                let (r, c) = (i / cols, i % cols);
                let tile = Rect::from_min_size(pos2(area.left() + c as f32 * (tw + gap), area.top() + r as f32 * (th + gap)), vec2(tw, th));
                let resp = ui.interact(tile, ui.scope_id().with(("angle", i)), Sense::click());
                let p = ui.painter();
                p.rect_filled(tile, 2.0, Color32::from_gray(10));
                let pic = frames.map(|f| f.picture(a.media, mc_time + a.offset, (tw * ui.ctx().pixels_per_point()) as u32)).unwrap_or(Picture::Unavailable);
                match pic {
                    Picture::Ready { texture, size } => {
                        let aspect = size[0] as f32 / size[1].max(1) as f32;
                        let inner = tile.shrink(2.0);
                        let fit = if aspect > inner.width() / inner.height() { vec2(inner.width(), inner.width() / aspect) } else { vec2(inner.height() * aspect, inner.height()) };
                        p.image(texture, Rect::from_center_size(inner.center(), fit), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    Picture::Pending => {
                        p.text(tile.center(), egui::Align2::CENTER_CENTER, "...", style::small(), style::dim(ui));
                    }
                    Picture::Unavailable => {
                        let msg = if frames.is_none() { "Frames not connected" } else { "No picture" };
                        p.text(tile.center(), egui::Align2::CENTER_CENTER, msg, style::small(), style::dim(ui));
                    }
                }
                // Name tag.
                let tag = format!("{}  {}", i + 1, a.name);
                let g = p.layout_no_wrap(tag, style::small(), Color32::WHITE);
                let tr = Rect::from_min_size(tile.min + vec2(4.0, 4.0), g.size() + vec2(8.0, 4.0));
                p.rect_filled(tr, 2.0, Color32::from_black_alpha(170));
                p.galley(tr.min + vec2(4.0, 2.0), g, Color32::WHITE);
                if i as u32 == active {
                    p.rect_stroke(tile, 2.0, Stroke::new(3.0, style::PLAYHEAD), egui::StrokeKind::Inside);
                } else if resp.hovered() {
                    p.rect_stroke(tile, 2.0, Stroke::new(2.0, style::WARN), egui::StrokeKind::Inside);
                }
                if resp.clicked() && i as u32 != active {
                    cut = Some((item.id, i as u32));
                }
            }
            if ui.rect_contains_pointer(area) {
                let keys = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8, egui::Key::Num9];
                for (i, k) in keys.iter().enumerate().take(mc.angles.len()) {
                    if i as u32 != active && ui.input_mut(|inp| inp.consume_key(egui::Modifiers::NONE, *k)) {
                        cut = Some((item.id, i as u32));
                    }
                }
            }
        }
        if let Some((item, angle)) = cut {
            let seq = cx.seq;
            let at = cx.playhead;
            let name = cx.project.sequence(seq).and_then(|s| s.item(item)).and_then(|it| match it.kind {
                ItemKind::Multicam { multicam, .. } => cx.project.multicam(multicam).and_then(|m| m.angles.get(angle as usize)).map(|a| a.name.clone()),
                _ => None,
            });
            cx.edit(&format!("Cut to {}", name.unwrap_or_else(|| format!("angle {}", angle + 1))), |p| cut_to_angle(p, seq, item, at, angle).map(|_| ()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Project, SequenceId, ItemId) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let mc = MulticamId(900);
        p.multicams.push(Multicam {
            id: mc,
            name: "Game".into(),
            angles: (0..3).map(|i| Angle { name: format!("Cam {}", i + 1), media: MediaId(800 + i), offset: Time::ZERO }).collect(),
            duration: Time::from_secs(60.0),
        });
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        let it = Item {
            id: p.alloc(),
            name: "Game".into(),
            start: Time::ZERO,
            duration: Time::from_secs(10.0),
            kind: ItemKind::Multicam { multicam: mc, source_in: Time::ZERO, angle: 0, audio_angle: None },
            effects: p.intrinsic_effects(true, false),
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        };
        let id = p.place_item(seq, v1, it, ops::PlaceMode::Overwrite).unwrap();
        (p, seq, id)
    }

    fn angles(p: &Project, seq: SequenceId) -> Vec<(f64, u32)> {
        p.sequence(seq).unwrap().video_tracks[0]
            .items
            .iter()
            .map(|i| match i.kind {
                ItemKind::Multicam { angle, .. } => (i.start.secs(), angle),
                _ => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn cutting_splits_and_switches() {
        let (mut p, seq, id) = setup();
        let right = cut_to_angle(&mut p, seq, id, Time::from_secs(4.0), 2).unwrap();
        assert_ne!(right, id);
        assert_eq!(angles(&p, seq), vec![(0.0, 0), (4.0, 2)]);
        // Same angle again: nothing changes.
        cut_to_angle(&mut p, seq, right, Time::from_secs(6.0), 2).unwrap();
        assert_eq!(angles(&p, seq).len(), 2);
        // At a clip's first frame the whole clip switches.
        cut_to_angle(&mut p, seq, right, Time::from_secs(4.0), 1).unwrap();
        assert_eq!(angles(&p, seq), vec![(0.0, 0), (4.0, 1)]);
        assert!(cut_to_angle(&mut p, seq, right, Time::from_secs(5.0), 7).is_err());
        let s = p.sequence(seq).unwrap();
        assert_eq!(multicam_at(s, &[], Time::from_secs(5.0)).map(|i| i.id), Some(right));
    }
}
