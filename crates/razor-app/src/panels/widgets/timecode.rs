//! Timecode field: shows HH:MM:SS:FF, drag sideways to nudge by frames, double-click to type.
//! Typing accepts full or partial timecode ("1:02:10", "10" frames), seconds ("2.5s"), and
//! relative nudges ("+12", "-1s").

use crate::panels::style;
use eframe::egui::{self, Id, Response, Sense, Ui, vec2};
use razor_core::{Rate, Time};

/// Parse typed time. `base` is the current value, used by "+n" / "-n" nudges.
pub fn parse_time(s: &str, rate: Rate, base: Time) -> Option<Time> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (rel, body) = match s.as_bytes()[0] {
        b'+' => (Some(1i64), &s[1..]),
        b'-' => (Some(-1i64), &s[1..]),
        _ => (None, s),
    };
    let body = body.trim();
    let t = if let Some(sec) = body.strip_suffix('s') {
        Time::from_secs(sec.trim().parse::<f64>().ok()?)
    } else if body.contains(':') || body.contains(';') || body.contains('.') && body.matches('.').count() > 1 {
        let parts: Vec<&str> = body.split([':', ';', '.']).collect();
        if parts.len() > 4 {
            return None;
        }
        let mut nums = [0i64; 4];
        let off = 4 - parts.len();
        for (i, p) in parts.iter().enumerate() {
            nums[off + i] = if p.is_empty() { 0 } else { p.parse::<i64>().ok()? };
        }
        let fps = rate.nominal_fps() as i64;
        let frames = ((nums[0] * 60 + nums[1]) * 60 + nums[2]) * fps + nums[3];
        Time::from_frames(frames, rate)
    } else if let Ok(frames) = body.parse::<i64>() {
        Time::from_frames(frames, rate)
    } else {
        Time::from_secs(body.parse::<f64>().ok().filter(|v| v.is_finite())?)
    };
    Some(match rel {
        Some(sign) => base + Time(t.0 * sign),
        None => t,
    })
}

#[derive(Clone, Default)]
struct Edit {
    text: String,
    focused: bool,
}

/// The field. Returns a new time when it changed (frame-aligned, not below zero).
pub fn timecode_field(ui: &mut Ui, id: Id, t: Time, rate: Rate, width: f32) -> (Response, Option<Time>) {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, style::ROW_H - 2.0), Sense::click_and_drag());
    let edit_id = id.with("tc_edit");
    let mut out = None;
    if let Some(mut st) = ui.data(|d| d.get_temp::<Edit>(edit_id)) {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(edit_id));
        let te = egui::TextEdit::singleline(&mut st.text).font(style::mono()).desired_width(rect.width()).show(&mut child);
        if !st.focused {
            te.response.request_focus();
            st.focused = true;
        }
        let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
        if esc {
            ui.data_mut(|d| d.remove::<Edit>(edit_id));
        } else if enter || te.response.lost_focus() {
            if let Some(nt) = parse_time(&st.text, rate, t) {
                let nt = nt.max(Time::ZERO).round_frame(rate);
                if nt != t {
                    out = Some(nt);
                }
            }
            ui.data_mut(|d| d.remove::<Edit>(edit_id));
        } else {
            ui.data_mut(|d| d.insert_temp(edit_id, st));
        }
        return (resp, out);
    }
    if resp.double_clicked() {
        ui.data_mut(|d| d.insert_temp(edit_id, Edit { text: t.timecode(rate), focused: false }));
    }
    let drag_id = id.with("tc_drag");
    if resp.drag_started() {
        ui.data_mut(|d| d.insert_temp(drag_id, (t, 0.0f32)));
    }
    if resp.dragged() {
        let (start, acc) = ui.data(|d| d.get_temp::<(Time, f32)>(drag_id)).unwrap_or((t, 0.0));
        let acc = acc + resp.drag_delta().x;
        ui.data_mut(|d| d.insert_temp(drag_id, (start, acc)));
        let frames = (acc / 4.0).round() as i64;
        let nt = (start + Time::from_frames(frames, rate)).max(Time::ZERO).round_frame(rate);
        if nt != t {
            out = Some(nt);
        }
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if resp.hovered() || resp.dragged() {
            p.rect_filled(rect, 3.0, style::well(ui));
        }
        p.text(rect.left_center() + vec2(3.0, 0.0), egui::Align2::LEFT_CENTER, out.unwrap_or(t).timecode(rate), style::mono(), style::ACCENT);
    }
    (resp, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timecode_forms() {
        let r = Rate::FPS_30;
        let base = Time::from_frames(100, r);
        assert_eq!(parse_time("00:00:01:15", r, base), Some(Time::from_frames(45, r)));
        assert_eq!(parse_time("1:02:10", r, base), Some(Time::from_frames(62 * 30 + 10, r)));
        assert_eq!(parse_time("10", r, base), Some(Time::from_frames(10, r)));
        assert_eq!(parse_time("2.5s", r, base), Some(Time::from_secs(2.5)));
        assert_eq!(parse_time("+12", r, base), Some(Time::from_frames(112, r)));
        assert_eq!(parse_time("-1s", r, base), Some(base - Time::from_secs(1.0)));
        assert_eq!(parse_time("x", r, base), None);
        // 29.97 counts 30 frames per timecode second.
        let n = Rate::FPS_29_97;
        assert_eq!(parse_time("00:00:01:00", n, Time::ZERO).unwrap().frame(n), 30);
    }
}
