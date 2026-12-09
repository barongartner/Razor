//! Premiere keyboard shortcut files (.kys).
//!
//! A .kys is plain XML: `<PremiereData><shortcuts><context.timeline>...<item.N><commandname>
//! cmd.edit.undo</commandname><modifier.shift>..</modifier.shift><modifier.alt>..
//! <modifier.ctrl>..<virtualkey>N</virtualkey></item.N>`. Character keys store
//! 0x80000000 plus the character; other keys use Premiere's own codes (1 Space, 2 Backspace,
//! 3 Tab, 4 Enter, 7 to 18 F1 to F12, 35 Delete, 36 Home, 37 End, 38 Page Up, 39 Page Down,
//! 42 to 45 arrows). Chords come out as `Ctrl+Shift+K`.
//!
//! The Razor command ids below are this crate's guess at the app's list (the app shell owns the
//! real one): `group.action`, lower case with underscores.

use crate::xml::{Doc, read_maybe_gzip};
use anyhow::{Result, bail};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KysShortcut {
    /// `timeline`, `global`, `program.monitor`, ...
    pub context: String,
    /// Premiere's command name, e.g. `cmd.edit.undo`.
    pub command: String,
    pub chord: String,
}

const CHAR_FLAG: u64 = 0x8000_0000;

/// Name of a Premiere virtual key code.
pub fn key_name(code: u64) -> Option<String> {
    if code & CHAR_FLAG != 0 {
        let ch = char::from_u32((code & !CHAR_FLAG) as u32)?;
        return Some(match ch {
            ' ' => "Space".into(),
            c => c.to_ascii_uppercase().to_string(),
        });
    }
    Some(match code {
        1 => "Space".into(),
        2 => "Backspace".into(),
        3 => "Tab".into(),
        4 => "Enter".into(),
        5 => "Escape".into(),
        7..=18 => format!("F{}", code - 6),
        35 => "Delete".into(),
        36 => "Home".into(),
        37 => "End".into(),
        38 => "PageUp".into(),
        39 => "PageDown".into(),
        40 => "Insert".into(),
        42 => "Left".into(),
        43 => "Right".into(),
        44 => "Up".into(),
        45 => "Down".into(),
        _ => return None,
    })
}

/// Every shortcut in a .kys, in file order. Keys with codes this crate can't name come out as
/// `Key<code>` so nothing is lost.
pub fn parse_kys(text: &str) -> Result<Vec<KysShortcut>> {
    let doc = Doc::parse(text)?;
    let root = doc.root();
    let Some(sc) = root.child("shortcuts").or_else(|| root.find("shortcuts")) else { bail!("not a Premiere shortcut file (no <shortcuts>)") };
    let mut out = Vec::new();
    for ctx in sc.children().filter(|c| c.name().starts_with("context.")) {
        let context = ctx.name().trim_start_matches("context.").to_string();
        for item in ctx.children().filter(|c| c.name().starts_with("item.")) {
            let Some(cmd) = item.child_text("commandname").filter(|s| !s.is_empty()) else { continue };
            let b = |k: &str| item.child_text(k) == Some("true");
            let Some(code) = item.child_text("virtualkey").and_then(|s| s.parse::<u64>().ok()) else { continue };
            let key = key_name(code).unwrap_or_else(|| format!("Key{code}"));
            let mut chord = String::new();
            if b("modifier.ctrl") {
                chord.push_str("Ctrl+");
            }
            if b("modifier.alt") {
                chord.push_str("Alt+");
            }
            if b("modifier.shift") {
                chord.push_str("Shift+");
            }
            chord.push_str(&key);
            out.push(KysShortcut { context: context.clone(), command: cmd.to_string(), chord });
        }
    }
    Ok(out)
}

pub fn read_kys(path: &Path) -> Result<Vec<KysShortcut>> {
    parse_kys(&read_maybe_gzip(path)?)
}

/// Premiere command -> Razor command id, for the commands Razor has.
pub const COMMANDS: &[(&str, &str)] = &[
    // Transport.
    ("cmd.transport.toggleplay", "transport.toggle_play"),
    ("cmd.transport.shuttle.left", "transport.shuttle_left"),
    ("cmd.transport.shuttle.stop", "transport.shuttle_stop"),
    ("cmd.transport.shuttle.right", "transport.shuttle_right"),
    ("cmd.transport.shuttle.slow.left", "transport.shuttle_slow_left"),
    ("cmd.transport.shuttle.slow.right", "transport.shuttle_slow_right"),
    ("cmd.transport.step.back", "transport.step_back"),
    ("cmd.transport.step.forward", "transport.step_forward"),
    ("cmd.transport.step.back.five", "transport.step_back_5"),
    ("cmd.transport.step.forward.five", "transport.step_forward_5"),
    ("cmd.transport.sequence.start", "transport.go_to_start"),
    ("cmd.transport.sequence.end", "transport.go_to_end"),
    ("cmd.transport.selectedclip.start", "transport.go_to_clip_start"),
    ("cmd.transport.selectedclip.end", "transport.go_to_clip_end"),
    ("cmd.tlnav.prev.edit", "transport.prev_edit"),
    ("cmd.tlnav.next.edit", "transport.next_edit"),
    ("cmd.tlnav.prev.edit.any.track", "transport.prev_edit_any_track"),
    ("cmd.tlnav.next.edit.any.track", "transport.next_edit_any_track"),
    ("cmd.goto.in", "transport.go_to_in"),
    ("cmd.goto.out", "transport.go_to_out"),
    ("cmd.transport.playintoout", "transport.play_in_to_out"),
    ("cmd.transport.playedit", "transport.play_around"),
    ("cmd.toggle.audio.scrubbing", "transport.toggle_audio_scrub"),
    // Marks and markers.
    ("cmd.common.setin", "mark.set_in"),
    ("cmd.common.setout", "mark.set_out"),
    ("cmd.clear.in", "mark.clear_in"),
    ("cmd.clear.out", "mark.clear_out"),
    ("cmd.clear.inandout", "mark.clear_in_out"),
    ("cmd.marker.setsequenceinoutmarkeraroundtargetclip", "mark.clip"),
    ("cmd.marker.setsequenceinoutmarkeraroundselection.out", "mark.selection"),
    ("cmd.set.marker", "marker.add"),
    ("cmd.set.marker.unnumbered", "marker.add"),
    ("cmd.marker.gotomarker.next", "marker.next"),
    ("cmd.marker.gotomarker.previous", "marker.prev"),
    ("cmd.marker.editsequencemarker", "marker.edit"),
    ("cmd.marker.clearmarker.current", "marker.remove"),
    ("cmd.marker.clearmarker.all", "marker.remove_all"),
    // Edit.
    ("cmd.edit.undo", "edit.undo"),
    ("cmd.edit.redo", "edit.redo"),
    ("cmd.edit.cut", "edit.cut"),
    ("cmd.edit.copy", "edit.copy"),
    ("cmd.edit.paste", "edit.paste"),
    ("cmd.edit.pasteinsert", "edit.paste_insert"),
    ("cmd.edit.pasteattributes", "edit.paste_attributes"),
    ("cmd.edit.clear", "edit.delete"),
    ("cmd.edit.rippledelete", "edit.ripple_delete"),
    ("cmd.timeline.ripple.delete", "edit.ripple_delete"),
    ("cmd.edit.duplicate", "edit.duplicate"),
    ("cmd.edit.selectall", "edit.select_all"),
    ("cmd.edit.deselectall", "edit.deselect_all"),
    ("cmd.edit.find", "edit.find"),
    ("cmd.edit.editoriginal", "media.edit_original"),
    // Sequence and clip.
    ("cmd.sequence.razorateditline", "timeline.split"),
    ("cmd.sequence.razorateditline.all", "timeline.split_all"),
    ("cmd.sequence.lift", "timeline.lift"),
    ("cmd.sequence.extract", "timeline.extract"),
    ("cmd.sequence.snap", "timeline.toggle_snap"),
    ("cmd.zoom.in", "timeline.zoom_in"),
    ("cmd.zoom.out", "timeline.zoom_out"),
    ("cmd.tlnav.zoomto.sequence", "timeline.zoom_fit"),
    ("cmd.sequence.rippletrimpreviousedittoplayhead", "timeline.ripple_trim_prev"),
    ("cmd.sequence.rippletrimnextedittoplayhead", "timeline.ripple_trim_next"),
    ("cmd.sequence.extendpreviousedittoplayhead", "timeline.extend_prev_edit"),
    ("cmd.sequence.extendnextedittoplayhead", "timeline.extend_next_edit"),
    ("cmd.sequence.extendselectededittoplayhead", "timeline.extend_edit"),
    ("cmd.tlnav.trim.in.to.cti", "timeline.trim_in_to_playhead"),
    ("cmd.tlnav.trim.out.to.cti", "timeline.trim_out_to_playhead"),
    ("cmd.sequence.applydefaulttransitions", "timeline.add_transition"),
    ("cmd.sequence.applydefaultvideotransition", "timeline.add_video_transition"),
    ("cmd.sequence.applydefaultaudiotransition", "timeline.add_audio_transition"),
    ("cmd.sequence.preview", "timeline.render_previews"),
    ("cmd.sequence.matchframe", "timeline.match_frame"),
    ("cmd.sequence.reversematchframe", "timeline.reverse_match_frame"),
    ("cmd.sequence.makesubsequence", "timeline.nest"),
    ("cmd.sequence.findnextsequencegap", "timeline.next_gap"),
    ("cmd.sequence.findprevioussequencegap", "timeline.prev_gap"),
    ("cmd.sequence.increaseclipvolume", "clip.volume_up"),
    ("cmd.sequence.decreaseclipvolume", "clip.volume_down"),
    ("cmd.sequence.addtracks", "timeline.add_tracks"),
    ("cmd.tlnav.select.clip.at.playhead", "timeline.select_at_playhead"),
    ("cmd.tlnav.select.next.clip", "timeline.select_next"),
    ("cmd.tlnav.select.previous.clip", "timeline.select_prev"),
    ("cmd.clip.enable", "clip.toggle_enabled"),
    ("cmd.clip.linkaudioandvideo", "clip.toggle_link"),
    ("cmd.clip.group", "clip.group"),
    ("cmd.clip.ungroup", "clip.ungroup"),
    ("cmd.clip.speed", "clip.speed"),
    ("cmd.clip.insert", "edit.insert"),
    ("cmd.clip.overlay", "edit.overwrite"),
    ("cmd.clip.makesubclip", "clip.make_subclip"),
    ("cmd.timeline.nudge.left.one", "clip.nudge_left"),
    ("cmd.timeline.nudge.right.one", "clip.nudge_right"),
    ("cmd.timeline.nudge.left.several", "clip.nudge_left_5"),
    ("cmd.timeline.nudge.right.several", "clip.nudge_right_5"),
    ("cmd.timeline.nudge.up", "clip.nudge_up"),
    ("cmd.timeline.nudge.down", "clip.nudge_down"),
    ("cmd.timeline.slip.left.one", "clip.slip_left"),
    ("cmd.timeline.slip.right.one", "clip.slip_right"),
    ("cmd.timeline.slip.left.several", "clip.slip_left_5"),
    ("cmd.timeline.slip.right.several", "clip.slip_right_5"),
    ("cmd.timeline.slide.left.one", "clip.slide_left"),
    ("cmd.timeline.slide.right.one", "clip.slide_right"),
    ("cmd.timeline.slide.left.several", "clip.slide_left_5"),
    ("cmd.timeline.slide.right.several", "clip.slide_right_5"),
    ("cmd.timeline.pasteinsert.to.same.track", "edit.paste_insert"),
    // Labels (Premiere's label 0 to 7 map onto Razor's label list in order).
    ("cmd.edit.label.0", "clip.label_1"),
    ("cmd.edit.label.1", "clip.label_2"),
    ("cmd.edit.label.2", "clip.label_3"),
    ("cmd.edit.label.3", "clip.label_4"),
    ("cmd.edit.label.4", "clip.label_5"),
    ("cmd.edit.label.5", "clip.label_6"),
    ("cmd.edit.label.6", "clip.label_7"),
    ("cmd.edit.label.7", "clip.label_8"),
    // Tools.
    ("cmd.tools.01pointer", "tool.selection"),
    ("cmd.tools.02trackselectforward", "tool.track_select"),
    ("cmd.tools.02_5trackselectbackward", "tool.track_select_back"),
    ("cmd.tools.03ripple", "tool.ripple"),
    ("cmd.tools.04roll", "tool.roll"),
    ("cmd.tools.05ratestretch", "tool.rate_stretch"),
    ("cmd.tools.06razor", "tool.razor"),
    ("cmd.tools.07slip", "tool.slip"),
    ("cmd.tools.08slide", "tool.slide"),
    ("cmd.tools.09pen", "tool.pen"),
    ("cmd.tools.10hand", "tool.hand"),
    ("cmd.tools.11zoom", "tool.zoom"),
    ("cmd.tools.12text", "tool.text"),
    // File and app.
    ("cmd.file.new.project", "file.new_project"),
    ("cmd.file.new.sequence", "file.new_sequence"),
    ("cmd.file.new.bin", "file.new_bin"),
    ("cmd.file.openproject", "file.open"),
    ("cmd.file.save", "file.save"),
    ("cmd.file.saveas", "file.save_as"),
    ("cmd.file.savecopy", "file.save_copy"),
    ("cmd.file.import", "file.import"),
    ("cmd.file.export.movie", "file.export"),
    ("cmd.file.export.sendtoqueue", "file.export_queue"),
    ("cmd.export.frame", "file.export_frame"),
    ("cmd.file.close", "file.close"),
    ("cmd.file.exit", "app.quit"),
    ("cmd.toggle.maximize.frame", "view.maximize_panel"),
    ("cmd.toggle.maximize.focused.frame", "view.maximize_panel"),
    ("cmd.toggle.fullscreen.monitor", "view.fullscreen_viewer"),
    ("cmd.edit.keyboardshortcuts", "app.shortcuts"),
    ("cmd.edit.preferences.general", "app.preferences"),
];

/// The Razor command id for a Premiere command, if Razor has it.
pub fn razor_command(premiere: &str) -> Option<&'static str> {
    COMMANDS.iter().find(|(p, _)| *p == premiere).map(|(_, r)| *r)
}

/// `(Razor command id, key chord)` for every shortcut in a .kys that Razor has a command for.
/// The global and timeline contexts win over panel ones when they disagree; each Razor command
/// keeps the first chord found.
pub fn map_shortcuts(all: &[KysShortcut]) -> Vec<(String, String)> {
    let rank = |c: &str| match c {
        "global" => 0,
        "timeline" => 1,
        "program.monitor" => 2,
        _ => 3,
    };
    let mut sorted: Vec<&KysShortcut> = all.iter().collect();
    sorted.sort_by_key(|s| rank(&s.context));
    let mut out: Vec<(String, String)> = Vec::new();
    for s in sorted {
        let Some(id) = razor_command(&s.command) else { continue };
        if out.iter().any(|(r, ch)| r == id && ch == &s.chord) {
            continue;
        }
        out.push((id.to_string(), s.chord.clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const KYS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<PremiereData Version="3"><shortcuts Version="5"><platform>windows</platform>
<context.global Version="1"><itemcount>3</itemcount>
<item.0 Version="1"><commandname>cmd.edit.undo</commandname><modifier.shift>false</modifier.shift><modifier.alt>false</modifier.alt><modifier.ctrl>true</modifier.ctrl><virtualkey>2147483738</virtualkey></item.0>
<item.1 Version="1"><commandname>cmd.transport.toggleplay</commandname><modifier.shift>false</modifier.shift><modifier.alt>false</modifier.alt><modifier.ctrl>false</modifier.ctrl><virtualkey>1</virtualkey></item.1>
<item.2 Version="1"><commandname>cmd.transport.shuttle.left</commandname><modifier.shift>false</modifier.shift><modifier.alt>false</modifier.alt><modifier.ctrl>false</modifier.ctrl><virtualkey>2147483722</virtualkey></item.2>
</context.global>
<context.timeline Version="1"><itemcount>2</itemcount>
<item.0 Version="1"><commandname>cmd.timeline.ripple.delete</commandname><modifier.shift>false</modifier.shift><modifier.alt>true</modifier.alt><modifier.ctrl>false</modifier.ctrl><virtualkey>2</virtualkey></item.0>
<item.1 Version="1"><commandname>cmd.something.razor.lacks</commandname><modifier.shift>true</modifier.shift><modifier.alt>false</modifier.alt><modifier.ctrl>true</modifier.ctrl><virtualkey>9</virtualkey></item.1>
</context.timeline></shortcuts></PremiereData>"#;

    #[test]
    fn parses_and_maps() {
        let all = parse_kys(KYS).unwrap();
        assert_eq!(all.len(), 5);
        assert_eq!(all[0], KysShortcut { context: "global".into(), command: "cmd.edit.undo".into(), chord: "Ctrl+Z".into() });
        assert_eq!(all[1].chord, "Space");
        assert_eq!(all[2].chord, "J");
        assert_eq!(all[3].chord, "Alt+Backspace");
        assert_eq!(all[4].chord, "Ctrl+Shift+F3");
        let m = map_shortcuts(&all);
        assert!(m.contains(&("edit.undo".into(), "Ctrl+Z".into())));
        assert!(m.contains(&("transport.toggle_play".into(), "Space".into())));
        assert!(m.contains(&("transport.shuttle_left".into(), "J".into())));
        assert!(m.contains(&("edit.ripple_delete".into(), "Alt+Backspace".into())));
        assert_eq!(m.len(), 4);
    }

    #[test]
    fn key_codes() {
        assert_eq!(key_name(2147483648 + 'C' as u64).as_deref(), Some("C"));
        assert_eq!(key_name(2147483648 + '=' as u64).as_deref(), Some("="));
        assert_eq!(key_name(42).as_deref(), Some("Left"));
        assert_eq!(key_name(7).as_deref(), Some("F1"));
        assert_eq!(key_name(12).as_deref(), Some("F6"));
        assert_eq!(key_name(99), None);
    }
}
