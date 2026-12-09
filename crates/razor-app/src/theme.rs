//! Razor's look, from Design.md (the brand agent's tokens): graphite surfaces, one amber
//! accent ("Temper", the straw color tempered steel turns), clip colors by type and label.
//!
//! Fonts: SF Pro Text for the UI (F:\Space\SF Pro Fonts, loaded at runtime, never bundled),
//! Segoe UI when that folder is missing, Cascadia Mono for timecode; egui's fonts stay as the
//! last fallback.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle, Vec2};
use razor_core::{ItemKind, Label, Stream};
use std::sync::Arc;

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// `bg.app`: window background and the gutters between panels.
pub const BG0: Color32 = hex(0x0E0F12);
/// `bg.panel`.
pub const BG1: Color32 = hex(0x16171B);
/// `bg.raised`: headers, tab strips, ruler, track headers.
pub const BG2: Color32 = hex(0x1D1F24);
/// `bg.control`.
pub const BG3: Color32 = hex(0x25272D);
/// `bg.hover`.
pub const BG4: Color32 = hex(0x2D3037);
/// `bg.active`.
pub const BG_ACTIVE: Color32 = hex(0x363A42);
/// `bg.popover`.
pub const POPOVER: Color32 = hex(0x202227);
/// `bg.viewer`: monitor surround.
pub const VIEWER: Color32 = hex(0x0A0B0D);
/// `timeline.lane` and `timeline.lane-target`.
pub const LANE: Color32 = hex(0x131418);
pub const LANE_TARGET: Color32 = hex(0x171920);
/// `border.subtle`: hairlines between rows and lanes.
pub const LINE_SOFT: Color32 = hex(0x24262C);
/// `border.default`.
pub const LINE: Color32 = hex(0x31343B);
/// `border.strong`.
pub const LINE_STRONG: Color32 = hex(0x454952);
pub const TEXT: Color32 = hex(0xE8E9EC);
pub const TEXT_DIM: Color32 = hex(0xA9ADB7);
pub const TEXT_FAINT: Color32 = hex(0x737884);
pub const TEXT_DISABLED: Color32 = hex(0x4C5059);
pub const TEXT_ON_ACCENT: Color32 = hex(0x1A1206);
pub const TEXT_ON_CLIP: Color32 = hex(0xF4F5F7);
/// `accent` "Temper": playhead, selection, focus, active tool, live timecode.
pub const ACCENT: Color32 = hex(0xF2A93B);
pub const ACCENT_HOVER: Color32 = hex(0xF7BA5C);
pub const ACCENT_DEEP: Color32 = hex(0xD9922A);
pub const ACCENT_MUTED: Color32 = hex(0x392E20);
pub const DANGER: Color32 = hex(0xF0453F);
/// `status.error` as text: brighter so it reads on dark panels.
pub const DANGER_TEXT: Color32 = hex(0xFF6B64);
pub const OK: Color32 = hex(0x3CCB6E);
/// `status.info`: helper job running, tips.
pub const INFO: Color32 = hex(0x6FA8FF);
/// Snap line: ice blue so it never reads as the playhead.
pub const SNAP: Color32 = hex(0x7CD8FF);
/// Claude's color: clips the Ask AI panel touched.
pub const AI: Color32 = hex(0x8FB4FF);
pub const WAVEFORM: Color32 = hex(0x8EDDBB);
pub const MUTE_ON: Color32 = hex(0xF0453F);

pub const VIDEO_CLIP: Color32 = hex(0x3D6FA8);
pub const AUDIO_CLIP: Color32 = hex(0x287A5B);
pub const TITLE_CLIP: Color32 = hex(0x9152B0);
pub const NESTED_CLIP: Color32 = hex(0xAE4F6E);
pub const GEN_CLIP: Color32 = hex(0x75695A);
pub const ADJUST_CLIP: Color32 = hex(0x676C7A);
pub const OFFLINE_CLIP: Color32 = hex(0x5A1F22);
pub const CAPTION_CLIP: Color32 = hex(0x2F7682);
pub const CAPTION_CLIP_STRIP: Color32 = hex(0x3A8A97);

pub const MONO: &str = "mono";
pub const MEDIUM: &str = "medium";
pub const SEMIBOLD: &str = "semibold";

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}
pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MEDIUM.into()))
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}
pub fn body(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Clip body color: the label's clip color, or the item type's.
pub fn clip_color(kind: &ItemKind, label: Label) -> Color32 {
    if let Some((_, clip)) = label_colors(label) {
        return clip;
    }
    match kind {
        ItemKind::Media { stream: Stream::Audio { .. }, .. } => AUDIO_CLIP,
        ItemKind::Media { .. } | ItemKind::Multicam { .. } => VIDEO_CLIP,
        ItemKind::Nested { .. } => NESTED_CLIP,
        ItemKind::Title(_) | ItemKind::Shape(_) => TITLE_CLIP,
        ItemKind::Generator(_) => GEN_CLIP,
        ItemKind::Adjustment => ADJUST_CLIP,
    }
}

/// The lighter name strip over a clip body (Design.md: the strip is the lighter value).
pub fn strip_color(body: Color32) -> Color32 {
    let known = [
        (VIDEO_CLIP, hex(0x4E82BD)),
        (AUDIO_CLIP, hex(0x33906C)),
        (TITLE_CLIP, hex(0xA566C4)),
        (ADJUST_CLIP, hex(0x7A7F8E)),
        (NESTED_CLIP, hex(0xC26383)),
        (GEN_CLIP, hex(0x877B6B)),
        (OFFLINE_CLIP, hex(0x7A2A2E)),
        (CAPTION_CLIP, CAPTION_CLIP_STRIP),
    ];
    known.iter().find(|(b, _)| *b == body).map(|(_, s)| *s).unwrap_or_else(|| lighten(body, 0.12))
}

/// (swatch, clip body) for a label. None for `Label::None`.
pub fn label_colors(l: Label) -> Option<(Color32, Color32)> {
    Some(match l {
        Label::None => return None,
        Label::Red => (hex(0xF0524A), hex(0xC0443F)),
        Label::Orange => (hex(0xF5893A), hex(0xAD5A1C)),
        Label::Yellow => (hex(0xF2D43D), hex(0x85700F)),
        Label::Green => (hex(0x5CCB5F), hex(0x3D7D3A)),
        Label::Cyan => (hex(0x3FC9DB), hex(0x2A7A87)),
        Label::Blue => (hex(0x5B8DEF), hex(0x3D66B8)),
        Label::Purple => (hex(0xA879F0), hex(0x7A4FB8)),
        Label::Pink => (hex(0xF06BB4), hex(0xB04A85)),
        Label::Gray => (hex(0x9AA0AB), hex(0x5F646F)),
    })
}

/// Bright label swatch (markers, label menus). None for `Label::None`.
pub fn label_color(l: Label) -> Option<Color32> {
    label_colors(l).map(|c| c.0)
}

/// Marker color: the label swatch, or `text.secondary` for unlabeled markers.
pub fn marker_color(l: Label) -> Color32 {
    label_color(l).unwrap_or(TEXT_DIM)
}

pub const LABELS: [Label; 10] = [
    Label::None,
    Label::Red,
    Label::Orange,
    Label::Yellow,
    Label::Green,
    Label::Cyan,
    Label::Blue,
    Label::Purple,
    Label::Pink,
    Label::Gray,
];

pub fn lighten(c: Color32, k: f32) -> Color32 {
    let f = |v: u8| (v as f32 + (255.0 - v as f32) * k) as u8;
    Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

pub fn darken(c: Color32, k: f32) -> Color32 {
    let f = |v: u8| (v as f32 * (1.0 - k)) as u8;
    Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

pub fn alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0) as u8)
}

const SF_DIR: &str = r"F:\Space\SF Pro Fonts";

fn read_font(path: &str) -> Option<Arc<FontData>> {
    std::fs::read(path).ok().map(|b| Arc::new(FontData::from_owned(b)))
}

/// Which fonts loaded, for the About box.
#[derive(Clone, Debug, Default)]
pub struct FontReport {
    pub ui: String,
    pub mono: String,
}

pub fn install_fonts(ctx: &egui::Context) -> FontReport {
    let mut defs = FontDefinitions::default();
    let mut report = FontReport { ui: "egui default".into(), mono: "egui default".into() };
    let fallback_prop = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let fallback_mono = defs.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();

    let sf = |w: &str| read_font(&format!(r"{SF_DIR}\SF-Pro-Text-{w}.otf"));
    let (regular, med, semi) = (sf("Regular"), sf("Medium"), sf("Semibold"));
    let mut fam = |name: &str, data: Option<Arc<FontData>>, key: &str| -> Vec<String> {
        let mut list = Vec::new();
        if let Some(d) = data {
            defs.font_data.insert(key.to_string(), d);
            list.push(key.to_string());
        }
        let _ = name;
        list.extend(fallback_prop.iter().cloned());
        list
    };
    // Design.md fallback order: SF Pro Text, then the installed Segoe UI, then egui's own.
    let (regular, med, semi, ui_name) = if regular.is_some() {
        (regular, med, semi, "SF Pro Text")
    } else {
        let win = |f: &str| read_font(&format!(r"C:\Windows\Fonts\{f}"));
        let r = win("segoeui.ttf");
        let name = if r.is_some() { "Segoe UI" } else { "egui default" };
        (r, win("seguisb.ttf"), win("seguisb.ttf"), name)
    };
    let reg_list = fam("regular", regular.clone(), "ui-regular");
    let med_list = fam("medium", med.or(regular.clone()), "ui-medium");
    let semi_list = fam("semibold", semi.or(regular.clone()), "ui-semibold");
    report.ui = ui_name.into();
    defs.families.insert(FontFamily::Proportional, reg_list);
    defs.families.insert(FontFamily::Name(MEDIUM.into()), med_list);
    defs.families.insert(FontFamily::Name(SEMIBOLD.into()), semi_list);

    let mut mono_list = Vec::new();
    for (key, path) in [("cascadia", r"C:\Windows\Fonts\CascadiaMono.ttf"), ("fira-mono", r"C:\Windows\Fonts\FiraMono-Regular.ttf")] {
        if let Some(d) = read_font(path) {
            defs.font_data.insert(key.into(), d);
            mono_list.push(key.to_string());
            report.mono = if key == "cascadia" { "Cascadia Mono".into() } else { "Fira Mono".into() };
            break;
        }
    }
    mono_list.extend(fallback_mono);
    defs.families.insert(FontFamily::Monospace, mono_list);
    ctx.set_fonts(defs);
    report
}

pub fn apply(ctx: &egui::Context) {
    ctx.options_mut(|o| {
        o.zoom_with_keyboard = false;
    });
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(15.0, FontFamily::Name(SEMIBOLD.into()))),
            (TextStyle::Body, FontId::proportional(12.0)),
            (TextStyle::Button, FontId::proportional(12.0)),
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Monospace, FontId::monospace(11.0)),
        ]
        .into();
        s.animation_time = 0.08;
        let sp = &mut s.spacing;
        sp.item_spacing = Vec2::new(6.0, 4.0);
        sp.button_padding = Vec2::new(8.0, 4.0);
        sp.interact_size = Vec2::new(36.0, 22.0);
        sp.menu_margin = Margin::same(6);
        sp.window_margin = Margin::same(8);
        sp.indent = 14.0;
        sp.slider_width = 120.0;
        sp.combo_height = 300.0;
        sp.menu_width = 220.0;

        let v = &mut s.visuals;
        v.dark_mode = true;
        v.override_text_color = None;
        v.panel_fill = BG1;
        v.window_fill = POPOVER;
        v.faint_bg_color = BG2;
        v.extreme_bg_color = BG0;
        v.text_edit_bg_color = Some(BG3);
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::same(8);
        v.menu_corner_radius = CornerRadius::same(6);
        let shadow = egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(128) };
        v.window_shadow = shadow;
        v.popup_shadow = shadow;
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = alpha(ACCENT, 0.35);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.warn_fg_color = hex(0xE8D13A);
        v.error_fg_color = DANGER_TEXT;
        v.grid.striped = true;
        v.slider_trailing_fill = true;
        v.indent_has_left_vline = false;

        let w = &mut v.widgets;
        let r = CornerRadius::same(3);
        w.noninteractive.bg_fill = BG1;
        w.noninteractive.weak_bg_fill = BG1;
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_DIM);
        w.noninteractive.corner_radius = r;
        w.inactive.bg_fill = BG3;
        w.inactive.weak_bg_fill = BG3;
        w.inactive.bg_stroke = Stroke::NONE;
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.corner_radius = r;
        w.hovered.bg_fill = BG4;
        w.hovered.weak_bg_fill = BG4;
        w.hovered.bg_stroke = Stroke::new(1.0, LINE_STRONG);
        w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
        w.hovered.corner_radius = r;
        w.hovered.expansion = 0.0;
        w.active.bg_fill = BG_ACTIVE;
        w.active.weak_bg_fill = BG_ACTIVE;
        w.active.bg_stroke = Stroke::new(1.0, LINE_STRONG);
        w.active.fg_stroke = Stroke::new(1.0, TEXT);
        w.active.corner_radius = r;
        w.active.expansion = 0.0;
        w.open.bg_fill = BG4;
        w.open.weak_bg_fill = BG4;
        w.open.bg_stroke = Stroke::new(1.0, LINE);
        w.open.fg_stroke = Stroke::new(1.0, TEXT);
        w.open.corner_radius = r;
    });
}

/// Dock styling to match (Design.md: Spacing and sizes, Color).
pub fn dock_style(style: &egui::Style) -> egui_dock::Style {
    let mut d = egui_dock::Style::from_egui(style);
    d.main_surface_border_stroke = Stroke::NONE;
    d.main_surface_border_rounding = CornerRadius::ZERO;
    d.dock_area_padding = None;

    // Splitters: 2 px gutter of bg.app, 6 px hit zone, widening to 4 px on hover.
    d.separator.width = 2.0;
    d.separator.extra_interact_width = 4.0;
    d.separator.hover_width = 4.0;
    d.separator.extra = 0.0;
    d.separator.min_leaf_size = egui::vec2(160.0, 96.0);
    d.separator.color_idle = BG0;
    d.separator.color_hovered = LINE_STRONG;
    d.separator.color_dragged = ACCENT;

    // Tab strip: 28 px of bg.raised with a border.subtle bottom edge.
    d.tab_bar.bg_fill = BG2;
    d.tab_bar.height = 28.0;
    d.tab_bar.hline_color = LINE_SOFT;
    d.tab_bar.corner_radius = CornerRadius::ZERO;
    d.tab_bar.inner_margin = Margin { left: 2, right: 0, top: 0, bottom: 0 };
    d.tab_bar.show_scroll_bar_on_overflow = false;

    d.tab.tab_body.bg_fill = BG1;
    d.tab.tab_body.stroke = Stroke::NONE;
    d.tab.tab_body.corner_radius = CornerRadius::ZERO;
    d.tab.tab_body.inner_margin = Margin::same(0);
    d.tab.spacing = 1.0;
    d.tab.title_padding = 12.0;
    d.tab.minimum_width = Some(72.0);
    d.tab.close_button_on_hover = true;
    // The active tab is the panel body color and runs into it; a hairline marks the rest.
    d.tab.hline_below_active_tab_name = false;
    let top = CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 };
    let tab = |bg: Color32, text: Color32| egui_dock::TabInteractionStyle { outline_color: bg, corner_radius: top, bg_fill: bg, text_color: text };
    d.tab.active = tab(BG1, TEXT);
    d.tab.focused = tab(BG1, TEXT);
    d.tab.inactive = tab(BG2, TEXT_DIM);
    d.tab.hovered = tab(BG3, TEXT);
    d.tab.active_with_kb_focus = tab(BG1, TEXT);
    d.tab.focused_with_kb_focus = tab(BG1, TEXT);
    d.tab.inactive_with_kb_focus = tab(BG3, TEXT);
    // The focused panel: its active tab gets a 2 px accent cap and the panel a 1 px accent
    // outline at 55%.
    d.tab.focused_top_line = Stroke::new(2.0, ACCENT);
    d.focused_leaf_stroke = Stroke::new(1.0, alpha(ACCENT, 0.55));

    d.buttons.close_tab_color = TEXT_FAINT;
    d.buttons.close_tab_active_color = TEXT;
    d.buttons.close_tab_bg_fill = BG4;

    // Dragging a panel: Temper outline, accent.wash fill on the area it will take.
    d.overlay.selection_color = alpha(ACCENT, 0.12);
    d.drop.accent = ACCENT;
    d.drop.fill = alpha(ACCENT, 0.12);
    d.drop.zone_guide = alpha(ACCENT, 0.22);
    d.drop.label_bg = POPOVER;
    d.drop.label_text = TEXT;
    d.drop.label_font = medium(12.0);
    d.drop.float_size = egui::vec2(520.0, 340.0);
    d
}
